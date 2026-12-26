//! CCITT pictures that a render of a page draws and the list of its pictures leaves out.
//!
//! The list holds the pictures of the page content, of its forms and of their masks. A render also draws the
//! appearance of an annotation, a tiling pattern, the group of a soft mask and the glyphs of a Type 3 font.

use ahash::AHashSet;
use std::collections::HashMap;
use xberg_native_pdf::PdfDocument;
use xberg_native_pdf::object::Object;

/// Streams of one page that the search opens. A page with more counts as one that may draw such a picture.
const MAX_STREAMS: usize = 4096;

type Dictionary = HashMap<String, Object>;

/// Whether page `index` may draw a CCITT picture that `page_image_handles` does not list. A page that cannot be
/// read counts as one that may.
pub(super) fn may_draw_unlisted_ccitt(doc: &PdfDocument, index: usize) -> bool {
    search(doc, index).unwrap_or(true)
}

struct Content {
    /// The names that the stream uses. `None` when the stream is encrypted, so that each name may be used.
    names: Option<AHashSet<Vec<u8>>>,
    resources: Object,
    listed: bool,
}

impl Content {
    fn uses(&self, name: &str) -> bool {
        self.names
            .as_ref()
            .is_none_or(|names| names.contains(name.as_bytes()) || names.iter().any(|used| used.contains(&b'#')))
    }

    /// The resources of `kind` that the stream uses.
    fn resources(&self, doc: &PdfDocument, kind: &str) -> Option<Vec<Object>> {
        let resources = doc.resolve_object(&self.resources).ok()?;
        let Some(entries) = resources.as_dict().and_then(|resources| resources.get(kind)) else {
            return Some(Vec::new());
        };
        let entries = doc.resolve_object(entries).ok()?;
        let used = entries
            .as_dict()
            .into_iter()
            .flatten()
            .filter(|(name, _)| self.uses(name));
        used.map(|(_, entry)| doc.resolve_object(entry).ok()).collect()
    }
}

fn search(doc: &PdfDocument, index: usize) -> Option<bool> {
    let resources = doc.get_page_resources(index).ok()?;
    let mut open = vec![Content {
        names: Some(names_in(&doc.get_page_content_shared(index).ok()?)),
        resources: resources.clone(),
        listed: true,
    }];
    for appearance in appearances(doc, doc.get_page(index).ok()?.as_dict()?)? {
        open.push(content_of(doc, &appearance, &resources, false)?);
    }
    let mut streams = open.len();
    while let Some(content) = open.pop() {
        if !content.listed && (content.uses("CCF") || content.uses("CCITTFaxDecode")) {
            return Some(true);
        }
        let mut found = Vec::new();
        for xobject in content.resources(doc, "XObject")? {
            let Some(dict) = xobject.as_dict() else { continue };
            if dict.get("Subtype").and_then(Object::as_name) == Some("Form") {
                found.push(content_of(doc, &xobject, &content.resources, content.listed)?);
            } else if !content.listed && is_ccitt_picture(doc, dict)? {
                return Some(true);
            }
        }
        for pattern in content.resources(doc, "Pattern")? {
            if matches!(pattern, Object::Stream { .. }) {
                found.push(content_of(doc, &pattern, &content.resources, false)?);
            }
        }
        let mut fonts = content.resources(doc, "Font")?;
        for state in content.resources(doc, "ExtGState")? {
            if let Some(font) = entry(doc, &state, "Font")? {
                let font = font.as_array().and_then(|font| font.first());
                fonts.extend(font.map(|font| doc.resolve_object(font)).transpose().ok()?);
            }
            let Some(mask) = entry(doc, &state, "SMask")? else {
                continue;
            };
            if let Some(group) = entry(doc, &mask, "G")? {
                found.push(content_of(doc, &group, &content.resources, false)?);
            }
        }
        for font in fonts {
            let Some(glyphs) = entry(doc, &font, "CharProcs")? else {
                continue;
            };
            let resources = entry(doc, &font, "Resources")?;
            let resources = resources.as_ref().unwrap_or(&content.resources);
            for glyph in glyphs.as_dict().into_iter().flat_map(HashMap::values) {
                found.push(content_of(doc, &doc.resolve_object(glyph).ok()?, resources, false)?);
            }
        }
        streams += found.len();
        if streams > MAX_STREAMS {
            return None;
        }
        open.append(&mut found);
    }
    Some(false)
}

/// The normal appearances of the annotations of a page, in each of their states.
fn appearances(doc: &PdfDocument, page: &Dictionary) -> Option<Vec<Object>> {
    let Some(annotations) = page.get("Annots") else {
        return Some(Vec::new());
    };
    let annotations = doc.resolve_object(annotations).ok()?;
    let mut found = Vec::new();
    for annotation in annotations.as_array().into_iter().flatten() {
        let annotation = doc.resolve_object(annotation).ok()?;
        let Some(appearance) = entry(doc, &annotation, "AP")? else {
            continue;
        };
        let Some(normal) = entry(doc, &appearance, "N")? else {
            continue;
        };
        if let Object::Dictionary(states) = &normal {
            for state in states.values() {
                found.push(doc.resolve_object(state).ok()?);
            }
        } else {
            found.push(normal);
        }
    }
    Some(found)
}

fn content_of(doc: &PdfDocument, stream: &Object, inherited: &Object, listed: bool) -> Option<Content> {
    let names = if doc.is_encrypted() {
        None
    } else if matches!(stream, Object::Stream { .. }) {
        Some(names_in(&stream.decode_stream_data().ok()?))
    } else {
        Some(AHashSet::new())
    };
    let resources = stream.as_dict().and_then(|dict| dict.get("Resources"));
    Some(Content {
        names,
        resources: resources.unwrap_or(inherited).clone(),
        listed,
    })
}

/// The names in a content stream, as they are written.
fn names_in(content: &[u8]) -> AHashSet<Vec<u8>> {
    let is_end = |byte: &u8| byte.is_ascii_whitespace() || b"\0()<>[]{}/%".contains(byte);
    content
        .split(|&byte| byte == b'/')
        .skip(1)
        .map(|rest| rest[..rest.iter().position(is_end).unwrap_or(rest.len())].to_vec())
        .collect()
}

fn is_ccitt_picture(doc: &PdfDocument, picture: &Dictionary) -> Option<bool> {
    if names_ccitt(doc, picture)? {
        return Some(true);
    }
    for key in ["Mask", "SMask"] {
        if let Some(mask) = picture.get(key) {
            let mask = doc.resolve_object(mask).ok()?;
            if let Some(mask) = mask.as_dict()
                && names_ccitt(doc, mask)?
            {
                return Some(true);
            }
        }
    }
    Some(false)
}

fn names_ccitt(doc: &PdfDocument, stream: &Dictionary) -> Option<bool> {
    let Some(filter) = stream.get("Filter") else {
        return Some(false);
    };
    let filter = doc.resolve_object(filter).ok()?;
    let filters = filter
        .as_array()
        .map_or(std::slice::from_ref(&filter), |filters| &filters[..]);
    for filter in filters {
        if matches!(
            doc.resolve_object(filter).ok()?.as_name(),
            Some("CCITTFaxDecode" | "CCF")
        ) {
            return Some(true);
        }
    }
    Some(false)
}

/// The value of `key` when `object` is a dictionary or a stream that has it.
fn entry(doc: &PdfDocument, object: &Object, key: &str) -> Option<Option<Object>> {
    match object.as_dict().and_then(|dict| dict.get(key)) {
        Some(value) => doc.resolve_object(value).ok().map(Some),
        None => Some(None),
    }
}

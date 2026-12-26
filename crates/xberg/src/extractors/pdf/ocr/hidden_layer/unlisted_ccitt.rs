//! CCITT pictures that a render of a page draws and the list of its pictures leaves out.
//!
//! The list holds the pictures of the page content, of its forms and of their masks. A render also draws the
//! appearance of an annotation, a tiling pattern, the group of a soft mask and the glyphs of a Type 3 font.

use ahash::AHashSet;
use std::collections::HashMap;
use std::rc::Rc;
use xberg_native_pdf::PdfDocument;
use xberg_native_pdf::object::{Object, ObjectRef};

/// The work that the search spends on one page, in units of about one byte. A page that needs more counts as one
/// that may draw such a picture.
pub(super) const MAX_WORK: usize = 64 * 1024 * 1024;
/// The work of an opened stream beside the bytes of its content.
const WORK_PER_STREAM: usize = 16 * 1024;
/// The work of an object that is copied, or of a name that is kept: about the memory that it takes.
const WORK_PER_ITEM: usize = 64;
/// The owner of the resources of the page. No object has the number 0. ~keep
const PAGE: ObjectRef = ObjectRef { id: 0, generation: 0 };

/// Whether page `index` may draw a CCITT picture that `page_image_handles` does not list. A page that cannot be
/// read counts as one that may. The work for a page that may is taken from `left_for_refused`, which the pages of
/// a document share.
pub(super) fn may_draw_unlisted_ccitt(doc: &PdfDocument, index: usize, left_for_refused: &mut usize) -> bool {
    let limit = MAX_WORK.min(*left_for_refused);
    let mut search = Search::new(doc, limit);
    let found = search.finds_one(index).unwrap_or(true);
    if found {
        *left_for_refused -= limit - search.left;
    }
    found
}

#[derive(Clone)]
struct Resources {
    entries: Rc<Object>,
    /// The object that holds them. `None` when it has no number.
    owner: Option<ObjectRef>,
}

struct Content {
    /// The names that the stream uses. `None` when they are not known, so that each name may be used.
    names: Option<AHashSet<Vec<u8>>>,
    resources: Resources,
    listed: bool,
}

impl Content {
    fn uses(&self, name: &str) -> bool {
        self.names.as_ref().is_none_or(|names| names.contains(name.as_bytes()))
    }
}

struct Search<'a> {
    doc: &'a PdfDocument,
    left: usize,
    open: Vec<Content>,
    /// The streams opened so far, each with the owner of its resources and with `listed`. A form that draws
    /// itself is opened once. ~keep
    opened: AHashSet<(ObjectRef, ObjectRef, bool)>,
}

impl<'a> Search<'a> {
    fn new(doc: &'a PdfDocument, left: usize) -> Self {
        Self {
            doc,
            left,
            open: Vec::new(),
            opened: AHashSet::new(),
        }
    }

    fn finds_one(&mut self, index: usize) -> Option<bool> {
        let resources = Resources {
            entries: Rc::new(self.doc.get_page_resources(index).ok()?),
            owner: Some(PAGE),
        };
        self.open.push(Content {
            names: names_in(&self.doc.get_page_content_shared(index).ok()?),
            resources: resources.clone(),
            listed: true,
        });
        for (at, appearance) in self.appearances(index)? {
            self.open(at, &appearance, &resources, false)?;
        }
        while let Some(content) = self.open.pop() {
            if !content.listed && (content.uses("CCF") || content.uses("CCITTFaxDecode")) {
                return Some(true);
            }
            for (at, xobject) in self.resources(&content, "XObject")? {
                let Some(dict) = xobject.as_dict() else { continue };
                if dict.get("Subtype").and_then(Object::as_name) == Some("Form") {
                    self.open(at, &xobject, &content.resources, content.listed)?;
                } else if !content.listed && self.is_ccitt_picture(&xobject)? {
                    return Some(true);
                }
            }
            for (at, pattern) in self.resources(&content, "Pattern")? {
                if matches!(pattern, Object::Stream { .. }) {
                    self.open(at, &pattern, &content.resources, false)?;
                }
            }
            let mut fonts = self.resources(&content, "Font")?;
            for (_, state) in self.resources(&content, "ExtGState")? {
                if let Some(font) = self.entry(&state, "Font")?
                    && let Some(font) = font.as_array().and_then(|font| font.first())
                {
                    fonts.push((font.as_reference(), self.resolve(font)?));
                }
                let Some(mask) = self.entry(&state, "SMask")? else {
                    continue;
                };
                if let Some(group) = mask.as_dict().and_then(|mask| mask.get("G")) {
                    let form = self.resolve(group)?;
                    self.open(group.as_reference(), &form, &content.resources, false)?;
                }
            }
            for (at, font) in fonts {
                let Some(glyphs) = self.entry(&font, "CharProcs")? else {
                    continue;
                };
                let resources = self.resources_of(at, &font, &content.resources)?;
                for glyph in glyphs.as_dict().into_iter().flat_map(HashMap::values) {
                    let stream = self.resolve(glyph)?;
                    self.open(glyph.as_reference(), &stream, &resources, false)?;
                }
            }
        }
        Some(false)
    }

    /// Takes `work` from what is left. `None` when less is left, and then nothing is left.
    fn spend(&mut self, work: usize) -> Option<()> {
        let left = self.left.checked_sub(work);
        self.left = left.unwrap_or(0);
        left.map(|_| ())
    }

    /// A copy of the object that `object` is or refers to.
    fn resolve(&mut self, object: &Object) -> Option<Object> {
        let object = self.doc.resolve_object(object).ok()?;
        self.spend(items_in(&object) * WORK_PER_ITEM)?;
        Some(object)
    }

    /// The value of `key` when `object` is a dictionary or a stream that has it.
    fn entry(&mut self, object: &Object, key: &str) -> Option<Option<Object>> {
        match object.as_dict().and_then(|dict| dict.get(key)) {
            Some(value) => self.resolve(value).map(Some),
            None => Some(None),
        }
    }

    /// The resources of the object `at`, or those that it inherits.
    fn resources_of(&mut self, at: Option<ObjectRef>, object: &Object, inherited: &Resources) -> Option<Resources> {
        let own = self.entry(object, "Resources")?;
        Some(own.map_or_else(
            || inherited.clone(),
            |own| Resources {
                entries: Rc::new(own),
                owner: at,
            },
        ))
    }

    /// Opens the stream `at`, unless it was opened before with the same resources.
    fn open(&mut self, at: Option<ObjectRef>, stream: &Object, inherited: &Resources, listed: bool) -> Option<()> {
        let resources = self.resources_of(at, stream, inherited)?;
        if let (Some(at), Some(owner)) = (at, resources.owner)
            && !self.opened.insert((at, owner, listed))
        {
            return Some(());
        }
        self.spend(WORK_PER_STREAM)?;
        let names = if self.doc.is_encrypted() {
            None
        } else if matches!(stream, Object::Stream { .. }) {
            let content = stream.decode_stream_data().ok()?;
            self.spend(content.len())?;
            let names = names_in(&content);
            self.spend(names.as_ref().map_or(0, |names| names.len()) * WORK_PER_ITEM)?;
            names
        } else {
            Some(AHashSet::new())
        };
        self.open.push(Content {
            names,
            resources,
            listed,
        });
        Some(())
    }

    /// The resources of `kind` that the stream uses.
    fn resources(&mut self, content: &Content, kind: &str) -> Option<Vec<(Option<ObjectRef>, Object)>> {
        let entries = self.entry(&content.resources.entries, kind)?;
        let entries = entries.as_ref().and_then(Object::as_dict).into_iter().flatten();
        let used = entries.filter(|(name, _)| content.uses(name));
        used.map(|(_, entry)| Some((entry.as_reference(), self.resolve(entry)?)))
            .collect()
    }

    /// The normal appearances of the annotations of a page, in each of their states.
    fn appearances(&mut self, index: usize) -> Option<Vec<(Option<ObjectRef>, Object)>> {
        let page = self.doc.get_page(index).ok()?;
        let annotations = self.entry(&page, "Annots")?;
        let mut found = Vec::new();
        for annotation in annotations.as_ref().and_then(Object::as_array).into_iter().flatten() {
            let annotation = self.resolve(annotation)?;
            let Some(appearance) = self.entry(&annotation, "AP")? else {
                continue;
            };
            let Some(at) = appearance.as_dict().and_then(|appearance| appearance.get("N")) else {
                continue;
            };
            let normal = self.resolve(at)?;
            if let Object::Dictionary(states) = &normal {
                for state in states.values() {
                    found.push((state.as_reference(), self.resolve(state)?));
                }
            } else {
                found.push((at.as_reference(), normal));
            }
        }
        Some(found)
    }

    fn is_ccitt_picture(&mut self, picture: &Object) -> Option<bool> {
        if self.names_ccitt(picture)? {
            return Some(true);
        }
        for key in ["Mask", "SMask"] {
            if let Some(mask) = self.entry(picture, key)?
                && self.names_ccitt(&mask)?
            {
                return Some(true);
            }
        }
        Some(false)
    }

    fn names_ccitt(&mut self, stream: &Object) -> Option<bool> {
        let Some(filter) = self.entry(stream, "Filter")? else {
            return Some(false);
        };
        let filters = filter
            .as_array()
            .map_or(std::slice::from_ref(&filter), |filters| &filters[..]);
        for filter in filters {
            if matches!(self.resolve(filter)?.as_name(), Some("CCITTFaxDecode" | "CCF")) {
                return Some(true);
            }
        }
        Some(false)
    }
}

/// The objects that a copy of `object` holds, itself included.
fn items_in(object: &Object) -> usize {
    let inner: usize = match object {
        Object::Array(items) => items.iter().map(items_in).sum(),
        Object::Dictionary(dict) | Object::Stream { dict, .. } => dict.values().map(items_in).sum(),
        Object::String(bytes) => bytes.len() / WORK_PER_ITEM,
        _ => 0,
    };
    1 + inner
}

/// The names in a content stream. `None` when one of them is written with an escape.
fn names_in(content: &[u8]) -> Option<AHashSet<Vec<u8>>> {
    let is_end = |byte: &u8| byte.is_ascii_whitespace() || b"\0()<>[]{}/%".contains(byte);
    content
        .split(|&byte| byte == b'/')
        .skip(1)
        .map(|rest| &rest[..rest.iter().position(is_end).unwrap_or(rest.len())])
        .map(|name| (!name.contains(&b'#')).then(|| name.to_vec()))
        .collect()
}

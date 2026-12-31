//! CCITT pictures that a render of a page draws and the list of its pictures leaves out.
//!
//! The list holds the pictures of the page content, of its forms and of their masks. A render also draws the
//! appearance of an annotation, a tiling pattern, the group of a soft mask and the glyphs of a Type 3 font.

use ahash::{AHashMap, AHashSet};
use std::collections::HashMap;
use std::rc::Rc;
use xberg_native_pdf::object::{Object, ObjectRef};
use xberg_native_pdf::{Error, PdfDocument};

/// The work that the search spends on one page, in units of about one byte. A page that needs more counts as one
/// that may draw such a picture.
pub(super) const MAX_WORK: usize = 64 * 1024 * 1024;
/// The work of an opened stream beside the bytes of its content.
const WORK_PER_STREAM: usize = 16 * 1024;
/// The work of an object that is copied, or of a name that is kept: about the memory that it takes beside the bytes
/// of its text.
const WORK_PER_ITEM: usize = 64;
/// The owner of the resources of the page. No object has the number 0. ~keep
const PAGE: ObjectRef = ObjectRef { id: 0, generation: 0 };

/// Whether page `index` may draw a CCITT picture that `page_image_handles` does not list. The work for a page that
/// may is taken from `left_for_refused`, which the pages of a document share.
///
/// A page that cannot be read counts as one that may. The check does not measure a page with a form that draws
/// itself; the page keeps its old result.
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

/// An opened stream, the owner of its resources, and whether the list holds its pictures.
type Opened = (ObjectRef, ObjectRef, bool);

struct Content {
    /// `None` for the content of the page, and for a stream or resources without a number.
    key: Option<Opened>,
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
    /// The streams opened so far. Each one is opened once. ~keep
    opened: AHashSet<Opened>,
    /// The stream that the search looks through.
    current: Option<Opened>,
    /// Each opened stream with the streams that it draws.
    draws: AHashMap<Opened, Vec<Opened>>,
}

impl<'a> Search<'a> {
    fn new(doc: &'a PdfDocument, left: usize) -> Self {
        Self {
            doc,
            left,
            open: Vec::new(),
            opened: AHashSet::new(),
            current: None,
            draws: AHashMap::new(),
        }
    }

    fn finds_one(&mut self, index: usize) -> Option<bool> {
        let entries = self.doc.get_page_resources(index).ok()?;
        self.spend(work_of_copy(&entries))?;
        let resources = Resources {
            entries: Rc::new(entries),
            owner: Some(PAGE),
        };
        let names = self.names_in(&self.doc.get_page_content_shared(index).ok()?)?;
        self.open.push(Content {
            key: None,
            names,
            resources: resources.clone(),
            listed: true,
        });
        for (at, appearance) in self.appearances(index)? {
            self.open(at, &appearance, &resources, false)?;
        }
        while let Some(content) = self.open.pop() {
            self.current = content.key;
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
        Some(self.has_ring())
    }

    /// Whether a stream draws itself, directly or through others. Takes away each stream that no other one draws,
    /// until none is left or each one that is left is drawn by another.
    fn has_ring(&mut self) -> bool {
        let mut drawn: AHashMap<Opened, usize> = AHashMap::new();
        for &stream in self.draws.values().flatten() {
            *drawn.entry(stream).or_default() += 1;
        }
        let mut free: Vec<Opened> = self
            .draws
            .keys()
            .filter(|key| !drawn.contains_key(key))
            .copied()
            .collect();
        while let Some(stream) = free.pop() {
            for inner in self.draws.remove(&stream).into_iter().flatten() {
                if let Some(times) = drawn.get_mut(&inner) {
                    *times -= 1;
                    if *times == 0 {
                        drawn.remove(&inner);
                        free.push(inner);
                    }
                }
            }
        }
        !drawn.is_empty()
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
        self.spend(work_of_copy(&object))?;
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
        let key = at.zip(resources.owner).map(|(at, owner)| (at, owner, listed));
        if let Some(key) = key {
            if let Some(current) = self.current {
                self.draws.entry(current).or_default().push(key);
            }
            if !self.opened.insert(key) {
                return Some(());
            }
        }
        self.spend(WORK_PER_STREAM)?;
        let names = if matches!(stream, Object::Stream { .. }) {
            let content = self.decode(stream)?;
            self.names_in(&content)?
        } else {
            Some(AHashSet::new())
        };
        self.open.push(Content {
            key,
            names,
            resources,
            listed,
        });
        Some(())
    }

    /// The content of `stream`, under the limits of the document and no longer than the work that is left. A stream
    /// that passes a limit costs what the decoder may have written before it stopped.
    fn decode(&mut self, stream: &Object) -> Option<Vec<u8>> {
        let limits = self.doc.limits();
        let longest = match limits.max_decompressed_size {
            0 => self.left,
            size => size.min(self.left),
        };
        // The decoder reads 0 as no limit. ~keep
        let bounded = limits.clone().with_max_decompressed_size(longest.max(1));
        match stream.decode_stream_data_with_limits(&bounded) {
            Ok(content) => {
                self.spend(content.len())?;
                Some(content)
            }
            Err(Error::LimitExceeded { .. }) => {
                let written = match (stream, limits.max_decompression_ratio) {
                    (Object::Stream { data, .. }, ratio @ 1..) => data.len().saturating_mul(ratio as usize),
                    _ => longest,
                };
                self.spend(written.min(longest))?;
                None
            }
            Err(_) => None,
        }
    }

    /// The names in a content stream. The inner value is `None` when one of them is written with an escape.
    fn names_in(&mut self, content: &[u8]) -> Option<Option<AHashSet<Vec<u8>>>> {
        let is_end = |byte: &u8| byte.is_ascii_whitespace() || b"\0()<>[]{}/%".contains(byte);
        let mut names = AHashSet::new();
        for rest in content.split(|&byte| byte == b'/').skip(1) {
            let name = &rest[..rest.iter().position(is_end).unwrap_or(rest.len())];
            if name.contains(&b'#') {
                return Some(None);
            }
            if !names.contains(name) {
                self.spend(WORK_PER_ITEM + name.len())?;
                names.insert(name.to_vec());
            }
        }
        Some(Some(names))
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
        self.spend(work_of_copy(&page))?;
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

/// The work of a copy of `object`: its objects, and the bytes of its strings, names and keys.
fn work_of_copy(object: &Object) -> usize {
    let inner: usize = match object {
        Object::Array(items) => items.iter().map(work_of_copy).sum(),
        Object::Dictionary(dict) | Object::Stream { dict, .. } => {
            dict.iter().map(|(key, value)| key.len() + work_of_copy(value)).sum()
        }
        Object::String(bytes) => bytes.len(),
        Object::Name(name) => name.len(),
        _ => 0,
    };
    WORK_PER_ITEM + inner
}

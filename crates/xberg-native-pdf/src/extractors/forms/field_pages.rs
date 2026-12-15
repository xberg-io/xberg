//! Which page each form field sits on.

use super::{FormExtractor, FormField, MAX_FIELD_DEPTH};
use crate::document::PdfDocument;
use crate::object::{Object, ObjectRef};
use std::collections::HashMap;

/// The pages that the widgets of one field subtree sit on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Placement {
    /// No widget seen yet: the identity of `merge`.
    Empty,
    Page(usize),
    /// A widget on no page, widgets on different pages, or a subtree that could not be read.
    Unresolved,
}

impl Placement {
    fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::Empty, other) => other,
            (this, Self::Empty) => this,
            (this, other) if this == other => this,
            _ => Self::Unresolved,
        }
    }
}

struct PageLookup<'a> {
    doc: &'a PdfDocument,
    pages: HashMap<ObjectRef, usize>,
    /// Built on the first widget placed.
    annotated: Option<HashMap<ObjectRef, usize>>,
    /// Also ends a `/Kids` cycle: a field reads as `Unresolved` while its subtree is walked, so a
    /// field that reaches itself through its kids gets no page.
    placements: HashMap<ObjectRef, Placement>,
}

impl PageLookup<'_> {
    fn place(&mut self, field: ObjectRef, depth: usize) -> Placement {
        if let Some(placement) = self.placements.get(&field) {
            return *placement;
        }
        if depth > MAX_FIELD_DEPTH {
            return Placement::Unresolved;
        }
        self.placements.insert(field, Placement::Unresolved);
        let placement = self.read_placement(field, depth);
        self.placements.insert(field, placement);
        placement
    }

    fn read_placement(&mut self, field: ObjectRef, depth: usize) -> Placement {
        let Ok(object) = self.doc.load_object_shared(field) else {
            return Placement::Unresolved;
        };
        let Some(dict) = object.as_dict() else {
            return Placement::Unresolved;
        };
        let kids = dict
            .get("Kids")
            .and_then(|kids| FormExtractor::resolve_object(self.doc, kids).ok());
        if let Some(kids) = kids.as_ref().and_then(Object::as_array).filter(|kids| !kids.is_empty()) {
            return kids
                .iter()
                .filter_map(Object::as_reference)
                .fold(Placement::Empty, |placement, kid| {
                    placement.merge(self.place(kid, depth + 1))
                });
        }
        // `/P` is optional and some writers set it to the wrong page, so it only backs up `/Annots`.
        self.annotated_page(field)
            .or_else(|| {
                dict.get("P")
                    .and_then(Object::as_reference)
                    .and_then(|page| self.pages.get(&page).copied())
            })
            .map_or(Placement::Unresolved, Placement::Page)
    }

    /// The first page whose `/Annots` holds `widget`.
    fn annotated_page(&mut self, widget: ObjectRef) -> Option<usize> {
        let doc = self.doc;
        self.annotated
            .get_or_insert_with(|| annotation_pages(doc))
            .get(&widget)
            .copied()
    }
}

fn annotation_pages(doc: &PdfDocument) -> HashMap<ObjectRef, usize> {
    let mut pages = HashMap::new();
    for index in 0..doc.page_count().unwrap_or(0) {
        let Ok(page) = doc.get_page_shared(index) else {
            continue;
        };
        let Some(annotations) = page.as_dict().and_then(|dict| dict.get("Annots")) else {
            continue;
        };
        let Ok(Object::Array(annotations)) = FormExtractor::resolve_object(doc, annotations) else {
            continue;
        };
        for reference in annotations.iter().filter_map(Object::as_reference) {
            pages.entry(reference).or_insert(index);
        }
    }
    pages
}

impl FormExtractor {
    /// The 0-based page of each field in `fields`, in the same order.
    ///
    /// A widget is on the page whose `/Annots` holds it, otherwise on the page its `/P` names. A
    /// field with several widgets has a page only when they all share it.
    pub fn field_page_indices(doc: &PdfDocument, fields: &[FormField]) -> Vec<Option<usize>> {
        if fields.is_empty() {
            return Vec::new();
        }
        let mut lookup = PageLookup {
            doc,
            pages: doc.page_indices_by_ref(),
            annotated: None,
            placements: HashMap::new(),
        };
        fields
            .iter()
            .map(|field| match lookup.place(field.object_ref?, 0) {
                Placement::Page(index) => Some(index),
                Placement::Empty | Placement::Unresolved => None,
            })
            .collect()
    }
}

//! Which page each form field sits on.

use super::{FormExtractor, FormField};
use crate::document::PdfDocument;
use crate::object::{Object, ObjectRef};
use std::collections::HashMap;

struct PageLookup<'a> {
    doc: &'a PdfDocument,
    pages: HashMap<ObjectRef, usize>,
    /// Built on the first widget placed.
    annotated: Option<HashMap<ObjectRef, usize>>,
}

impl PageLookup<'_> {
    fn place(&mut self, field: ObjectRef) -> Option<usize> {
        let object = self.doc.load_object_shared(field).ok()?;
        let dict = object.as_dict()?;
        // A field with kids has no widget of its own, so it has no page; each kid is its own row.
        let has_kids = dict
            .get("Kids")
            .and_then(|kids| FormExtractor::resolve_object(self.doc, kids).ok())
            .is_some_and(|kids| kids.as_array().is_some_and(|kids| !kids.is_empty()));
        if has_kids {
            return None;
        }
        // `/P` is optional and some writers set it to the wrong page, so it only backs up `/Annots`.
        self.annotated_page(field).or_else(|| {
            dict.get("P")
                .and_then(Object::as_reference)
                .and_then(|page| self.pages.get(&page).copied())
        })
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
    /// field with kids has no widget of its own and no page.
    pub fn field_page_indices(doc: &PdfDocument, fields: &[FormField]) -> Vec<Option<usize>> {
        if fields.is_empty() {
            return Vec::new();
        }
        let mut lookup = PageLookup {
            doc,
            pages: doc.page_indices_by_ref(),
            annotated: None,
        };
        fields.iter().map(|field| lookup.place(field.object_ref?)).collect()
    }
}

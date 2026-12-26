//! Which tables survive when the pages an OCR read brought are merged into a document.

use crate::types::internal::{ElementKind, InternalDocument};

use super::super::ocr;

pub(in crate::extractors::pdf) fn replace_tables_with_ocr_output(
    tables: &mut Vec<crate::types::Table>,
    mut ocr_tables: Vec<crate::types::Table>,
) {
    if ocr_tables.is_empty() {
        return;
    }

    ocr_tables.sort_by_key(|table| table.page_number);
    *tables = ocr_tables;
}

/// Merges the OCR pages into `doc`. On a page whose OCR read brings tables, those replace the
/// document's own, as `merge_mixed_ocr_tables` does for the tables of the pages; a page where
/// OCR found none keeps its native tables.
pub(super) fn merge_structured_pages_replacing_tables(
    doc: &mut InternalDocument,
    ocr_results: &ahash::AHashMap<u32, String>,
    structured_pages: &ahash::AHashMap<u32, InternalDocument>,
) {
    let retabled: ahash::AHashSet<u32> = structured_pages
        .iter()
        .filter(|(page, read)| {
            !read.tables.is_empty() && ocr_results.get(*page).is_some_and(|text| !text.trim().is_empty())
        })
        .map(|(&page, _)| page)
        .collect();
    let native_count = doc.tables.len();
    // The merge drops the elements of a replaced page, so a superseded table's element must name
    // its page.
    for element in &mut doc.elements {
        if let ElementKind::Table { table_index } = element.kind
            && let Some(table) = doc.tables.get(table_index as usize)
            && retabled.contains(&table.page_number)
        {
            element.page = Some(table.page_number);
        }
    }
    ocr::merge_structured_ocr_pages_into_internal_document(doc, ocr_results, structured_pages);

    let mut kept = 0u32;
    let new_indices: Vec<Option<u32>> = doc
        .tables
        .iter()
        .enumerate()
        .map(|(index, table)| {
            if index < native_count && retabled.contains(&table.page_number) {
                return None;
            }
            kept += 1;
            Some(kept - 1)
        })
        .collect();
    let mut indices = new_indices.iter();
    doc.tables.retain(|_| indices.next().is_some_and(Option::is_some));
    for element in &mut doc.elements {
        if let ElementKind::Table { table_index } = &mut element.kind
            && let Some(&Some(new_index)) = new_indices.get(*table_index as usize)
        {
            *table_index = new_index;
        }
    }
}

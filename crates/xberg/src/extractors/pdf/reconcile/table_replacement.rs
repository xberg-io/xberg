//! Which tables survive when the pages an OCR read brought are merged into a document.

use crate::types::internal::{ElementKind, InternalDocument};

use super::super::mixed_tables::is_read_again;
use super::super::ocr;

pub(in crate::extractors::pdf) fn replace_tables_with_ocr_output(
    tables: &mut Vec<crate::types::Table>,
    mut ocr_tables: Vec<crate::types::Table>,
) {
    if ocr_tables.is_empty() {
        return;
    }

    // A page whose text layer already has a native table keeps it: the OCR read's table can depend
    // on the engine build or machine, and the text-layer values are the ones the page prints.
    let native_pages: ahash::AHashSet<u32> = tables.iter().map(|table| table.page_number).collect();
    ocr_tables.retain(|table| !native_pages.contains(&table.page_number));
    if ocr_tables.is_empty() {
        return;
    }
    ocr_tables.sort_by_key(|table| table.page_number);
    tables.extend(ocr_tables);
    tables.sort_by_key(|table| table.page_number);
}

/// Merges the OCR pages into `doc`. A native table whose place a table of the page's read covers gives way
/// to it, as `merge_mixed_ocr_tables` does for the tables of the pages; every other native table stays, also
/// beside a table that OCR read elsewhere on the page.
pub(super) fn merge_structured_pages_replacing_tables(
    doc: &mut InternalDocument,
    ocr_results: &ahash::AHashMap<u32, String>,
    structured_pages: &ahash::AHashMap<u32, InternalDocument>,
) {
    let superseded: Vec<bool> = doc
        .tables
        .iter()
        .map(|table| {
            let page = table.page_number;
            ocr_results.get(&page).is_some_and(|text| !text.trim().is_empty())
                && structured_pages
                    .get(&page)
                    .is_some_and(|read| is_read_again(table, &read.tables))
        })
        .collect();
    let is_superseded = |index: usize| superseded.get(index).copied().unwrap_or(false);
    // The merge drops the elements of a replaced page, so a superseded table's element must name
    // its page.
    for element in &mut doc.elements {
        if let ElementKind::Table { table_index } = element.kind
            && is_superseded(table_index as usize)
        {
            element.page = Some(doc.tables[table_index as usize].page_number);
        }
    }
    ocr::merge_structured_ocr_pages_into_internal_document(doc, ocr_results, structured_pages);

    let mut kept = 0u32;
    let new_indices: Vec<Option<u32>> = (0..doc.tables.len())
        .map(|index| {
            if is_superseded(index) {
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

//! Which tables survive when the pages an OCR read brought are merged into a document.

use crate::types::Table;
use crate::types::internal::table_grid::{TableIdentity, identity};
use crate::types::internal::{ElementKind, InternalDocument};
use std::collections::VecDeque;

use super::super::mixed_tables::is_read_again;
use super::super::ocr;

/// Number the two projections of a whole-document OCR read before either is copied to the output.
pub(super) fn number_whole_document_ocr_tables(native: &[Table], read: &mut [Table], document: &mut [Table]) {
    let reserved: ahash::AHashSet<&str> = native.iter().filter_map(|table| table.table_id.as_deref()).collect();
    let mut matched = vec![false; read.len()];
    let mut order = {
        let mut by_identity = ahash::AHashMap::<TableIdentity<'_>, VecDeque<usize>>::new();
        for (index, table) in read.iter().enumerate() {
            by_identity.entry(identity(table)).or_default().push_back(index);
        }

        // Assembly may reorder tables on a page. Use its reading order and pair copies by their
        // grid, consuming each occurrence once, independently of its old page-local ID.
        document
            .iter()
            .enumerate()
            .map(|(index, table)| {
                let copy = by_identity.get_mut(&identity(table)).and_then(VecDeque::pop_front);
                if let Some(copy) = copy {
                    matched[copy] = true;
                }
                (table.page_number, Some(index), copy)
            })
            .collect::<Vec<_>>()
    };
    order.extend(
        read.iter()
            .enumerate()
            .filter(|(index, _)| !matched[*index])
            .map(|(index, table)| (table.page_number, None, Some(index))),
    );
    order.sort_by_key(|&(page, _, _)| page);

    let mut next = 1usize..;
    for (_, document_index, read_index) in order {
        let document_id = document_index.map(|index| &mut document[index].table_id);
        let read_id = read_index.map(|index| &mut read[index].table_id);
        if document_id.as_deref().is_none_or(Option::is_none) && read_id.as_deref().is_none_or(Option::is_none) {
            continue;
        }
        let id = next
            .by_ref()
            .map(|number| format!("table-{number}"))
            .find(|id| !reserved.contains(id.as_str()))
            .expect("an unused OCR table ID");
        for target in document_id.into_iter().chain(read_id) {
            *target = Some(id.clone());
        }
    }
}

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
    order_tables_by_page(doc);
}

/// Put the tables in page order after the merge appended OCR tables to the native ones, remapping
/// every element's table index to the moved table.
fn order_tables_by_page(doc: &mut InternalDocument) {
    let mut order: Vec<usize> = (0..doc.tables.len()).collect();
    order.sort_by_key(|&index| doc.tables[index].page_number);
    if order.iter().enumerate().all(|(position, &index)| position == index) {
        return;
    }
    let mut moved_to = vec![0u32; doc.tables.len()];
    for (new_index, &old_index) in order.iter().enumerate() {
        moved_to[old_index] = new_index as u32;
    }
    let mut old_tables: Vec<Option<crate::types::Table>> =
        std::mem::take(&mut doc.tables).into_iter().map(Some).collect();
    doc.tables = order
        .into_iter()
        .map(|old_index| old_tables[old_index].take().expect("each table is placed once"))
        .collect();
    for element in &mut doc.elements {
        if let ElementKind::Table { table_index } = &mut element.kind
            && let Some(&new_index) = moved_to.get(*table_index as usize)
        {
            *table_index = new_index;
        }
    }
}

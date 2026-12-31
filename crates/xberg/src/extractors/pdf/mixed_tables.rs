use super::InternalDocument;
use crate::types::Table;

/// Replace native tables only where an accepted OCR table covers them.
/// Number the accepted OCR originals after identifying the retained native tables, before either
/// the page projection or the structured document copies the OCR tables.
pub(super) fn merge_mixed_ocr_tables(
    tables: &mut Vec<Table>,
    structured_pages: &mut ahash::AHashMap<u32, InternalDocument>,
    retained_document_ids: ahash::AHashSet<&str>,
) {
    let mut pages = structured_pages.iter_mut().collect::<Vec<_>>();
    pages.sort_unstable_by_key(|(page, _)| **page);
    let mut read = pages
        .into_iter()
        .flat_map(|(_, page)| page.tables.iter_mut())
        .collect::<Vec<_>>();
    if read.is_empty() {
        return;
    }

    read.sort_by_key(|table| table.page_number);
    tables.retain(|table| !is_read_again(table, read.iter().map(|table| &**table)));
    let reserved = tables
        .iter()
        .filter_map(|table| table.table_id.as_deref())
        .chain(retained_document_ids)
        .collect();
    for (table, id) in read
        .iter_mut()
        .filter(|table| table.table_id.is_some())
        .zip(ocr_table_ids(reserved))
    {
        table.table_id = Some(id);
    }
    tables.extend(read.into_iter().map(|table| table.clone()));
    tables.sort_by_key(|table| table.page_number);
}

pub(super) fn ocr_table_ids(reserved: ahash::AHashSet<&str>) -> impl Iterator<Item = String> + '_ {
    (1usize..)
        .map(|number| format!("table-{number}"))
        .filter(move |id| !reserved.contains(id.as_str()))
}

/// The structured merge only replaces tables of pages that have an accepted nonempty transcript.
pub(super) fn replaced_in_mixed_document(
    table: &Table,
    results: Option<&ahash::AHashMap<u32, String>>,
    structured_pages: &ahash::AHashMap<u32, InternalDocument>,
) -> bool {
    let page = table.page_number;
    results
        .and_then(|results| results.get(&page))
        .is_some_and(|text| !text.trim().is_empty())
        && structured_pages
            .get(&page)
            .is_some_and(|read| is_read_again(table, &read.tables))
}

/// Whether tables that OCR read cover at least half of the place of the native table `table` on its page.
///
/// Both kinds of box are in page points. Without a box there is no place to compare, and any table that was
/// read on the page counts. ~keep
pub(super) fn is_read_again<'a>(table: &Table, read: impl IntoIterator<Item = &'a Table>) -> bool {
    const MIN_COVERED_SHARE: f64 = 0.5;
    let place = table
        .bounding_box
        .map(|bbox| (bbox, (bbox.x1 - bbox.x0) * (bbox.y1 - bbox.y0)));
    let mut covered = 0.0;
    for read in read.into_iter().filter(|read| read.page_number == table.page_number) {
        let (Some((own, area)), Some(other)) = (place, read.bounding_box) else {
            return true;
        };
        let width = (own.x1.min(other.x1) - own.x0.max(other.x0)).max(0.0);
        let height = (own.y1.min(other.y1) - own.y0.max(other.y0)).max(0.0);
        covered += width * height;
        if covered >= area * MIN_COVERED_SHARE {
            return true;
        }
    }
    false
}

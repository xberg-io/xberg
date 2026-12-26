use super::{InternalDocument, accepted_mixed_ocr_tables};

/// Replace native tables only on pages for which OCR supplied accepted tables (GH#1670).
/// Keep independently extracted native tables elsewhere, including pages whose text OCR replaced:
/// no OCR table is not evidence that native geometry is invalid. Such pages may expose OCR text
/// alongside native table cells; mixed extraction does not guarantee agreement between the two.
/// A native table goes only where a table of the read covers it: a read can find one of two tables, and
/// specks at the edge of a scan can read as a table.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(super) fn merge_mixed_ocr_tables(
    tables: &mut Vec<crate::types::Table>,
    structured_pages: &ahash::AHashMap<u32, InternalDocument>,
) {
    let mut ocr_tables = accepted_mixed_ocr_tables(structured_pages);
    if ocr_tables.is_empty() {
        return;
    }

    ocr_tables.sort_by_key(|table| table.page_number);
    tables.retain(|table| !is_read_again(table, ocr_tables.iter()));
    tables.extend(ocr_tables);
    tables.sort_by_key(|table| table.page_number);
}

/// Whether tables that OCR read cover at least half of the place of the native table `table` on its page.
///
/// Both kinds of box are in page points. Without a box there is no place to compare, and any table that was
/// read on the page counts. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(super) fn is_read_again<'a>(
    table: &crate::types::Table,
    read: impl IntoIterator<Item = &'a crate::types::Table>,
) -> bool {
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

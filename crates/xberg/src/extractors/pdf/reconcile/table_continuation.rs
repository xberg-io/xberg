//! Gives the parts of one table that runs over a page break the same [`Table::table_id`].
//!
//! A wrong link is worse than a missing one, so every condition that the document cannot decide
//! leaves the ids as they are.

use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
use crate::types::{BoundingBox, ContentLayer, ExtractionMethod, PdfPageCoordinateFrame, Table};

/// How far the left or right edges of two parts, or the boxes of two tables on one page, may differ.
const EDGE_TOLERANCE_PTS: f64 = 3.0;

#[derive(Clone, Copy)]
enum PageEdge {
    First,
    Last,
}

/// Gives a table the id of the last table of the page before it when it continues that table.
///
/// Pages that OCR read are left alone: their element boxes and headings are not exact enough.
pub(super) fn link_continued_tables(
    doc: &mut InternalDocument,
    frames: &[PdfPageCoordinateFrame],
    extraction_method: ExtractionMethod,
    ocr_pages: &[u32],
) {
    if extraction_method == ExtractionMethod::Ocr {
        return;
    }
    let positions = table_positions(doc);
    let mut pages: Vec<u32> = doc.tables.iter().map(|table| table.page_number).collect();
    pages.sort_unstable();
    pages.dedup();

    // The first part of the chain a linked table belongs to: it holds the header. ~keep
    let mut heads = ahash::AHashMap::<usize, usize>::new();
    for page in pages {
        let next_page = page.saturating_add(1);
        if ocr_pages.contains(&page) || ocr_pages.contains(&next_page) {
            continue;
        }
        let (Some(upper), Some(lower)) = (
            edge_table(&doc.tables, &positions, page, PageEdge::Last),
            edge_table(&doc.tables, &positions, next_page, PageEdge::First),
        ) else {
            continue;
        };
        let head = heads.get(&upper).copied().unwrap_or(upper);
        if doc.tables[upper].table_id.is_none()
            || doc.tables[lower].table_id.is_none()
            || !edges_agree(&doc.tables[upper], &doc.tables[lower], frames)
            || !rows_continue(&doc.tables[head], &doc.tables[upper], &doc.tables[lower])
            || !flow_is_clear(doc, &positions, upper, lower)
        {
            continue;
        }
        doc.tables[lower].table_id = doc.tables[upper].table_id.clone();
        heads.insert(lower, head);
    }
}

/// The element position of each table, when exactly one element shows it.
fn table_positions(doc: &InternalDocument) -> Vec<Option<usize>> {
    let mut found = vec![(0usize, 0usize); doc.tables.len()];
    for (position, element) in doc.elements.iter().enumerate() {
        if let ElementKind::Table { table_index } = element.kind
            && let Some(entry) = found.get_mut(table_index as usize)
        {
            *entry = (entry.0 + 1, position);
        }
    }
    found
        .into_iter()
        .map(|(count, position)| (count == 1).then_some(position))
        .collect()
}

/// The table that both the page flow and the geometry put first or last on `page`.
fn edge_table(tables: &[Table], positions: &[Option<usize>], page: u32, edge: PageEdge) -> Option<usize> {
    let mut on_page = Vec::new();
    for (index, table) in tables.iter().enumerate() {
        if table.page_number == page {
            on_page.push((positions[index]?, index, table.bounding_box?));
        }
    }
    let &(_, chosen, bounds) = match edge {
        PageEdge::First => on_page.iter().min_by_key(|entry| entry.0)?,
        PageEdge::Last => on_page.iter().max_by_key(|entry| entry.0)?,
    };
    on_page
        .iter()
        .filter(|(_, index, _)| *index != chosen)
        .all(|(_, _, other)| match edge {
            PageEdge::First => other.y1 <= bounds.y0 + EDGE_TOLERANCE_PTS,
            PageEdge::Last => other.y0 >= bounds.y1 - EDGE_TOLERANCE_PTS,
        })
        .then_some(chosen)
}

/// Whether both tables have their left and right edges at the same place on their page.
fn edges_agree(upper: &Table, lower: &Table, frames: &[PdfPageCoordinateFrame]) -> bool {
    let on_page = |table: &Table| {
        let frame = frames.iter().find(|frame| frame.page_number == table.page_number)?;
        // On a turned page the x axis of the box is not the horizontal of the page. ~keep
        if frame.clockwise_rotation != 0 {
            return None;
        }
        let bounds = table.bounding_box?;
        let origin = f64::from(frame.origin_x);
        Some((bounds.x0 - origin, bounds.x1 - origin))
    };
    let (Some(upper), Some(lower)) = (on_page(upper), on_page(lower)) else {
        return false;
    };
    (upper.0 - lower.0).abs() <= EDGE_TOLERANCE_PTS && (upper.1 - lower.1).abs() <= EDGE_TOLERANCE_PTS
}

fn column_count(table: &Table) -> Option<usize> {
    let count = table.cells.first()?.len();
    (count > 0 && table.cells.iter().all(|row| row.len() == count)).then_some(count)
}

/// Whether `lower` repeats the header of the chain or, when one side declares no header, carries on
/// with the cell types of the last row of `upper`.
fn rows_continue(head: &Table, upper: &Table, lower: &Table) -> bool {
    if column_count(upper).is_none() || column_count(upper) != column_count(lower) {
        return false;
    }
    let (Some(header), Some(last), Some(first)) = (head.cells.first(), upper.cells.last(), lower.cells.first()) else {
        return false;
    };
    let repeats_header = head.has_header
        && header.iter().any(|cell| !cell.trim().is_empty())
        && header
            .iter()
            .map(|cell| cell.trim())
            .eq(first.iter().map(|cell| cell.trim()));
    if repeats_header {
        return true;
    }
    if head.has_header_row() && lower.has_header_row() {
        return false;
    }
    cell_types_continue(last, first)
}

#[derive(PartialEq)]
enum CellType {
    Empty,
    Figure,
    Text,
}

fn cell_type(cell: &str) -> CellType {
    let cell = cell.trim();
    if cell.is_empty() {
        CellType::Empty
    } else if cell.chars().any(char::is_numeric) && !cell.chars().any(char::is_alphabetic) {
        CellType::Figure
    } else {
        CellType::Text
    }
}

/// An empty cell says nothing. Columns of text alone say nothing either, because unrelated tables
/// share them, so at least one column of figures has to carry on.
fn cell_types_continue(last: &[String], first: &[String]) -> bool {
    let mut figures = false;
    for (above, below) in last.iter().zip(first) {
        match (cell_type(above), cell_type(below)) {
            (CellType::Empty, _) | (_, CellType::Empty) => {}
            (above, below) if above != below => return false,
            (above, _) => figures |= above == CellType::Figure,
        }
    }
    figures
}

/// Whether the element is body content: not page furniture, a footnote or a structural marker.
fn is_body_content(element: &InternalElement) -> bool {
    !matches!(
        element.layer,
        ContentLayer::Header | ContentLayer::Footer | ContentLayer::Footnote
    ) && !matches!(
        element.kind,
        ElementKind::PageBreak
            | ElementKind::ListStart { .. }
            | ElementKind::ListEnd
            | ElementKind::QuoteStart
            | ElementKind::QuoteEnd
            | ElementKind::GroupStart
            | ElementKind::GroupEnd
    )
}

/// Whether no body content lies between the end of `upper` and the start of `lower`, in the element
/// stream or on either page.
fn flow_is_clear(doc: &InternalDocument, positions: &[Option<usize>], upper: usize, lower: usize) -> bool {
    let (Some(start), Some(end)) = (positions[upper], positions[lower]) else {
        return false;
    };
    let (upper, lower) = (&doc.tables[upper], &doc.tables[lower]);
    let (Some(upper_box), Some(lower_box)) = (upper.bounding_box, lower.bounding_box) else {
        return false;
    };
    let Some(between) = doc.elements.get(start + 1..end) else {
        return false;
    };
    if between.iter().any(is_body_content) {
        return false;
    }
    let middle = |bounds: BoundingBox| (bounds.y0 + bounds.y1) / 2.0;
    doc.elements
        .iter()
        .filter(|element| is_body_content(element) && !matches!(element.kind, ElementKind::Table { .. }))
        .all(|element| match element.page {
            // Text that names no page can lie on either of the two. ~keep
            None => false,
            Some(page) if page == upper.page_number => {
                element.bbox.is_some_and(|bounds| middle(bounds) >= upper_box.y0)
            }
            Some(page) if page == lower.page_number => {
                element.bbox.is_some_and(|bounds| middle(bounds) <= lower_box.y1)
            }
            _ => true,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: [&str; 3] = ["Item", "Count", "Price"];

    fn frames(pages: u32) -> Vec<PdfPageCoordinateFrame> {
        (1..=pages)
            .filter_map(|page| PdfPageCoordinateFrame::from_media_box(page, 0.0, 0.0, 612.0, 792.0, 0))
            .collect()
    }

    fn bounds(x0: f64, y0: f64, x1: f64, y1: f64) -> BoundingBox {
        BoundingBox { x0, y0, x1, y1 }
    }

    fn table(page: u32, number: usize, rows: &[&[&str]]) -> Table {
        Table {
            cells: rows
                .iter()
                .map(|row| row.iter().map(|cell| (*cell).to_owned()).collect())
                .collect(),
            page_number: page,
            bounding_box: Some(bounds(72.0, 72.0, 540.0, 720.0)),
            table_id: Some(format!("table-{number}")),
            ..Default::default()
        }
    }

    fn part(page: u32, number: usize) -> Table {
        table(page, number, &[&HEADER, &["Bolt", "4", "1.20"]])
    }

    fn table_element(index: u32, page: u32) -> InternalElement {
        let mut element = InternalElement::text(ElementKind::Table { table_index: index }, "", 0);
        element.page = Some(page);
        element
    }

    fn text_element(kind: ElementKind, page: u32, y0: f64, layer: ContentLayer) -> InternalElement {
        let mut element = InternalElement::text(kind, "Spare parts", 0);
        element.page = Some(page);
        element.bbox = Some(bounds(72.0, y0, 300.0, y0 + 12.0));
        element.layer = layer;
        element
    }

    fn document(tables: Vec<Table>) -> InternalDocument {
        let mut doc = InternalDocument::new("pdf");
        for table in tables {
            let page = table.page_number;
            let index = doc.push_table(table);
            doc.push_element(table_element(index, page));
        }
        doc
    }

    fn linked_ids(doc: &mut InternalDocument, frames: &[PdfPageCoordinateFrame]) -> Vec<String> {
        link_continued_tables(doc, frames, ExtractionMethod::Native, &[]);
        doc.tables.iter().filter_map(|table| table.table_id.clone()).collect()
    }

    #[test]
    fn should_share_one_id_when_the_next_page_repeats_the_header() {
        let mut doc = document(vec![part(1, 1), part(2, 2)]);
        let rows: Vec<_> = doc.tables.iter().map(|table| table.cells.clone()).collect();

        assert_eq!(linked_ids(&mut doc, &frames(2)), ["table-1", "table-1"]);
        assert_eq!(
            doc.tables.iter().map(|table| table.cells.clone()).collect::<Vec<_>>(),
            rows
        );
    }

    #[test]
    fn should_share_one_id_over_three_pages() {
        let headerless = table(3, 3, &[&["Nut", "9", "0.30"]]);
        let mut doc = document(vec![part(1, 1), part(2, 2), headerless]);

        assert_eq!(linked_ids(&mut doc, &frames(3)), ["table-1", "table-1", "table-1"]);
    }

    #[test]
    fn should_compare_edges_from_each_media_box_origin() {
        let mut lower = part(2, 2);
        lower.bounding_box = Some(bounds(82.0, 92.0, 550.0, 740.0));
        let mut doc = document(vec![part(1, 1), lower]);
        let mut pages = frames(1);
        pages.extend(PdfPageCoordinateFrame::from_media_box(2, 10.0, 20.0, 622.0, 812.0, 0));

        assert_eq!(linked_ids(&mut doc, &pages), ["table-1", "table-1"]);
    }

    #[test]
    fn should_not_link_tables_with_another_column_count() {
        let mut doc = document(vec![part(1, 1), table(2, 2, &[&["Item", "Count"], &["Nut", "9"]])]);

        assert_eq!(linked_ids(&mut doc, &frames(2)), ["table-1", "table-2"]);
    }

    #[test]
    fn should_not_link_tables_with_shifted_edges() {
        let mut lower = part(2, 2);
        lower.bounding_box = Some(bounds(90.0, 72.0, 558.0, 720.0));
        let mut doc = document(vec![part(1, 1), lower]);

        assert_eq!(linked_ids(&mut doc, &frames(2)), ["table-1", "table-2"]);
    }

    #[test]
    fn should_not_link_across_a_heading() {
        let mut doc = document(vec![part(1, 1), part(2, 2)]);
        let heading = text_element(ElementKind::Heading { level: 2 }, 2, 740.0, ContentLayer::Body);
        doc.elements.insert(1, heading);

        assert_eq!(linked_ids(&mut doc, &frames(2)), ["table-1", "table-2"]);
    }

    #[test]
    fn should_not_link_when_text_lies_below_the_upper_table() {
        let mut doc = document(vec![part(1, 1), part(2, 2)]);
        doc.push_element(text_element(ElementKind::Paragraph, 1, 40.0, ContentLayer::Body));

        assert_eq!(linked_ids(&mut doc, &frames(2)), ["table-1", "table-2"]);
    }

    #[test]
    fn should_not_link_when_body_text_names_no_page() {
        let mut doc = document(vec![part(1, 1), part(2, 2)]);
        doc.push_element(InternalElement::text(ElementKind::Paragraph, "Spare parts", 0));

        assert_eq!(linked_ids(&mut doc, &frames(2)), ["table-1", "table-2"]);
    }

    #[test]
    fn should_link_across_page_headers_and_footers() {
        let mut doc = document(vec![part(1, 1), part(2, 2)]);
        let footer = text_element(ElementKind::Paragraph, 1, 40.0, ContentLayer::Footer);
        let header = text_element(ElementKind::Paragraph, 2, 750.0, ContentLayer::Header);
        doc.elements.splice(1..1, [footer, header]);

        assert_eq!(linked_ids(&mut doc, &frames(2)), ["table-1", "table-1"]);
    }

    #[test]
    fn should_not_link_two_unrelated_tables_of_the_same_width() {
        let upper = table(1, 1, &[&HEADER, &["Bolt", "4", "1.20"]]);
        let lower = table(2, 2, &[&["Name", "Role", "Office"], &["Ada", "Lead", "North"]]);
        let mut doc = document(vec![upper, lower]);

        assert_eq!(linked_ids(&mut doc, &frames(2)), ["table-1", "table-2"]);
    }

    #[test]
    fn should_not_link_columns_of_text_without_a_repeated_header() {
        let upper = table(1, 1, &[&["Name", "Office"], &["Ada", "North"]]);
        let lower = table(2, 2, &[&["Grace", "South"]]);
        let mut doc = document(vec![upper, lower]);

        assert_eq!(linked_ids(&mut doc, &frames(2)), ["table-1", "table-2"]);
    }

    #[test]
    fn should_not_link_pages_that_ocr_read() {
        let mut doc = document(vec![part(1, 1), part(2, 2)]);
        link_continued_tables(&mut doc, &frames(2), ExtractionMethod::Mixed, &[2]);

        assert_eq!(doc.tables[1].table_id.as_deref(), Some("table-2"));
    }
}

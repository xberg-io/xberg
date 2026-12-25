//! The page text of a read without native glyphs: the read, with the native lines put in by position.

use super::super::document::{LineAt, LineBox, PageLineBoxes, insert_elements, known_line_boxes, line_key};
use super::super::hidden_layer::{
    drop_hidden_lines_in_tables, lines_not_read_in_place, missing_native_lines, place_lines,
};
use super::super::native_word_coverage::native_box;
use super::MergeGeometrySession;
use crate::types::internal::{ElementKind, InternalDocument, InternalElement};

/// What a page lends to its join: the read's line boxes come from its paragraphs, and the page
/// document takes the same lines as the text.
pub(super) struct PlacedPage<'a> {
    pub(super) number: u32,
    pub(super) scale: Option<(f32, f32)>,
    pub(super) paragraphs: &'a mut ahash::AHashMap<u32, Vec<crate::pdf::structure::types::PdfParagraph>>,
    pub(super) documents: &'a mut ahash::AHashMap<u32, InternalDocument>,
}

/// The read with the lines of `native` that it does not hold in their place put there. `None` when
/// the read adds no word to the native text.
pub(super) fn join(
    page: PlacedPage<'_>,
    geometry: &mut MergeGeometrySession<'_>,
    native: &str,
    read: &str,
) -> Option<String> {
    missing_native_lines(native, read)?;
    // Geometry is optional evidence: without it the lines follow the read. ~keep
    let boxes = shown_boxes(&page, geometry);
    let mut missing = lines_not_read_in_place(native, boxes.as_ref());
    let tables = page
        .documents
        .get(&page.number)
        .map_or(&[][..], |document| &document.tables);
    if !tables.is_empty()
        && let Some(painted) = painted_boxes(page.number, geometry)
    {
        drop_hidden_lines_in_tables(&mut missing, &painted, tables);
    }
    let (joined, placed) = place_lines(read, &missing, boxes.as_ref());
    if let Some(document) = page.documents.get_mut(&page.number) {
        insert_lines(document, read, &placed);
        // A rebuild from the paragraphs would drop the native lines. ~keep
        page.paragraphs.remove(&page.number);
    }
    Some(joined)
}

/// The line boxes of the page as it is shown. The read has them so; the native lines stand on the page
/// before its `/Rotate` turns it.
fn shown_boxes(page: &PlacedPage<'_>, geometry: &mut MergeGeometrySession<'_>) -> Option<PageLineBoxes> {
    let segments = geometry.native_segments(page.number).ok().flatten()?;
    let paragraphs = page.paragraphs.get(&page.number).map_or(&[][..], Vec::as_slice);
    let mut boxes = known_line_boxes(&segments, paragraphs, page.scale?);
    if boxes.ocr.is_empty() {
        boxes.ocr = page.documents.get(&page.number).map_or_else(Vec::new, table_tops);
    }
    if boxes.layer.is_empty() || boxes.ocr.is_empty() {
        return None;
    }
    let turn = page_turn(page.number, geometry)?;
    for line in &mut boxes.layer {
        line.bbox = turn(line.bbox);
    }
    Some(boxes)
}

/// The boxes of the text that paints, on the page as it is shown.
fn painted_boxes(page_number: u32, geometry: &MergeGeometrySession<'_>) -> Option<Vec<LineBox>> {
    let doc = &geometry.document.as_ref()?.as_ref()?.doc;
    let spans = doc
        .extract_painting_spans((page_number as usize).checked_sub(1)?)
        .ok()?;
    let turn = page_turn(page_number, geometry)?;
    Some(
        spans
            .iter()
            .filter(|span| !span.text.trim().is_empty())
            .map(|span| turn(native_box(span.bbox)))
            .collect(),
    )
}

/// The turn from the page before its `/Rotate` to the page as it is shown.
fn page_turn(page_number: u32, geometry: &MergeGeometrySession<'_>) -> Option<impl Fn(LineBox) -> LineBox + use<>> {
    let doc = &geometry.document.as_ref()?.as_ref()?.doc;
    let index = (page_number as usize).checked_sub(1)?;
    let rotation = doc.get_page_rotation(index).ok()?;
    let media_box = doc.get_page_media_box(index).ok()?;
    Some(move |line| turned(line, rotation, media_box))
}

/// The first row of each table, at the top edge of the table: the places of a read that holds tables alone.
/// A box without height owns no line.
fn table_tops(document: &InternalDocument) -> Vec<LineAt> {
    document
        .tables
        .iter()
        .filter_map(|table| {
            let bbox = table.bounding_box?;
            let top = bbox.y1 as f32;
            let edge = LineBox {
                left: bbox.x0 as f32,
                top,
                right: bbox.x1 as f32,
                bottom: top,
            };
            Some(LineAt {
                key: first_row_key(table)?,
                bbox: edge,
            })
        })
        .collect()
}

/// The key of the line that prints the first row of `table`, as a Markdown row or as plain text.
fn first_row_key(table: &crate::types::Table) -> Option<String> {
    let markdown = crate::rendering::common::render_table_markdown(&table.cells);
    markdown.lines().next().map(line_key)
}

/// The place of `line` after a clockwise turn of its page by `rotation` degrees. The vertical axis points
/// up before and after the turn.
fn turned(line: LineBox, rotation: i32, (left, bottom, right, top): (f32, f32, f32, f32)) -> LineBox {
    let (from_left, from_right) = (
        (line.left - left, line.right - left),
        (right - line.right, right - line.left),
    );
    let (from_bottom, from_top) = (
        (line.top - bottom, line.bottom - bottom),
        (top - line.bottom, top - line.top),
    );
    let (across, up) = match rotation {
        90 => (from_bottom, from_right),
        180 => (from_right, from_top),
        270 => (from_top, from_left),
        _ => return line,
    };
    LineBox {
        left: across.0,
        right: across.1,
        top: up.0,
        bottom: up.1,
    }
}

/// Insert each line before the element that holds the read line it precedes, or after that element
/// when it also holds the read line above.
fn insert_lines(document: &mut InternalDocument, read: &str, placed: &[(usize, &str)]) {
    let holders = if document.elements.iter().all(|element| element.text.trim().is_empty()) {
        table_holders(document, read)
    } else {
        holders(document, read)
    };
    // `placed` is in the order of the page, so each line that is in moves the later ones by one. ~keep
    for (inserted, &(before, line)) in placed.iter().enumerate() {
        let element = InternalElement::text(
            ElementKind::OcrText {
                level: crate::types::ocr_elements::OcrElementLevel::Block,
            },
            line,
            0,
        );
        let (above, below) = holders.split_at(before.min(holders.len()));
        let above = above.iter().rev().find_map(|&holder| holder);
        let at = match below.iter().find_map(|&holder| holder) {
            // The lines that precede the whole read lead the document: its first element need not hold
            // the first read line. ~keep
            _ if before == 0 => 0,
            Some(holder) if above == Some(holder) => holder + 1,
            Some(holder) => holder,
            None => document.elements.len() - inserted,
        };
        insert_elements(document, at + inserted, vec![element]);
    }
}

/// The holders of a read of tables alone: the element of a table holds the line of its first row. Without an
/// element a table would follow every line, so each table gets one.
fn table_holders(document: &mut InternalDocument, read: &str) -> Vec<Option<usize>> {
    let is_table = |element: &InternalElement| matches!(element.kind, ElementKind::Table { .. });
    if !document.elements.iter().any(is_table) {
        for table_index in 0..document.tables.len() as u32 {
            document.push_element(InternalElement::text(ElementKind::Table { table_index }, "", 0));
        }
    }
    let mut tables = document
        .elements
        .iter()
        .enumerate()
        .filter_map(|(at, element)| {
            let ElementKind::Table { table_index } = element.kind else {
                return None;
            };
            Some((at, first_row_key(document.tables.get(table_index as usize)?)?))
        })
        .peekable();
    read.trim_end()
        .lines()
        .map(|line| tables.next_if(|(_, key)| *key == line_key(line)).map(|(at, _)| at))
        .collect()
}

/// For each line of the read, the index of the element that holds it. The search goes forward, so that
/// equal lines take the elements in order. A table cell or a line with markup has none.
fn holders(document: &InternalDocument, read: &str) -> Vec<Option<usize>> {
    let lines: Vec<(usize, &str)> = document
        .elements
        .iter()
        .enumerate()
        .flat_map(|(index, element)| element.text.lines().map(move |line| (index, line.trim())))
        .collect();
    let mut next = 0;
    read.trim_end()
        .lines()
        .map(|line| {
            let line = line.trim();
            let found = next
                + lines[next..]
                    .iter()
                    .position(|&(_, held)| !line.is_empty() && held == line)?;
            next = found + 1;
            Some(lines[found].0)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::internal::{Relationship, RelationshipKind, RelationshipTarget};

    fn element(text: &str) -> InternalElement {
        let level = crate::types::ocr_elements::OcrElementLevel::Block;
        InternalElement::text(ElementKind::OcrText { level }, text, 0)
    }

    #[test]
    fn a_line_turns_with_its_page() {
        let at = |left, top, right, bottom| LineBox {
            left,
            top,
            right,
            bottom,
        };
        // A line near the top left corner of a page of 600 by 800 whose own corner is at (10, 20). ~keep
        let (line, page) = (at(60.0, 780.0, 160.0, 790.0), (10.0, 20.0, 610.0, 820.0));
        assert_eq!(turned(line, 0, page), line);
        assert_eq!(
            turned(line, 90, page),
            at(760.0, 450.0, 770.0, 550.0),
            "the top right corner"
        );
        assert_eq!(
            turned(line, 180, page),
            at(450.0, 30.0, 550.0, 40.0),
            "the bottom right corner"
        );
        assert_eq!(
            turned(line, 270, page),
            at(30.0, 50.0, 40.0, 150.0),
            "the bottom left corner"
        );
    }

    #[test]
    fn lines_above_the_read_lead_the_document_in_their_order() {
        // The first element renders more than one read line, so no element starts with the first one. ~keep
        let mut document = InternalDocument::new("ocr");
        document.push_element(element("table"));
        document.push_element(element("total"));
        insert_lines(
            &mut document,
            "apples\n12\ntotal",
            &[(0, "Title"), (0, "Subtitle"), (3, "End")],
        );
        let texts: Vec<&str> = document.elements.iter().map(|element| element.text.as_str()).collect();
        assert_eq!(texts, ["Title", "Subtitle", "table", "total", "End"]);
    }

    #[test]
    fn lines_go_between_the_tables_of_a_read_of_tables_alone() {
        let table = |head: &str| crate::types::Table {
            cells: vec![vec![head.into(), "South".into()], vec!["1".into(), "137".into()]],
            ..Default::default()
        };
        let with_elements = |elements: &[u32]| {
            let mut document = InternalDocument::new("ocr");
            document.tables = vec![table("Year"), table("Month")];
            for &table_index in elements {
                document.push_element(InternalElement::text(ElementKind::Table { table_index }, "", 0));
            }
            document
        };
        // The first table is printed as plain text, the second one as Markdown. ~keep
        let read = "Year South\n1 137\n\n| Month | South |\n| --- | --- |\n| 1 | 137 |";
        for mut document in [with_elements(&[]), with_elements(&[0, 1])] {
            insert_lines(&mut document, read, &[(0, "Above"), (3, "Between"), (6, "Below")]);
            let order: Vec<String> = document
                .elements
                .iter()
                .map(|element| match element.kind {
                    ElementKind::Table { table_index } => format!("table {table_index}"),
                    _ => element.text.clone(),
                })
                .collect();
            assert_eq!(order, ["Above", "table 0", "Between", "table 1", "Below"]);
        }
    }

    #[test]
    fn a_line_beside_a_relationship_goes_to_its_place_and_the_relationship_follows_its_elements() {
        let mut document = InternalDocument::new("ocr");
        for text in ["above", "figure", "caption"] {
            document.push_element(element(text));
        }
        document.push_relationship(Relationship {
            source: 2,
            target: RelationshipTarget::Index(1),
            kind: RelationshipKind::Caption,
        });
        insert_lines(&mut document, "above\nfigure\ncaption", &[(1, "Typed line")]);
        let texts: Vec<&str> = document.elements.iter().map(|element| element.text.as_str()).collect();
        assert_eq!(texts, ["above", "Typed line", "figure", "caption"]);
        assert_eq!(document.relationships[0].source, 3);
        assert_eq!(document.relationships[0].target, RelationshipTarget::Index(2));
    }

    #[test]
    fn a_line_inside_an_element_follows_that_element() {
        let mut document = InternalDocument::new("ocr");
        document.push_element(element("one\ntwo\nthree"));
        document.push_element(element("last"));
        insert_lines(
            &mut document,
            "one\ntwo\nthree\nlast",
            &[(1, "Typed line"), (3, "Second typed line")],
        );
        let texts: Vec<&str> = document.elements.iter().map(|element| element.text.as_str()).collect();
        assert_eq!(texts, ["one\ntwo\nthree", "Typed line", "Second typed line", "last"]);
    }
}

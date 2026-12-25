//! The page text of a read without native glyphs: the read, with the native lines put in by position.

use super::super::document::insert_elements;
use super::super::hidden_layer::{lines_not_read_in_place, missing_native_lines, place_lines};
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
    let boxes = geometry
        .page_boxes(page.number, page.paragraphs.get(&page.number), page.scale)
        .ok()
        .flatten();
    let missing = lines_not_read_in_place(native, boxes.as_ref());
    let (joined, placed) = place_lines(read, &missing, boxes.as_ref());
    if let Some(document) = page.documents.get_mut(&page.number) {
        insert_lines(document, read, &placed);
        // A rebuild from the paragraphs would drop the native lines. ~keep
        page.paragraphs.remove(&page.number);
    }
    Some(joined)
}

/// Insert each line before the element that holds the read line it precedes, or after that element
/// when it also holds the read line above.
fn insert_lines(document: &mut InternalDocument, read: &str, placed: &[(usize, &str)]) {
    let holders = holders(document, read);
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

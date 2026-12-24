//! The page text of a read without native glyphs: the read, with the native lines put in by position.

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

/// Insert each line before the element that starts with the read line it precedes.
fn insert_lines(document: &mut InternalDocument, read: &str, placed: &[(usize, &str)]) {
    let read_lines: Vec<&str> = read.trim_end().lines().collect();
    // The lines that precede the whole read lead the document: its first element need not start
    // with the first read line. ~keep
    let mut leading = 0;
    for &(before, line) in placed {
        let element = InternalElement::text(
            ElementKind::OcrText {
                level: crate::types::ocr_elements::OcrElementLevel::Block,
            },
            line,
            0,
        );
        let target = match before {
            0 => Some(leading),
            _ => read_lines.get(before).and_then(|next| {
                let next = next.trim();
                document
                    .elements
                    .iter()
                    .position(|element| element.text.lines().next().is_some_and(|first| first.trim() == next))
            }),
        };
        leading += usize::from(before == 0);
        match target.filter(|_| document.relationships.is_empty()) {
            Some(at) => document.elements.insert(at, element),
            None => {
                document.push_element(element);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}

//! The placed text that a page shows and that the text pass does not give.
//!
//! The extraction runs without this text. Its lines go after the text of their page when the
//! document is complete, so they change no decision and move no other text.

use std::collections::HashSet;

use xberg_native_pdf::PdfDocument;

use super::text::{PageMarginFractions, retain_spans_inside_page_margins};
use crate::core::config::ExtractionConfig;
use crate::pdf::error::{PdfError, Result};
use crate::types::internal::{ElementKind, InternalDocument, InternalElement, InternalElementId, RelationshipTarget};
use crate::types::{PageContent, ProcessingWarning};

/// The added lines of one page, with its number from 1.
pub(crate) struct PlacedAddition {
    pub(crate) page: u32,
    pub(crate) lines: Vec<String>,
}

/// The added lines of a document, and what the caller must know about lines that could not be read.
#[derive(Default)]
pub(crate) struct PlacedText {
    pub(crate) additions: Vec<PlacedAddition>,
    pub(crate) warnings: Vec<ProcessingWarning>,
}

const WARNING_SOURCE: &str = "pdf_placed_text";

/// Read the added lines of each page. A document without placed text has none, and costs no read.
/// `document_text` is the text of the document without them: a compound that it prints keeps its
/// hyphen at a line end of the added lines.
pub(crate) fn read(doc: &PdfDocument, config: &ExtractionConfig, document_text: &str) -> Result<PlacedText> {
    let mut placed = PlacedText::default();
    if !doc.saw_placed_text() {
        return Ok(placed);
    }
    let mut hyphens = Default::default();
    crate::pdf::structure::pipeline::record_hyphen_witnesses(document_text, &mut hyphens);
    let margins = PageMarginFractions::from_extraction_config(Some(config));
    let token = config.runtime.cancel_token.as_ref();
    let page_count = doc
        .page_count()
        .map_err(|error| PdfError::TextExtractionFailed(format!("Failed to get page count: {error}")))?;
    // With this mark the time limit asks the loop to stop instead of discarding the document. ~keep
    let _page_loop = token.map(crate::cancellation::CancellationToken::enter_page_loop);
    for index in 0..page_count {
        if token.is_some_and(crate::cancellation::CancellationToken::is_cancelled) {
            return Err(PdfError::Cancelled);
        }
        if let Some(token) = token.filter(|token| token.stop_requested()) {
            // A document without these lines must not be cached. ~keep
            token.note_stage_cut();
            crate::core::diagnostics::push_warning(
                &mut placed.warnings,
                WARNING_SOURCE,
                format!(
                    "Extraction reached its time limit: text placed from another PDF was not read from page {} on.",
                    index + 1
                ),
            );
            break;
        }
        let lines = super::guard_native_panic(
            || {
                let mut spans = doc.shown_placed_spans(index).map_err(|error| error.to_string())?;
                let (_, low, _, high) = doc.get_page_media_box(index).map_err(|error| error.to_string())?;
                let (bottom, top) = (low.min(high), low.max(high));
                retain_spans_inside_page_margins(&mut spans, bottom, top, margins);
                Ok(crate::pdf::structure::pipeline::added_text_paragraphs(
                    super::hierarchy::project_added_spans(spans),
                    &mut hyphens,
                ))
            },
            |panic| format!("panicked: {panic}"),
        );
        match lines {
            Ok(lines) if lines.is_empty() => {}
            Ok(lines) => placed.additions.push(PlacedAddition {
                page: index as u32 + 1,
                lines,
            }),
            Err(error) => crate::core::diagnostics::push_warning(
                &mut placed.warnings,
                WARNING_SOURCE,
                format!(
                    "Could not read the text placed from another PDF on page {}: {error}",
                    index + 1
                ),
            ),
        }
    }
    Ok(placed)
}

/// Put each addition after the text of its page, but not on a page whose text is an OCR read: that
/// read already holds what the page shows.
pub(crate) fn append(
    doc: &mut InternalDocument,
    pages: Option<&mut Vec<PageContent>>,
    placed: &PlacedText,
    read_by_ocr: impl Fn(u32) -> bool,
) {
    let added: Vec<_> = placed
        .additions
        .iter()
        .filter(|addition| !addition.lines.is_empty() && !read_by_ocr(addition.page))
        .collect();
    if !added.is_empty() {
        let mut ids: HashSet<_> = doc.elements.iter().map(|element| element.id.clone()).collect();
        let mut next_index = doc.elements.len() as u32;
        for addition in &added {
            insert_after_page(doc, addition, &mut ids, &mut next_index);
        }
        if let Some(structure) = doc.metadata.pages.as_mut() {
            let page_numbers: HashSet<_> = added.iter().map(|addition| addition.page).collect();
            for page in &mut structure.pages {
                if page_numbers.contains(&page.number) {
                    page.is_blank = Some(false);
                }
            }
        }
    }
    doc.processing_warnings.extend(placed.warnings.iter().cloned());
    let Some(pages) = pages else {
        return;
    };
    for addition in added {
        if let Some(page) = pages.iter_mut().find(|page| page.page_number == addition.page) {
            if !page.content.is_empty() {
                page.content.push_str("\n\n");
            }
            page.content.push_str(&addition.lines.join("\n\n"));
            page.is_blank = Some(false);
        }
    }
}

/// Insert one paragraph for each line after the last element of the page, outside each list, quote
/// or group. A document whose elements name no page takes them at its end.
fn insert_after_page(
    doc: &mut InternalDocument,
    addition: &PlacedAddition,
    ids: &mut HashSet<InternalElementId>,
    next_index: &mut u32,
) {
    let page = addition.page;
    // Elements of an earlier page can follow a later page, as the fallback text of annotations does. ~keep
    let later = doc
        .elements
        .iter()
        .position(|element| element.page.is_some_and(|other| other > page))
        .unwrap_or(doc.elements.len());
    // Directly after the last element of the page; tables and form fields without a page follow it. ~keep
    let before = &doc.elements[..later];
    let mut at = before
        .iter()
        .rposition(|element| element.page == Some(page))
        .or_else(|| before.iter().rposition(|element| element.page.is_some()))
        .map_or(later, |index| index + 1);
    let paged = doc.elements.iter().any(|element| element.page.is_some());

    let mut open = 0_usize;
    for element in &doc.elements[..at] {
        if element.kind.is_container_start() {
            open += 1;
        } else if element.kind.is_container_end() {
            open = open.saturating_sub(1);
        }
    }
    while open > 0 && at < doc.elements.len() {
        if doc.elements[at].kind.is_container_start() {
            open += 1;
        } else if doc.elements[at].kind.is_container_end() {
            open -= 1;
        }
        at += 1;
    }

    let added = addition.lines.len() as u32;
    let shift = |index: &mut u32| {
        if *index >= at as u32 {
            *index += added;
        }
    };
    for relationship in &mut doc.relationships {
        shift(&mut relationship.source);
        if let RelationshipTarget::Index(index) = &mut relationship.target {
            shift(index);
        }
    }
    let paragraphs = addition.lines.iter().map(|line| {
        let mut element = InternalElement::text(ElementKind::Paragraph, line.as_str(), 0);
        element.page = paged.then_some(page);
        loop {
            element.id =
                InternalElementId::generate(element.kind.discriminant(), &element.text, element.page, *next_index);
            *next_index = next_index.wrapping_add(1);
            if ids.insert(element.id.clone()) {
                break;
            }
        }
        element
    });
    doc.elements.splice(at..at, paragraphs);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::internal::{Relationship, RelationshipKind};

    fn paragraph(text: &str, page: u32) -> InternalElement {
        let mut element = InternalElement::text(ElementKind::Paragraph, text, 0);
        element.page = Some(page);
        element
    }

    fn texts(doc: &InternalDocument) -> Vec<&str> {
        doc.elements.iter().map(|element| element.text.as_str()).collect()
    }

    fn added(page: u32, line: &str) -> PlacedText {
        PlacedText {
            additions: vec![PlacedAddition {
                page,
                lines: vec![line.to_string()],
            }],
            warnings: Vec::new(),
        }
    }

    #[test]
    fn recovered_lines_update_both_blank_flags_without_changing_existing_ids() {
        let mut doc = InternalDocument::new("pdf");
        let mut original = paragraph("label", 1);
        // Reserve the first index the insertion would otherwise use.
        original.id = InternalElementId::generate(original.kind.discriminant(), &original.text, original.page, 1);
        let original_id = original.id.clone();
        doc.push_element(original);
        doc.metadata.pages = Some(
            serde_json::from_str(
                r#"{"total_count":3,"unit_type":"page","pages":[{"number":1,"is_blank":true},{"number":2,"is_blank":true},{"number":3,"is_blank":true}]}"#,
            )
            .expect("page structure"),
        );
        let mut pages: Vec<PageContent> = serde_json::from_str(
            r#"[{"page_number":1,"content":"","is_blank":true},{"page_number":2,"content":"","is_blank":true},{"page_number":3,"content":"","is_blank":true}]"#,
        )
        .expect("pages");
        let placed = PlacedText {
            additions: (1..=3)
                .map(|page| PlacedAddition {
                    page,
                    lines: vec!["label".to_owned(), "label".to_owned()],
                })
                .collect(),
            warnings: Vec::new(),
        };

        append(&mut doc, Some(&mut pages), &placed, |page| page == 3);

        assert_eq!(doc.elements[0].id, original_id);
        let ids: HashSet<_> = doc.elements.iter().map(|element| &element.id).collect();
        assert_eq!(ids.len(), doc.elements.len());
        assert_eq!(doc.elements.len(), 5);
        assert_eq!(
            pages.iter().map(|page| page.is_blank).collect::<Vec<_>>(),
            [Some(false), Some(false), Some(true)]
        );
        let structure = doc.metadata.pages.as_ref().expect("page structure");
        assert_eq!(
            structure.pages.iter().map(|page| page.is_blank).collect::<Vec<_>>(),
            [Some(false), Some(false), Some(true)]
        );
    }

    #[test]
    fn an_addition_goes_after_its_page_and_keeps_the_relationships() {
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(paragraph("one", 1));
        doc.push_element(paragraph("two", 2));
        doc.push_relationship(Relationship {
            source: 1,
            target: RelationshipTarget::Index(0),
            kind: RelationshipKind::FootnoteReference,
        });

        append(&mut doc, None, &added(1, "added"), |_| false);

        assert_eq!(texts(&doc), ["one", "added", "two"]);
        assert_eq!(doc.relationships[0].source, 2);
        assert!(matches!(doc.relationships[0].target, RelationshipTarget::Index(0)));
    }

    #[test]
    fn an_addition_stays_outside_a_list_that_is_open_at_its_page_end() {
        let mut doc = InternalDocument::new("pdf");
        let mut start = InternalElement::text(ElementKind::ListStart { ordered: false }, "", 0);
        start.page = Some(1);
        doc.push_element(start);
        doc.push_element(paragraph("item", 1));
        doc.push_element(InternalElement::text(ElementKind::ListEnd, "", 0));

        append(&mut doc, None, &added(1, "added"), |_| false);

        assert_eq!(texts(&doc), ["", "item", "", "added"]);
    }

    #[test]
    fn a_line_of_the_last_page_stays_before_what_the_document_ends_with() {
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(paragraph("one", 1));
        doc.push_element(paragraph("two", 2));
        doc.push_element(paragraph("note of one", 1));
        let mut unpaged = paragraph("form field", 1);
        unpaged.page = None;
        doc.push_element(unpaged);

        append(&mut doc, None, &added(2, "added"), |_| false);

        assert_eq!(texts(&doc), ["one", "two", "added", "note of one", "form field"]);
    }

    #[test]
    fn an_addition_goes_after_its_page_when_text_of_that_page_also_ends_the_document() {
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(paragraph("one", 1));
        doc.push_element(paragraph("two", 2));
        doc.push_element(paragraph("note of one", 1));

        append(&mut doc, None, &added(1, "added"), |_| false);

        assert_eq!(texts(&doc), ["one", "added", "two", "note of one"]);
    }

    fn placed_pdf(content: &str) -> PdfDocument {
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>"
                .to_string(),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        ];
        let mut pdf = String::from("%PDF-1.4\n");
        let mut offsets = Vec::new();
        for (number, object) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.push_str(&format!("{} 0 obj\n{object}\nendobj\n", number + 1));
        }
        let xref = pdf.len();
        pdf.push_str("xref\n0 6\n0000000000 65535 f \n");
        for offset in offsets {
            pdf.push_str(&format!("{offset:010} 00000 n \n"));
        }
        pdf.push_str(&format!("trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF"));
        let pdf = PdfDocument::from_bytes(pdf.into_bytes()).expect("open PDF");
        pdf.extract_text(0).expect("text");
        pdf
    }

    #[test]
    fn placed_spans_use_the_native_margin_filter_for_horizontal_and_rotated_text() {
        let pdf = placed_pdf(
            "/PlacedPDF BMC\nBT /F1 10 Tf 60 38 Td (footer) Tj ET\nBT /F1 20 Tf 0 1 -1 0 60 18 Tm (side stamp) Tj ET\nEMC",
        );
        let config = ExtractionConfig {
            pdf_options: Some(crate::core::config::PdfConfig {
                bottom_margin_fraction: Some(0.05),
                ..Default::default()
            }),
            ..Default::default()
        };

        let placed = read(&pdf, &config, "").expect("read");
        let lines = placed
            .additions
            .iter()
            .flat_map(|page| &page.lines)
            .cloned()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(lines.contains("side stamp"));
        assert!(!lines.contains("footer"));
    }

    /// The time limit can pass after the text pass read all pages.
    #[test]
    fn a_requested_stop_ends_the_read_and_says_so() {
        let pdf = placed_pdf("/PlacedPDF BMC\nBT /F1 10 Tf 60 700 Td (label) Tj ET\nEMC");
        let config = ExtractionConfig {
            runtime: crate::core::config::ExtractionRuntime::with_token(crate::cancellation::CancellationToken::new()),
            ..Default::default()
        };
        let token = config.runtime.cancel_token.as_ref().expect("token");

        assert_eq!(read(&pdf, &config, "").expect("read").additions.len(), 1);
        token.request_stop();
        let placed = read(&pdf, &config, "").expect("read");

        assert!(placed.additions.is_empty());
        assert!(placed.warnings[0].message.contains("page 1"));
        assert!(token.result_is_partial());

        let margins = ExtractionConfig {
            pdf_options: Some(crate::core::config::PdfConfig {
                top_margin_fraction: Some(0.2),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(read(&pdf, &margins, "").expect("read").additions.is_empty());

        let cancelled = crate::cancellation::CancellationToken::new();
        cancelled.cancel();
        let config = ExtractionConfig {
            runtime: crate::core::config::ExtractionRuntime::with_token(cancelled),
            ..Default::default()
        };
        assert!(matches!(read(&pdf, &config, ""), Err(PdfError::Cancelled)));
    }

    #[test]
    fn a_page_that_ocr_read_takes_no_addition() {
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(paragraph("read by OCR", 1));

        append(&mut doc, None, &added(1, "added"), |page| page == 1);

        assert_eq!(texts(&doc), ["read by OCR"]);
    }

    #[test]
    fn an_empty_page_takes_its_addition_without_a_separator() {
        let mut doc = InternalDocument::new("pdf");
        let mut pages: Vec<PageContent> =
            vec![serde_json::from_str(r#"{"page_number":1,"content":""}"#).expect("page")];

        append(&mut doc, Some(&mut pages), &added(1, "added"), |_| false);

        assert_eq!(pages[0].content, "added");
        assert_eq!(pages[0].is_blank, Some(false));
    }

    #[test]
    fn an_addition_of_a_document_without_paged_elements_names_no_page() {
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(InternalElement::text(ElementKind::Paragraph, "one", 0));

        append(&mut doc, None, &added(1, "added"), |_| false);

        assert_eq!(texts(&doc), ["one", "added"]);
        assert_eq!(doc.elements[1].page, None);
    }

    #[test]
    fn an_addition_of_a_page_without_elements_goes_after_the_last_paged_element() {
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(paragraph("one", 1));
        doc.push_element(InternalElement::text(ElementKind::Paragraph, "form field", 0));

        append(&mut doc, None, &added(2, "added"), |_| false);

        assert_eq!(texts(&doc), ["one", "added", "form field"]);
    }

    #[test]
    fn the_warnings_of_the_read_reach_the_document() {
        let mut doc = InternalDocument::new("pdf");
        let mut placed = PlacedText::default();
        crate::core::diagnostics::push_warning(&mut placed.warnings, WARNING_SOURCE, "not read".to_string());

        append(&mut doc, None, &placed, |_| false);

        assert_eq!(doc.processing_warnings.len(), 1);
    }
}

//! The bound on the Form XObject content one page's text is read from.

use super::super::*;
use super::common::*;

/// A page that paints one text Form at `count` different positions.
fn pdf_with_placed_forms(count: usize) -> Vec<u8> {
    let page: String = (0..count)
        .map(|i| format!("q 1 0 0 1 {} {} cm /Fm0 Do Q\n", 10 + (i % 20) * 29, 10 + (i / 20) * 25))
        .collect();
    build_page_and_form_pdf(&page, "BT /F1 8 Tf 0 0 Td (ab) Tj ET")
}

#[test]
fn text_of_every_placed_form_is_extracted() {
    let doc = PdfDocument::from_bytes(pdf_with_placed_forms(600)).expect("open");

    let text = doc.extract_text(0).expect("text");

    assert_eq!(text.matches("ab").count(), 600);
}

#[test]
fn form_content_past_the_budget_is_skipped_with_a_warning() {
    // Each walk is charged 4 KiB, so ten walks fit. ~keep
    let limits = crate::ResourceLimits::default().with_max_form_content_bytes(10 * 4_096);
    let doc = PdfDocument::from_bytes_with_limits(pdf_with_placed_forms(25), limits).expect("open");

    let text = doc.extract_text(0).expect("text");

    assert_eq!(text.matches("ab").count(), 10);
    assert!(
        doc.structured_warnings()
            .iter()
            .any(|warning| warning.message.starts_with("Form XObject content limit of 40960 bytes")),
        "the omission is reported"
    );
}

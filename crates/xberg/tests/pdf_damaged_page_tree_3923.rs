//! Regression test for #3923: a PDF whose page tree yields no readable page failed page tracking
//! with "No page boundaries provided for PageStructure", an internal step that says nothing about
//! the file. It now fails as a malformed PDF whose source is the typed `PdfError::InvalidPdf`, as
//! does a catalog with no `/Pages` entry (#3949).

#![cfg(feature = "pdf")]

use xberg::XbergError;
use xberg::core::config::{ExtractInput, ExtractionConfig, PageConfig};
use xberg::pdf::error::PdfError;

/// The `/Pages` node is cut off before `endobj` and no object in the file looks like a page.
const NO_READABLE_PAGE: &[u8] = b"%PDF-1.4
1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj
2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1
3 0 obj<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>endobj
trailer<</Root 1 0 R/Size 4>>
%%EOF
";

#[tokio::test]
async fn pdf_without_a_readable_page_fails_as_an_invalid_pdf() {
    let config = ExtractionConfig {
        use_cache: false,
        pages: Some(PageConfig::default()),
        ..Default::default()
    };

    let error = xberg::extract(
        ExtractInput::from_bytes(NO_READABLE_PAGE.to_vec(), "application/pdf", None),
        &config,
    )
    .await
    .expect_err("a PDF without a readable page must fail");

    let XbergError::Parsing { message, source } = &error else {
        panic!("expected a parsing error, got {error:?}");
    };
    assert!(
        message.contains("page tree is damaged or empty; no pages could be read"),
        "the message must name the damaged page tree: {message}"
    );
    assert!(
        !message.contains("PageStructure"),
        "the message must not name an internal step: {message}"
    );
    let source = source.as_deref().and_then(|source| source.downcast_ref::<PdfError>());
    assert!(
        matches!(source, Some(PdfError::InvalidPdf(_))),
        "the source must be the typed invalid-PDF error: {source:?}"
    );
}

/// #3949: a catalog without `/Pages`, its one page object and xref intact, as the issue's
/// generator writes it.
fn catalog_without_pages() -> Vec<u8> {
    let stream = "BT /F1 18 Tf 72 700 Td (alpha bravo charlie delta) Tj ET";
    let objects = [
        (1, "<< /Type /Catalog >>".to_string()),
        (
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
             /Resources << /Font << /F1 9 0 R >> >> >>"
                .to_string(),
        ),
        (
            4,
            format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()),
        ),
        (9, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string()),
    ];
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = [None; 10];
    for (number, body) in &objects {
        offsets[*number] = Some(pdf.len());
        pdf.extend_from_slice(format!("{number} 0 obj\n{body}\nendobj\n").as_bytes());
    }
    let xref_at = pdf.len();
    pdf.extend_from_slice(b"xref\n0 10\n0000000000 65535 f \n");
    for offset in &offsets[1..] {
        match offset {
            Some(offset) => pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes()),
            None => pdf.extend_from_slice(b"0000000000 65535 f \n"),
        }
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size 10 /Root 1 0 R >>\nstartxref\n{xref_at}\n%%EOF\n").as_bytes());
    pdf
}

#[tokio::test]
async fn pdf_whose_catalog_has_no_page_tree_fails_as_a_damaged_page_tree() {
    let config = ExtractionConfig {
        use_cache: false,
        ..Default::default()
    };

    let error = xberg::extract(
        ExtractInput::from_bytes(catalog_without_pages(), "application/pdf", None),
        &config,
    )
    .await
    .expect_err("a PDF without a page tree must fail");

    let XbergError::Parsing { message, source } = &error else {
        panic!("expected a parsing error, got {error:?}");
    };
    assert!(
        message.contains("page tree is damaged or empty; no pages could be read"),
        "the message must name the damaged page tree: {message}"
    );
    assert!(
        message.contains("Catalog missing /Pages entry"),
        "the message must keep the reader's reason: {message}"
    );
    assert!(
        !message.contains("Failed to get page count"),
        "the message must not name an internal step: {message}"
    );
    let source = source.as_deref().and_then(|source| source.downcast_ref::<PdfError>());
    assert!(
        matches!(source, Some(PdfError::InvalidPdf(_))),
        "the source must be the typed invalid-PDF error: {source:?}"
    );
}

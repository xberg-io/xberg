//! Regression test for #3923: a PDF whose page tree yields no readable page failed page tracking
//! with "No page boundaries provided for PageStructure", an internal step that says nothing about
//! the file. It now fails as a malformed PDF whose source is the typed `PdfError::InvalidPdf`.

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

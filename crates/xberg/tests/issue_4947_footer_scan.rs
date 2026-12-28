//! Issue #4947: a scanned page's layout-model page footer stays in the output when
//! `content_filter.include_footers` is true and is dropped when it is false.

#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "layout-detection",
    feature = "ocr-tesseract-bundled-eng"
))]

mod helpers;

use helpers::extract_bytes_document_blocking;
use xberg::core::config::layout::LayoutDetectionConfig;
use xberg::core::config::{ContentFilterConfig, ExtractionConfig, OcrConfig};

const FIXTURE: &[u8] = include_bytes!("fixtures/ocr/footer_scan_4947.pdf");

fn config(include_footers: bool) -> ExtractionConfig {
    ExtractionConfig {
        use_cache: false,
        content_filter: Some(ContentFilterConfig {
            include_footers,
            ..Default::default()
        }),
        layout: Some(LayoutDetectionConfig::default()),
        ocr: Some(OcrConfig {
            backend: "tesseract".to_string(),
            language: vec!["eng".to_string()],
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[test]
fn scanned_page_footer_follows_content_filter_include_footers() {
    let included = extract_bytes_document_blocking(FIXTURE, "application/pdf", &config(true))
        .expect("the footer scan must extract")
        .content;
    assert!(included.contains("Annual Report of the Garden Council"), "{included}");
    assert!(included.contains("Page 2 of 5"), "{included}");
    assert!(included.contains("Example Press"), "{included}");

    let excluded = extract_bytes_document_blocking(FIXTURE, "application/pdf", &config(false))
        .expect("the footer scan must extract")
        .content;
    assert!(excluded.contains("Annual Report of the Garden Council"), "{excluded}");
    assert!(!excluded.contains("Page 2 of 5"), "{excluded}");
    assert!(!excluded.contains("Example Press"), "{excluded}");
}

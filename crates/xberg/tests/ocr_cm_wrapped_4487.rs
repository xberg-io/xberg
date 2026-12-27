//! The #3697 regression page must read the same on the native and OCR/layout routes.
//!
//! The page draws two overlapping words on a large content stream; Tesseract reads the raster
//! as blank. The automatic whole-document OCR fallback must keep the native text instead of
//! replacing it with the empty read (#4487).

#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "layout-detection",
    feature = "ocr-tesseract-bundled-eng"
))]

mod helpers;

use helpers::extract_uri_document_blocking;
use xberg::core::config::layout::LayoutDetectionConfig;
use xberg::{ExtractionConfig, OcrConfig, OutputFormat};

const GOLDEN: &str = "beta alpha\n";

fn native_config() -> ExtractionConfig {
    ExtractionConfig {
        use_cache: false,
        enable_quality_processing: false,
        output_format: OutputFormat::Markdown,
        ocr_mode: xberg::OcrMode::Disabled,
        ..Default::default()
    }
}

fn ocr_layout_config() -> ExtractionConfig {
    ExtractionConfig {
        use_cache: false,
        enable_quality_processing: false,
        output_format: OutputFormat::Markdown,
        ocr: Some(OcrConfig {
            backend: "tesseract".to_string(),
            language: vec!["eng".to_string()],
            pipeline: Some(
                serde_json::from_value(serde_json::json!({
                    "stages": [{"backend": "tesseract", "priority": 100}]
                }))
                .expect("a one-stage Tesseract pipeline"),
            ),
            ..Default::default()
        }),
        layout: Some(LayoutDetectionConfig::default()),
        ..Default::default()
    }
}

#[test]
fn cm_wrapped_page_keeps_native_text_on_the_ocr_layout_route() {
    let page = helpers::get_test_file_path("pdf/regression_pages/synthetic-3697-cm-wrapped-before-marked-content.pdf");
    assert!(
        page.exists(),
        "missing regression page {page:?}; fetch the corpus with: python3 test_documents/scripts/fetch_corpus.py"
    );

    let native = extract_uri_document_blocking(&page, Some("application/pdf"), &native_config())
        .expect("native extraction of the #3697 page succeeds")
        .content;
    let ocr_layout = extract_uri_document_blocking(&page, Some("application/pdf"), &ocr_layout_config())
        .expect("OCR/layout extraction of the #3697 page succeeds")
        .content;

    assert_eq!(native, GOLDEN, "the native route keeps the page golden");
    assert_eq!(
        ocr_layout, GOLDEN,
        "the OCR/layout route must keep the native text when its OCR read is blank, not return empty content"
    );
}

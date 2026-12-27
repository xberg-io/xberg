#![cfg(feature = "pdf")]

mod helpers;

use xberg::{ExtractionConfig, OcrMode, OutputFormat};

#[test]
fn a_full_line_before_a_subscript_stays_with_the_sentence_below() {
    let bytes = std::fs::read(helpers::get_test_documents_dir().join("pdf/regression_pages/fr-2025-00737-cmp-p1.pdf"))
        .expect("fixture");
    let config = ExtractionConfig {
        use_cache: false,
        ocr_mode: OcrMode::Disabled,
        output_format: OutputFormat::Markdown,
        ..Default::default()
    };
    let doc = helpers::extract_bytes_document_blocking(&bytes, "application/pdf", &config).expect("extract");
    let sentence = "Multiplying $2,661 by the 2024 OMB multiplier, 1.02598, yields a total of $2,730.13.";
    assert!(doc.content.contains(sentence), "{}", doc.content);
}

//! Forced OCR of an unmapped-font vector table keeps the decimal point Tesseract's block mode reads.
#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "ocr-tesseract-bundled-eng",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]

mod helpers;

use std::io::Read as _;

use flate2::read::GzDecoder;
use xberg::core::config::PageConfig;
use xberg::{ExtractedDocument, ExtractionConfig, OcrConfig, OcrMode, OutputFormat, ResultFormat};

/// `two_lists.py` from #5458, with DejaVu Sans stripped of its cmap so OCR reads the page.
const CREW_REPEAT: &[u8] = include_bytes!("fixtures/pdf_force_ocr_unmapped_table_5458/crew-repeat.pdf.gz");

fn extract(ocr_mode: OcrMode) -> ExtractedDocument {
    let mut pdf = Vec::new();
    GzDecoder::new(CREW_REPEAT).read_to_end(&mut pdf).unwrap();
    let models = tempfile::tempdir().unwrap();
    std::fs::write(
        models.path().join("eng.traineddata"),
        xberg_tesseract::bundled_eng_traineddata().expect("bundled English"),
    )
    .unwrap();
    let config = ExtractionConfig {
        use_cache: false,
        ocr_mode,
        output_format: OutputFormat::Plain,
        result_format: ResultFormat::Unified,
        ocr: Some(OcrConfig {
            backend: "tesseract".into(),
            language: vec!["eng".into()],
            tessdata_path: Some(models.path().to_path_buf()),
            ..Default::default()
        }),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    helpers::extract_bytes_document_blocking(&pdf, "application/pdf", &config).unwrap()
}

#[test]
fn forced_ocr_of_an_unmapped_vector_table_keeps_the_decimal_point() {
    for ocr_mode in [OcrMode::Auto, OcrMode::Force, OcrMode::ForcePages { pages: vec![1] }] {
        let document = extract(ocr_mode.clone());
        assert!(
            document.content.contains("Beaumont Juniper 10:21 17:33 24.3"),
            "{ocr_mode:?}: {}",
            document.content
        );
        assert!(
            !document.content.contains("24,3"),
            "{ocr_mode:?}: comma printed: {}",
            document.content
        );
        assert_eq!(
            document
                .metadata
                .additional
                .get("ocr_page_segmentation_modes")
                .and_then(serde_json::Value::as_array)
                .and_then(|entries| entries.first())
                .and_then(|entry| entry["psm"].as_u64()),
            Some(6),
            "{ocr_mode:?}: block mode must read the unmapped vector page"
        );
    }
}

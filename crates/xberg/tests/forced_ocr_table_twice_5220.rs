#![cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime", feature = "bundle-tessdata-eng"))]

mod helpers;

use xberg::{ExtractionConfig, OcrConfig, OcrMode, OutputFormat};

fn count_in(path: &str, format: OutputFormat, needle: &str) -> usize {
    let pdf = std::fs::read(helpers::get_test_documents_dir().join(path)).expect("fixture");
    let models = tempfile::tempdir().unwrap();
    std::fs::write(
        models.path().join("eng.traineddata"),
        xberg_tesseract::bundled_eng_traineddata().expect("bundled eng"),
    )
    .unwrap();
    let config = ExtractionConfig {
        use_cache: false,
        output_format: format,
        ocr_mode: OcrMode::Force,
        ocr: Some(OcrConfig {
            backend: "tesseract".into(),
            language: vec!["eng".into()],
            tessdata_path: Some(models.path().to_path_buf()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let doc = helpers::extract_bytes_document_blocking(&pdf, "application/pdf", &config).expect("extract");
    doc.content.matches(needle).count()
}

#[test]
fn forced_ocr_prints_table_value_once() {
    for format in [OutputFormat::Markdown, OutputFormat::Plain] {
        let count = count_in("pdf/regression_pages/irs-p946--2024-p75.pdf", format.clone(), "1.887%");
        eprintln!("COUNTS {format:?}: {count}");
        assert_eq!(count, 1, "{format:?}");
    }
}

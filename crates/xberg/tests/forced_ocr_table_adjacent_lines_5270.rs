#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "tokio-runtime",
    feature = "ocr-tesseract-bundled-eng"
))]

mod helpers;

use xberg::{ExtractionConfig, OcrConfig, OcrMode, OutputFormat};

const PAGES: [(&str, &[&str]); 4] = [
    ("pdf/regression_pages/irs-p590b--2024-p29.pdf", &["as a decimal"]),
    ("pdf/regression_pages/fr-2025-20249-medicare-p2.pdf", &["(in millions)"]),
    (
        "pdf/regression_pages/irs-p946--2024-p75.pdf",
        &["Recovery periods in years"],
    ),
    (
        "pdf/regression_pages/irs-f941--2024-p3.pdf",
        &["foreign postal code", "Enter your business name"],
    ),
];

#[test]
fn forced_ocr_keeps_lines_beside_a_table() {
    let directory = helpers::get_test_documents_dir();
    let models = tempfile::tempdir().unwrap();
    std::fs::write(
        models.path().join("eng.traineddata"),
        xberg_tesseract::bundled_eng_traineddata().expect("bundled eng"),
    )
    .unwrap();
    for (path, phrases) in PAGES {
        let pdf = std::fs::read(directory.join(path)).expect("fixture");
        for format in [OutputFormat::Markdown, OutputFormat::Plain] {
            let config = ExtractionConfig {
                use_cache: false,
                output_format: format.clone(),
                ocr_mode: OcrMode::Force,
                ocr: Some(OcrConfig {
                    backend: "tesseract".into(),
                    language: vec!["eng".into()],
                    tessdata_path: Some(models.path().to_path_buf()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let printed = helpers::extract_bytes_document_blocking(&pdf, "application/pdf", &config)
                .expect("forced ocr")
                .content;
            for phrase in phrases {
                assert!(printed.contains(phrase), "{path} {format:?}: missing {phrase:?}");
            }
        }
    }
}

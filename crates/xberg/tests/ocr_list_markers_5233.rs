//! The list marks of four scanned pages print with the default OCR configuration.

#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "ocr-tesseract-bundled-eng",
    feature = "tokio-runtime"
))]

mod helpers;
use flate2::read::GzDecoder;
use helpers::extract_bytes_document_blocking;
use std::io::Read;
use xberg::core::config::{ExtractionConfig, OcrConfig, OutputFormat};

const LIST_ABC: &[u8] = include_bytes!("fixtures/ocr/list_scan_5233/list-abc.pdf.gz");
const LIST_123: &[u8] = include_bytes!("fixtures/ocr/list_scan_5233/list-123.pdf.gz");
const LIST_DEA: &[u8] = include_bytes!("fixtures/ocr/list_scan_5233/list-dea.pdf.gz");
const LIST_PAREN: &[u8] = include_bytes!("fixtures/ocr/list_scan_5233/list-paren.pdf.gz");

fn scan(gz: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    GzDecoder::new(gz)
        .read_to_end(&mut bytes)
        .expect("decompress the fixture scan");
    bytes
}

fn plain_text(scan_pdf: &[u8], models: &std::path::Path) -> String {
    let config = ExtractionConfig {
        output_format: OutputFormat::Plain,
        use_cache: false,
        ocr: Some(OcrConfig {
            tessdata_path: Some(models.to_path_buf()),
            backend_options: Some(serde_json::json!({ "use_cache": false })),
            ..Default::default()
        }),
        ..Default::default()
    };
    extract_bytes_document_blocking(scan_pdf, "application/pdf", &config)
        .expect("OCR of the list scan must succeed")
        .content
}

fn words(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn the_list_marks_of_scanned_pages_print_with_the_default_configuration() {
    let models = tempfile::tempdir().unwrap();
    std::fs::write(
        models.path().join("eng.traineddata"),
        xberg_tesseract::bundled_eng_traineddata().expect("the test bundles English tessdata"),
    )
    .unwrap();
    let cases = [
        (
            LIST_ABC,
            [
                "a. Water the young trees twice a week during the dry months.",
                "b. Return every key on Sunday.",
                "c. Members who lend a tool",
            ],
        ),
        (
            LIST_123,
            [
                "1. Water the young trees twice a week during the dry months.",
                "2. Return every key on Sunday.",
                "3. Members who lend a tool",
            ],
        ),
        (
            LIST_DEA,
            [
                "d. Return every key on Sunday.",
                "e. Members who lend a tool",
                "a. Water the young trees twice a week during the dry months.",
            ],
        ),
        (
            LIST_PAREN,
            [
                "(a) Water the young trees twice a week during the dry months.",
                "(b) Return every key on Sunday.",
                "(c) Members who lend a tool",
            ],
        ),
    ];
    for (scan_gz, marks) in cases {
        let text = words(&plain_text(&scan(scan_gz), models.path()));
        for mark in marks {
            assert!(text.contains(mark), "missing {mark:?} in:\n{text}");
        }
    }
}

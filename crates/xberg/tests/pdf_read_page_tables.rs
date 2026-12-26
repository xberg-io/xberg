//! A scanned table page keeps its tables in Markdown when OCR replaces its old hidden text.
#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "tokio-runtime",
    feature = "bundle-tessdata-eng",
    not(target_arch = "wasm32")
))]

mod helpers;

use std::io::Read as _;

use flate2::read::GzDecoder;
use xberg::{ExtractionConfig, OcrConfig, OcrMode, OutputFormat};

/// NACA Report 1135, page 31 (public domain): two flow tables with a poor hidden text layer. The gate
/// sends the page to OCR, which finds no table on it.
const PAGE: &[u8] = include_bytes!("fixtures/pdf_read_page_tables/nasa-naca-report-1135-p31.pdf.gz");

fn table_lines(ocr_mode: OcrMode) -> usize {
    let mut pdf = Vec::new();
    GzDecoder::new(PAGE).read_to_end(&mut pdf).unwrap();
    let models = tempfile::tempdir().unwrap();
    let english = xberg_tesseract::bundled_eng_traineddata().expect("bundled English");
    std::fs::write(models.path().join("eng.traineddata"), english).unwrap();
    let config = ExtractionConfig {
        use_cache: false,
        ocr_mode,
        output_format: OutputFormat::Markdown,
        ocr: Some(OcrConfig {
            backend: "tesseract".into(),
            language: vec!["eng".into()],
            tessdata_path: Some(models.path().to_path_buf()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let result = helpers::extract_bytes_document_blocking(&pdf, "application/pdf", &config).unwrap();
    assert!(result.metadata.ocr_used, "OCR reads the page");
    result.content.lines().filter(|line| line.starts_with('|')).count()
}

#[test]
fn an_automatic_read_prints_as_many_table_rows_as_a_forced_one() {
    let automatic = table_lines(OcrMode::Auto);
    assert!(automatic > 0, "the tables of the page are printed");
    assert_eq!(automatic, table_lines(OcrMode::Force));
}

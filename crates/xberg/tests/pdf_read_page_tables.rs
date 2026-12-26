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

/// Page 40 of the same report, a scanned table page with a poor hidden text layer, alone and beside a page
/// of clean text that keeps its own words.
const PAGE_40: &[u8] = include_bytes!("fixtures/pdf_read_page_tables/nasa-naca-report-1135-p40.pdf.gz");
const TEXT_THEN_PAGE_40: &[u8] =
    include_bytes!("fixtures/pdf_read_page_tables/text-then-nasa-naca-report-1135-p40.pdf.gz");
const PAGE_40_THEN_TEXT: &[u8] =
    include_bytes!("fixtures/pdf_read_page_tables/nasa-naca-report-1135-p40-then-text.pdf.gz");

/// Page 25 of the same report, whose hidden text layer is junk.
const PAGE_25: &[u8] = include_bytes!("fixtures/pdf_read_page_tables/nasa-naca-report-1135-p25.pdf.gz");

/// The Markdown of the gzipped PDF `page`, and whether OCR was used.
fn markdown(page: &[u8], ocr_mode: OcrMode) -> (String, bool) {
    let mut pdf = Vec::new();
    GzDecoder::new(page).read_to_end(&mut pdf).unwrap();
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
    (result.content, result.metadata.ocr_used)
}

fn rows(content: &str) -> Vec<&str> {
    content.lines().filter(|line| line.starts_with('|')).collect()
}

fn table_lines(page: &[u8], ocr_mode: OcrMode) -> usize {
    let (content, ocr_used) = markdown(page, ocr_mode);
    assert!(ocr_used, "OCR reads the page");
    rows(&content).len()
}

#[test]
fn an_automatic_read_prints_as_many_table_rows_as_a_forced_one() {
    let automatic = table_lines(PAGE, OcrMode::Auto);
    assert!(automatic > 0, "the tables of the page are printed");
    assert_eq!(automatic, table_lines(PAGE, OcrMode::Force));
}

#[test]
fn a_replaced_page_keeps_its_table_rows_beside_a_page_that_keeps_its_text() {
    let alone = table_lines(PAGE_40, OcrMode::Auto);
    assert!(alone > 0, "the table of the page is printed");
    for document in [TEXT_THEN_PAGE_40, PAGE_40_THEN_TEXT] {
        let (content, ocr_used) = markdown(document, OcrMode::Auto);
        assert!(ocr_used, "OCR reads the scanned page");
        assert!(content.contains("ordinary running text that keeps its own words"));
        assert_eq!(rows(&content).len(), alone);
    }
}

#[test]
fn an_automatic_read_prints_no_table_of_a_junk_text_layer() {
    let holds_a_value = |row: &&str| row.chars().any(char::is_alphanumeric);
    let (layer, _) = markdown(PAGE_25, OcrMode::Disabled);
    let layer_rows: Vec<&str> = rows(&layer).into_iter().filter(holds_a_value).collect();
    assert!(!layer_rows.is_empty(), "the layer of the page reads as a table");

    let (content, ocr_used) = markdown(PAGE_25, OcrMode::Auto);

    assert!(ocr_used, "OCR reads the page");
    let printed: Vec<&str> = rows(&content)
        .into_iter()
        .filter(|row| layer_rows.contains(row))
        .collect();
    assert_eq!(printed, Vec::<&str>::new());
}

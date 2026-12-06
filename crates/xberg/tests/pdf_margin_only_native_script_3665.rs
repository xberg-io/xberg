#![cfg(all(feature = "pdf", feature = "ocr", feature = "bundle-tessdata-eng"))]

//! A page whose body is drawn as glyph outlines and whose only native text is a header line in its top
//! margin goes to OCR, chosen by the automatic gate, and keeps that header line beside the OCR body on
//! the selected-page read and on the whole-document read. That holds too when the header is in a script
//! that the OCR read does not return, while a page with native text in its body keeps the rule that
//! leaves its native text in place of such a read. A registered backend stands in for Tesseract so a
//! `khm` first stage returns English; it replaces the built-in `tesseract` entry of this process's
//! registry, so every test here is serial and the file holds no other tests.

mod helpers;

use std::sync::Arc;
use xberg::core::config::{OcrStrategy, PageConfig};
use xberg::plugins::{OcrBackend, OcrBackendType, Plugin, register_ocr_backend, unregister_ocr_backend};
use xberg::types::ExtractedDocument;
use xberg::{ExtractionConfig, OcrConfig, OutputFormat};

const SELECTED: &[u8] = include_bytes!("fixtures/pdf_margin_only_native_script_3665/selected-pages.pdf");
const WHOLE: &[u8] = include_bytes!("fixtures/pdf_margin_only_native_script_3665/whole-document.pdf");
const WHOLE_LATIN: &[u8] = include_bytes!("fixtures/pdf_margin_only_native_script_3665/whole-document-latin.pdf");
const BODY: &str = "The committee met on Tuesday to discuss the budget for the coming year.\n\
                    Members agreed that the reading room needs new shelving before the spring.";
const HEADER: [&str; 4] = ["quarterly", "harbor", "budget", "report"];

struct Fixed;

impl Plugin for Fixed {
    fn name(&self) -> &str {
        "tesseract"
    }
    fn version(&self) -> String {
        "1.0.0".to_owned()
    }
    fn initialize(&self) -> xberg::Result<()> {
        Ok(())
    }
    fn shutdown(&self) -> xberg::Result<()> {
        Ok(())
    }
}

#[async_trait::async_trait]
impl OcrBackend for Fixed {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    async fn process_image(&self, _: &[u8], _: &OcrConfig) -> xberg::Result<ExtractedDocument> {
        let mut document = ExtractedDocument::default();
        document.content = BODY.to_owned();
        Ok(document)
    }
}

struct Guard;
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = unregister_ocr_backend("tesseract");
    }
}

fn read(source: &[u8]) -> Vec<String> {
    let _guard = Guard;
    register_ocr_backend(Arc::new(Fixed)).unwrap();
    let pipeline = serde_json::json!({"stages": [
        {"backend": "tesseract", "priority": 100, "language": ["khm"]},
    ]});
    let config = ExtractionConfig {
        use_cache: false,
        output_format: OutputFormat::Plain,
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ocr: Some(OcrConfig {
            pipeline: Some(serde_json::from_value(pipeline).unwrap()),
            ..Default::default()
        }),
        ocr_strategy: OcrStrategy::Auto,
        ..Default::default()
    };
    let document = helpers::extract_bytes_document_blocking(source, "application/pdf", &config).unwrap();
    document
        .pages
        .expect("page output requested")
        .into_iter()
        .map(|page| page.content)
        .collect()
}

fn khmer_letters(text: &str) -> usize {
    text.chars().filter(|c| ('\u{1780}'..='\u{17ff}').contains(c)).count()
}

fn has_body(text: &str) -> bool {
    text.contains("committee met on Tuesday")
}

fn has_latin_header(text: &str) -> bool {
    let lower = text.to_lowercase();
    HEADER.iter().all(|word| lower.contains(word))
}

/// The page with Khmer in its body keeps its native Khmer text in place of the English read.
fn assert_script_rule(page: &str) {
    assert!(khmer_letters(page) > 0, "the native Khmer stays: {page:?}");
    assert!(!has_body(page), "the read without Khmer is dropped: {page:?}");
}

/// The margin-only page keeps its native header line and takes the OCR body.
fn assert_band_rule(page: &str, header: impl Fn(&str) -> bool) {
    assert!(header(page), "the native header line stays: {page:?}");
    assert!(has_body(page), "the OCR body is read: {page:?}");
}

#[test]
#[serial_test::serial]
fn the_selected_page_read_keeps_the_header_and_the_body_of_margin_only_pages() {
    let pages = read(SELECTED);
    assert_eq!(pages.len(), 4);
    assert!(
        pages[0].contains("harbor district library opened"),
        "page 1 stays native: {:?}",
        pages[0]
    );
    assert!(!has_body(&pages[0]), "{:?}", pages[0]);
    assert_script_rule(&pages[1]);
    assert_band_rule(&pages[2], |page| khmer_letters(page) > 0);
    assert_band_rule(&pages[3], has_latin_header);
}

#[test]
#[serial_test::serial]
fn the_whole_document_read_keeps_the_header_and_the_body_of_a_margin_only_page() {
    let pages = read(WHOLE);
    assert_eq!(pages.len(), 2);
    assert_script_rule(&pages[0]);
    assert_band_rule(&pages[1], |page| khmer_letters(page) > 0);
}

#[test]
#[serial_test::serial]
fn the_whole_document_read_of_margin_only_pages_keeps_each_header_and_body() {
    let pages = read(WHOLE_LATIN);
    assert_eq!(pages.len(), 2);
    for page in &pages {
        assert_band_rule(page, has_latin_header);
    }
}

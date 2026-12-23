//! A table read with OCR is printed once, also when its column titles take two lines (GH#4952).

#![cfg(all(
    feature = "ocr",
    feature = "pdf",
    feature = "quality",
    feature = "bundle-tessdata-eng",
    not(target_arch = "wasm32")
))]

mod helpers;
use helpers::extract_bytes_document_blocking;
use std::collections::BTreeMap;
use xberg::core::config::{ExtractionConfig, OcrConfig};

/// A duty list with titles of two lines, and a note at the foot of the page. The font has no map
/// from glyphs to characters, so the page has to be read with OCR. ~keep
const CREW: &[u8] = include_bytes!("fixtures/ocr/two_line_titles_duty_list.pdf");
/// A log of water tests with titles of two lines. ~keep
const POOL: &[u8] = include_bytes!("fixtures/ocr/two_line_titles_water_log.pdf");

fn word_counts(document: &xberg::ExtractedDocument) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for word in document.content.split(|c: char| c.is_whitespace() || c == '|') {
        if word.chars().any(char::is_alphanumeric) {
            *counts.entry(word.to_string()).or_insert(0) += 1;
        }
    }
    counts
}

fn read(pdf: &[u8], config: &ExtractionConfig) -> xberg::ExtractedDocument {
    extract_bytes_document_blocking(pdf, "application/pdf", config).expect("the page must be read")
}

fn config() -> ExtractionConfig {
    ExtractionConfig {
        use_cache: false,
        ocr: Some(OcrConfig::default()),
        ..Default::default()
    }
}

#[test]
fn a_duty_list_with_titles_of_two_lines_is_printed_once() {
    let document = read(CREW, &config());
    let counts = word_counts(&document);
    assert_eq!(document.tables.len(), 1, "{}", document.content);
    for word in ["Family", "name", "Bridge", "Lindqvist", "Granite", "Osprey", "door"] {
        assert_eq!(counts.get(word), Some(&1), "{word}: {}", document.content);
    }
}

#[test]
fn a_water_log_with_titles_of_two_lines_is_printed_once() {
    let document = read(POOL, &config());
    let counts = word_counts(&document);
    assert_eq!(document.tables.len(), 1, "{}", document.content);
    for word in [
        "Station",
        "Tester",
        "Morning",
        "Harbour",
        "Lindqvist",
        "Observatory",
        "Moreau",
    ] {
        assert_eq!(counts.get(word), Some(&1), "{word}: {}", document.content);
    }
}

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
use xberg::core::config::{ExtractionConfig, OcrConfig, OutputFormat};

/// A duty list with titles of two lines, and a note at the foot of the page. The font has no map
/// from glyphs to characters, so the page has to be read with OCR. ~keep
const CREW: &[u8] = include_bytes!("fixtures/ocr/two_line_titles_duty_list.pdf");
/// A log of water tests with titles of two lines. ~keep
const POOL: &[u8] = include_bytes!("fixtures/ocr/two_line_titles_water_log.pdf");
/// The duty list with the number of one row again below the table, in 4 points. The text layer holds
/// this number and most rows. ~keep
const NUMBER_BELOW: &[u8] = include_bytes!("fixtures/ocr/number_below_a_table_that_ocr_misses.pdf");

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

/// Every format but plain text builds the page a second time from the lines of the read. ~keep
const FORMATS: [OutputFormat; 2] = [OutputFormat::Plain, OutputFormat::Markdown];

fn config(output_format: OutputFormat) -> ExtractionConfig {
    ExtractionConfig {
        output_format,
        use_cache: false,
        ocr: Some(OcrConfig::default()),
        ..Default::default()
    }
}

fn assert_printed_once(pdf: &[u8], words: &[&str]) {
    for format in FORMATS {
        let document = read(pdf, &config(format.clone()));
        let counts = word_counts(&document);
        assert_eq!(document.tables.len(), 1, "{format:?}: {}", document.content);
        for word in words {
            assert_eq!(counts.get(*word), Some(&1), "{format:?} {word}: {}", document.content);
        }
    }
}

#[test]
fn a_duty_list_with_titles_of_two_lines_is_printed_once() {
    assert_printed_once(
        CREW,
        &["Family", "name", "Bridge", "Lindqvist", "Granite", "Osprey", "door"],
    );
}

#[test]
fn a_water_log_with_titles_of_two_lines_is_printed_once() {
    let words = [
        "Station",
        "Tester",
        "Morning",
        "Harbour",
        "Lindqvist",
        "Observatory",
        "Moreau",
    ];
    assert_printed_once(POOL, &words);
}

/// The number below the table is too small for OCR, so it comes from the text layer. A row of the
/// table has the same number.
///
/// One step adds words of the text layer that OCR missed to the read. Markdown always runs it, and
/// plain text only in a build with PaddleOCR (see `ocr_layer_tokens_2952.rs`). Without it, plain text
/// prints the number once, also at a commit without the check of the table lines. ~keep
#[test]
fn a_number_below_the_table_that_only_the_text_layer_has_stays() {
    for format in FORMATS {
        let document = read(NUMBER_BELOW, &config(format.clone()));
        let counts = word_counts(&document);
        let adds_layer_words = cfg!(any(feature = "paddle-ocr-ort", feature = "paddle-ocr-tract"));
        if adds_layer_words || format != OutputFormat::Plain {
            assert_eq!(counts.get("33.2"), Some(&2), "{format:?}: {}", document.content);
        }
        assert_eq!(counts.get("Fontaine"), Some(&1), "{format:?}: {}", document.content);
    }
}

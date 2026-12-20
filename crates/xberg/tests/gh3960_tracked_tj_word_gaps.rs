//! GH#3960 — text set with `-1 Tc` and a per-glyph `TJ` adjustment, as InDesign sets tracked,
//! justified body text, came out with words split (`pr obni`, `paragrap h`): an adjustment
//! near -120 that only takes back the pull of the negative `Tc` was read as a word gap.
//!
//! The fixture is the reporter's pikepdf reproducer: standard Helvetica, nothing embedded.

#![cfg(feature = "pdf")]

mod helpers;
use helpers::extract_bytes_document_blocking;
use xberg::{ExtractionConfig, OutputFormat};

const LINES: [&str; 2] = [
    "Ovo je probni odlomak koji sam napisao za ovaj test.",
    "This is a plain test paragraph with ordinary English words.",
];

fn extract(output_format: OutputFormat) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/pdf/regressions/word_spacing/gh3960-tracked-tj.pdf");
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("read fixture {path:?}: {e}"));
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        output_format,
        ..Default::default()
    };
    extract_bytes_document_blocking(&bytes, "application/pdf", &config)
        .unwrap_or_else(|e| panic!("extract fixture {path:?}: {e}"))
        .content
}

fn words(text: &str) -> Vec<&str> {
    text.split_whitespace().collect()
}

#[test]
fn tracked_words_stay_whole_in_plain_text() {
    let content = extract(OutputFormat::Plain);
    assert_eq!(words(&content), words(&LINES.join(" ")), "content: {content:?}");
}

#[test]
fn tracked_words_stay_whole_in_markdown() {
    let content = extract(OutputFormat::Markdown);
    assert_eq!(words(&content), words(&LINES.join(" ")), "content: {content:?}");
}

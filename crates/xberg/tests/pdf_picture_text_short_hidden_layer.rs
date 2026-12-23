//! A scan whose hidden layer holds little of its page is read by OCR, whether or not the hidden-layer probe
//! runs for the configuration. A layer that holds its whole short page stays (#4790).
#![cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]

use xberg::{ExtractInput, ExtractionConfig, OcrConfig, core::config::OutputFormat, core::config::PageConfig};

const HEADING: &[u8] = include_bytes!("fixtures/ocr/short_hidden_layer_4790/heading.pdf");
const JUNK: &[u8] = include_bytes!("fixtures/ocr/short_hidden_layer_4790/junk.pdf");
const COMPLETE: &[u8] = include_bytes!("fixtures/ocr/short_hidden_layer_4790/complete.pdf");
const MIXED: &[u8] = include_bytes!("fixtures/ocr/short_hidden_layer_4790/mixed.pdf");
/// Words of the last sentences of the page, which no hidden layer of these files holds.
const BODY_WORDS: [&str; 3] = ["hydrants", "household", "Questions"];

/// The three settings of the read: no OCR block and `auto_rotate` keep the hidden-layer probe from running.
fn settings() -> [(&'static str, Option<OcrConfig>); 3] {
    let rotating = OcrConfig {
        auto_rotate: Some(true),
        ..Default::default()
    };
    [
        ("no OCR block", None),
        ("tesseract", Some(OcrConfig::default())),
        ("auto_rotate", Some(rotating)),
    ]
}

/// The Markdown of each page of `pdf`.
async fn pages_of(pdf: &'static [u8], ocr: Option<OcrConfig>) -> Vec<String> {
    let config = ExtractionConfig {
        use_cache: false,
        output_format: OutputFormat::Markdown,
        ocr,
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    let input = ExtractInput::from_bytes(pdf.to_vec(), "application/pdf", None);
    let mut output = xberg::extract(input, &config).await.expect("extract the file");
    let pages = output.results.remove(0).pages.expect("page output requested");
    pages.into_iter().map(|page| page.content).collect()
}

/// Checks that each page of `pdf` in `scanned` holds the body of the scan, under each setting.
async fn assert_scans_are_read(pdf: &'static [u8], scanned: &[usize]) {
    for (name, ocr) in settings() {
        let pages = pages_of(pdf, ocr).await;
        for &page in scanned {
            for word in BODY_WORDS {
                assert!(
                    pages[page].contains(word),
                    "{name}: {word:?} is missing: {}",
                    pages[page]
                );
            }
        }
    }
}

#[tokio::test]
async fn a_scan_under_a_hidden_heading_is_read() {
    assert_scans_are_read(HEADING, &[0]).await;
}

#[tokio::test]
async fn a_scan_under_a_hidden_junk_layer_is_read() {
    assert_scans_are_read(JUNK, &[0]).await;
}

#[tokio::test]
async fn both_scans_of_a_mixed_document_are_read() {
    assert_scans_are_read(MIXED, &[0, 2]).await;
}

#[tokio::test]
async fn a_hidden_layer_that_holds_its_short_page_is_not_read_again() {
    for (name, ocr) in settings() {
        let pages = pages_of(COMPLETE, ocr).await;
        let words = pages[0]
            .split_whitespace()
            .filter(|word| !word.starts_with('#'))
            .count();
        assert_eq!(words, 19, "{name}: {}", pages[0]);
    }
}

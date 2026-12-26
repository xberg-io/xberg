//! Issue #5115: word spacing split a comma number of a table row and hid the page number under a table.
//!
//! Both PDFs come from the scripts of the issue.

#![cfg(feature = "pdf")]

mod helpers;

use helpers::extract_bytes_document_blocking;
use xberg::OcrMode;
use xberg::core::config::{ContentFilterConfig, ExtractionConfig, OutputFormat, PageConfig};

const TABLE: &[u8] = include_bytes!("fixtures/pdf/issue_5115/table.pdf");
const FOOTER: &[u8] = include_bytes!("fixtures/pdf/issue_5115/footer.pdf");

fn pages(pdf: &[u8], include_footers: bool) -> Vec<String> {
    let config = ExtractionConfig {
        use_cache: false,
        ocr_mode: OcrMode::Disabled,
        output_format: OutputFormat::Markdown,
        content_filter: Some(ContentFilterConfig {
            include_footers,
            ..Default::default()
        }),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    extract_bytes_document_blocking(pdf, "application/pdf", &config)
        .expect("the PDF extracts")
        .pages
        .expect("per-page output requested")
        .into_iter()
        .map(|page| page.content.trim().to_string())
        .collect()
}

#[test]
fn a_comma_number_in_a_word_spaced_row_stays_whole() {
    assert_eq!(
        pages(TABLE, false),
        ["417,295 38604 Par Ksandrecre Ationg 17,295 38,604 17,295 38,604"]
    );
}

/// The footer runs on all eight pages with a counting number, so it prints only when footers are asked for.
#[test]
fn a_word_spaced_running_footer_keeps_its_page_number_under_a_table() {
    let with_footers = pages(FOOTER, true);
    assert_eq!(with_footers.len(), 8);
    assert_eq!(with_footers[3], "TOTALS -- $ $\n\nANNU BU 2024 EXAMPL.ORG 104");
    for (index, page) in with_footers.iter().enumerate() {
        let footer = format!("ANNU BU 2024 EXAMPL.ORG 10{}", index + 1);
        assert!(page.ends_with(&footer), "page {}: {page}", index + 1);
    }
    for (index, page) in pages(FOOTER, false).iter().enumerate() {
        assert!(!page.contains("EXAMPL.ORG"), "page {}: {page}", index + 1);
    }
}

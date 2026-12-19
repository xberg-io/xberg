//! A label printed beside a table whose header band is one closed box stays on the page, even when the
//! table carries every word of it (xberg-io/xberg#3784). The paragraph filter drops a paragraph that a
//! table covers and carries. For a table with a closed-box cell it drops the paragraph only when every
//! line lies in the table. The filter learns of the closed box from the native table, through the
//! extraction entry point, so only an extraction of a real PDF can tell a plumbed flag from a missing one.
//!
//! The page is Table 4.6 of a public statistics textbook in the test corpus. The label "True class" is
//! printed left of the grid, above the word "Total" in the first column. A hand-drawn copy of the page
//! does not form the same paragraph, so the test cuts the real page.
#![cfg(all(feature = "pdf", feature = "tokio-runtime"))]

mod helpers;

use helpers::{extract_bytes_document_blocking, get_test_file_path, skip_if_missing};
use xberg::core::config::{ExtractionConfig, OutputFormat};

const BOOK: &str = "pdf/an_introduction_to_statistical_learning_with_applications_in_r_islr_sixth_printing.pdf";
const PAGE: u32 = 162;

/// The book reduced to the one page.
fn single_page(book: &[u8]) -> Vec<u8> {
    let mut document = lopdf::Document::load_mem(book).expect("the book loads");
    let others: Vec<u32> = document
        .get_pages()
        .keys()
        .copied()
        .filter(|page| *page != PAGE)
        .collect();
    document.delete_pages(&others);
    document.prune_objects();
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).expect("the page saves");
    bytes
}

#[test]
fn a_label_beside_a_closed_box_table_stays_on_the_page() {
    if skip_if_missing(BOOK) {
        return;
    }
    let book = std::fs::read(get_test_file_path(BOOK)).unwrap();
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        enable_quality_processing: false,
        output_format: OutputFormat::Markdown,
        ..Default::default()
    };
    let document = extract_bytes_document_blocking(&single_page(&book), "application/pdf", &config).unwrap();
    assert!(
        !document.tables.is_empty(),
        "the grid is a table:\n{}",
        document.content
    );
    assert!(
        document.content.contains("True class Total"),
        "the label stays beside the table:\n{}",
        document.content
    );
}

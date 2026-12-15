//! Forced OCR of a digital monospace table page keeps each table row on one line (GH#4258).
//!
//! Automatic page segmentation (PSM 3) reads the amount column of these pages as its own text
//! block, after all the row labels.
#![cfg(all(feature = "ocr", feature = "pdf"))]

mod helpers;

use helpers::{extract_uri_document_blocking, get_test_file_path, skip_if_missing};
use xberg::core::config::{ExtractionConfig, OcrConfig, OutputFormat};

/// Whether one output line holds the whole row. Only the spacing within the line is normalized.
fn contains_row(text: &str, row: &str) -> bool {
    text.lines()
        .any(|line| line.split_whitespace().collect::<Vec<_>>().join(" ").contains(row))
}

#[test]
fn should_match_a_row_only_within_one_output_line() {
    let row = "Stripe Settlement +9,250.25";
    assert!(contains_row("11/04 Stripe   Settlement    +9,250.25\n", row));
    assert!(!contains_row("11/04 Stripe Settlement\n+9,250.25", row));
}

fn assert_rows_stay_whole(fixture: &str, output_format: OutputFormat, rows: &[&str]) {
    if skip_if_missing(fixture) {
        return;
    }
    let config = ExtractionConfig {
        force_ocr: true,
        use_cache: false,
        output_format,
        ocr: Some(OcrConfig {
            backend: "tesseract".to_string(),
            language: vec!["eng".to_string()],
            ..Default::default()
        }),
        ..Default::default()
    };
    let document = extract_uri_document_blocking(get_test_file_path(fixture), Some("application/pdf"), &config)
        .expect("forced OCR of a monospace table page must succeed");

    for row in rows {
        assert!(
            contains_row(&document.content, row),
            "{fixture}: the row `{row}` must be read whole:\n{}",
            document.content
        );
    }
}

const STATEMENT_ROWS: &[&str] = &[
    "Beginning Balance (11/01/2026): 42,815.50",
    "Ending Balance (11/30/2026): 49,344.95",
    "11/04 ACH Deposit - Stripe Settlement +9,250.25",
    "11/18 ACH Debit - AWS & Cloud Compute -4,120.80",
];

const INVOICE_ROWS: &[&str] = &[
    "3/4 in Galvanized Anchor Bolts (Box) 7 14.25 99.75",
    "Epoxy Structural Adhesive Tube 4 18.50 74.00",
    "Laser Grade Rod Calibration Fee 3 8.41 25.24",
    "GRAND TOTAL DUE (USD): 215.41",
];

#[test]
fn should_keep_bank_statement_rows_whole_under_forced_ocr() {
    for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
        assert_rows_stay_whole(
            "pdf/evalmatch/lone_star_bank_statement.pdf",
            output_format,
            STATEMENT_ROWS,
        );
    }
}

#[test]
fn should_keep_invoice_rows_whole_under_forced_ocr() {
    for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
        assert_rows_stay_whole(
            "pdf/evalmatch/northstar_decimal_invoice.pdf",
            output_format,
            INVOICE_ROWS,
        );
    }
}

#[test]
fn should_keep_rent_roll_rows_whole_under_forced_ocr() {
    assert_rows_stay_whole(
        "pdf/evalmatch/burnet_commercial_rent_roll.pdf",
        OutputFormat::Plain,
        &["Brazos Coffee Roasters LLC 1,850 4,625.00"],
    );
}

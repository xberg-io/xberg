//! Table shapes on real pages from `test_documents/pdf/regression_pages/` (xberg-io/xberg#3445).
//!
//! The Markdown snapshots in `pdf_regression_pages` pin each page's whole output; these tests state
//! the table rows a reader expects, so a snapshot refresh cannot silently accept a broken grid.

#![cfg(feature = "pdf")]

mod helpers;

use helpers::{extract_uri_document_blocking, get_test_documents_dir};
use xberg::types::Table;
use xberg::{ExtractionConfig, OutputFormat};

#[allow(clippy::print_stderr)]
fn page_tables(stem: &str) -> Option<Vec<Table>> {
    let page = get_test_documents_dir().join(format!("pdf/regression_pages/{stem}.pdf"));
    if !page.exists() {
        assert!(
            std::env::var_os("CI").is_none(),
            "{page:?} is missing; fetch it with: python3 test_documents/scripts/fetch_corpus.py --include 'pdf/**'"
        );
        eprintln!("skipping {stem}: {page:?} is not fetched");
        return None;
    }
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        enable_quality_processing: false,
        output_format: OutputFormat::Markdown,
        ..Default::default()
    };
    let document = extract_uri_document_blocking(&page, Some("application/pdf"), &config)
        .unwrap_or_else(|e| panic!("extract {stem}: {e}"));
    Some(document.tables.iter().map(|table| table.as_ref().clone()).collect())
}

fn trimmed(row: &[String]) -> Vec<&str> {
    row.iter().map(|cell| cell.trim()).collect()
}

fn describe(tables: &[Table]) -> String {
    tables
        .iter()
        .map(xberg::table_to_markdown)
        .collect::<Vec<_>>()
        .join("\n---\n")
}

/// The table on `stem` holding a row that equals `row`, cell for cell.
fn assert_has_row(stem: &str, row: &[&str]) {
    let Some(tables) = page_tables(stem) else {
        return;
    };
    let found = tables
        .iter()
        .flat_map(|table| table.cells.iter())
        .any(|cells| trimmed(cells) == row);
    assert!(found, "{stem}: no table row {row:?}; tables:\n{}", describe(&tables));
}

#[test]
fn log_table_title_lines_stay_out_of_the_header_row() {
    let stem = "gutenberg-33283-p155";
    let Some(tables) = page_tables(stem) else {
        return;
    };
    assert_eq!(tables.len(), 1, "{stem}: tables:\n{}", describe(&tables));
    let cells = &tables[0].cells;
    assert_eq!(trimmed(&cells[0]), ["Number", "log ϵ", "Number", "log ϵ"]);
    assert_eq!(trimmed(&cells[1]), ["1", "0.0000", "6", "1.7918"]);
    assert_eq!(cells.len(), 16, "{stem}: header and the 15 value rows the page prints");
}

#[test]
fn withholding_band_values_split_into_their_unruled_columns() {
    for (stem, row) in [
        (
            "irs-p15t--2025-p57",
            [
                "$577", "$1,036", "$0.00", "10%", "$577", "$288", "$518", "$0.00", "10%", "$288",
            ],
        ),
        (
            "irs-p15t--2025-p58",
            [
                "$1,154", "$2,071", "$0.00", "10%", "$1,154", "$577", "$1,036", "$0.00", "10%", "$577",
            ],
        ),
        (
            "irs-p15t--2025-p60",
            [
                "$2,500", "$4,488", "$0.00", "10%", "$2,500", "$1,250", "$2,244", "$0.00", "10%", "$1,250",
            ],
        ),
    ] {
        assert_has_row(stem, &row);
    }
}

#[test]
fn wrapped_measure_records_read_as_one_row_each() {
    for (stem, first_cell) in [
        ("fr-2026-08190-hcbs-p10", "00961–01–C–LTSS"),
        ("fr-2026-08190-hcbs-p11", "000414–03–C–"),
        ("fr-2026-08190-hcbs-p12", "01823–04–C–"),
        ("fr-2026-08190-hcbs-p15", "01255–01–C–LTSS"),
    ] {
        let Some(tables) = page_tables(stem) else {
            continue;
        };
        let found = tables.iter().any(|table| {
            table.cells.first().is_some_and(|header| {
                let header = trimmed(header).join(" ");
                header.contains("CMIT") && header.contains("Measure steward")
            }) && table
                .cells
                .iter()
                .skip(1)
                .any(|row| row.first().is_some_and(|cell| cell.trim().starts_with(first_cell)))
        });
        assert!(found, "{stem}: no measure table; tables:\n{}", describe(&tables));
    }
}

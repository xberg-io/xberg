//! Final-view extraction for XLSX and XLS workbooks (GH#3444): hidden sheets,
//! rows and columns, merged ranges, and saved number formats.

#![allow(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)] // ~keep: test/bench binaries print by design; org logging policy exempts tests
#![cfg(feature = "excel")]

mod helpers;
use helpers::extract_bytes_document_blocking;

use xberg::core::config::{ExtractionConfig, OutputFormat, SpreadsheetConfig};

const XLSX_MIME: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
const XLS_MIME: &str = "application/vnd.ms-excel";

fn fixture_bytes(name: &str) -> Vec<u8> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/office/final_view")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|error| panic!("fixture {path:?}: {error}"))
}

fn extract(name: &str, mime_type: &str, final_view: bool) -> String {
    let config = ExtractionConfig {
        spreadsheet_options: final_view.then_some(SpreadsheetConfig { final_view: true }),
        output_format: OutputFormat::Markdown,
        ..Default::default()
    };
    extract_bytes_document_blocking(&fixture_bytes(name), mime_type, &config)
        .expect("extraction must succeed")
        .content
}

fn assert_final_view(name: &str, mime_type: &str, expected: &str) {
    assert_eq!(extract(name, mime_type, true), expected, "{name}");
}

#[test]
fn xlsx_final_view_keeps_only_visible_cells() {
    assert_final_view(
        "visibility.xlsx",
        XLSX_MIME,
        "## Visible\n\n\
         | public | right-visible |\n\
         | --- | --- |\n\
         | footer | 80 |\n",
    );
}

#[test]
fn xls_final_view_keeps_only_visible_cells() {
    assert_final_view(
        "visibility.xls",
        XLS_MIME,
        "## Visible\n\n\
         | public | right-visible |\n\
         | --- | --- |\n\
         | footer | 80 |\n",
    );
}

#[test]
fn xlsx_final_view_applies_number_formats() {
    assert_final_view(
        "formats.xlsx",
        XLSX_MIME,
        "## Orders\n\n\
         | Title | 1,234.50 | 12.5% | 0007 | 00042 | 01/01/2024 | - | 1,236.50 |\n\
         | --- | --- | --- | --- | --- | --- | --- | --- |\n",
    );
}

#[test]
fn xls_final_view_applies_number_formats() {
    assert_final_view(
        "formats.xls",
        XLS_MIME,
        "## Orders\n\n\
         | Title | 1,234.50 | 12.5% | 0007 | 00042 | 01/01/2024 | - | 1,236.50 |\n\
         | --- | --- | --- | --- | --- | --- | --- | --- |\n",
    );
}

#[test]
fn xlsx_final_view_blanks_merged_and_hidden_values() {
    assert_final_view(
        "merged-and-hidden-values.xlsx",
        XLSX_MIME,
        "## Merges\n\n\
         | Merged label |  |  |  | 1 |\n\
         | --- | --- | --- | --- | --- |\n\
         |  |  |  |  |  |\n\
         |  |  |  |  |  |\n\
         |  | pipes \\| line break |  |  |  |\n",
    );
}

#[test]
fn raw_extraction_keeps_hidden_content_by_default() {
    let content = extract("visibility.xlsx", XLSX_MIME, false);
    for marker in [
        "hidden-sheet-secret",
        "very-hidden-sheet-secret",
        "hidden-column-secret",
        "zero-width-secret",
        "filtered-row-secret",
        "zero-height-row-secret",
        "collapsed-row-secret",
    ] {
        assert!(content.contains(marker), "raw output must keep {marker}: {content}");
    }

    let formats = extract("formats.xlsx", XLSX_MIME, false);
    assert!(
        formats.contains("0.125"),
        "raw output keeps the stored value: {formats}"
    );
    assert!(
        formats.contains("| 7 |"),
        "raw output keeps the stored value: {formats}"
    );
}

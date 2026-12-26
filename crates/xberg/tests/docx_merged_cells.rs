//! Regression test for xberg-io/xberg#1223 / #1212: DOCX table cells after a
//! horizontal merge must keep their column position. A cell following a
//! gridSpan=2 must land in column 2, not shift to column 1.

#![allow(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)] // ~keep: test/bench binaries print by design; org logging policy exempts tests
#![cfg(feature = "office")]

mod helpers;
use helpers::extract_bytes_document_blocking;

use xberg::core::config::ExtractionConfig;

const DOCX_MIME: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";

#[test]
fn horizontal_merge_keeps_column_alignment() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/office/merged_cells.docx");
    let bytes = std::fs::read(&path).expect("read the committed fixture merged_cells.docx");
    let doc = extract_bytes_document_blocking(&bytes, DOCX_MIME, &ExtractionConfig::default())
        .expect("extraction must succeed");
    let table = doc.tables.first().expect("a table must be extracted");

    let flat: Vec<String> = table.cells.iter().flatten().cloned().collect();
    let joined = flat.join(" | ");
    assert!(joined.contains("Fuse"), "merged header present: {joined}");
    assert!(joined.contains("Circuit"), "circuit header present: {joined}");

    let data_row = table
        .cells
        .iter()
        .find(|r| r.iter().any(|c| c == "101"))
        .expect("row with 101 must exist");
    let row_text = data_row.join(" | ");
    let pos_101 = row_text.find("101").unwrap();
    let pos_40a = row_text.find("40A").expect("40A in same row");
    let pos_blower = row_text.find("Blower").expect("Blower in same row");
    assert!(
        pos_101 < pos_40a && pos_40a < pos_blower,
        "fuse row must stay in order 101, 40A, Blower: {row_text}"
    );
}

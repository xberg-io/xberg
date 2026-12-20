//! Regression tests for a small three-column table that native PDF extraction
//! dropped, tagged or not (xberg-io/xberg#3903).
//!
//! The extractor never read tables from a tagged PDF's structure tree, so a
//! table only the tags identify was lost. The ruled table was found by the line
//! detector and then rejected as prose because a third of its cells start with a
//! lowercase word (`ca. 6 Wochen`), although rules close every cell.
//!
//! A declared table is read only when it is a data grid, and only its own region
//! is withheld from the heuristic table pass.

#![cfg(feature = "pdf")]

mod helpers;

use flate2::read::GzDecoder;
use helpers::extract_bytes_document_blocking;
use std::io::Read;
use xberg::{ExtractedDocument, ExtractionConfig, OutputFormat};

/// LibreOffice's layout without rules, tagged `Table`/`THead`/`TBody`/`TR`/`TH`/`TD`.
const TAGGED: &[u8] = include_bytes!("fixtures/pdf_simple_table_3903/tagged.pdf.gz");
/// WeasyPrint's layout, untagged, every cell bordered by its own segments.
const RULED: &[u8] = include_bytes!("fixtures/pdf_simple_table_3903/ruled.pdf.gz");
/// `TAGGED` with `/MarkInfo << /Suspects true >>`.
const SUSPECTS: &[u8] = include_bytes!("fixtures/pdf_simple_table_3903/tagged-suspects.pdf.gz");
/// A tagged two-by-two `Table` whose cells are paragraphs of two sentences.
const LAYOUT: &[u8] = include_bytes!("fixtures/pdf_simple_table_3903/tagged-layout.pdf.gz");
/// `TAGGED`, and below it an untagged, unruled numeric table.
const MIXED: &[u8] = include_bytes!("fixtures/pdf_simple_table_3903/tagged-and-untagged.pdf.gz");

const EXPECTED: [[&str; 3]; 4] = [
    ["Haushaltsgröße", "Bearbeitungszeit", "Hinweis"],
    ["1 Person", "ca. 6 Wochen", "bei vollständigen Unterlagen"],
    ["2–3 Personen", "ca. 7 Wochen", "–"],
    ["4 Personen und mehr", "ca. 8 Wochen", "Nachweise für jedes Mitglied"],
];

fn decompress(fixture: &[u8]) -> Vec<u8> {
    let mut pdf = Vec::new();
    GzDecoder::new(fixture).read_to_end(&mut pdf).unwrap();
    pdf
}

fn extract(fixture: &[u8]) -> ExtractedDocument {
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        enable_quality_processing: false,
        output_format: OutputFormat::Markdown,
        ..Default::default()
    };
    extract_bytes_document_blocking(&decompress(fixture), "application/pdf", &config).unwrap()
}

fn tagged_tables(fixture: &[u8]) -> usize {
    let document = xberg_native_pdf::PdfDocument::from_bytes(decompress(fixture)).unwrap();
    document.extract_tagged_tables(0).unwrap().len()
}

fn trimmed(table: &xberg::Table) -> Vec<Vec<&str>> {
    table
        .cells
        .iter()
        .map(|row| row.iter().map(|cell| cell.trim()).collect())
        .collect()
}

fn is_issue_table(table: &xberg::Table) -> bool {
    let expected: Vec<Vec<&str>> = EXPECTED.iter().map(|row| row.to_vec()).collect();
    trimmed(table) == expected
}

fn assert_issue_table(document: &ExtractedDocument) {
    let [table] = document.tables.as_slice() else {
        panic!(
            "expected the one table, got {}: {}",
            document.tables.len(),
            document.content
        );
    };
    assert!(is_issue_table(table), "{:?}", trimmed(table));
    assert_eq!(table.page_number, 1);
    assert!(table.bounding_box.is_some(), "the table must claim its region");
    assert_eq!(
        document.content.matches("bei vollständigen Unterlagen").count(),
        1,
        "the table text must not be repeated as prose: {}",
        document.content
    );
}

#[test]
fn tagged_table_is_read_from_the_structure_tree() {
    assert_issue_table(&extract(TAGGED));
}

#[test]
fn ruled_table_with_lowercase_led_cells_is_detected() {
    assert_issue_table(&extract(RULED));
}

#[test]
fn suspect_structure_tree_yields_no_tagged_table() {
    assert_eq!(tagged_tables(TAGGED), 1, "control: the same tree without /Suspects");
    assert_eq!(tagged_tables(SUSPECTS), 0);
}

#[test]
fn tagged_layout_table_of_paragraphs_is_not_a_table() {
    assert_eq!(tagged_tables(LAYOUT), 0);
    let document = extract(LAYOUT);
    assert!(document.tables.is_empty(), "{:?}", document.tables);
}

#[test]
fn tagged_table_leaves_the_rest_of_its_page_to_the_heuristic() {
    let document = extract(MIXED);
    assert_eq!(document.tables.len(), 2, "{}", document.content);
    assert_eq!(document.tables.iter().filter(|table| is_issue_table(table)).count(), 1);
    assert!(
        document
            .tables
            .iter()
            .any(|table| table.cells.iter().flatten().any(|cell| cell.contains("1,422"))),
        "the untagged numeric table must be found: {:?}",
        document.tables
    );
    assert!(document.tables.iter().all(|table| table.page_number == 1));
}

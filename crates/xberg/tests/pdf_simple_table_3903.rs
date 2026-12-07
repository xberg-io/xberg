//! Regression tests for a small three-column table that native PDF extraction
//! dropped, tagged or not (xberg-io/xberg#3903).
//!
//! The extractor never read tables from a tagged PDF's structure tree, so a
//! table only the tags identify was lost. The ruled table was found by the line
//! detector and then rejected as prose because a third of its cells start with a
//! lowercase word (`ca. 6 Wochen`), although rules close every cell.

#![cfg(feature = "pdf")]

mod helpers;

use flate2::read::GzDecoder;
use helpers::extract_bytes_document_blocking;
use std::io::Read;
use xberg::{ExtractedDocument, ExtractionConfig};

/// LibreOffice's layout without rules, tagged `Table`/`THead`/`TBody`/`TR`/`TH`/`TD`.
const TAGGED: &[u8] = include_bytes!("fixtures/pdf_simple_table_3903/tagged.pdf.gz");
/// WeasyPrint's layout, untagged, every cell bordered by its own segments.
const RULED: &[u8] = include_bytes!("fixtures/pdf_simple_table_3903/ruled.pdf.gz");

const EXPECTED: [[&str; 3]; 4] = [
    ["Haushaltsgröße", "Bearbeitungszeit", "Hinweis"],
    ["1 Person", "ca. 6 Wochen", "bei vollständigen Unterlagen"],
    ["2–3 Personen", "ca. 7 Wochen", "–"],
    ["4 Personen und mehr", "ca. 8 Wochen", "Nachweise für jedes Mitglied"],
];

fn extract(fixture: &[u8]) -> ExtractedDocument {
    let mut pdf = Vec::new();
    GzDecoder::new(fixture).read_to_end(&mut pdf).unwrap();
    let config = ExtractionConfig {
        disable_ocr: true,
        use_cache: false,
        enable_quality_processing: false,
        ..Default::default()
    };
    extract_bytes_document_blocking(&pdf, "application/pdf", &config).unwrap()
}

fn assert_issue_table(document: &ExtractedDocument) {
    let [table] = document.tables.as_slice() else {
        panic!(
            "expected the one table, got {}: {}",
            document.tables.len(),
            document.content
        );
    };
    let cells: Vec<Vec<&str>> = table
        .cells
        .iter()
        .map(|row| row.iter().map(|cell| cell.trim()).collect())
        .collect();
    let expected: Vec<Vec<&str>> = EXPECTED.iter().map(|row| row.to_vec()).collect();
    assert_eq!(cells, expected);
    assert_eq!(table.page_number, 1);
    assert!(table.bounding_box.is_some(), "the table must claim its region");
}

#[test]
fn tagged_table_is_read_from_the_structure_tree() {
    assert_issue_table(&extract(TAGGED));
}

#[test]
fn ruled_table_with_lowercase_led_cells_is_detected() {
    assert_issue_table(&extract(RULED));
}

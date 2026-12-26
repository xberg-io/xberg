//! OCR must not build a table from labels that only sit in scattered positions, and a real
//! table must stay a table. The pages are invented: `make_ocr_layout_fixtures.py` draws them.
#![cfg(feature = "ocr")]

mod helpers;

use helpers::extract_bytes_document_blocking;
use xberg::core::config::{ExtractionConfig, OcrConfig, OutputFormat};
use xberg::types::TesseractConfig;

fn config(format: OutputFormat) -> ExtractionConfig {
    ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: "tesseract".to_string(),
            language: vec!["eng".to_string()],
            tesseract_config: Some(TesseractConfig::default()),
            backend_options: Some(serde_json::json!({ "use_cache": false })),
            ..Default::default()
        }),
        output_format: format,
        ocr_mode: xberg::OcrMode::Force,
        use_cache: false,
        ..Default::default()
    }
}

fn read_page(name: &str, format: OutputFormat) -> xberg::types::ExtractedDocument {
    let path = format!("{}/tests/data/ocr_layout/{name}", env!("CARGO_MANIFEST_DIR"));
    let bytes = std::fs::read(&path).unwrap_or_else(|error| panic!("fixture {path}: {error}"));
    extract_bytes_document_blocking(&bytes, "image/png", &config(format)).expect("OCR extraction")
}

const FORMATS: [OutputFormat; 2] = [OutputFormat::Plain, OutputFormat::Markdown];

fn assert_text_without_table(name: &str, labels: &[&str]) {
    for format in FORMATS {
        let doc = read_page(name, format.clone());
        assert!(
            doc.tables.is_empty(),
            "{name} {format:?}: scattered labels became {} table(s): {:?}",
            doc.tables.len(),
            doc.tables.iter().map(|table| table.cells.clone()).collect::<Vec<_>>()
        );
        assert!(
            !doc.content.contains("| ---"),
            "{name} {format:?}: content holds a table: {}",
            doc.content
        );
        for label in labels {
            assert_eq!(
                doc.content.matches(label).count(),
                1,
                "{name} {format:?}: label {label:?} must appear once in: {}",
                doc.content
            );
        }
    }
}

#[test]
fn scattered_cover_blocks_stay_text() {
    assert_text_without_table(
        "cover_scattered.png",
        &[
            "HARBOR",
            "CITY",
            "Annual",
            "Review",
            "Seventh Edition",
            "Prepared for the council",
            "Office of Planning",
            "Spring Volume Two",
        ],
    );
}

#[test]
fn numeric_cover_stays_text_and_keeps_each_word() {
    let mut expected: Vec<_> = "Annual report 2024 Prepared for the council 2025"
        .split_whitespace()
        .collect();
    expected.sort_unstable();
    for format in FORMATS {
        let doc = read_page("cover_numeric.png", format.clone());
        assert!(doc.tables.is_empty(), "{format:?}: {:?}", doc.tables);
        let mut actual: Vec<_> = doc.content.split_whitespace().collect();
        actual.sort_unstable();
        assert_eq!(actual, expected, "{format:?}: {}", doc.content);
    }
}

#[test]
fn loose_grid_of_map_labels_stays_text() {
    assert_text_without_table(
        "map_loose_grid.png",
        &[
            "Pine Ridge",
            "Cedar Point",
            "Fox Hollow",
            "Quarry Hill",
            "Salt Marsh",
            "Bell Tower",
        ],
    );
}

// The PDF build drops a two-column OCR grid before the shape rule runs, as the base does. ~keep
#[test]
#[cfg(not(feature = "pdf"))]
fn ledger_with_one_value_per_row_stays_one_table_with_each_cell_once() {
    let cells = ["Debit", "Credit", "100", "200", "300", "400"];
    for format in FORMATS {
        let doc = read_page("ledger_plain.png", format.clone());
        assert_eq!(doc.tables.len(), 1, "ledger {format:?}: expected one table");
        for cell in cells {
            assert_eq!(
                doc.content.matches(cell).count(),
                1,
                "ledger {format:?}: cell {cell:?} must appear once in: {}",
                doc.content
            );
        }
    }
}

#[test]
fn ruled_table_stays_one_table_with_each_cell_once() {
    let cells = [
        "Anvil", "Bucket", "Chisel", "Ladder", "12.50", "50.00", "3.20", "32.00", "5.75", "40.25", "48.00", "96.00",
    ];
    for format in FORMATS {
        let doc = read_page("ruled_table.png", format.clone());
        assert_eq!(doc.tables.len(), 1, "ruled_table {format:?}: expected one table");
        for cell in cells {
            assert_eq!(
                doc.content.matches(cell).count(),
                1,
                "ruled_table {format:?}: cell {cell:?} must appear once in: {}",
                doc.content
            );
        }
    }
}

#[test]
#[cfg(feature = "pdf")]
fn lossy_ruled_table_claims_complete_rows_from_one_hocr_paragraph() {
    let bytes = include_bytes!("data/ocr_layout/ruled_table.png");
    let cells = [
        ["", "Qty", "Price", "Total"],
        ["Anvil", "14", "12.50", "50.00"],
        ["Bucket", "10", "3.20", "32.00"],
        ["Chisel", "27", "5.75", "40.25"],
        ["Ladder", "32", "48.00", "96.00"],
    ];
    for format in FORMATS {
        let mut cfg = config(format.clone());
        let tesseract = cfg.ocr.as_mut().unwrap().tesseract_config.as_mut().unwrap();
        tesseract.psm = Some(3);
        tesseract.table_min_confidence = 89.0;
        let doc = extract_bytes_document_blocking(bytes, "image/png", &cfg).expect("OCR extraction");

        assert_eq!(doc.tables.len(), 1, "{format:?}");
        assert_eq!(doc.tables[0].cells, cells, "{format:?}");
        let expected = match format {
            OutputFormat::Plain => {
                "Item Qty Price Total\n\n Qty Price Total\nAnvil 14 12.50 50.00\nBucket 10 3.20 32.00\nChisel 27 5.75 40.25\nLadder 32 48.00 96.00"
            }
            OutputFormat::Markdown => {
                "Item Qty Price Total\n\n|  | Qty | Price | Total |\n| --- | --- | --- | --- |\n| Anvil | 14 | 12.50 | 50.00 |\n| Bucket | 10 | 3.20 | 32.00 |\n| Chisel | 27 | 5.75 | 40.25 |\n| Ladder | 32 | 48.00 | 96.00 |"
            }
            _ => unreachable!(),
        };
        assert_eq!(doc.content.trim_end(), expected, "{format:?}");
    }
}

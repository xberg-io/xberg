#![cfg(all(
    feature = "ocr",
    feature = "pdf",
    feature = "layout-detection",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]

mod helpers;

use std::path::PathBuf;

use sha2::{Digest, Sha256};
use xberg::core::config::layout::LayoutDetectionConfig;
use xberg::core::config::{ExtractionConfig, OcrConfig, OcrMode, OutputFormat, PageConfig};
use xberg::types::{ExtractedDocument, ExtractionMethod, Table};

fn extract(name: &str, digest: &str) -> ExtractedDocument {
    let path = helpers::get_test_file_path(&format!("pdf/regression_pages/{name}"));
    let bytes = std::fs::read(&path).expect("the pinned public page is required");
    assert_eq!(hex::encode(Sha256::digest(&bytes)), digest);
    let config = ExtractionConfig {
        use_cache: false,
        output_format: OutputFormat::Markdown,
        ocr_mode: OcrMode::Force,
        layout: Some(LayoutDetectionConfig::default()),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ocr: Some(OcrConfig {
            backend: "tesseract".into(),
            language: vec!["eng".into()],
            tessdata_path: Some(PathBuf::from(
                std::env::var_os("TESSDATA_PREFIX").expect("supply the pinned Tesseract models"),
            )),
            ..Default::default()
        }),
        ..Default::default()
    };
    let document = helpers::extract_uri_document_blocking(path, Some("application/pdf"), &config)
        .unwrap_or_else(|_| panic!("forced layout OCR failed"));
    assert_eq!(document.extraction_method, Some(ExtractionMethod::Ocr));
    assert_eq!(document.pages.len(), 1);
    assert_eq!(document.pages[0].page_number, 1);
    document
}

#[path = "ocr_table_page_projection_5749/coverage.rs"]
mod coverage;

#[test]
#[ignore = "requires pinned public PDFs and the native layout/Tesseract model setup"]
fn irs_page_and_document_publish_the_same_resolved_ocr_grid() {
    let result = extract(
        "irs-i1040tt--2024-p19.pdf",
        "d07c087c1787b82c5b33ec74a9124750b20f819c5ee76be9a9fb4f18825abdb3",
    );
    let [document_table] = result.tables.as_slice() else {
        panic!("expected one document grid; count={}", result.tables.len());
    };
    let [page_table] = result.pages[0].tables.as_slice() else {
        panic!("expected one page grid; count={}", result.pages[0].tables.len());
    };
    coverage::report(page_table, document_table);
    let shape = |table: &Table| (table.cells.len(), table.cells.iter().map(Vec::len).max().unwrap_or(0));
    assert!(!document_table.cells.is_empty());
    assert_eq!(document_table.page_number, 1);
    assert_eq!(page_table.page_number, 1);
    assert_eq!(
        shape(document_table),
        shape(page_table),
        "resolved OCR grid shape parity"
    );
    assert!(
        document_table.cells == page_table.cells,
        "resolved OCR grid cell parity"
    );
    assert!(document_table.bounding_box.is_some());
    assert_eq!(
        document_table.bounding_box, page_table.bounding_box,
        "resolved OCR grid frame parity"
    );
}

#[test]
#[ignore = "requires pinned public PDFs and the native layout/Tesseract model setup"]
fn budget_amount_appears_once_in_both_table_projections_and_markdown_views() {
    let result = extract(
        "budget-fy1997-historical-tables-p26.pdf",
        "4a325da9843c28f6ff6075d62ce61d7865dc5daf0bc3da734109d6328334eade",
    );
    match (result.pages[0].tables.as_slice(), result.tables.as_slice()) {
        ([page], [document]) => coverage::report(page, document),
        (page, document) => println!(
            "proof5749_coverage unavailable=table_count page_tables={} document_tables={}",
            page.len(),
            document.len()
        ),
    }
    let amount = |text: &str| {
        text.split(|c: char| !c.is_ascii_digit() && c != ',' && c != '.')
            .filter(|token| *token == "3,967.7")
            .count()
    };
    let grid_amount = |tables: &[std::sync::Arc<Table>]| {
        tables
            .iter()
            .flat_map(|table| table.cells.iter().flatten())
            .map(|cell| amount(cell))
            .sum::<usize>()
    };
    assert_eq!(
        (
            grid_amount(&result.tables),
            amount(&result.content),
            grid_amount(&result.pages[0].tables),
            amount(&result.pages[0].content),
        ),
        (1, 1, 1, 1),
        "p26 must preserve the amount once in both table and text views"
    );
}

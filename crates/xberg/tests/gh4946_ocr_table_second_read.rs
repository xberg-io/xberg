//! A scanned table row keeps the second read's better label instead of printing the first
//! read's misread label or a duplicated row (issue #4946).

#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "ocr-tesseract-bundled-eng",
    feature = "tokio-runtime"
))]

mod helpers;

use sha2::{Digest, Sha256};
use xberg::{ExtractionConfig, OcrConfig, OutputFormat};

fn fixture() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/pdf/regressions/scan_detect/gh1793-control-image-75pct-no-text.pdf")
}

fn extract(bytes: &[u8]) -> xberg::ExtractedDocument {
    let models = tempfile::tempdir().unwrap();
    let english = xberg_tesseract::bundled_eng_traineddata().expect("bundled English");
    assert_eq!(
        hex::encode(Sha256::digest(english)),
        "7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2"
    );
    std::fs::write(models.path().join("eng.traineddata"), english).unwrap();
    let config = ExtractionConfig {
        use_cache: false,
        output_format: OutputFormat::Plain,
        ocr: Some(OcrConfig {
            tessdata_path: Some(models.path().to_path_buf()),
            ..Default::default()
        }),
        ..Default::default()
    };
    helpers::extract_bytes_document_blocking(bytes, "application/pdf", &config).unwrap()
}

#[test]
fn scanned_table_row_keeps_the_second_read_label() {
    let bytes = std::fs::read(fixture()).unwrap();
    let result = extract(&bytes);
    assert!(result.metadata.ocr_used, "the fixture is a scanned page");
    let expected_row = "Transfers In 3,250,000 3,250,000 3,250,000 3,250,000 3,250,000";
    let rows: Vec<&str> = result
        .content
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("Transfers"))
        .collect();
    assert_eq!(rows, [expected_row], "content:\n{}", result.content);
    assert!(!result.content.contains("Transfers tn"), "{}", result.content);
    assert_eq!(result.content.matches("Transfers In").count(), 1, "{}", result.content);
    // The two reads disagree on the first and the last number, and both readings print (#4963).
    let total = "Total Revenues 85,782,800 89,782,800 88,302,100 90,772,900 93,317,300 95,936,500 9,936,500";
    assert!(
        result.content.lines().any(|line| line.trim() == total),
        "the following table row stays whole:\n{}",
        result.content
    );
    let [table] = result.tables.as_slice() else {
        panic!("expected one table, found {}", result.tables.len());
    };
    let transfers = table
        .cells
        .iter()
        .find(|row| row.first().is_some_and(|cell| cell.contains("Transfers")))
        .unwrap_or_else(|| panic!("no Transfers row in {:?}", table.cells));
    assert_eq!(
        transfers,
        &[
            "Transfers In".to_owned(),
            "3,250,000".to_owned(),
            "3,250,000".to_owned(),
            "3,250,000".to_owned(),
            "3,250,000".to_owned(),
            "3,250,000".to_owned(),
        ]
    );
    assert!(
        table.cells.iter().flatten().all(|cell| !cell.contains("tn")),
        "{:?}",
        table.cells
    );
}

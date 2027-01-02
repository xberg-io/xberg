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
    // The 5/9 confusion is omitted, while distinct readings still print (#4963, #5819).
    let total = "Total Revenues 85,782,800 88,302,100 90,772,900 93,317,300 95,936,500 9,936,500";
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

#[test]
#[ignore = "requires XBERG_OSD_TEST_MODEL pointing to the pinned tessdata_fast OSD model"]
fn rotated_financial_table_preserves_directional_numeric_readings() {
    let models = tempfile::tempdir().unwrap();
    let english = xberg_tesseract::bundled_eng_traineddata().expect("bundled English");
    assert_eq!(
        hex::encode(Sha256::digest(english)),
        "7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2"
    );
    let osd = std::fs::read(std::env::var_os("XBERG_OSD_TEST_MODEL").expect("set the pinned OSD model path")).unwrap();
    assert_eq!(osd.len(), 10_562_727);
    assert_eq!(
        hex::encode(Sha256::digest(&osd)),
        "9cf5d576fcc47564f11265841e5ca839001e7e6f38ff7f7aacf46d15a96b00ff"
    );
    std::fs::write(models.path().join("eng.traineddata"), english).unwrap();
    std::fs::write(models.path().join("osd.traineddata"), osd).unwrap();
    let bytes = include_bytes!("fixtures/ocr/rotated_financial_table.pdf");
    assert_eq!(
        hex::encode(Sha256::digest(bytes)),
        "516c699ca846a70118f5b75537d56a43e9d2ff303c3b013f2fe19561a9a5c3d4"
    );
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Force,
        use_cache: false,
        output_format: OutputFormat::Markdown,
        ocr: Some(OcrConfig {
            tessdata_path: Some(models.path().to_path_buf()),
            tesseract_config: Some(xberg::types::TesseractConfig {
                psm: Some(1),
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    };
    let result = helpers::extract_bytes_document_blocking(bytes, "application/pdf", &config).unwrap();
    assert_eq!(result.extraction_method, Some(xberg::types::ExtractionMethod::Ocr));
    let row = |first: &str, second: &str| {
        result
            .content
            .lines()
            .find(|line| line.contains(first) && line.contains(second))
            .unwrap_or_else(|| panic!("missing row {first} / {second}:\n{}", result.content))
    };
    let rent = row("Rent 107", "Fuel 108");
    assert!(rent.contains("78,173") && !rent.contains("18,173"), "{rent}");
    let legal = row("Legal 296", "Postage 297");
    assert!(legal.contains("75,067") && !legal.contains("15,067"), "{legal}");
    let first = legal.find("14,694").expect("the first reading remains");
    let second = legal.find("74,694").expect("the opposite-order reading remains");
    assert!(first < second, "{legal}");
}

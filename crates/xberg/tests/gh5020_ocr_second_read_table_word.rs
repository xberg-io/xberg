#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "tokio-runtime",
    feature = "bundle-tessdata-eng",
    not(target_arch = "wasm32")
))]

mod helpers;

use sha2::{Digest, Sha256};
use xberg::{ExtractionConfig, OcrConfig, OutputFormat, PageConfig};

const LEDGER: &[u8] = include_bytes!("fixtures/ocr_second_read_table_5020/ledger.pdf");

fn bundled_model() -> tempfile::TempDir {
    let models = tempfile::tempdir().unwrap();
    let english = xberg_tesseract::bundled_eng_traineddata().expect("bundled English");
    assert_eq!(
        hex::encode(Sha256::digest(english)),
        "7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2"
    );
    std::fs::write(models.path().join("eng.traineddata"), english).unwrap();
    models
}

#[test]
fn a_faint_ledger_keeps_the_right_word_in_its_table_cell() {
    assert_eq!(
        hex::encode(Sha256::digest(LEDGER)),
        "ff483a0abe4fca076409ac5b6e708e594c93213b0c585b75bf593b1002152df0"
    );
    let models = bundled_model();
    let config = ExtractionConfig {
        use_cache: false,
        output_format: OutputFormat::Plain,
        ocr: Some(OcrConfig {
            tessdata_path: Some(models.path().to_path_buf()),
            ..Default::default()
        }),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    let result = helpers::extract_bytes_document_blocking(LEDGER, "application/pdf", &config).unwrap();
    // The two reads differ on the last number, and both print in one cell (#4963). ~keep
    let row = "Roof inspection 1174781693 358502 9364 9264";
    assert!(
        result.content.lines().any(|line| line.trim() == row),
        "content:\n{}",
        result.content
    );
    assert!(!result.content.contains("Raof"), "content:\n{}", result.content);
    let page = &result.pages.as_ref().expect("requested page output")[0];
    assert!(
        page.content.lines().any(|line| line.trim() == row),
        "page content:\n{}",
        page.content
    );
    assert!(!page.content.contains("Raof"), "page content:\n{}", page.content);
    let table = &result.tables[0];
    assert!(
        table.cells.iter().any(|cells| {
            cells
                == &[
                    "Roof inspection".to_owned(),
                    "1174781693".to_owned(),
                    "358502".to_owned(),
                    "9364 9264".to_owned(),
                ]
        }),
        "table cells: {:?}",
        table.cells
    );
    assert!(
        table.cells.iter().flatten().all(|cell| !cell.contains("Raof")),
        "table cells: {:?}",
        table.cells
    );
}

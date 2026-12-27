//! A tilted scan of a number table prints each cell once: the deskewed first read and the second
//! read are matched in one frame (issue #5153).
#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "tokio-runtime",
    feature = "ocr-tesseract-bundled-eng",
    not(target_arch = "wasm32")
))]

mod helpers;

use sha2::{Digest, Sha256};
use xberg::{ExtractionConfig, OcrConfig, OcrMode, OutputFormat};

/// NACA Report 1135, page 25: a supersonic flow table scanned about one degree off level.
const PAGE: &str = "pdf/regression_pages/nasa-naca-report-1135-p25.pdf";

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

/// The numbers of three characters or more that stand twice in a row in one line.
fn repeated_numbers(text: &str) -> Vec<&str> {
    let is_number = |word: &str| word.len() >= 3 && word.chars().all(|c| c.is_ascii_digit() || c == '.');
    text.lines()
        .flat_map(|line| {
            let words: Vec<&str> = line.split_whitespace().collect();
            words
                .windows(2)
                .filter(|pair| pair[0] == pair[1] && is_number(pair[0]))
                .map(|pair| pair[0])
                .collect::<Vec<_>>()
        })
        .collect()
}

#[test]
fn a_tilted_number_table_prints_each_cell_once() {
    if helpers::skip_if_missing(PAGE) {
        return;
    }
    let pdf = std::fs::read(helpers::get_test_file_path(PAGE)).unwrap();
    let models = bundled_model();
    let config = ExtractionConfig {
        use_cache: false,
        ocr_mode: OcrMode::Force,
        output_format: OutputFormat::Plain,
        ocr: Some(OcrConfig {
            backend: "tesseract".into(),
            language: vec!["eng".into()],
            tessdata_path: Some(models.path().to_path_buf()),
            ..Default::default()
        }),
        ..Default::default()
    };

    let result = helpers::extract_bytes_document_blocking(&pdf, "application/pdf", &config).unwrap();

    let row = result
        .content
        .lines()
        .find(|line| line.trim_start().starts_with("3.06 2489"))
        .unwrap_or_else(|| panic!("the row of Mach 3.06 is read:\n{}", result.content));
    for cell in ["3481", "1631", "4717"] {
        assert_eq!(row.split_whitespace().filter(|word| *word == cell).count(), 1, "{row}");
    }
    for piece in ["483", "97772"] {
        assert!(!row.split_whitespace().any(|word| word == piece), "{row}");
    }
    assert_eq!(repeated_numbers(&result.content), Vec::<&str>::new());
}

#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "tokio-runtime",
    feature = "ocr-tesseract-bundled-eng",
    not(target_arch = "wasm32")
))]

mod helpers;

use sha2::{Digest, Sha256};
use xberg::{ExtractionConfig, OcrConfig, OutputFormat};

const GRAIN: &[u8] = include_bytes!("fixtures/ocr_film_grain_5043/grain-18.pdf");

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
fn a_grainy_scan_keeps_only_its_printed_lines() {
    assert_eq!(
        hex::encode(Sha256::digest(GRAIN)),
        "6f16f4a3dbc4bbb8bade7fde242d5dc7977d15efe430cbc417c76aa8f72eb82b"
    );
    let models = bundled_model();
    let config = ExtractionConfig {
        use_cache: false,
        output_format: OutputFormat::Plain,
        ocr: Some(OcrConfig {
            tessdata_path: Some(models.path().to_path_buf()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let result = helpers::extract_bytes_document_blocking(GRAIN, "application/pdf", &config).unwrap();
    let expected = "Annual report of the city library\n\
The main hall was open on 302 days.\n\
Visitors borrowed 48210 books and 1935 maps\n\
The new reading room has 64 seats.\n\
Repairs of the roof cost 7300 dollars.\n\
The council will meet again in October.";
    let lines: Vec<&str> = result
        .content
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    assert_eq!(lines.join("\n"), expected, "content:\n{}", result.content);
    assert_eq!(result.content.split_whitespace().count(), 42);
    assert!(
        result.processing_warnings.is_empty(),
        "{:?}",
        result.processing_warnings
    );
}

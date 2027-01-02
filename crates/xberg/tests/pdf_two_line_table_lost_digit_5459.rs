//! OCR of a ruled table with two-line cells and a lost digit prints its rows once with full amounts.
#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "ocr-tesseract-bundled-eng",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]

mod helpers;

use std::io::Read as _;

use flate2::read::GzDecoder;
use xberg::{ExtractedDocument, ExtractionConfig, OcrConfig, OcrMode, OutputFormat, ResultFormat};

/// `tall_table.py` from #5459: 19 ruled rows whose Item cell takes two lines and whose last amount digit has no Unicode value.
const TALL_TABLE: &[u8] = include_bytes!("fixtures/pdf/issue_5459/tall-table.pdf.gz");

fn extract(ocr_mode: OcrMode, output_format: OutputFormat) -> ExtractedDocument {
    let mut pdf = Vec::new();
    GzDecoder::new(TALL_TABLE).read_to_end(&mut pdf).unwrap();
    let models = tempfile::tempdir().unwrap();
    std::fs::write(
        models.path().join("eng.traineddata"),
        xberg_tesseract::bundled_eng_traineddata().expect("bundled English"),
    )
    .unwrap();
    let config = ExtractionConfig {
        use_cache: false,
        ocr_mode,
        output_format,
        result_format: ResultFormat::Unified,
        ocr: Some(OcrConfig {
            backend: "tesseract".into(),
            language: vec!["eng".into()],
            tessdata_path: Some(models.path().to_path_buf()),
            ..Default::default()
        }),
        ..Default::default()
    };
    helpers::extract_bytes_document_blocking(&pdf, "application/pdf", &config).unwrap()
}

#[test]
fn ocr_prints_a_two_line_table_with_recovered_digits_once() {
    for ocr_mode in [OcrMode::Auto, OcrMode::Force] {
        for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
            let document = extract(ocr_mode.clone(), output_format.clone());
            let content = &document.content;
            for amount in ["30.71", "41.78", "52.76", "74.72", "87.73"] {
                assert_eq!(
                    content.matches(amount).count(),
                    1,
                    "{ocr_mode:?} {output_format:?}: {amount} not printed once:\n{content}"
                );
            }
            let row: Vec<&str> = content.lines().filter(|line| line.contains("B14")).collect();
            assert_eq!(
                row.len(),
                1,
                "{ocr_mode:?} {output_format:?}: B14 printed {} times:\n{content}",
                row.len()
            );
            assert!(
                row[0].contains("74.72"),
                "{ocr_mode:?} {output_format:?}: B14 row lost its amount: {}",
                row[0]
            );
            assert!(
                !content.contains('\u{FFFD}'),
                "{ocr_mode:?} {output_format:?}: lost-glyph marker remains:\n{content}"
            );
        }
    }
}

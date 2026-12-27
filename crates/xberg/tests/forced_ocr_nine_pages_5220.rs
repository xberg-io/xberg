#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "tokio-runtime",
    feature = "bundle-tessdata-eng"
))]

mod helpers;

use std::collections::HashMap;
use xberg::{ExtractionConfig, OcrConfig, OcrMode, OutputFormat};

const PAGES: [&str; 9] = [
    "pdf/regression_pages/irs-p946--2024-p75.pdf",
    "pdf/regression_pages/budget-fy1997-historical-tables-p4.pdf",
    "pdf/regression_pages/budget-fy1997-historical-tables-p109.pdf",
    "pdf/regression_pages/budget-fy1997-historical-tables-p110.pdf",
    "pdf/regression_pages/budget-fy1997-historical-tables-p111.pdf",
    "pdf/regression_pages/treasury-frusg-fy2025-p152.pdf",
    "pdf/regression_pages/plos-journal.pone.0302978-p12.pdf",
    "pdf/regression_pages/usgs-ofr20221063-p28.pdf",
    "pdf/ft_ACN_2009_page_102_t0.pdf",
];

fn numbers(text: &str) -> HashMap<String, usize> {
    let bytes = text.as_bytes();
    let mut counts = HashMap::new();
    let mut index = 0;
    while index < bytes.len() {
        if !bytes[index].is_ascii_digit() {
            index += 1;
            continue;
        }
        let start = index;
        index += 1;
        while index < bytes.len() && matches!(bytes[index], b'0'..=b'9' | b'.' | b',' | b'%') {
            index += 1;
        }
        let token = &text[start..index];
        if token.len() >= 3 {
            *counts.entry(token.to_string()).or_insert(0) += 1;
        }
    }
    counts
}

fn config(format: OutputFormat, mode: OcrMode, models: &std::path::Path) -> ExtractionConfig {
    ExtractionConfig {
        use_cache: false,
        output_format: format,
        ocr_mode: mode,
        ocr: Some(OcrConfig {
            backend: "tesseract".into(),
            language: vec!["eng".into()],
            tessdata_path: Some(models.to_path_buf()),
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[test]
fn forced_ocr_nine_pages_do_not_repeat_table_numbers() {
    let directory = helpers::get_test_documents_dir();
    let models = tempfile::tempdir().unwrap();
    std::fs::write(
        models.path().join("eng.traineddata"),
        xberg_tesseract::bundled_eng_traineddata().expect("bundled eng"),
    )
    .unwrap();
    for path in PAGES {
        let pdf = std::fs::read(directory.join(path)).expect("fixture");
        let native = helpers::extract_bytes_document_blocking(
            &pdf,
            "application/pdf",
            &config(OutputFormat::Plain, OcrMode::Disabled, models.path()),
        )
        .expect("native")
        .content;
        let source = numbers(&native);
        for format in [OutputFormat::Markdown, OutputFormat::Plain] {
            let printed = helpers::extract_bytes_document_blocking(
                &pdf,
                "application/pdf",
                &config(format.clone(), OcrMode::Force, models.path()),
            )
            .expect("forced")
            .content;
            let counts = numbers(&printed);
            let extra: usize = counts
                .iter()
                .map(|(number, count)| count.saturating_sub(source.get(number).copied().unwrap_or(0)))
                .sum();
            let missing: usize = source
                .iter()
                .map(|(number, count)| count.saturating_sub(counts.get(number).copied().unwrap_or(0)))
                .sum();
            eprintln!(
                "PAGE {path} {format:?} source={} extra={extra} missing={missing}",
                source.values().sum::<usize>()
            );
            assert!(extra <= 3, "{path} {format:?}: extra {extra}");
        }
    }
}

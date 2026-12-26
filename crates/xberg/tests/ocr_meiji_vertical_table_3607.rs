#![cfg(all(feature = "ocr", feature = "tokio-runtime"))]

//! #3607: a `jpn_vert` read of a Meiji vertical page came back as a reconstructed table grid.
//! Tesseract lays the page's text out in vertical columns at distinct x positions, and table
//! reconstruction grouped those columns as grid columns, replacing the text with a table whose
//! cells were fragments of each column (character error rate 0.92-1.12 against the ground truth,
//! with a table on every readable page). Table detection now declines a vertical-script read, so
//! the default result is the text columns it read, at the same rate as with table detection off.

mod helpers;

use helpers::{extract_bytes_document_blocking, get_test_file_path, skip_if_missing};
use xberg::TesseractConfig;
use xberg::core::config::{ExtractionConfig, OcrConfig};

/// Highest character error rate of each page read with `jpn_vert` and the default table detection.
/// Rates measured with vendored Tesseract 5.5 (macOS arm64, Homebrew `tesseract-lang` models) are
/// 0.18-0.81; before the fix each page was a table grid at 0.92-1.12, so every bound rejects the
/// grid while leaving about 0.1 for another model set. ~keep
const PAGES: [(u32, f64); 7] = [
    (1, 0.90),
    (2, 0.63),
    (4, 0.29),
    (11, 0.88),
    (13, 0.70),
    (14, 0.70),
    (17, 0.83),
];

fn installed_vertical_japanese() -> Option<std::path::PathBuf> {
    std::env::var_os("TESSDATA_PREFIX")
        .map(std::path::PathBuf::from)
        .into_iter()
        .chain(
            [
                "/opt/homebrew/share/tessdata",
                "/usr/local/share/tessdata",
                "/usr/share/tesseract-ocr/5/tessdata",
                "/usr/share/tessdata",
            ]
            .map(Into::into),
        )
        .find(|dir| dir.join("jpn_vert.traineddata").is_file())
}

fn stripped(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

#[test]
#[allow(clippy::print_stderr)]
fn vertical_japanese_pages_keep_their_text_columns_with_table_detection_on() {
    let Some(tessdata) = installed_vertical_japanese() else {
        helpers::require_or_skip("XBERG_REQUIRE_TESSDATA", "jpn_vert.traineddata");
        return;
    };
    let config = ExtractionConfig {
        use_cache: false,
        ocr: Some(OcrConfig {
            language: vec!["jpn_vert".to_string()],
            tessdata_path: Some(tessdata),
            ..Default::default()
        }),
        ..Default::default()
    };
    assert!(
        TesseractConfig::default().enable_table_detection,
        "this test covers the default table detection setting"
    );
    let mut read_pages = 0;
    for (page, bound) in PAGES {
        let image = format!("images/ndl_meiji_vertical_{page:02}.jpg");
        let truth = format!("ground_truth/jpg/ndl_meiji_vertical_{page:02}.txt");
        if skip_if_missing(&image) || skip_if_missing(&truth) {
            continue;
        }
        let bytes = std::fs::read(get_test_file_path(&image)).unwrap();
        let expected = stripped(&std::fs::read_to_string(get_test_file_path(&truth)).unwrap());
        let result = extract_bytes_document_blocking(&bytes, "image/jpeg", &config)
            .unwrap_or_else(|error| panic!("{image}: {error}"));
        let read = stripped(&result.content);
        let rate = strsim::levenshtein(&read, &expected) as f64 / expected.chars().count() as f64;
        eprintln!("{image}: CER {rate:.3}, {} table(s)", result.tables.len());
        assert!(
            result.tables.is_empty(),
            "{image}: vertical text columns were reconstructed as {} table(s)",
            result.tables.len()
        );
        assert!(rate <= bound, "{image}: CER {rate:.3} above {bound}");
        read_pages += 1;
    }
    if read_pages < PAGES.len() {
        eprintln!("skipped: read {read_pages} of {} pages", PAGES.len());
    }
}

#![cfg(all(feature = "ocr", feature = "tokio-runtime"))]

//! #3586: densityless Meiji scan pages of 4000-5200 px were refused under the default
//! `max_content_size` before OCR ran, because neither the full-size raster nor its resize to
//! `max_image_dimension` fit and a reduced JPEG decode has no resolution to resize. They now shrink
//! to the largest frame that fits and are read.

mod helpers;

use helpers::{extract_bytes_document_blocking, get_test_file_path, skip_if_missing};
use xberg::TesseractConfig;
use xberg::core::config::{ExtractionConfig, OcrConfig};

/// Highest character error rate of each page read with `jpn_vert` at PSM 5. With the default limit
/// every page failed before OCR; read at full size with raw Tesseract (`jpn_vert`, PSM 5) the same
/// pages reach 0.29-0.77. Each bound sits about 0.1 above the rate measured with the fix (vendored
/// Tesseract 5.5.4, Homebrew tesseract-lang models, macOS arm64), so a refused or unread page fails.
const PAGES: [(u32, f64); 7] = [
    (9, 0.85),
    (12, 0.90),
    (15, 0.83),
    (16, 0.66),
    (18, 0.43),
    (19, 0.63),
    (20, 0.47),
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
fn meiji_scans_over_the_default_workspace_are_read_instead_of_refused() {
    let Some(tessdata) = installed_vertical_japanese() else {
        helpers::require_or_skip("XBERG_REQUIRE_TESSDATA", "jpn_vert.traineddata");
        return;
    };
    let config = ExtractionConfig {
        use_cache: false,
        ocr: Some(OcrConfig {
            language: vec!["jpn_vert".to_string()],
            tessdata_path: Some(tessdata),
            // The vertical columns otherwise come back as a reconstructed table grid. ~keep
            tesseract_config: Some(TesseractConfig {
                psm: Some(5),
                enable_table_detection: false,
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    };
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
        eprintln!("{image}: CER {rate:.3}");
        assert!(rate <= bound, "{image}: CER {rate:.3} above {bound}");
        read_pages += 1;
    }
    if read_pages < PAGES.len() {
        eprintln!("skipped: read {read_pages} of {} pages", PAGES.len());
    }
}

//! Small print of a scan whose page is larger than the default memory limit holds in colour.
#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "tokio-runtime",
    feature = "ocr-tesseract-bundled-eng"
))]

mod helpers;

use xberg::{ExtractionConfig, OcrConfig, OutputFormat};

#[test]
fn should_read_the_small_print_of_a_large_scanned_page_with_the_default_limit() {
    let path = helpers::get_test_file_path("pdf_scanned/docling_scanned.pdf");
    let bytes = std::fs::read(&path).unwrap_or_else(|error| panic!("required scan {}: {error}", path.display()));
    let models = tempfile::tempdir().expect("private test model directory");
    let english = xberg_tesseract::bundled_eng_traineddata().expect("bundled English");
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
    let result =
        helpers::extract_bytes_document_blocking(&bytes, "application/pdf", &config).expect("the scan is read");
    let text = result.content.split_whitespace().collect::<Vec<_>>().join(" ");
    for line in [
        "to capture with non-overlapping rectangles. Such rejected pages are",
        "need to be skipped. Fourth, we established a way to flag pages as",
        "that the DocLayNet dataset poses a worthwhile challenge for the",
    ] {
        assert!(text.contains(line), "missing: {line}");
    }
}

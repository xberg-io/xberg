//! A page that OCR reads whole keeps the text of a small picture that only the read of that picture
//! finds. A word that both reads hold at one place prints once (#4836).
#![cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]

use xberg::{ExtractInput, ExtractionConfig, OcrConfig, OutputFormat, types::ExtractionMethod};

/// The typed lines of both pages.
const TYPED: [&str; 3] = [
    "Received by the clerk on 14 March",
    "Filed under water works, shelf 12",
    "Copy sent to the harbour office",
];

/// The numbers of the small picture, and a line of it that shares the word "on" with a typed line
/// elsewhere on the page.
const SMALL: [&str; 5] = ["58,214", "7731", "46,905", "1,864", "was paid on 9 June"];

/// Words and numbers of the picture that covers the page.
const SCAN: [&str; 4] = ["council approved", "48 hydrants", "27,450", "counter at the entrance"];

/// The text of an automatic read of `pdf` with an OCR block, and how it was read.
async fn read(pdf: &'static [u8], output_format: OutputFormat) -> (String, Option<ExtractionMethod>) {
    let config = ExtractionConfig {
        use_cache: false,
        ocr: Some(OcrConfig::default()),
        output_format,
        ..Default::default()
    };
    let input = ExtractInput::from_bytes(pdf.to_vec(), "application/pdf", None);
    let mut output = xberg::extract(input, &config).await.expect("extract the page");
    let document = output.results.remove(0);
    (document.content, document.extraction_method)
}

fn assert_once(text: &str, parts: &[&str]) {
    for part in parts {
        assert_eq!(text.matches(part).count(), 1, "{part:?} must be there once: {text}");
    }
}

#[tokio::test]
async fn a_small_picture_on_a_page_that_ocr_reads_whole_keeps_its_numbers() {
    for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let pdf = include_bytes!("fixtures/ocr/picture_beside_page_read_4836/scan_and_small_picture.pdf");
        let (text, method) = read(pdf, output_format).await;
        assert_eq!(method, Some(ExtractionMethod::Mixed), "OCR must read the page: {text}");
        assert_once(&text, &SCAN);
        assert_once(&text, &TYPED);
        assert_once(&text, &SMALL);
    }
}

#[tokio::test]
async fn a_picture_that_the_read_of_the_page_reads_too_prints_once() {
    for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let pdf = include_bytes!("fixtures/ocr/picture_beside_page_read_4836/scan_and_readable_picture.pdf");
        let (text, method) = read(pdf, output_format).await;
        assert_eq!(method, Some(ExtractionMethod::Mixed), "OCR must read the page: {text}");
        assert_once(&text, &SCAN);
        assert_once(&text, &TYPED);
        // The read of the page sets the lines of the picture as a table, so only words are checked.
        assert_once(&text, &SMALL[..4]);
        assert_once(&text, &["Invoice", "paid", "June", "Meter", "units", "holds", "crates"]);
    }
}

#[tokio::test]
async fn guard_a_small_picture_alone_keeps_its_numbers() {
    for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let pdf = include_bytes!("fixtures/ocr/picture_beside_page_read_4836/small_picture_alone.pdf");
        let (text, method) = read(pdf, output_format).await;
        assert_eq!(
            method,
            Some(ExtractionMethod::Native),
            "the page keeps its text layer: {text}"
        );
        assert_once(&text, &TYPED);
        assert_once(&text, &SMALL);
    }
}

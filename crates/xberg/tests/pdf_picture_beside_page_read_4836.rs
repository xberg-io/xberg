//! A page that OCR reads whole keeps the text of a small picture that only the read of that picture
//! finds. A word that both reads hold at one place prints once (#4836).
#![cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]

use xberg::{
    ExtractInput, ExtractionConfig, ImageExtractionConfig, OcrConfig, OcrElementConfig, OutputFormat,
    types::ExtractionMethod,
};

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
    read_with(pdf, output_format, None).await
}

async fn read_with(
    pdf: &'static [u8],
    output_format: OutputFormat,
    images: Option<ImageExtractionConfig>,
) -> (String, Option<ExtractionMethod>) {
    let config = ExtractionConfig {
        use_cache: false,
        ocr: Some(OcrConfig::default()),
        images,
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

/// Plain builds a flat document, whose paragraphs carry no box. The place of the words of the page
/// read still decides: the line that both reads hold at one place prints once.
#[tokio::test]
async fn a_line_that_the_read_of_the_page_reads_too_prints_once() {
    for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let pdf = include_bytes!("fixtures/ocr/picture_beside_page_read_4836/scan_and_readable_line.pdf");
        let (text, method) = read(pdf, output_format).await;
        assert_eq!(method, Some(ExtractionMethod::Mixed), "OCR must read the page: {text}");
        assert_once(&text, &SCAN);
        assert_once(&text, &TYPED);
        assert_once(&text, &["Permit", "63,907", "August"]);
    }
}

/// The page box of this file starts at (1000, 1000). The read of the page counts from the corner of that
/// box and the picture does not, so the two places compare only when both are in the same frame.
#[tokio::test]
async fn a_line_that_the_read_of_a_moved_page_reads_too_prints_once() {
    for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let pdf =
            include_bytes!("fixtures/ocr/picture_beside_page_read_4836/scan_and_readable_line_on_a_moved_page.pdf");
        let (text, method) = read(pdf, output_format).await;
        assert_eq!(method, Some(ExtractionMethod::Mixed), "OCR must read the page: {text}");
        assert_once(&text, &SCAN);
        assert_once(&text, &TYPED);
        assert_once(&text, &["Permit", "63,907", "August"]);
    }
}

/// The OCR elements of the result count from the corner of the page, also when the page box starts elsewhere.
#[tokio::test]
async fn the_ocr_elements_of_a_moved_page_keep_their_places_on_the_page() {
    let config = ExtractionConfig {
        use_cache: false,
        ocr: Some(OcrConfig {
            element_config: Some(OcrElementConfig {
                include_elements: true,
                ..Default::default()
            }),
            ..Default::default()
        }),
        output_format: OutputFormat::Plain,
        ..Default::default()
    };
    let mut places = Vec::new();
    for pdf in [
        include_bytes!("fixtures/ocr/picture_beside_page_read_4836/scan_and_readable_line.pdf").as_slice(),
        include_bytes!("fixtures/ocr/picture_beside_page_read_4836/scan_and_readable_line_on_a_moved_page.pdf"),
    ] {
        let input = ExtractInput::from_bytes(pdf.to_vec(), "application/pdf", None);
        let mut output = xberg::extract(input, &config).await.expect("extract the page");
        let document = output.results.remove(0);
        assert_eq!(document.extraction_method, Some(ExtractionMethod::Mixed));
        assert!(document.ocr_elements.iter().any(|element| element.text.contains("63,907")));
        let read = document.ocr_elements.into_iter();
        places.push(read.map(|element| (element.text, element.geometry)).collect::<Vec<_>>());
    }
    assert_eq!(places[0], places[1]);
}

/// A flat document keeps the box of a table. The paragraphs of that page still have no box, and the
/// line still prints once.
#[tokio::test]
async fn a_line_beside_a_table_that_the_read_of_the_page_reads_too_prints_once() {
    for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let pdf = include_bytes!("fixtures/ocr/picture_beside_page_read_4836/scan_and_readable_table_and_line.pdf");
        let (text, method) = read(pdf, output_format).await;
        assert_eq!(method, Some(ExtractionMethod::Mixed), "OCR must read the page: {text}");
        assert_once(&text, &SCAN);
        assert_once(&text, &TYPED);
        assert_once(&text, &SMALL[..4]);
        assert_once(&text, &["Permit", "63,907", "August", "Invoice", "crates"]);
    }
}

/// The page before holds a picture too. The small picture still keeps its numbers, and each picture is
/// shown once.
#[tokio::test]
async fn a_small_picture_after_a_page_with_a_picture_keeps_its_numbers_and_is_shown_once() {
    for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let is_markdown = matches!(output_format, OutputFormat::Markdown);
        let pdf =
            include_bytes!("fixtures/ocr/picture_beside_page_read_4836/picture_page_then_scan_and_small_picture.pdf");
        let images = ImageExtractionConfig {
            extract_images: true,
            ..Default::default()
        };
        let (text, method) = read_with(pdf, output_format, Some(images)).await;
        assert_eq!(method, Some(ExtractionMethod::Mixed), "OCR must read the page: {text}");
        assert_once(&text, &["The page before it"]);
        assert_once(&text, &SCAN);
        assert_once(&text, &TYPED);
        assert_once(&text, &SMALL);
        if is_markdown {
            assert_once(&text, &["](image_0.", "](image_1.", "](image_2."]);
        }
    }
}

/// The number of the small line stands in the picture of the page too, at another place. Both stay.
#[tokio::test]
async fn guard_a_number_that_the_page_prints_elsewhere_stays_in_the_small_picture() {
    for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let pdf = include_bytes!("fixtures/ocr/picture_beside_page_read_4836/scan_and_small_line_same_number.pdf");
        let (text, method) = read(pdf, output_format).await;
        assert_eq!(method, Some(ExtractionMethod::Mixed), "OCR must read the page: {text}");
        assert_once(&text, &TYPED);
        assert_once(&text, &["Permit", "August", "council approved", "48 hydrants"]);
        assert_eq!(text.matches("27,450").count(), 2, "both places keep the number: {text}");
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

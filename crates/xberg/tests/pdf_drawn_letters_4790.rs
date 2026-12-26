//! A page whose text is drawn as paths or is a scan, under a few typed words, is read by OCR, and the typed
//! words stay in their place. A figure without lettering and a small picture change nothing (#4790).
#![cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]

use xberg::{ExtractInput, ExtractionConfig, OcrConfig, types::ExtractionMethod};

/// The words and the numbers of the first and the last sentences that the pages draw.
const BODY: [&str; 5] = [
    "council approved",
    "48 hydrants",
    "1,275 metres",
    "27,450",
    "counter at the entrance",
];

/// The plain text of an automatic read of `pdf`, and how it was read.
async fn read(pdf: &'static [u8]) -> (String, Option<ExtractionMethod>) {
    let config = ExtractionConfig {
        use_cache: false,
        ocr: Some(OcrConfig::default()),
        ..Default::default()
    };
    let input = ExtractInput::from_bytes(pdf.to_vec(), "application/pdf", None);
    let mut output = xberg::extract(input, &config).await.expect("extract the page");
    let document = output.results.remove(0);
    (document.content, document.extraction_method)
}

/// Checks that `text` holds each of `parts` once, in this order.
fn assert_in_order(text: &str, parts: &[&str]) {
    let mut from = 0;
    for part in parts {
        assert_eq!(text.matches(part).count(), 1, "{part:?} must be there once: {text}");
        let at = text[from..].find(part);
        from += at.unwrap_or_else(|| panic!("{part:?} is not in its place: {text}")) + part.len();
    }
}

#[tokio::test]
async fn letters_drawn_above_a_typed_page_number_are_read_on_a_turned_page() {
    let (text, _) = read(include_bytes!("fixtures/ocr/drawn_letters_4790/page_number.pdf")).await;
    assert_in_order(
        &text,
        &[&BODY[..], &["Quarterly bulletin of the town, page 7"][..]].concat(),
    );
}

#[tokio::test]
async fn letters_drawn_under_two_typed_lines_are_read() {
    let (text, _) = read(include_bytes!("fixtures/ocr/drawn_letters_4790/two_lines.pdf")).await;
    assert_in_order(
        &text,
        &[&["Quarterly bulletin", "Issued by the clerk"][..], &BODY[..]].concat(),
    );
}

#[tokio::test]
async fn short_labels_drawn_on_a_plan_are_read() {
    let (text, _) = read(include_bytes!("fixtures/ocr/drawn_letters_4790/labels.pdf")).await;
    let labels = [
        "Pump 48",
        "North basin",
        "Valve 1,275",
        "Manhole 315",
        "Tank 9,630",
        "Old fence",
    ];
    assert_in_order(
        &text,
        &[&["Plan of the northern works"][..], &labels[..], &["Sheet 7 of 12"][..]].concat(),
    );
}

#[tokio::test]
async fn guard_a_scan_under_a_typed_stamp_is_still_read() {
    let (text, _) = read(include_bytes!("fixtures/ocr/drawn_letters_4790/stamp.pdf")).await;
    assert_in_order(&text, &[&["Received by the clerk on 14 March"][..], &BODY[..]].concat());
}

#[tokio::test]
async fn guard_a_figure_without_lettering_stays_native() {
    let (text, method) = read(include_bytes!("fixtures/ocr/drawn_letters_4790/figure.pdf")).await;
    assert_eq!(method, Some(ExtractionMethod::Native));
    assert_eq!(text.trim(), "Visitors by month\n\nThe curve is the mean of five years.");
}

#[tokio::test]
async fn guard_the_text_of_a_small_picture_is_there_once() {
    let (text, _) = read(include_bytes!("fixtures/ocr/drawn_letters_4790/small_picture.pdf")).await;
    assert_in_order(
        &text,
        &[
            "Quarterly bulletin",
            "council approved",
            "48 hydrants",
            "1,275 metres",
            "two pumps",
        ],
    );
}

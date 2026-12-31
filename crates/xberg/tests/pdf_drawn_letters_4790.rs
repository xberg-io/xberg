//! A page whose text is drawn as paths or is a scan, under a few typed words, is read by OCR, and the typed
//! words stay in their place. A figure without lettering and a small picture change nothing (#4790).
#![allow(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)] // ~keep: test/bench binaries print by design; org logging policy exempts tests
#![cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]

use xberg::{
    ExtractInput, ExtractionConfig, OcrConfig,
    types::{ExtractedDocument, ExtractionMethod},
};

/// The words and the numbers of the first and the last sentences that the pages draw.
const BODY: [&str; 5] = [
    "council approved",
    "48 hydrants",
    "1,275 metres",
    "27,450",
    "counter at the entrance",
];

/// The typed header, the eight lines and the typed footer of the four pages of the issue.
const ISSUE: [&str; 10] = [
    "Regular session packet item seven",
    "The members met at seven and approved the minutes",
    "of the previous meeting without any correction",
    "The pump house needs a new valve before winter",
    "Two bids came in and both were above the estimate",
    "The clerk will publish the schedule next Friday",
    "Residents asked for a crossing near the school",
    "The board moved the hearing to the second Monday",
    "Work on the north basin starts when the ground dries",
    "Posted online before noon",
];

/// The plain text of an automatic read of `pdf` with an OCR block, and how it was read.
async fn read(pdf: &'static [u8]) -> (String, Option<ExtractionMethod>) {
    read_with(pdf, Some(OcrConfig::default())).await
}

async fn read_with(pdf: &'static [u8], ocr: Option<OcrConfig>) -> (String, Option<ExtractionMethod>) {
    let document = read_document_with(pdf, ocr).await;
    (document.content, document.extraction_method)
}

async fn read_document_with(pdf: &'static [u8], ocr: Option<OcrConfig>) -> ExtractedDocument {
    let config = ExtractionConfig {
        use_cache: false,
        ocr,
        ..Default::default()
    };
    let input = ExtractInput::from_bytes(pdf.to_vec(), "application/pdf", None);
    let mut output = xberg::extract(input, &config).await.expect("extract the page");
    output.results.remove(0)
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

/// A picture of a part of the page stays unread without an OCR block (`pdf_picture_prose_auto_2327.rs`). A
/// page-wide scan and drawn letters do not.
#[tokio::test]
async fn a_scan_and_drawn_letters_between_a_header_and_a_footer_are_read_without_an_ocr_block() {
    for (name, pdf) in [
        (
            "scan",
            include_bytes!("fixtures/ocr/drawn_letters_4790/issue_scan.pdf").as_slice(),
        ),
        ("form", include_bytes!("fixtures/ocr/drawn_letters_4790/issue_form.pdf")),
        (
            "turned",
            include_bytes!("fixtures/ocr/drawn_letters_4790/issue_turned.pdf"),
        ),
        (
            "paths",
            include_bytes!("fixtures/ocr/drawn_letters_4790/issue_paths.pdf"),
        ),
    ] {
        let (text, _) = read_with(pdf, None).await;
        assert!(text.contains(ISSUE[1]), "the page {name} is not read: {text}");
        assert_in_order(&text, &ISSUE);
    }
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

const POLARITY_TEXT: [&str; 5] = [
    "Quarterly notice",
    "The members met at seven and approved the minutes",
    "of the previous meeting without any correction",
    "The pump house needs a new valve before winter",
    "Two bids came in and both were above the estimate",
];

#[tokio::test]
async fn drawn_text_beside_more_opposite_polarity_decoration_is_read() {
    let expected: Vec<_> = POLARITY_TEXT.iter().flat_map(|line| line.split_whitespace()).collect();
    let mut receipts = Vec::new();
    for (name, pdf) in [
        (
            "letters only",
            include_bytes!("fixtures/ocr/drawn_polarity_5751/letters.pdf").as_slice(),
        ),
        (
            "letters and decoration",
            include_bytes!("fixtures/ocr/drawn_polarity_5751/letters-and-decoration.pdf"),
        ),
    ] {
        let document = read_document_with(pdf, None).await;
        let method = document.extraction_method;
        let tables = document.tables.len();
        // A table separator can split a line while leaving its exact word order intact.
        let words: Vec<_> = document
            .content
            .split(|character: char| character.is_whitespace() || character == '|')
            .filter(|word| !word.is_empty() && *word != "---")
            .collect();
        let word_count = words.len();
        let ordered = words == expected;
        eprintln!("polarity public {name}: {method:?}, tables={tables}, words={word_count}, ordered={ordered}");
        receipts.push((name, method, word_count, ordered));
    }
    for (name, method, word_count, ordered) in receipts {
        assert!(
            method.is_some_and(ExtractionMethod::used_ocr),
            "{name} must enter Auto OCR, got {method:?}"
        );
        assert!(
            ordered,
            "{name} must hold the expected ordered words, got {word_count} words"
        );
    }
}

#[tokio::test]
async fn decoration_and_two_text_rows_per_polarity_stay_native() {
    for (name, pdf) in [
        (
            "decoration only",
            include_bytes!("fixtures/ocr/drawn_polarity_5751/decoration.pdf").as_slice(),
        ),
        (
            "two dark and two light text rows",
            include_bytes!("fixtures/ocr/drawn_polarity_5751/split-polarity.pdf"),
        ),
    ] {
        let document = read_document_with(pdf, None).await;
        eprintln!(
            "polarity public {name}: {:?}, tables={}, words={}",
            document.extraction_method,
            document.tables.len(),
            document.content.split_whitespace().count()
        );
        assert_eq!(document.extraction_method, Some(ExtractionMethod::Native), "{name}");
        assert_eq!(document.content.trim(), POLARITY_TEXT[0], "{name}");
        assert!(document.tables.is_empty(), "{name}");
    }
}

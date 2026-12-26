//! A Helvetica run opens with a WinAnsi spacing accent and a `TJ` kern takes the pen back so
//! that most of the accent lies over the next letter (#3976). Each accent is 333/1000 em wide;
//! a kern of 250 leaves three quarters of it over the letter, a kern of 0 leaves it before.

use crate::common;

use xberg_native_pdf::document::PdfDocument;

fn first_span(accent: &str, kern: i32, word: &str) -> String {
    let content = format!("BT /F1 10 Tf 1 0 0 1 100 700 Tm [({accent}) {kern} ({word})] TJ ET");
    let pdf = common::build_minimal_pdf_raw(content.as_bytes(), b"/Type /Page /Parent 2 0 R /MediaBox [0 0 612 792]");
    let document = PdfDocument::from_bytes(pdf).expect("open fixture");
    let spans = document.extract_spans(0).expect("extract spans");
    let [span] = spans.as_slice() else {
        panic!("expected one span, got {spans:?}");
    };
    span.text.clone()
}

#[test]
fn acute_and_grave_in_the_same_place_both_compose() {
    assert_eq!(first_span("\\264", 250, "Ecole"), "\u{c9}cole");
    assert_eq!(first_span("\\140", 250, "Ecole"), "\u{c8}cole");
}

#[test]
fn diaeresis_kerned_over_its_letter_composes() {
    assert_eq!(first_span("\\250", 250, "Ubung"), "\u{dc}bung");
    assert_eq!(first_span("\\250", 250, "ubung"), "\u{fc}bung");
}

/// The first span of a one-run page drawn in a Helvetica font whose dictionary carries
/// `encoding`, an `/Encoding` entry or nothing.
fn first_span_in(encoding: &str, accent: &str, word: &str) -> String {
    let content = format!("BT /F1 10 Tf 1 0 0 1 100 700 Tm [({accent}) 250 ({word})] TJ ET");
    let pdf = common::build_pdf_from_objects(&[
        (1, "<< /Type /Catalog /Pages 2 0 R >>".to_owned()),
        (2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned()),
        (
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
             /Resources << /Font << /F1 5 0 R >> >> >>"
                .to_owned(),
        ),
        (
            4,
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        ),
        (
            5,
            format!("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica {encoding} >>"),
        ),
    ]);
    let document = PdfDocument::from_bytes(pdf).expect("open fixture");
    let spans = document.extract_spans(0).expect("extract spans");
    let [span] = spans.as_slice() else {
        panic!("expected one span, got {spans:?}");
    };
    span.text.clone()
}

#[test]
fn accent_in_an_encoding_dictionary_or_the_standard_encoding_composes() {
    let texts = [
        (
            "/Encoding << /Type /Encoding /BaseEncoding /WinAnsiEncoding >>",
            "\\264",
        ),
        ("", "\\302"),
        ("/Encoding /MacRomanEncoding", "\\253"),
    ]
    .map(|(encoding, acute)| first_span_in(encoding, acute, "Ecole"));
    assert_eq!(texts, ["\u{c9}cole"; 3]);
}

#[test]
fn acute_drawn_before_its_letter_stays_a_character() {
    assert_eq!(first_span("\\264", 0, "Ecole"), "\u{b4}Ecole");
}

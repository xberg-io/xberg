//! Regressions from issue #4977: a `TJ` offset after a glyph with no text still moves the run it
//! starts, a small offset between arrays does not split a word, and a spacing accent drawn before
//! the letter it overlaps stays before it in reading order.

use crate::common;

use xberg_native_pdf::PdfDocument;

const BLANK_COURIER: &str = "<< /Type /Font /Subtype /Type1 /BaseFont /Courier /FirstChar 1 /LastChar 126 \
    /Encoding << /Type /Encoding /BaseEncoding /WinAnsiEncoding /Differences [1 /.notdef] >> /Widths [";
const HELVETICA: &str = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>";
const TIMES: &str = "<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman /Encoding /WinAnsiEncoding >>";

fn stream(body: &str, extra: &str) -> String {
    format!("<< {extra}/Length {} >>\nstream\n{body}\nendstream", body.len())
}

fn page(content: &str, font: &str, form: Option<(&str, &str)>) -> Vec<u8> {
    let xobject = if form.is_some() {
        " /XObject << /Fm0 6 0 R >>"
    } else {
        ""
    };
    let mut objects = vec![
        (1, "<< /Type /Catalog /Pages 2 0 R >>".to_string()),
        (2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string()),
        (
            3,
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
                 /Resources << /Font << /F1 5 0 R >>{xobject} >> >>"
            ),
        ),
        (4, stream(content, "")),
        (5, font.to_string()),
    ];
    if let Some((bbox, body)) = form {
        let extra = format!("/Type /XObject /Subtype /Form /BBox [{bbox}] /Resources << /Font << /F1 5 0 R >> >> ");
        objects.push((6, stream(body, &extra)));
    }
    common::build_pdf_from_objects(&objects)
}

fn blank_courier() -> String {
    let widths = vec!["500"; 126].join(" ");
    format!("{BLANK_COURIER}{widths}] >>")
}

fn text_of(pdf: Vec<u8>) -> String {
    PdfDocument::from_bytes(pdf)
        .expect("parse")
        .extract_text(0)
        .expect("extract text")
}

fn clipped_form_array(bbox: &str, array: &str) -> Vec<u8> {
    let body = format!("BT /F1 10 Tf 300 600 Td {array} TJ ET");
    page(
        "BT /F1 10 Tf 72 700 Td <01> Tj ET q /Fm0 Do Q",
        &blank_courier(),
        Some((bbox, &body)),
    )
}

fn clipped_form(bbox: &str) -> Vec<u8> {
    clipped_form_array(bbox, "[<01> 8000 <48454c4c4f>]")
}

#[test]
fn clipped_form_keeps_the_word_drawn_after_a_glyph_with_no_text() {
    let pdf = clipped_form("210 590 262 620");
    let doc = PdfDocument::from_bytes(pdf.clone()).expect("parse");
    assert_eq!(doc.extract_text(0).expect("extract text").trim(), "HELLO");
    let spans = doc.extract_spans(0).expect("extract spans");
    let hello = spans
        .iter()
        .find(|span| span.text == "HELLO")
        .expect("HELLO span missing");
    assert!((hello.bbox.x - 225.0).abs() < 0.01, "HELLO x: {}", hello.bbox.x);
    assert!(
        (hello.bbox.width - 25.0).abs() < 0.01,
        "HELLO width: {}",
        hello.bbox.width
    );
    let chars: String = doc
        .extract_chars(0)
        .expect("extract chars")
        .iter()
        .map(|character| character.char)
        .collect();
    assert_eq!(chars, "HELLO");
}

#[test]
fn clipped_form_drops_the_word_moved_out_of_its_bbox() {
    assert_eq!(text_of(clipped_form("280 590 340 620")).trim(), "");
}

#[test]
fn clipped_form_keeps_the_word_after_a_zero_or_missing_offset_following_a_textless_glyph() {
    for array in ["[<01> 0 <48454c4c4f>]", "[<01> <48454c4c4f>]"] {
        let pdf = clipped_form_array("296 590 334 620", array);
        let doc = PdfDocument::from_bytes(pdf).expect("parse");
        assert_eq!(doc.extract_text(0).expect("extract text").trim(), "HELLO", "{array}");
        let spans = doc.extract_spans(0).expect("extract spans");
        let hello = spans
            .iter()
            .find(|span| span.text == "HELLO")
            .expect("HELLO span missing");
        assert!((hello.bbox.x - 305.0).abs() < 0.01, "{array} HELLO x: {}", hello.bbox.x);
        assert!(
            (hello.bbox.width - 25.0).abs() < 0.01,
            "{array} HELLO width: {}",
            hello.bbox.width
        );
    }
}

#[test]
fn small_offset_between_arrays_does_not_split_the_word() {
    let pdf = page("BT /F1 10 Tf 72 700 Td [(Plans)] TJ [10 (Non)] TJ ET", HELVETICA, None);
    assert_eq!(text_of(pdf).trim(), "PlansNon");
}

#[test]
fn spacing_accent_drawn_before_the_letter_it_overlaps_keeps_its_place() {
    let pdf = page(
        "BT /F1 10 Tf 72 700 Td [(y)] TJ 10 0 Td [(\\050)] TJ [-100(\\210)] TJ 3.8 0 Td [(x)] TJ \
         5.6 0 Td [(\\051)] TJ ET",
        TIMES,
        None,
    );
    assert_eq!(text_of(pdf).trim(), "y (\u{2c6}x)");
}

#[test]
fn actual_text_after_a_leading_offset_keeps_the_gap_before_it() {
    let pdf = page(
        "BT /F1 10 Tf 72 700 Td (alpha) Tj /Span <</ActualText (XY)>> BDC [() -600 (q)] TJ EMC \
         (tail) Tj ET",
        HELVETICA,
        None,
    );
    assert_eq!(text_of(pdf).trim(), "alpha XYtail");
}

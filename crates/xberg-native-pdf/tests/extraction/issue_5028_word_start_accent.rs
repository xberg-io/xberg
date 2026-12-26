//! Regressions from issue #5028: a spacing accent drawn over the first letter of a word that
//! follows a word gap must not move ahead of the letter, where it merges into the previous word.

use crate::common;

use xberg_native_pdf::PdfDocument;

const TIMES: &str = "<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman /Encoding /WinAnsiEncoding >>";

fn stream(body: &str) -> String {
    format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len())
}

fn page(content: &str) -> Vec<u8> {
    common::build_pdf_from_objects(&[
        (1, "<< /Type /Catalog /Pages 2 0 R >>".to_string()),
        (2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string()),
        (
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
             /Resources << /Font << /F1 5 0 R >> >> >>"
                .to_string(),
        ),
        (4, stream(content)),
        (5, TIMES.to_string()),
    ])
}

/// `and` ends at 86.44 pt and `between` starts at 89 pt, a word gap later. Its spacing accent is
/// drawn first at 89.5 pt, overlapping the `b`, so reading order puts `between` before the accent
/// and the placement pass must leave that order unchanged.
#[test]
fn spacing_accent_over_a_word_start_after_a_gap_stays_with_its_word() {
    let pdf = page(
        "BT /F1 10 Tf 1 0 0 1 72 700 Tm (and) Tj 1 0 0 1 89.5 700 Tm (\\210) Tj \
         1 0 0 1 89 700 Tm (between) Tj ET",
    );
    let document = PdfDocument::from_bytes(pdf).expect("open fixture");
    assert_eq!(
        document.extract_text(0).expect("extract text").trim(),
        "and between \u{2c6}"
    );
    let spans = document.extract_spans(0).expect("extract spans");
    let texts: Vec<&str> = spans.iter().map(|span| span.text.as_str()).collect();
    assert_eq!(texts, ["and between", "\u{2c6}"]);
}

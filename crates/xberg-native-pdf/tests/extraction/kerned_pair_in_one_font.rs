//! Chrome and Edge start a new positioned run where the font pulls the second "1" of "11" closer, so it begins
//! 0.074 em before the advance of the first ends.

use crate::common::build_pdf_with_standard_fonts;
use xberg_native_pdf::document::PdfDocument;

fn open(content: &str) -> PdfDocument {
    let page = b"/Type /Page /Parent 2 0 R /MediaBox [0 0 612 792]";
    PdfDocument::from_bytes(build_pdf_with_standard_fonts(content.as_bytes(), page)).expect("open PDF")
}

fn spans(doc: &PdfDocument) -> Vec<String> {
    doc.extract_spans(0)
        .expect("spans")
        .into_iter()
        .map(|s| s.text)
        .collect()
}

/// "11.11" and "5,115.37" in Helvetica, each run starting 0.074 em before the advance of the last one ends:
/// "1" is 0.556 em wide, "1.1" and "5,1" are 1.39 em.
#[test]
fn should_keep_numbers_with_two_ones_side_by_side_whole() {
    for size in [16.0_f32, 18.0] {
        let one = (0.556 - 0.074) * size;
        let three = (1.39 - 0.074) * size;
        let doc = open(&format!(
            "BT /Helvetica {size} Tf 1 0 0 1 100 700 Tm (1) Tj {one} 0 Td (1.1) Tj {three} 0 Td (1) Tj \
             1 0 0 1 100 650 Tm (5,1) Tj {three} 0 Td (15.37) Tj ET"
        ));
        assert_eq!(spans(&doc), ["11.11", "5,115.37"], "{size} pt");
        let text = doc.extract_text(0).expect("text");
        assert_eq!(
            text.split_whitespace().collect::<Vec<_>>(),
            ["11.11", "5,115.37"],
            "{size} pt"
        );
    }
}

/// A raised "1" after a number is a footnote mark.
#[test]
fn should_keep_a_raised_one_apart_from_the_number_before_it() {
    let doc = open("BT /Helvetica 9 Tf 1 0 0 1 100 700 Tm (21) Tj 9.25 0 Td 3 Ts (1) Tj ET");
    assert_eq!(spans(&doc), ["21", "1"]);
}

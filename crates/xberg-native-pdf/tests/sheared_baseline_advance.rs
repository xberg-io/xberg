//! Text on an upright baseline with a horizontal shear keeps its advance at `|a|` of the text rendering matrix.
//!
//! Faux italic and slanted labels set the text matrix `[a 0 c d]` with `c` nonzero. The pen still
//! moves by `a` per text unit (ISO 32000-1 §9.4.4), so the span is as wide as its advance and the
//! words drawn one by one on the baseline keep the gaps they were drawn with.
mod common;
use common::build_minimal_pdf_raw;
use xberg_native_pdf::document::PdfDocument;

const MEDIA: &[u8] = b"/Type /Page /Parent 2 0 R /MediaBox [0 0 612 792]";

/// Helvetica advance widths in 1/1000 em for the letters the words use.
fn width(word: &str) -> f32 {
    word.chars()
        .map(|c| match c {
            'a' | 'e' | 'n' | 'o' | 'u' => 556.0,
            'c' | 's' | 'v' => 500.0,
            'm' => 833.0,
            'r' => 333.0,
            _ => panic!("no width for {c}"),
        })
        .sum::<f32>()
        / 1000.0
}

fn page_with_words(shear: f32, gap_em: f32, words: &[&str]) -> Vec<u8> {
    let mut content = String::from("BT /F1 1 Tf\n");
    let mut pen = 0.0f32;
    for word in words {
        content.push_str(&format!("10 0 {shear} 12 {} 400 Tm ({word}) Tj\n", 40.0 + pen * 10.0));
        pen += width(word) + gap_em;
    }
    content.push_str("ET");
    build_minimal_pdf_raw(content.as_bytes(), MEDIA)
}

#[test]
fn words_drawn_one_by_one_on_a_sheared_upright_baseline_stay_apart() {
    let words = ["ounce", "cause", "sever", "mouse", "snore"];
    for shear in [0.0f32, 3.0, 6.0, -6.0, 9.0] {
        let doc = PdfDocument::from_bytes(page_with_words(shear, 0.3, &words)).expect("parse");
        let text = doc.extract_text(0).expect("text");
        let tokens: Vec<&str> = text.split_whitespace().collect();
        assert_eq!(tokens, words, "shear {shear}: {text:?}");
    }
}

#[test]
fn a_span_on_a_sheared_upright_baseline_is_as_wide_as_its_advance() {
    for shear in [3.0f32, 6.0, -6.0, 9.0] {
        let doc = PdfDocument::from_bytes(page_with_words(shear, 0.3, &["snoremouse"])).expect("parse");
        let spans = doc.extract_spans(0).expect("spans");
        let expected = width("snoremouse") * 10.0;
        let got = spans[0].bbox.width;
        assert!(
            (got - expected).abs() < 0.01 * expected,
            "shear {shear}: width {got}, advance {expected}"
        );
    }
}

#[test]
fn a_run_with_a_horizontal_shear_marks_its_span_as_sheared() {
    for (shear, sheared) in [(0.0f32, false), (3.0, true), (-6.0, true)] {
        let doc = PdfDocument::from_bytes(page_with_words(shear, 0.3, &["snoremouse"])).expect("parse");
        let spans = doc.extract_spans(0).expect("spans");
        assert_eq!(spans[0].sheared, sheared, "shear {shear}");
    }
}

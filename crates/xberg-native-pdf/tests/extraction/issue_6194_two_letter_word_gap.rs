//! The #6194 generator: one string holds the end of a word and the start of the next, `Tc` makes the gap
//! between them, and every string has its own text matrix.

use crate::common;
use xberg_native_pdf::PdfDocument;

const PAIRS: [(&str, &str); 6] = [
    ("garden", "gate"),
    ("river", "bank"),
    ("paper", "boats"),
    ("seven", "horses"),
    ("evening", "lamps"),
    ("north", "wall"),
];

const SAME_SCALE: &[f32] = &[10.0];
const CHANGING_SCALE: &[f32] = &[8.2, 9.0, 7.6, 8.7, 8.0];

/// Advance widths of Helvetica, in thousandths of an em.
fn width(letter: char) -> f32 {
    let units = match letter {
        'i' | 'l' => 222,
        't' => 278,
        'r' => 333,
        'k' | 's' | 'v' => 500,
        'w' => 722,
        'm' => 833,
        _ => 556,
    };
    units as f32 / 1000.0
}

/// `together` puts the letters at a word gap into one string; otherwise every letter is its own string and
/// the pen moves over the gap.
fn generator_pdf(together: bool, scales: &[f32], gap_em: f32) -> Vec<u8> {
    let mut content = String::from("BT\n/Helvetica 1 Tf\n");
    for (row, (first, second)) in PAIRS.iter().enumerate() {
        let text = format!("{first}{second}");
        let (mut x, mut start, mut shown) = (72.0, 0, 0);
        while start < text.len() {
            let scale = scales[shown % scales.len()];
            let at_gap = start == first.len() - 1;
            let count = if at_gap && together { 2 } else { 1 };
            let string = &text[start..start + count];
            let spacing = if count == 2 { gap_em } else { 0.0 };
            let y = 700 - 30 * row;
            content.push_str(&format!(
                "{scale:.2} 0 0 10 {x:.2} {y} Tm {spacing:.2} Tc ({string}) Tj\n"
            ));
            x += (string.chars().map(width).sum::<f32>() + if at_gap { gap_em } else { 0.0 }) * scale;
            start += count;
            shown += 1;
        }
    }
    content.push_str("ET\n");
    common::build_pdf_with_standard_fonts(content.as_bytes(), b"/Type /Page /Parent 2 0 R /MediaBox [0 0 612 792]")
}

fn text(together: bool, scales: &[f32], gap_em: f32) -> String {
    let pdf = PdfDocument::from_bytes(generator_pdf(together, scales, gap_em)).unwrap();
    let text = pdf.extract_text(0).unwrap();
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn expected(separator: &str) -> String {
    PAIRS
        .map(|(first, second)| format!("{first}{separator}{second}"))
        .join(" ")
}

#[test]
fn a_gap_inside_a_two_letter_string_splits_its_words_once() {
    for scales in [SAME_SCALE, CHANGING_SCALE] {
        for gap in [0.36, 0.5] {
            assert_eq!(text(true, scales, gap), expected(" "), "{scales:?}, gap {gap} em");
        }
    }
}

#[test]
fn a_gap_the_pen_moves_over_splits_the_words() {
    assert_eq!(text(false, CHANGING_SCALE, 0.36), expected(" "));
}

#[test]
fn a_narrow_gap_inside_a_two_letter_string_keeps_one_word() {
    for scales in [SAME_SCALE, CHANGING_SCALE] {
        assert_eq!(text(true, scales, 0.1), expected(""), "{scales:?}");
    }
}

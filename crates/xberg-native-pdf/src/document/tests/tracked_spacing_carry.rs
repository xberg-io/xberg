//! A negative `Tc` taken back by one `TJ` array stays taken back in the short arrays and lead offsets
//! that continue it within the same `BT`, under the same `Tc` and font size (#3967).

use super::super::*;
use super::common::pdf_from_objects;

/// One page with `/F1` Helvetica and `/F2` Times-Roman, two proportional faces.
fn two_face_pdf(stream: &str) -> Vec<u8> {
    pdf_from_objects(&[
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 420 200] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R /F2 6 0 R >> >> >>"
            .to_owned(),
        format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_owned(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman /Encoding /WinAnsiEncoding >>".to_owned(),
    ])
}

fn lines(stream: &str) -> Vec<String> {
    let doc = PdfDocument::from_bytes(two_face_pdf(stream)).expect("fixture PDF parses");
    doc.extract_text(0)
        .expect("fixture page extracts")
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

fn chars(stream: &str) -> String {
    let doc = PdfDocument::from_bytes(two_face_pdf(stream)).expect("fixture PDF parses");
    doc.extract_chars(0)
        .expect("fixture page extracts")
        .iter()
        .map(|c| c.char)
        .collect()
}

/// `prob` at 8.5 pt and `-1 Tc`, each adjustment taking back the 117.6-unit pull.
const PROB: &str = "BT /F1 8.5 Tf -1 Tc 20 170 Td [(p) -72 (r) -78 (o) -90 (b)] TJ";

/// The issue's example: a font change breaks the word into a second, one-boundary array.
#[test]
fn short_array_after_a_font_change_keeps_the_taken_back_pull() {
    let stream = format!("{PROB} /F2 8.5 Tf [(n) -125 (i)] TJ ET");

    assert_eq!(lines(&stream), ["probni"]);
}

/// The per-glyph path synthesizes no space for the same adjustment.
#[test]
fn short_array_after_a_font_change_synthesizes_no_space_char() {
    let stream = format!("{PROB} /F2 8.5 Tf [(n) -125 (i)] TJ ET");

    assert_eq!(chars(&stream), "probni");
}

/// The lead offset of the next `TJ` follows the last glyph of the previous one.
#[test]
fn lead_offset_after_a_tj_takes_back_the_pull() {
    let stream = format!("{PROB} [-125 (n) -20 (i)] TJ ET");

    assert_eq!(lines(&stream), ["probni"]);
}

/// The lead offset after a `Tj` that continues the tracked word takes the pull back too.
#[test]
fn lead_offset_after_a_tj_operator_takes_back_the_pull() {
    let stream = format!("{PROB} (n) Tj [-125 (i)] TJ ET");

    assert_eq!(lines(&stream), ["probni"]);
}

/// The carried pull only shrinks a word gap: -300 after `n` still leaves -182 and splits.
#[test]
fn word_gap_in_a_carried_short_array_still_splits() {
    let stream = format!("{PROB} /F2 8.5 Tf [(a) -100 (n) -300 (i)] TJ ET");

    assert_eq!(lines(&stream), ["proban i"]);
}

/// A -400 lead offset leaves -282 past the pull: a word gap.
#[test]
fn word_gap_lead_offset_still_splits() {
    let stream = format!("{PROB} [-400 (n) -20 (i)] TJ ET");

    assert_eq!(lines(&stream), ["prob ni"]);
}

/// A new `BT` starts without the pull of the last one.
#[test]
fn pull_does_not_cross_a_text_object() {
    let stream = format!("{PROB} ET BT /F1 8.5 Tf -1 Tc 20 150 Td [(n) -125 (i)] TJ ET");

    assert_eq!(lines(&stream), ["prob", "n i"]);
}

/// Another font size makes another pull: the -125 after `n` is judged as written.
#[test]
fn pull_does_not_carry_to_another_font_size() {
    let stream = format!("{PROB} /F1 10 Tf [(n) -125 (i)] TJ ET");

    assert_eq!(lines(&stream), ["probn i"]);
}

/// Whole-word strings between them show the arrays are no longer adjusted glyph by glyph: their gap
/// splits, and the short array after them is judged as written again.
#[test]
fn whole_word_array_ends_the_carried_pull() {
    let stream = format!("{PROB} [(Tight) -150 (words)] TJ [(n) -125 (i)] TJ ET");

    assert_eq!(lines(&stream), ["probTight wordsn i"]);
}

/// A positive `Tc` has no pull to carry: per-glyph -200 offsets past it split in every array.
#[test]
fn positive_tc_carries_no_pull() {
    let stream = "BT /F1 10 Tf 1.5 Tc 20 170 Td [(S) -200 (p) -200 (a)] TJ [-200 (c) -200 (e)] TJ ET";

    assert_eq!(lines(stream), ["S p a c e"]);
}

/// A `Tj` of several glyphs draws whole-word text: the `-150` lead after it is a word gap.
#[test]
fn multi_glyph_tj_ends_the_carried_pull() {
    let stream = format!("{PROB} ( Tight) Tj [-150 (words)] TJ ET");

    assert_eq!(lines(&stream), ["prob Tight words"]);
}

/// The glyph before the lead was drawn under `0 Tc`, so the lead takes no pull back.
#[test]
fn lead_after_a_glyph_drawn_under_another_tc_takes_no_pull_back() {
    let stream = format!("{PROB} 0 Tc (a) Tj -1 Tc [-125 (x)] TJ ET");

    assert_eq!(lines(&stream), ["proba x"]);
}

/// A word drawn under `0 Tc` between tracked arrays keeps the word gap after it.
#[test]
fn word_drawn_under_another_tc_keeps_the_lead_word_gap() {
    let stream = format!("{PROB} 0 Tc ( and) Tj -1 Tc [-125 (x)] TJ ET");

    assert_eq!(lines(&stream), ["prob and x"]);
}

/// An array under a `Tc` of 0 ends the pull: back at `-1 Tc`, the -125 after `n` is judged as written.
#[test]
fn array_under_a_non_negative_tc_ends_the_carried_pull() {
    let stream = format!("{PROB} 0 Tc [(a)] TJ -1 Tc [(n) -125 (i)] TJ ET");

    assert_eq!(lines(&stream), ["proban i"]);
}

/// An array replaced by `/ActualText` shows nothing of its adjustments and ends the pull.
#[test]
fn actual_text_array_ends_the_carried_pull() {
    let stream = format!("{PROB} /Span << /ActualText (xy) >> BDC [(x) -30 (y)] TJ EMC [(n) -125 (i)] TJ ET");

    assert_eq!(lines(&stream), ["probxyn i"]);
}

/// Whole words shown by `'` end the pull, as a `Tj` of several glyphs does: the -150 after `a` splits.
#[test]
fn quote_operator_ends_the_carried_pull() {
    let stream = format!("{PROB} 10 TL (Tight words) ' [(a) -150 (I)] TJ ET");

    assert_eq!(lines(&stream), ["prob", "Tight wordsa I"]);
}

/// Whole words shown by `"` end the pull too, and it sets `Tc` back to -1 for the array after it.
#[test]
fn double_quote_operator_ends_the_carried_pull() {
    let stream = format!("{PROB} 10 TL 0 -1 (Tight words) \" [(a) -150 (I)] TJ ET");

    assert_eq!(lines(&stream), ["prob", "Tight wordsa I"]);
}

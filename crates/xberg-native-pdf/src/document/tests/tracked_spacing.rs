//! `TJ` offsets are judged as word gaps on the distance between glyph edges, after `Tc` (#3960).

use super::super::*;
use super::common::build_pages_pdf;

/// The per-glyph adjustments InDesign writes for tightly tracked, justified text.
const ADJUST: [i32; 20] = [
    -72, -78, -90, -89, -86, -87, -125, -96, -20, -13, -59, -24, -17, -35, -28, -15, -110, -64, -101, -84,
];

/// `TJ` arrays drawing each line as one glyph per string, `adjust` after every glyph but a space.
fn tj_lines(prologue: &str, lines: &[&str], adjust: impl Fn(usize) -> Option<String>) -> String {
    let mut stream = format!("BT {prologue} 20 170 Td\n");
    let mut glyph = 0;
    for line in lines {
        let mut items = Vec::new();
        for ch in line.chars() {
            items.push(format!("({ch})"));
            if ch != ' ' {
                if let Some(offset) = adjust(glyph) {
                    items.push(offset);
                }
                glyph += 1;
            }
        }
        stream.push_str(&format!("[{}] TJ 0 -11 Td\n", items.join(" ")));
    }
    stream.push_str("ET");
    stream
}

fn extracted_lines(stream: &str) -> Vec<String> {
    let pdf = build_pages_pdf(&[("[0 0 420 200]", stream)], &[], "", "");
    let doc = PdfDocument::from_bytes(pdf).expect("fixture PDF parses");
    doc.extract_text(0)
        .expect("fixture page extracts")
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

const LINES: [&str; 2] = [
    "Ovo je probni odlomak koji sam napisao za ovaj test.",
    "This is a plain test paragraph with ordinary English words.",
];

/// `-1.0 Tc` pulls every glyph 1 pt left and the adjustments push most of it back: the letters end
/// up between -0.4 and +0.1 pt apart, so a -125 adjustment is no word gap.
#[test]
fn tj_adjustments_cancelled_by_negative_tc_do_not_split_words() {
    let stream = tj_lines("/F1 8.5 Tf -1.0 Tc", &LINES, |glyph| {
        Some(ADJUST[glyph % ADJUST.len()].to_string())
    });

    assert_eq!(extracted_lines(&stream), LINES);
}

/// A word gap drawn only as a `TJ` offset, with no space glyph and no `Tc`, still reads as a space.
#[test]
fn tj_offset_word_gaps_without_tc_still_insert_spaces() {
    let stream = "BT /F1 10 Tf 20 170 Td [(Plain) -250 (offset) -250 (gaps)] TJ ET";

    assert_eq!(extracted_lines(stream), ["Plain offset gaps"]);
}

/// In an array that takes back a negative `Tc` glyph by glyph, a word gap drawn as an offset past the
/// pull still reads as a space: at P = 50 the -250 leaves -200 between the glyph edges.
#[test]
fn tj_offset_word_gaps_wider_than_negative_tc_still_insert_spaces() {
    let stream = "BT /F1 10 Tf -0.5 Tc 20 170 Td [(T) -50 (r) -50 (a) -50 (c) -250 (k)] TJ ET";

    assert_eq!(extracted_lines(stream), ["Trac k"]);
}

/// A positive `Tc` adds no pull: per-glyph -200 offsets past it are judged as written.
#[test]
fn positive_tc_adds_no_pull_to_per_glyph_offsets() {
    let stream = tj_lines("/F1 10 Tf 1.5 Tc", &["Spaced"], |_| Some("-200".to_owned()));

    assert_eq!(extracted_lines(&stream), ["S p a c e d"]);
}

/// The per-glyph path judges the same offsets the same way: no space glyph is synthesized.
#[test]
fn tj_adjustments_cancelled_by_negative_tc_synthesize_no_space_chars() {
    let stream = tj_lines("/F1 8.5 Tf -1.0 Tc", &LINES, |glyph| {
        Some(ADJUST[glyph % ADJUST.len()].to_string())
    });
    let pdf = build_pages_pdf(&[("[0 0 420 200]", stream.as_str())], &[], "", "");
    let doc = PdfDocument::from_bytes(pdf).expect("fixture PDF parses");

    let chars: String = doc
        .extract_chars(0)
        .expect("fixture page extracts")
        .iter()
        .map(|c| c.char)
        .collect();

    assert_eq!(chars, LINES.concat());
}

/// An adjustment after a zero offset still follows the glyph the `Tc` pulled back.
#[test]
fn tj_adjustments_after_a_zero_offset_still_take_back_negative_tc() {
    let stream = tj_lines("/F1 8.5 Tf -1.0 Tc", &LINES, |glyph| {
        Some(format!("0 {}", ADJUST[glyph % ADJUST.len()]))
    });

    assert_eq!(extracted_lines(&stream), LINES);
}

/// `Tracked` at `/F1 10 Tf -0.5 Tc`, one glyph per string, each offset near -50 taking back the
/// 50-unit pull of the `Tc`, and `offset_after_c` after its `c`.
fn compensated_tracked(offset_after_c: i32) -> String {
    format!("BT /F1 10 Tf -0.5 Tc 20 170 Td [(T) -50 (r) -48 (a) -52 (c) {offset_after_c} (k) -50 (e) -49 (d)] TJ ET")
}

/// The pull is `Tc` over the font size in thousandths of an em: -160 after it leaves a -110 gap,
/// inside the -120 word threshold. A `Tc` times font size pull would leave -155 and split the word.
#[test]
fn compensated_offset_just_inside_the_word_threshold_keeps_the_word_whole() {
    assert_eq!(extracted_lines(&compensated_tracked(-160)), ["Tracked"]);
}

/// -200 after the same pull leaves a -150 gap, past the -120 word threshold.
#[test]
fn compensated_offset_past_the_word_threshold_splits() {
    assert_eq!(extracted_lines(&compensated_tracked(-200)), ["Trac ked"]);
}

/// Negative tracking whose offsets do not take its pull back keeps its offset word gaps: the -150
/// gap would read as -110 with the 40-unit pull taken off and merge `Tightwords`.
#[test]
fn uncompensated_negative_tc_keeps_offset_word_gaps() {
    let stream = "BT /F1 10 Tf -0.4 Tc 20 170 Td [(Tight) -150 (words)] TJ ET";

    assert_eq!(extracted_lines(stream), ["Tight words"]);
}

/// Whole-word strings carry the full pull on every letter, so a word gap between them is judged as
/// written even when it is within half a 100-unit pull of taking it back.
#[test]
fn whole_word_strings_keep_offset_word_gaps_under_a_large_pull() {
    let stream = "BT /F1 10 Tf -1 Tc 20 170 Td [(Tight) -150 (words)] TJ ET";

    assert_eq!(extracted_lines(stream), ["Tight words"]);
}

/// Three adjusted glyphs among nine glyph boundaries are under half: the array is mostly whole-word
/// strings, so the pull is not taken back and the -150 word gap still splits.
#[test]
fn array_adjusting_under_half_its_glyphs_keeps_offset_word_gaps() {
    let stream = "BT /F1 10 Tf -1 Tc 20 170 Td [(Tight) -150 (w) -90 (o) -90 (r) -90 (ds)] TJ ET";

    assert_eq!(extracted_lines(stream), ["Tight words"]);
}

/// A short array adjusting every glyph takes back the pull though its median offset is small.
#[test]
fn short_per_glyph_array_takes_back_negative_tc() {
    let stream = "BT /F1 8.5 Tf -1 Tc 20 170 Td [(p) -20 (r) -125 (o) -13 (b)] TJ ET";

    assert_eq!(extracted_lines(stream), ["prob"]);
}

/// Only the first nonzero offset after a glyph takes back the pull, which moved the pen once: the
/// -150 after the -50 at `a` is judged as written and splits.
#[test]
fn second_offset_after_a_glyph_is_judged_as_written() {
    let stream = "BT /F1 10 Tf -0.5 Tc 20 170 Td [(T) -50 (r) -50 (a) -50 -150 (c) -50 (k)] TJ ET";

    assert_eq!(extracted_lines(stream), ["Tra ck"]);
}

/// Per-glyph kerns that do not cancel a 90-unit pull are no evidence it is taken back: the -200
/// word gap is judged as written.
#[test]
fn per_glyph_kerns_that_do_not_cancel_the_pull_keep_the_word_gap() {
    let stream = "BT /F1 10 Tf -0.9 Tc 20 170 Td [(N) -10 (o) -15 (w) -200 (g) -10 (o)] TJ ET";

    assert_eq!(extracted_lines(stream), ["Now go"]);
}

/// Per-glyph word gaps three times a 50-unit pull do not cancel it, so each still splits.
#[test]
fn per_glyph_word_gaps_far_past_the_pull_still_split() {
    let stream = "BT /F1 10 Tf -0.5 Tc 20 170 Td [(x) -150 (y) -150 (z) -150 (w)] TJ ET";

    assert_eq!(extracted_lines(stream), ["x y z w"]);
}

/// An offset after a multi-glyph string is no per-glyph adjustment: two cancelling single glyphs
/// are under the minimum, so the -150 after `cd` is judged as written.
#[test]
fn offset_after_a_multi_glyph_string_is_no_compensation_evidence() {
    let stream = "BT /F1 10 Tf -1 Tc 20 170 Td [(a) -50 (b) -50 (cd) -150 (e)] TJ ET";

    assert_eq!(extracted_lines(stream), ["abcd e"]);
}

/// Positive per-glyph kerns pull the letters together and cancel nothing: the -150 splits.
#[test]
fn positive_per_glyph_kerns_keep_the_word_gap() {
    let stream = "BT /F1 10 Tf -0.5 Tc 20 170 Td [(W) 80 (A) 60 (V) 70 (E) -150 (S)] TJ ET";

    assert_eq!(extracted_lines(stream), ["WAVE S"]);
}

/// One adjusted glyph is under the minimum evidence, even when its offset cancels the pull.
#[test]
fn a_single_adjusted_glyph_is_too_little_evidence() {
    let stream = "BT /F1 10 Tf -1 Tc 20 170 Td [(T) -150 (w)] TJ ET";

    assert_eq!(extracted_lines(stream), ["T w"]);
}

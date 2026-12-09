//! `WordBoundaryMode::Primary` judges a `TJ` offset as the default mode does: on the gap between the
//! glyph edges after a negative `Tc` it takes back, against a threshold in thousandths of an em (#3963).

use super::super::*;
use super::extraction_and_rotation::create_test_font;
use super::primary_page_text::page_text;

/// The words Primary detection makes of the characters the last `TJ` of `stream` draws.
fn primary_words(stream: &str) -> Vec<String> {
    let mut font = create_test_font();
    font.widths = Some((32..=126).map(|code| if code == 32 { 250.0 } else { 500.0 }).collect());
    font.first_char = Some(32);
    font.last_char = Some(126);
    let mut extractor = TextExtractor::with_config(TextExtractionConfig {
        word_boundary_mode: WordBoundaryMode::Primary,
        ..Default::default()
    });
    extractor.add_font("F1".to_string(), font);
    extractor.run_content_stream(stream.as_bytes()).unwrap();
    let boundaries = extractor.primary_tj_boundaries().unwrap();
    let text: Vec<char> = extractor
        .tj_character_array
        .iter()
        .map(|info| char::from_u32(info.code).unwrap())
        .collect();
    let mut cuts = vec![0];
    cuts.extend(boundaries);
    cuts.push(text.len());
    cuts.windows(2)
        .map(|cut| text[cut[0]..cut[1]].iter().collect())
        .collect()
}

/// Primary detection finds `words` in `stream`, and the page reads as those words, one space apart.
fn assert_primary_words(stream: &str, words: &[&str]) {
    assert_eq!(primary_words(stream), words);
    assert_eq!(page_text(WordBoundaryMode::Primary, stream), words.join(" "));
}

/// InDesign's per-glyph adjustments take back the pull of `-1 Tc`: none is a word gap.
#[test]
fn primary_takes_back_a_negative_tc_its_adjustments_cancel() {
    assert_primary_words(
        "BT /F1 8.5 Tf -1 Tc 20 170 Td [(p) -72 (r) -78 (o) -90 (b) -125 (n) -20 (i)] TJ",
        &["probni"],
    );
}

/// A kern of -20 thousandths of an em is no word gap, a -300 offset is.
#[test]
fn primary_threshold_is_in_thousandths_of_an_em() {
    assert_primary_words("BT /F1 10 Tf 20 170 Td [(Ke) -20 (rn) -300 (gap)] TJ", &["Kern", "gap"]);
}

/// A word gap past the pull of a tracked, compensated array still splits: -200 after `c` leaves -150.
#[test]
fn primary_word_gap_inside_tracked_text_still_splits() {
    assert_primary_words(
        "BT /F1 10 Tf -0.5 Tc 20 170 Td [(T) -50 (r) -48 (a) -52 (c) -200 (k) -50 (e) -49 (d)] TJ",
        &["Trac", "ked"],
    );
}

/// Whole-word strings under a negative `Tc` show no per-glyph compensation: the gap is judged as written.
#[test]
fn primary_keeps_the_word_gap_between_whole_words_under_a_negative_tc() {
    assert_primary_words(
        "BT /F1 10 Tf -1 Tc 20 170 Td [(Tight) -150 (words)] TJ",
        &["Tight", "words"],
    );
}

/// A positive `Tc` adds no pull: per-glyph -200 offsets past it are judged as written.
#[test]
fn primary_positive_tc_adds_no_pull() {
    assert_primary_words(
        "BT /F1 10 Tf 1.5 Tc 20 170 Td [(S) -200 (p) -200 (a)] TJ",
        &["S", "p", "a"],
    );
}

/// `Tw` moves the pen after a space glyph only, never by a `TJ` offset: a -200 gap splits under `4 Tw`.
#[test]
fn primary_word_spacing_does_not_widen_the_threshold() {
    assert_primary_words("BT /F1 10 Tf 4 Tw 20 170 Td [(Kern) -200 (gap)] TJ", &["Kern", "gap"]);
}

/// A gap that already took back the pull of `-0.5 Tc` is not given half that pull again: the -40 gap
/// left by -90 after `c` splits, as it would without `Tc`.
#[test]
fn primary_taken_back_gap_is_not_given_the_tc_allowance_again() {
    assert_primary_words(
        "BT /F1 10 Tf -0.5 Tc 20 170 Td [(T) -50 (r) -48 (a) -52 (c) -90 (k) -50 (e) -49 (d)] TJ",
        &["Trac", "ked"],
    );
}

/// Two offsets after `b` add up: -60 takes back the pull and leaves +57.6, the next -60 leaves a -2.4
/// gap, no word gap. Judging the second -60 alone would split `prob n`.
#[test]
fn primary_adds_up_consecutive_offsets_after_a_glyph() {
    assert_primary_words(
        "BT /F1 8.5 Tf -1 Tc 20 170 Td [(p) -72 (r) -78 (o) -90 (b) -60 -60 (n)] TJ",
        &["probn"],
    );
}

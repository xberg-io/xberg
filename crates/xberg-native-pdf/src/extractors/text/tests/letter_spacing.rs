//! One `TJ` offset after every letter is letter spacing; what an offset adds to it is a word gap (#6197).

use super::super::*;
use super::extraction_and_rotation::create_test_font;
use super::primary_page_text::page_text;

/// `array` at 12pt reads as `text` in both word-boundary modes.
fn assert_text(array: &str, text: &str) {
    let stream = format!("BT /F1 12 Tf 20 170 Td [{array}] TJ");
    for mode in [WordBoundaryMode::Tiebreaker, WordBoundaryMode::Primary] {
        assert_eq!(page_text(mode, &stream), text, "{mode:?}: {stream}");
    }
}

/// `text` with `offset` after every glyph.
fn spaced(text: &str, offset: i32) -> String {
    text.chars().map(|letter| format!("({letter}) {offset} ")).collect()
}

#[test]
fn should_keep_words_whole_when_one_offset_follows_every_letter() {
    for offset in [-120, -130, -150, -300, -490] {
        assert_text(&spaced("OF WATER LEVELS", offset), "OF WATER LEVELS");
    }
}

#[test]
fn should_split_where_an_offset_is_wider_than_the_letter_spacing() {
    assert_text("(O) -150 (F) -400 (W) -150 (A) -150 (T) -150 (E) -150 (R)", "OF WATER");
}

#[test]
fn should_keep_a_spaced_word_whole_when_kerning_changes_some_offsets() {
    assert_text(
        "(W) -70 (A) -155 (T) -145 (E) -150 (R) -150 ( ) -150 (L) -150 (E) -160 (V) -150 (E) -150 (L)",
        "WATER LEVEL",
    );
}

#[test]
fn should_read_a_spaced_word_when_a_string_holds_a_letter_and_its_space() {
    assert_text("(O) -150 (F ) -150 (W) -150 (A) -150 (T) -150 (E) -150 (R)", "OF WATER");
}

#[test]
fn should_keep_one_letter_words_apart_when_their_gap_is_as_wide_as_a_space() {
    assert_text("(A) -250 (B) -250 (C) -250 (D) -250 (E)", "A B C D E");
    assert_text("(A) -1000 (B) -1000 ( ) -1000 (C) -1000 (D) -1000 (E)", "A B C D E");
}

#[test]
fn should_keep_digits_apart_at_a_word_gap() {
    assert_text("(1) -150 (2) -150 (3) -150 (4) -150 (5)", "1 2 3 4 5");
}

#[test]
fn should_keep_the_word_gaps_of_arrays_that_are_not_letter_spaced() {
    assert_text(
        "(the) -150 (harbor) -150 (office) -150 (reads) -150 (it)",
        "the harbor office reads it",
    );
    assert_text("(a) -130 (b) -190 (c) -260 (d) -350 (e)", "a b c d e");
    assert_text("(O) -150 (F) -150 (W)", "O F W");
}

/// The half-cell rule of a monospace face (#3550) judges the whole gap, not what is left past the spacing.
#[test]
fn should_keep_the_word_gaps_of_a_letter_spaced_monospace_line() {
    let array = "(W) -150 (A) -150 (T) -150 (E) -150 (R) -400 (L) -150 (E) -150 (V) -150 (E) -150 (L)";
    for mode in [WordBoundaryMode::Tiebreaker, WordBoundaryMode::Primary] {
        let mut font = create_test_font();
        font.widths = Some(vec![600.0; 95]);
        font.first_char = Some(32);
        font.last_char = Some(126);
        let mut extractor = TextExtractor::with_config(TextExtractionConfig {
            word_boundary_mode: mode,
            ..Default::default()
        });
        extractor.add_font("F1".to_string(), font);
        let stream = format!("BT /F1 12 Tf 20 170 Td [{array}] TJ");
        let spans = extractor.extract_text_spans(stream.as_bytes()).unwrap();
        let text: String = spans.iter().map(|span| span.text.as_str()).collect();
        assert_eq!(text, "WATER LEVEL", "{mode:?}");
    }
}

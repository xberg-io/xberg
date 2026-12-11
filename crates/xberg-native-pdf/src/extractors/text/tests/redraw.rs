//! A word that a run draws a second time a fraction of a point from the first (faux bold) comes out
//! once. Widths are Times-Roman, in thousandths of an em, at 10 points. ~keep

use super::super::*;
use super::extraction_and_rotation::create_test_font;

fn text_of(stream: &str) -> String {
    let mut extractor = TextExtractor::new();
    extractor.add_font("F1".to_string(), create_test_font());
    let spans = extractor.extract_text_spans(stream.as_bytes()).unwrap();
    spans
        .iter()
        .map(|span| span.text.as_str())
        .collect::<Vec<_>>()
        .join("|")
}

/// Each word shown at `(x, y)`, then again at `(x + dx, y + dy)`, every show under its own `Tm`.
fn drawn_twice(word: &str, dx: f32, dy: f32) -> String {
    format!(
        "BT /F1 10 Tf 1 0 0 1 72 700 Tm ({word}) Tj 1 0 0 1 {} {} Tm ({word}) Tj ET",
        72.0 + dx,
        700.0 + dy
    )
}

#[test]
fn should_show_a_word_once_when_a_second_draw_lies_a_fraction_of_a_point_off() {
    for dx in [0.15, 0.45, 0.60] {
        assert_eq!(text_of(&drawn_twice("people", dx, 0.0)), "people", "dx {dx}");
    }
    assert_eq!(
        text_of(&drawn_twice("people", 0.45, -0.3)),
        "people",
        "a draw off the line by 0.3 pt"
    );
}

#[test]
fn should_show_a_word_once_when_it_is_drawn_three_times() {
    let stream = "BT /F1 10 Tf 1 0 0 1 72 700 Tm (people) Tj 1 0 0 1 72.3 700 Tm (people) Tj \
                  1 0 0 1 72.6 700 Tm (people) Tj ET";
    assert_eq!(text_of(stream), "people");
}

#[test]
fn should_show_a_phrase_once_when_every_show_draws_two_words() {
    let stream = "BT /F1 10 Tf 1 0 0 1 72 700 Tm (people market) Tj 1 0 0 1 72.45 700 Tm (people market) Tj ET";
    assert_eq!(text_of(stream), "people market");
}

#[test]
fn should_show_a_word_once_when_the_second_draw_is_two_shows_with_their_own_matrix() {
    // `peo` is 14.44 pt wide: `ple` starts there, 0.45 pt right of its first draw.
    let stream = "BT /F1 10 Tf 1 0 0 1 72 700 Tm (people) Tj 1 0 0 1 72.45 700 Tm (peo) Tj \
                  1 0 0 1 86.89 700 Tm (ple) Tj ET";
    assert_eq!(text_of(stream), "people");
}

#[test]
fn should_show_a_word_once_when_every_glyph_has_its_own_matrix() {
    let widths = [
        ('p', 5.0f32),
        ('e', 4.44),
        ('o', 5.0),
        ('p', 5.0),
        ('l', 2.78),
        ('e', 4.44),
    ];
    let mut stream = String::from("BT /F1 10 Tf ");
    for dx in [0.0, 0.45] {
        let mut x = 72.0 + dx;
        for (letter, width) in widths {
            stream.push_str(&format!("1 0 0 1 {x} 700 Tm ({letter}) Tj "));
            x += width;
        }
    }
    stream.push_str("ET");
    assert_eq!(text_of(&stream), "people");
}

#[test]
fn should_show_a_word_once_on_a_run_turned_a_quarter() {
    let stream = "BT /F1 10 Tf 0 1 -1 0 100 300 Tm (people) Tj 0 1 -1 0 100 300.45 Tm (people) Tj ET";
    assert_eq!(text_of(stream), "people");
}

#[test]
fn should_keep_a_repeat_that_the_page_has_and_drop_only_the_second_draw() {
    let stream = "BT /F1 10 Tf 1 0 0 1 72 700 Tm (that) Tj 1 0 0 1 110 700 Tm (that) Tj \
                  1 0 0 1 72.45 700 Tm (that) Tj ET";
    assert_eq!(text_of(stream).matches("that").count(), 2);
}

#[test]
fn should_keep_a_second_draw_that_has_a_glyph_of_its_own() {
    let stream = "BT /F1 10 Tf 1 0 0 1 72 700 Tm (people) Tj 1 0 0 1 72.45 700 Tm (peoples) Tj ET";
    assert_eq!(text_of(stream), "peoplepeoples");
}

#[test]
fn should_keep_a_second_draw_that_lies_a_glyph_or_more_off() {
    assert_eq!(
        text_of(&drawn_twice("people", 3.0, 0.0)),
        "peoplepeople",
        "3 pt along the line"
    );
}

#[test]
fn should_keep_a_second_draw_on_another_line() {
    assert_eq!(
        text_of(&drawn_twice("people", 0.45, -3.0)),
        "peoplepeople",
        "3 pt below the line"
    );
}

#[test]
fn should_keep_a_narrow_doublet_one_advance_after_its_twin_in_a_run_with_a_redraw() {
    let stream = "BT /F1 10 Tf 1 0 0 1 72 700 Tm (ba) Tj 1 0 0 1 72.45 700 Tm (ba) Tj \
                  1 0 0 1 81.44 700 Tm (l) Tj 1 0 0 1 84.22 700 Tm (l) Tj ET";
    assert_eq!(text_of(stream), "ball");
}

#[test]
fn should_keep_every_draw_of_a_run_turned_off_a_quarter() {
    let stream = "BT /F1 10 Tf 0.7071 0.7071 -0.7071 0.7071 100 300 Tm (people) Tj \
                  0.7071 0.7071 -0.7071 0.7071 100.318 300.318 Tm (people) Tj ET";
    assert_eq!(text_of(stream), "peoplepeople");
}

#[test]
fn should_keep_every_draw_of_a_run_that_a_stretched_matrix_restated() {
    let stream = "BT /F1 10 Tf 1 0 0 1 72 700 Tm (people) Tj 1.2 0 0 1 98.66 700 Tm (people) Tj ET";
    assert_eq!(text_of(stream), "peoplepeople");
}

#[test]
fn should_look_for_the_twin_of_a_glyph_only_a_bounded_number_of_glyphs_back() {
    let twice = |glyphs: usize| {
        let word = "a".repeat(glyphs);
        text_of(&format!(
            "BT /F1 10 Tf 1 0 0 1 72 700 Tm ({word}) Tj 1 0 0 1 72.45 700 Tm ({word}) Tj ET"
        ))
        .len()
    };
    assert_eq!(twice(1000), 1000, "a redraw within the bound goes");
    assert_eq!(twice(1100), 2200, "a redraw past the bound stays whole");
}

#[test]
fn should_keep_a_second_draw_whose_letters_differ_from_the_first_at_the_same_places() {
    let stream = "BT /F1 10 Tf 1 0 0 1 72 700 Tm (people) Tj 1 0 0 1 72.45 700 Tm (peopld) Tj ET";
    assert_eq!(text_of(stream), "peoplepeopld");
}

#[test]
fn should_keep_every_draw_of_a_run_when_a_stretched_matrix_follows_a_redraw() {
    let stream = "BT /F1 10 Tf 1 0 0 1 72 700 Tm (people) Tj 1 0 0 1 72.45 700 Tm (people) Tj \
                  1.2 0 0 1 99.11 700 Tm (people) Tj ET";
    assert_eq!(text_of(stream), "peoplepeoplepeople");
}

#[test]
fn should_keep_every_draw_of_a_run_when_a_stretched_matrix_continues_a_redraw() {
    let stream = "BT /F1 10 Tf 1 0 0 1 72 700 Tm (people) Tj 1 0 0 1 72.45 700 Tm (peo) Tj \
                  1.05 0 0 1 86.89 700 Tm (ple) Tj ET";
    assert_eq!(text_of(stream), "peoplepeople");
}

/// A run of `people` drawn twice, the second draw 0.45 pt right of the first, as the buffer holds it at flush.
fn redrawn_buffer() -> TjBuffer {
    let state = crate::content::graphics_state::GraphicsStateStack::new();
    let mut buffer = TjBuffer::new(state.current(), None, None);
    let word = [5.0f32, 4.44, 5.0, 5.0, 2.78, 4.44];
    buffer.unicode.push_str("people");
    buffer.char_widths.extend(word);
    buffer.accumulated_width = 26.66;
    buffer.mark_draw(0.45, 0.0, 0.45);
    buffer.unicode.push_str("people");
    buffer.char_widths.extend(word);
    buffer.accumulated_width = 27.11;
    buffer
}

#[test]
fn should_drop_the_second_draw_of_a_horizontal_unmirrored_run() {
    let mut buffer = redrawn_buffer();
    assert_eq!(buffer.drop_redrawn_draws(), 6);
    assert_eq!(buffer.unicode, "people");
    assert_eq!(buffer.char_widths.len(), 6);
}

#[test]
fn should_keep_the_second_draw_of_a_vertical_run() {
    let mut buffer = redrawn_buffer();
    buffer.wmode = 1;
    assert_eq!(buffer.drop_redrawn_draws(), 0);
    assert_eq!(buffer.unicode, "peoplepeople");
}

#[test]
fn should_keep_the_second_draw_of_a_mirrored_run() {
    let mut buffer = redrawn_buffer();
    buffer.mirrored = true;
    assert_eq!(buffer.drop_redrawn_draws(), 0);
    assert_eq!(buffer.unicode, "peoplepeople");
}

#[test]
fn should_keep_the_second_draw_of_a_run_whose_marks_cannot_be_read() {
    let mut buffer = redrawn_buffer();
    buffer.draws_ruled_out = true;
    assert_eq!(buffer.drop_redrawn_draws(), 0);
    assert_eq!(buffer.unicode, "peoplepeople");
}

#[test]
fn should_keep_the_second_draw_of_a_run_with_a_glyph_whose_width_is_missing() {
    let mut buffer = redrawn_buffer();
    buffer.char_widths.pop();
    assert_eq!(buffer.drop_redrawn_draws(), 0);
    assert_eq!(buffer.unicode, "peoplepeople");
}

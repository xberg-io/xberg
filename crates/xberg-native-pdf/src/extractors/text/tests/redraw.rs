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
fn should_keep_every_draw_of_a_run_when_a_stretched_matrix_continues_a_redraw() {
    let stream = "BT /F1 10 Tf 1 0 0 1 72 700 Tm (people) Tj 1 0 0 1 72.45 700 Tm (peo) Tj \
                  1.05 0 0 1 86.89 700 Tm (ple) Tj ET";
    assert_eq!(text_of(stream), "peoplepeople");
}

/// The text of a run, without the span separators, for a run whose glyph order the test does not care about.
fn glyphs_of(stream: &str) -> usize {
    text_of(stream).replace('|', "").chars().count()
}

/// A word drawn twice, 0.45 pt apart along a turned run and `across` points from its line, on a run whose origin
/// lies on a rounding border of both axes (100.5, 300.5). `matrix` is the first four terms of the `Tm`.
fn turned_twice(matrix: &str, along_sign: f32, across: f32) -> usize {
    glyphs_of(&format!(
        "BT /F1 10 Tf {matrix} 100.5 300.5 Tm (people) Tj {matrix} {} {} Tm (people) Tj ET",
        100.5 + across,
        300.5 + along_sign * 0.45
    ))
}

#[test]
fn should_show_a_word_once_on_a_run_turned_a_quarter_whose_second_draw_is_a_quarter_point_across() {
    assert_eq!(turned_twice("0 1 -1 0", 1.0, 0.25), 6, "90 degrees, 0.25 pt across");
    assert_eq!(turned_twice("0 -1 1 0", -1.0, 0.25), 6, "270 degrees, 0.25 pt across");
}

#[test]
fn should_keep_the_second_draw_of_a_run_turned_a_quarter_when_it_lies_a_point_or_more_across() {
    for across in [1.0, 3.0] {
        assert_eq!(
            turned_twice("0 1 -1 0", 1.0, across),
            12,
            "90 degrees, {across} pt across"
        );
        assert_eq!(
            turned_twice("0 -1 1 0", -1.0, across),
            12,
            "270 degrees, {across} pt across"
        );
    }
}

#[test]
fn should_keep_the_second_draw_of_a_turned_run_whose_line_moved_while_its_pen_barely_did() {
    // On a turned run the move across the line is also the pen of the draw: 1.4 pt is inside the bar of `p`
    // and `o` (1.5 pt), so only the line tells the two draws apart.
    let stream = "BT /F1 10 Tf 0 1 -1 0 100.5 300.5 Tm (pop) Tj 0 1 -1 0 101.9 300.95 Tm (pop) Tj ET";
    assert_eq!(glyphs_of(stream), 6);
}

#[test]
fn should_judge_the_line_of_a_run_turned_half_a_turn_by_the_matrix_it_was_drawn_with() {
    let twice = |dy: f32| {
        glyphs_of(&format!(
            "BT /F1 10 Tf -1 0 0 -1 200.5 700.5 Tm (people) Tj -1 0 0 -1 200.5 {} Tm (people) Tj ET",
            700.5 + dy
        ))
    };
    assert_eq!(twice(0.0), 6, "no offset");
    assert_eq!(twice(0.25), 6, "0.25 pt across, inside the rounded line");
    assert_eq!(twice(3.0), 12, "3 pt across");
}

#[test]
fn should_judge_the_line_of_an_upright_run_by_its_y_and_its_direction_by_the_matrix() {
    let twice = |x: f32, y: f32, dy: f32| {
        glyphs_of(&format!(
            "BT /F1 10 Tf 1 0 0 1 {x} {y} Tm (people) Tj 1 0 0 1 {} {} Tm (people) Tj ET",
            x + 0.45,
            y + dy
        ))
    };
    assert_eq!(twice(72.0, 700.5, 0.25), 6, "a rounding border of y, the draw above");
    assert_eq!(twice(72.5, 700.0, -0.25), 6, "a rounding border of x, the draw below");
    assert_eq!(twice(72.5, 700.0, 0.25), 6, "a rounding border of x, the draw above");
}

#[test]
fn should_judge_the_line_of_a_scaled_turned_run_in_points() {
    let stream = "BT /F1 10 Tf 0 2 -2 0 100 300 Tm (people) Tj 0 2 -2 0 100.25 300.45 Tm (people) Tj ET";
    assert_eq!(glyphs_of(stream), 6, "0.25 pt across on a run drawn at twice the size");
}

#[test]
fn should_judge_the_line_of_a_run_under_a_scaled_page_in_points() {
    let stream = "0.5 0 0 0.5 0 0 cm BT /F1 10 Tf 1 0 0 1 144 1400 Tm (people) Tj \
                  1 0 0 1 144.5 1400.8 Tm (people) Tj ET";
    assert_eq!(
        glyphs_of(stream),
        6,
        "0.8 text-space units across are 0.4 pt on the page"
    );
}

#[test]
fn should_stop_the_overlap_bar_at_two_points_whatever_the_advance_of_the_glyph() {
    let twice = |dx: f32| {
        glyphs_of(&format!(
            "BT /F1 40 Tf 1 0 0 1 72 700 Tm (people) Tj 1 0 0 1 {} 700 Tm (people) Tj ET",
            72.0 + dx
        ))
    };
    assert_eq!(twice(1.9), 6, "inside the cap");
    assert_eq!(twice(2.0), 12, "on the cap: the bar is a strict limit");
}

#[test]
fn should_take_the_advance_of_a_narrow_glyph_for_the_overlap_bar() {
    let twice = |dx: f32| {
        glyphs_of(&format!(
            "BT /F1 10 Tf 1 0 0 1 72 700 Tm (l) Tj 1 0 0 1 {} 700 Tm (l) Tj ET",
            72.0 + dx
        ))
    };
    assert_eq!(twice(0.5), 1, "a lone glyph drawn twice, inside 0.3 of its advance");
    assert_eq!(twice(1.0), 2, "a lone glyph drawn twice, outside 0.3 of its advance");
}

#[test]
fn should_scale_the_overlap_bar_with_the_horizontal_scale_of_the_run() {
    let twice = |dx: f32| {
        glyphs_of(&format!(
            "BT /F1 10 Tf 4 0 0 1 72 700 Tm (l) Tj 4 0 0 1 {} 700 Tm (l) Tj ET",
            72.0 + dx
        ))
    };
    assert_eq!(twice(1.6), 1, "1.6 pt apart, inside the 2 pt cap");
    assert_eq!(twice(2.4), 2, "2.4 pt apart, outside the cap");
}

/// A buffer holding no glyph, for the tests that build a run by hand.
fn empty_buffer() -> TjBuffer {
    let state = crate::content::graphics_state::GraphicsStateStack::new();
    TjBuffer::new(state.current(), None, None)
}

fn matrix(a: f32, b: f32, c: f32, d: f32) -> crate::content::graphics_state::Matrix {
    crate::content::graphics_state::Matrix {
        a,
        b,
        c,
        d,
        e: 0.0,
        f: 0.0,
    }
}

#[test]
fn should_rule_out_the_draws_of_a_run_whose_matrix_has_no_writing_axis() {
    for (name, start) in [
        ("no writing axis", matrix(0.0, 0.0, 1.0, 0.0)),
        ("a zero matrix", matrix(0.0, 0.0, 0.0, 0.0)),
    ] {
        let mut buffer = empty_buffer();
        buffer.start_matrix = start;
        buffer.mark_draw(0.0, 0.0, 0.0);
        assert!(buffer.draws_ruled_out, "{name}");
    }
}

#[test]
fn should_rule_out_the_draws_of_a_run_whose_scale_is_not_a_number() {
    for scale in [f32::INFINITY, f32::NAN] {
        let mut buffer = empty_buffer();
        buffer.start_matrix = matrix(1.0, 0.0, 0.0, 1.0);
        buffer.user_h_scale = scale;
        buffer.mark_draw(0.0, 0.0, 0.0);
        assert!(buffer.draws_ruled_out, "scale {scale}");
    }
}

#[test]
fn should_judge_the_line_of_a_sheared_upright_run_by_its_advance_not_by_its_column() {
    // The advance of the run is `a`: the shear `c` does not lengthen it, so it must not shorten a point of
    // the line either. 1.5 pt across is a line of its own; a divisor that counts `c` reads it as 0.47 pt. ~keep
    let twice = |dy: f32| {
        glyphs_of(&format!(
            "BT /F1 10 Tf 1 0 3 1 72 700 Tm (people) Tj 1 0 3 1 72.45 {} Tm (people) Tj ET",
            700.0 + dy
        ))
    };
    assert_eq!(twice(0.25), 6, "0.25 pt across, inside the rounded line");
    assert_eq!(twice(1.5), 12, "1.5 pt across");
}

#[test]
fn should_not_rule_out_the_draws_of_a_run_with_an_ordinary_matrix() {
    let mut buffer = empty_buffer();
    buffer.start_matrix = matrix(1.0, 0.0, 0.0, 1.0);
    buffer.mark_draw(0.45, 0.0, 0.45);
    assert!(!buffer.draws_ruled_out);
}

#[test]
fn should_take_the_advance_of_the_glyph_that_is_judged_for_the_overlap_bar() {
    let mut buffer = empty_buffer();
    buffer.unicode.push('a');
    buffer.char_widths.push(5.0);
    buffer.mark_draw(1.8, 0.0, 1.8);
    buffer.unicode.push('a');
    buffer.char_widths.push(20.0);
    assert_eq!(
        buffer.drop_redrawn_draws(),
        1,
        "1.8 pt is inside the 2 pt cap of a wide glyph"
    );
}

#[test]
fn should_not_take_a_glyph_of_the_draw_itself_for_its_twin() {
    let mut buffer = empty_buffer();
    buffer.unicode.push('a');
    buffer.char_widths.push(5.0);
    buffer.mark_draw(0.45, 0.0, 0.45);
    buffer.unicode.push_str("aa");
    buffer.char_widths.extend([1.8, 20.0]);
    assert_eq!(
        buffer.drop_redrawn_draws(),
        0,
        "the last glyph lies on its own draw's first"
    );
    assert_eq!(buffer.unicode, "aaa");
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

// Below, `a` is 4.44 pt wide, `b` and `d` 5 pt, `c` 4.44 pt and the space 2.5 pt. ~keep

#[test]
fn should_drop_a_redrawn_letter_that_also_holds_a_space_and_keep_the_words_apart() {
    let stream = "BT /F1 10 Tf 1 0 0 1 72 700 Tm (a) Tj 1 0 0 1 72.4 700 Tm (a ) Tj 1 0 0 1 78.94 700 Tm (b) Tj ET";
    assert_eq!(text_of(stream), "a b");
}

#[test]
fn should_keep_one_space_of_several_in_a_redrawn_draw() {
    let stream = "BT /F1 10 Tf 1 0 0 1 72 700 Tm (a) Tj 1 0 0 1 72.4 700 Tm (a   ) Tj 1 0 0 1 78.94 700 Tm (b) Tj ET";
    assert_eq!(text_of(stream), "a b");
}

#[test]
fn should_put_the_space_of_a_later_redraw_behind_the_letter_it_follows() {
    let stream = "BT /F1 10 Tf 1 0 0 1 72 700 Tm (ab) Tj 1 0 0 1 81.44 700 Tm (cd) Tj 1 0 0 1 72.4 700 Tm (ab ) Tj ET";
    assert_eq!(text_of(stream), "ab cd");
}

#[test]
fn should_put_the_leading_space_of_a_redraw_before_the_letter_it_precedes() {
    let stream = "BT /F1 10 Tf 1 0 0 1 72 700 Tm (people) Tj 1 0 0 1 98.66 700 Tm (market) Tj \
                  1 0 0 1 96.61 700 Tm ( market) Tj ET";
    assert_eq!(text_of(stream), "people market");
}

#[test]
fn should_drop_a_redrawn_letter_with_a_space_when_each_draw_is_its_own_span() {
    let stream = "BT /F1 10 Tf 72 700 Td (a) Tj 0.4 0 Td (a ) Tj 6.54 0 Td (b) Tj ET";
    assert_eq!(text_of(stream), "a b");
}

#[test]
fn should_drop_a_redrawn_letter_that_follows_its_draw_with_a_leading_space() {
    // ` a` starts a space width left of the `a` it draws again, so it is ordered first. ~keep
    let stream = "BT /F1 10 Tf 65 700 Td (b) Tj 7 0 Td (a) Tj -2.1 0 Td ( a) Tj ET";
    assert_eq!(text_of(stream), "b a");
}

#[test]
fn should_drop_a_redrawn_letter_with_a_space_shown_by_a_tj_array() {
    let stream = "BT /F1 10 Tf 72 700 Td [(a)] TJ 0.4 0 Td [(a )] TJ ET";
    assert_eq!(text_of(stream), "a ");
}

#[test]
fn should_drop_a_redrawn_letter_with_a_space_on_a_turned_line() {
    let stream = "BT /F1 10 Tf 0 1 -1 0 100 300 Tm (a) Tj 0.4 0 Td (a ) Tj ET";
    assert_eq!(text_of(stream), "a ");
}

#[test]
fn should_keep_words_that_share_only_a_letter_position() {
    let spans = "BT /F1 10 Tf 72 700 Td (at) Tj 0.4 0 Td (as ) Tj ET";
    assert_eq!(text_of(spans), "at|as ");
    let run = "BT /F1 10 Tf 1 0 0 1 72 700 Tm (ab) Tj 1 0 0 1 72.4 700 Tm (cb ) Tj ET";
    assert_eq!(text_of(run), "abcb ");
}

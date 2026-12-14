//! A word that a run draws a second time a fraction of a point from the first (faux bold) comes out
//! once. Widths are Times-Roman, in thousandths of an em, at 10 points. ~keep

use super::super::*;
use super::extraction_and_rotation::create_test_font;
use super::ligature_decode::ligature_font;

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
fn should_look_back_exactly_a_thousand_and_twenty_four_glyphs_for_the_twin_of_a_glyph() {
    let twice = |glyphs: usize| {
        let word = "a".repeat(glyphs);
        text_of(&format!(
            "BT /F1 10 Tf 1 0 0 1 72 700 Tm ({word}) Tj 1 0 0 1 72.45 700 Tm ({word}) Tj ET"
        ))
        .len()
    };
    assert_eq!(twice(1024), 1024, "the twin of each glyph is 1024 glyphs back");
    assert_eq!(twice(1025), 2050, "the twin of the first glyph is 1025 glyphs back");
}

#[test]
fn should_find_the_twin_of_each_glyph_of_a_page_of_redrawn_glyphs_without_walking_the_look_back() {
    // 40000 one-glyph draws 0.0004 pt apart at a font size of 1 and a scale of 1%: the bar of a glyph is about
    // 0.0013 pt, so each glyph has its twin a draw or two back and about 1020 glyphs before it that are not.
    // The scan asks the nearest glyph first, so a debug build takes about 0.15 s; asked from the far end of the
    // look-back it takes over 1 s, which the bound refuses.
    let mut stream = String::from("BT 1 Tz /F1 1 Tf ");
    for k in 0..40_000 {
        stream.push_str(&format!("1 0 0 1 {:.4} 700 Tm (a) Tj ", 10.0 + k as f32 * 0.0004));
    }
    stream.push_str("ET");
    let started = std::time::Instant::now();
    assert_eq!(text_of(&stream), "a");
    let took = started.elapsed();
    assert!(took.as_secs_f32() < 1.0, "40000 redrawn glyphs took {took:?}");
}

#[test]
fn should_keep_a_second_draw_whose_letters_differ_from_the_first_at_the_same_places() {
    let stream = "BT /F1 10 Tf 1 0 0 1 72 700 Tm (people) Tj 1 0 0 1 72.45 700 Tm (peopld) Tj ET";
    assert_eq!(text_of(stream), "peoplepeopld");
}

#[test]
fn should_keep_every_draw_of_a_run_whose_horizontal_scale_changes_after_a_redraw() {
    let stream = "BT /F1 10 Tf 1 0 0 1 72 700 Tm (people) Tj 1 0 0 1 72.45 700 Tm (peo) Tj \
                  1.05 0 0 1 86.89 700 Tm (ple) Tj ET";
    assert_eq!(text_of(stream), "peoplepeople");
}

#[test]
fn should_keep_every_draw_of_a_run_whose_horizontal_scale_changed_before_a_redraw() {
    // `xy` continues the run at its pen under a stretched matrix, then `people` is drawn again 0.45 pt right of
    // the first draw. The stretch sets the pen of the run in the new unit, so the widths of the run no longer
    // follow its pens and the run keeps every draw, as the same run under one matrix does not.
    let stretched = "BT /F1 10 Tf 1 0 0 1 72 700 Tm (people) Tj 1.05 0 0 1 98.66 700 Tm (xy) Tj \
                     1.05 0 0 1 72.45 700 Tm (people) Tj ET";
    assert_eq!(text_of(stretched), "peoplexypeople");
    let plain = "BT /F1 10 Tf 1 0 0 1 72 700 Tm (people) Tj 1 0 0 1 98.66 700 Tm (xy) Tj \
                 1 0 0 1 72.45 700 Tm (people) Tj ET";
    assert_eq!(text_of(plain), "peoplexy");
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
fn should_judge_the_second_draw_of_a_turned_run_whose_line_moved_while_its_pen_barely_did() {
    // On a turned run the move across the line is the page's x, and the pen moves 0.45 pt: the bar of `p` and
    // `o` is 1.5 pt, so only the distance across the line tells the two draws apart.
    let twice = |across: f32| {
        glyphs_of(&format!(
            "BT /F1 10 Tf 0 1 -1 0 100.5 300.5 Tm (pop) Tj 0 1 -1 0 {} 300.95 Tm (pop) Tj ET",
            100.5 + across
        ))
    };
    assert_eq!(twice(1.4), 3, "1.4 pt across is inside the bar");
    assert_eq!(twice(1.6), 6, "1.6 pt across is outside the bar");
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
    assert_eq!(twice(0.25), 6, "0.25 pt across, inside the bar of every glyph");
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
fn should_rule_out_the_draws_of_a_run_whose_matrix_has_no_axis_or_no_scale() {
    for (name, start) in [
        ("no writing axis", matrix(0.0, 0.0, 1.0, 0.0)),
        ("no horizontal scale", matrix(0.0, 1.0, 0.0, 1.0)),
        ("a zero matrix", matrix(0.0, 0.0, 0.0, 0.0)),
    ] {
        let mut buffer = empty_buffer();
        buffer.start_matrix = start;
        buffer.mark_draw(0.0, 0.0, 0.0);
        assert!(buffer.draws_ruled_out, "{name}");
    }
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
    buffer.accumulated_width = 5.0;
    buffer.mark_draw(1.8, 0.0, 1.8);
    buffer.unicode.push('a');
    buffer.char_widths.push(20.0);
    buffer.accumulated_width = 21.8;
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
    buffer.accumulated_width = 5.0;
    buffer.mark_draw(0.45, 0.0, 0.45);
    buffer.unicode.push_str("aa");
    buffer.char_widths.extend([1.8, 20.0]);
    buffer.accumulated_width = 22.25;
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
fn should_keep_the_second_draw_of_a_run_whose_first_draw_moved_the_pen_past_its_glyphs() {
    let mut buffer = empty_buffer();
    let word = [5.0f32, 4.44, 5.0, 5.0, 2.78, 4.44];
    buffer.unicode.push_str("people");
    buffer.char_widths.extend(word);
    buffer.accumulated_width = 36.66;
    buffer.mark_draw(0.45, 0.0, 0.45);
    buffer.unicode.push_str("people");
    buffer.char_widths.extend(word);
    buffer.accumulated_width = 27.11;
    assert_eq!(buffer.drop_redrawn_draws(), 0, "10 pt of the first draw have no glyph");
    assert_eq!(buffer.unicode, "peoplepeople");
}

#[test]
fn should_keep_the_second_draw_of_a_run_whose_last_draw_moved_the_pen_past_its_glyphs() {
    let mut buffer = redrawn_buffer();
    buffer.accumulated_width += 10.0;
    assert_eq!(buffer.drop_redrawn_draws(), 0, "10 pt of the last draw have no glyph");
    assert_eq!(buffer.unicode, "peoplepeople");
}

#[test]
fn should_keep_the_second_draw_of_a_run_with_a_glyph_whose_width_is_missing() {
    let mut buffer = redrawn_buffer();
    buffer.char_widths.pop();
    assert_eq!(buffer.drop_redrawn_draws(), 0);
    assert_eq!(buffer.unicode, "peoplepeople");
}

#[test]
fn should_keep_the_second_draw_of_a_run_that_has_more_characters_than_widths() {
    // The second draw shows two characters on one width, so the widths still add up to the pen of the run:
    // only the count of characters against the count of widths tells that the glyphs cannot be placed.
    let mut buffer = empty_buffer();
    buffer.unicode.push('a');
    buffer.char_widths.push(5.0);
    buffer.accumulated_width = 5.0;
    buffer.mark_draw(0.45, 0.0, 0.45);
    buffer.unicode.push_str("aa");
    buffer.char_widths.push(5.0);
    buffer.accumulated_width = 5.45;
    assert_eq!(buffer.drop_redrawn_draws(), 0);
    assert_eq!(buffer.unicode, "aaa");
}

/// The text of every span of `stream` under a font whose code `\200` stands for `target`, in one string.
fn ligature_text_of(target: &str, stream: &[u8]) -> String {
    let mut extractor = TextExtractor::new();
    extractor.add_font("F1".to_string(), ligature_font(target, None));
    let spans = extractor.extract_text_spans(stream).unwrap();
    spans.iter().map(|span| span.text.as_str()).collect::<Vec<_>>().join("")
}

#[test]
fn should_show_a_ligature_once_when_a_tj_array_ends_the_run_that_drew_it_twice() {
    let draws = b"BT /F1 10 Tf 1 0 0 1 72 700 Tm (\\200) Tj 1 0 0 1 72.45 700 Tm (\\200) Tj";
    let ended_by_et = [draws.as_slice(), b" ET"].concat();
    let ended_by_array = [draws.as_slice(), b" [] TJ ET"].concat();
    assert_eq!(ligature_text_of("00660069", &ended_by_et), "fi", "the run ends at ET");
    assert_eq!(
        ligature_text_of("00660069", &ended_by_array),
        "fi",
        "the run ends at an array"
    );
}

#[test]
fn should_mark_the_ligature_that_a_redrawn_run_is_once_it_has_dropped_its_second_draw() {
    let draws = b"BT /F1 10 Tf 1 0 0 1 72 700 Tm (\\200) Tj 1 0 0 1 72.45 700 Tm (\\200) Tj";
    for (name, end) in [("ET", b" ET".as_slice()), ("an array", b" [] TJ ET".as_slice())] {
        let mut extractor = TextExtractor::new();
        extractor.add_font("F1".to_string(), ligature_font("00660069", None));
        let spans = extractor.extract_text_spans(&[draws.as_slice(), end].concat()).unwrap();
        assert_eq!(spans.len(), 1, "run ended by {name}");
        assert!(spans[0].ligature_glyph, "run ended by {name}");
    }
}

#[test]
fn should_show_a_word_once_when_a_continuing_tm_with_no_show_comes_between_its_draws() {
    let stream = "BT /F1 10 Tf 1 0 0 1 72 700 Tm (people) Tj 1 0 0 1 72.2 700 Tm 1 0 0 1 72.45 700 Tm (people) Tj ET";
    assert_eq!(text_of(stream), "people");
}

#[test]
fn should_keep_a_second_ligature_draw_a_glyph_off_when_a_tj_array_ends_the_run() {
    let stream = b"BT /F1 10 Tf 1 0 0 1 72 700 Tm (\\200) Tj 1 0 0 1 82 700 Tm (\\200) Tj [] TJ ET";
    assert_eq!(ligature_text_of("00660069", stream), "fifi");
}

#[test]
fn should_keep_two_glyphs_a_glyph_apart_along_a_run_turned_a_quarter() {
    // At 1.5 pt an `l` is 0.417 pt wide: the second one starts where the first ends, along the page's y axis,
    // inside the half point that a continuing `Tm` may move across a turned run.
    let up = "BT /F1 1.5 Tf 0 1 -1 0 100 300 Tm (l) Tj 0 1 -1 0 100 300.417 Tm (l) Tj ET";
    let down = "BT /F1 1.5 Tf 0 -1 1 0 100 300 Tm (l) Tj 0 -1 1 0 100 299.583 Tm (l) Tj ET";
    assert_eq!(glyphs_of(up), 2, "90 degrees");
    assert_eq!(glyphs_of(down), 2, "270 degrees");
}

#[test]
fn should_keep_the_second_draw_whose_vertical_page_scale_puts_it_on_another_line() {
    // 0.2 text-space units up are 2 pt up under a page that scales y by 10.
    let stream = "1 0 0 10 0 0 cm BT /F1 10 Tf 1 0 0 1 72 70 Tm (people) Tj 1 0 0 1 72.45 70.2 Tm (people) Tj ET";
    assert_eq!(glyphs_of(stream), 12);
}

#[test]
fn should_show_a_word_once_when_a_page_that_scales_x_leaves_its_second_draw_on_the_line() {
    // 0.2 units up are 0.2 pt under a page that scales x by 10 and y by 1; the 0.045 units along are 0.45 pt.
    let stream = "10 0 0 1 0 0 cm BT /F1 10 Tf 1 0 0 1 7.2 700 Tm (people) Tj 1 0 0 1 7.245 700.2 Tm (people) Tj ET";
    assert_eq!(glyphs_of(stream), 6);
}

#[test]
fn should_keep_a_second_draw_that_a_glyph_without_text_pushed_off_the_first() {
    // Code `\200` has no text (U+FFFD is dropped) and a 10 pt advance: the first `a` stands at 82, the second at
    // 72.45. A pen rebuilt from the glyphs that have text puts both at 72.
    let stream = b"BT /F1 10 Tf 1 0 0 1 72 700 Tm (\\200a) Tj 1 0 0 1 72.45 700 Tm (a) Tj ET";
    assert_eq!(ligature_text_of("FFFD", stream), "aa");
}

#[test]
fn should_show_a_word_once_when_its_only_twin_is_a_draw_that_lies_a_fraction_of_a_point_after_it() {
    // `peopld` is not a redraw of `people` (its last glyph has no twin there). Its second draw lies 0.3 pt before
    // the first, so the twin of its `d` is ahead of it along the run.
    let stream = "BT /F1 10 Tf 1 0 0 1 72 700 Tm (people) Tj 1 0 0 1 72.45 700 Tm (peopld) Tj \
                  1 0 0 1 72.15 700 Tm (peopld) Tj ET";
    assert_eq!(text_of(stream), "peoplepeopld");
}

#[test]
fn should_not_let_a_glyph_without_text_in_an_empty_draw_keep_the_redraw_after_it() {
    // The middle draw shows only a code that has no text and a 10 pt advance. It has no glyph to add up, and the
    // draws on both sides of it are still judged: the last `a` lies on the first.
    let state = crate::content::graphics_state::GraphicsStateStack::new();
    let mut buffer = TjBuffer::new(state.current(), None, None);
    buffer.unicode.push('a');
    buffer.char_widths.push(5.0);
    buffer.accumulated_width = 5.0;
    buffer.mark_draw(0.2, 0.0, 0.2);
    buffer.accumulated_width = 10.2;
    buffer.mark_draw(0.45, 0.0, 0.45);
    buffer.unicode.push('a');
    buffer.char_widths.push(5.0);
    buffer.accumulated_width = 5.45;
    assert_eq!(buffer.drop_redrawn_draws(), 1);
    assert_eq!(buffer.unicode, "a");
}

#[test]
fn should_drop_the_second_draw_of_a_long_run_whose_summed_widths_differ_in_the_last_places() {
    // 400 glyphs of 4.44 add up to about 1776, where an `f32` sum is only exact to about 1e-4. The run adds its
    // width eight glyphs at a time, so it and the sum of the glyph widths differ in the last places by more than
    // that. They are still one run's widths, so the second draw is dropped.
    let state = crate::content::graphics_state::GraphicsStateStack::new();
    let mut buffer = TjBuffer::new(state.current(), None, None);
    let glyphs = 400;
    for draw in 0..2 {
        if draw == 1 {
            buffer.mark_draw(0.45, 0.0, 0.45);
            buffer.accumulated_width = 0.45;
        }
        for glyph in 0..glyphs {
            buffer.unicode.push('a');
            buffer.char_widths.push(4.44);
            if glyph % 8 == 7 {
                buffer.accumulated_width += 8.0 * 4.44;
            }
        }
    }
    assert_eq!(buffer.drop_redrawn_draws(), glyphs);
}

/// `people` drawn at `matrix` and a baseline `y`, then once for each `(dx, dy)` move of the origin, and the
/// number of glyphs that come out.
fn drawn_at_line(matrix: &str, y: f32, moves: &[(f32, f32)]) -> usize {
    let mut stream = format!("BT /F1 10 Tf {matrix} 72 {y} Tm (people) Tj ");
    for (dx, dy) in moves {
        stream.push_str(&format!("/F1 10 Tf {matrix} {} {} Tm (people) Tj ", 72.0 + dx, y + dy));
    }
    stream.push_str("ET");
    glyphs_of(&stream)
}

#[test]
fn should_show_a_word_once_when_a_baseline_on_a_rounding_border_moves_a_fraction_of_a_point() {
    for (y, dy) in [(700.4, 0.3), (700.45, 0.1), (700.55, -0.1), (700.3, 0.5)] {
        assert_eq!(
            drawn_at_line("1 0 0 1", y, &[(0.0, dy)]),
            6,
            "baseline {y}, second draw {dy} pt up"
        );
    }
    assert_eq!(
        drawn_at_line("1 0 0 1", 700.4, &[(0.45, 0.3)]),
        6,
        "baseline 700.4, second draw 0.45 pt right and 0.3 pt up"
    );
}

#[test]
fn should_show_a_word_once_when_three_draws_straddle_a_rounding_border() {
    assert_eq!(drawn_at_line("1 0 0 1", 700.45, &[(0.0, 0.1), (0.3, 0.2)]), 6);
}

#[test]
fn should_show_a_word_once_when_a_stretched_run_on_a_rounding_border_is_drawn_twice() {
    assert_eq!(drawn_at_line("2 0 0 1", 700.4, &[(0.45, 0.3)]), 6);
}

#[test]
fn should_show_a_label_once_when_a_form_draws_it_twice_across_a_rounding_border() {
    let stream = "BT /F1 10 Tf 1 0 0 1 72 700.4 Tm (date) Tj 1 0 0 1 72 700.65 Tm (date) Tj ET";
    assert_eq!(text_of(stream), "date");
}

#[test]
fn should_judge_the_line_by_the_distance_across_it_and_not_by_the_whole_point_it_rounds_to() {
    let twice = |y: f32, dy: f32| drawn_at_line("1 0 0 1", y, &[(0.0, dy)]);
    assert_eq!(
        twice(700.0, 0.6),
        6,
        "0.6 pt across is inside the bar of every glyph, in two whole points"
    );
    assert_eq!(twice(700.5, 1.6), 12, "1.6 pt across is outside the bar of `p` and `o`");
    assert_eq!(twice(700.4, 2.1), 12, "2.1 pt across is outside the cap");
}

//! The ink range of a span: its visible glyphs only, without the `Tc`/`Tw` padding and the spaces the
//! pen advance in `bbox` holds. The shows are the table cells of NIST SP 811 p. 18, set in Times-Roman
//! (space 250, `m` 778, `k` and `g` 500 thousandths of an em) at 10.02 points. ~keep

use super::super::*;
use super::extraction_and_rotation::create_test_font;

const SIZE: f32 = 10.02;
const SPACE: f32 = 0.250;
const M: f32 = 0.778;
const K: f32 = 0.500;
const G: f32 = 0.500;

fn extract(stream: &str) -> Vec<TextSpan> {
    let mut extractor = TextExtractor::new();
    extractor.add_font("F1".to_string(), create_test_font());
    extractor.extract_text_spans(stream.as_bytes()).unwrap()
}

/// The one span that holds `letter`.
fn span_with(spans: &[TextSpan], letter: char) -> &TextSpan {
    let mut holding = spans.iter().filter(|span| span.text.contains(letter));
    let span = holding.next().expect("a span holds the letter");
    assert!(holding.next().is_none(), "one span holds the letter: {spans:?}");
    span
}

fn assert_close(actual: f32, expected: f32, what: &str) {
    assert!((actual - expected).abs() < 1e-3, "{what}: {actual} != {expected}");
}

#[test]
fn should_measure_ink_without_character_spacing_or_leading_space_in_a_tj_show() {
    let spans = extract("BT /F1 1 Tf 4.2769 Tc 10.02 0 0 10.02 338.04 386.34 Tm ( m)Tj ET");
    let span = span_with(&spans, 'm');
    let tc = 4.2769;

    let (start, end) = span.ink_x_range().expect("the show measured its ink");

    let m_origin = 338.04 + (SPACE + tc) * SIZE;
    assert_close(start, m_origin, "ink start");
    assert_close(end, m_origin + M * SIZE, "ink end");
    assert_close(span.bbox.x, 338.04, "bbox x");
    assert_close(span.bbox.width, (SPACE + tc + M + tc) * SIZE, "bbox width");
}

#[test]
fn should_measure_ink_without_word_spacing_or_trailing_space_in_a_tj_show() {
    let spans = extract("BT /F1 1 Tf -0.0114 Tc 3.7794 Tw 10.02 0 0 10.02 343.14 478.32 Tm ( m )Tj ET");
    let span = span_with(&spans, 'm');
    let (tc, tw) = (-0.0114, 3.7794);

    let (start, end) = span.ink_x_range().expect("the show measured its ink");

    let m_origin = 343.14 + (SPACE + tc + tw) * SIZE;
    assert_close(start, m_origin, "ink start");
    assert_close(end, m_origin + M * SIZE, "ink end");
    assert_close(span.bbox.width, ((SPACE + tc + tw) * 2.0 + M + tc) * SIZE, "bbox width");
}

#[test]
fn should_measure_ink_across_a_kerned_tj_array() {
    let spans = extract("BT /F1 1 Tf 0.003 Tc 3.7171 Tw 10.02 0 0 10.02 343.62 466.86 Tm [( kg)6( )]TJ ET");
    let span = span_with(&spans, 'k');
    let (tc, tw) = (0.003, 3.7171);

    let (start, end) = span.ink_x_range().expect("the array measured its ink");

    let k_origin = 343.62 + (SPACE + tc + tw) * SIZE;
    let g_origin = k_origin + (K + tc) * SIZE;
    assert_close(start, k_origin, "ink start");
    assert_close(end, g_origin + G * SIZE, "ink end");
    assert!(
        span.bbox.x + span.bbox.width > end + tw * SIZE,
        "the advance still runs past the ink: {:?}",
        span.bbox
    );
}

/// The count of rooms a run with character spacing `tc` notes for `glyphs`, each a pen and a width.
fn rooms_noted(tc: f32, glyphs: &[(f32, f32)]) -> usize {
    let mut state = crate::content::graphics_state::GraphicsStateStack::new();
    state.current_mut().char_space = tc;
    let mut buffer = TjBuffer::new(state.current(), None, None);
    for &(pen, width) in glyphs {
        buffer.note_ink(pen, width);
    }
    buffer.user_ink_rooms().len()
}

#[test]
fn should_note_a_room_only_where_spaced_glyphs_leave_the_line_free() {
    let apart = [(0.0, 0.5), (1.5, 0.5)];
    assert_eq!(
        rooms_noted(1.0, &apart),
        1,
        "character spacing, and the pen passed the glyph before"
    );
    assert_eq!(
        rooms_noted(1.0, &[(0.0, 0.5), (1.5, 0.5), (3.0, 0.5)]),
        2,
        "one room for each pair"
    );
    assert_eq!(rooms_noted(0.0, &apart), 0, "no character spacing");
    assert_eq!(
        rooms_noted(-0.1, &apart),
        0,
        "character spacing that pulls the glyphs together"
    );
    assert_eq!(
        rooms_noted(1.0, &[(0.0, 0.0), (1.5, 0.5)]),
        0,
        "the glyph before has no width of its own"
    );
    assert_eq!(
        rooms_noted(1.0, &[(0.0, 0.5), (0.3, 0.5)]),
        0,
        "the pen stands on the glyph before"
    );
    assert_eq!(rooms_noted(1.0, &[(0.0, 0.5), (0.5, 0.5)]), 0, "the glyphs touch");
}

#[test]
fn should_drop_the_rooms_of_a_run_that_a_stretched_tm_restates() {
    let mut state = crate::content::graphics_state::GraphicsStateStack::new();
    state.current_mut().char_space = 1.0;
    let mut buffer = TjBuffer::new(state.current(), None, None);
    buffer.note_ink(0.0, 0.5);
    buffer.note_ink(1.5, 0.5);

    buffer.restate_width_under_stretched_tm(2.0, 4.0);
    buffer.note_ink(6.0, 0.5);
    buffer.note_ink(8.0, 0.5);

    assert_eq!(
        buffer.user_ink_rooms(),
        Vec::new(),
        "no room in the old unit, and none after that Tm"
    );
}

#[test]
fn should_note_no_room_after_a_tm_sets_the_pen_back() {
    let mut state = crate::content::graphics_state::GraphicsStateStack::new();
    state.current_mut().char_space = 1.0;
    let rooms_after = |pens: &[f32]| {
        let mut buffer = TjBuffer::new(state.current(), None, None);
        buffer.note_ink(0.0, 0.5);
        buffer.note_ink(1.5, 0.5);
        buffer.add_width(3.0);
        for &pen in pens {
            buffer.extend_to_continuing_tm(pen, 0);
        }
        buffer.note_ink(3.0, 0.5);
        buffer.note_ink(4.5, 0.5);
        buffer.user_ink_rooms().len()
    };

    assert_eq!(rooms_after(&[3.0]), 3, "the pen stays");
    assert_eq!(rooms_after(&[2.99]), 3, "a step back far under the glyph's width");
    assert_eq!(rooms_after(&[1.5]), 1, "one glyph back: only the room before the Tm");
    assert_eq!(rooms_after(&[2.98, 2.96]), 1, "small steps back in a row add up");
}

#[test]
fn should_measure_a_set_back_from_the_tm_after_the_last_glyph() {
    let mut state = crate::content::graphics_state::GraphicsStateStack::new();
    state.current_mut().char_space = 1.0;
    let mut buffer = TjBuffer::new(state.current(), None, None);
    buffer.note_ink(0.0, 0.5);
    buffer.note_ink(1.5, 0.5);
    buffer.add_width(3.0);
    buffer.extend_to_continuing_tm(3.0, 0);
    buffer.note_ink(3.0, 0.5);
    buffer.note_ink(4.5, 0.5);
    buffer.add_width(3.0);

    buffer.extend_to_continuing_tm(4.5, 0);
    buffer.note_ink(4.5, 0.5);
    buffer.note_ink(6.0, 0.5);

    assert_eq!(buffer.user_ink_rooms().len(), 3, "the rooms before the step back only");
}

fn measured(text: &str, x: f32, width: f32, ink: Option<(f32, f32)>) -> TextSpan {
    let mut span = TextSpan {
        text: text.to_string(),
        bbox: crate::geometry::Rect::new(x, 700.0, width, SIZE),
        ..TextSpan::default()
    };
    span.set_ink_x_range(ink);
    span
}

#[test]
fn should_unite_the_ink_of_merged_spans_and_keep_it_across_a_blank_one() {
    use super::super::span_merging::merged_ink_x_range;
    let base = measured("J/", 100.0, 12.0, Some((100.5, 110.0)));
    let unit = measured(" m", 112.0, 20.0, Some((118.0, 125.8)));
    let blank = measured(" ", 132.0, 6.0, None);
    let unmeasured = measured("s", 138.0, 5.0, None);

    assert_eq!(merged_ink_x_range(&base, &unit, false), Some((100.5, 125.8)));
    assert_eq!(merged_ink_x_range(&unit, &blank, false), Some((118.0, 125.8)));
    assert_eq!(merged_ink_x_range(&blank, &unit, true), Some((118.0, 125.8)));
    assert_eq!(merged_ink_x_range(&unit, &unmeasured, false), None);
}

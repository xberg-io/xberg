//! The style runs of a span: where they start, and when a span reports none. ~keep

use super::super::*;
use crate::layout::{TextStyle, TextStyles};

fn red(extractor: &mut TextExtractor<'_>) {
    extractor.state_stack.current_mut().fill_color_rgb = (1.0, 0.0, 0.0);
}

/// A buffer that starts black, then shows "ab", then "cd" in red.
fn buffer_with_a_colour_change(extractor: &mut TextExtractor<'_>) -> TjBuffer {
    let mut buffer = TjBuffer::new(extractor.state_stack.current(), None, None);
    buffer.unicode.push_str("ab");
    red(extractor);
    buffer.note_fill(extractor.state_stack.current());
    buffer.unicode.push_str("cd");
    buffer
}

#[test]
fn a_change_of_fill_inside_a_buffer_starts_a_style_run_at_the_next_character() {
    let mut extractor = TextExtractor::new();
    let buffer = buffer_with_a_colour_change(&mut extractor);

    let styles = buffer.text_styles("abcd", true).expect("the text is the buffer text");
    let runs: Vec<_> = styles.runs().map(|(range, style)| (range, style.color)).collect();
    assert_eq!(runs, vec![(0..2, None), (2..4, Some([255, 0, 0]))]);
}

#[test]
fn a_span_whose_text_was_reordered_reports_no_style_runs() {
    let mut extractor = TextExtractor::new();
    let buffer = buffer_with_a_colour_change(&mut extractor);

    assert!(
        buffer.text_styles("dcba", false).is_none(),
        "reordered text no longer lines up with the runs noted against the drawn characters"
    );

    // A buffer with no change of fill has one run whatever happened to the text. ~keep
    let plain = TextExtractor::new();
    let steady = TjBuffer::new(plain.state_stack.current(), None, None);
    let styles = steady.text_styles("dcba", false).expect("one run covers any text");
    assert_eq!(styles.runs().count(), 1);
}

#[test]
fn a_run_that_starts_past_the_end_of_the_text_reports_no_style_runs() {
    let mut extractor = TextExtractor::new();
    let buffer = buffer_with_a_colour_change(&mut extractor);

    assert!(
        buffer.text_styles("ab", true).is_none(),
        "the red run starts at character 2"
    );
}

#[test]
fn style_runs_that_cover_another_character_count_do_not_join() {
    let mut extractor = TextExtractor::new();
    let buffer = buffer_with_a_colour_change(&mut extractor);
    let mut first = buffer.text_styles("abcd", true).expect("fits");
    let other = TextStyles::new(first.runs().next().expect("a run").1.clone(), 3);
    let before = first.clone();

    assert!(
        !first.append(4, 5, 2, &other),
        "the other side covers 3 characters, not 2"
    );
    assert!(!first.append(3, 4, 3, &other), "these runs cover 4 characters, not 3");
    assert_eq!(first, before, "a refused append changes nothing");
    assert!(first.append(4, 5, 3, &other));
    assert_eq!(first.len(), 8);
}

#[test]
fn style_runs_fit_only_text_with_no_dropped_redraw_and_no_right_to_left_letter() {
    assert!(TjBuffer::styles_fit(0, "plain"));
    assert!(
        !TjBuffer::styles_fit(1, "plain"),
        "a redrawn word was dropped from the text"
    );
    assert!(
        !TjBuffer::styles_fit(0, "\u{05D0}\u{05D1}"),
        "right-to-left text may be put in reading order"
    );
}

const BLACK: Option<[u8; 3]> = None;
const RED: Option<[u8; 3]> = Some([255, 0, 0]);
const BLUE: Option<[u8; 3]> = Some([0, 0, 255]);

fn style(color: Option<[u8; 3]>) -> TextStyle {
    TextStyle { color, font: None }
}

/// Four characters, the last two of them blue.
fn red_then_blue() -> TextStyles {
    let mut styles = TextStyles::new(style(RED), 4);
    styles.restyle(2, style(BLUE));
    styles
}

fn shape(styles: &TextStyles) -> Vec<(std::ops::Range<usize>, Option<[u8; 3]>)> {
    styles.runs().map(|(range, style)| (range, style.color)).collect()
}

#[test]
fn a_run_restyled_at_its_start_is_replaced_and_an_equal_style_starts_no_run() {
    let mut styles = red_then_blue();
    styles.restyle(2, style(BLACK));
    assert_eq!(shape(&styles), [(0..2, RED), (2..4, BLACK)]);
    styles.restyle(3, style(BLACK));
    assert_eq!(shape(&styles), [(0..2, RED), (2..4, BLACK)]);
}

#[test]
fn style_runs_refuse_a_text_that_starts_inside_them() {
    let mut styles = red_then_blue();
    assert!(!styles.append(4, 3, 1, &TextStyles::new(style(BLACK), 1)));
    assert_eq!(styles, red_then_blue(), "a refused append changes nothing");
}

#[test]
fn a_slice_past_the_characters_or_of_none_has_no_runs() {
    let styles = red_then_blue();
    assert_eq!(shape(&styles.slice(1, 4).expect("inside")), [(0..1, RED), (1..3, BLUE)]);
    assert!(styles.slice(1, 5).is_none(), "the runs cover 4 characters");
    assert!(styles.slice(2, 2).is_none(), "an empty range");
}

#[test]
fn a_slice_takes_the_runs_that_overlap_it_from_the_covering_run() {
    let mut styles = TextStyles::new(style(RED), 4);
    styles.restyle(1, style(BLACK));
    styles.restyle(2, style(BLUE));
    assert_eq!(shape(&styles), [(0..1, RED), (1..2, BLACK), (2..4, BLUE)]);
    assert_eq!(
        shape(&styles.slice(0, 4).expect("all three")),
        [(0..1, RED), (1..2, BLACK), (2..4, BLUE)]
    );
    assert_eq!(
        shape(&styles.slice(1, 4).expect("from the middle run")),
        [(0..1, BLACK), (1..3, BLUE)]
    );
    assert_eq!(shape(&styles.slice(2, 4).expect("at the last run")), [(0..2, BLUE)]);
    assert_eq!(shape(&styles.slice(3, 4).expect("inside the last run")), [(0..1, BLUE)]);
}

#[test]
fn characters_put_at_the_start_of_a_run_take_the_style_before_it() {
    let mut styles = red_then_blue();
    assert!(styles.grow(2, 1));
    assert_eq!(shape(&styles), [(0..3, RED), (3..5, BLUE)]);
    assert!(styles.grow(0, 1));
    assert_eq!(shape(&styles), [(0..4, RED), (4..6, BLUE)]);
    let before = styles.clone();
    assert!(!styles.grow(7, 1), "the runs cover 6 characters");
    assert_eq!(styles, before, "a refused insertion changes nothing");
}

#[test]
fn a_font_with_no_name_gives_a_style_no_font() {
    let mut named = style(RED);
    named.set_font("ABCDEF+LiberationSerif");
    assert_eq!(named.font.as_deref(), Some("LiberationSerif"));
    for base_font in ["", crate::fonts::font_dict::UNNAMED_BASE_FONT] {
        named.set_font(base_font);
        assert!(named.font.is_none(), "{base_font:?}");
        named.set_font("LiberationSerif");
    }
}

#[test]
fn a_span_merged_with_one_that_has_no_style_reports_none() {
    let part = |text: &str, x: f32, style: Option<TextStyles>| TextSpan {
        text: text.to_string(),
        bbox: Rect::new(x, 700.0, 20.0, 10.0),
        font_name: "F1".into(),
        font_size: 10.0,
        horizontal_scaling: 100.0,
        style,
        ..TextSpan::default()
    };
    for (first, second) in [(true, false), (false, true), (true, true)] {
        let runs = |present: bool| present.then(red_then_blue);
        let mut extractor = TextExtractor::new();
        extractor.merging_config = SpanMergingConfig::legacy();
        extractor.spans = vec![part("abcd", 100.0, runs(first)), part("efgh", 120.0, runs(second))];
        extractor.merge_adjacent_spans();
        assert_eq!(extractor.spans.len(), 1, "the premise: {:?}", extractor.spans);
        assert_eq!(extractor.spans[0].style.is_some(), first && second);
    }
}

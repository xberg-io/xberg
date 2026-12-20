//! The style runs of a span: where they start, and when a span reports none. ~keep

use super::super::*;
use crate::layout::TextStyles;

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

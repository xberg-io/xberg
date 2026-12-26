//! A positive `Tc` that a `TJ` array takes back between the letters of a word is its word gap (#4623).

use super::super::*;
use super::extraction_and_rotation::create_test_font;

/// The spans of `stream` read as the words of `text` in both modes. Two spans are two words.
fn assert_text(stream: &str, text: &str) {
    for mode in [WordBoundaryMode::Tiebreaker, WordBoundaryMode::Primary] {
        let mut font = create_test_font();
        font.widths = Some(vec![500.0; 95]);
        font.first_char = Some(32);
        font.last_char = Some(126);
        let mut extractor = TextExtractor::with_config(TextExtractionConfig {
            word_boundary_mode: mode,
            ..Default::default()
        });
        extractor.add_font("F1".to_string(), font);
        let spans = extractor.extract_text_spans(stream.as_bytes()).unwrap();
        let words: Vec<&str> = spans.iter().flat_map(|span| span.text.split_whitespace()).collect();
        assert_eq!(words.join(" "), text, "{mode:?}: {stream}");
    }
}

/// `M = 16 components` in An Introduction to Statistical Learning, p. 271.
#[test]
fn should_read_a_word_gap_where_an_offset_does_not_take_the_tracking_back() {
    assert_text(
        "BT 0.3071 Tc /F1 1 Tf 10 0 0 10 72 700 Tm [(=1)301.2(6)-36.1(c)305.4(o)301.2(m)309(-)] TJ ET",
        "=16 com-",
    );
}

/// The chart ticks of the same book, p. 30: some gaps are inside a string, some at an offset.
#[test]
fn should_keep_the_ticks_of_a_chart_axis_apart() {
    assert_text(
        "BT /F1 1 Tf 1.8633 Tc 5 0 0 5 72 700 Tm \
         [(0)-277.7(1)1863.3(02)1863.3(03)1863.4(04)1863.4(05)1863.4(0)] TJ ET",
        "0 10 20 30 40 50",
    );
    assert_text(
        "BT /F1 1 Tf 1.762 Tc 5 0 0 5 72 700 Tm [(02)1762.1(0)278.2(4)1762.1(0)278.4(6)1762.1(0)] TJ ET",
        "0 20 40 60",
    );
}

#[test]
fn should_keep_the_ticks_of_a_turned_chart_axis_apart() {
    assert_text(
        "BT /F1 1 Tf 3.7358 Tc 0 5 -5 0 72 400 Tm \
         [(51)3735.9(0)278.8(1)3735.8(5)278(2)3735.8(0)277.7(2)3735.8(5)] TJ ET",
        "5 10 15 20 25",
    );
}

/// The glyphs keep their places: the inferred space takes its width from the advance before it.
#[test]
fn should_keep_the_pen_where_the_array_puts_it() {
    let mut extractor = TextExtractor::new();
    extractor.add_font("F1".to_string(), create_test_font());
    let stream = "BT /F1 10 Tf 3 Tc 72 700 Td [(a)300(b)-50(c)300(d)300(e)] TJ ET";
    let spans = extractor.extract_text_spans(stream.as_bytes()).unwrap();
    let [span] = spans.as_slice() else {
        panic!("expected one span: {spans:?}");
    };
    assert_eq!(span.text, "ab cde");
    assert_eq!(span.char_widths.len(), 6);
    assert!((span.char_widths[2] - 3.5).abs() < 0.01, "{:?}", span.char_widths);
}

/// A jump to the next column is an offset of its own, so it ends the span and does not become a space.
#[test]
fn should_end_the_span_at_a_column_jump_of_a_tracked_array() {
    let mut extractor = TextExtractor::new();
    extractor.add_font("F1".to_string(), create_test_font());
    let stream = "BT /F1 1 Tf 0.3 Tc 10 0 0 10 72 700 Tm [(a)300(b)300(c)300(d)-20000(e)] TJ ET";
    let spans = extractor.extract_text_spans(stream.as_bytes()).unwrap();
    let texts: Vec<&str> = spans
        .iter()
        .map(|span| span.text.trim())
        .filter(|text| !text.is_empty())
        .collect();
    assert_eq!(texts, ["abcd", "e"]);
}

/// Letter spacing with no offset that takes it back, or with two only, is letter spacing.
#[test]
fn should_keep_a_letter_spaced_word_whole() {
    assert_text("BT /F1 10 Tf 3 Tc 72 700 Td [(Chapter)] TJ ET", "Chapter");
    assert_text("BT /F1 10 Tf 3 Tc 72 700 Td [(Ch)20(ap)-15(ter)] TJ ET", "Chapter");
    assert_text("BT /F1 10 Tf 3 Tc 72 700 Td [(Ch)300(ap)300(ter)] TJ ET", "Chapter");
}

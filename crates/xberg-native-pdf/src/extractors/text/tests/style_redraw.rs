//! The style runs of a span: a word the run drew twice (faux bold) reports runs that fit its text or
//! none, and spans that merge carry their runs along. ~keep

use super::super::*;
use super::extraction_and_rotation::create_test_font;

/// The text of each span and, for each of its style runs, the characters it covers and its colour.
fn styled_spans(stream: &str) -> Vec<(String, Option<Vec<(std::ops::Range<usize>, Option<[u8; 3]>)>>)> {
    let mut extractor = TextExtractor::new();
    extractor.add_font("F1".to_string(), create_test_font());
    extractor.read_styles = true;
    extractor
        .extract_text_spans(stream.as_bytes())
        .unwrap()
        .iter()
        .map(|span| {
            let runs = span
                .style
                .as_ref()
                .map(|styles| styles.runs().map(|(range, style)| (range, style.color)).collect());
            (span.text.clone(), runs)
        })
        .collect()
}

#[test]
fn a_colour_after_a_redrawn_word_starts_its_run_at_the_character_it_colours_or_reports_no_run() {
    // `people` is drawn twice in black, 0.45 pt apart, and `marketing` follows in red.
    let stream = "BT /F1 10 Tf 1 0 0 1 72 700 Tm (people) Tj 1 0 0 1 72.45 700 Tm (people) Tj \
                  1 0 0 rg 1 0 0 1 99.2 700 Tm (marketing) Tj ET";
    let spans = styled_spans(stream);
    assert_eq!(spans.len(), 1, "the redraw and the red word make one span: {spans:?}");
    let (text, runs) = &spans[0];
    assert_eq!(
        text, "peoplemarketing",
        "the second draw of the word is dropped: {spans:?}"
    );
    if let Some(runs) = runs {
        assert_eq!(
            runs,
            &vec![(0..6, None), (6..15, Some([255, 0, 0]))],
            "a style run that is kept starts where `marketing` does"
        );
    }
}

/// Hebrew letters shown by `TJ` and `Tj` are put in reading order, so the characters of a span are not in
/// the order the colour change was noted against. A span reports no style run, or runs that still lie
/// over the letters drawn in their colour: never runs at the wrong letters.
#[test]
fn text_put_in_reading_order_keeps_each_style_run_over_the_letters_it_colours() {
    let black = "\u{05D0}\u{05D1}";
    let red = "\u{05D2}\u{05D3}";
    let logical = format!("{black}{red}");
    let mut reordered = 0;
    for stream in [
        "BT /F1 12 Tf 1 0 0 1 72 700 Tm [(ab)] TJ 1 0 0 rg [(cd)] TJ ET",
        "BT /F1 12 Tf 1 0 0 1 72 700 Tm (ab) Tj 1 0 0 rg [(cd)] TJ ET",
        "BT /F1 12 Tf 1 0 0 1 72 700 Tm [(ab)] TJ 1 0 0 rg (cd) Tj ET",
        "BT /F1 12 Tf 1 0 0 1 72 700 Tm (ab) Tj 1 0 0 rg (cd) Tj ET",
    ] {
        let mut extractor = TextExtractor::new();
        extractor.add_font("F1".to_string(), super::pen_continuation::letters_font('\u{05D0}'));
        extractor.read_styles = true;
        let spans = extractor.extract_text_spans(stream.as_bytes()).unwrap();
        for span in &spans {
            reordered += usize::from(span.text != logical);
            // One buffer holds both `Tj` shows, so the colour change is noted in it, and the
            // text is reversed whole: the noted runs no longer fit and the span reports none.
            if stream.contains("(ab) Tj 1 0 0 rg (cd) Tj") {
                assert_ne!(span.text, logical, "the premise: this stream is put in reading order");
                assert!(span.style.is_none(), "reordered text reports no style run: {spans:?}");
            }
            let Some(style) = &span.style else { continue };
            for (range, run) in style.runs() {
                let letters: Vec<char> = span.text.chars().skip(range.start).take(range.len()).collect();
                let wanted = if run.color.is_some() { red } else { black };
                assert!(
                    letters.iter().all(|letter| wanted.contains(*letter)),
                    "{stream}: the run {range:?} lies over {letters:?}, not the letters drawn in its colour: {spans:?}"
                );
            }
        }
    }
    assert!(reordered > 0, "the premise: some stream was put in reading order");
}

/// A run that ends in a two-letter glyph stays open for the next `TJ`, so the span can hold colour changes
/// noted by `Tj` and be put in reading order when it ends. It reports no style run, or runs over the
/// letters drawn in their colour.
#[test]
fn a_span_carried_into_a_tj_array_keeps_each_style_run_over_the_letters_it_colours_or_reports_none() {
    let stream = "BT /F1 12 Tf 1 0 0 1 72 700 Tm (ab) Tj 1 0 0 rg (c) Tj 0 g (z) Tj [(d)] TJ ET";
    let mut extractor = TextExtractor::new();
    extractor.add_font(
        "F1".to_string(),
        super::pen_continuation::letters_font_with_a_two_letter_glyph('\u{05D0}'),
    );
    extractor.read_styles = true;
    let spans = extractor.extract_text_spans(stream.as_bytes()).unwrap();
    let logical = "\u{05D0}\u{05D1}\u{05D2}\u{05D0}\u{05D1}\u{05D3}";
    assert!(
        spans.iter().any(|span| span.text != logical),
        "the premise: the span is put in reading order: {spans:?}"
    );
    for span in &spans {
        let Some(style) = &span.style else { continue };
        for (range, run) in style.runs() {
            let letters: Vec<char> = span.text.chars().skip(range.start).take(range.len()).collect();
            let red = run.color.is_some();
            assert!(
                letters.iter().all(|letter| (*letter == '\u{05D2}') == red),
                "the run {range:?} lies over {letters:?}, not the letters drawn in its colour: {spans:?}"
            );
        }
    }
}

#[test]
fn spans_that_merge_carry_their_style_runs_along() {
    // `people` in black and `marketing` in red, each in a text object of its own, merge into one span.
    let stream = "BT /F1 10 Tf 1 0 0 1 72 700 Tm (people) Tj ET \
                  BT /F1 10 Tf 1 0 0 rg 1 0 0 1 98.7 700 Tm (marketing) Tj ET";
    let spans = styled_spans(stream);
    assert_eq!(spans.len(), 1, "the two shows make one span: {spans:?}");
    assert_eq!(spans[0].0, "peoplemarketing");
    assert_eq!(
        spans[0].1,
        Some(vec![(0..6, None), (6..15, Some([255, 0, 0]))]),
        "the merged span keeps the colour of each part"
    );
}

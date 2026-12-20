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

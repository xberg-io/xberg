//! Where a colour change starts a style run: at a replacement text, and not past the last character. ~keep

use std::ops::Range;

use super::super::TextExtractor;
use super::extraction_and_rotation::create_test_font;

type ColorRun = (Range<usize>, Option<[u8; 3]>);

#[derive(Debug)]
pub(super) struct StyledSpan {
    pub(super) text: String,
    pub(super) runs: Option<Vec<ColorRun>>,
}

pub(super) fn styled_spans(stream: &str) -> Vec<StyledSpan> {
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
            StyledSpan {
                text: span.text.clone(),
                runs,
            }
        })
        .collect()
}

#[test]
fn a_colour_set_before_a_show_of_no_text_leaves_the_runs_of_the_text_before_it() {
    let spans = styled_spans("BT /F1 12 Tf 1 0 0 1 72 700 Tm (ab) Tj 1 0 0 rg () Tj ET");
    assert_eq!(spans.len(), 1, "{spans:?}");
    assert_eq!(spans[0].text, "ab");
    assert_eq!(spans[0].runs, Some(vec![(0..2, None)]), "{spans:?}");
}

#[test]
fn a_replacement_text_takes_the_colour_set_before_it() {
    let stream =
        "BT /F1 12 Tf 1 0 0 1 72 700 Tm (ab) Tj 1 0 0 rg /Span <</ActualText (xy)>> BDC (cd) Tj EMC (ef) Tj ET";
    let spans = styled_spans(stream);
    assert_eq!(spans.len(), 1, "{spans:?}");
    assert_eq!(spans[0].text, "abxyef");
    assert_eq!(
        spans[0].runs,
        Some(vec![(0..2, None), (2..6, Some([255, 0, 0]))]),
        "the replacement and the text after it are red: {spans:?}"
    );
}

/// Four full inks convert to the same RGB as gray 0, but only gray 0 is the default black, so the change
/// between them starts a run in either order.
#[test]
fn a_change_between_two_blacks_of_different_colour_spaces_starts_a_run() {
    let (default, inks) = (None, Some([0, 0, 0]));
    for (first, second, runs) in [
        ("0 g", "1 1 1 1 k", vec![(0..2, default), (2..4, inks)]),
        ("1 1 1 1 k", "0 g", vec![(0..2, inks), (2..4, default)]),
    ] {
        let spans = styled_spans(&format!(
            "BT /F1 12 Tf 1 0 0 1 72 700 Tm {first} (ab) Tj {second} (cd) Tj ET"
        ));
        assert_eq!(spans.len(), 1, "{spans:?}");
        assert_eq!(spans[0].text, "abcd");
        assert_eq!(spans[0].runs, Some(runs), "{first} then {second}");
    }
}

/// A wide offset in a `TJ` array puts a space in the text. The space takes the fill of the text round it.
#[test]
fn the_space_of_a_wide_offset_keeps_the_run_of_the_text_round_it() {
    let red = Some([255, 0, 0]);
    let spans = styled_spans("BT /F1 12 Tf 1 0 0 1 72 700 Tm 1 0 0 rg [(ab) -400 (cd)] TJ ET");
    let text: String = spans.iter().map(|span| span.text.as_str()).collect();
    assert_eq!(text, "ab cd", "the premise: {spans:?}");
    for span in &spans {
        assert_eq!(span.runs, Some(vec![(0..span.text.chars().count(), red)]), "{spans:?}");
    }
}

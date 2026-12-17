//! A small-capitals run is appended to its initial only when the fold merges the two runs. ~keep

use super::super::*;

/// An initial of several glyphs at the body size and the rest of the word one size step down,
/// the second starting exactly at the first's advance edge.
fn small_caps_runs(initial_mcid: Option<u32>, rest_mcid: Option<u32>) -> Vec<TextSpan> {
    vec![
        TextSpan {
            text: "**B".to_string(),
            bbox: Rect::new(100.0, 700.0, 40.0, 24.0),
            font_name: "F1".into(),
            font_size: 24.0,
            mcid: initial_mcid,
            ..TextSpan::default()
        },
        TextSpan {
            text: "EGINNING".to_string(),
            bbox: Rect::new(140.0, 700.0, 60.0, 19.2),
            font_name: "F1".into(),
            font_size: 19.2,
            mcid: rest_mcid,
            ..TextSpan::default()
        },
    ]
}

fn fold_texts(spans: Vec<TextSpan>) -> Vec<String> {
    let mut extractor = TextExtractor::new();
    extractor.merging_config = SpanMergingConfig::legacy();
    extractor.spans = spans;
    extractor.merge_adjacent_spans();
    extractor.spans.iter().map(|span| span.text.clone()).collect()
}

#[test]
fn test_small_caps_rest_in_another_marked_content_sequence_is_not_appended() {
    let texts = fold_texts(small_caps_runs(Some(1), Some(2)));
    assert_eq!(
        texts,
        ["**B", "EGINNING"],
        "runs in different marked-content sequences stay two spans, each word tail once"
    );
}

#[test]
fn test_small_caps_rest_in_the_same_marked_content_sequence_is_one_span() {
    let texts = fold_texts(small_caps_runs(Some(1), Some(1)));
    assert_eq!(
        texts,
        ["**BEGINNING"],
        "one sequence: the small-capitals run joins its initial"
    );
}

#[test]
fn test_small_caps_runs_without_marked_content_are_one_span() {
    let texts = fold_texts(small_caps_runs(None, None));
    assert_eq!(
        texts,
        ["**BEGINNING"],
        "untagged runs share no sequence and join as before"
    );
}

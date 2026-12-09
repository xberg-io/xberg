//! `WordBoundaryMode::Primary` judges each `TJ` array's own characters and shows its text once, with a
//! space at each word boundary it detects (#3981).

use super::super::*;
use super::extraction_and_rotation::create_test_font;

/// Every glyph is half an em wide, the space a quarter em.
fn test_font() -> FontInfo {
    let mut font = create_test_font();
    font.widths = Some((32..=126).map(|code| if code == 32 { 250.0 } else { 500.0 }).collect());
    font.first_char = Some(32);
    font.last_char = Some(126);
    font
}

/// The page text `stream` reads as under `mode`: its finished spans, joined.
pub(super) fn page_text(mode: WordBoundaryMode, stream: &str) -> String {
    let mut extractor = TextExtractor::with_config(TextExtractionConfig {
        word_boundary_mode: mode,
        ..Default::default()
    });
    extractor.add_font("F1".to_string(), test_font());
    let spans = extractor.extract_text_spans(stream.as_bytes()).unwrap();
    spans.iter().map(|span| span.text.as_str()).collect()
}

fn primary_text(stream: &str) -> String {
    page_text(WordBoundaryMode::Primary, stream)
}

/// The second `TJ` shows its own text, not the first one's again. The arrays abut, so no space joins them,
/// as in the default mode.
#[test]
fn primary_shows_each_tj_array_once() {
    let stream = "BT /F1 12 Tf [(Plain) -250 (offset)] TJ [(gaps) -250 (here)] TJ ET";

    assert_eq!(primary_text(stream), "Plain offsetgaps here");
    assert_eq!(page_text(WordBoundaryMode::Tiebreaker, stream), "Plain offsetgaps here");
}

/// A lead word gap separates the second array from the first.
#[test]
fn primary_reads_a_lead_word_gap_between_arrays() {
    let stream = "BT /F1 12 Tf [(Plain) -250 (offset)] TJ [-250 (gaps) -250 (here)] TJ ET";

    assert_eq!(primary_text(stream), "Plain offset gaps here");
}

/// Word gaps in both arrays of a line split it into four words.
#[test]
fn primary_reads_the_word_gaps_of_each_array() {
    let stream = "BT /F1 10 Tf 72 700 Td [(Ke) -20 (rn) -300 (gap)] TJ [-300 (two) -300 (words)] TJ ET";

    assert_eq!(primary_text(stream), "Kern gap two words");
}

/// A line tracked by `-1 Tc` and split across two arrays: the per-glyph offsets take the pull back and
/// leave no gap, the -400 after `d` leaves a word gap.
#[test]
fn primary_reads_a_tracked_negative_tc_line_split_across_arrays() {
    let stream = "BT /F1 8.5 Tf -1 Tc 72 700 Td [(T) -120 (r) -120 (a) -120 (c) -120 (k)] TJ \
                  [(e) -120 (d) -400 (l) -120 (i) -120 (n) -120 (e)] TJ ET";

    assert_eq!(primary_text(stream), "Tracked line");
}

/// The carried pull of a tracked line takes back the lead of the next array: -400 still leaves a word gap.
#[test]
fn primary_reads_a_lead_word_gap_after_a_tracked_array() {
    let stream = "BT /F1 8.5 Tf -1 Tc 72 700 Td [(T) -120 (r) -120 (a) -120 (c) -120 (k)] TJ \
                  [-400 (n) -120 (e) -120 (w)] TJ ET";

    assert_eq!(primary_text(stream), "Track new");
}

/// A literal space in the first array keeps its place, and the second array is still read.
#[test]
fn primary_reads_the_array_after_one_with_a_space_glyph() {
    let stream = "BT /F1 12 Tf 72 700 Td [(a b)] TJ [(c) -300 (d)] TJ ET";

    assert_eq!(primary_text(stream), "a bc d");
}

/// Two offsets between the same glyphs are one word gap, so they add one space.
#[test]
fn primary_adds_one_space_for_consecutive_offsets_between_two_glyphs() {
    let stream = "BT /F1 10 Tf 20 170 Td [(a) -300 -300 (b)] TJ ET";

    assert_eq!(primary_text(stream), "a b");
}

/// Primary judges a gap between two glyphs the same way whether or not the array has a word gap
/// elsewhere: -130 under `-2 Tc` at 8 pt is a narrower gap than the pull, so it joins in both arrays.
#[test]
fn primary_judges_a_gap_the_same_whatever_else_the_array_holds() {
    let alone = primary_text("BT /F1 8 Tf -2 Tc 72 700 Td [(Tight) -130 (words)] TJ ET");
    let beside_a_word_gap = primary_text("BT /F1 8 Tf -2 Tc 72 700 Td [(Tight) -130 (words) -600 (more)] TJ ET");

    assert_eq!(alone, "Tightwords");
    assert_eq!(beside_a_word_gap, "Tightwords more");
}

/// The text, x and width of each span Primary makes of `stream`, in content-stream order.
fn primary_span_boxes(stream: &str) -> Vec<(String, f32, f32)> {
    let mut extractor = TextExtractor::with_config(TextExtractionConfig {
        word_boundary_mode: WordBoundaryMode::Primary,
        ..Default::default()
    });
    extractor.add_font("F1".to_string(), test_font());
    extractor.extract_spans = true;
    extractor.run_content_stream(stream.as_bytes()).unwrap();
    extractor.flush_tj_span_buffer().unwrap();
    extractor.settle_span_holds();
    let round = |v: f32| (v * 100.0).round() / 100.0;
    extractor
        .spans
        .iter()
        .filter(|span| !span.text.trim().is_empty())
        .map(|span| (span.text.clone(), round(span.bbox.x), round(span.bbox.width)))
        .collect()
}

/// The first of two offsets that make one word gap moves the pen past `a` without widening it.
#[test]
fn primary_word_gap_of_several_offsets_does_not_widen_the_glyph_before_it() {
    let boxes = primary_span_boxes("BT /F1 10 Tf 20 170 Td [(a) -300 -300 (b)] TJ ET");

    assert_eq!(boxes, [("a".to_string(), 20.0, 5.0), ("b".to_string(), 31.0, 5.0)]);
}

/// A word gap after an e-mail address or a URL still ends it: pattern protection does not join the
/// next word on.
#[test]
fn primary_reads_the_word_gap_after_an_email_or_url() {
    for (stream, text) in [
        ("BT /F1 10 Tf [(a@b.com) -1000 (Next)] TJ ET", "a@b.com Next"),
        ("BT /F1 10 Tf [(http://x.io) -1000 (Next)] TJ ET", "http://x.io Next"),
        ("BT /F1 10 Tf [(Mail a@b.com) -1000 (Next)] TJ ET", "Mail a@b.com Next"),
    ] {
        assert_eq!(primary_text(stream), text, "{stream}");
    }
}

/// A kern inside an e-mail address keeps it whole: -60 is past the detector's threshold, and only
/// pattern protection keeps it from splitting the address.
#[test]
fn primary_keeps_a_kerned_email_whole() {
    assert_eq!(primary_text("BT /F1 10 Tf [(a@b) -60 (.com)] TJ ET"), "a@b.com");
}

/// A period after the word that follows `x@y` makes no e-mail address of it, so the gap still splits.
#[test]
fn primary_reads_a_gap_after_an_at_sign_whatever_follows_later() {
    for stream in [
        "BT /F1 10 Tf [(x@y) -60 (z)] TJ ET",
        "BT /F1 10 Tf [(x@y) -60 (z ends.)] TJ ET",
    ] {
        assert!(
            primary_text(stream).starts_with("x@y z"),
            "{stream}: {}",
            primary_text(stream)
        );
    }
}

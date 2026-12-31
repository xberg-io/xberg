use super::tally::FoldTally;
use super::tally::{COUNTED_CHARS, READ_CHARS};
use super::*;

const LETTERS: usize = 5000;

/// Abutting one-letter spans on one line, 5 pt wide, each with a 4 pt glyph width.
fn letters(letter: &str, count: usize) -> Vec<TextSpan> {
    (0..count)
        .map(|index| TextSpan {
            text: letter.to_string(),
            bbox: Rect::new(5.0 * index as f32, 700.0, 5.0, 10.0),
            font_size: 10.0,
            sequence: index,
            char_widths: vec![4.0],
            ..TextSpan::default()
        })
        .collect()
}

/// The merged spans and the number of characters counted to merge them.
fn merge(spans: Vec<TextSpan>) -> (Vec<TextSpan>, usize) {
    let mut extractor = TextExtractor::new();
    extractor.spans = spans;
    COUNTED_CHARS.with(|total| total.set(0));
    extractor.merge_adjacent_spans();
    (extractor.spans, COUNTED_CHARS.with(std::cell::Cell::get))
}

#[test]
fn span_fold_carries_only_the_measured_terminal_digits_of_its_appended_source() {
    fn source(text: &str, x: f32, sequence: usize) -> TextSpan {
        let count = text.chars().count();
        let mut span = TextSpan {
            text: text.into(),
            bbox: Rect::new(x, 700.0, count as f32 * 4.0, 8.0),
            font_size: 8.0,
            char_widths: vec![4.0; count],
            mcid_scope: Some(crate::structure::McidScope::Page(0)),
            sequence,
            ..TextSpan::default()
        };
        span.set_ink_and_glyph_widths(Some((x, x + count as f32 * 4.0)), vec![4.0; count]);
        span.set_terminal_digit_base_font("Measured-Font");
        span
    }
    let initial = source("03 ", 100.0, 0);
    let appended = source("17", 112.0, 1);
    let (merged, _) = merge(vec![initial.clone(), appended.clone()]);
    assert_eq!(merged.len(), 1);
    assert_eq!(merged[0].text, "03 17");
    assert!(merged[0].glyph_widths().is_none());
    assert!(merged[0].terminal_digit_pair().is_some());
    assert!(merged[0].terminal_digit_spacing().is_none());

    let mut without_widths = appended;
    without_widths.set_ink_x_range(Some((112.0, 120.0)));
    let (merged, _) = merge(vec![initial, without_widths]);
    assert_eq!(merged.len(), 1);
    assert!(merged[0].terminal_digit_pair().is_none());
}

/// Bounds the calls to `counted_chars` only: a scan of the growing span that goes around it is not
/// seen here. ~keep
#[test]
fn should_total_the_characters_of_each_span_once_through_the_tally() {
    let (spans, counted) = merge(letters("a", LETTERS));

    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].text, "a".repeat(LETTERS));
    assert_eq!(spans[0].char_widths.len(), LETTERS);
    assert!(
        counted <= 3 * LETTERS,
        "{counted} characters counted for {LETTERS} spans"
    );
}

#[test]
fn should_keep_each_arabic_glyph_at_its_own_origin() {
    let (spans, _) = merge(letters("\u{0627}", 6));

    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].text, "\u{0627}".repeat(6));
    assert_eq!(spans[0].char_widths, vec![5.0, 5.0, 5.0, 5.0, 5.0, 4.0]);
}

#[test]
fn should_keep_arabic_origins_over_a_long_run() {
    let (spans, counted) = merge(letters("\u{0627}", LETTERS));
    let mut widths = vec![5.0; LETTERS - 1];
    widths.push(4.0);

    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].char_widths, widths);
    assert!(
        counted <= 3 * LETTERS,
        "{counted} characters counted for {LETTERS} spans"
    );
}

/// [`merge`], optionally over spans of an OCR text layer, with the number of characters read for the
/// facts about the growing span. A scan that goes around `read_chars` is not seen here. ~keep
fn merge_counting_reads(spans: Vec<TextSpan>, ocr_layer: bool) -> (Vec<TextSpan>, usize) {
    let mut extractor = TextExtractor::new();
    if ocr_layer {
        extractor.ocr_layer_spans = spans.iter().map(SpanKey::of).collect();
    }
    extractor.spans = spans;
    READ_CHARS.with(|total| total.set(0));
    extractor.merge_adjacent_spans();
    (extractor.spans, READ_CHARS.with(std::cell::Cell::get))
}

#[test]
fn should_read_each_one_glyph_ocr_layer_string_a_bounded_number_of_times() {
    let (spans, read) = merge_counting_reads(letters("a", LETTERS), true);

    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].text, "a".repeat(LETTERS));
    assert!(read <= 3 * LETTERS, "{read} characters read for {LETTERS} spans");
}

#[test]
fn should_read_each_whitespace_span_a_bounded_number_of_times() {
    let (spans, read) = merge_counting_reads(letters(" ", LETTERS), false);

    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].text, " ".repeat(LETTERS));
    assert!(read <= 3 * LETTERS, "{read} characters read for {LETTERS} spans");
}

#[test]
fn should_keep_the_facts_of_the_last_word_as_text_is_appended() {
    let mut tally = FoldTally::default();
    let mut facts = Vec::new();
    for text in ["  ", "a", "@", "bc", " d", "e/", "f g ", "h"] {
        tally.append(text);
        facts.push((tally.has_ink, tally.tail_word_chars, tally.tail_is_address));
    }

    assert_eq!(
        facts,
        [
            (false, 0, false),
            (true, 1, false),
            (true, 1, true),
            (true, 2, true),
            (true, 1, false),
            (true, 2, true),
            (true, 0, false),
            (true, 1, false),
        ]
    );
}

#[test]
fn unmarked_logical_rtl_spans_merge_normally_on_a_page_with_a_marked_scope() {
    fn merged(with_marked_scope: bool) -> Vec<TextSpan> {
        let mut extractor = TextExtractor::new();
        extractor.spans = ["שלום", "עולם"]
            .into_iter()
            .enumerate()
            .map(|(index, text)| TextSpan {
                text: text.to_string(),
                bbox: Rect::new(100.0 + index as f32 * 24.0, 700.0, 20.0, 10.0),
                font_size: 10.0,
                sequence: index,
                rtl_draw_logical: true,
                ..Default::default()
            })
            .collect();
        if with_marked_scope {
            // A separate marked run must not change this unmarked pair's folding.
            extractor.reversed_chars_sequences.insert(99, 99);
        }
        extractor.merge_adjacent_spans();
        extractor.spans
    }
    let control = merged(false);
    let marked = merged(true);
    assert_eq!(control.len(), 1);
    assert_eq!(marked.len(), control.len());
    assert_eq!(marked[0].text, control[0].text);
}

#[test]
fn arabic_spacing_uses_the_last_source_scope_after_an_unmarked_prefix() {
    fn fold(scopes: &[(usize, usize)]) -> String {
        let mut extractor = TextExtractor::new();
        extractor.spans = [0.0, 5.0, 14.0, 19.0]
            .into_iter()
            .enumerate()
            .map(|(sequence, x)| TextSpan {
                text: "ا".to_string(),
                bbox: Rect::new(x, 700.0, 5.0, 10.0),
                font_size: 10.0,
                sequence,
                char_widths: vec![5.0],
                ..Default::default()
            })
            .collect();
        extractor.reversed_chars_sequences.extend(scopes.iter().copied());
        extractor.merge_adjacent_spans();
        extractor
            .spans
            .iter()
            .map(|span| span.text.as_str())
            .collect::<String>()
    }
    let one_scope = fold(&[(1, 1), (2, 1), (3, 1)]);
    assert_eq!(one_scope, "اااا");
    let separate_scopes = fold(&[(1, 1), (2, 2), (3, 2)]);
    assert_ne!(separate_scopes, one_scope);
}

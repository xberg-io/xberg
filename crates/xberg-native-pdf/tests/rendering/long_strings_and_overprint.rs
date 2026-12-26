use crate::common;

use common::build_and_extract_page0;

const LONG: usize = 40_000;

#[test]
fn a_tj_string_past_32767_bytes_is_read_whole() {
    let content = format!("BT /Helvetica 1 Tf 10 100 Td ({}) Tj ET", "a".repeat(LONG));
    let text = build_and_extract_page0(&content);
    assert_eq!(text.matches('a').count(), LONG);
}

#[test]
fn a_tj_array_string_past_32767_bytes_is_read_whole() {
    let content = format!("BT /Helvetica 1 Tf 10 100 Td [({}) -10 (z)] TJ ET", "a".repeat(LONG));
    let text = build_and_extract_page0(&content);
    assert_eq!(text.matches('a').count(), LONG);
    assert_eq!(text.matches('z').count(), 1);
    assert!(
        text.trim_end().ends_with('z'),
        "the element after the long string follows it"
    );
}

/// Splitting a longer tracked string into words takes quadratic time.
#[test]
fn a_widely_tracked_string_past_32767_bytes_stays_one_word() {
    let content = format!(
        "BT /Helvetica 1 Tf 3 Tc 10 100 Td [({})] TJ ET",
        "ABCD".repeat(LONG / 4)
    );
    let text = build_and_extract_page0(&content);
    assert_eq!(text.split_whitespace().collect::<Vec<_>>(), ["ABCD".repeat(LONG / 4)]);
}

#[test]
fn the_same_word_on_two_lines_of_small_text_is_kept_twice() {
    let text =
        build_and_extract_page0("BT /Helvetica 1 Tf 1 0 0 1 100 101.5 Tm (Label) Tj 1 0 0 1 100 100 Tm (Label) Tj ET");
    assert_eq!(text.matches("Label").count(), 2, "{text:?}");
}

/// Both copies round to one point of `y` but lie further apart than half the text size.
#[test]
fn a_word_repeated_just_past_half_its_size_is_kept_twice() {
    let text =
        build_and_extract_page0("BT /Helvetica 1 Tf 1 0 0 1 100 100.4 Tm (Label) Tj 1 0 0 1 100 99.6 Tm (Label) Tj ET");
    assert_eq!(text.matches("Label").count(), 2, "{text:?}");
}

/// The two upright lines keep the page's reading frame upright.
#[test]
fn a_word_drawn_in_two_directions_from_one_origin_is_kept_twice() {
    let text = build_and_extract_page0(
        "BT /Helvetica 1 Tf 1 0 0 1 100 700 Tm (first) Tj 1 0 0 1 100 650 Tm (second) Tj \
         1 0 0 1 200 200 Tm (Label) Tj -1 0 0 -1 200 200 Tm (Label) Tj ET",
    );
    assert_eq!(text.matches("Label").count(), 2, "{text:?}");
}

/// An overprint a fraction of a point away is still one word.
#[test]
fn an_overprinted_word_is_read_once() {
    let text = build_and_extract_page0(
        "BT /Helvetica 12 Tf 1 0 0 1 100 100 Tm (Label) Tj 1 0 0 1 100.3 100.2 Tm (Label) Tj ET",
    );
    assert_eq!(text.matches("Label").count(), 1, "{text:?}");
}

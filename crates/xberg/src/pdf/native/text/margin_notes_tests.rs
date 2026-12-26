use super::*;
use xberg_native_pdf::geometry::Rect;

#[path = "margin_notes_tests/note_detection.rs"]
mod note_detection;

#[path = "margin_notes_tests/placement.rs"]
mod placement;

#[path = "margin_notes_tests/paragraph.rs"]
mod paragraph;

fn span(text: &str, x: f32, y: f32, width: f32, font_size: f32) -> TextSpan {
    TextSpan {
        text: text.to_string(),
        bbox: Rect {
            x,
            y,
            width,
            height: font_size,
        },
        font_size,
        ..TextSpan::default()
    }
}

const BODY_LINE: &str = "running prose of the body paragraph with many words on every line";

/// A heading, then a seven-line body paragraph whose second to fourth lines have a
/// three-line 8pt note beside them in the left margin, then the next paragraph. Spans 1-7
/// are the body lines, 8-10 the note lines, 11 the next paragraph.
fn page() -> Vec<TextSpan> {
    page_with_pitch(13.0)
}

/// [`page`] with the body set on `pitch` point baselines.
fn page_with_pitch(pitch: f32) -> Vec<TextSpan> {
    let first = 670.0;
    let mut spans = vec![span("Section heading", 138.0, first + 30.0, 200.0, 16.0)];
    for row in 0..7 {
        spans.push(span(
            &format!("Body {row} {BODY_LINE}"),
            138.0,
            first - row as f32 * pitch,
            380.0,
            10.0,
        ));
    }
    for row in 0..3 {
        spans.push(span(
            &format!("Note line {row}"),
            40.0,
            first - pitch - row as f32 * 9.6,
            88.0,
            8.0,
        ));
    }
    spans.push(span(
        &format!("Next {BODY_LINE}"),
        138.0,
        first - 6.0 * pitch - 2.5 * pitch,
        380.0,
        10.0,
    ));
    spans
}

/// Run the pass and check it returns a permutation of the order it was given.
fn gather(spans: &[TextSpan], order: &mut Vec<usize>) {
    let mut before = order.clone();
    gather_interleaved_margin_notes(spans, 595.0, order);
    let mut after = order.clone();
    before.sort_unstable();
    after.sort_unstable();
    assert_eq!(after, before, "the pass must only reorder spans");
}

/// The body read top to bottom with the note's lines between its second, third and fourth.
const INTERLEAVED: [usize; 12] = [0, 1, 2, 8, 3, 9, 4, 10, 5, 6, 7, 11];

fn texts(spans: &[TextSpan], order: &[usize]) -> Vec<String> {
    order.iter().map(|&index| spans[index].text.clone()).collect()
}

/// A heading, ten body lines with nothing but an indent or a short line to set the first
/// three apart from the last seven (`classify_region` calls no fewer than six lines prose),
/// a three-line note beside the sixth to eighth, then the next paragraph. Spans 1-10 are the
/// body lines, 11-13 the note lines, 14 the next paragraph; the order interleaves the note.
fn page_with_two_paragraphs() -> (Vec<TextSpan>, Vec<usize>) {
    let mut spans = vec![span("Section heading", 138.0, 700.0, 200.0, 16.0)];
    for row in 0..10 {
        spans.push(span(
            &format!("Body {row} {BODY_LINE}"),
            138.0,
            670.0 - row as f32 * 13.0,
            380.0,
            10.0,
        ));
    }
    for row in 0..3 {
        spans.push(span(
            &format!("Note line {row}"),
            40.0,
            605.0 - row as f32 * 9.6,
            88.0,
            8.0,
        ));
    }
    spans.push(span(&format!("Next {BODY_LINE}"), 138.0, 520.5, 380.0, 10.0));
    (spans, vec![0, 1, 2, 3, 4, 5, 6, 11, 7, 12, 8, 13, 9, 10, 14])
}

/// The order [`page_with_two_paragraphs`] gives once the note is gathered before the
/// paragraph of its last seven lines.
const NOTE_BEFORE_THE_SECOND_PARAGRAPH: [usize; 15] = [0, 1, 2, 3, 11, 12, 13, 4, 5, 6, 7, 8, 9, 10, 14];

/// [`page_with_two_paragraphs`]'s order with the note gathered before the first body line,
/// as when nothing sets the first three lines apart.
const NOTE_BEFORE_THE_FIRST_PARAGRAPH: [usize; 15] = [0, 11, 12, 13, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 14];

/// A heading, a ten-line paragraph, a three-line 8pt note for each `(x, width, top line's y)`,
/// then the next paragraph. Spans 1-10 are the body lines, 11-13 the first note, 14-16 the
/// second, and the last span the next paragraph.
fn paragraph_with_notes(notes: &[(f32, f32, f32)]) -> Vec<TextSpan> {
    let mut spans = vec![span("Section heading", 138.0, 700.0, 200.0, 16.0)];
    for row in 0..10 {
        spans.push(span(
            &format!("Body {row} {BODY_LINE}"),
            138.0,
            670.0 - row as f32 * 13.0,
            380.0,
            10.0,
        ));
    }
    for &(x, width, first) in notes {
        for row in 0..3 {
            spans.push(span(
                &format!("Note {first} line {row}"),
                x,
                first - row as f32 * 9.6,
                width,
                8.0,
            ));
        }
    }
    spans.push(span(&format!("Next {BODY_LINE}"), 138.0, 520.5, 380.0, 10.0));
    spans
}

/// [`paragraph_with_notes`] with two notes, beside body lines 2-4 and 7-9, read line by line.
const TWO_NOTES_INTERLEAVED: [usize; 18] = [0, 1, 2, 11, 3, 12, 4, 13, 5, 6, 7, 14, 8, 15, 9, 16, 10, 17];

/// [`TWO_NOTES_INTERLEAVED`] with both notes gathered before the paragraph, top note first.
const TWO_NOTES_BEFORE_THE_PARAGRAPH: [usize; 18] = [0, 11, 12, 13, 14, 15, 16, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 17];

/// Two columns of seven lines, the right one set `offset` points lower than the left, read
/// column by column, with a three-line note in the right margin beside the right column's
/// second to fourth lines. Spans 0-6 are the left column, 7-13 the right, 14-16 the note.
fn two_columns_with_a_right_note(offset: f32) -> (Vec<TextSpan>, Vec<usize>) {
    let mut spans = Vec::new();
    for (x, top) in [(57.0, 670.0), (307.0, 670.0 - offset)] {
        for row in 0..7 {
            spans.push(span(
                &format!("Column {x} line {row} {BODY_LINE}"),
                x,
                top - row as f32 * 13.0,
                230.0,
                10.0,
            ));
        }
    }
    for row in 0..3 {
        spans.push(span(
            &format!("Note line {row}"),
            545.0,
            657.0 - offset - row as f32 * 9.6,
            45.0,
            8.0,
        ));
    }
    let order = (0..9).chain([14, 9, 15, 10, 16]).chain(11..14).collect();
    (spans, order)
}

/// Run the pass over every rotation of `order` and its reverse, and check it moves nothing but
/// the note `blocks`, each given top to bottom: every other span keeps its order, and each
/// block either keeps its place among them or ends up as one run, top to bottom.
fn assert_every_order_moves_only_whole_blocks(spans: &[TextSpan], order: &[usize], blocks: &[&[usize]]) {
    for shift in 0..order.len() {
        let mut rotated = order.to_vec();
        rotated.rotate_left(shift);
        for _ in 0..2 {
            let before = rotated.clone();
            gather(spans, &mut rotated);
            assert_moves_only_whole_blocks(&before, &rotated, blocks);
            rotated.reverse();
        }
    }
}

fn assert_moves_only_whole_blocks(before: &[usize], after: &[usize], blocks: &[&[usize]]) {
    let in_a_block = |index: usize| blocks.iter().any(|block| block.contains(&index));
    let view = |order: &[usize], block: &[usize]| -> Vec<usize> {
        order
            .iter()
            .copied()
            .filter(|&index| !in_a_block(index) || block.contains(&index))
            .collect()
    };
    assert_eq!(
        view(before, &[]),
        view(after, &[]),
        "only note blocks may move: {before:?} -> {after:?}"
    );
    for block in blocks {
        let slots: Vec<usize> = block
            .iter()
            .map(|index| after.iter().position(|slot| slot == index).expect("a permutation"))
            .collect();
        let one_run_top_to_bottom = slots.windows(2).all(|pair| pair[1] == pair[0] + 1);
        assert!(
            one_run_top_to_bottom || view(before, block) == view(after, block),
            "block {block:?} must stay put or move as one run: {before:?} -> {after:?}"
        );
    }
}

/// The page of [`notes_in_both_margins_go_with_their_own_columns`] and its interleaved order.
fn two_columns_with_notes_in_both_margins() -> (Vec<TextSpan>, Vec<usize>) {
    let mut spans = Vec::new();
    for x in [57.0, 307.0] {
        for row in 0..7 {
            spans.push(span(
                &format!("Column {x} line {row} {BODY_LINE}"),
                x,
                670.0 - row as f32 * 13.0,
                230.0,
                10.0,
            ));
        }
    }
    for (x, width) in [(10.0, 40.0), (545.0, 45.0)] {
        for row in 0..3 {
            spans.push(span(
                &format!("Note {x} line {row}"),
                x,
                657.0 - row as f32 * 9.6,
                width,
                8.0,
            ));
        }
    }
    let order = vec![0, 1, 14, 2, 15, 3, 16, 4, 5, 6, 7, 8, 17, 9, 18, 10, 19, 11, 12, 13];
    (spans, order)
}

/// A paragraph of `lines` body lines with a two-line note beside every fourth, read top to
/// bottom. Returns the page, that order and the order with every note gathered before the
/// paragraph.
fn page_of_many_notes(lines: usize) -> (Vec<TextSpan>, Vec<usize>, Vec<usize>) {
    let baseline = |row: usize| (lines - row) as f32 * 13.0;
    let mut spans: Vec<TextSpan> = (0..lines)
        .map(|row| span(BODY_LINE, 138.0, baseline(row), 380.0, 10.0))
        .collect();
    for row in (0..lines).step_by(4) {
        for (line, drop) in [0.0, 9.6].into_iter().enumerate() {
            spans.push(span(
                &format!("Note line {line}"),
                40.0,
                baseline(row) - drop,
                88.0,
                8.0,
            ));
        }
    }
    let mut order: Vec<usize> = (0..spans.len()).collect();
    order.sort_by(|&a, &b| spans[b].bbox.y.total_cmp(&spans[a].bbox.y));
    let gathered = (lines..spans.len()).chain(0..lines).collect();
    (spans, order, gathered)
}

/// [`page_of_many_notes`] with a span as tall as the page at each of `tall_sizes`, read last.
fn page_of_many_notes_with_tall_spans(lines: usize, tall_sizes: &[f32]) -> (Vec<TextSpan>, Vec<usize>, Vec<usize>) {
    let (mut spans, mut order, mut gathered) = page_of_many_notes(lines);
    for &size in tall_sizes {
        let mut tall = span(BODY_LINE, 138.0, 0.0, 380.0, size);
        tall.bbox.height = 13.0 * lines as f32 + 20.0;
        order.push(spans.len());
        gathered.push(spans.len());
        spans.push(tall);
    }
    (spans, order, gathered)
}

fn spans_probed_gathering(lines: usize, tall_sizes: &[f32]) -> usize {
    let (spans, mut order, gathered) = page_of_many_notes_with_tall_spans(lines, tall_sizes);
    SPANS_PROBED.with(|probed| probed.set(0));
    gather(&spans, &mut order);
    assert_eq!(order, gathered);
    SPANS_PROBED.with(std::cell::Cell::get)
}

#[test]
fn should_gather_margin_notes_within_a_linear_count_of_probed_spans() {
    let small = spans_probed_gathering(1_000, &[]);
    let large = spans_probed_gathering(10_000, &[]);

    assert!(small > 0);
    assert!(
        large <= 11 * small,
        "{small} spans probed for 1,000 lines, {large} for 10,000"
    );
}

#[test]
fn should_gather_notes_beside_page_tall_spans_within_a_linear_count_of_probed_spans() {
    // One tall span set in the body's size and one in the notes'.
    let small = spans_probed_gathering(1_000, &[10.0, 8.0]);
    let large = spans_probed_gathering(10_000, &[10.0, 8.0]);

    assert!(small > 0);
    assert!(
        large <= 11 * small,
        "probed {small} spans for 1,000 lines, {large} for 10,000"
    );
}

/// `count` columns of two lettered lines each, set 20 points apart on the same two baselines.
fn columns_on_shared_baselines(count: usize) -> Vec<TextSpan> {
    (0..count)
        .flat_map(|column| {
            let x = 30.0 * column as f32;
            [span("a", x, 100.0, 10.0, 8.0), span("b", x, 90.0, 10.0, 8.0)]
        })
        .collect()
}

fn spans_probed_joining(count: usize) -> usize {
    let spans = columns_on_shared_baselines(count);
    let notes: Vec<usize> = (0..spans.len()).collect();
    SPANS_PROBED.with(|probed| probed.set(0));
    let columns = note_columns(&spans, &notes);
    assert_eq!(columns, vec![notes]);
    SPANS_PROBED.with(std::cell::Cell::get)
}

#[test]
fn should_join_many_columns_within_a_linear_count_of_probed_spans() {
    // Each of the other columns costs its two baselines and then its two spans.
    assert_eq!(spans_probed_joining(1_000), 4 * 999);
    assert_eq!(spans_probed_joining(10_000), 4 * 9_999);
}

#[test]
fn should_keep_a_marker_column_apart_once_the_join_steps_are_spent() {
    // Two note blocks of two lines each, with a marker tabbed off each block's first line.
    let spans = vec![
        span("1", 20.0, 100.0, 4.0, 8.0),
        span("First note", 40.0, 100.0, 80.0, 8.0),
        span("runs on", 40.0, 90.4, 80.0, 8.0),
        span("2", 20.0, 60.0, 4.0, 8.0),
        span("Second note", 40.0, 60.0, 80.0, 8.0),
        span("runs on", 40.0, 50.4, 80.0, 8.0),
    ];
    let notes: Vec<usize> = (0..spans.len()).collect();

    assert_eq!(
        note_columns_within(&spans, &notes, MAX_COLUMN_JOIN_STEPS),
        vec![vec![0, 1, 2, 3, 4, 5]]
    );
    assert_eq!(
        note_columns_within(&spans, &notes, 0),
        vec![vec![0, 3], vec![1, 2, 4, 5]]
    );
}

#[test]
fn should_find_the_first_later_extent_that_shares_width() {
    let extents: Vec<(f32, f32)> = (0..200)
        .map(|at| {
            let left = ((at * 37) % 101) as f32;
            (left, left + 1.0 + ((at * 13) % 7) as f32)
        })
        .collect();
    let expected: Vec<Option<usize>> = extents
        .iter()
        .enumerate()
        .map(|(at, &(left, right))| {
            (at + 1..extents.len()).find(|&below| extents[below].0 < right && extents[below].1 > left)
        })
        .collect();

    assert_eq!(next_sharing_width(&extents), expected);
}

#[test]
fn extents_that_only_touch_share_no_width() {
    assert_eq!(
        next_sharing_width(&[(0.0, 10.0), (10.0, 20.0), (5.0, 15.0)]),
        vec![Some(2), Some(2), None]
    );
}

#[test]
fn of_two_sizes_setting_equally_many_characters_the_one_first_seen_later_is_the_body_size() {
    let ten = span("abcde", 0.0, 100.0, 50.0, 10.0);
    let twelve = span("abcde", 0.0, 80.0, 50.0, 12.0);

    assert_eq!(body_font_size(&[ten.clone(), twelve.clone()]), Some(12.0));
    assert_eq!(body_font_size(&[twelve.clone(), ten.clone()]), Some(10.0));
    // Ten is read last here, but twelve was still first seen after it.
    let split_ten = [
        span("abc", 0.0, 100.0, 30.0, 10.0),
        twelve,
        span("de", 0.0, 60.0, 20.0, 10.0),
    ];
    assert_eq!(body_font_size(&split_ten), Some(12.0));
}

#[test]
fn body_size_is_picked_out_of_thousands_of_sizes() {
    let mut spans: Vec<TextSpan> = (0..5_000)
        .map(|at| span("ab", 0.0, at as f32, 10.0, 1.0 + at as f32 * 0.5))
        .collect();
    spans.push(span("c", 0.0, 0.0, 10.0, 1.0 + 1_234.0 * 0.5));

    assert_eq!(body_font_size(&spans), Some(618.0));
}

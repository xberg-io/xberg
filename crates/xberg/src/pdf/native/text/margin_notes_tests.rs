use super::*;
use xberg_native_pdf::geometry::Rect;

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

#[test]
fn interleaved_note_moves_before_the_paragraph_it_sits_beside() {
    let spans = page();
    let mut order = INTERLEAVED.to_vec();
    gather(&spans, &mut order);
    assert_eq!(order, [0, 8, 9, 10, 1, 2, 3, 4, 5, 6, 7, 11]);
    assert_eq!(
        texts(&spans, &order[1..4]),
        ["Note line 0", "Note line 1", "Note line 2"]
    );
}

#[test]
fn note_already_read_as_one_block_stays_where_it_is() {
    let spans = page();
    let mut order = vec![8, 9, 10, 0, 1, 2, 3, 4, 5, 6, 7, 11];
    gather(&spans, &mut order);
    assert_eq!(order, [8, 9, 10, 0, 1, 2, 3, 4, 5, 6, 7, 11]);
}

#[test]
fn body_size_text_outside_the_measure_is_not_a_note() {
    let mut spans = page();
    for span in &mut spans[8..11] {
        span.font_size = 10.0;
    }
    let mut order = INTERLEAVED.to_vec();
    gather(&spans, &mut order);
    assert_eq!(order, INTERLEAVED);
}

#[test]
fn note_beside_no_body_line_stays_where_it_is() {
    let mut spans = page();
    spans[2].text = "27".to_string();
    spans[2].bbox.width = 12.0;
    let mut order = INTERLEAVED.to_vec();
    gather(&spans, &mut order);
    assert_eq!(order, INTERLEAVED);
}

#[test]
fn note_beside_form_lines_stays_where_it_is() {
    let mut spans = page();
    for (row, span) in spans[1..8].iter_mut().enumerate() {
        span.text = format!("{} Amount from line {row}", 20 + row);
    }
    let mut order = INTERLEAVED.to_vec();
    gather(&spans, &mut order);
    assert_eq!(order, INTERLEAVED);
}

#[test]
fn note_beside_lines_with_tab_stops_stays_where_it_is() {
    let mut spans = page();
    for row in 0..7 {
        spans.push(span("Box 1", 540.0, 670.0 - row as f32 * 13.0, 30.0, 10.0));
    }
    let before = vec![0, 1, 12, 2, 13, 8, 3, 14, 9, 4, 15, 10, 5, 16, 6, 17, 7, 18, 11];
    let mut order = before.clone();
    gather(&spans, &mut order);
    assert_eq!(order, before);
}

#[test]
fn note_beside_loosely_leaded_body_moves_before_its_paragraph() {
    let spans = page_with_pitch(18.0);
    let mut order = INTERLEAVED.to_vec();
    gather(&spans, &mut order);
    assert_eq!(order, [0, 8, 9, 10, 1, 2, 3, 4, 5, 6, 7, 11]);
}

/// Two columns of seven lines, read column by column, with a three-line note in the right
/// margin beside the right column's second to fourth lines. Spans 0-6 are the left
/// column, 7-13 the right, 14-16 the note.
#[test]
fn right_margin_note_goes_with_the_right_column_of_a_two_column_body() {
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
    for row in 0..3 {
        spans.push(span(
            &format!("Note line {row}"),
            545.0,
            657.0 - row as f32 * 9.6,
            45.0,
            8.0,
        ));
    }
    let mut order: Vec<usize> = (0..9).chain([14, 9, 15, 10, 16]).chain(11..14).collect();
    gather(&spans, &mut order);
    let expected: Vec<usize> = (0..7).chain(14..17).chain(7..14).collect();
    assert_eq!(order, expected);
}

#[test]
fn every_order_of_the_page_moves_only_whole_blocks() {
    assert_every_order_moves_only_whole_blocks(&page(), &INTERLEAVED, &[&[8, 9, 10]]);
}

#[test]
fn rotated_text_in_the_margin_is_not_a_note() {
    let mut spans = page();
    for span in &mut spans[8..11] {
        span.rotation_degrees = 90.0;
    }
    let mut order = INTERLEAVED.to_vec();
    gather(&spans, &mut order);
    assert_eq!(order, INTERLEAVED);
}

#[test]
fn raised_footnote_marker_inside_a_body_line_keeps_the_paragraph_whole() {
    let mut spans = page();
    spans.push(span("1", 300.0, 673.0, 4.0, 7.0));
    let mut order = vec![0, 1, 12, 2, 8, 3, 9, 4, 10, 5, 6, 7, 11];
    gather(&spans, &mut order);
    assert_eq!(order, [0, 8, 9, 10, 1, 12, 2, 3, 4, 5, 6, 7, 11]);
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

#[test]
fn indented_first_line_starts_the_paragraph_the_note_goes_before() {
    let (mut spans, mut order) = page_with_two_paragraphs();
    spans[4].bbox.x = 150.0;
    spans[4].bbox.width = 368.0;
    gather(&spans, &mut order);
    assert_eq!(order, NOTE_BEFORE_THE_SECOND_PARAGRAPH);
}

#[test]
fn short_last_line_ends_the_paragraph_above_the_one_the_note_goes_before() {
    let (mut spans, mut order) = page_with_two_paragraphs();
    spans[3].bbox.width = 200.0;
    gather(&spans, &mut order);
    assert_eq!(order, NOTE_BEFORE_THE_SECOND_PARAGRAPH);
}

/// Two columns read column by column, the left one with no text beside the three-line
/// note in the left margin. Spans 0-3 are the left column, 4-10 the right, 11-13 the note.
#[test]
fn left_margin_note_beside_a_gap_in_the_left_column_stays_where_it_is() {
    let mut spans = Vec::new();
    for row in [0, 4, 5, 6] {
        spans.push(span(
            &format!("Left line {row} {BODY_LINE}"),
            57.0,
            670.0 - row as f32 * 13.0,
            230.0,
            10.0,
        ));
    }
    for row in 0..7 {
        spans.push(span(
            &format!("Right line {row} {BODY_LINE}"),
            307.0,
            670.0 - row as f32 * 13.0,
            230.0,
            10.0,
        ));
    }
    for row in 0..3 {
        spans.push(span(
            &format!("Note line {row}"),
            10.0,
            657.0 - row as f32 * 9.6,
            40.0,
            8.0,
        ));
    }
    let before: Vec<usize> = [0, 11, 1, 12, 2, 13, 3].into_iter().chain(4..11).collect();
    let mut order = before.clone();
    gather(&spans, &mut order);
    assert_eq!(order, before);
}

#[test]
fn note_with_text_between_it_and_the_body_stays_where_it_is() {
    let mut spans = page();
    for span in &mut spans[8..11] {
        span.bbox.width = 60.0;
    }
    spans.push(span("§", 112.0, 657.0, 8.0, 12.0));
    let mut order: Vec<usize> = INTERLEAVED.into_iter().chain([12]).collect();
    let before = order.clone();
    gather(&spans, &mut order);
    assert_eq!(order, before);
}

#[test]
fn caption_running_into_the_measure_is_not_a_note() {
    let mut spans = page();
    spans.push(span("of the figure", 130.0, spans[10].bbox.y, 60.0, 8.0));
    let mut order = vec![0, 1, 2, 8, 3, 9, 4, 10, 12, 5, 6, 7, 11];
    let before = order.clone();
    gather(&spans, &mut order);
    assert_eq!(order, before);
}

/// A narrow column whose lines reach the body's minimum width only on every third line, so
/// two pitch steps 39pt long are all there is to measure the leading from, with a note narrow
/// enough for that 150pt measure.
#[test]
fn note_beside_too_few_body_lines_to_measure_their_leading_stays_where_it_is() {
    let mut spans = vec![span("Section heading", 138.0, 700.0, 200.0, 16.0)];
    for row in 0..7 {
        let width = if row % 3 == 0 { 150.0 } else { 140.0 };
        spans.push(span(
            &format!("Body {row} {BODY_LINE}"),
            138.0,
            670.0 - row as f32 * 13.0,
            width,
            10.0,
        ));
    }
    for row in 0..3 {
        spans.push(span(
            &format!("Note line {row}"),
            68.0,
            631.0 - row as f32 * 9.6,
            60.0,
            8.0,
        ));
    }
    spans.push(span(&format!("Next {BODY_LINE}"), 138.0, 559.5, 140.0, 10.0));
    let before = vec![0, 1, 2, 3, 4, 8, 5, 9, 6, 10, 7, 11];
    let mut order = before.clone();
    gather(&spans, &mut order);
    assert_eq!(order, before);
}

#[test]
fn note_line_of_digits_alone_stays_in_its_block() {
    let mut spans = page();
    spans[9].text = "2024".to_string();
    let mut order = INTERLEAVED.to_vec();
    gather(&spans, &mut order);
    assert_eq!(order, [0, 8, 9, 10, 1, 2, 3, 4, 5, 6, 7, 11]);
}

/// [`page`] with a 300pt measure and a note `width` wide ending 10pt left of it.
fn page_with_note_width(width: f32) -> Vec<TextSpan> {
    let mut spans = page();
    for index in (1..8).chain([11]) {
        spans[index].bbox.x = 250.0;
        spans[index].bbox.width = 300.0;
    }
    for span in &mut spans[8..11] {
        span.bbox.x = 240.0 - width;
        span.bbox.width = width;
    }
    spans
}

#[test]
fn note_block_just_under_half_the_measure_moves() {
    let spans = page_with_note_width(149.0);
    let mut order = INTERLEAVED.to_vec();
    gather(&spans, &mut order);
    assert_eq!(order, [0, 8, 9, 10, 1, 2, 3, 4, 5, 6, 7, 11]);
}

#[test]
fn block_wider_than_half_the_measure_stays_where_it_is() {
    let spans = page_with_note_width(151.0);
    let mut order = INTERLEAVED.to_vec();
    gather(&spans, &mut order);
    assert_eq!(order, INTERLEAVED);
}

/// [`page_with_two_paragraphs`]'s order with the note gathered before the first body line,
/// as when nothing sets the first three lines apart.
const NOTE_BEFORE_THE_FIRST_PARAGRAPH: [usize; 15] = [0, 11, 12, 13, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 14];

/// A two-column band of five lines a side, read left column then right, one pitch above a
/// seven-line full-width paragraph with a three-line note beside its second to fourth lines.
/// Spans 0-4 are the band's left column, 5-9 its right, 10-16 the paragraph, 17-19 the note.
#[test]
fn paragraph_walk_stops_at_the_right_column_of_a_band_above_it() {
    let mut spans = Vec::new();
    for x in [57.0, 307.0] {
        for row in 0..5 {
            spans.push(span(
                &format!("Band {x} line {row} {BODY_LINE}"),
                x,
                700.0 - row as f32 * 13.0,
                230.0,
                10.0,
            ));
        }
    }
    for row in 0..7 {
        spans.push(span(
            &format!("Body {row} {BODY_LINE}"),
            57.0,
            635.0 - row as f32 * 13.0,
            480.0,
            10.0,
        ));
    }
    for row in 0..3 {
        spans.push(span(
            &format!("Note line {row}"),
            10.0,
            622.0 - row as f32 * 9.6,
            40.0,
            8.0,
        ));
    }
    let mut order: Vec<usize> = (0..12).chain([17, 12, 18, 13, 19]).chain(14..17).collect();
    gather(&spans, &mut order);
    let expected: Vec<usize> = (0..10).chain(17..20).chain(10..17).collect();
    assert_eq!(order, expected);
}

/// A heading, a ten-line paragraph with a three-line note beside its second to fourth lines
/// and another beside its seventh to ninth, then the next paragraph. Spans 1-10 are the body
/// lines, 11-13 the first note, 14-16 the second, 17 the next paragraph.
#[test]
fn two_notes_beside_one_paragraph_go_before_it_in_reading_order() {
    let spans = paragraph_with_notes(&[(40.0, 88.0, 657.0), (40.0, 88.0, 592.0)]);
    let mut order = TWO_NOTES_INTERLEAVED.to_vec();
    gather(&spans, &mut order);
    assert_eq!(order, TWO_NOTES_BEFORE_THE_PARAGRAPH);
}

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

#[test]
fn notes_in_opposite_margins_go_before_their_paragraph_top_note_first() {
    let spans = paragraph_with_notes(&[(525.0, 45.0, 657.0), (40.0, 88.0, 592.0)]);
    let mut order = TWO_NOTES_INTERLEAVED.to_vec();
    gather(&spans, &mut order);
    assert_eq!(order, TWO_NOTES_BEFORE_THE_PARAGRAPH);
}

/// A one-line note (span 15) beside body line 2 and a three-line one beside lines 4-6.
#[test]
fn one_line_note_does_not_end_the_paragraph_of_a_block_below_it() {
    let mut spans = paragraph_with_notes(&[(40.0, 88.0, 631.0)]);
    spans.push(span("Aside", 40.0, 657.0, 88.0, 8.0));
    let mut order = vec![0, 1, 2, 15, 3, 4, 11, 5, 12, 6, 13, 7, 8, 9, 10, 14];
    gather(&spans, &mut order);
    assert_eq!(order, [0, 11, 12, 13, 1, 2, 15, 3, 4, 5, 6, 7, 8, 9, 10, 14]);
}

#[test]
fn note_read_as_one_run_inside_its_paragraph_moves_before_it() {
    let spans = page();
    let mut order = vec![0, 1, 2, 3, 8, 9, 10, 4, 5, 6, 7, 11];
    gather(&spans, &mut order);
    assert_eq!(order, [0, 8, 9, 10, 1, 2, 3, 4, 5, 6, 7, 11]);
}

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

#[test]
fn right_margin_note_moves_when_the_columns_baselines_are_offset() {
    let (spans, mut order) = two_columns_with_a_right_note(5.0);
    gather(&spans, &mut order);
    let expected: Vec<usize> = (0..7).chain(14..17).chain(7..14).collect();
    assert_eq!(order, expected);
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

#[test]
fn every_order_of_the_pages_with_two_notes_moves_only_whole_blocks() {
    let two_blocks: &[&[usize]] = &[&[11, 12, 13], &[14, 15, 16]];
    let one_side = paragraph_with_notes(&[(40.0, 88.0, 657.0), (40.0, 88.0, 592.0)]);
    assert_every_order_moves_only_whole_blocks(&one_side, &TWO_NOTES_INTERLEAVED, two_blocks);
    let both_sides = paragraph_with_notes(&[(525.0, 45.0, 657.0), (40.0, 88.0, 592.0)]);
    assert_every_order_moves_only_whole_blocks(&both_sides, &TWO_NOTES_INTERLEAVED, two_blocks);
    let (columns, order) = two_columns_with_notes_in_both_margins();
    assert_every_order_moves_only_whole_blocks(&columns, &order, &[&[14, 15, 16], &[17, 18, 19]]);
}

#[test]
fn note_read_as_one_run_right_after_its_paragraph_stays_where_it_is() {
    let spans = page();
    let before: Vec<usize> = (0..12).collect();
    let mut order = before.clone();
    gather(&spans, &mut order);
    assert_eq!(order, before);
}

/// A body-size table on 20pt rows above two paragraphs on 12pt leading 18pt apart, with a
/// three-line note beside the second paragraph's second to fourth lines. Spans 0-29 are the
/// table's cells, two a row, 30-35 the first paragraph, 36-42 the second, 43-45 the note.
#[test]
fn table_rows_do_not_widen_the_leading_a_paragraph_space_is_measured_against() {
    let mut spans = Vec::new();
    for row in 0..15 {
        let y = 750.0 - row as f32 * 20.0;
        spans.push(span(&format!("Cell {row} a"), 138.0, y, 100.0, 10.0));
        spans.push(span(&format!("Cell {row} b"), 400.0, y, 118.0, 10.0));
    }
    for (top, lines) in [(450.0, 6), (372.0, 7)] {
        for row in 0..lines {
            spans.push(span(
                &format!("Body {top} {row} {BODY_LINE}"),
                138.0,
                top - row as f32 * 12.0,
                380.0,
                10.0,
            ));
        }
    }
    for row in 0..3 {
        spans.push(span(
            &format!("Note line {row}"),
            40.0,
            360.0 - row as f32 * 9.6,
            88.0,
            8.0,
        ));
    }
    let mut order: Vec<usize> = (0..38).chain([43, 38, 44, 39, 45]).chain(40..43).collect();
    gather(&spans, &mut order);
    let expected: Vec<usize> = (0..36).chain(43..46).chain(36..43).collect();
    assert_eq!(order, expected);
}

/// [`page`] with a 60pt note and a column of 8pt line numbers (spans 12-18) set between it
/// and the body, one beside each body line, read after its line.
#[test]
fn line_numbers_beside_the_body_do_not_join_a_note_block() {
    let mut spans = page();
    for span in &mut spans[8..11] {
        span.bbox.width = 60.0;
    }
    for row in 0..7 {
        spans.push(span(
            &format!("{}", row + 1),
            110.0,
            670.0 - row as f32 * 13.0,
            10.0,
            8.0,
        ));
    }
    let before = vec![0, 1, 12, 2, 13, 8, 3, 14, 9, 4, 15, 10, 5, 16, 6, 17, 7, 18, 11];
    let mut order = before.clone();
    gather(&spans, &mut order);
    assert_eq!(order, before);
}

/// Two columns of seven lines read column by column, each with a three-line note in its
/// outer margin beside its second to fourth lines. Spans 0-6 are the left column, 7-13 the
/// right, 14-16 the left note, 17-19 the right note.
#[test]
fn notes_in_both_margins_go_with_their_own_columns() {
    let (spans, mut order) = two_columns_with_notes_in_both_margins();
    gather(&spans, &mut order);
    let expected: Vec<usize> = (14..17).chain(0..7).chain(17..20).chain(7..14).collect();
    assert_eq!(order, expected);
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

/// A one-line note set in two spans that the order splits around a body line: a single
/// span is never interleaved, so the line needs two to be one the pass could move.
#[test]
fn single_line_note_stays_where_it_is() {
    let mut spans = page();
    for (row, span) in spans[9..11].iter_mut().enumerate() {
        span.bbox.y = 100.0 - row as f32 * 13.0;
        span.font_size = 10.0;
    }
    spans[8].bbox.width = 40.0;
    spans.push(span("continued", 84.0, 657.0, 44.0, 8.0));
    let before = vec![0, 1, 2, 8, 3, 12, 4, 5, 6, 7, 11, 9, 10];
    let mut order = before.clone();
    gather(&spans, &mut order);
    assert_eq!(order, before);
}

/// [`page`] with the note `gap` points left of the body.
fn page_with_note_gap(gap: f32) -> Vec<TextSpan> {
    let mut spans = page();
    for span in &mut spans[8..11] {
        span.bbox.x = 138.0 - gap - 88.0;
    }
    spans
}

#[test]
fn note_just_inside_the_gutter_limit_moves() {
    let spans = page_with_note_gap(39.0);
    let mut order = INTERLEAVED.to_vec();
    gather(&spans, &mut order);
    assert_eq!(order, [0, 8, 9, 10, 1, 2, 3, 4, 5, 6, 7, 11]);
}

#[test]
fn note_just_past_the_gutter_limit_stays_where_it_is() {
    let spans = page_with_note_gap(41.0);
    let mut order = INTERLEAVED.to_vec();
    gather(&spans, &mut order);
    assert_eq!(order, INTERLEAVED);
}

/// [`page_with_two_paragraphs`] with the fourth body line indented `indent` points.
fn page_with_indent(indent: f32) -> (Vec<TextSpan>, Vec<usize>) {
    let (mut spans, order) = page_with_two_paragraphs();
    spans[4].bbox.x += indent;
    spans[4].bbox.width -= indent;
    (spans, order)
}

#[test]
fn indent_under_half_an_em_continues_the_paragraph() {
    let (spans, mut order) = page_with_indent(4.0);
    gather(&spans, &mut order);
    assert_eq!(order, NOTE_BEFORE_THE_FIRST_PARAGRAPH);
}

#[test]
fn indent_over_half_an_em_starts_a_paragraph() {
    let (spans, mut order) = page_with_indent(6.0);
    gather(&spans, &mut order);
    assert_eq!(order, NOTE_BEFORE_THE_SECOND_PARAGRAPH);
}

/// [`page_with_two_paragraphs`] with the third body line ending `fraction` of a line short.
fn page_with_short_third_line(fraction: f32) -> (Vec<TextSpan>, Vec<usize>) {
    let (mut spans, order) = page_with_two_paragraphs();
    spans[3].bbox.width -= 380.0 * fraction;
    (spans, order)
}

#[test]
fn line_ending_slightly_short_continues_the_paragraph() {
    let (spans, mut order) = page_with_short_third_line(0.15);
    gather(&spans, &mut order);
    assert_eq!(order, NOTE_BEFORE_THE_FIRST_PARAGRAPH);
}

#[test]
fn line_ending_a_quarter_short_ends_the_paragraph() {
    let (spans, mut order) = page_with_short_third_line(0.25);
    gather(&spans, &mut order);
    assert_eq!(order, NOTE_BEFORE_THE_SECOND_PARAGRAPH);
}

/// [`page_with_two_paragraphs`] with the last seven body lines, the note and the next
/// paragraph `extra` points further down.
fn page_with_space_above_the_fourth_line(extra: f32) -> (Vec<TextSpan>, Vec<usize>) {
    let (mut spans, order) = page_with_two_paragraphs();
    for span in &mut spans[4..] {
        span.bbox.y -= extra;
    }
    (spans, order)
}

#[test]
fn step_just_under_the_paragraph_limit_continues_the_paragraph() {
    let (spans, mut order) = page_with_space_above_the_fourth_line(3.0);
    gather(&spans, &mut order);
    assert_eq!(order, NOTE_BEFORE_THE_FIRST_PARAGRAPH);
}

#[test]
fn step_just_over_the_paragraph_limit_starts_a_paragraph() {
    let (spans, mut order) = page_with_space_above_the_fourth_line(4.0);
    gather(&spans, &mut order);
    assert_eq!(order, NOTE_BEFORE_THE_SECOND_PARAGRAPH);
}

/// [`page`] with the note set at `font_size`.
fn page_with_note_size(font_size: f32) -> Vec<TextSpan> {
    let mut spans = page();
    for span in &mut spans[8..11] {
        span.font_size = font_size;
        span.bbox.height = font_size;
    }
    spans
}

#[test]
fn note_just_under_the_size_limit_moves() {
    let spans = page_with_note_size(9.4);
    let mut order = INTERLEAVED.to_vec();
    gather(&spans, &mut order);
    assert_eq!(order, [0, 8, 9, 10, 1, 2, 3, 4, 5, 6, 7, 11]);
}

#[test]
fn note_just_over_the_size_limit_stays_where_it_is() {
    let spans = page_with_note_size(9.6);
    let mut order = INTERLEAVED.to_vec();
    gather(&spans, &mut order);
    assert_eq!(order, INTERLEAVED);
}

/// A body line set in two spans, the first with an undefined left edge that sorts nearest
/// the note, the second covering the line: the undefined gutter must not pass the limit.
#[test]
fn body_span_with_an_undefined_edge_does_not_anchor_a_note() {
    let mut spans = page();
    spans[2].bbox.x = -f32::NAN;
    spans.push(span("the rest of the line", 138.0, 657.0, 380.0, 10.0));
    let before = vec![0, 1, 12, 2, 8, 3, 9, 4, 10, 5, 6, 7, 11];
    let mut order = before.clone();
    gather(&spans, &mut order);
    assert_eq!(order, before);
}

#[test]
fn note_beside_a_six_line_paragraph_moves() {
    let (mut spans, mut order) = page_with_two_paragraphs();
    spans[5].bbox.x = 150.0;
    spans[5].bbox.width = 368.0;
    gather(&spans, &mut order);
    assert_eq!(order, [0, 1, 2, 3, 4, 11, 12, 13, 5, 6, 7, 8, 9, 10, 14]);
}

#[test]
fn note_beside_a_paragraph_of_under_six_lines_stays_where_it_is() {
    let (mut spans, mut order) = page_with_two_paragraphs();
    spans[6].bbox.x = 150.0;
    spans[6].bbox.width = 368.0;
    let before = order.clone();
    gather(&spans, &mut order);
    assert_eq!(order, before);
}

/// [`page`] with the note set 16pt in and a one-letter marker (span 12) tabbed off before its
/// first line.
#[test]
fn marker_tabbed_off_a_note_moves_with_it() {
    let mut spans = page();
    for span in &mut spans[8..11] {
        span.bbox.x = 56.0;
        span.bbox.width = 72.0;
    }
    spans.push(span("a", 40.0, 657.0, 6.0, 8.0));
    let mut order = vec![0, 1, 2, 12, 8, 3, 9, 4, 10, 5, 6, 7, 11];
    gather(&spans, &mut order);
    assert_eq!(order, [0, 12, 8, 9, 10, 1, 2, 3, 4, 5, 6, 7, 11]);
}

/// A two-line justified note set as word spans whose gaps line up: spans 8 and 10 its first
/// line, 9 and 12 its second.
#[test]
fn justified_note_with_aligned_word_gaps_moves_whole() {
    let mut spans = page();
    for index in [8, 9] {
        spans[index].bbox.width = 40.0;
    }
    spans[10].bbox = Rect {
        x: 96.0,
        y: 657.0,
        width: 32.0,
        height: 8.0,
    };
    spans.push(span("words", 96.0, 647.4, 32.0, 8.0));
    let mut order = vec![0, 1, 2, 8, 10, 3, 9, 12, 4, 5, 6, 7, 11];
    gather(&spans, &mut order);
    assert_eq!(order, [0, 8, 10, 9, 12, 1, 2, 3, 4, 5, 6, 7, 11]);
}

/// [`line_numbers_beside_the_body_do_not_join_a_note_block`] set on a grid: the note's lines sit
/// on the line numbers' baselines and both are tall enough for their lines to chain.
#[test]
fn line_numbers_on_the_note_baselines_stay_where_they_are() {
    let mut spans = page();
    for (row, span) in spans[8..11].iter_mut().enumerate() {
        span.bbox.y = 657.0 - row as f32 * 13.0;
        span.bbox.width = 60.0;
        span.bbox.height = 9.0;
        span.font_size = 8.5;
    }
    for row in 0..7 {
        let mut number = span(&format!("{}", row + 1), 110.0, 670.0 - row as f32 * 13.0, 10.0, 8.5);
        number.bbox.height = 9.0;
        spans.push(number);
    }
    let before = vec![0, 1, 12, 2, 13, 8, 3, 14, 9, 4, 15, 10, 5, 16, 6, 17, 7, 18, 11];
    let mut order = before.clone();
    gather(&spans, &mut order);
    assert_eq!(order, before);
}

#[test]
fn digit_marker_tabbed_off_a_note_moves_with_it() {
    let mut spans = page();
    for span in &mut spans[8..11] {
        span.bbox.x = 56.0;
        span.bbox.width = 72.0;
    }
    spans.push(span("1", 40.0, 657.0, 6.0, 8.0));
    let mut order = vec![0, 1, 2, 12, 8, 3, 9, 4, 10, 5, 6, 7, 11];
    gather(&spans, &mut order);
    assert_eq!(order, [0, 12, 8, 9, 10, 1, 2, 3, 4, 5, 6, 7, 11]);
}

/// Two stacked notes beside one paragraph, each with its number (spans 18 and 19) tabbed off its
/// first line.
#[test]
fn numbered_sidenotes_keep_their_numbers() {
    let mut spans = paragraph_with_notes(&[(56.0, 72.0, 657.0), (56.0, 72.0, 592.0)]);
    spans.push(span("1", 40.0, 657.0, 6.0, 8.0));
    spans.push(span("2", 40.0, 592.0, 6.0, 8.0));
    let mut order = vec![0, 1, 2, 18, 11, 3, 12, 4, 13, 5, 6, 7, 19, 14, 8, 15, 9, 16, 10, 17];
    gather(&spans, &mut order);
    assert_eq!(
        order,
        [0, 18, 11, 12, 13, 19, 14, 15, 16, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 17]
    );
}

/// A note whose three lines chain, with a line number (spans 12-14) on each of its baselines.
#[test]
fn line_numbers_on_each_note_line_stay_where_they_are() {
    let mut spans = page();
    for (row, span) in spans[8..11].iter_mut().enumerate() {
        span.bbox.y = 657.0 - row as f32 * 13.0;
        span.bbox.width = 60.0;
        span.bbox.height = 9.0;
        span.font_size = 8.5;
    }
    for row in 0..3 {
        let mut number = span(&format!("{}", row + 2), 110.0, 657.0 - row as f32 * 13.0, 10.0, 8.5);
        number.bbox.height = 9.0;
        spans.push(number);
    }
    let before = vec![0, 1, 2, 12, 8, 3, 13, 9, 4, 14, 10, 5, 6, 7, 11];
    let mut order = before.clone();
    gather(&spans, &mut order);
    assert_eq!(order, before);
}

/// The GH#1742 shape: a table set in the left margin whose last column (spans 8-10, 53pt wide
/// beside the body) is a column of its own, kept from joining its row labels (spans 13-15) by
/// an introductory line above the labels (span 12) and a page number below the column (span
/// 16). The column's cells share every baseline with the labels: they are table cells, not a
/// note.
#[test]
fn table_column_in_the_margin_is_not_a_note() {
    let mut spans = page();
    for span in &mut spans[8..11] {
        span.bbox.x = 75.0;
        span.bbox.width = 53.0;
    }
    spans.push(span("an introductory line", 10.0, 700.0, 55.0, 8.0));
    for y in [657.0, 647.4, 637.8] {
        spans.push(span("row label", 10.0, y, 40.0, 8.0));
    }
    spans.push(span("6", 75.0, 100.0, 5.0, 8.0));
    let before = vec![0, 12, 1, 2, 13, 8, 3, 14, 9, 4, 15, 10, 5, 6, 7, 11, 16];
    let mut order = before.clone();
    gather(&spans, &mut order);
    assert_eq!(order, before);
}

/// [`page`] on a 13pt grid with a column of line numbers (spans 12-18) set in the margin left of
/// the note, one on each body baseline. The numbers are not lettered text: a note whose every
/// line sits level with one is still a note, not a table column.
#[test]
fn note_level_with_line_numbers_in_its_margin_moves() {
    let mut spans = page();
    for (row, span) in spans[8..11].iter_mut().enumerate() {
        span.bbox.y = 657.0 - row as f32 * 13.0;
        span.bbox.width = 60.0;
        span.bbox.height = 9.0;
        span.font_size = 8.5;
    }
    for row in 0..7 {
        let mut number = span(&format!("{}", row + 1), 10.0, 670.0 - row as f32 * 13.0, 10.0, 8.5);
        number.bbox.height = 9.0;
        spans.push(number);
    }
    let mut order = vec![0, 12, 1, 13, 8, 2, 14, 9, 3, 15, 10, 4, 16, 5, 17, 6, 18, 7, 11];
    gather(&spans, &mut order);
    assert_eq!(
        order,
        [0, 12, 8, 9, 10, 1, 13, 2, 14, 3, 15, 4, 16, 5, 17, 6, 18, 7, 11]
    );
}

/// A four-line note (spans 8-10 and 12) on a 13pt grid with a label in the margin left of it
/// level with each of its first two lines (spans 13 and 14), kept from joining the note by a
/// third label above it (span 15). Half its lines level with margin text is not yet a table
/// column.
#[test]
fn note_with_half_its_lines_level_with_margin_text_moves() {
    let mut spans = page();
    for (row, span) in spans[8..11].iter_mut().enumerate() {
        span.bbox.y = 657.0 - row as f32 * 13.0;
        span.bbox.width = 60.0;
        span.bbox.height = 9.0;
        span.font_size = 8.5;
    }
    let mut fourth = span("Note line 3", 40.0, 618.0, 60.0, 8.5);
    fourth.bbox.height = 9.0;
    spans.push(fourth);
    for y in [657.0, 644.0, 700.0] {
        let mut label = span("label", 10.0, y, 20.0, 8.5);
        label.bbox.height = 9.0;
        spans.push(label);
    }
    let mut order = vec![0, 15, 1, 13, 8, 2, 14, 9, 3, 10, 4, 12, 5, 6, 7, 11];
    gather(&spans, &mut order);
    assert_eq!(order, [0, 15, 8, 9, 10, 12, 1, 13, 2, 14, 3, 4, 5, 6, 7, 11]);
}

/// [`page`] with the note's second line set as a word run and a number run (span 12) a word
/// space apart, read apart from each other. A control: it passes without the tab-stop bounds too.
#[test]
fn number_run_on_a_note_line_moves_with_its_note() {
    let mut spans = page();
    spans[9].text = "See Schedule".to_string();
    spans[9].bbox.width = 50.0;
    spans.push(span("2024", 92.0, 647.4, 20.0, 8.0));
    let mut order = vec![0, 1, 2, 8, 3, 9, 4, 10, 5, 12, 6, 7, 11];
    gather(&spans, &mut order);
    assert_eq!(order, [0, 8, 9, 12, 10, 1, 2, 3, 4, 5, 6, 7, 11]);
}

/// [`paragraph_with_notes`] with a note in each margin beside the same body lines, the right
/// one 22pt off the body: the gap to it is no tab stop of the paragraph. A control: it passes
/// without the tab-stop bounds too.
#[test]
fn notes_beside_the_same_lines_in_both_margins_go_before_their_paragraph() {
    let spans = paragraph_with_notes(&[(40.0, 88.0, 657.0), (540.0, 45.0, 657.0)]);
    let mut order = vec![0, 1, 2, 11, 14, 3, 12, 15, 4, 13, 16, 5, 6, 7, 8, 9, 10, 17];
    gather(&spans, &mut order);
    assert_eq!(order, TWO_NOTES_BEFORE_THE_PARAGRAPH);
}

/// [`page`] with the heading 3pt above the paragraph's first line. A control: it passes without
/// the tab-stop bounds too.
#[test]
fn heading_just_above_the_paragraph_stays_before_the_note() {
    let mut spans = page();
    spans[0].bbox.y = 683.0;
    let mut order = INTERLEAVED.to_vec();
    gather(&spans, &mut order);
    assert_eq!(order, [0, 8, 9, 10, 1, 2, 3, 4, 5, 6, 7, 11]);
}

/// [`two_columns_with_a_right_note`] with the left column raised so its last line shares a
/// baseline with the right column's first.
#[test]
fn right_margin_note_goes_before_its_column_when_the_column_above_ends_on_its_first_baseline() {
    let (mut spans, mut order) = two_columns_with_a_right_note(0.0);
    for span in &mut spans[0..7] {
        span.bbox.y += 78.0;
    }
    gather(&spans, &mut order);
    let expected: Vec<usize> = (0..7).chain(14..17).chain(7..14).collect();
    assert_eq!(order, expected);
}

/// [`page`] with the note's first body line set with an 8pt run (span 13) far inside it on the
/// note's baseline: text of the note's size inside the measure that does not continue the note.
#[test]
fn note_sized_run_inside_a_body_line_does_not_hold_the_note_back() {
    let mut spans = page();
    spans[2].bbox.width = 150.0;
    spans.push(span("Body 1 rest of the line", 332.0, 657.0, 186.0, 10.0));
    spans.push(span("SMALL CAPS", 290.0, 657.0, 40.0, 8.0));
    let mut order = vec![0, 1, 2, 13, 12, 8, 3, 9, 4, 10, 5, 6, 7, 11];
    gather(&spans, &mut order);
    assert_eq!(order, [0, 8, 9, 10, 1, 2, 13, 12, 3, 4, 5, 6, 7, 11]);
}

/// [`page`] with a box (span 12) tabbed off the paragraph's first line, read after it.
#[test]
fn box_tabbed_off_the_first_body_line_keeps_the_note_where_it_is() {
    let mut spans = page();
    spans.push(span("Box 1", 540.0, 670.0, 30.0, 10.0));
    let before = vec![0, 1, 12, 2, 8, 3, 9, 4, 10, 5, 6, 7, 11];
    let mut order = before.clone();
    gather(&spans, &mut order);
    assert_eq!(order, before);
}

/// [`page`] with the note 6pt off the body and an 8pt run (span 12) on the note's first baseline
/// starting `gap` points right of the note's first line, over the first body line beside it.
fn page_with_run_off_the_note(gap: f32) -> (Vec<TextSpan>, Vec<usize>) {
    let mut spans = page();
    for span in &mut spans[8..11] {
        span.bbox.x = 44.0;
    }
    spans.push(span("of the figure", 132.0 + gap, 657.0, 20.0, 8.0));
    (spans, vec![0, 1, 2, 12, 8, 3, 9, 4, 10, 5, 6, 7, 11])
}

#[test]
fn run_just_under_a_tab_stop_off_the_note_continues_it() {
    let (spans, mut order) = page_with_run_off_the_note(7.5);
    let before = order.clone();
    gather(&spans, &mut order);
    assert_eq!(order, before);
}

#[test]
fn run_just_over_a_tab_stop_off_the_note_is_body_text() {
    let (spans, mut order) = page_with_run_off_the_note(8.5);
    gather(&spans, &mut order);
    assert_eq!(order, [0, 8, 9, 10, 1, 2, 12, 3, 4, 5, 6, 7, 11]);
}

/// [`page`] with the note 20pt in, the next paragraph one pitch below the body, and a line number
/// (span 12) tabbed off the last body line, read before it.
#[test]
fn line_number_tabbed_off_a_body_line_keeps_the_note_where_it_is() {
    let mut spans = page();
    for span in &mut spans[8..11] {
        span.bbox.x = 20.0;
    }
    spans[11].bbox.y = 579.0;
    spans.push(span("7", 115.0, 592.0, 8.0, 10.0));
    let before = vec![0, 1, 2, 8, 3, 9, 4, 10, 5, 6, 12, 7, 11];
    let mut order = before.clone();
    gather(&spans, &mut order);
    assert_eq!(order, before);
}

/// [`page`] with a right-margin note, a short "Notes" line (span 1) over a hanging label (span 2)
/// tabbed off its text (span 12), and the lines below set in line with that text.
#[test]
fn hanging_label_under_a_short_line_keeps_the_note_where_it_is() {
    let mut spans = page();
    for span in &mut spans[8..11] {
        span.bbox.x = 525.0;
        span.bbox.width = 45.0;
    }
    spans[1] = span("Notes", 138.0, 670.0, 32.0, 10.0);
    spans[2] = span("Note:", 138.0, 657.0, 25.0, 10.0);
    spans.push(span(&format!("Labelled {BODY_LINE}"), 175.0, 657.0, 343.0, 10.0));
    for span in &mut spans[3..8] {
        span.bbox.x = 175.0;
        span.bbox.width = 343.0;
    }
    let before = vec![0, 1, 2, 12, 8, 3, 9, 4, 10, 5, 6, 7, 11];
    let mut order = before.clone();
    gather(&spans, &mut order);
    assert_eq!(order, before);
}

use super::*;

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
fn note_beside_no_body_line_stays_where_it_is() {
    let mut spans = page();
    spans[2].text = "27".to_string();
    spans[2].bbox.width = 12.0;
    let mut order = INTERLEAVED.to_vec();
    gather(&spans, &mut order);
    assert_eq!(order, INTERLEAVED);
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

#[test]
fn right_margin_note_moves_when_the_columns_baselines_are_offset() {
    let (spans, mut order) = two_columns_with_a_right_note(5.0);
    gather(&spans, &mut order);
    let expected: Vec<usize> = (0..7).chain(14..17).chain(7..14).collect();
    assert_eq!(order, expected);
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

/// The GH#3965 case 20 shape with the note clear of its column: a body-size two-column table on 11pt
/// rows (spans 0-23) above a two-column body on 13pt steps whose right column (spans 50-75) is set
/// 6pt lower than the left (spans 24-49), and a four-line note (spans 76-79) in the right margin
/// beside the right column's ninth to eleventh lines. Each column's own steps set the leading, so the
/// table and the offset do not keep the note apart.
#[test]
fn right_margin_note_beside_an_offset_column_under_a_table_moves() {
    let mut spans = Vec::new();
    for row in 0..12 {
        let y = 815.0 - row as f32 * 11.0;
        spans.push(span(&format!("Cell {row} a"), 145.8, y, 137.0, 10.0));
        spans.push(span(&format!("Cell {row} b {BODY_LINE}"), 331.6, y, 168.0, 10.0));
    }
    for (x, top) in [(150.0, 700.0), (360.0, 694.0)] {
        for row in 0..26 {
            spans.push(span(
                &format!("Column {x} line {row} {BODY_LINE}"),
                x,
                top - row as f32 * 13.0,
                160.0,
                10.0,
            ));
        }
    }
    for row in 0..4 {
        spans.push(span(
            &format!("Note line {row}"),
            540.0,
            594.0 - row as f32 * 9.6,
            35.0,
            8.0,
        ));
    }
    let mut order: Vec<usize> = (0..58).chain([76, 58, 77, 59, 78, 60, 79]).chain(61..76).collect();
    gather(&spans, &mut order);
    let expected: Vec<usize> = (0..50).chain(76..80).chain(50..76).collect();
    assert_eq!(order, expected);
}

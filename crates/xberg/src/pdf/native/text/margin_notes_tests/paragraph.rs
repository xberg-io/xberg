use super::*;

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

#[test]
fn raised_footnote_marker_inside_a_body_line_keeps_the_paragraph_whole() {
    let mut spans = page();
    spans.push(span("1", 300.0, 673.0, 4.0, 7.0));
    let mut order = vec![0, 1, 12, 2, 8, 3, 9, 4, 10, 5, 6, 7, 11];
    gather(&spans, &mut order);
    assert_eq!(order, [0, 8, 9, 10, 1, 12, 2, 3, 4, 5, 6, 7, 11]);
}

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

/// The page of [`note_beside_too_few_body_lines_to_measure_their_leading_stays_where_it_is`] with
/// every other line reaching the body's minimum width, so three pitch steps 26pt long, the fewest the
/// leading is measured from, are all there is, the heading set farther than such a step above, and
/// the note beside the third line.
#[test]
fn note_beside_a_body_of_three_pitch_steps_moves() {
    let mut spans = vec![span("Section heading", 138.0, 710.0, 200.0, 16.0)];
    for row in 0..7 {
        let width = if row % 2 == 0 { 150.0 } else { 140.0 };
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
            644.0 - row as f32 * 9.6,
            60.0,
            8.0,
        ));
    }
    spans.push(span(&format!("Next {BODY_LINE}"), 138.0, 550.0, 140.0, 10.0));
    let mut order = vec![0, 1, 2, 3, 8, 4, 9, 5, 10, 6, 7, 11];
    gather(&spans, &mut order);
    assert_eq!(order, [0, 8, 9, 10, 1, 2, 3, 4, 5, 6, 7, 11]);
}

/// [`page`] with a body line (span 12) 5pt under the next paragraph: one short step does not set the
/// leading, the median step does.
#[test]
fn one_short_step_between_body_lines_does_not_set_the_leading() {
    let mut spans = page();
    spans.push(span(&format!("Close {BODY_LINE}"), 138.0, 554.5, 380.0, 10.0));
    let mut order: Vec<usize> = INTERLEAVED.into_iter().chain([12]).collect();
    gather(&spans, &mut order);
    assert_eq!(order, [0, 8, 9, 10, 1, 2, 3, 4, 5, 6, 7, 11, 12]);
}

/// The page of [`note_beside_too_few_body_lines_to_measure_their_leading_stays_where_it_is`] with a
/// line at the foot of the page set as a span (12) with a word (13) inside it and a run (14) a tab stop
/// past that word, still inside the span: the two runs share width on one baseline, a step of nothing
/// that does not count toward the leading.
#[test]
fn runs_sharing_one_baseline_do_not_count_as_a_step() {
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
    spans.push(span(&format!("Foot {BODY_LINE}"), 300.0, 100.0, 160.0, 10.0));
    spans.push(span("x", 310.0, 100.0, 6.0, 10.0));
    spans.push(span(&format!("Overprint {BODY_LINE}"), 330.0, 100.0, 170.0, 10.0));
    let before = vec![0, 1, 2, 3, 4, 8, 5, 9, 6, 10, 7, 11, 12, 13, 14];
    let mut order = before.clone();
    gather(&spans, &mut order);
    assert_eq!(order, before);
}

/// [`page`] with the paragraph's first line ending 10pt short in a 7pt marker (span 12) raised 5pt
/// off its baseline: the marker shares the line, and the line keeps the baseline of its largest type.
#[test]
fn raised_marker_ending_a_line_keeps_the_line_on_its_baseline() {
    let mut spans = page();
    spans[1].bbox.width = 370.0;
    spans.push(span("1", 510.0, 675.0, 4.0, 7.0));
    let mut order = vec![0, 1, 12, 2, 8, 3, 9, 4, 10, 5, 6, 7, 11];
    gather(&spans, &mut order);
    assert_eq!(order, [0, 8, 9, 10, 1, 12, 2, 3, 4, 5, 6, 7, 11]);
}

/// [`page`] with the paragraph's first line set in two spans, the second (span 12) with a box of no
/// height 0.3pt under the first's baseline: a span on the line's baseline shares the line however
/// little the two overlap.
#[test]
fn span_with_no_height_on_a_line_baseline_stays_on_its_line() {
    let mut spans = page();
    spans[1].bbox.width = 160.0;
    let mut rest = span("rest of the line", 300.0, 669.7, 218.0, 10.0);
    rest.bbox.height = 0.0;
    spans.push(rest);
    let mut order = vec![0, 1, 12, 2, 8, 3, 9, 4, 10, 5, 6, 7, 11];
    gather(&spans, &mut order);
    assert_eq!(order, [0, 8, 9, 10, 1, 12, 2, 3, 4, 5, 6, 7, 11]);
}

/// [`page_with_indent`] with every body line's box 14pt tall on 13pt steps: lines whose boxes overlap
/// by a point are still lines of their own, so the indent starts a paragraph.
#[test]
fn body_lines_whose_boxes_touch_stay_lines_of_their_own() {
    let (mut spans, mut order) = page_with_indent(6.0);
    for span in &mut spans[1..11] {
        span.bbox.height = 14.0;
    }
    gather(&spans, &mut order);
    assert_eq!(order, NOTE_BEFORE_THE_SECOND_PARAGRAPH);
}

/// [`page`] with the paragraph's first line set in two spans read right half first (span 12, then
/// span 1): the line starts at its leftmost span.
#[test]
fn line_read_right_half_first_starts_at_its_left_edge() {
    let mut spans = page();
    spans[1].bbox.width = 160.0;
    spans.push(span("rest of the line", 300.0, 670.0, 218.0, 10.0));
    let mut order = vec![0, 12, 1, 2, 8, 3, 9, 4, 10, 5, 6, 7, 11];
    gather(&spans, &mut order);
    assert_eq!(order, [0, 8, 9, 10, 12, 1, 2, 3, 4, 5, 6, 7, 11]);
}

/// [`page`] with the next paragraph read before the one the note sits beside: a line set below the
/// one read after it does not continue its paragraph.
#[test]
fn line_read_before_a_paragraph_but_set_below_it_is_not_part_of_it() {
    let spans = page();
    let mut order = vec![0, 11, 1, 2, 8, 3, 9, 4, 10, 5, 6, 7];
    gather(&spans, &mut order);
    assert_eq!(order, [0, 11, 8, 9, 10, 1, 2, 3, 4, 5, 6, 7]);
}

/// [`page_with_indent`] with the line above the indent ending in a 12pt word (span 15): the indent is
/// measured in the em of the indented line, so 5.5pt still starts a paragraph.
#[test]
fn indent_is_measured_in_the_em_of_the_indented_line() {
    let (mut spans, _) = page_with_indent(5.5);
    spans[3].bbox.width = 300.0;
    let mut word = span("WORD", 440.0, 644.0, 78.0, 12.0);
    word.bbox.height = 12.0;
    spans.push(word);
    let mut order = vec![0, 1, 2, 3, 15, 4, 5, 6, 11, 7, 12, 8, 13, 9, 10, 14];
    gather(&spans, &mut order);
    assert_eq!(order, [0, 1, 2, 3, 15, 11, 12, 13, 4, 5, 6, 7, 8, 9, 10, 14]);
}

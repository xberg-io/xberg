use super::*;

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
fn caption_running_into_the_measure_is_not_a_note() {
    let mut spans = page();
    spans.push(span("of the figure", 130.0, spans[10].bbox.y, 60.0, 8.0));
    let mut order = vec![0, 1, 2, 8, 3, 9, 4, 10, 12, 5, 6, 7, 11];
    let before = order.clone();
    gather(&spans, &mut order);
    assert_eq!(order, before);
}

/// [`paragraph_with_notes`] with one note beside body lines 7 to 9 whose last line (span 13) runs on
/// from the margin far into the measure, the GH#3965 case 18 shape, read where it sits: the note's two
/// lines above it are no block of their own.
#[test]
fn note_whose_last_line_runs_into_the_measure_stays_where_it_is() {
    let mut spans = paragraph_with_notes(&[(40.0, 88.0, 592.0)]);
    spans[13].bbox.width = 330.0;
    let before = vec![0, 1, 2, 3, 4, 5, 6, 7, 11, 12, 8, 13, 9, 10, 14];
    let mut order = before.clone();
    gather(&spans, &mut order);
    assert_eq!(order, before);
}

/// [`paragraph_with_notes`] with one note beside body lines 7 to 9 whose first line (span 11) runs on
/// from the margin far into the measure, read before the paragraph.
#[test]
fn note_whose_first_line_runs_into_the_measure_stays_where_it_is() {
    let mut spans = paragraph_with_notes(&[(40.0, 88.0, 592.0)]);
    spans[11].bbox.width = 330.0;
    let before = vec![0, 11, 1, 2, 3, 4, 5, 6, 7, 12, 8, 13, 9, 10, 14];
    let mut order = before.clone();
    gather(&spans, &mut order);
    assert_eq!(order, before);
}

/// [`paragraph_with_notes`] with one right-margin note beside body lines 7 to 9 whose last line
/// (span 13) runs on from the margin, ending on the note's right edge, far into the measure.
#[test]
fn right_margin_note_whose_last_line_runs_into_the_measure_stays_where_it_is() {
    let mut spans = paragraph_with_notes(&[(525.0, 45.0, 592.0)]);
    spans[13].bbox.x = 300.0;
    spans[13].bbox.width = 270.0;
    let before = vec![0, 1, 2, 3, 4, 5, 6, 7, 11, 12, 8, 13, 9, 10, 14];
    let mut order = before.clone();
    gather(&spans, &mut order);
    assert_eq!(order, before);
}

/// [`paragraph_with_notes`] with one note beside body lines 7 to 9 and a caption of the note's size
/// (span 15) 3pt under it, from 20pt left of the note to the body's right edge, read after the next
/// paragraph: a line that does not start on the note's edge is not the note's.
#[test]
fn caption_under_a_note_not_aligned_with_it_does_not_hold_it_back() {
    let mut spans = paragraph_with_notes(&[(40.0, 88.0, 592.0)]);
    spans.push(span("Caption under the note", 20.0, 562.0, 498.0, 8.0));
    let mut order = vec![0, 1, 2, 3, 4, 5, 6, 7, 11, 8, 12, 9, 13, 10, 14, 15];
    gather(&spans, &mut order);
    assert_eq!(order, [0, 11, 12, 13, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 14, 15]);
}

/// [`caption_under_a_note_not_aligned_with_it_does_not_hold_it_back`] with a right-margin sidenote
/// and a full-width caption (span 15) from the body's left edge to 2pt past the note's right edge, as
/// a Tufte or KOMA layout sets text across the body and the margin column: a line that runs across
/// the whole measure is no line of the note.
#[test]
fn full_width_caption_under_a_sidenote_does_not_hold_it_back() {
    let mut spans = paragraph_with_notes(&[(525.0, 45.0, 592.0)]);
    spans.push(span("Caption under the figure", 138.0, 562.0, 434.0, 8.0));
    let mut order = vec![0, 1, 2, 3, 4, 5, 6, 7, 11, 8, 12, 9, 13, 10, 14, 15];
    gather(&spans, &mut order);
    assert_eq!(order, [0, 11, 12, 13, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 14, 15]);
}

/// The left mirror of [`full_width_caption_under_a_sidenote_does_not_hold_it_back`]: a caption
/// (span 15) from 2pt right of the note's left edge to the body's right edge.
#[test]
fn full_width_caption_under_a_left_note_does_not_hold_it_back() {
    let mut spans = paragraph_with_notes(&[(40.0, 88.0, 592.0)]);
    spans.push(span("Caption under the figure", 42.0, 562.0, 476.0, 8.0));
    let mut order = vec![0, 1, 2, 3, 4, 5, 6, 7, 11, 8, 12, 9, 13, 10, 14, 15];
    gather(&spans, &mut order);
    assert_eq!(order, [0, 11, 12, 13, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 14, 15]);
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

/// [`page`] with a blank 8pt span (span 12) in the note's column one note line under its last line,
/// read after the next paragraph: blank text is no line of the note.
#[test]
fn blank_span_under_a_note_stays_where_it_is() {
    let mut spans = page();
    spans.push(span(" ", 40.0, 628.2, 20.0, 8.0));
    let mut order: Vec<usize> = INTERLEAVED.into_iter().chain([12]).collect();
    gather(&spans, &mut order);
    assert_eq!(order, [0, 8, 9, 10, 1, 2, 3, 4, 5, 6, 7, 11, 12]);
}

/// [`page`] with a blank 8pt span (span 12) on the note's first baseline in the gutter, reaching into
/// the measure: blank text neither runs the note on into the measure nor stands between it and the body.
#[test]
fn blank_span_between_a_note_and_the_body_holds_nothing_back() {
    let mut spans = page();
    spans.push(span(" ", 130.0, 657.0, 10.0, 8.0));
    let mut order: Vec<usize> = INTERLEAVED.into_iter().chain([12]).collect();
    gather(&spans, &mut order);
    assert_eq!(order, [0, 8, 9, 10, 1, 2, 3, 4, 5, 6, 7, 11, 12]);
}

/// [`page`] with the note's first line set in two spans (8 and 12), the second 0.4pt lower, and the
/// note's next lines 12.2pt under the first: the gap under a note line is measured from its lowest span.
#[test]
fn gap_under_a_note_line_is_measured_from_its_lowest_span() {
    let mut spans = page();
    spans[8].bbox.width = 60.0;
    spans.push(span("a", 100.0, 656.6, 6.0, 8.0));
    spans[9].bbox.y = 644.8;
    spans[10].bbox.y = 635.2;
    let mut order = vec![0, 1, 2, 8, 12, 3, 9, 4, 10, 5, 6, 7, 11];
    gather(&spans, &mut order);
    assert_eq!(order, [0, 8, 12, 9, 10, 1, 2, 3, 4, 5, 6, 7, 11]);
}

/// [`page`] with the note set 16pt in and a year in two spans (12 and 13) tabbed off before its
/// second line: a column of one line joins the note it sits on, whichever note line that is.
#[test]
fn number_tabbed_off_a_lower_note_line_moves_with_it() {
    let mut spans = page();
    for span in &mut spans[8..11] {
        span.bbox.x = 56.0;
        span.bbox.width = 72.0;
    }
    spans.push(span("20", 30.0, 647.4, 8.0, 8.0));
    spans.push(span("24", 39.0, 647.4, 8.0, 8.0));
    let mut order = vec![0, 1, 2, 8, 3, 12, 13, 9, 4, 10, 5, 6, 7, 11];
    gather(&spans, &mut order);
    assert_eq!(order, [0, 8, 12, 13, 9, 10, 1, 2, 3, 4, 5, 6, 7, 11]);
}

/// [`page`] with a 60pt note and a sidenote number (span 12) tabbed off the right end of its first line.
#[test]
fn number_tabbed_off_the_right_of_a_note_moves_with_it() {
    let mut spans = page();
    for span in &mut spans[8..11] {
        span.bbox.width = 60.0;
    }
    spans.push(span("1", 110.0, 657.0, 5.0, 8.0));
    let mut order = vec![0, 1, 2, 8, 12, 3, 9, 4, 10, 5, 6, 7, 11];
    gather(&spans, &mut order);
    assert_eq!(order, [0, 8, 12, 9, 10, 1, 2, 3, 4, 5, 6, 7, 11]);
}

/// [`page`] with the note set 32pt in and two numbers in columns of their own left of it, one on its
/// first line (span 12) and one on its second (span 13): the second joins the note first, and the
/// first then joins what they make together.
#[test]
fn numbers_in_two_columns_left_of_a_note_both_move_with_it() {
    let mut spans = page();
    for span in &mut spans[8..11] {
        span.bbox.x = 42.0;
        span.bbox.width = 86.0;
    }
    spans.push(span("1", 10.0, 657.0, 6.0, 8.0));
    spans.push(span("2", 26.0, 647.4, 6.0, 8.0));
    let mut order = vec![0, 1, 2, 12, 8, 3, 13, 9, 4, 10, 5, 6, 7, 11];
    gather(&spans, &mut order);
    assert_eq!(order, [0, 12, 8, 13, 9, 10, 1, 2, 3, 4, 5, 6, 7, 11]);
}

/// [`page`] with the note's first line set in three spans (8, 12 and 13), the middle one 0.4pt lower,
/// and labels in the margin left of it level with the middle span (span 14) and with the note's second
/// line (span 15), kept from joining the note by a third label above it (span 16). Two of three lines
/// level with margin text is a table column, and a line is level by its lowest span.
#[test]
fn note_with_two_of_three_lines_level_with_margin_text_stays_where_it_is() {
    let mut spans = page();
    spans[8].bbox.width = 30.0;
    spans.push(span("line", 72.0, 656.6, 20.0, 8.0));
    spans.push(span("zero", 94.0, 657.0, 34.0, 8.0));
    for y in [656.2, 647.4, 700.0] {
        spans.push(span("label", 10.0, y, 20.0, 8.0));
    }
    let before = vec![0, 16, 1, 14, 2, 8, 12, 13, 3, 15, 9, 4, 10, 5, 6, 7, 11];
    let mut order = before.clone();
    gather(&spans, &mut order);
    assert_eq!(order, before);
}

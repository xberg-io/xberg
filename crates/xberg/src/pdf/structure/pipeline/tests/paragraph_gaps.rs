use super::*;

/// The same entries and note below a two-line 18pt title whose first line ends at 186.8, short
/// of the note's first line by less than two of the title's font sizes: a line set at another
/// size does not confirm the note's line as the edge, so the entries still break.
#[test]
fn compute_paragraph_gap_ys_breaks_one_line_entries_around_a_lone_wrapped_line_below_a_short_title() {
    let title = |text: &str, y: f32, width: f32| {
        let mut segment = seg_at(text, 56.8, y, 18.0, false);
        segment.width = width;
        segment
    };
    let segments = vec![
        title("Visitor information", 760.0, 130.0),
        title("for all offices", 739.0, 110.0),
        sized("Monday from eight to twelve o'clock", 56.8, 700.0, 150.0),
        sized("Tuesday from eight to six in the evening", 56.8, 676.9, 175.0),
        sized("Wednesday from eight to twelve noon", 56.8, 653.8, 160.0),
        sized("Thursday from two to six in the evening", 56.8, 630.7, 170.0),
        sized("Friday from eight to eleven o'clock", 56.8, 607.6, 155.0),
        sized("Closed on public holidays and between", 56.8, 584.5, 160.0),
        sized("Christmas and New Year.", 56.8, 568.4, 100.0),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(
        gaps.len(),
        6,
        "below the title and one gap per 23.1pt advance: {gaps:?}"
    );
}

/// The same entries and note below a two-line 18pt title whose first line ends at 196.8, 20pt
/// short of the note's first line and so within two of the note's font sizes: a line set at
/// another size still does not confirm the note's line as the edge.
#[test]
fn compute_paragraph_gap_ys_breaks_one_line_entries_below_a_title_line_ending_near_the_note() {
    let title = |text: &str, y: f32, width: f32| {
        let mut segment = seg_at(text, 56.8, y, 18.0, false);
        segment.width = width;
        segment
    };
    let segments = vec![
        title("Visitor information:", 760.0, 140.0),
        title("for all offices", 739.0, 110.0),
        sized("Monday from eight to twelve o'clock", 56.8, 700.0, 150.0),
        sized("Tuesday from eight to six in the evening", 56.8, 676.9, 175.0),
        sized("Wednesday from eight to twelve noon", 56.8, 653.8, 160.0),
        sized("Thursday from two to six in the evening", 56.8, 630.7, 170.0),
        sized("Friday from eight to eleven o'clock", 56.8, 607.6, 155.0),
        sized("Closed on public holidays and between", 56.8, 584.5, 160.0),
        sized("Christmas and New Year.", 56.8, 568.4, 100.0),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(
        gaps.len(),
        6,
        "below the title and one gap per 23.1pt advance: {gaps:?}"
    );
}

/// The same entries above an address set with forced line breaks: of its continued lines only
/// the first runs out of room, the second ends before a word that would have fit, so the
/// address sets no edge either.
#[test]
fn compute_paragraph_gap_ys_breaks_one_line_entries_above_lines_broken_by_hand() {
    let segments = vec![
        sized("Monday from eight to twelve o'clock", 56.8, 700.0, 150.0),
        sized("Tuesday from eight to six in the evening", 56.8, 676.9, 175.0),
        sized("Wednesday from eight to twelve noon", 56.8, 653.8, 160.0),
        sized("Thursday from two to six in the evening", 56.8, 630.7, 170.0),
        sized("Friday from eight to eleven o'clock", 56.8, 607.6, 155.0),
        sized("Town Hall, Market Square 1, ground floor", 56.8, 584.5, 160.0),
        sized("12345 Springfield", 56.8, 568.4, 70.0),
        sized("Room 104", 56.8, 552.3, 40.0),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 5, "one gap per 23.1pt advance: {gaps:?}");
}

/// A ragged block below a full-measure paragraph: its lines end 35-55pt short of the
/// paragraph's edge before words too long to fit there, so the block fills that column and
/// stays one paragraph.
#[test]
fn compute_paragraph_gap_ys_keeps_a_ragged_block_together_below_a_wider_paragraph() {
    let segments = vec![
        sized(
            "The office opens at eight in the morning and closes at noon on weekdays, and on",
            56.8,
            716.1,
            450.0,
        ),
        sized(
            "Thursdays it stays open until six in the evening for people who work during the",
            56.8,
            700.0,
            445.0,
        ),
        sized("day and cannot come in the morning.", 56.8, 683.9, 200.0),
        sized(
            "Visitors bring a valid identity card and the letter they received by",
            56.8,
            660.8,
            415.0,
        ),
        sized(
            "registered post. Waiting times are longest on Monday, so a later",
            56.8,
            637.7,
            410.0,
        ),
        sized(
            "weekday is usually quicker. Appointments can be booked online, by",
            56.8,
            614.6,
            410.0,
        ),
        sized(
            "telephone, or at the front desk on the ground floor of the main",
            56.8,
            591.5,
            395.0,
        ),
        sized("administrative building.", 56.8, 568.4, 140.0),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 1, "only the space after the paragraph above: {gaps:?}");
}

/// Lines ending 32-40pt past a 200pt column edge, more than 15% of its width: they did not run
/// out of room in that column, so their run is not a block.
#[test]
fn compute_paragraph_gap_ys_breaks_lines_ending_past_the_column_overshoot() {
    let segments = vec![
        seg_at("The office is open on the following days and", 56.8, 716.1, 12.0, false),
        seg_at("closed on public holidays and between the", 56.8, 700.0, 12.0, false),
        sized("holidays at the end of the year:", 56.8, 683.9, 140.0),
        sized("Monday from eight in the morning until twelve noon", 56.8, 660.8, 236.0),
        sized(
            "Tuesday from eight in the morning until six at night",
            56.8,
            637.7,
            240.0,
        ),
        sized(
            "Wednesday from eight in the morning until noon only",
            56.8,
            614.6,
            232.0,
        ),
        sized(
            "Thursday from two in the afternoon until six at night",
            56.8,
            591.5,
            238.0,
        ),
        sized("Friday from eight in the morning until eleven only", 56.8, 568.4, 234.0),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 5, "one gap per 23.1pt advance: {gaps:?}");
}

/// A run in which half the lines fill is not a block: most of them must.
#[test]
fn compute_paragraph_gap_ys_breaks_a_run_in_which_half_the_lines_fill() {
    let segments = vec![
        seg_at("The office is open on the following days and", 56.8, 716.1, 12.0, false),
        seg_at("closed on public holidays and between the", 56.8, 700.0, 12.0, false),
        sized("holidays at the end of the year:", 56.8, 683.9, 140.0),
        sized("Monday from eight in the morning until twelve noon", 56.8, 660.8, 200.0),
        sized(
            "Tuesday from eight in the morning until six at night",
            56.8,
            637.7,
            200.0,
        ),
        sized("Wednesday 8 to 12", 56.8, 614.6, 90.0),
        sized("Thursday 14 to 18", 56.8, 591.5, 90.0),
        sized("Friday 8 to 11", 56.8, 568.4, 80.0),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 5, "one gap per 23.1pt advance: {gaps:?}");
}

/// Five one-line paragraphs with space-after at the top of a page, then a short indented
/// three-line note at the 16.1pt pitch whose wrapped lines end around the one-liners. The
/// one-liners are the widest lines of their column and no line outside their run shares their
/// left edge, so they must not fill against themselves or the note.
#[test]
fn compute_paragraph_gap_ys_measures_fill_against_lines_outside_the_run() {
    let segments = vec![
        sized("Monday 8 to 12", 56.8, 700.0, 90.0),
        sized("Tuesday 8 to 12 and 14 to 18", 56.8, 676.9, 120.0),
        sized("Wednesday 8 to 12", 56.8, 653.8, 105.0),
        sized("Thursday 14 to 18", 56.8, 630.7, 100.0),
        sized("Friday 8 to 11", 56.8, 607.6, 85.0),
        sized("Closed on public holidays", 90.0, 584.5, 90.0),
        sized("and on Sundays, and from", 90.0, 568.4, 88.0),
        sized("Christmas to New Year.", 90.0, 552.3, 45.0),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 5, "one gap per 23.1pt advance: {gaps:?}");
}

/// Wide one-line paragraphs above an indented note as wide as they are, with two wrapped
/// lines: the note does not share their left edge, so it sets no column edge for them to fill.
#[test]
fn compute_paragraph_gap_ys_measures_fill_against_lines_at_the_run_left_edge() {
    let segments = vec![
        sized("Monday from eight in the morning to noon only", 56.8, 700.0, 195.0),
        sized("Tuesday from eight in the morning to six at night", 56.8, 676.9, 200.0),
        sized("Wednesday from eight in the morning to noon", 56.8, 653.8, 190.0),
        sized("Thursday from two in the afternoon to six", 56.8, 630.7, 198.0),
        sized("Friday from eight in the morning to eleven", 56.8, 607.6, 192.0),
        sized("Closed on public holidays and Sundays, and", 90.0, 584.5, 166.0),
        sized("between Christmas and New Year, except for", 90.0, 568.4, 166.0),
        sized("urgent passport matters.", 90.0, 552.3, 90.0),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 5, "one gap per 23.1pt advance: {gaps:?}");
}

/// The same one-line paragraphs centred above a wrapped paragraph that ends around them: their
/// left edges are not the paragraph's, so it sets no edge for them to fill.
#[test]
fn compute_paragraph_gap_ys_breaks_centred_one_line_paragraphs() {
    let centred = |text: &str, y: f32, width: f32| sized(text, 306.0 - width / 2.0, y, width);
    let segments = vec![
        centred("Monday 8 to 12", 700.0, 90.0),
        centred("Tuesday 8 to 12 and 14 to 18", 676.9, 120.0),
        centred("Wednesday 8 to 12", 653.8, 105.0),
        centred("Thursday 14 to 18", 630.7, 100.0),
        centred("Friday 8 to 11", 607.6, 85.0),
        sized(
            "The office is closed on public holidays and on the days between",
            56.8,
            584.5,
            300.0,
        ),
        sized(
            "Christmas and New Year, except for urgent passport matters, which",
            56.8,
            568.4,
            298.0,
        ),
        sized("the front desk handles by appointment.", 56.8, 552.3, 130.0),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 5, "one gap per 23.1pt advance: {gaps:?}");
}

/// A centred title wider than the column above a paragraph and a loose block in the column:
/// the title is not in the column, so it does not push the edge the block's lines fill out.
#[test]
fn compute_paragraph_gap_ys_keeps_a_narrow_column_block_together_below_a_wide_title() {
    let segments = vec![
        sized(
            "Visitor information for the main office and all branches",
            106.0,
            740.0,
            400.0,
        ),
        sized("The office opens at eight in the morning and", 56.8, 700.0, 200.0),
        sized("closes at noon on weekdays. Visitors bring", 56.8, 683.9, 200.0),
        sized("their identity card.", 56.8, 667.8, 90.0),
        sized("Waiting times are longest on Monday, so a later", 56.8, 644.7, 200.0),
        sized("day is usually quicker. Appointments can be", 56.8, 621.6, 200.0),
        sized("booked online, by phone, or at the front desk.", 56.8, 598.5, 200.0),
        sized("Forms are in the entrance hall and online.", 56.8, 575.4, 190.0),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 2, "below the title and above the loose block: {gaps:?}");
    assert!(
        gaps[1] > 644.7 && gaps[1] < 667.8,
        "gap above the loose block: {gaps:?}"
    );
}

/// The opening hours above a two-line note at the same left edge. The note's first line is the
/// only line of the column that wraps, and one line does not show where the column ends.
#[test]
fn compute_paragraph_gap_ys_breaks_one_line_paragraphs_wider_than_their_column_edge() {
    let segments = vec![
        sized("Monday 8 to 12", 56.8, 700.0, 90.0),
        sized("Tuesday 8 to 12 and 14 to 18", 56.8, 676.9, 120.0),
        sized("Wednesday 8 to 12", 56.8, 653.8, 105.0),
        sized("Thursday 14 to 18", 56.8, 630.7, 100.0),
        sized("Friday 8 to 11", 56.8, 607.6, 85.0),
        sized("Closed on holidays", 56.8, 584.5, 60.0),
        sized("and Sundays.", 56.8, 568.4, 45.0),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 5, "one gap per 23.1pt advance: {gaps:?}");
}

/// A title set flush left above the column but wider than any line of the block: it shares the
/// column's left edge, not its right one, so it does not push the edge out.
#[test]
fn compute_paragraph_gap_ys_keeps_a_block_together_below_a_flush_left_wide_title() {
    let title = sized(
        "Visitor information for the main office and all branches",
        56.8,
        740.0,
        450.0,
    );

    let gaps = compute_paragraph_gap_ys(&narrow_column_with_a_loose_block_below(title));
    assert_eq!(gaps.len(), 2, "below the title and above the loose block: {gaps:?}");
}

/// A wrapped line of the column whose run reports no finite right edge sets no edge; the other
/// wrapped lines of its paragraph still do.
#[test]
fn compute_paragraph_gap_ys_keeps_a_block_together_beside_a_line_without_a_finite_edge() {
    let unbounded = sized("Visitor information for the main office:", 56.8, 716.1, f32::INFINITY);

    let gaps = compute_paragraph_gap_ys(&narrow_column_with_a_loose_block_below(unbounded));
    assert_eq!(gaps.len(), 1, "above the loose block: {gaps:?}");
}

/// The opening hours with one entry long enough to reach the column edge: one filled line does
/// not make the run a block, most lines above its advances must fill.
#[test]
fn compute_paragraph_gap_ys_breaks_a_run_in_which_one_line_fills() {
    let segments = vec![
        seg_at("The office is open on the following days and", 56.8, 716.1, 12.0, false),
        seg_at("closed on public holidays and between the", 56.8, 700.0, 12.0, false),
        seg_at("holidays at the end of the year:", 56.8, 683.9, 12.0, false),
        sized("Monday 8 to 12", 56.8, 660.8, 90.0),
        sized(
            "Tuesday 8 to 12 and 14 to 18, with late opening until 20",
            56.8,
            637.7,
            210.0,
        ),
        sized("Wednesday 8 to 12", 56.8, 614.6, 105.0),
        sized("Thursday 14 to 18", 56.8, 591.5, 100.0),
        sized("Friday 8 to 11", 56.8, 568.4, 85.0),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 5, "one gap per 23.1pt advance: {gaps:?}");
}

#[test]
fn advances_at_their_block_pitch_ends_with_a_negative_tolerance() {
    let at_block_pitch = advances_at_their_block_pitch(&[23.0, 23.0, 23.0, 23.0], -1.0, |_| true);

    assert_eq!(at_block_pitch, [false; 4]);
}

/// An advance 2pt (0.17 line heights) away from a space-after candidate does not make the
/// candidate recur: the 25.1pt advance breaks on the leading rule, the 23.1pt one stays.
#[test]
fn compute_paragraph_gap_ys_needs_a_close_advance_for_space_after_to_recur() {
    let segments = vec![
        seg_at("one", 56.8, 700.0, 12.0, false),
        seg_at("two", 56.8, 683.9, 12.0, false),
        seg_at("three", 56.8, 667.8, 12.0, false),
        seg_at("four", 56.8, 644.7, 12.0, false),
        seg_at("five", 56.8, 628.6, 12.0, false),
        seg_at("six", 56.8, 612.5, 12.0, false),
        seg_at("seven", 56.8, 587.4, 12.0, false),
        seg_at("eight", 56.8, 571.3, 12.0, false),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 1, "only the 25.1pt advance: {gaps:?}");
    assert!(gaps[0] > 587.4 && gaps[0] < 612.5, "gap above `seven`: {gaps:?}");
}

/// Recurring 21pt advances between 8pt lines on a 12pt page at a 16.1pt pitch: 4.9pt above
/// the pitch is more than half the small lines' height but less than half the page median,
/// and the median is the floor.
#[test]
fn compute_paragraph_gap_ys_measures_small_print_against_the_page_median_height() {
    let segments = vec![
        seg_at("body one", 56.8, 700.0, 12.0, false),
        seg_at("body two", 56.8, 683.9, 12.0, false),
        seg_at("body three", 56.8, 667.8, 12.0, false),
        seg_at("body four", 56.8, 651.7, 12.0, false),
        seg_at("body five", 56.8, 635.6, 12.0, false),
        seg_at("small one", 56.8, 619.5, 8.0, false),
        seg_at("small two", 56.8, 598.5, 8.0, false),
        seg_at("small three", 56.8, 577.5, 8.0, false),
    ];

    assert_eq!(compute_paragraph_gap_ys(&segments), Vec::<f32>::new());
}

/// Recurring 23.5pt advances from a 12pt line down to a 24pt line, at a 16.1pt pitch: the
/// extra 7.4pt is less than half of the lower, taller line, so neither advance breaks.
#[test]
fn compute_paragraph_gap_ys_measures_space_after_against_the_taller_lower_line() {
    let segments = vec![
        seg_at("body one", 56.8, 700.0, 12.0, false),
        seg_at("body two", 56.8, 683.9, 12.0, false),
        seg_at("body three", 56.8, 667.8, 12.0, false),
        seg_at("TALL", 56.8, 644.3, 24.0, false),
        seg_at("body four", 56.8, 628.2, 12.0, false),
        seg_at("body five", 56.8, 612.1, 12.0, false),
        seg_at("TALL", 56.8, 588.6, 24.0, false),
        seg_at("body six", 56.8, 572.5, 12.0, false),
    ];

    assert_eq!(compute_paragraph_gap_ys(&segments), Vec::<f32>::new());
}

/// Recurring 21.5pt advances at a 16.1pt pitch with 12pt lines: 5.4pt of extra space is
/// less than half a line height, so it is not space-after even though it recurs.
#[test]
fn compute_paragraph_gap_ys_keeps_recurring_advances_less_than_half_a_line_height_above_the_pitch() {
    let segments = vec![
        seg_at("one", 56.8, 700.0, 12.0, false),
        seg_at("two", 56.8, 683.9, 12.0, false),
        seg_at("three", 56.8, 667.8, 12.0, false),
        seg_at("four", 56.8, 646.3, 12.0, false),
        seg_at("five", 56.8, 630.2, 12.0, false),
        seg_at("six", 56.8, 614.1, 12.0, false),
        seg_at("seven", 56.8, 592.6, 12.0, false),
        seg_at("eight", 56.8, 576.5, 12.0, false),
    ];

    assert_eq!(compute_paragraph_gap_ys(&segments), Vec::<f32>::new());
}

#[test]
fn space_after_paragraphs_at_a_loose_pitch_are_not_merged() {
    let segments = libreoffice_text_body_segments();
    let gap_ys = compute_paragraph_gap_ys(&segments);
    let paragraphs = segments_to_paragraphs(segments, &[(12.0, None)], &gap_ys, &TextRepairWitnesses::default());

    let texts: Vec<String> = paragraphs.iter().map(paragraph_segment_text).collect();
    assert_eq!(
        texts,
        [
            "Appointments can be booked online or by phone, please bring a valid identity card.",
            "Wartezeiten sind am Montag am längsten.",
            "An Feiertagen bleibt das Bürgerbüro geschlossen.",
        ]
    );
}

#[test]
fn test_finalize_paragraph_page_number_is_not_heading_and_not_yet_furniture() {
    // GH#1411: classification suppresses heading promotion for page-number
    // shapes but must not mark them deletable — that decision needs page
    // geometry and cross-page agreement, and is made document-wide.
    let heading_map = vec![(12.0, Some(2)), (9.0, None)];
    let gap_info = crate::pdf::structure::classify::precompute_gap_info(&heading_map);
    let seg = seg_at("1", 300.0, 50.0, 12.0, false);
    let para = finalize_paragraph(&[&seg], &heading_map, &gap_info).expect("paragraph");
    assert_eq!(para.heading_level, None, "page number must not become a heading");
    assert!(
        !para.is_page_furniture,
        "classification must not mark page furniture without positional evidence"
    );
}

/// arXiv 2302.00681 page 3: the rotated chart axis label's runs `(0)` and `i` read like an
/// item numbered `(0)`; the same runs set upright stay a list item.
#[test]
fn finalize_paragraph_keeps_a_rotated_label_out_of_lists() {
    let heading_map = vec![(9.0, None)];
    let gap_info = crate::pdf::structure::classify::precompute_gap_info(&heading_map);
    let marker = seg_at("(0)", 346.0, 684.0, 9.0, false);
    let body = seg_at("i", 357.0, 684.0, 9.0, false);
    // Turned a quarter, the label's runs share their x and stack upward, as on the page.
    let rotated_marker = SegmentData {
        rotation_degrees: 90.0,
        ..marker.clone()
    };
    let rotated_body = SegmentData {
        text: "i".to_string(),
        rotation_degrees: 90.0,
        y: 695.0,
        baseline_y: 695.0,
        ..marker.clone()
    };

    let upright = finalize_paragraph(&[&marker, &body], &heading_map, &gap_info).expect("paragraph");
    let rotated = finalize_paragraph(&[&rotated_marker, &rotated_body], &heading_map, &gap_info).expect("paragraph");

    assert!(upright.is_list_item);
    assert!(!rotated.is_list_item);
}

/// NACA report 1135 page 8: the equation number `(96)` at the right margin, joined to the
/// display line below it that starts far to its left, read as an item numbered `(96)`. The
/// same marker over the start of its body stays an item.
#[test]
fn finalize_paragraph_keeps_an_equation_number_at_the_margin_out_of_lists() {
    let heading_map = vec![(6.0, None)];
    let gap_info = crate::pdf::structure::classify::precompute_gap_info(&heading_map);
    let body = SegmentData {
        width: 87.0,
        ..seg_at("at =_ u2_+__ 1 a22", 114.0, 652.0, 6.0, false)
    };
    let number = SegmentData {
        width: 12.0,
        ..seg_at("(96)", 569.0, 660.0, 6.0, false)
    };
    let marker = SegmentData {
        x: 114.0,
        ..number.clone()
    };

    let equation = finalize_paragraph(&[&number, &body], &heading_map, &gap_info).expect("paragraph");
    let item = finalize_paragraph(&[&marker, &body], &heading_map, &gap_info).expect("paragraph");

    assert!(!equation.is_list_item);
    assert!(item.is_list_item);
}

/// A landscape page's list turned a quarter keeps its items: whitespace sets the marker apart.
#[test]
fn finalize_paragraph_keeps_a_spaced_rotated_list_item() {
    let heading_map = vec![(9.0, None)];
    let gap_info = crate::pdf::structure::classify::precompute_gap_info(&heading_map);
    for text in [
        "\u{2022} Rotate the drawing before you print it",
        "- Rotate the drawing before you print it",
        "\u{2013} Rotate the drawing before you print it",
    ] {
        let item = SegmentData {
            rotation_degrees: 90.0,
            ..seg_at(text, 346.0, 684.0, 9.0, false)
        };

        let item = finalize_paragraph(&[&item], &heading_map, &gap_info).expect("paragraph");

        assert!(item.is_list_item, "{text}");
    }
}

/// #712: a fragment whose text starts lowercase must not be promoted to a
/// heading even when its font size matches a heading centroid exactly. This is
/// the fabrication signature the OCR mid-line `font_change` break produces --
/// see `SUPPRESS_LOWERCASE_START_HEADINGS`'s doc comment. Against unfixed code
/// (`SUPPRESS_LOWERCASE_START_HEADINGS = false`) this asserts
/// `para.heading_level == None` and fails with `para.heading_level == Some(2)`.
#[test]
fn test_finalize_paragraph_suppresses_heading_for_lowercase_start_fragment() {
    let heading_map = vec![(12.0, Some(2)), (9.0, None)];
    let gap_info = crate::pdf::structure::classify::precompute_gap_info(&heading_map);
    let seg = seg_at("storage.", 10.0, 700.0, 12.0, false);
    let para = finalize_paragraph(&[&seg], &heading_map, &gap_info).expect("paragraph");
    assert_eq!(
        para.heading_level, None,
        "a lowercase-starting fragment must not become a heading"
    );
}

/// 1710.02091: a 20.7pt display title over a 12pt body opens with the article `A`, which the
/// continuation-word guard read as a stranded fragment, so the title became prose.
#[test]
fn finalize_paragraph_keeps_a_display_title_that_opens_with_an_article() {
    let heading_map = vec![(18.9, Some(1)), (12.0, None), (6.5, None)];
    let gap_info = crate::pdf::structure::classify::precompute_gap_info(&heading_map);
    let title = seg_at(
        "A Bayesian spatial hierarchical model for extreme",
        100.0,
        700.0,
        20.7,
        false,
    );
    let para = finalize_paragraph(&[&title], &heading_map, &gap_info).expect("paragraph");
    assert_eq!(para.heading_level, Some(1));

    let lowercase = seg_at("precipitation in Great Britain", 100.0, 666.0, 20.7, false);
    let para = finalize_paragraph(&[&lowercase], &heading_map, &gap_info).expect("paragraph");
    assert_eq!(para.heading_level, None, "a lowercase opener is still a fragment");

    let heading_tier = seg_at("The results of the hierarchical model", 100.0, 600.0, 15.0, false);
    let heading_tier_map = vec![(15.0, Some(2)), (12.0, None)];
    let heading_tier_gaps = crate::pdf::structure::classify::precompute_gap_info(&heading_tier_map);
    let para = finalize_paragraph(&[&heading_tier], &heading_tier_map, &heading_tier_gaps).expect("paragraph");
    assert_eq!(
        para.heading_level, None,
        "below display scale a capitalized article opener keeps the fragment guard"
    );
}

/// nist-sp800-22r1a p81 sets a display formula's `∑` at 18pt and its `Φ =` at 12pt over a 10.9pt
/// body. Both clustered as heading tiers, and the extra tiers demoted "3.12 Approximate Entropy
/// Test" from `###` to `####`.
#[test]
fn finalize_paragraph_does_not_make_a_formula_piece_a_heading() {
    let heading_map = vec![(18.0, Some(1)), (12.0, Some(2)), (10.9, None)];
    let gap_info = crate::pdf::structure::classify::precompute_gap_info(&heading_map);
    for (text, size) in [
        ("\u{2211} logC i", 18.0),
        ("\u{3a6} =", 12.0),
        ("( m) =( \u{3b5}i", 12.0),
        ("M,2+ 5", 12.0),
    ] {
        let piece = seg_at(text, 300.0, 400.0, size, false);
        let para = finalize_paragraph(&[&piece], &heading_map, &gap_info).expect("paragraph");
        assert_eq!(para.heading_level, None, "{text:?} is a formula piece");
    }

    let section = seg_at("Approximate Entropy", 72.0, 520.0, 12.0, false);
    let para = finalize_paragraph(&[&section], &heading_map, &gap_info).expect("paragraph");
    assert_eq!(
        para.heading_level,
        Some(2),
        "a heading in the same font stays a heading"
    );
    let single_word = seg_at("Introduction", 72.0, 520.0, 18.0, false);
    let para = finalize_paragraph(&[&single_word], &heading_map, &gap_info).expect("paragraph");
    assert_eq!(para.heading_level, Some(1));
}

/// 2026-13845 sets its five-digit page numbers in 11pt bold and its table titles at 10pt over
/// a 9pt body; both clustered as heading tiers and were emitted as H1s.
#[test]
fn finalize_paragraph_does_not_make_a_folio_or_a_table_title_a_heading() {
    let heading_map = vec![(11.0, Some(1)), (10.0, Some(2)), (9.0, None)];
    let gap_info = crate::pdf::structure::classify::precompute_gap_info(&heading_map);
    let mut folio = seg_at("42399", 536.0, 760.0, 11.0, false);
    folio.is_bold = true;
    let table_title = seg_at(
        "TABLE 1\u{2014}SAN JOAQUIN VALLEY REVISED BUDGETS",
        45.0,
        500.0,
        10.0,
        false,
    );
    let section = seg_at("Background and Legal Authority", 45.0, 400.0, 10.0, false);
    let level = |segment: &SegmentData| {
        finalize_paragraph(&[segment], &heading_map, &gap_info)
            .expect("paragraph")
            .heading_level
    };
    assert_eq!(level(&folio), None, "a run of digits names no section");
    assert_eq!(level(&table_title), None, "a table title is a caption");
    assert_eq!(level(&section), Some(2), "a title in the same tier is still a heading");
    for caption in [
        "Figure 3: Revised budgets",
        "Table 2. Results",
        "Exhibit 4 \u{2013} Map",
        "Plate 7",
    ] {
        assert_eq!(level(&seg_at(caption, 45.0, 300.0, 10.0, false)), None, "{caption:?}");
    }
    let exhibit = seg_at("Exhibit 10.1 Material Contracts", 45.0, 300.0, 10.0, false);
    assert_eq!(
        level(&exhibit),
        Some(2),
        "a label whose number runs straight into a title names a section"
    );
}

/// A statute titles its sections with the section sign and the number alone. The letter test
/// that keeps folios out of the heading tiers demoted `§ 2.1` (bold, in a heading tier over the
/// body) to a paragraph while `Ä3`, set the same way beside it, stayed a heading.
#[test]
fn finalize_paragraph_keeps_a_section_sign_label_a_heading() {
    let heading_map = vec![(11.0, Some(1)), (10.0, Some(2)), (9.0, None)];
    let gap_info = crate::pdf::structure::classify::precompute_gap_info(&heading_map);
    let level = |text: &str| {
        let mut segment = seg_at(text, 45.0, 400.0, 10.0, false);
        segment.is_bold = true;
        finalize_paragraph(&[&segment], &heading_map, &gap_info)
            .expect("paragraph")
            .heading_level
    };
    for label in [
        "\u{a7} 2.1",
        "\u{a7}2",
        "\u{a7}\u{a7} 12\u{2013}14",
        "\u{b6} 3",
        "\u{a7} 12 (1)",
        "\u{a7}\u{a7} 12\u{2014}14",
        "\u{a7} 2:1",
        "\u{a7} 12/14",
        "\u{a7} 12, 13, 14",
    ] {
        assert_eq!(level(label), Some(2), "{label:?} names a section");
    }
    assert_eq!(level("\u{c4}3"), Some(2), "control: a label holding a letter");
    for not_a_section in [
        "42399",
        "1.204",
        "\u{a7}",
        "\u{a7} *",
        "\u{a7} 12 14 16 18",
        "\u{a7} 2 *",
    ] {
        assert_eq!(level(not_a_section), None, "{not_a_section:?} names no section");
    }
}

/// A heading level taken from an authored structure-tree role is kept whatever its text: the
/// letter test applies only to levels inferred from font tiers.
#[test]
fn finalize_paragraph_keeps_a_letterless_structure_tree_heading() {
    let heading_map = vec![(11.0, Some(1)), (9.0, None)];
    let gap_info = crate::pdf::structure::classify::precompute_gap_info(&heading_map);
    for text in ["2.1", "IV", "\u{a7} 2.1"] {
        let segment = role_seg(text, 9.0, false, Some(3));
        let paragraph = finalize_paragraph(&[&segment], &heading_map, &gap_info).expect("paragraph");
        assert_eq!(paragraph.heading_level, Some(3), "{text:?}");
    }
}

/// A full sentence ending in a period is prose even at display scale: the title-scale exemption
/// from the continuation-word guard must not turn a page's lone 12pt sentence into a heading when
/// the rest of the document is set smaller.
#[test]
fn finalize_paragraph_keeps_a_display_scale_sentence_as_prose() {
    let heading_map = vec![(12.0, Some(1)), (8.0, None)];
    let gap_info = crate::pdf::structure::classify::precompute_gap_info(&heading_map);
    let sentence = seg_at(
        "The second page contains a separate native paragraph about the town library.",
        40.0,
        720.0,
        12.0,
        false,
    );
    let para = finalize_paragraph(&[&sentence], &heading_map, &gap_info).expect("paragraph");
    assert_eq!(para.heading_level, None);
}

/// 2212.11694 sets each word of its 14pt bold title as its own run on one baseline; the
/// bold-title test counted runs, not visual lines, and the title stayed bold prose.
#[test]
fn finalize_paragraph_promotes_a_bold_title_set_one_run_per_word() {
    let heading_map = vec![(20.0, Some(1)), (10.0, None), (6.0, None)];
    let gap_info = crate::pdf::structure::classify::precompute_gap_info(&heading_map);
    let words: Vec<SegmentData> = ["Timestamp-Supervised", "Action", "Segmentation", "from", "Clustering"]
        .iter()
        .enumerate()
        .map(|(index, word)| {
            let mut segment = seg_at(word, 60.0 + 90.0 * index as f32, 700.0, 14.3, false);
            segment.width = 80.0;
            segment.is_bold = true;
            segment
        })
        .collect();
    let refs: Vec<&SegmentData> = words.iter().collect();
    let para = finalize_paragraph(&refs, &heading_map, &gap_info).expect("paragraph");
    assert_eq!(para.heading_level, Some(2));
}

#[test]
fn bold_single_level_section_number_above_body_size_is_a_heading_not_a_list_item() {
    let para = finalize_bold_numbered_heading("1.", "Introduction", 12.0);
    assert_eq!(para.heading_level, Some(2));
    assert!(
        !para.is_list_item,
        "a numbered section title must not render as an ordered list item"
    );
}

#[test]
fn bold_multi_level_section_number_just_above_body_size_is_a_subsection_heading() {
    let para = finalize_bold_numbered_heading("3.1.", "Overview", 11.0);
    assert_eq!(para.heading_level, Some(3));
}

#[test]
fn bold_single_level_number_below_the_bold_font_gate_stays_a_list_item() {
    let para = finalize_bold_numbered_heading("1.", "Preheat the oven", 11.0);
    assert_eq!(para.heading_level, None);
    assert!(para.is_list_item);
}

#[test]
fn bold_multi_level_section_number_at_body_size_is_not_promoted_per_paragraph() {
    let para = finalize_bold_numbered_heading("3.1.", "Overview", 10.0);
    assert_eq!(para.heading_level, None);
}

#[test]
fn bold_three_level_section_number_is_a_fourth_level_heading() {
    let para = finalize_bold_numbered_heading("3.1.2", "Details", 11.0);
    assert_eq!(para.heading_level, Some(4));
}

#[test]
fn bold_numbered_step_ending_in_a_period_stays_a_list_item() {
    let para = finalize_bold_numbered_heading("1.", "Preheat the oven.", 12.0);
    assert_eq!(para.heading_level, None);
    assert!(para.is_list_item);
}

#[test]
fn bold_single_level_roman_number_just_above_body_size_is_not_a_heading() {
    let para = finalize_bold_numbered_heading("II.", "METHODS", 10.8);
    assert_eq!(para.heading_level, None);
}

#[test]
fn roman_number_followed_by_a_lowercase_title_is_not_a_heading() {
    let para = finalize_bold_numbered_heading("II.", "methods", 12.0);
    assert_eq!(para.heading_level, None);
}

#[test]
fn dotted_date_just_above_body_size_is_not_a_subsection_heading() {
    let para = finalize_bold_numbered_heading("12.03.24", "Minutes", 11.0);
    assert_eq!(para.heading_level, None);
}

#[test]
fn section_shaped_numbers_exclude_years_and_dates() {
    for number in ["1.", "3.1.", "3.1.2", "12)", "II."] {
        assert!(is_section_shaped_number(number), "{number} is a section number");
    }
    for number in ["2024", "12.03.2024", "12.03.24", "1.05"] {
        assert!(!is_section_shaped_number(number), "{number} is not a section number");
    }
}

#[test]
fn adjacent_bold_numbered_entries_stay_an_ordered_list() {
    let mut paragraphs = vec![
        finalize_bold_numbered_heading("1.", "Plan", 12.0),
        finalize_bold_numbered_heading("2.", "Build", 12.0),
    ];
    keep_adjacent_numbered_entries_as_list(&mut paragraphs);
    for paragraph in &paragraphs {
        assert_eq!(paragraph.heading_level, None);
        assert!(paragraph.is_list_item);
    }
}

#[test]
fn numbered_heading_followed_by_body_text_stays_a_heading() {
    let body_segment = seg_at("Body text of the introduction.", 72.0, 680.0, 10.0, false);
    let body = finalize_paragraph(
        &[&body_segment],
        &[(10.0, None)],
        &crate::pdf::structure::classify::precompute_gap_info(&[(10.0, None)]),
    )
    .expect("paragraph");
    let mut paragraphs = vec![finalize_bold_numbered_heading("1.", "Introduction", 12.0), body];
    keep_adjacent_numbered_entries_as_list(&mut paragraphs);
    assert_eq!(paragraphs[0].heading_level, Some(2));
}

#[test]
fn non_bold_numbered_line_above_body_size_stays_a_list_item() {
    let heading_map = vec![(10.0, None)];
    let gap_info = crate::pdf::structure::classify::precompute_gap_info(&heading_map);
    let marker = seg_at("1.", 72.0, 700.0, 12.0, false);
    let body = seg_at("Introduction", 90.0, 700.0, 12.0, false);
    let para = finalize_paragraph(&[&marker, &body], &heading_map, &gap_info).expect("paragraph");
    assert_eq!(para.heading_level, None);
    assert!(para.is_list_item);
}

#[test]
fn should_not_delete_page_number_shape_in_the_page_body() {
    // A table cell reading "1" in the middle of the page: correct shape,
    // wrong position. This is the 3020-hit regression from GH#1411.
    let mut pages: Vec<Vec<PdfParagraph>> = (0..8)
        .map(|_| vec![positioned_para("1", 90.0, 400.0), positioned_para("body", 90.0, 380.0)])
        .collect();
    let page_heights = letter_page_heights(pages.len());
    mark_validated_page_numbers(&mut pages, &page_heights, false, false, |_, _| {});
    assert!(
        pages.iter().all(|page| !page[0].is_page_furniture),
        "body-band page-number shapes must never be marked furniture"
    );
}

#[test]
fn should_not_delete_an_isolated_page_number_match() {
    // One footer-positioned "7" on a single page of an eight-page document
    // is not a running page number, whatever its shape.
    let mut pages: Vec<Vec<PdfParagraph>> = (0..8)
        .map(|_| vec![positioned_para("Some ordinary body sentence.", 90.0, 400.0)])
        .collect();
    pages[3].push(positioned_para("7", 300.0, 40.0));
    let page_heights = letter_page_heights(pages.len());
    mark_validated_page_numbers(&mut pages, &page_heights, false, false, |_, _| {});
    assert!(
        !pages[3][1].is_page_furniture,
        "a single isolated match must never be deleted"
    );
}

#[test]
fn should_delete_a_consistent_running_footer_page_number() {
    let mut pages: Vec<Vec<PdfParagraph>> = (0..8)
        .map(|page_index| {
            vec![
                positioned_para("Some ordinary body sentence.", 90.0, 400.0),
                positioned_para(&(page_index + 1).to_string(), 300.0, 40.0),
            ]
        })
        .collect();
    let page_heights = letter_page_heights(pages.len());
    mark_validated_page_numbers(&mut pages, &page_heights, false, false, |_, _| {});
    assert!(
        pages.iter().all(|page| page[1].is_page_furniture),
        "an incrementing footer number in a fixed slot on every page is furniture"
    );
}

/// 2026-14578 is paginated through its Federal Register volume: a five-digit folio heads every
/// other page, and four digits left `45215` in the text, where the renderer joined it to the
/// bold section title below.
#[test]
fn should_delete_five_digit_volume_folios_on_alternate_pages() {
    let mut pages: Vec<Vec<PdfParagraph>> = (0..10)
        .map(|page_index| {
            let mut page = vec![positioned_para("Some ordinary body sentence.", 90.0, 400.0)];
            if page_index % 2 == 0 {
                page.push(positioned_para(&(45207 + page_index).to_string(), 536.0, 750.0));
            }
            page
        })
        .collect();
    let page_heights = letter_page_heights(pages.len());
    mark_validated_page_numbers(&mut pages, &page_heights, false, false, |_, _| {});
    assert!(pages.iter().step_by(2).all(|page| page[1].is_page_furniture));
    assert!(pages.iter().all(|page| !page[0].is_page_furniture));
}

#[test]
fn should_leave_layout_classified_paragraphs_to_the_layout_path() {
    // R6: any layout class at all takes precedence over this heuristic, so
    // `include_footers` cannot be silently overridden here.
    let mut pages: Vec<Vec<PdfParagraph>> = (0..8)
        .map(|page_index| {
            let mut footer = positioned_para(&(page_index + 1).to_string(), 300.0, 40.0);
            footer.layout_class = Some(LayoutHintClass::PageFooter);
            vec![positioned_para("Some ordinary body sentence.", 90.0, 400.0), footer]
        })
        .collect();
    let page_heights = letter_page_heights(pages.len());
    mark_validated_page_numbers(&mut pages, &page_heights, false, false, |_, _| {});
    assert!(
        pages.iter().all(|page| !page[1].is_page_furniture),
        "layout-classified paragraphs must be left to the layout path"
    );
}

#[test]
fn test_compute_paragraph_gap_ys_skips_blank_lines_inside_code_blocks() {
    let segments = vec![
        seg_at("let x = 1;", 10.0, 700.0, 12.0, true),
        seg_at("let y = 2;", 10.0, 660.0, 12.0, true),
        seg_at("Prose resumes here.", 10.0, 620.0, 12.0, false),
    ];
    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 1, "only the code→prose boundary is a gap");
    assert!(
        gaps[0] > 632.0 && gaps[0] < 660.0,
        "gap sits between code and prose, got {}",
        gaps[0]
    );
}

/// 5-paragraph doc (1 title at 14pt + 4 body at 11pt) with k_clusters=4.
/// The adaptive clamp should reduce clusters to max(2, 5/4)=max(2,1)=2,
/// and then the font-size difference (14 vs 11, ratio≈1.27 ≥ 1.2) should
/// produce a heading_level=1 for the 14pt entry.
#[test]
fn test_build_heading_map_short_doc_title_gets_heading_level_1() {
    let title_seg = seg_with_font("My Title", 14.0);
    let body_seg1 = seg_with_font("Body paragraph one.", 11.0);
    let body_seg2 = seg_with_font("Body paragraph two.", 11.0);
    let body_seg3 = seg_with_font("Body paragraph three.", 11.0);
    let body_seg4 = seg_with_font("Body paragraph four.", 11.0);

    let all_page_segments = vec![vec![title_seg, body_seg1, body_seg2, body_seg3, body_seg4]];
    let struct_tree_results = vec![None];
    let heuristic_pages = vec![0usize];
    let k_clusters = 4;

    let (heading_map, _) = build_heading_map(&all_page_segments, &struct_tree_results, &heuristic_pages, k_clusters)
        .expect("build_heading_map must succeed");

    let title_entry = heading_map.iter().find(|(fs, _)| (*fs - 14.0).abs() < 0.5);
    assert!(
        title_entry.is_some(),
        "heading_map must contain an entry near 14pt; got: {heading_map:?}"
    );
    assert_eq!(
        title_entry.unwrap().1,
        Some(1),
        "14pt title in a 5-paragraph doc must get heading_level=1; got: {heading_map:?}"
    );
}

/// Real Tesseract hOCR `x_fsize` values measured at 300 DPI against
/// `test_documents/images_extra/ocr_image.tiff`: a 21px body cluster and a 23px
/// secondary tier (ratio 23/21 = 1.095, which fails `MIN_HEADING_FONT_RATIO`, but
/// 23 >= 21 + 1.5 clears the old absolute `MIN_HEADING_FONT_GAP` floor). `font_size`
/// on OCR segments is a render-DPI-dependent pixel measurement, not points, so an
/// absolute-unit gap calibrated for typographic points misfires here.
///
/// Fails without the fix: `assign_heading_levels_smart` used to compute
/// `heading_threshold = (21.0 * 1.15).min(21.0 + 1.5) = 22.5`, and 23.0 >= 22.5, so
/// the 23px cluster got `Some(1)` and this document ended up with a spurious
/// heading instead of the all-body map asserted here.
#[test]
fn test_build_heading_map_pixel_scale_ratio_gate_rejects_subhead_noise() {
    let all_page_segments = vec![vec![
        seg_with_font("Subhead-looking line", 23.0),
        seg_with_font("Body paragraph one with real running text.", 21.0),
        seg_with_font("Body paragraph two with real running text.", 21.0),
        seg_with_font("Body paragraph three with real running text.", 21.0),
        seg_with_font("Body paragraph four with real running text.", 21.0),
    ]];
    let struct_tree_results = vec![None];
    let heuristic_pages = vec![0usize];

    let (heading_map, _) = build_heading_map(&all_page_segments, &struct_tree_results, &heuristic_pages, 4)
        .expect("build_heading_map must succeed");

    assert!(
        heading_map.iter().all(|(_, level)| level.is_none()),
        "a 23px cluster over a 21px body (ratio 1.095) must not be promoted to a heading; got: {heading_map:?}"
    );
}

/// Same shape as `test_build_heading_map_pixel_scale_ratio_gate_rejects_subhead_noise`
/// but at the native point-scale reference (body=10pt) that `MIN_HEADING_FONT_RATIO`'s
/// and the old `MIN_HEADING_FONT_GAP`'s doc comments both cite: `10 * 1.15 == 10 + 1.5
/// == 11.5`, so removing the gap term changes nothing here. Does not fail without the
/// fix (old and new formulas agree at this exact reference point) — it pins the native
/// crossover behavior the fix is designed to preserve.
#[test]
fn test_build_heading_map_native_reference_body_boundary_still_promotes() {
    let all_page_segments = vec![vec![
        seg_with_font("Boundary Heading", 11.5),
        seg_with_font("Body paragraph one with real running text.", 10.0),
        seg_with_font("Body paragraph two with real running text.", 10.0),
        seg_with_font("Body paragraph three with real running text.", 10.0),
        seg_with_font("Body paragraph four with real running text.", 10.0),
    ]];
    let struct_tree_results = vec![None];
    let heuristic_pages = vec![0usize];

    let (heading_map, _) = build_heading_map(&all_page_segments, &struct_tree_results, &heuristic_pages, 4)
        .expect("build_heading_map must succeed");

    let heading_entry = heading_map.iter().find(|(fs, _)| (*fs - 11.5).abs() < 0.01);
    assert_eq!(
        heading_entry.map(|(_, level)| *level),
        Some(Some(1)),
        "11.5pt over a 10pt body sits exactly on the ratio boundary and must still promote; got: {heading_map:?}"
    );
}

/// Verify that the adaptive k clamp doesn't over-reduce for larger documents
/// (≥20 paragraphs keeps k_clusters unchanged).
#[test]
fn test_build_heading_map_large_doc_k_not_reduced() {
    let mut segs: Vec<SegmentData> = (0..4).map(|i| seg_with_font(&format!("Heading {i}"), 18.0)).collect();
    segs.extend((0..20).map(|i| seg_with_font(&format!("Body text paragraph {i}."), 12.0)));

    let all_page_segments = vec![segs];
    let struct_tree_results = vec![None];
    let heuristic_pages = vec![0usize];

    let (heading_map, _) = build_heading_map(&all_page_segments, &struct_tree_results, &heuristic_pages, 4)
        .expect("build_heading_map must succeed");

    let heading_entry = heading_map.iter().find(|(fs, _)| (*fs - 18.0).abs() < 1.0);
    assert!(
        heading_entry.is_some_and(|(_, level)| level.is_some()),
        "18pt entries in a 24-paragraph doc must have a heading level; got: {heading_map:?}"
    );
}

/// Uniform-font short document: when all paragraphs share the same font size,
/// no heading cluster is found by k-means. The fallback must detect the first-page
/// segment as a title when its font is ≥ 1.2× median — but here all fonts are equal
/// so no fallback should fire.
#[test]
fn test_build_heading_map_uniform_font_no_spurious_heading() {
    let segs: Vec<SegmentData> = (0..5).map(|i| seg_with_font(&format!("Para {i}"), 12.0)).collect();

    let all_page_segments = vec![segs];
    let struct_tree_results = vec![None];
    let heuristic_pages = vec![0usize];

    let (heading_map, _) = build_heading_map(&all_page_segments, &struct_tree_results, &heuristic_pages, 4)
        .expect("build_heading_map must succeed");

    assert!(
        heading_map.iter().all(|(_, level)| level.is_none()),
        "uniform-font doc must produce no headings; got: {heading_map:?}"
    );
}

#[test]
fn should_classify_untagged_bold_body_size_paragraphs_on_tagged_pages() {
    let paragraphs = vec![
        body_size_paragraph("Existing tagged section", true, Some(2)),
        body_size_paragraph("Overige en specifieke bepalingen", true, None),
        body_size_paragraph("Datalekprotocol", true, None),
        body_size_paragraph("First body paragraph ends here.", false, None),
        body_size_paragraph("Second body paragraph ends here.", false, None),
    ];
    let all_page_segments = vec![Vec::new()];
    let struct_tree_results = vec![Some(paragraphs.clone())];

    let (heading_map, pages_needing_classification) =
        build_heading_map(&all_page_segments, &struct_tree_results, &[], 4).expect("build_heading_map must succeed");

    assert_eq!(
        pages_needing_classification.into_iter().collect::<Vec<_>>(),
        [0],
        "a uniform-font tagged page with an untagged bold paragraph must reach classification"
    );

    let classified = process_single_page(
        PageInput {
            page_index: 0,
            struct_paragraphs: Some(paragraphs),
            heuristic_segments: Vec::new(),
            page_hints: None,
            table_bboxes: Vec::new(),
            preserve_native_semantics: true,
            use_layout_reading_order: false,
            #[cfg(feature = "layout-detection")]
            hint_validations: Vec::new(),
            #[cfg(feature = "layout-detection")]
            page_width_pts: None,
            isolated_folio_frame: None,
            needs_classify: true,
            paragraph_gap_ys: Vec::new(),
            include_headers: true,
            include_footers: true,
            include_footnotes: true,
        },
        &heading_map,
        Some(12.0),
        &TextRepairWitnesses::default(),
    );
    let level_for = |text: &str| {
        classified
            .iter()
            .find(|paragraph| paragraph_segment_text(paragraph) == text)
            .and_then(|paragraph| paragraph.heading_level)
    };

    assert_eq!(level_for("Existing tagged section"), Some(2));
    assert_eq!(level_for("Overige en specifieke bepalingen"), Some(3));
    assert_eq!(level_for("Datalekprotocol"), None);
}

#[test]
fn should_promote_repeated_untagged_body_size_bold_sections_document_wide() {
    let mut tagged_control = heading_page(
        "Existing tagged heading",
        18.0,
        "The control page ordinary body paragraph ends here.",
    );
    tagged_control[0].assigned_role = Some(1);
    let pages = vec![
        tagged_control,
        heading_page(
            "Overige en specifieke bepalingen",
            12.0,
            "The first ordinary body paragraph ends here.",
        ),
        heading_page(
            "Beveiligingsbeleid en toezicht",
            12.0,
            "The second ordinary body paragraph ends here.",
        ),
        heading_page(
            "Aanvullende technische bepalingen",
            12.0,
            "The third ordinary body paragraph ends here.",
        ),
        heading_page(
            "Datalekprotocol",
            12.0,
            "The short-title control remains ordinary text.",
        ),
    ];

    for used_structure_tree in [false, true] {
        let document = extract_heading_test_document(pages.clone(), used_structure_tree);
        assert_eq!(
            element_kind_for(&document, "Existing tagged heading"),
            Some(crate::types::internal::ElementKind::Heading { level: 1 })
        );
        for heading in [
            "Overige en specifieke bepalingen",
            "Beveiligingsbeleid en toezicht",
            "Aanvullende technische bepalingen",
        ] {
            assert_eq!(
                element_kind_for(&document, heading),
                Some(crate::types::internal::ElementKind::Heading { level: 3 }),
                "a repeated whole-line bold body-size convention must classify {heading:?} as H3"
            );
        }
        assert_eq!(
            element_kind_for(&document, "Datalekprotocol"),
            Some(crate::types::internal::ElementKind::Paragraph),
            "the existing one-word body-size ambiguity guard must remain intact"
        );
    }
}

/// 1004.1028 and 2026-14578 set every section title in bold at body size and have no
/// other heading; one- and two-word titles (`Introduction`, `Small Numbers`) were
/// below the three-word floor, so neither document emitted a single heading.
#[test]
fn should_promote_short_body_size_titles_to_h2_in_a_headingless_document() {
    let mut pages: Vec<_> = ["Introduction", "Results", "Discussion", "Small Numbers"]
        .into_iter()
        .map(|title| headingless_section(title, &format!("The {title} section opens with ordinary body text.")))
        .collect();

    promote_repeated_body_size_bold_headings(&mut pages, Some(12.0));

    for page in &pages {
        assert_eq!(
            page[0].heading_level,
            Some(2),
            "{:?} is a section title of a document with no other heading",
            paragraph_text_raw(&page[0])
        );
        assert_eq!(page[1].heading_level, None);
    }
}

/// 2026-14578: the body under `Summary of Request` runs on from the foot of the first column
/// into the top of the second, so its block spans the page's height and overlapped the
/// title's own row; the same-row guard read the title as a run-in label.
#[test]
fn should_promote_a_title_whose_body_runs_on_into_the_next_column() {
    let section = |title: &str| {
        let mut heading = body_size_paragraph_with_bbox(title, true, None, (45.0, 540.0, 200.0, 552.0));
        heading.lines[0].segments[0].baseline_y = 540.0;
        let mut body = body_size_paragraph_with_bbox(
            "On October 31 NMFS received a request from TPWD for a rulemaking",
            false,
            None,
            (45.0, 525.0, 400.0, 712.0),
        );
        body.lines[0].segments[0].x = 54.0;
        body.lines[0].segments[0].baseline_y = 525.0;
        let mut next_column = body.lines[0].clone();
        next_column.segments[0].text = "and associated five-year letter of authorization.".to_string();
        next_column.segments[0].x = 222.0;
        next_column.segments[0].baseline_y = 700.0;
        body.lines.push(next_column);
        vec![heading, body]
    };
    let mut pages: Vec<_> = [
        "Summary of Request",
        "Description of the Activity",
        "Comments and Responses",
    ]
    .into_iter()
    .map(section)
    .collect();
    let mut run_in = body_size_paragraph_with_bbox("Bold Run In Label", true, None, (45.0, 400.0, 150.0, 412.0));
    run_in.lines[0].segments[0].baseline_y = 400.0;
    let mut same_row_body = body_size_paragraph_with_bbox(
        "continues on the same row as the label and then wraps below it",
        false,
        None,
        (45.0, 380.0, 400.0, 412.0),
    );
    same_row_body.lines[0].segments[0].x = 160.0;
    same_row_body.lines[0].segments[0].baseline_y = 400.0;
    pages.push(vec![run_in, same_row_body]);

    promote_repeated_body_size_bold_headings(&mut pages, Some(12.0));

    for page in &pages[..3] {
        assert_eq!(page[0].heading_level, Some(2), "{:?}", paragraph_text_raw(&page[0]));
    }
    assert_eq!(
        pages[3][0].heading_level, None,
        "a label whose body's first line shares its row is still a run-in label"
    );
}

/// 2026-14578 sets five section titles on two lines of its narrow columns
/// (`Summary of Major Provisions Within` / `the Rule`); a one-line test never admitted them.
#[test]
fn should_promote_a_body_size_bold_title_wrapped_onto_two_lines() {
    let wrapped = |first: &str, second: &str| {
        let mut heading = body_size_paragraph_with_bbox(first, true, None, (72.0, 688.0, 272.0, 712.0));
        let mut tail = heading.lines[0].clone();
        tail.segments[0].text = second.to_string();
        heading.lines.push(tail);
        heading.text = format!("{first} {second}");
        heading.word_count = heading.text.split_whitespace().count();
        vec![
            heading,
            body_size_paragraph_with_bbox(
                "The following is a summary of the major provisions of this rule.",
                false,
                None,
                (72.0, 600.0, 472.0, 680.0),
            ),
        ]
    };
    let mut pages = vec![
        wrapped("Summary of Major Provisions Within", "the Rule"),
        wrapped("Negligible Impact Analysis and", "Determination"),
        wrapped("Unmitigable Adverse Impact Analysis", "and Determination"),
    ];
    let mut five_lines = wrapped("A bold block set", "over five lines");
    for text in ["runs past", "a wrapped", "title's length"] {
        let mut more = five_lines[0].lines[0].clone();
        more.segments[0].text = text.to_string();
        five_lines[0].lines.push(more);
    }
    pages.push(five_lines);
    // pdfa_001: bold form labels from two rows of a grid join into one paragraph.
    let mut shifted_rows = wrapped("Building Name McAuley Wing", "Type of Service Provided");
    shifted_rows[0].lines[0].segments[0].x = 405.0;
    shifted_rows[0].lines[1].segments[0].x = 81.0;
    pages.push(shifted_rows);
    let mut column_labels = wrapped("Pediatric Care", "Nursery Unit");
    let mut beside = column_labels[0].lines[0].segments[0].clone();
    beside.text = "intensive Care Newborn".to_string();
    beside.x = column_labels[0].lines[0].segments[0].x + 200.0;
    column_labels[0].lines[0].segments.push(beside);
    pages.push(column_labels);

    promote_repeated_body_size_bold_headings(&mut pages, Some(12.0));

    for page in &pages[..3] {
        assert_eq!(page[0].heading_level, Some(2), "{:?}", paragraph_text_raw(&page[0]));
    }
    assert_eq!(
        pages[3][0].heading_level, None,
        "five bold lines are a block, not a title"
    );
    assert_eq!(
        (pages[4][0].heading_level, pages[5][0].heading_level),
        (None, None),
        "two bold rows that start apart or hold a column gutter are form labels, not a wrapped title"
    );
}

/// Joining two adjacent bold paragraphs is part of promoting them: a pair that does not
/// become a heading keeps its own paragraphs.
#[test]
fn should_keep_adjacent_bold_paragraphs_apart_when_their_join_is_not_promoted() {
    let wrapped_pair = || {
        vec![
            bold_title_paragraph(&["Negligible Impact Analysis and"], 45.0, 700.0),
            bold_title_paragraph(&["Determination"], 45.0, 686.8),
        ]
    };
    let with_body = || {
        let mut page = wrapped_pair();
        page.push(body_below(54.0, 660.0));
        page
    };

    let mut too_few_signals = vec![with_body()];
    promote_repeated_body_size_bold_headings(&mut too_few_signals, Some(12.0));
    assert_eq!(too_few_signals[0].len(), 3, "nothing is promoted, so nothing is joined");
    assert!(
        too_few_signals[0]
            .iter()
            .all(|paragraph| paragraph.heading_level.is_none())
    );

    let mut pages = vec![with_body(), with_body(), with_body(), wrapped_pair()];
    promote_repeated_body_size_bold_headings(&mut pages, Some(12.0));
    for page in &pages[..3] {
        assert_eq!(page.len(), 2, "a promoted wrapped title is joined");
        assert_eq!(
            paragraph_text_raw(&page[0]),
            "Negligible Impact Analysis and Determination"
        );
        assert!(page[0].heading_level.is_some());
    }
    assert_eq!(pages[3].len(), 2, "a pair with no body to open stays two paragraphs");
    assert!(pages[3].iter().all(|paragraph| paragraph.heading_level.is_none()));
}

/// 2026-13845 sets its roman-numbered section titles in bold at body size and wraps them over
/// up to four lines of a narrow column. The line grouper ends a paragraph after the numbered
/// line, so `IV. Proposed Action and Request for` was promoted alone with `Public Comment`
/// left as bold prose, and the three-line `III.` title was refused for its line count.
#[test]
fn should_promote_a_bold_title_wrapped_over_several_lines_with_its_full_text() {
    let mut pages = vec![
        vec![
            bold_title_paragraph(&["II. Clean Air Act Procedural and"], 45.0, 700.0),
            bold_title_paragraph(
                &[
                    "Administrative Requirements for SIP",
                    "Submittals and Criteria for Approval of",
                    "Revised Budgets",
                ],
                45.0,
                686.8,
            ),
            body_below(54.0, 640.0),
        ],
        vec![
            bold_title_paragraph(
                &[
                    "III. Revised Motor Vehicle Emissions",
                    "Budgets for the 2008 8-Hour Ozone",
                    "Standard",
                ],
                399.0,
                700.0,
            ),
            body_below(408.0, 650.0),
        ],
        vec![
            bold_title_paragraph(&["IV. Proposed Action and Request for"], 399.0, 700.0),
            bold_title_paragraph(&["Public Comment"], 399.0, 686.8),
            body_below(408.0, 660.0),
        ],
        vec![
            bold_title_paragraph(&["Summary of Request."], 45.0, 700.0),
            bold_title_paragraph(&["Bold label below it:"], 45.0, 686.8),
            body_below(54.0, 660.0),
        ],
    ];

    promote_repeated_body_size_bold_headings(&mut pages, Some(12.0));

    let headings: Vec<String> = pages
        .iter()
        .flatten()
        .filter(|paragraph| paragraph.heading_level.is_some())
        .map(paragraph_text_raw)
        .collect();
    assert_eq!(
        headings,
        [
            "II. Clean Air Act Procedural and Administrative Requirements for SIP Submittals and Criteria for \
             Approval of Revised Budgets",
            "III. Revised Motor Vehicle Emissions Budgets for the 2008 8-Hour Ozone Standard",
            "IV. Proposed Action and Request for Public Comment",
        ],
        "each wrapped title is one heading carrying all of its lines"
    );
    assert_eq!(
        pages[3].len(),
        3,
        "a terminated bold line does not absorb the bold line below it"
    );
}

#[test]
fn should_keep_short_bold_labels_as_text_in_a_headingless_document() {
    let mut pages: Vec<_> = ["Introduction", "Results", "Discussion"]
        .into_iter()
        .map(|title| headingless_section(title, &format!("The {title} section opens with ordinary body text.")))
        .collect();
    for label in ["Note:", "Total: 5", "C)", "Rauch III,"] {
        pages.push(headingless_section(
            label,
            "Ordinary body text follows the bold label here.",
        ));
    }
    let mut header_row = body_size_paragraph_with_bbox("Name Value", true, None, (72.0, 700.0, 340.0, 712.0));
    let mut value_cell = header_row.lines[0].segments[0].clone();
    header_row.lines[0].segments[0].text = "Name".to_string();
    header_row.lines[0].segments[0].x = 72.0;
    header_row.lines[0].segments[0].width = 30.0;
    value_cell.text = "Value".to_string();
    value_cell.x = 300.0;
    value_cell.width = 32.0;
    header_row.lines[0].segments.push(value_cell);
    pages.push(vec![
        header_row,
        body_size_paragraph_with_bbox("Alice Smith 42 Engineering", false, None, (72.0, 600.0, 472.0, 690.0)),
    ]);
    for _ in 0..3 {
        pages.push(headingless_section(
            "Federal Register",
            "Rules and regulations continue in ordinary body text.",
        ));
    }

    promote_repeated_body_size_bold_headings(&mut pages, Some(12.0));

    assert!(pages[..3].iter().all(|page| page[0].heading_level == Some(2)));
    for page in &pages[3..] {
        assert_eq!(
            page[0].heading_level,
            None,
            "{:?} is a label, a table header row or a running label, not a section title",
            paragraph_text_raw(&page[0])
        );
    }
}

/// A short line indented far right and 17 pt above a lower-case paragraph stays apart: the gap is
/// 1.4 line pitches and the ordinary leading threshold is 1.5.
#[test]
fn compute_paragraph_gap_ys_breaks_a_short_indented_line_at_seventeen_points() {
    let mut short = seg_at("Summary of results", 432.0, 342.0, 10.0, false);
    short.width = 76.0;
    let segments = vec![
        short,
        seg_at(
            "for the first harbour and the best lamps, which the",
            315.0,
            325.0,
            10.0,
            false,
        ),
        seg_at(
            "keeper put into five groups, and those of group",
            315.0,
            313.0,
            10.0,
            false,
        ),
    ];
    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 1, "one gap above the paragraph: {gaps:?}");
}

/// A full-width line whose next line sits close, as before a subscript, is not a short line:
/// the indentation gap and pitch ratio alone must not split it.
#[test]
fn compute_paragraph_gap_ys_keeps_a_full_line_before_a_close_line_together() {
    let mut full = seg_at(
        "The value is considerably less than the limit given",
        120.0,
        343.0,
        10.0,
        false,
    );
    full.width = 300.0;
    let mut below = seg_at("in the table, and this sentence goes on", 315.0, 335.0, 10.0, false);
    below.width = 320.0;
    let segments = vec![full, below];
    assert!(compute_paragraph_gap_ys(&segments).is_empty());
}

/// A wrapped line at the column edge at ordinary pitch still joins the paragraph below it.
#[test]
fn compute_paragraph_gap_ys_keeps_a_wrapped_line_at_ordinary_pitch() {
    let segments = vec![
        seg_at(
            "for the first harbour and the best lamps, which the",
            315.0,
            342.0,
            10.0,
            false,
        ),
        seg_at(
            "keeper put into five groups, and those of group",
            315.0,
            330.0,
            10.0,
            false,
        ),
    ];
    assert!(compute_paragraph_gap_ys(&segments).is_empty());
}

/// A short formula fragment set at two font sizes above a wider paragraph is not a standalone
/// title line: the mixed sizes keep the gap from splitting it off (#5335).
#[test]
fn compute_paragraph_gap_ys_keeps_a_mixed_size_formula_line_before_a_wider_line_together() {
    let mut formula = seg_at("Q(h)", 432.0, 342.0, 16.0, false);
    formula.width = 42.0;
    let mut script = seg_at("1", 474.0, 343.0, 11.0, false);
    script.width = 6.0;
    let segments = vec![
        formula,
        script,
        seg_at("factorized uniform density over the signal", 315.0, 325.0, 16.0, false),
        seg_at(
            "dimensions and mapping the signal dimensions",
            315.0,
            313.0,
            16.0,
            false,
        ),
    ];
    let gaps = compute_paragraph_gap_ys(&segments);
    assert!(
        gaps.is_empty(),
        "a mixed-size formula line stays with the wider paragraph below: {gaps:?}"
    );
}

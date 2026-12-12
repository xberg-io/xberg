//! Which wrapped lines may confirm the column edge a loose run's lines fill (GH#3961).

use super::*;

/// Five one-line entries at a 23.1pt pitch, 195-205pt wide from x 56.8, ending 251.8-261.8;
/// the lowest baseline is 607.6.
fn entries() -> Vec<SegmentData> {
    vec![
        sized("Monday from eight in the morning until twelve", 56.8, 700.0, 195.0),
        sized("Tuesday from eight in the morning until six", 56.8, 676.9, 205.0),
        sized("Wednesday from eight in the morning until noon", 56.8, 653.8, 200.0),
        sized("Thursday from two in the afternoon until six", 56.8, 630.7, 198.0),
        sized("Friday from eight in the morning until eleven", 56.8, 607.6, 196.0),
    ]
}

/// The entries above a paragraph whose first line sits `distance` below the last entry, at
/// `x`, with two wrapped lines ending at 256.8, where the entries end.
fn entries_above_a_paragraph(x: f32, distance: f32) -> Vec<SegmentData> {
    let top = 607.6 - distance;
    let width = 256.8 - x;
    let mut segments = entries();
    segments.extend([
        sized("The branch offices keep the same opening", x, top, width),
        sized("hours as the main office except on all", x, top - 16.1, width),
        sized("public holidays.", x, top - 32.2, 90.0),
    ]);
    segments
}

/// Two wrapped lines of a paragraph far down the page, in another column that shares the
/// entries' left margin, end where the entries do. They do not show where the entries'
/// column ends, so the entries are not a block.
#[test]
fn compute_paragraph_gap_ys_breaks_entries_whose_edge_only_a_distant_paragraph_confirms() {
    let gaps = compute_paragraph_gap_ys(&entries_above_a_paragraph(56.8, 300.0));
    assert_eq!(
        gaps.len(),
        5,
        "one gap per 23.1pt advance and above the paragraph: {gaps:?}"
    );
}

#[test]
fn compute_paragraph_gap_ys_keeps_entries_together_with_a_paragraph_just_within_the_distance() {
    let gaps = compute_paragraph_gap_ys(&entries_above_a_paragraph(56.8, 71.5));
    assert_eq!(gaps.len(), 1, "only above the paragraph: {gaps:?}");
}

#[test]
fn compute_paragraph_gap_ys_breaks_entries_with_a_paragraph_just_beyond_the_distance() {
    let gaps = compute_paragraph_gap_ys(&entries_above_a_paragraph(56.8, 72.5));
    assert_eq!(
        gaps.len(),
        5,
        "one gap per 23.1pt advance and above the paragraph: {gaps:?}"
    );
}

#[test]
fn compute_paragraph_gap_ys_keeps_entries_together_with_a_paragraph_indented_just_within_the_column() {
    let gaps = compute_paragraph_gap_ys(&entries_above_a_paragraph(56.8 + 23.5, 30.0));
    assert_eq!(gaps.len(), 1, "only above the paragraph: {gaps:?}");
}

#[test]
fn compute_paragraph_gap_ys_breaks_entries_with_a_paragraph_indented_just_outside_the_column() {
    let gaps = compute_paragraph_gap_ys(&entries_above_a_paragraph(56.8 + 24.5, 30.0));
    assert_eq!(
        gaps.len(),
        5,
        "one gap per 23.1pt advance and above the paragraph: {gaps:?}"
    );
}

/// A paragraph ending at 256.8, the entries, and below them lines set across two columns
/// whose wrapped lines end at `end`. The entries reach 205pt past x 56.8, so their column ends
/// at most 410pt past it, at 466.8.
fn entries_between_a_paragraph_and_two_columns(end: f32) -> Vec<SegmentData> {
    let mut segments = vec![
        sized("The office opens at eight in the morning", 56.8, 720.0, 200.0),
        sized("and closes at noon on all weekdays and", 56.8, 703.9, 200.0),
        sized("public holidays.", 56.8, 687.8, 90.0),
    ];
    segments.extend(entries().into_iter().map(|mut segment| {
        segment.y -= 35.3;
        segment.baseline_y -= 35.3;
        segment
    }));
    for (y, right) in [(549.2, end), (533.1, end), (517.0, 400.0)] {
        segments.push(sized("Branch offices keep the same hours", 56.8, y, 200.0));
        segments.push(sized("Opening hours of the branches", 300.0, y, right - 300.0));
    }
    segments
}

/// Lines across two columns ending 0.8pt within the run's column confirm their edge, which
/// is wider than the paragraph's, so the entries do not fill it and break.
#[test]
fn compute_paragraph_gap_ys_measures_fill_against_lines_ending_just_within_the_column() {
    let gaps = compute_paragraph_gap_ys(&entries_between_a_paragraph_and_two_columns(466.0));
    assert_eq!(
        gaps.len(),
        6,
        "around the entries and one gap per 23.1pt advance: {gaps:?}"
    );
}

/// Lines across two columns ending 0.8pt past the run's column reach into the next one and do
/// not set its edge, so the entries fill the paragraph's edge above them and stay together.
#[test]
fn compute_paragraph_gap_ys_ignores_lines_ending_just_past_the_column() {
    let gaps = compute_paragraph_gap_ys(&entries_between_a_paragraph_and_two_columns(467.6));
    assert_eq!(gaps.len(), 2, "only around the entries: {gaps:?}");
}

/// A paragraph whose first two lines stand alone and end at 256.8, and whose lower lines share
/// their baselines with a right column that starts partway down, above the entries. The shared
/// lines end past the entries' column and drop out, but the lines above them still show its
/// edge, so the entries fill it and stay together.
#[test]
fn compute_paragraph_gap_ys_keeps_the_lines_of_a_paragraph_that_end_inside_the_column() {
    let mut segments = vec![
        sized("The office opens at eight in the morning", 56.8, 760.0, 200.0),
        sized("and closes at noon on all weekdays and", 56.8, 743.9, 200.0),
    ];
    for (y, width) in [(727.8, 200.0), (711.7, 200.0), (695.6, 90.0)] {
        segments.push(sized("on the public holidays of the year", 56.8, y, width));
        segments.push(sized("Opening hours of the branches", 300.0, y, 240.0));
    }
    segments.extend(entries().into_iter().map(|mut segment| {
        segment.y -= 27.5;
        segment.baseline_y -= 27.5;
        segment
    }));

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 1, "only above the entries: {gaps:?}");
}

/// GH#3943's g09 page as `(text, baseline, width)` from x 72: a three-line paragraph at a 16pt
/// pitch ending at 348.3 and 329.3, then four whole sentences at a 23pt pitch.
const LOOSE_PAGE: [(&str, f32, f32); 7] = [
    (
        "The office opens at eight in the morning and closes at noon on",
        720.0,
        276.3,
    ),
    (
        "weekdays. Visitors bring a valid identity card and the letter",
        704.0,
        257.3,
    ),
    ("they received by post.", 688.0, 97.3),
    (
        "Waiting times are longest on Monday, so a later day is usually quicker.",
        665.0,
        311.8,
    ),
    (
        "Appointments can be booked online, by phone, or at the front desk.",
        642.0,
        297.4,
    ),
    (
        "Parking is free for the first hour and costs a small fee after that.",
        619.0,
        278.5,
    ),
    (
        "Forms are available in the entrance hall and on the public web site.",
        596.0,
        296.2,
    ),
];

fn loose_page() -> Vec<SegmentData> {
    LOOSE_PAGE
        .iter()
        .map(|&(text, y, width)| measured(text, y, width))
        .collect()
}

/// The gaps between the four sentences of [`LOOSE_PAGE`] (658.5, 635.5 and 612.5).
fn gaps_between_the_sentences(gaps: &[f32]) -> usize {
    gaps.iter().filter(|&&gap| gap > 606.0 && gap < 662.0).count()
}

/// `text` as two segments of one line from x 72 over `width`, split after `left_words` words,
/// both set at one mean character width.
fn line_of_two_segments(text: &str, left_words: usize, y: f32, width: f32) -> [SegmentData; 2] {
    let words: Vec<&str> = text.split(' ').collect();
    let (left, right) = words.split_at(left_words);
    let (left, right) = (left.join(" "), right.join(" "));
    let char_width = width / text.chars().count() as f32;
    let right_x = 72.0 + char_width * (left.chars().count() + 1) as f32;
    let mut right_segment = measured(&right, y, 72.0 + width - right_x);
    right_segment.x = right_x;
    [
        measured(&left, y, char_width * left.chars().count() as f32),
        right_segment,
    ]
}

/// Every line of [`LOOSE_PAGE`] as two segments split after `splits[line]` words.
fn loose_page_in_two_segments(splits: [usize; 7], right_segment_first: bool) -> Vec<SegmentData> {
    LOOSE_PAGE
        .iter()
        .zip(splits)
        .flat_map(|(&(text, y, width), split)| {
            let [left, right] = line_of_two_segments(text, split, y, width);
            if right_segment_first {
                [right, left]
            } else {
                [left, right]
            }
        })
        .collect()
}

/// The sentences' lines end 11.8pt to 35.8pt past the paragraph's edge at 348.3. Two of the three
/// lines above an advance of the run end 35.7pt and 31.7pt past it, inside 15 percent of the
/// column's width (41.4pt) and outside 10 percent (27.6pt), so they still fill the column.
#[test]
fn compute_paragraph_gap_ys_lets_run_lines_end_up_to_fifteen_percent_past_the_column_edge() {
    let mut segments = loose_page();
    segments[3].width = 311.8;
    segments[4].width = 308.0;

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 1, "only above the sentences: {gaps:?}");
}

/// The line below the run's last advance is the leftmost line of the run, so it sets the run's
/// left edge: the paragraph above, which starts there, is in the run's column. The run's own
/// lines start 30pt further in, more than two line heights.
#[test]
fn compute_paragraph_gap_ys_takes_the_run_left_edge_from_the_line_below_its_last_advance() {
    let mut segments = loose_page();
    for segment in &mut segments[3..=5] {
        segment.x = 102.0;
        segment.width -= 30.0;
    }

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 1, "only above the sentences: {gaps:?}");
}

/// Each sentence ends 28pt short of the edge, so it fills only if the first word of the line
/// below would not have fit: a long word opens each of those lines, the second segment of each
/// opens with a short one that would have fit.
#[test]
fn compute_paragraph_gap_ys_asks_whether_the_first_word_of_the_next_line_fit() {
    let mut segments: Vec<SegmentData> = loose_page().into_iter().take(3).collect();
    for (text, y) in [
        (
            "Appointments can be booked online, by phone, or at the front desk.",
            665.0,
        ),
        (
            "Identification must be shown together with the letter received by post.",
            642.0,
        ),
        (
            "Registration costs a small fee that is paid at the desk on arrival.",
            619.0,
        ),
        (
            "Documentation is available in the entrance hall and on the web site.",
            596.0,
        ),
    ] {
        segments.extend(line_of_two_segments(text, 1, y, 248.0));
    }

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 1, "only above the sentences: {gaps:?}");
}

/// A line ends at its rightmost segment, whichever the content stream lists last.
#[test]
fn compute_paragraph_gap_ys_ends_a_line_at_its_rightmost_segment() {
    let segments = loose_page_in_two_segments([2, 7, 1, 3, 3, 3, 3], false);

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 1, "only above the sentences: {gaps:?}");
}

/// A line starts at its leftmost segment, whichever the content stream lists first. Lines 0 and
/// 1 would start 136pt apart at their rightmost segments.
#[test]
fn compute_paragraph_gap_ys_starts_a_line_at_its_leftmost_segment() {
    let segments = loose_page_in_two_segments([8, 1, 1, 3, 3, 3, 3], true);

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 1, "only above the sentences: {gaps:?}");
}

/// Line 1 ends in a 6pt mark, so its end sits at another size than line 0's. Neither line has a
/// second one at its size to confirm an edge, and the sentences do not fill one.
#[test]
fn compute_paragraph_gap_ys_sizes_a_line_by_its_last_segment() {
    let mut segments = loose_page();
    segments[1].width = 250.0;
    segments.push(seg_at("2", 322.0, 704.0, 6.0, false));
    segments.last_mut().expect("pushed").width = 7.3;

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps_between_the_sentences(&gaps), 3, "one gap per advance: {gaps:?}");
}

/// A two-line paragraph below the sentences advances 21.6pt, more than the leading plus half a
/// line (21pt) and less than 1.5 times the leading (24pt). That is space after, not a wrapped
/// line of the column, so its lines end where the paragraph above is not confirmed to end and
/// show no edge for the sentences to fill.
#[test]
fn compute_paragraph_gap_ys_does_not_read_a_line_advancing_beyond_the_leading_as_wrapped() {
    let mut segments = loose_page();
    segments[1].width = 228.0;
    segments.extend([
        measured("Opening hours of the branches differ by the", 556.0, 277.0),
        measured("day of the week and the public holidays of", 534.4, 268.0),
        measured("the year.", 512.8, 90.0),
    ]);

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps_between_the_sentences(&gaps), 3, "one gap per advance: {gaps:?}");
}

/// GH#3987: four short entries at a 23pt pitch below a three-line paragraph at 16pt. They end
/// far short of the column, so each advance is space after.
#[test]
fn compute_paragraph_gap_ys_breaks_short_entries_below_a_tight_paragraph() {
    let mut segments: Vec<SegmentData> = LOOSE_PAGE[..3]
        .iter()
        .map(|&(text, y, width)| measured(text, y, width))
        .collect();
    segments.extend([
        measured("Monday 8 to 12", 665.0, 70.0),
        measured("Tuesday 8 to 12", 642.0, 72.0),
        measured("Wednesday closed", 619.0, 80.0),
        measured("Thursday 8 to 12", 596.0, 76.0),
    ]);

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 4, "one gap per advance below the paragraph: {gaps:?}");
}

/// A 16pt heading, then `lines` (text, width) at 10pt and a 23pt pitch with no tighter
/// paragraph on the page: the pitch is the page's leading.
fn below_a_heading(lines: &[(&str, f32)]) -> Vec<SegmentData> {
    let mut segments = vec![seg_at("Opening hours", 72.0, 720.0, 16.0, false)];
    segments.extend(
        lines
            .iter()
            .enumerate()
            .map(|(k, &(text, width))| measured(text, 692.0 - 23.0 * k as f32, width)),
    );
    segments
}

/// GH#3987: four short entries directly below a heading are double-spaced one-line paragraphs.
#[test]
fn compute_paragraph_gap_ys_breaks_short_entries_directly_below_a_heading() {
    let segments = below_a_heading(&[
        ("Monday 8 to 12", 70.0),
        ("Tuesday 8 to 12", 72.0),
        ("Wednesday closed", 80.0),
        ("Thursday 8 to 12", 76.0),
    ]);

    let gaps = compute_paragraph_gap_ys(&segments);
    let between = gaps.iter().filter(|&&gap| (623.0..692.0).contains(&gap)).count();
    assert_eq!(between, 3, "one gap per advance between the entries: {gaps:?}");
}

/// Double-spaced prose at the entries' pitch runs to a prose measure: its lines stay one block.
#[test]
fn compute_paragraph_gap_ys_keeps_double_spaced_prose_directly_below_a_heading_together() {
    let segments = below_a_heading(&[
        ("The office opens at eight in the morning and closes at noon on", 300.0),
        (
            "Weekdays, and visitors bring a valid identity card and the letter",
            305.0,
        ),
        ("They received by post, which states the time of the appointment", 302.0),
        ("And the name of the clerk who will see them on the day.", 260.0),
    ]);

    let gaps = compute_paragraph_gap_ys(&segments);
    let between = gaps.iter().filter(|&&gap| (623.0..692.0).contains(&gap)).count();
    assert_eq!(between, 0, "no gap inside the prose: {gaps:?}");
}

/// The wrapped sentence of GH#4144: five 10pt lines at a 23pt pitch, each opening with a capital.
const WRAPPED_SENTENCE: [(&str, f32); 5] = [
    ("Alice and Bob visited Paris in", 140.0),
    ("March, London in April, and Rome", 150.0),
    ("In June. Then they returned to", 142.0),
    ("Boston, where Carol met them at", 148.0),
    ("Logan Airport on the first of July.", 158.0),
];

fn lines_at_a_23pt_pitch(lines: &[(&str, f32)], top: f32) -> Vec<SegmentData> {
    lines
        .iter()
        .enumerate()
        .map(|(k, &(text, width))| measured(text, top - 23.0 * k as f32, width))
        .collect()
}

/// GH#4144: a wrapped sentence in a narrow double-spaced column is one paragraph, with no heading.
#[test]
fn compute_paragraph_gap_ys_keeps_a_wrapped_sentence_in_a_narrow_column_together() {
    let segments = lines_at_a_23pt_pitch(&WRAPPED_SENTENCE, 720.0);

    let gaps = compute_paragraph_gap_ys(&segments);
    assert!(gaps.is_empty(), "no gap inside the sentence: {gaps:?}");
}

/// GH#4144: the same sentence below a heading is still one paragraph.
#[test]
fn compute_paragraph_gap_ys_keeps_a_wrapped_sentence_below_a_heading_together() {
    let segments = below_a_heading(&WRAPPED_SENTENCE);

    let gaps = compute_paragraph_gap_ys(&segments);
    let between = gaps.iter().filter(|&&gap| (600.0..692.0).contains(&gap)).count();
    assert_eq!(between, 0, "no gap inside the sentence: {gaps:?}");
}

/// Entries narrow enough to be entries, but with no heading above them: nothing tells them from
/// a wrapped column, so they stay together.
#[test]
fn compute_paragraph_gap_ys_keeps_short_lines_with_no_heading_above_together() {
    let segments = lines_at_a_23pt_pitch(
        &[
            ("Monday 8 to 12", 70.0),
            ("Tuesday 8 to 12", 72.0),
            ("Wednesday closed", 80.0),
            ("Thursday 8 to 12", 76.0),
        ],
        720.0,
    );

    let gaps = compute_paragraph_gap_ys(&segments);
    assert!(gaps.is_empty(), "no heading, no entries: {gaps:?}");
}

/// A line above the entries that is not larger than they are is not a heading.
#[test]
fn compute_paragraph_gap_ys_does_not_take_a_line_of_the_entries_size_for_a_heading() {
    let mut segments = vec![seg_at("Opening hours", 72.0, 720.0, 10.0, false)];
    segments.extend(lines_at_a_23pt_pitch(
        &[
            ("Monday 8 to 12", 70.0),
            ("Tuesday 8 to 12", 72.0),
            ("Wednesday closed", 80.0),
            ("Thursday 8 to 12", 76.0),
        ],
        692.0,
    ));

    let gaps = compute_paragraph_gap_ys(&segments);
    let between = gaps.iter().filter(|&&gap| (623.0..692.0).contains(&gap)).count();
    assert_eq!(between, 0, "no gap between the entries: {gaps:?}");
}

/// GH#4144: a table's first line, `Day Hours`, with no heading above the rows is not split off.
#[test]
fn compute_paragraph_gap_ys_keeps_a_table_header_line_with_its_rows() {
    let segments = lines_at_a_23pt_pitch(
        &[
            ("Day Hours", 45.0),
            ("Monday 8 to 12", 70.0),
            ("Tuesday 8 to 12", 72.0),
            ("Wednesday closed", 80.0),
            ("Thursday 8 to 12", 76.0),
        ],
        720.0,
    );

    let gaps = compute_paragraph_gap_ys(&segments);
    assert!(gaps.is_empty(), "no gap between header and rows: {gaps:?}");
}

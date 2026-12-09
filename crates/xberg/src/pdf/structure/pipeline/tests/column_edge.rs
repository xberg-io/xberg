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

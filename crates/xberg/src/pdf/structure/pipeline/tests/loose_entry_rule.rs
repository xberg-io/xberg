//! The clauses and constants of the one-line entry rule that splits a stack below a heading
//! (GH#4143), each decided alone by `short_entry_advances`.

use super::*;

/// One line of a stack: its text, left edge, width and font size.
#[derive(Clone, Copy)]
struct Spec {
    text: &'static str,
    left: f32,
    width: f32,
    size: f32,
}

const HEADING: Spec = Spec {
    text: "Opening hours",
    left: 72.0,
    width: 100.0,
    size: 16.0,
};

fn entry(text: &'static str) -> Spec {
    Spec {
        text,
        left: 72.0,
        width: 70.0,
        size: 10.0,
    }
}

fn day(name: &'static str, change: impl FnOnce(&mut Spec)) -> Spec {
    let mut spec = entry(name);
    change(&mut spec);
    spec
}

fn with_width(lines: Vec<Spec>, width: f32) -> Vec<Spec> {
    lines
        .into_iter()
        .map(|line| {
            if line.size == HEADING.size {
                line
            } else {
                Spec { width, ..line }
            }
        })
        .collect()
}

const DAYS: [&str; 5] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday"];

fn entries(count: usize) -> Vec<Spec> {
    DAYS[..count].iter().map(|&name| entry(name)).collect()
}

fn heading_then(entries: &[Spec]) -> Vec<Spec> {
    std::iter::once(HEADING).chain(entries.iter().copied()).collect()
}

fn segment(line: &Spec) -> SegmentData {
    let mut segment = seg_at(line.text, line.left, 700.0, line.size, false);
    segment.width = line.width;
    segment
}

/// The advances of `lines`: 30pt below the heading, `pitch` between entries.
fn run(lines: &[Spec], pitch: f32, block_pitch: &[usize]) -> Vec<bool> {
    run_with_tail(lines, &[], pitch, block_pitch)
}

/// [`run`] with `tail` set as further segments of the last line, left to right.
fn run_with_tail(lines: &[Spec], tail: &[Spec], pitch: f32, block_pitch: &[usize]) -> Vec<bool> {
    let segments: Vec<SegmentData> = lines.iter().chain(tail).map(segment).collect();
    let mut bands: Vec<LineBand> = (0..lines.len())
        .map(|index| LineBand {
            top: 0.0,
            bottom: 0.0,
            height: 10.0,
            monospace: false,
            anchor_y: 0.0,
            first: index,
            last: index,
            members: vec![index],
        })
        .collect();
    if let Some(band) = bands.last_mut() {
        band.members.extend(lines.len()..segments.len());
        band.last = segments.len() - 1;
    }
    let mut advances = vec![pitch; lines.len() - 1];
    advances[0] = 30.0;
    let mut at_block_pitch = vec![false; advances.len()];
    for &index in block_pitch {
        at_block_pitch[index] = true;
    }
    super::super::loose_entries::short_entry_advances(&bands, &segments, &advances, &at_block_pitch)
}

fn stack(lines: &[Spec]) -> Vec<bool> {
    run(lines, 23.0, &[])
}

/// Heading, four entries, and a fifth line decided by the clause under test.
fn five_entries_ending_in(last: impl FnOnce(&mut Spec)) -> Vec<Spec> {
    let mut lines = heading_then(&entries(4));
    lines.push(day("Friday", last));
    lines
}

const FOUR_ADVANCES: [bool; 5] = [false, true, true, true, true];
const THREE_ADVANCES: [bool; 5] = [false, true, true, true, false];

#[test]
fn splits_four_entries_below_a_heading() {
    assert_eq!(stack(&heading_then(&entries(4))), [false, true, true, true]);
}

#[test]
fn a_line_that_opens_in_lowercase_is_not_an_entry() {
    let lines = heading_then(&[
        entry("Monday"),
        day("tuesday", |_| {}),
        entry("Wednesday"),
        entry("Thursday"),
    ]);
    assert_eq!(stack(&lines), [false; 4]);
}

#[test]
fn a_lowercase_line_ends_the_stack_before_it() {
    let lines = five_entries_ending_in(|spec| spec.text = "friday");
    assert_eq!(stack(&lines), THREE_ADVANCES);
}

#[test]
fn entries_of_one_size_within_half_a_point_stay_a_stack() {
    assert_eq!(stack(&five_entries_ending_in(|spec| spec.size = 10.45)), FOUR_ADVANCES);
}

#[test]
fn an_entry_half_a_point_larger_is_not_at_the_stack_size() {
    assert_eq!(stack(&five_entries_ending_in(|spec| spec.size = 10.5)), THREE_ADVANCES);
}

#[test]
fn entries_whose_left_edges_differ_by_half_a_font_size_stay_a_stack() {
    assert_eq!(stack(&five_entries_ending_in(|spec| spec.left = 77.0)), FOUR_ADVANCES);
}

#[test]
fn an_entry_beyond_half_a_font_size_from_the_left_edge_is_not_in_the_stack() {
    assert_eq!(stack(&five_entries_ending_in(|spec| spec.left = 77.1)), THREE_ADVANCES);
    let mut lines = heading_then(&entries(3));
    lines.push(day("Thursday", |spec| spec.left = 77.1));
    assert_eq!(stack(&lines), [false; 4], "three advances need four aligned entries");
}

#[test]
fn left_edges_are_compared_to_the_line_above_not_to_the_first_entry() {
    let lines = heading_then(&[
        day("Monday", |_| {}),
        day("Tuesday", |spec| spec.left = 76.0),
        day("Wednesday", |spec| spec.left = 80.0),
        day("Thursday", |spec| spec.left = 84.0),
    ]);
    assert_eq!(stack(&lines), [false, true, true, true]);
}

#[test]
fn an_advance_at_the_pitch_of_a_block_is_not_a_step() {
    let lines = heading_then(&entries(5));
    assert_eq!(run(&lines, 23.0, &[]), FOUR_ADVANCES);
    assert_eq!(run(&lines, 23.0, &[3]), [false; 5], "a run of two and a run of one");
    assert_eq!(run(&lines, 23.0, &[4]), THREE_ADVANCES);
}

#[test]
fn a_stack_needs_three_advances() {
    assert_eq!(stack(&heading_then(&entries(3))), [false; 3]);
    assert_eq!(stack(&heading_then(&entries(4))), [false, true, true, true]);
}

#[test]
fn an_advance_of_two_font_sizes_is_double_spacing() {
    assert_eq!(run(&heading_then(&entries(4)), 20.0, &[]), [false, true, true, true]);
}

#[test]
fn an_advance_under_two_font_sizes_is_not_double_spacing() {
    assert_eq!(run(&heading_then(&entries(4)), 19.9, &[]), [false; 4]);
}

#[test]
fn entries_under_twelve_font_sizes_wide_are_entries() {
    let lines = with_width(heading_then(&entries(4)), 119.0);
    assert_eq!(stack(&lines), [false, true, true, true]);
}

#[test]
fn entries_twelve_font_sizes_wide_run_to_a_measure() {
    let lines = with_width(heading_then(&entries(4)), 120.0);
    assert_eq!(stack(&lines), [false; 4]);
}

#[test]
fn a_line_a_quarter_larger_than_the_entries_is_their_heading() {
    let mut lines = heading_then(&entries(4));
    lines[0].size = 12.5;
    assert_eq!(stack(&lines), [false, true, true, true]);
}

#[test]
fn a_line_under_a_fifth_larger_than_the_entries_is_not_their_heading() {
    let mut lines = heading_then(&entries(4));
    lines[0].size = 11.5;
    assert_eq!(stack(&lines), [false; 4]);
}

#[test]
fn a_stack_at_the_top_of_the_page_has_no_heading_above() {
    assert_eq!(stack(&entries(4)), [false; 3]);
}

#[test]
fn only_the_line_directly_above_the_stack_can_be_its_heading() {
    let lines = vec![
        HEADING,
        entry("Introduction"),
        entry("Monday"),
        entry("Tuesday"),
        entry("Wednesday"),
        entry("Thursday"),
    ];
    assert_eq!(run(&lines, 23.0, &[]), FOUR_ADVANCES);
    assert_eq!(run(&lines, 23.0, &[1]), [false; 5]);
}

#[test]
fn marks_each_stack_with_its_own_heading_and_nothing_between() {
    let mut lines = heading_then(&entries(4));
    lines.extend(heading_then(&entries(4)));
    assert_eq!(stack(&lines), [false, true, true, true, false, false, true, true, true]);
}

fn texts(texts: [&'static str; 4]) -> Vec<Spec> {
    heading_then(&texts.map(entry))
}

#[test]
fn a_stack_whose_last_line_alone_ends_a_sentence_is_prose() {
    for last in ["Some cheese.", "Some cheese?", "Some cheese!", "Or \"cheese.\""] {
        let lines = texts(["Alice walked", "Then Carol", "Later Dave", last]);
        assert_eq!(stack(&lines), [false; 4], "{last}");
    }
}

#[test]
fn a_full_stop_on_an_earlier_line_does_not_make_the_last_line_a_sentence() {
    let lines = texts(["Alice walked.", "Then Carol", "Later Dave", "Some cheese"]);
    assert_eq!(stack(&lines), [false, true, true, true]);
}

#[test]
fn entries_that_all_end_with_a_full_stop_stay_a_stack() {
    let lines = texts(["Open Monday.", "Open Tuesday.", "Open Friday.", "Open Sunday."]);
    assert_eq!(stack(&lines), [false, true, true, true]);
}

#[test]
fn a_last_name_like_entry_ending_outside_the_abbreviation_list_does_not_end_a_sentence() {
    for last in [
        "Umbrella Pty.",
        "Umbrella Intl.",
        "Hooli.",
        "Umbrella Plc.",
        "Umbrella (Pty.)",
    ] {
        let lines = texts(["Acme Holdings", "Globex Industries", "Initech Systems", last]);
        assert_eq!(stack(&lines), [false, true, true, true], "{last}");
    }
}

#[test]
fn a_stack_ending_in_a_sentence_with_a_lowercase_word_is_still_prose() {
    let lines = texts(["Acme Holdings", "Globex Industries", "Initech Systems", "Some cheese."]);
    assert_eq!(stack(&lines), [false; 4]);
}

#[test]
fn a_last_line_ending_in_an_abbreviation_does_not_end_a_sentence() {
    let lines = texts(["Monday closed", "Tuesday closed", "Friday closed", "Sunday 9 p.m."]);
    assert_eq!(stack(&lines), [false, true, true, true]);
}

#[test]
fn a_last_line_ending_in_a_name_or_address_abbreviation_does_not_end_a_sentence() {
    for last in ["Hooli Inc.", "Baker St.", "And so on, etc.", "John Doe JR."] {
        let lines = texts(["Acme", "Globex", "Initech", last]);
        assert_eq!(stack(&lines), [false, true, true, true], "{last}");
    }
}

/// A segment of the last line starting `gap` points after a first segment 40 points wide.
fn after_forty_points(text: &'static str, gap: f32) -> Spec {
    Spec {
        text,
        left: 112.0 + gap,
        width: 10.0,
        ..entry(text)
    }
}

#[test]
fn a_closing_quote_in_its_own_segment_does_not_hide_the_end_of_a_sentence() {
    let mut lines = texts(["Alice walked", "Then Carol", "Later Dave", "Or \"cheese."]);
    lines[4].width = 40.0;
    let tail = [after_forty_points("\"", 0.0)];
    assert_eq!(run_with_tail(&lines, &tail, 23.0, &[]), [false; 4]);
}

#[test]
fn an_abbreviation_split_from_its_full_stop_does_not_end_a_sentence() {
    let mut lines = texts(["Acme", "Globex", "Initech", "Hooli Inc"]);
    lines[4].width = 40.0;
    let tail = [after_forty_points(".", 0.0)];
    assert_eq!(run_with_tail(&lines, &tail, 23.0, &[]), [false, true, true, true]);
}

#[test]
fn an_italic_full_stop_touching_an_abbreviation_does_not_end_a_sentence() {
    let mut lines = texts(["Acme", "Globex", "Initech", "Hooli Inc"]);
    lines[4].width = 40.0;
    let mut tail = segment(&after_forty_points(".", 0.0));
    tail.is_italic = true;
    let segments: Vec<SegmentData> = lines.iter().map(segment).chain([tail]).collect();
    let line = LineBand {
        top: 0.0,
        bottom: 0.0,
        height: 10.0,
        monospace: false,
        anchor_y: 0.0,
        first: 4,
        last: 5,
        members: vec![4, 5],
    };
    assert_eq!(super::super::loose_entries::line_text(&line, &segments), "Hooli Inc.");
}

#[test]
fn line_text_reads_members_from_left_to_right() {
    let mut lines = texts(["Acme", "Globex", "Initech", "Hooli Inc"]);
    lines[4].width = 40.0;
    let tail = segment(&after_forty_points(".", 0.0));
    let segments: Vec<SegmentData> = lines.iter().map(segment).chain([tail]).collect();
    let line = LineBand {
        top: 0.0,
        bottom: 0.0,
        height: 10.0,
        monospace: false,
        anchor_y: 0.0,
        first: 4,
        last: 5,
        members: vec![5, 4],
    };
    assert_eq!(super::super::loose_entries::line_text(&line, &segments), "Hooli Inc.");
}

#[test]
fn a_last_line_set_in_two_runs_is_read_whole_from_the_page_segments() {
    let run = |text: &str, x: f32, y: f32, size: f32, width: f32| {
        let mut segment = seg_at(text, x, y, size, false);
        segment.width = width;
        segment
    };
    let mut segments = vec![run("Opening hours", 72.0, 760.0, 16.0, 100.0)];
    for (index, text) in ["Acme", "Globex", "Initech"].into_iter().enumerate() {
        segments.push(run(text, 72.0, 730.0 - 23.0 * index as f32, 10.0, 70.0));
    }
    segments.push(run("Hooli Inc", 72.0, 661.0, 10.0, 40.0));
    segments.push(run(".", 112.0, 661.0, 10.0, 3.0));
    let entries = compute_paragraph_gap_ys(&segments).len();
    segments[4].text = "Some cheese".into();
    let sentence = compute_paragraph_gap_ys(&segments).len();
    assert_eq!((entries, sentence), (4, 1));
}

#[test]
fn an_abbreviation_in_its_own_segment_after_a_word_gap_does_not_end_a_sentence() {
    let mut lines = texts(["Acme", "Globex", "Initech", "Hooli"]);
    lines[4].width = 40.0;
    let tail = [after_forty_points("Inc.", 3.0)];
    assert_eq!(run_with_tail(&lines, &tail, 23.0, &[]), [false, true, true, true]);
}

#[test]
fn an_abbreviation_inside_an_opening_wrapper_does_not_end_a_sentence() {
    for last in [
        "Hooli (Inc.)",
        "Hooli (Inc.",
        "Hooli \"Inc.\"",
        "Hooli \u{201c}Co.\u{201d}",
    ] {
        let lines = texts(["Acme", "Globex", "Initech", last]);
        assert_eq!(stack(&lines), [false, true, true, true], "{last}");
    }
}

#[test]
fn a_sentence_inside_a_wrapper_still_ends_a_sentence() {
    for last in ["Some cheese (Cheese.)", "Some cheese (really.)"] {
        let lines = texts(["Alice walked", "Then Carol", "Later Dave", last]);
        assert_eq!(stack(&lines), [false; 4], "{last}");
    }
}

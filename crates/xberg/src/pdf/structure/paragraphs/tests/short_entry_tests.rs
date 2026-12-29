//! The clauses and constants of the one-line entry rule in the continuation merge (GH#4143):
//! which paragraphs are entries of a stack that the paragraph after them does not continue.

use super::super::short_entry::{entries_not_continued, line_stands_apart, wrapped_lines};
use super::{PdfParagraph, make_body_paragraph_at, merge_continuation_paragraphs_with_gaps};

/// A one-line paragraph at an exact position and size.
fn at(text: &str, x: f32, width: f32, size: f32, baseline_y: f32) -> PdfParagraph {
    let mut paragraph = make_body_paragraph_at(text, size, baseline_y);
    paragraph.lines[0].segments[0].x = x;
    paragraph.lines[0].segments[0].width = width;
    paragraph
}

const DAYS: [&str; 5] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday"];

/// `count` entries at 10pt, 23pt apart from x 72, each `width` wide.
fn entries(count: usize, width: f32) -> Vec<PdfParagraph> {
    DAYS[..count]
        .iter()
        .enumerate()
        .map(|(k, day)| at(day, 72.0, width, 10.0, 700.0 - 23.0 * k as f32))
        .collect()
}

/// A paragraph of `lines` full-width lines at `x`, ending `right` points from the left edge.
fn wrapped(lines: usize, x: f32, right: f32) -> PdfParagraph {
    let mut paragraph = at("Visitors bring a valid card and", x, right - x, 10.0, 800.0);
    for k in 1..lines {
        paragraph.lines.extend(
            at(
                "the letter they received by post",
                x,
                right - x,
                10.0,
                800.0 - 12.0 * k as f32,
            )
            .lines,
        );
    }
    paragraph
}

fn stacked(paragraphs: &[PdfParagraph]) -> Vec<bool> {
    entries_not_continued(paragraphs, &wrapped_lines(paragraphs))
}

#[test]
fn four_short_entries_at_one_size_and_left_edge_are_a_stack() {
    assert_eq!(stacked(&entries(4, 80.0)), [true, true, true, false]);
}

#[test]
fn three_entries_are_not_a_stack() {
    assert_eq!(stacked(&entries(3, 80.0)), [false; 3]);
}

#[test]
fn a_stack_may_go_on_past_four_entries() {
    assert_eq!(stacked(&entries(5, 80.0)), [true, true, true, true, false]);
}

#[test]
fn an_entry_that_opens_in_lowercase_ends_the_stack_before_it() {
    let mut paragraphs = entries(4, 80.0);
    paragraphs[2] = at("wednesday", 72.0, 80.0, 10.0, 654.0);
    assert_eq!(stacked(&paragraphs), [false; 4]);
}

#[test]
fn an_entry_half_a_point_larger_is_not_at_the_stack_size() {
    let mut paragraphs = entries(4, 80.0);
    paragraphs[3] = at("Thursday", 72.0, 80.0, 10.5, 631.0);
    assert_eq!(stacked(&paragraphs), [false; 4]);
}

#[test]
fn entries_within_half_a_point_of_one_size_are_one_stack() {
    let mut paragraphs = entries(4, 80.0);
    paragraphs[3] = at("Thursday", 72.0, 80.0, 10.45, 631.0);
    assert_eq!(stacked(&paragraphs), [true, true, true, false]);
}

#[test]
fn an_entry_half_a_font_size_from_the_left_edge_is_in_the_stack() {
    let mut paragraphs = entries(4, 80.0);
    paragraphs[3] = at("Thursday", 77.0, 80.0, 10.0, 631.0);
    assert_eq!(stacked(&paragraphs), [true, true, true, false]);
}

#[test]
fn an_entry_beyond_half_a_font_size_from_the_left_edge_is_not_in_the_stack() {
    let mut paragraphs = entries(4, 80.0);
    paragraphs[3] = at("Thursday", 77.1, 80.0, 10.0, 631.0);
    assert_eq!(stacked(&paragraphs), [false; 4]);
}

#[test]
fn an_entry_of_two_lines_is_not_an_entry() {
    let mut paragraphs = entries(4, 80.0);
    paragraphs[1]
        .lines
        .extend(at("until noon", 72.0, 50.0, 10.0, 666.0).lines);
    assert_eq!(stacked(&paragraphs), [false; 4]);
}

#[test]
fn an_entry_under_twenty_font_sizes_wide_is_short_without_a_column_to_measure() {
    assert_eq!(stacked(&entries(4, 199.0)), [true, true, true, false]);
}

#[test]
fn an_entry_twenty_font_sizes_wide_is_not_short_without_a_column_to_measure() {
    assert_eq!(stacked(&entries(4, 200.0)), [false; 4]);
}

/// A paragraph of three lines that fill a column from `x` to 400 comes first.
fn below_a_column(x: f32, width: f32) -> Vec<PdfParagraph> {
    let mut paragraphs = vec![wrapped(3, x, 400.0)];
    paragraphs.extend(entries(4, width));
    paragraphs
}

#[test]
fn entries_wider_than_a_prose_measure_end_short_of_a_column_that_runs_further() {
    assert_eq!(stacked(&below_a_column(72.0, 250.0)), [false, true, true, true, false]);
}

#[test]
fn an_entry_ending_two_font_sizes_short_of_the_column_edge_is_not_short() {
    assert_eq!(stacked(&below_a_column(72.0, 308.0)), [false; 5]);
}

#[test]
fn an_entry_ending_just_over_two_font_sizes_short_of_the_column_edge_is_short() {
    assert_eq!(stacked(&below_a_column(72.0, 307.9)), [false, true, true, true, false]);
}

#[test]
fn a_column_needs_two_wrapped_lines_to_show_its_edge() {
    let mut paragraphs = vec![wrapped(2, 72.0, 400.0)];
    paragraphs.extend(entries(4, 250.0));
    assert_eq!(stacked(&paragraphs), [false; 5]);
}

#[test]
fn wrapped_lines_two_font_sizes_left_of_the_entries_are_in_their_column() {
    assert_eq!(stacked(&below_a_column(92.0, 250.0)), [false, true, true, true, false]);
}

#[test]
fn wrapped_lines_beyond_two_font_sizes_from_the_entries_are_not_in_their_column() {
    assert_eq!(stacked(&below_a_column(92.5, 250.0)), [false; 5]);
}

/// Unpunctuated entries in the order of the page, each `PITCH` apart.
fn merged(paragraphs: Vec<PdfParagraph>) -> Vec<PdfParagraph> {
    let gaps: Vec<f32> = (0..paragraphs.len().saturating_sub(1))
        .map(|k| 700.0 - 23.0 * (k as f32 + 0.5))
        .collect();
    let mut paragraphs = paragraphs;
    merge_continuation_paragraphs_with_gaps(&mut paragraphs, &gaps);
    paragraphs
}

#[test]
fn a_stack_of_short_entries_set_apart_by_gaps_stays_four_paragraphs() {
    assert_eq!(merged(entries(4, 80.0)).len(), 4);
}

#[test]
fn a_stack_of_three_short_entries_is_joined_across_its_gaps() {
    assert_eq!(merged(entries(3, 80.0)).len(), 1);
}

#[test]
fn lines_that_run_to_a_prose_measure_are_joined_across_gaps() {
    assert_eq!(merged(entries(4, 250.0)).len(), 1);
}

/// A paragraph of full-width lines at `x`, 12pt apart, whose first baseline is `baseline_y`.
fn paragraph_below(text: &str, x: f32, right: f32, baseline_y: f32) -> PdfParagraph {
    let mut paragraph = at(text, x, right - x, 10.0, baseline_y);
    paragraph.lines.extend(
        at(
            "data into five groups, and the best data are those",
            x,
            right - x,
            10.0,
            baseline_y - 12.0,
        )
        .lines,
    );
    paragraph
}

/// #5160: a line set apart above a paragraph was joined with it.
#[test]
fn a_short_line_set_apart_above_a_paragraph_stays_apart() {
    let below = || paragraph_below("In arriving at these formulae, the author put the", 315.0, 515.0, 322.0);
    for x in [439.0, 375.0, 315.0] {
        let line = at("Summary of results", x, 76.0, 10.0, 342.0);
        assert!(line_stands_apart(&line, &below()), "{x}");
        let mut paragraphs = vec![line, below()];
        merge_continuation_paragraphs_with_gaps(&mut paragraphs, &[]);
        assert_eq!(paragraphs.len(), 2, "{x}");
    }
    for below_first in [
        "In arriving at these formulae",
        "for the first harbour and the best lamps",
    ] {
        for gap in [17.0, 20.0] {
            let line = at("Summary of results", 432.0, 76.0, 10.0, 342.0);
            let next = paragraph_below(below_first, 315.0, 515.0, 342.0 - gap);
            assert!(
                line_stands_apart(&line, &next),
                "{below_first:?} at {gap} pt must stay apart"
            );
        }
    }
}

#[test]
fn a_line_that_the_paragraph_below_goes_on_with_does_not_stand_apart() {
    let upper = "Arriving at these formulae, the author put the";
    let apart = |line: PdfParagraph, below: PdfParagraph| line_stands_apart(&line, &below);
    let short = |baseline: f32| at("Summary of results", 439.0, 76.0, 10.0, baseline);
    let full = at(
        "In the report of the year before that, which",
        315.0,
        198.0,
        10.0,
        342.0,
    );
    let indented = at("In the report of the year before that,", 330.0, 180.0, 10.0, 342.0);

    assert!(
        !apart(full.clone(), paragraph_below(upper, 315.0, 515.0, 322.0)),
        "no room for the next word"
    );
    assert!(
        !apart(indented, paragraph_below(upper, 315.0, 515.0, 322.0)),
        "a first-line indent"
    );
    assert!(
        !apart(short(334.0), paragraph_below(upper, 315.0, 515.0, 322.0)),
        "one line pitch above"
    );
    assert!(
        !apart(full.clone(), paragraph_below("arriving at these", 315.0, 515.0, 322.0)),
        "a wrapped line at the column edge goes on in lowercase"
    );
    assert!(
        !apart(short(342.0), at(upper, 315.0, 200.0, 10.0, 322.0)),
        "one line below shows no pitch"
    );
}

#[test]
fn a_mixed_size_formula_line_does_not_stand_apart() {
    let mut line = at("Q(h) 1", 432.0, 48.0, 16.0, 342.0);
    let mut script = line.lines[0].segments[0].clone();
    line.lines[0].segments[0].text = "Q(h)".to_string();
    line.lines[0].segments[0].width = 42.0;
    script.text = "1".to_string();
    script.x = 474.0;
    script.width = 6.0;
    script.height = 11.0;
    script.font_size = 11.0;
    line.lines[0].segments.push(script);
    let next = paragraph_below("factorized uniform density over the signal", 315.0, 515.0, 325.0);
    assert!(
        !line_stands_apart(&line, &next),
        "a formula line mixing base and script sizes does not stand apart"
    );
}

#[test]
fn a_mixed_size_running_header_stands_apart() {
    let next = paragraph_below("In most general applications", 315.0, 515.0, 325.0);
    for title in ["Perfect Hash Fns", "STRENGTH REDUCTION"] {
        let mut line = at(title, 432.0, 76.0, 16.0, 342.0);
        let mut number = line.lines[0].segments[0].clone();
        number.text = "1".to_string();
        number.x = 508.0;
        number.width = 6.0;
        number.height = 11.0;
        number.font_size = 11.0;
        line.lines[0].segments.push(number);
        assert!(line_stands_apart(&line, &next), "{title}");
    }
}

/// A mixed-size running heading with a separately positioned folio.
fn detached_heading() -> PdfParagraph {
    let mut heading = at("Running Header", 110.0, 60.0, 10.0, 700.0);
    let mut folio = at("3", 173.0, 6.0, 11.0, 700.0);
    heading.lines[0].segments.append(&mut folio.lines[0].segments);
    heading
}

#[test]
fn detached_mixed_size_folio_separates_a_heading_from_one_inset_body_line() {
    let heading = detached_heading();
    let body = at("Body text follows", 90.0, 100.0, 10.0, 684.0);
    assert!(line_stands_apart(&heading, &body));
    assert!(!line_stands_apart(&body, &heading));
}

#[test]
fn a_same_size_folio_or_ordinary_continuation_does_not_separate() {
    let body = at("Body text follows", 90.0, 100.0, 10.0, 684.0);
    let mut same_size = detached_heading();
    same_size.lines[0].segments[1].font_size = 10.0;
    assert!(!line_stands_apart(&same_size, &body));
    let continuation = at("An ordinary preceding line", 110.0, 60.0, 10.0, 700.0);
    assert!(!line_stands_apart(&continuation, &body));
}

#[test]
fn a_mixed_formula_or_an_unseparated_heading_does_not_separate() {
    let body = at("Body text follows", 90.0, 100.0, 10.0, 684.0);
    let mut formula = detached_heading();
    formula.lines[0].segments[0].text = "Running + Header".into();
    assert!(!line_stands_apart(&formula, &body));
    let mut marked_formula = detached_heading();
    marked_formula.is_formula = true;
    assert!(!line_stands_apart(&marked_formula, &body));
    let close = at("Body text follows", 90.0, 100.0, 10.0, 690.0);
    let aligned = at("Body text follows", 110.0, 100.0, 10.0, 684.0);
    assert!(!line_stands_apart(&detached_heading(), &close));
    assert!(!line_stands_apart(&detached_heading(), &aligned));
}

use super::super::assemble_page_text;
use super::*;
use xberg_native_pdf::geometry::Rect;

const BODY: f32 = 10.5;
const PITCH: f32 = 13.5;
const COLUMN_WIDTH: f32 = 200.0;
const LEFT_X: f32 = 60.0;
const RIGHT_X: f32 = 300.0;
const TOP: f32 = 700.0;

/// A line in the upright frame of a page turned by `rotation` degrees: the span's box is the upright
/// box turned the same way the page is, so the separator has to read it back.
fn line(text: &str, x: f32, y: f32, size: f32, bold: bool, rotation: f32) -> TextSpan {
    let (sin, cos) = rotation.to_radians().sin_cos();
    TextSpan {
        text: text.to_string(),
        bbox: Rect {
            x: x * cos - y * sin,
            y: x * sin + y * cos,
            width: COLUMN_WIDTH,
            height: size,
        },
        font_size: size,
        font_weight: if bold { FontWeight::Bold } else { FontWeight::Normal },
        rotation_degrees: rotation,
        ..TextSpan::default()
    }
}

fn body_lines(texts: &[&str], x: f32, top: f32, rotation: f32) -> Vec<TextSpan> {
    texts
        .iter()
        .enumerate()
        .map(|(row, text)| line(text, x, top - row as f32 * PITCH, BODY, false, rotation))
        .collect()
}

/// A left column of body lines, then a right column that starts as `heading` says.
fn two_columns(left: &[&str], right_first: TextSpan, right_rest: &[&str], rotation: f32) -> String {
    let mut spans = body_lines(left, LEFT_X, TOP, rotation);
    spans.push(right_first);
    spans.extend(body_lines(right_rest, RIGHT_X, TOP - PITCH, rotation));
    assemble_page_text(&spans)
}

fn right_body(text: &str, rotation: f32) -> TextSpan {
    line(text, RIGHT_X, TOP, BODY, false, rotation)
}

const LEFT_RUNON: [&str; 4] = [
    "The harbour museum opens its doors",
    "to visitors on weekdays. During the",
    "summer the guided tours start every",
    "hour and last about forty minutes",
];
const LEFT_ENDS: [&str; 4] = [
    "The harbour museum opens its doors",
    "to visitors on weekdays. During the",
    "summer the guided tours start every",
    "hour and last about forty minutes.",
];
const RIGHT_REST: [&str; 3] = [
    "Groups of ten or more should book a",
    "tour in advance at the front desk.",
    "The museum shop sells maps.",
];

#[test]
fn a_sentence_running_into_the_next_column_stays_in_one_paragraph() {
    for rotation in [0.0, 90.0, 270.0] {
        let text = two_columns(
            &LEFT_RUNON,
            right_body("and Groups of ten", rotation),
            &RIGHT_REST,
            rotation,
        );
        assert!(
            text.contains("forty minutes\nand Groups of ten\n"),
            "rotation {rotation}: {text:?}"
        );
        assert!(!text.contains("\n\n"), "rotation {rotation}: {text:?}");
    }
}

#[test]
fn a_column_that_ends_a_sentence_keeps_the_paragraph_break() {
    for rotation in [0.0, 90.0] {
        let text = two_columns(&LEFT_ENDS, right_body("Groups of ten", rotation), &RIGHT_REST, rotation);
        assert!(
            text.contains("forty minutes.\n\nGroups of ten\n"),
            "rotation {rotation}: {text:?}"
        );
    }
}

#[test]
fn a_heading_at_the_top_of_the_next_column_keeps_the_paragraph_break() {
    let larger = line("Volunteers wanted", RIGHT_X, TOP, 14.0, false, 0.0);
    let bolder = line("Volunteers wanted", RIGHT_X, TOP, BODY, true, 0.0);
    for heading in [larger, bolder] {
        let text = two_columns(&LEFT_RUNON, heading, &RIGHT_REST, 0.0);
        assert!(text.contains("forty minutes\n\nVolunteers wanted\n"), "{text:?}");
    }
}

#[test]
fn a_gap_inside_one_column_keeps_the_paragraph_break() {
    let mut spans = body_lines(&LEFT_RUNON, LEFT_X, TOP, 0.0);
    spans.extend(body_lines(&RIGHT_REST, LEFT_X, TOP - 4.0 * PITCH - 10.0, 0.0));
    let text = assemble_page_text(&spans);
    assert!(text.contains("forty minutes\n\nGroups of ten"), "{text:?}");
}

#[test]
fn a_column_read_before_the_column_on_its_left_joins_the_same_way() {
    // The right column comes first in this order, so the next line starts left of the previous one.
    let mut spans = body_lines(&LEFT_RUNON, RIGHT_X, TOP, 0.0);
    spans.extend(body_lines(&RIGHT_REST, LEFT_X, TOP, 0.0));
    let text = assemble_page_text(&spans);
    assert!(text.contains("forty minutes\nGroups of ten"), "{text:?}");
    spans[3].text = "hour and last about forty minutes.".to_string();
    let text = assemble_page_text(&spans);
    assert!(text.contains("forty minutes.\n\nGroups of ten"), "{text:?}");
}

#[test]
fn an_unterminated_column_foot_before_a_body_line_reads_as_a_continuation() {
    // The known limit: with no sentence end and no heading cue, a new paragraph at the top of the
    // next column cannot be told from the rest of the sentence.
    let text = two_columns(
        &LEFT_RUNON,
        right_body("The museum shop sells maps.", 0.0),
        &RIGHT_REST,
        0.0,
    );
    assert!(
        text.contains("forty minutes\nThe museum shop sells maps.\n"),
        "{text:?}"
    );
}

#[test]
fn only_a_step_back_up_beside_the_previous_line_is_a_column_change() {
    let previous = line("one", LEFT_X, TOP - 5.0 * PITCH, BODY, false, 0.0);
    assert!(is_column_change(
        &previous,
        &line("two", RIGHT_X, TOP, BODY, false, 0.0)
    ));
    assert!(!is_column_change(
        &previous,
        &line("two", RIGHT_X, TOP - 9.0 * PITCH, BODY, false, 0.0)
    ));
    assert!(!is_column_change(
        &previous,
        &line("two", LEFT_X, TOP, BODY, false, 0.0)
    ));
    assert!(!is_column_change(
        &previous,
        &line("two", LEFT_X + 20.0, TOP, BODY, false, 0.0)
    ));
}

#[test]
fn the_continuation_test_turns_on_each_of_its_clauses() {
    let body = LineType {
        size: BODY,
        weight: FontWeight::Normal,
    };
    let same = body;
    let a_little_larger = LineType {
        size: BODY * 1.05,
        ..body
    };
    let larger = LineType {
        size: BODY * 1.2,
        ..body
    };
    let bolder = LineType {
        weight: FontWeight::Bold,
        ..body
    };
    assert!(column_change_continues("runs on and", same, body));
    assert!(column_change_continues("runs on and", a_little_larger, body));
    assert!(!column_change_continues("runs on and", larger, body));
    assert!(!column_change_continues("runs on and", bolder, body));
    for end in ["ends here.", "ends here!", "ends here?", "ends here. "] {
        assert!(!column_change_continues(end, same, body), "{end}");
    }
    // A page set wholly in bold has no bolder line.
    let bold_body = LineType {
        weight: FontWeight::Bold,
        ..body
    };
    assert!(column_change_continues("runs on and", bold_body, bold_body));
}

#[test]
fn two_spans_on_one_baseline_are_no_column_change() {
    let previous = line("one", LEFT_X, TOP, BODY, false, 0.0);
    assert!(!is_column_change(
        &previous,
        &line("two", RIGHT_X, TOP, BODY, false, 0.0)
    ));
}

#[test]
fn columns_that_touch_at_one_edge_are_a_column_change() {
    let left = line("one", LEFT_X, TOP - 5.0 * PITCH, BODY, false, 0.0);
    let touching_right = line("two", LEFT_X + COLUMN_WIDTH, TOP, BODY, false, 0.0);
    assert!(is_column_change(&left, &touching_right));
    let right = line("one", RIGHT_X, TOP - 5.0 * PITCH, BODY, false, 0.0);
    let touching_left = line("two", RIGHT_X - COLUMN_WIDTH, TOP, BODY, false, 0.0);
    assert!(is_column_change(&right, &touching_left));
}

fn all_bold(mut spans: Vec<TextSpan>) -> Vec<TextSpan> {
    for span in &mut spans {
        span.font_weight = FontWeight::Bold;
    }
    spans
}

#[test]
fn a_page_set_in_bold_has_a_bold_body_and_its_sentences_run_on() {
    let mut spans = all_bold(body_lines(&LEFT_RUNON, LEFT_X, TOP, 0.0));
    spans.extend(all_bold(vec![right_body("and Groups of ten", 0.0)]));
    spans.extend(all_bold(body_lines(&RIGHT_REST, RIGHT_X, TOP - PITCH, 0.0)));
    spans.push(line("A regular note", RIGHT_X, TOP - 8.0 * PITCH, BODY, false, 0.0));
    assert_eq!(LineType::body_of(&spans).weight, FontWeight::Bold);
    let text = assemble_page_text(&spans);
    assert!(text.contains("forty minutes\nand Groups of ten\n"), "{text:?}");
}

#[test]
fn a_small_note_does_not_lower_the_body_size_of_the_page() {
    let mut spans = body_lines(&LEFT_RUNON, LEFT_X, TOP, 0.0);
    spans.push(right_body("and Groups of ten", 0.0));
    spans.extend(body_lines(&RIGHT_REST, RIGHT_X, TOP - PITCH, 0.0));
    spans.push(line(
        "1 A note in small type.",
        RIGHT_X,
        TOP - 6.0 * PITCH,
        8.0,
        false,
        0.0,
    ));
    assert_eq!(LineType::body_of(&spans).size, BODY);
    let text = assemble_page_text(&spans);
    assert!(text.contains("forty minutes\nand Groups of ten\n"), "{text:?}");
}

#[test]
fn the_body_type_is_the_median_of_the_page() {
    let mut spans = body_lines(&LEFT_RUNON, LEFT_X, TOP, 0.0);
    spans.push(line("Big title", LEFT_X, TOP + 40.0, 24.0, true, 0.0));
    let body = LineType::body_of(&spans);
    assert_eq!(
        body,
        LineType {
            size: BODY,
            weight: FontWeight::Normal
        }
    );
    assert_eq!(LineType::body_of(&[]).size, 0.0);
}

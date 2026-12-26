use super::tests::seg_at;
use super::*;
use crate::pdf::hierarchy::SegmentData;

fn run_with_no_width(text: &str, x: f32, y: f32) -> SegmentData {
    let mut segment = seg_at(text, x, y, 5.0, false);
    segment.width = 0.0;
    segment
}

#[test]
fn a_run_with_no_width_in_the_table_box_is_carried_by_the_row_that_holds_its_text() {
    let bbox = crate::types::BoundingBox {
        x0: 10.0,
        y0: 0.0,
        x1: 100.0,
        y1: 100.0,
    };
    let covering = TableCoverage::from_rows(bbox, [vec!["18,900", "18,950"]]);
    let kept =
        |segment: SegmentData| filter_segments_by_table_bboxes(vec![segment], std::slice::from_ref(&covering)).len();
    assert_eq!(
        kept(run_with_no_width("18,900", 10.0, 10.0)),
        0,
        "at the left edge of the box"
    );
    assert_eq!(kept(run_with_no_width("18,950", 55.0, 10.0)), 0, "inside the box");
    assert_eq!(
        kept(run_with_no_width("77,000", 10.0, 10.0)),
        1,
        "no row holds the text"
    );
    assert_eq!(kept(run_with_no_width("18,900", 150.0, 10.0)), 1, "right of the box");
    assert_eq!(kept(run_with_no_width("18,900", 10.0, 300.0)), 1, "above the box");
    assert_eq!(kept(run_with_no_width("   ", 10.0, 10.0)), 1, "no text");
    assert_eq!(
        kept(run_with_no_width("18,900", 10.0, 96.0)),
        0,
        "most of its height is inside the box"
    );
    assert_eq!(
        kept(run_with_no_width("18,900", 10.0, 98.0)),
        1,
        "less than half of its height is inside the box"
    );
}

#[test]
fn a_run_with_no_width_and_no_letters_or_digits_is_kept_inside_the_table_box() {
    let bbox = crate::types::BoundingBox {
        x0: 10.0,
        y0: 0.0,
        x1: 100.0,
        y1: 100.0,
    };
    let covering = TableCoverage::from_rows(bbox, [vec!["18,900", "18,950"]]);
    let kept =
        |segment: SegmentData| filter_segments_by_table_bboxes(vec![segment], std::slice::from_ref(&covering)).len();
    assert_eq!(kept(run_with_no_width("*", 55.0, 10.0)), 1, "a marker with no width");
    assert_eq!(kept(run_with_no_width("(", 55.0, 10.0)), 1, "a bracket with no width");
    // A marker that has a width is carried as before: the grid holds the marker's cell.
    let mut printed = seg_at("*", 55.0, 10.0, 5.0, false);
    printed.width = 5.0;
    assert_eq!(kept(printed), 0, "a marker with a width");
}

#[test]
fn a_fraction_cell_holds_its_numbers_as_words_and_the_formula_rebuilt_from_them() {
    let bbox = crate::types::BoundingBox {
        x0: 10.0,
        y0: 0.0,
        x1: 100.0,
        y1: 100.0,
    };
    let covering = TableCoverage::from_rows(bbox, [vec!["TDCCCS-E4", "\u{2212}5/8", "4"]]);
    assert_eq!(covering.word_counts.get("5"), Some(&1));
    assert_eq!(covering.word_counts.get("8"), Some(&1));
    assert_eq!(covering.word_counts.get("5/8"), Some(&1));
    assert!(covering.carries_spelled_formula(&tex_as_cell_text("$$-\\frac{5}{8}$$", false).replace('$', " ")));
    assert!(!covering.carries_spelled_formula(&tex_as_cell_text("$$-\\frac{5}{9}$$", false).replace('$', " ")));
}

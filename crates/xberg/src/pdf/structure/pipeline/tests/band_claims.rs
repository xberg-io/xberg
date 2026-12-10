use super::*;

/// A table whose box spans x 100..300 and y 100..200.
fn claiming_table() -> TableCoverage {
    TableCoverage::from_rows(
        crate::types::BoundingBox {
            x0: 100.0,
            y0: 100.0,
            x1: 300.0,
            y1: 200.0,
        },
        [vec!["a", "b"]],
    )
}

/// A 12-point run whose lower edge is at `y`.
fn run_at(text: &str, x: f32, y: f32) -> SegmentData {
    let mut run = seg(text, x, 80.0);
    run.y = y;
    run
}

#[test]
fn a_run_inside_the_table_box_is_claimed_on_an_upright_and_a_turned_page() {
    let run = run_at("inside", 120.0, 150.0);
    assert!(table_claims_band_run(&run, &claiming_table(), true));
    assert!(table_claims_band_run(&run, &claiming_table(), false));
}

#[test]
fn a_run_above_the_top_edge_by_no_more_than_its_height_is_claimed() {
    for gap in [0.0, 5.0, 12.0] {
        let run = run_at("adjacent", 120.0, 200.0 + gap);
        assert!(
            table_claims_band_run(&run, &claiming_table(), true),
            "a gap of {gap} points is within the run height of 12"
        );
    }
}

#[test]
fn a_run_above_the_top_edge_by_more_than_its_height_is_not_claimed() {
    let run = run_at("running head", 120.0, 212.5);
    assert!(!table_claims_band_run(&run, &claiming_table(), true));
}

#[test]
fn a_run_above_the_table_with_no_shared_width_is_not_claimed() {
    for x in [400.0, 0.0] {
        let run = run_at("beside", x, 205.0);
        assert!(
            !table_claims_band_run(&run, &claiming_table(), true),
            "a run at x {x} shares no width with the box"
        );
    }
}

#[test]
fn a_run_with_no_height_is_not_claimed_by_adjacency() {
    let mut run = run_at("flat", 120.0, 200.0);
    run.height = 0.0;
    assert!(!table_claims_band_run(&run, &claiming_table(), true));
}

#[test]
fn a_run_below_the_table_is_not_claimed() {
    let run = run_at("below", 120.0, 60.0);
    assert!(!table_claims_band_run(&run, &claiming_table(), true));
}

#[test]
fn an_adjacent_run_on_a_turned_page_is_not_claimed() {
    let run = run_at("adjacent", 120.0, 205.0);
    assert!(table_claims_band_run(&run, &claiming_table(), true));
    assert!(!table_claims_band_run(&run, &claiming_table(), false));
}

#[test]
fn a_blank_run_is_not_claimed_inside_the_box_or_just_above_it() {
    for top in [150.0, 205.0] {
        let run = run_at("  ", 120.0, top);
        assert!(
            !table_claims_band_run(&run, &claiming_table(), true),
            "a blank run at {top} holds no text for the table"
        );
    }
}

#[test]
fn a_claimed_run_goes_back_above_the_first_segment_wholly_below_it() {
    let mut segments = vec![run_at("title", 120.0, 400.0), run_at("body", 120.0, 150.0)];
    let runs = [run_at("header", 120.0, 205.0), run_at("running head", 120.0, 600.0)];
    restore_table_claimed_band_runs(&mut segments, &runs, &[claiming_table()], true);
    let texts: Vec<&str> = segments.iter().map(|segment| segment.text.as_str()).collect();
    assert_eq!(texts, ["title", "header", "body"], "the far run stays out");
}

#[test]
fn no_run_is_restored_when_the_page_has_no_table() {
    let mut segments = vec![run_at("body", 120.0, 150.0)];
    restore_table_claimed_band_runs(&mut segments, &[run_at("header", 120.0, 205.0)], &[], true);
    assert_eq!(segments.len(), 1);
}

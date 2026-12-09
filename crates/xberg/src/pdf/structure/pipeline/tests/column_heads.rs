//! A short run a table holds only somewhere else in its grid is not that table's copy (#3983).

use super::*;

/// A credit table's grid: a label row and two body rows whose first credit cell is `0`, as on
/// IRS i1040tt 2024 p. 23. The numbered column heads printed above the body are in no cell.
fn credit_table(head_row: Option<Vec<&'static str>>) -> Vec<TableCoverage> {
    let mut rows = vec![vec!["At least", "But less than", "Your credit is–"]];
    rows.extend(head_row);
    rows.extend([
        vec!["44,000", "44,050", "0", "808", "2,473", "3,343"],
        vec!["44,050", "44,100", "0", "800", "2,463", "3,333"],
    ]);
    vec![TableCoverage::from_rows(
        crate::types::BoundingBox {
            x0: 30.0,
            y0: 300.0,
            x1: 560.0,
            y1: 420.0,
        },
        rows,
    )]
}

/// One printed line, one segment per cell, 60pt apart from x 40.
fn line(cells: &[&str], baseline_y: f32) -> Vec<SegmentData> {
    cells
        .iter()
        .enumerate()
        .map(|(index, cell)| column_seg(cell, 40.0 + index as f32 * 60.0, 30.0, baseline_y))
        .collect()
}

fn kept(segments: Vec<SegmentData>, coverage: &[TableCoverage]) -> Vec<String> {
    filter_segments_by_table_bboxes(segments, coverage)
        .into_iter()
        .map(|seg| seg.text)
        .collect()
}

/// The heads `0 1 2 3` sit inside the table's box, and the body cells hold `0` as a credit
/// value. The head `0` is printed with `1`, `2` and `3`, which no row holds, so the body's `0`
/// cells do not carry it; the body's own `0` runs, printed with their row's amounts, still are.
#[test]
fn a_column_head_is_not_carried_by_a_body_cell_that_holds_the_same_text() {
    let coverage = credit_table(None);
    let mut segments = line(&["0", "1", "2", "3"], 400.0);
    segments.extend(line(&["At least", "But less than", "Your credit is–"], 385.0));
    segments.extend(line(&["44,000", "44,050", "0", "808", "2,473", "3,343"], 370.0));
    segments.extend(line(&["44,050", "44,100", "0", "800", "2,463", "3,333"], 355.0));

    assert_eq!(
        kept(segments, &coverage),
        ["0", "1", "2", "3"],
        "every head survives as prose and every body cell is suppressed"
    );
}

/// The duplicate the whole-table word test exists to drop: a head row the grid does hold is
/// that row's copy, so its `0` is suppressed with `1`, `2` and `3`.
#[test]
fn a_column_head_the_grid_holds_in_its_row_is_still_suppressed() {
    let coverage = credit_table(Some(vec!["0", "1", "2", "3"]));
    let mut segments = line(&["0", "1", "2", "3"], 400.0);
    segments.extend(line(&["44,000", "44,050", "0", "808", "2,473", "3,343"], 370.0));

    assert!(
        kept(segments, &coverage).is_empty(),
        "a head row the grid carries is not emitted a second time"
    );
}

/// A short run printed alone on its line has no neighbour to place it, so a cell word anywhere
/// in the grid still carries it, as before.
#[test]
fn a_lone_short_run_the_grid_holds_is_still_suppressed() {
    let coverage = credit_table(None);
    let segments = line(&["0"], 400.0);

    assert!(
        kept(segments, &coverage).is_empty(),
        "a lone cell word is still the grid's copy"
    );
}

/// A `π` printed apart from its subscript sits in a row that holds it only as glyphs of the cell
/// word `π1`, as on NIST SP 800-22 p. 67. That row is where it is printed, so it is still the
/// grid's copy, though the one cell word `π` is taken by the copy printed in its own row.
#[test]
fn a_short_run_inside_a_cell_word_of_its_row_is_still_suppressed() {
    let coverage = vec![TableCoverage::from_rows(
        crate::types::BoundingBox {
            x0: 30.0,
            y0: 300.0,
            x1: 560.0,
            y1: 420.0,
        },
        [vec!["10", "π", "0.0882"], vec!["11", "0.2092 π1"]],
    )];
    let mut segments = line(&["10", "π", "0.0882"], 400.0);
    segments.extend(line(&["11", "π", "0.2092"], 385.0));

    assert!(
        kept(segments, &coverage).is_empty(),
        "both copies of `π` are the grid's"
    );
}

/// A row the heads' line reaches through a whole cell `1` does not place the head `0` because
/// its number `44,050` has a `0` among its digits, or because its cells joined print one: a run
/// is placed only by whole glyph runs of one cell of that row.
#[test]
fn a_digit_inside_a_number_of_the_heads_row_does_not_place_a_head() {
    let coverage = vec![TableCoverage::from_rows(
        crate::types::BoundingBox {
            x0: 30.0,
            y0: 300.0,
            x1: 560.0,
            y1: 420.0,
        },
        [vec!["1", "44,050"], vec!["44,000", "0", "808"]],
    )];
    let mut segments = line(&["0", "1", "2", "3"], 400.0);
    segments.extend(line(&["1", "44,050"], 385.0));
    segments.extend(line(&["44,000", "0", "808"], 370.0));

    assert_eq!(
        kept(segments, &coverage),
        ["0", "1", "2", "3"],
        "every head survives as prose and every body cell is suppressed"
    );
}

/// A copy no row places is still the grid's while the grid holds more cells of its text than the
/// page prints placed: the body row printed as one long run leaves both `0` cells unused.
#[test]
fn an_unplaced_short_run_is_suppressed_while_its_cells_are_left_over() {
    let coverage = credit_table(None);
    let mut segments = line(&["0", "1", "2", "3"], 400.0);
    segments.push(column_seg("44,000 44,050 0 808 2,473 3,343", 40.0, 300.0, 370.0));

    assert_eq!(
        kept(segments, &coverage),
        ["1", "2", "3"],
        "the head `0` is taken for a cell the page did not print on its own"
    );
}

/// A lone copy nothing places does not use up a cell: the body `0` printed beside a column the
/// grid left out is still the grid's copy, though a stray lone `0` is printed elsewhere.
#[test]
fn a_lone_copy_does_not_use_up_the_cell_of_a_misplaced_body_copy() {
    let coverage = vec![TableCoverage::from_rows(
        crate::types::BoundingBox {
            x0: 30.0,
            y0: 300.0,
            x1: 560.0,
            y1: 420.0,
        },
        [vec!["0", "808"]],
    )];
    let mut segments = line(&["0"], 400.0);
    segments.extend(line(&["0", "Omitted"], 370.0));

    assert_eq!(
        kept(segments, &coverage),
        ["Omitted"],
        "only the text of the column the grid left out survives"
    );
}

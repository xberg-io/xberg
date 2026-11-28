use super::*;
use crate::quality::structural_sidecar::Cell;

const EPS: f64 = 1e-9;

fn spanned(row: usize, col: usize, rowspan: usize, colspan: usize, text: &str) -> Cell {
    Cell {
        row,
        col,
        rowspan,
        colspan,
        is_header: row == 0,
        text: text.to_string(),
    }
}

fn table(cells: Vec<Cell>) -> TableNode {
    let n_rows = cells.iter().map(|cell| cell.row + 1).max().unwrap_or(0);
    let n_cols = cells.iter().map(|cell| cell.col + cell.colspan).max().unwrap_or(0);
    TableNode {
        n_rows,
        n_cols,
        header_rows: usize::from(n_rows > 0),
        cells,
        spans_recoverable: true,
    }
}

fn grid(rows: &[&[&str]]) -> TableNode {
    table(
        rows.iter()
            .enumerate()
            .flat_map(|(row, cells)| {
                cells
                    .iter()
                    .enumerate()
                    .map(move |(col, text)| spanned(row, col, 1, 1, text))
            })
            .collect(),
    )
}

fn assert_close(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < EPS, "expected {expected}, got {actual}");
}

#[test]
fn identical_tables_score_one() {
    let gt = grid(&[&["Name", "Value"], &["alpha", "1.5"], &["beta", "2"]]);
    assert_close(teds(&gt, &gt, false), 1.0);
    assert_close(teds(&gt, &gt, true), 1.0);
}

#[test]
fn missing_row_costs_its_row_and_cells() {
    // 3 tr + 6 td below the root; deleting one tr and its 2 td costs 3: 1 - 3/9.
    let gt = grid(&[&["a", "b"], &["c", "d"], &["e", "f"]]);
    let pred = grid(&[&["a", "b"], &["c", "d"]]);
    assert_close(teds(&pred, &gt, false), 2.0 / 3.0);
    assert_close(teds(&pred, &gt, true), 2.0 / 3.0);
}

#[test]
fn colspan_difference_costs_a_rename_and_an_insert() {
    // GT: a header cell spanning both columns (5 nodes); prediction: two unspanned header cells
    // (6 nodes). Renaming the spanned cell costs 1 and the extra cell 1: 1 - 2/6.
    let gt = table(vec![
        spanned(0, 0, 1, 2, "Header"),
        spanned(1, 0, 1, 1, "a"),
        spanned(1, 1, 1, 1, "b"),
    ]);
    let pred = grid(&[&["Header", ""], &["a", "b"]]);
    assert_close(teds(&pred, &gt, false), 2.0 / 3.0);
    assert_close(teds(&pred, &gt, true), 2.0 / 3.0);
}

#[test]
fn rowspan_difference_is_scored_like_colspan() {
    let gt = table(vec![
        spanned(0, 0, 2, 1, "k"),
        spanned(0, 1, 1, 1, "v1"),
        spanned(1, 0, 1, 1, "v2"),
    ]);
    let pred = grid(&[&["k", "v1"], &["", "v2"]]);
    assert_close(teds(&pred, &gt, false), 2.0 / 3.0);
}

#[test]
fn cell_text_difference_costs_normalized_levenshtein_only_in_full_teds() {
    // One tr and two td; renaming "abce" to "abcd" costs 1/4: 1 - 0.25/3.
    let gt = grid(&[&["abcd", "x"]]);
    let pred = grid(&[&["abce", "x"]]);
    assert_close(teds(&pred, &gt, false), 1.0 - 0.25 / 3.0);
    assert_close(teds(&pred, &gt, true), 1.0);
}

#[test]
fn cells_cannot_move_between_rows_for_free() {
    // Deleting both GT rows and inserting the predicted one costs 3 of 6 nodes.
    let gt = grid(&[&["a", "b"], &["c", "d"]]);
    let pred = grid(&[&["a", "b", "c", "d"]]);
    assert_close(teds(&pred, &gt, false), 0.5);
}

#[test]
fn header_flag_does_not_count() {
    let gt = grid(&[&["h1", "h2"], &["a", "b"]]);
    let mut pred = gt.clone();
    for cell in &mut pred.cells {
        cell.is_header = false;
    }
    assert_close(teds(&pred, &gt, false), 1.0);
}

#[test]
fn table_without_cells_scores_zero() {
    let gt = grid(&[&["a"]]);
    assert_close(teds(&table(Vec::new()), &gt, false), 0.0);
}

#[test]
fn empty_prediction_scores_zero_for_the_fixture() {
    let gt = vec![grid(&[&["a", "b"], &["1", "2"]])];
    assert_eq!(
        score_tables(&[], &gt),
        Some(TableScores {
            teds: 0.0,
            teds_structure: 0.0
        })
    );
}

#[test]
fn ground_truth_without_tables_has_no_score() {
    let pred = vec![grid(&[&["a"]])];
    assert_eq!(score_tables(&pred, &[]), None);
    assert_eq!(score_tables(&pred, &[table(Vec::new())]), None);
}

#[test]
fn tables_are_matched_by_best_score_regardless_of_order() {
    let first = grid(&[&["Year", "Revenue"], &["2023", "10"]]);
    let second = grid(&[&["City", "Population", "Area"], &["Oslo", "700", "454"]]);
    let scores = score_tables(&[second.clone(), first.clone()], &[first, second]).unwrap();
    assert_close(scores.teds, 1.0);
    assert_close(scores.teds_structure, 1.0);
}

#[test]
fn unmatched_tables_on_either_side_count_as_zero() {
    let gt = grid(&[&["a", "b"], &["1", "2"]]);
    let extra = grid(&[&["x"]]);
    let with_extra = score_tables(&[gt.clone(), extra], std::slice::from_ref(&gt)).unwrap();
    assert_close(with_extra.teds, 0.5);
    let missing = score_tables(std::slice::from_ref(&gt), &[gt.clone(), grid(&[&["y", "z"]])]).unwrap();
    assert_close(missing.teds, 0.5);
}

#[test]
fn cell_text_is_normalized_as_upstream() {
    assert_eq!(normalize_cell_text(r"\checkmark"), "√");
    assert_eq!(normalize_cell_text("✔"), "√");
    assert_eq!(normalize_cell_text("$x^2$"), "x^2");
    assert_eq!(normalize_cell_text("$$ 3 \\pm 1 $$"), "3 ± 1");
    assert_eq!(normalize_cell_text("–"), "—");
    assert_eq!(normalize_cell_text(" a\u{a0}\u{a0} b\u{200b}c "), "a bc");
    assert_eq!(normalize_cell_text("１２%"), "12%");
    assert_eq!(normalize_cell_text(r"50\%"), "50%");
    assert_eq!(normalize_cell_text("$a$ and $b$"), "$a$ and $b$");
}

#[test]
fn normalized_texts_compare_equal() {
    let gt = grid(&[&["Pass", r"\checkmark"], &["Range", "-"]]);
    let pred = grid(&[&["Pass", "✓"], &["Range", "−"]]);
    assert_close(teds(&pred, &gt, false), 1.0);
}

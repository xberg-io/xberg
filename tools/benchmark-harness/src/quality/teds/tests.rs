use super::*;

const EPS: f64 = 1e-9;

fn grid(rows: &[&[&str]]) -> String {
    let body: String = rows
        .iter()
        .map(|cells| {
            let cells: String = cells.iter().map(|text| format!("<td>{text}</td>")).collect();
            format!("<tr>{cells}</tr>")
        })
        .collect();
    format!("<table>{body}</table>")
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
    // 5 nodes against 6: renaming the spanned cell costs 1 and the extra cell 1: 1 - 2/6.
    let gt = r#"<table><tr><td colspan="2">Header</td></tr><tr><td>a</td><td>b</td></tr></table>"#;
    let pred = grid(&[&["Header", ""], &["a", "b"]]);
    assert_close(teds(&pred, gt, false), 2.0 / 3.0);
    assert_close(teds(&pred, gt, true), 2.0 / 3.0);
}

#[test]
fn rowspan_difference_is_scored_like_colspan() {
    let gt = r#"<table><tr><td rowspan="2">k</td><td>v1</td></tr><tr><td>v2</td></tr></table>"#;
    let pred = grid(&[&["k", "v1"], &["", "v2"]]);
    assert_close(teds(&pred, gt, false), 2.0 / 3.0);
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
fn inline_markup_is_cell_content_and_counts_as_a_node() {
    // The ground-truth cell holds `<b>`, `x`, `</b>`: renaming it to `x` costs 2/3, and the `b`
    // element raises the node count to 4: 1 - (2/3)/4. TEDS-S ignores content: 1 - 0/4.
    let gt = "<table><tr><td><b>x</b></td><td>y</td></tr></table>";
    let pred = grid(&[&["x", "y"]]);
    assert_close(teds(&pred, gt, false), 1.0 - (2.0 / 3.0) / 4.0);
    assert_close(teds(&pred, gt, true), 1.0);
}

#[test]
fn cleaned_tags_and_header_sections_do_not_count() {
    let gt = grid(&[&["h1", "h2"], &["x2", "y"]]);
    let pred = "<table><thead><tr><th>h1</th><th>h2</th></tr></thead>\
        <tbody><tr><td>x<sup>2</sup></td><td><span>y</span></td></tr></tbody></table>";
    assert_close(teds(pred, &gt, false), 1.0);
}

#[test]
fn cells_cannot_move_between_rows_for_free() {
    // Deleting both ground-truth rows and inserting the predicted one costs 3 of 6 nodes.
    let gt = grid(&[&["a", "b"], &["c", "d"]]);
    let pred = grid(&[&["a", "b", "c", "d"]]);
    assert_close(teds(&pred, &gt, false), 0.5);
}

#[test]
fn normalized_symbols_compare_equal() {
    let gt = grid(&[&["Pass", r"\checkmark"], &["Range", "-"]]);
    let pred = grid(&[&["Pass", "✓"], &["Range", "−"]]);
    assert_close(teds(&pred, &gt, false), 1.0);
}

#[test]
fn empty_or_unparseable_predictions_score_zero() {
    let gt = grid(&[&["a"]]);
    assert_close(teds("<table></table>", &gt, false), 0.0);
    assert_close(teds("", &gt, false), 0.0);
    assert_close(teds("no table", &gt, false), 0.0);
    assert_close(
        teds(r#"<table><tr><td colspan="x">a</td></tr></table>"#, &gt, false),
        0.0,
    );
}

#[test]
fn extra_predicted_tables_are_dropped() {
    let gt = grid(&[&["a", "b"], &["1", "2"]]);
    let scores = score_tables(&[grid(&[&["x"]]), gt.clone()], std::slice::from_ref(&gt)).unwrap();
    assert_close(scores.teds, 1.0);
    assert_close(scores.teds_structure, 1.0);
    assert_eq!(scores.table_count, 1);
}

#[test]
fn unmatched_ground_truth_tables_score_zero() {
    let first = grid(&[&["Year", "Revenue"], &["2023", "10"]]);
    let second = grid(&[&["City", "Population", "Area"], &["Oslo", "700", "454"]]);
    let scores = score_tables(std::slice::from_ref(&first), &[second, first.clone()]).unwrap();
    assert_close(scores.teds, 0.5);
    assert_eq!(scores.table_count, 2);
    assert_eq!(
        score_tables(&[], &[first]),
        Some(TableScores {
            teds: 0.0,
            teds_structure: 0.0,
            table_count: 1
        })
    );
}

#[test]
fn ground_truth_without_tables_has_no_score() {
    let pred = vec![grid(&[&["a"]])];
    assert_eq!(score_tables(&pred, &[]), None);
    assert_eq!(score_tables(&pred, &["no table".to_string()]), None);
}

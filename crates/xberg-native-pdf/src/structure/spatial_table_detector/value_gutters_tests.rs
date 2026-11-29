//! A ruled column holding several unruled value columns splits at their shared gutters
//! (xberg-io/xberg#3445, IRS Publication 15-T percentage tables). ~keep

use super::tests::create_test_span;
use super::*;

/// Left and right halves' value-column starts, mirroring the percentage tables.
const LEFT: [f32; 5] = [50., 110., 170., 230., 290.];
const RIGHT: [f32; 5] = [350., 410., 470., 530., 590.];

fn cell(spans: &mut Vec<TextSpan>, y: f32, values: &[(&str, f32)]) -> Vec<usize> {
    values
        .iter()
        .map(|(text, x)| {
            let index = spans.len();
            spans.push(create_test_span(text, *x, y, 24., 8.));
            index
        })
        .collect()
}

fn rows_for(indices: &[Vec<Vec<usize>>], spans: &[TextSpan]) -> Vec<TableRow> {
    indices
        .iter()
        .map(|row| TableRow {
            cells: row
                .iter()
                .map(|cell| TableCell {
                    text: extract_cell_text(cell, spans),
                    spans: cell.iter().map(|&index| spans[index].clone()).collect(),
                    colspan: 1,
                    rowspan: 1,
                    mcids: Vec::new(),
                    bbox: cell
                        .iter()
                        .map(|&index| spans[index].bbox)
                        .reduce(|left, right| left.union(&right)),
                    is_header: false,
                })
                .collect(),
            is_header: false,
        })
        .collect()
}

fn half_cells(spans: &mut Vec<TextSpan>, y: f32, values: &[&str]) -> Vec<Vec<usize>> {
    [LEFT, RIGHT]
        .into_iter()
        .map(|starts| {
            let texts: Vec<(&str, f32)> = values.iter().zip(starts).map(|(text, x)| (*text, x)).collect();
            cell(spans, y, &texts)
        })
        .collect()
}

fn percentage_table(rows: &[[&str; 5]]) -> (Vec<TextSpan>, Vec<Vec<Vec<usize>>>, Vec<TableRow>) {
    let mut spans = Vec::new();
    let mut indices = vec![vec![
        cell(&mut spans, 160., &[("Married Filing Jointly", 100.)]),
        cell(&mut spans, 160., &[("Married Filing Jointly", 400.)]),
    ]];
    for (row, values) in rows.iter().enumerate() {
        let y = 148. - row as f32 * 12.;
        indices.push(half_cells(&mut spans, y, values));
    }
    let rows = rows_for(&indices, &spans);
    (spans, indices, rows)
}

fn value_rows() -> Vec<[&'static str; 5]> {
    vec![
        ["$0", "$577", "$0.00", "0%", "$0"],
        ["$577", "$1,036", "$0.00", "10%", "$577"],
        ["$1,036", "$2,441", "$45.90", "12%", "$1,036"],
        ["$2,441", "$4,552", "$214.50", "22%", "$2,441"],
        ["$4,552", "$8,165", "$678.92", "24%", "$4,552"],
        ["$8,165", "$10,213", "$1,546.04", "32%", "$8,165"],
    ]
}

#[test]
fn percentage_halves_split_into_their_five_value_columns() {
    let (spans, indices, rows) = percentage_table(&value_rows());

    let (rows, columns) = value_gutters::split(rows, &indices, &spans, 2, DEFAULT_MAX_TABLE_COLUMNS);

    assert_eq!(columns, 10, "five value columns in each half");
    assert_eq!(rows.len(), 7, "the heading row and six value rows");
    assert_eq!(rows[0].cells.len(), 2, "each half's heading stays one spanning cell");
    assert_eq!(rows[0].cells[0].colspan, 5);
    assert_eq!(rows[0].cells[0].text, "Married Filing Jointly");
    let second: Vec<&str> = rows[2].cells.iter().map(|cell| cell.text.as_str()).collect();
    assert_eq!(
        second,
        [
            "$577", "$1,036", "$0.00", "10%", "$577", "$577", "$1,036", "$0.00", "10%", "$577"
        ],
        "each half splits into its five values"
    );
}

#[test]
fn running_word_pieces_between_wide_gaps_keep_the_column_whole() {
    let mut spans = Vec::new();
    let mut indices = Vec::new();
    for row in 0..4 {
        let y = 140. - row as f32 * 12.;
        indices.push(vec![
            cell(
                &mut spans,
                y,
                &[
                    ("core elements documented", 50.),
                    ("within 120 days of enrollment", 200.),
                ],
            ),
            cell(
                &mut spans,
                y,
                &[("new participants or during", 350.), ("the measurement year", 500.)],
            ),
        ]);
    }
    let rows = rows_for(&indices, &spans);

    let (rows, columns) = value_gutters::split(rows, &indices, &spans, 2, DEFAULT_MAX_TABLE_COLUMNS);

    assert_eq!(columns, 2);
    assert_eq!(rows[0].cells.len(), 2);
}

#[test]
fn two_lines_that_share_a_gap_are_not_a_column_edge() {
    let (spans, indices, rows) = percentage_table(&value_rows()[..2]);

    let (rows, columns) = value_gutters::split(rows, &indices, &spans, 2, DEFAULT_MAX_TABLE_COLUMNS);

    assert_eq!(columns, 2);
    assert_eq!(rows[1].cells.len(), 2);
}

#[test]
fn a_split_that_would_exceed_the_column_cap_leaves_the_table_whole() {
    let (spans, indices, rows) = percentage_table(&value_rows());

    let (rows, columns) = value_gutters::split(rows, &indices, &spans, 2, 9);

    assert_eq!(columns, 2);
    assert_eq!(rows[1].cells.len(), 2);
}

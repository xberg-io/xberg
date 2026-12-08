use super::*;
use crate::elements::PathContent;
use crate::geometry::Rect;
use crate::structure::table_extractor::{TableCell, TableRow};

const EDGES_X: [f32; 4] = [62.6, 205.9, 333.8, 528.3];
const EDGES_Y: [f32; 5] = [615.9, 636.7, 657.4, 678.1, 698.9];

/// The #3903 table: a third of its cells start with a lowercase word.
const ISSUE_CELLS: [[&str; 3]; 4] = [
    ["Haushaltsgröße", "Bearbeitungszeit", "Hinweis"],
    ["1 Person", "ca. 6 Wochen", "bei vollständigen Unterlagen"],
    ["2–3 Personen", "ca. 7 Wochen", "–"],
    ["4 Personen und mehr", "ca. 8 Wochen", "Nachweise für jedes Mitglied"],
];

fn grid(cells: [[&str; 3]; 4]) -> Table {
    let mut table = Table::new();
    for (row, texts) in cells.iter().enumerate() {
        let (bottom, top) = (EDGES_Y[EDGES_Y.len() - 2 - row], EDGES_Y[EDGES_Y.len() - 1 - row]);
        let mut table_row = TableRow::new(row == 0);
        for (column, text) in texts.iter().enumerate() {
            let (left, right) = (EDGES_X[column], EDGES_X[column + 1]);
            let mut cell = TableCell::new((*text).to_string(), row == 0);
            cell.bbox = Some(Rect::new(left, bottom, right - left, top - bottom));
            table_row.add_cell(cell);
        }
        table.add_row(table_row);
    }
    table
}

/// Each cell's four sides as separate segments, the way WeasyPrint paints a bordered table.
fn cell_rules() -> Vec<PathContent> {
    let mut rules = Vec::new();
    for row in 0..EDGES_Y.len() - 1 {
        let (bottom, top) = (EDGES_Y[row], EDGES_Y[row + 1]);
        for column in 0..EDGES_X.len() - 1 {
            let (left, right) = (EDGES_X[column], EDGES_X[column + 1]);
            rules.push(PathContent::line(left, top, right, top));
            rules.push(PathContent::line(left, bottom, right, bottom));
            rules.push(PathContent::line(left, bottom, left, top));
            rules.push(PathContent::line(right, bottom, right, top));
        }
    }
    rules
}

#[test]
fn closed_grid_with_lowercase_led_cells_is_public() {
    let table = grid(ISSUE_CELLS);
    assert!(
        looks_like_prose_table(&table),
        "the lowercase-start signal must fire on this table, or this test exercises nothing"
    );
    assert!(is_public_ruled_table(&table, &cell_rules()));
}

#[test]
fn grid_missing_one_cell_side_keeps_the_lowercase_signal() {
    let table = grid(ISSUE_CELLS);
    let mut rules = cell_rules();
    // The right side of the body cell `ca. 6 Wochen` is painted twice, once by each neighbour.
    let interior = Rect::new(EDGES_X[2], EDGES_Y[2], 0.0, EDGES_Y[3] - EDGES_Y[2]);
    rules.retain(|rule| rule.bbox != interior);
    assert_eq!(rules.len(), cell_rules().len() - 2);
    assert!(!is_public_ruled_table(&table, &rules));
}

#[test]
fn closed_grid_of_sentence_tails_is_still_prose() {
    let table = grid([
        ["When the request", "reaches the office,", "it is logged,"],
        ["then a clerk", "reviews it,", "and the result"],
        ["is sent back", "to the applicant;", "after that,"],
        ["the file", "is archived;", "nothing else,"],
    ]);
    assert!(looks_like_prose_closed_grid(&table));
    assert!(!is_public_ruled_table(&table, &cell_rules()));
}

//! Gates a structure-tree table passes before `extract_tagged_tables` returns it (#3903).

use super::{cell_span_bounds, contains_nested_table, is_tagged_data_table};
use crate::geometry::Rect;
use crate::layout::TextSpan;
use crate::structure::table_extractor::{Table, TableCell, TableRow};
use crate::structure::{StructChild, StructElem, StructType};

const ISSUE_ROWS: [[&str; 3]; 4] = [
    ["Haushaltsgröße", "Bearbeitungszeit", "Hinweis"],
    ["1 Person", "ca. 6 Wochen", "bei vollständigen Unterlagen"],
    ["2–3 Personen", "ca. 7 Wochen", "–"],
    ["4 Personen und mehr", "ca. 8 Wochen", "Nachweise für jedes Mitglied"],
];

fn table(rows: &[&[&str]]) -> Table {
    let mut table = Table::new();
    for (index, texts) in rows.iter().enumerate() {
        let mut row = TableRow::new(index == 0);
        for text in *texts {
            row.add_cell(TableCell::new((*text).to_string(), index == 0));
        }
        table.add_row(row);
    }
    table
}

fn issue_table() -> Table {
    let rows: Vec<&[&str]> = ISSUE_ROWS.iter().map(|row| row.as_slice()).collect();
    table(&rows)
}

#[test]
fn declared_grid_with_lowercase_led_cells_is_a_data_table() {
    let issue = issue_table();
    assert!(
        crate::document::looks_like_prose_table(&issue),
        "the lowercase-start signal must fire, or this test exercises nothing"
    );
    assert!(is_tagged_data_table(&issue));
}

#[test]
fn declared_grid_with_a_short_row_is_left_to_the_heuristic() {
    let mut spanned = issue_table();
    spanned.rows[0].cells.truncate(2);
    assert!(!is_tagged_data_table(&spanned));
}

#[test]
fn single_column_or_single_row_layout_is_not_a_data_table() {
    assert!(!is_tagged_data_table(&table(&[&["Name"], &["Ada"], &["Grace"]])));
    assert!(!is_tagged_data_table(&table(&[&["Name", "Role", "Team"]])));
}

#[test]
fn layout_table_of_paragraphs_is_not_a_data_table() {
    let layout = table(&[
        &[
            "The office opens at nine. Applications are read in the order they arrive.",
            "Bring every certificate. Copies are not accepted.",
        ],
        &[
            "A decision is sent by post. It names the officer in charge.",
            "Appeals go to the regional board. They must be written.",
        ],
    ]);
    assert!(!is_tagged_data_table(&layout));
}

fn elem(struct_type: StructType, children: Vec<StructElem>) -> StructElem {
    let mut elem = StructElem::new(struct_type);
    for child in children {
        elem.add_child(StructChild::StructElem(Box::new(child)));
    }
    elem
}

#[test]
fn a_table_inside_a_cell_is_found_at_any_depth() {
    let inner = elem(StructType::Table, Vec::new());
    let cell = elem(StructType::TD, vec![elem(StructType::P, vec![inner])]);
    let outer = elem(StructType::Table, vec![elem(StructType::TR, vec![cell])]);
    assert!(contains_nested_table(&outer));

    let plain_cell = elem(StructType::TD, vec![elem(StructType::P, Vec::new())]);
    let plain = elem(StructType::Table, vec![elem(StructType::TR, vec![plain_cell])]);
    assert!(!contains_nested_table(&plain));
}

#[test]
fn table_bounds_take_only_upright_cell_spans() {
    let mut bounded = issue_table();
    let span = |x: f32, rotation_degrees: f32| TextSpan {
        bbox: Rect::new(x, 100.0, 40.0, 10.0),
        rotation_degrees,
        ..Default::default()
    };
    bounded.rows[1].cells[0].spans.push(span(10.0, 0.0));
    bounded.rows[1].cells[1].spans.push(span(200.0, 0.0));
    bounded.rows[1].cells[2].spans.push(span(900.0, 90.0));
    assert_eq!(cell_span_bounds(&bounded), Some(Rect::new(10.0, 100.0, 230.0, 10.0)));
    assert_eq!(cell_span_bounds(&issue_table()), None);
}

use super::*;
use crate::types::BoundingBox;
use crate::types::internal::OcrWordBox;

fn table(rows: &[&[&str]]) -> Table {
    Table {
        cells: rows
            .iter()
            .map(|row| row.iter().map(|cell| cell.to_string()).collect())
            .collect(),
        bounding_box: Some(BoundingBox {
            x0: 0.0,
            y0: 0.0,
            x1: 1.0,
            y1: 0.5,
        }),
        page_number: 3,
        ..Default::default()
    }
}

/// A read whose line `n` stands at `0.1 * n`.
fn read(lines: &[&str]) -> InternalDocument {
    let mut doc = InternalDocument::new("pdf");
    for (number, line) in lines.iter().enumerate() {
        let top = number as f32 * 0.1;
        doc.ocr_word_lines.push(
            line.split_whitespace()
                .enumerate()
                .map(|(word, text)| OcrWordBox {
                    text: text.into(),
                    bounds: [0.05 * word as f32, top, 0.05 * word as f32 + 0.04, top + 0.05],
                })
                .collect(),
        );
    }
    doc
}

#[test]
fn one_of_two_tables_with_the_same_words_goes() {
    let doc = read(&["Year Total", "1967 377"]);
    let areas = [
        table(&[&["Year", "Total"], &["1967", "377"]]),
        table(&[&["Year", "Total"], &["1967", "377"]]),
    ];

    let dropped = repeated_tables(&areas, 1, &doc);

    assert_eq!(dropped.iter().filter(|&&dropped| dropped).count(), 1, "{dropped:?}");
}

#[test]
fn the_table_with_more_read_words_stays_over_the_table_with_more_cells() {
    let doc = read(&["Year Total", "1967 377", "1968 410"]);
    let read_words = table(&[&["Year", "Total"], &["1967", "377"], &["1968", "410"]]);
    let more_cells = table(&[
        &["Year", "Total", "x", "y"],
        &["1967", "377", "noise", "noise"],
        &["more", "noise", "noise", "noise"],
    ]);

    assert_eq!(
        repeated_tables(&[read_words.clone(), more_cells.clone()], 1, &doc),
        [false, true]
    );
    assert_eq!(repeated_tables(&[more_cells, read_words], 1, &doc), [true, false]);
}

/// A table over `top..bottom` of the page, across its width.
fn table_over(top: f64, bottom: f64, rows: &[&[&str]]) -> Table {
    let mut table = table(rows);
    table.bounding_box = Some(BoundingBox {
        x0: 0.0,
        y0: top,
        x1: 1.0,
        y1: bottom,
    });
    table
}

#[test]
fn a_table_comes_back_when_the_table_that_replaced_it_goes() {
    let doc = read(&["alpha bravo", "charlie delta", "echo foxtrot", "golf hotel"]);
    let areas = [
        table_over(0.0, 0.9, &[&["alpha", "bravo"], &["charlie", "delta"]]),
        // The engine table holds more read words than this one, so it replaces it.
        table_over(0.0, 0.3, &[&["alpha"]]),
        // This one holds more read words than the engine table, which then goes.
        table_over(
            0.5,
            0.9,
            &[&["charlie", "delta"], &["echo", "foxtrot"], &["golf", "hotel"]],
        ),
    ];

    let dropped = repeated_tables(&areas, 1, &doc);

    assert_eq!(dropped, [true, false, false]);
}

#[test]
fn tables_that_do_not_overlap_both_stay() {
    let doc = read(&["Year Total"]);
    let mut below = table(&[&["Year", "Total"]]);
    below.bounding_box = Some(BoundingBox {
        x0: 0.0,
        y0: 0.6,
        x1: 1.0,
        y1: 0.9,
    });

    assert_eq!(
        repeated_tables(&[table(&[&["Year", "Total"]]), below], 1, &doc),
        [false, false]
    );
}

#[test]
fn a_dropped_table_leaves_both_lists_and_the_ids_stay_in_step() {
    let named = |id: &str, cell: &str| {
        let mut table = table(&[&[cell]]);
        table.table_id = Some(id.to_string());
        table
    };
    let grid = |table: &Table| crate::types::internal::table_grid::TableGridSidecar {
        table: table.clone(),
        grid: Default::default(),
    };
    let mut tables = vec![named("table-1", "a"), named("table-2", "b"), named("table-3", "c")];
    let mut grids: Vec<_> = tables.iter().map(grid).collect();

    remove_tables(&[1, 2], &[true, false], &mut tables, &mut grids);

    let ids = |tables: Vec<&Table>| tables.iter().map(|table| table.table_id.clone()).collect::<Vec<_>>();
    let expected = [Some("table-1".to_string()), Some("table-2".to_string())];
    assert_eq!(ids(tables.iter().collect()), expected);
    assert_eq!(ids(grids.iter().map(|grid| &grid.table).collect()), expected);
}

#[test]
fn a_read_without_word_boxes_keeps_the_engine_table() {
    let mut doc = read(&["Year Total"]);
    doc.ocr_word_lines.clear();
    // With no read words to count, the function of the native route takes the table with more cells.
    let areas = [
        table(&[&["Year", "Total"]]),
        table(&[&["Year", "Total", "Change"], &["1967", "377", "12"]]),
    ];

    let dropped = repeated_tables(&areas, 1, &doc);

    assert_eq!(dropped, [false, true]);
}

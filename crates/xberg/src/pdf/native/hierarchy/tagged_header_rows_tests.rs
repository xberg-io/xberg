use super::*;

#[test]
fn each_table_reads_only_the_body_cells_it_can_grow_over() {
    const TABLES: usize = 2_000;
    let row = |table: usize| table as f32 * 1_000.0;
    let mut tables: Vec<TableExtent> = (0..TABLES)
        .map(|table| TableExtent {
            cols: (0.0, 100.0),
            rows: (row(table), row(table) + 30.0),
            grown_rows: (row(table), row(table) + 30.0),
        })
        .collect();
    let body: Vec<BandRun> = (0..TABLES)
        .map(|table| BandRun {
            index: table,
            cols: (0.0, 100.0),
            rows: (row(table) + 32.0, row(table) + 42.0),
        })
        .collect();
    HEADER_CELLS_VISITED.set(0);

    grow_tables_over_tagged_header_rows(&mut tables, body, 0.0);

    for (table, extent) in tables.iter().enumerate() {
        assert_eq!(extent.grown_rows.1, row(table) + 42.0);
    }
    assert_eq!(HEADER_CELLS_VISITED.get(), TABLES);
}

#[test]
fn a_table_skips_the_body_cells_that_cannot_reach_it() {
    const TABLES: usize = 2_000;
    let row = |table: usize| table as f32 * 1_000.0;
    let mut tables: Vec<TableExtent> = (0..TABLES)
        .map(|table| TableExtent {
            cols: (0.0, 100.0),
            rows: (row(table), row(table) + 30.0),
            grown_rows: (row(table), row(table) + 30.0),
        })
        .collect();
    let mut body: Vec<BandRun> = (0..TABLES)
        .map(|table| BandRun {
            index: table,
            cols: (0.0, 100.0),
            rows: (row(table) + 32.0, row(table) + 42.0),
        })
        .collect();
    // Beside every table's columns, and tall enough to reach down to the lowest one.
    body.push(BandRun {
        index: TABLES,
        cols: (200.0, 300.0),
        rows: (row(TABLES), row(TABLES) + 1_000_000.0),
    });
    HEADER_CELLS_VISITED.set(0);

    grow_tables_over_tagged_header_rows(&mut tables, body, 0.0);

    for (table, extent) in tables.iter().enumerate() {
        assert_eq!(extent.grown_rows.1, row(table) + 42.0);
    }
    assert_eq!(HEADER_CELLS_VISITED.get(), 2 * TABLES);
}

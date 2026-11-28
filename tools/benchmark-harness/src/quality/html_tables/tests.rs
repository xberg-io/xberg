use super::*;

fn texts(table: &TableNode) -> Vec<(usize, usize, usize, usize, &str)> {
    table
        .cells
        .iter()
        .map(|cell| (cell.row, cell.col, cell.rowspan, cell.colspan, cell.text.as_str()))
        .collect()
}

#[test]
fn parses_rows_cells_and_spans() {
    let html = r#"<table border="1"><thead><tr><th colspan="2">Head &amp; Tail</th></tr></thead>
        <tbody><tr><td rowspan=2>k</td><td>v<sup>1</sup></td></tr><tr><td>v2</td></tr></tbody></table>"#;
    let tables = parse_html_tables(html);
    assert_eq!(tables.len(), 1);
    let table = &tables[0];
    assert_eq!(table.n_rows, 3);
    assert_eq!(table.n_cols, 2);
    assert_eq!(table.header_rows, 1);
    assert!(table.spans_recoverable);
    assert_eq!(
        texts(table),
        vec![
            (0, 0, 1, 2, "Head & Tail"),
            (1, 0, 2, 1, "k"),
            (1, 1, 1, 1, "v1"),
            (2, 0, 1, 1, "v2"),
        ]
    );
    assert!(table.cells[0].is_header);
    assert!(!table.cells[1].is_header);
}

#[test]
fn closes_cells_and_rows_left_open() {
    let tables = parse_html_tables("<TABLE><TR><TD>a<TD>b<TR><TD>c</TABLE>");
    assert_eq!(tables.len(), 1);
    assert_eq!(
        texts(&tables[0]),
        vec![(0, 0, 1, 1, "a"), (0, 1, 1, 1, "b"), (1, 0, 1, 1, "c")]
    );
}

#[test]
fn keeps_separate_tables_and_flattens_nested_ones() {
    let html = "<table><tr><td>x<table><tr><td>inner</td></tr></table></td></tr></table>\
        text with a < sign<!-- <table><tr><td>comment</td></tr></table> -->\
        <table><tr><td>&#x41;&#66;&nbsp;c</td></tr></table>";
    let tables = parse_html_tables(html);
    assert_eq!(tables.len(), 2);
    assert_eq!(texts(&tables[0]), vec![(0, 0, 1, 1, "x inner")]);
    assert_eq!(tables[1].cells[0].text, "AB c");
}

#[test]
fn finds_gfm_and_html_tables_in_output() {
    let output = "# Report\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\nSome prose.\n\n\
        <table><tr><td>x</td><td>y</td></tr></table>\n";
    let tables = tables_in_output(output);
    assert_eq!(tables.len(), 2);
    assert_eq!(
        texts(&tables[0]),
        vec![
            (0, 0, 1, 1, "a"),
            (0, 1, 1, 1, "b"),
            (1, 0, 1, 1, "1"),
            (1, 1, 1, 1, "2")
        ]
    );
    assert!(!tables[0].spans_recoverable);
    assert_eq!(texts(&tables[1]), vec![(0, 0, 1, 1, "x"), (0, 1, 1, 1, "y")]);
}

#[test]
fn output_without_tables_has_none() {
    assert!(tables_in_output("Just a paragraph with a | pipe.").is_empty());
}

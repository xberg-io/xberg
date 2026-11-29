use super::*;

/// Upstream's own output for this input (`md_tex_filter` at the pinned revision): the separator
/// row and the `12:30` cell are dropped because their converted lines contain `---` or `:`.
const COLON_TABLE: &str = "<table border=\"1\" >\n    <tr>\n      <td colspan=\"1\" rowspan=\"1\">Name</td>\n      \
<td colspan=\"1\" rowspan=\"1\">Time</td>\n    </tr>\n    <tr>\n      <td colspan=\"1\" rowspan=\"1\">run</td>\n    \
</tr>\n    <tr>\n      <td colspan=\"1\" rowspan=\"1\">walk</td>\n      <td colspan=\"1\" rowspan=\"1\">5</td>\n    \
</tr>\n</table>";

#[test]
fn converts_pipe_tables_as_upstream_does() {
    let output = "Intro text\n\n| Name | Time |\n|---|---|\n| run | 12:30 |\n| walk | 5 |\n\nAfter.";
    assert_eq!(tables_in_output(output), vec![COLON_TABLE.to_string()]);
}

#[test]
fn a_single_pipe_row_is_not_a_table() {
    assert!(tables_in_output("| only | row |\n\nprose").is_empty());
    assert!(tables_in_output("Just a paragraph with a | pipe.").is_empty());
}

#[test]
fn html_tables_come_first_and_verbatim() {
    let html = "<table><tr><td>x</td></tr></table>";
    let tables = tables_in_output(&format!("{html}\n\n| a | b |\n|---|---|\n| 1 | 2 |\n"));
    assert_eq!(tables.len(), 2);
    assert_eq!(tables[0], html);
    assert!(tables[1].starts_with("<table border=\"1\" >"));
}

#[test]
fn extracts_outermost_tables_only() {
    let text = "a <table><tr><td><table><tr><td>in</td></tr></table></td></tr></table> b <table x>2</table>";
    let tables = split_html_tables(text);
    assert_eq!(
        tables,
        vec![
            "<table><tr><td><table><tr><td>in</td></tr></table></td></tr></table>".to_string(),
            "<table x>2</table>".to_string(),
        ]
    );
    assert!(split_html_tables("<table><tr><td>unclosed").is_empty());
}

#[test]
fn renders_structural_tables_with_spans() {
    let table = TableNode {
        n_rows: 2,
        n_cols: 2,
        header_rows: 1,
        cells: vec![
            crate::quality::structural_sidecar::Cell {
                row: 0,
                col: 0,
                rowspan: 1,
                colspan: 2,
                is_header: true,
                text: "A & B".to_string(),
            },
            crate::quality::structural_sidecar::Cell {
                row: 1,
                col: 0,
                rowspan: 1,
                colspan: 1,
                is_header: false,
                text: "1".to_string(),
            },
        ],
        spans_recoverable: true,
    };
    assert_eq!(
        table_node_html(&table),
        "<table><tr><td colspan=\"2\" rowspan=\"1\">A &amp; B</td></tr>\
         <tr><td colspan=\"1\" rowspan=\"1\">1</td></tr></table>"
    );
}

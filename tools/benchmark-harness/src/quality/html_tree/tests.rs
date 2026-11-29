use super::*;

#[test]
fn closes_cells_and_rows_left_open() {
    let nodes = parse("<TABLE><TR><TD>a<TD>b<TR><TD>c</TABLE>");
    assert_eq!(
        serialize(&nodes),
        "<table><tr><td>a</td><td>b</td></tr><tr><td>c</td></tr></table>"
    );
}

#[test]
fn keeps_inline_elements_void_elements_and_decoded_text() {
    let nodes = parse("<table><tr><td>A &amp; <b>B</b><br>C</td></tr></table>");
    assert_eq!(serialize(&nodes), "<table><tr><td>A & <b>B</b><br/>C</td></tr></table>");
    let table = find_first(&nodes, "table").unwrap();
    assert_eq!(table.descendant_count(), 4);
}

#[test]
fn parses_attributes_in_every_quoting_style() {
    let nodes = parse(r#"<td COLSPAN='2' class=x data-a="1 2">t</td>"#);
    let cell = find_first(&nodes, "td").unwrap();
    assert_eq!(
        cell.attrs,
        vec![
            ("colspan".to_string(), "2".to_string()),
            ("class".to_string(), "x".to_string()),
            ("data-a".to_string(), "1 2".to_string()),
        ]
    );
}

#[test]
fn nested_tables_close_only_their_own_cells() {
    let nodes = parse("<table><tr><td>x<table><tr><td>in<td>two</table>y</td></tr></table>");
    assert_eq!(
        serialize(&nodes),
        "<table><tr><td>x<table><tr><td>in</td><td>two</td></tr></table>y</td></tr></table>"
    );
}

#[test]
fn drops_comments_and_ignores_stray_end_tags() {
    let nodes = parse("a < b<!-- <td> --></td><p>c</p>");
    assert_eq!(serialize(&nodes), "a < b<p>c</p>");
}

use super::*;

#[test]
fn wraps_a_trimmed_table_in_upstream_document_form() {
    assert_eq!(
        normalized_html_table("<table><tr><td> a </td><td>b</td></tr></table>"),
        r#"<html><body><table border="1" ><tr><td>a</td><td>b</td></tr></table></body></html>"#
    );
}

#[test]
fn unwraps_sections_renames_headers_and_strips_presentation_attributes() {
    let html =
        r#"<table style="x"><thead><tr><th align="left">H</th></tr></thead><tbody><tr><td>1</td></tr></tbody></table>"#;
    assert_eq!(
        normalized_html_table(html),
        r#"<html><body><table border="1" ><tr><td>H</td></tr><tr><td>1</td></tr></table></body></html>"#
    );
}

#[test]
fn cleans_sup_sub_span_and_math() {
    let html = r#"<table><tr><td>x<sup>2</sup><span>!</span></td><td><math alttext="y^2">y2</math></td></tr></table>"#;
    assert_eq!(
        normalized_html_table(html),
        r#"<html><body><table border="1" ><tr><td>x2!</td><td>y^2</td></tr></table></body></html>"#
    );
}

#[test]
fn input_without_a_table_normalizes_to_nothing() {
    assert_eq!(normalized_html_table("plain text"), "");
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
fn blank_runs_spanning_lines_vanish_and_same_line_ones_keep_one_space() {
    assert_eq!(
        normalized_html_table("<table>\n  <tr>\n    <td> A &amp; B </td>\n    <td>&lt;5</td>\n  </tr>\n</table>"),
        r#"<html><body><table border="1" ><tr><td>A & B</td><td><5</td></tr></table></body></html>"#
    );
    assert_eq!(
        normalized_html_table("<table> <tr>\t<td>a</td>  </tr> </table>"),
        r#"<html><body><table border="1" > <tr> <td>a</td> </tr> </table></body></html>"#
    );
    assert_eq!(
        normalized_html_table("<table>\n\t<tr><td>a</td></tr>\r\n</table>"),
        r#"<html><body><table border="1" ><tr><td>a</td></tr></table></body></html>"#
    );
}

#[test]
fn blank_runs_merged_by_unwrapping_collapse_again() {
    assert_eq!(
        normalized_html_table("<table><thead><tr><td>a</td></tr></thead> <tbody>\n<tr><td>b</td></tr></tbody></table>"),
        r#"<html><body><table border="1" ><tr><td>a</td></tr><tr><td>b</td></tr></table></body></html>"#
    );
}

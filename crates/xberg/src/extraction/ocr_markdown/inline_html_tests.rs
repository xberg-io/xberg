//! Inline HTML in a VLM Markdown response: what becomes structure and what stays text (#3492).

use super::*;

fn markdown(text: &str) -> String {
    let document = markdown_ocr_document(text, None).unwrap().expect("structure");
    crate::rendering::render_markdown(&document)
}

#[test]
fn inline_sup_and_br_in_a_paragraph_become_a_superscript_and_a_line_break() {
    assert_eq!(
        markdown("# T\n\nE = mc<sup>2</sup><br>next line"),
        "# T\n\nE = mc<sup>2</sup>\\\nnext line\n"
    );
}

#[test]
fn inline_sub_becomes_a_subscript_annotation() {
    let document = markdown_ocr_document("# T\n\nH<SUB>2</SUB>O", None)
        .unwrap()
        .expect("structure");
    let paragraph = &document.elements[1];
    assert_eq!(paragraph.text, "H2O");
    assert_eq!(paragraph.annotations, [crate::types::builder::subscript(1, 2)]);
    assert_eq!(
        crate::rendering::render_html(&document),
        "<h1>T</h1>\n<p>H<sub>2</sub>O</p>\n"
    );
}

#[test]
fn a_paragraph_whose_only_markup_is_inline_html_is_structure() {
    let document = markdown_ocr_document("E = mc<sup>2</sup>", None)
        .unwrap()
        .expect("structure");
    assert_eq!(crate::rendering::render_markdown(&document), "E = mc<sup>2</sup>\n");
}

#[test]
fn br_and_sup_in_a_gfm_table_cell_become_a_cell_break_and_a_superscript() {
    let document = markdown_ocr_document("| A | B |\n|---|---|\n| x<br/>y | m<sup>2</sup> |", None)
        .unwrap()
        .expect("structure");
    assert_eq!(document.tables[0].cells, [["A", "B"], ["x\ny", "m2"]]);
    assert_eq!(
        crate::rendering::render_markdown(&document),
        "| A | B |\n| --- | --- |\n| x<br>y | m<sup>2</sup> |\n"
    );
    assert!(
        crate::rendering::render_html(&document).contains("<td>x<br>y</td>\n<td>m<sup>2</sup></td>"),
        "{}",
        crate::rendering::render_html(&document)
    );
}

#[cfg(feature = "html")]
#[test]
fn br_and_sup_in_an_html_table_cell_become_a_cell_break_and_a_superscript() {
    let document = markdown_ocr_document(
        "<table><tr><th>A</th><th>B</th></tr><tr><td>x<br>y</td><td>m<sup>2</sup></td></tr></table>",
        None,
    )
    .unwrap()
    .expect("structure");
    assert_eq!(document.tables[0].cells, [["A", "B"], ["x\ny", "m2"]]);
    assert_eq!(
        crate::rendering::render_markdown(&document),
        "| A | B |\n| --- | --- |\n| x<br>y | m<sup>2</sup> |\n"
    );
}

#[cfg(feature = "html")]
#[test]
fn a_merged_html_table_keeps_its_spans_and_cell_breaks_in_html_output() {
    let document = markdown_ocr_document(
        "<table><tr><th colspan=\"2\">A<br>B</th></tr><tr><td>x</td><td>m<sup>2</sup></td></tr></table>",
        None,
    )
    .unwrap()
    .expect("structure");
    let html = crate::rendering::render_html(&document);
    assert!(
        html.contains("<th colspan=\"2\">A<br />\nB</th>") && html.contains("<td>m<sup>2</sup></td>"),
        "{html}"
    );
    assert!(!html.contains(MARKERS), "{html}");
}

#[test]
fn a_br_in_a_list_item_is_a_line_break_and_in_a_heading_a_space() {
    assert_eq!(markdown("# A<br>B\n\n- one<br>two"), "# A B\n\n- one\\\n  two\n");
}

#[test]
fn other_tags_unpaired_tags_and_tags_with_attributes_stay_escaped_text() {
    assert_eq!(
        markdown("# T\n\n<b>x</b> <sup onclick=\"a()\">y</sup> <script>z</script> a<sup>b"),
        "# T\n\n\\<b\\>x\\</b\\> \\<sup onclick=\"a()\"\\>y\\</sup\\> \\<script\\>z\\</script\\> a\\<sup\\>b\n"
    );
}

#[test]
fn tags_in_code_spans_and_escaped_entities_stay_literal() {
    assert_eq!(
        markdown("# T\n\n`a<br>b` and &lt;br&gt; and &lt;sup&gt;x&lt;/sup&gt;"),
        "# T\n\n`a<br>b` and \\<br\\> and \\<sup\\>x\\</sup\\>\n"
    );
}

#[cfg(feature = "html")]
#[test]
fn an_unpaired_script_tag_in_an_html_table_cell_stays_escaped_text() {
    let document = markdown_ocr_document(
        "<table><tr><th>A</th><th>B</th></tr><tr><td>x<sup>2</td><td>y</sub>3</td></tr></table>",
        None,
    )
    .unwrap()
    .expect("structure");
    assert_eq!(document.tables[0].cells, [["A", "B"], ["x<sup>2", "y</sub>3"]]);
    assert_eq!(
        crate::rendering::render_markdown(&document),
        "| A | B |\n| --- | --- |\n| x\\<sup\\>2 | y\\</sub\\>3 |\n"
    );
}

#[test]
fn a_line_break_survives_the_merge_of_uniformly_bold_paragraphs() {
    let rendered = markdown("**bold<br>line**\n\n**next bold**");
    assert!(rendered.contains("\\\n"), "{rendered}");
    assert!(!rendered.contains("bold line"), "{rendered}");
}

#[test]
fn crossed_script_tags_in_a_paragraph_stay_escaped_text() {
    assert_eq!(
        markdown("# T\n\nx<sup>a<sub>b</sup>c</sub>"),
        "# T\n\nx\\<sup\\>a\\<sub\\>b\\</sup\\>c\\</sub\\>\n"
    );
}

#[test]
fn crossed_script_tags_in_a_gfm_table_cell_stay_text() {
    let document = markdown_ocr_document("| A |\n|---|\n| x<sup>a<sub>b</sup>c</sub> |", None)
        .unwrap()
        .expect("structure");
    assert_eq!(document.tables[0].cells, [["A"], ["x<sup>a<sub>b</sup>c</sub>"]]);
}

#[cfg(feature = "html")]
#[test]
fn crossed_script_tags_in_an_html_table_cell_stay_text() {
    let document = markdown_ocr_document(
        "<table><tr><th>A</th></tr><tr><td>x<sup>a<sub>b</sup>c</sub></td></tr></table>",
        None,
    )
    .unwrap()
    .expect("structure");
    assert_eq!(document.tables[0].cells, [["A"], ["x<sup>a<sub>b</sup>c</sub>"]]);
}

#[test]
fn a_table_markdown_carries_the_cell_scripts_and_breaks_while_the_cells_stay_plain() {
    let document = markdown_ocr_document("| A | B |\n|---|---|\n| 10<sup>-3</sup> | x<br>H<sub>2</sub>O |", None)
        .unwrap()
        .expect("structure");
    let table = &document.tables[0];
    assert_eq!(table.cells, [["A", "B"], ["10-3", "x\nH2O"]]);
    assert_eq!(
        crate::table_to_markdown(table),
        "| A | B |\n| --- | --- |\n| 10<sup>-3</sup> | x<br>H<sub>2</sub>O |\n"
    );
}

#[test]
fn numeric_character_references_to_the_markers_do_not_forge_scripts() {
    let document = markdown_ocr_document("# T\n\n&#xE000;x&#xE001; and &#57346;y&#57347; z&#xe004;w", None)
        .unwrap()
        .expect("structure");
    assert_eq!(document.elements[1].text, "x and y zw");
    assert!(document.elements[1].annotations.is_empty());
}

#[cfg(feature = "html")]
#[test]
fn numeric_character_references_to_the_markers_do_not_forge_scripts_in_an_html_table() {
    let document = markdown_ocr_document(
        "<table><tr><th>A</th></tr><tr><td>&#xE000;x&#XE001; &#057346;y&#57347 z&#xE0041;</td></tr></table>",
        None,
    )
    .unwrap()
    .expect("structure");
    assert_eq!(document.tables[0].cells, [["A"], ["x y z\u{E0041}"]]);
    assert!(!crate::rendering::render_html(&document).contains("<sup>"));
}

#[cfg(feature = "html")]
#[test]
fn adjacent_semicolonless_marker_references_are_all_removed() {
    let document = markdown_ocr_document(
        "<table><tr><th>A</th></tr><tr><td>&#xE000&#xE001x&#57346&#57347y</td></tr></table>",
        None,
    )
    .unwrap()
    .expect("structure");
    assert_eq!(document.tables[0].cells, [["A"], ["xy"]]);
}

#[cfg(feature = "html")]
#[test]
fn a_br_form_with_extra_whitespace_is_a_cell_break_in_an_html_table_too() {
    let document = markdown_ocr_document("<table><tr><th>A</th></tr><tr><td>a<br  />b</td></tr></table>", None)
        .unwrap()
        .expect("structure");
    assert_eq!(document.tables[0].cells, [["A"], ["a\nb"]]);
    assert_eq!(markdown("# T\n\na<BR  />b<Br />c"), "# T\n\na\\\nb\\\nc\n");
}

#[test]
fn nested_scripts_with_equal_bounds_keep_their_nesting_in_the_table_markdown() {
    let document = markdown_ocr_document("| A |\n|---|\n| <sup><sub>2</sub></sup> |", None)
        .unwrap()
        .expect("structure");
    assert_eq!(
        crate::table_to_markdown(&document.tables[0]),
        "| A |\n| --- |\n| <sub><sup>2</sup></sub> |\n"
    );
}

#[test]
fn literal_angle_brackets_in_a_decorated_cell_are_escaped_in_the_table_markdown() {
    let document = markdown_ocr_document("| A |\n|---|\n| K<sup>2</sup> <b>x</b> |", None)
        .unwrap()
        .expect("structure");
    assert_eq!(document.tables[0].cells[1][0], "K2 <b>x</b>");
    assert_eq!(
        crate::table_to_markdown(&document.tables[0]),
        "| A |\n| --- |\n| K<sup>2</sup> \\<b\\>x\\</b\\> |\n"
    );
}

#[test]
fn a_script_nested_to_the_end_of_another_closes_first_in_the_table_markdown() {
    let document = markdown_ocr_document("| A |\n|---|\n| <sup>a<sub>b</sub></sup> |", None)
        .unwrap()
        .expect("structure");
    assert_eq!(
        crate::table_to_markdown(&document.tables[0]),
        "| A |\n| --- |\n| <sup>a<sub>b</sub></sup> |\n"
    );
}

#[test]
fn bold_marks_in_a_table_cell_stay_on_their_words() {
    let mut wrong = Vec::new();
    for (rows, expected) in [
        ("**Total** | 5", "| **Total** | 5 |"),
        ("one<br>**Total** amount | 5", "| one<br>**Total** amount | 5 |"),
        ("one<br>**Total** | **sum**", "| one<br>**Total** | **sum** |"),
        ("**Total** | 10<sup>6</sup>", "| **Total** | 10<sup>6</sup> |"),
        (
            "**Total** | 5 |\n| H<sub>2</sub>O | 1",
            "| **Total** | 5 |\n| H<sub>2</sub>O | 1 |",
        ),
    ] {
        let written = markdown(&format!("| A | B |\n| --- | --- |\n| {rows} |\n"));
        let body: Vec<&str> = written
            .lines()
            .skip_while(|line| !line.starts_with("| --- |"))
            .skip(1)
            .collect();
        let actual = body.join("\n").trim_end().to_string();
        if actual != expected {
            wrong.push(format!("expected {expected}\n  actual {actual}"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn bold_and_scripts_in_marked_table_cells_keep_their_ranges() {
    let document = markdown_ocr_document(
        "| A | B |\n| --- | --- |\n| **one<br>two** | x<sup>2</sup> **y** |",
        None,
    )
    .unwrap()
    .expect("structure");
    assert_eq!(document.tables[0].cells, [["A", "B"], ["one\ntwo", "x2 y"]]);
    assert_eq!(
        crate::table_to_markdown(&document.tables[0]),
        "| A | B |\n| --- | --- |\n| **one**<br>**two** | x<sup>2</sup> **y** |\n"
    );
}

#[test]
fn a_backslash_before_an_angle_bracket_cannot_unescape_it_in_the_table_markdown() {
    let document = markdown_ocr_document("| A |\n|---|\n| x<sup>2</sup> \\\\<script> |", None)
        .unwrap()
        .expect("structure");
    assert_eq!(document.tables[0].cells[1][0], "x2 \\<script>");
    assert_eq!(
        crate::table_to_markdown(&document.tables[0]),
        "| A |\n| --- |\n| x<sup>2</sup> \\\\\\<script\\> |\n"
    );
}

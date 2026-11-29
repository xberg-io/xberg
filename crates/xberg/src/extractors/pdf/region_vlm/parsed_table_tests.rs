use super::replace_tests::{element_at, paragraph_at, region_hint, region_result, table_at, texts};
use super::tests::page_break;
use super::*;
use crate::pdf::structure::types::LayoutHintClass;

/// Markdown of a paragraph above a `class_name` region answered with `answer`, then `after`.
fn markdown_with_answer(class_name: LayoutHintClass, answer: &str, after: Vec<InternalElement>) -> String {
    let mut document = InternalDocument {
        escape_markdown: true,
        ..Default::default()
    };
    document.elements.push(paragraph_at(1, "above", 650.0, 700.0));
    document.elements.extend(after);
    inject_region_results(
        &mut document,
        vec![region_result(0, answer, region_hint(class_name, 300.0, 600.0))],
        None,
    );
    crate::rendering::render_markdown(&document)
}

#[test]
fn should_render_a_table_answer_as_a_table_with_line_breaks_lifted_and_other_html_escaped() {
    let answer = "| Name | Note |\n| --- | --- |\n| **Bold** | one<br>two |\n| Tag | <script>x</script> |";
    let below = vec![paragraph_at(1, "below", 100.0, 150.0)];

    assert_eq!(
        markdown_with_answer(LayoutHintClass::Table, answer, below),
        "above\n\n| Name | Note |\n| --- | --- |\n| Bold | one<br>two |\n| Tag | \\<script\\>x\\</script\\> |\n\nbelow\n"
    );
}

#[test]
fn should_keep_a_blank_line_in_a_table_answer_as_a_paragraph_break() {
    let answer = "| A | B |\n| --- | --- |\n| 1 | 2 |\n\nNote: values in USD\n\n| C | D |\n| --- | --- |\n| 3 | 4 |";
    let below = vec![paragraph_at(1, "below", 100.0, 150.0)];

    assert_eq!(
        markdown_with_answer(LayoutHintClass::Table, answer, below),
        "above\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n\nNote: values in USD\n\n| C | D |\n| --- | --- |\n| 3 | 4 |\n\nbelow\n"
    );
}

#[test]
fn should_keep_a_fenced_table_answer_as_one_escaped_paragraph_before_what_follows() {
    let answer = "```\n| A | B |\n| --- | --- |\n| 1 | 2 |";
    let markdown = markdown_with_answer(
        LayoutHintClass::Table,
        answer,
        vec![
            paragraph_at(1, "after", 100.0, 150.0),
            element_at(ElementKind::Heading { level: 2 }, 1, "Next", 50.0, 90.0),
        ],
    );

    assert_eq!(
        markdown,
        "above\n\n\\`\\`\\` | A | B | | --- | --- | | 1 | 2 |\n\nafter\n\n## Next\n"
    );
}

#[test]
fn should_fold_a_multi_line_answer_of_any_other_region_onto_one_line() {
    let below = vec![paragraph_at(1, "below", 100.0, 150.0)];

    assert_eq!(
        markdown_with_answer(LayoutHintClass::Other, "line one\nline two", below),
        "above\n\nline one line two\n\nbelow\n"
    );
}

/// A table region's answer, injected between a paragraph above and one below.
fn table_answer_document(answer: &str) -> InternalDocument {
    let mut document = InternalDocument {
        escape_markdown: true,
        ..Default::default()
    };
    document.elements.push(paragraph_at(1, "above", 650.0, 700.0));
    document.elements.push(paragraph_at(1, "below", 100.0, 150.0));
    inject_region_results(
        &mut document,
        vec![region_result(
            0,
            answer,
            region_hint(LayoutHintClass::Table, 300.0, 600.0),
        )],
        None,
    );
    document
}

const REGION_BOX: BoundingBox = BoundingBox {
    x0: 50.0,
    y0: 300.0,
    x1: 550.0,
    y1: 600.0,
};

#[test]
fn should_parse_a_table_answer_into_one_table_on_the_regions_page_and_box() {
    let document = table_answer_document("| Name | Qty |\n| --- | --- |\n| Bolts | 12 |");

    assert_eq!(document.tables.len(), 1);
    let table = &document.tables[0];
    assert_eq!(table.cells, [["Name", "Qty"], ["Bolts", "12"]]);
    assert_eq!(table.page_number, 1);
    assert_eq!(table.bounding_box, Some(REGION_BOX));
    let answer = &document.elements[1];
    assert_eq!(answer.kind, ElementKind::Table { table_index: 0 });
    assert_eq!((answer.page, answer.bbox), (Some(1), Some(REGION_BOX)));
    assert_eq!(
        crate::rendering::render_markdown(&document),
        "above\n\n| Name | Qty |\n| --- | --- |\n| Bolts | 12 |\n\nbelow\n"
    );
}

#[test]
fn should_list_a_parsed_table_answer_once_in_the_result_and_its_structure() {
    let document = table_answer_document("| Name | Qty |\n| --- | --- |\n| Bolts | 12 |");
    let result = crate::extraction::derive::derive_extraction_result(
        document,
        true,
        crate::core::config::OutputFormat::Markdown,
    );

    assert_eq!(result.tables.len(), 1);
    assert_eq!(result.tables[0].cells, [["Name", "Qty"], ["Bolts", "12"]]);
    let structure = result.document.expect("document structure");
    let tables: Vec<_> = structure
        .nodes
        .iter()
        .filter(|node| {
            matches!(
                node.content,
                crate::types::document_structure::NodeContent::Table { .. }
            )
        })
        .collect();
    assert_eq!(tables.len(), 1);
    assert_eq!(tables[0].page, Some(1));
}

#[cfg(feature = "office")]
#[test]
fn should_write_a_parsed_table_answer_as_one_docx_table() {
    use std::io::Read;

    let markdown =
        crate::rendering::render_markdown(&table_answer_document("| Name | Qty |\n| --- | --- |\n| Bolts | 12 |"));
    let docx = crate::rendering::render_docx(&markdown).expect("docx package");
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(docx)).expect("zip archive");
    let mut body = String::new();
    archive
        .by_name("word/document.xml")
        .expect("document part")
        .read_to_string(&mut body)
        .expect("utf-8 part");

    assert_eq!(body.matches("<w:tbl>").count(), 1);
    assert_eq!(body.matches("Bolts").count(), 1);
}

#[test]
fn should_write_a_parsed_table_answer_once_in_pdf_output() {
    let markdown =
        crate::rendering::render_markdown(&table_answer_document("| Name | Qty |\n| --- | --- |\n| Bolts | 12 |"));
    let pdf = crate::rendering::render_pdf(&markdown).expect("pdf output");
    let text = lopdf::Document::load_mem(&pdf)
        .expect("pdf parses")
        .extract_text(&[1])
        .expect("page text");

    assert_eq!(text.matches("Bolts").count(), 1);
}

#[test]
fn should_keep_block_html_in_a_table_answer_as_escaped_text() {
    let document = table_answer_document("| A |\n| --- |\n| 1 |\n\n<div onclick=\"x()\">hi</div>");

    assert_eq!(
        crate::rendering::render_markdown(&document),
        "above\n\n| A |\n| --- |\n| 1 |\n\n\\<div onclick=\"x()\"\\>hi\\</div\\>\n\nbelow\n"
    );
}

#[test]
fn should_list_only_the_answers_table_when_it_replaces_a_native_table() {
    let cells = [
        ["item", "q1", "q2", "q3"],
        ["north", "10", "20", "30"],
        ["south", "11", "21", "31"],
    ];
    let mut document = InternalDocument::default();
    let table = table_at(&mut document, 1, "native", 340.0, 580.0);
    document.tables[0].cells = cells
        .iter()
        .map(|row| row.iter().map(ToString::to_string).collect())
        .collect();
    document.elements.push(table);
    let below = table_at(&mut document, 2, "page-two", 340.0, 580.0);
    document.elements.push(page_break());
    document.elements.push(below);

    inject_region_results(
        &mut document,
        vec![region_result(
            0,
            "| Item | Q1 | Q2 | Q3 |\n| --- | --- | --- | --- |\n| North | 10 | 20 | 30 |\n| South | 11 | 21 | 31 |",
            region_hint(LayoutHintClass::Table, 300.0, 600.0),
        )],
        None,
    );

    let listed: Vec<(u32, &str)> = document
        .tables
        .iter()
        .map(|table| (table.page_number, table.cells[0][0].as_str()))
        .collect();
    assert_eq!(listed, [(2, "page-two"), (1, "Item")]);
    assert_eq!(
        texts(&document),
        [
            "table:| Item | Q1 | Q2 | Q3 |\n| --- | --- | --- | --- |\n| North | 10 | 20 | 30 |\n| South | 11 | 21 | 31 |\n".to_string(),
            "break".to_string(),
            "table:| page-two |".to_string(),
        ]
    );
}

#[test]
fn should_give_the_elements_of_two_identical_table_answers_distinct_ids() {
    let answer = "| Name | Qty |\n| --- | --- |\n| Bolts | 12 |";
    let mut document = InternalDocument::default();
    document.elements.push(paragraph_at(1, "one", 650.0, 700.0));
    document.elements.push(page_break());
    document.elements.push(paragraph_at(2, "two", 650.0, 700.0));
    inject_region_results(
        &mut document,
        vec![
            region_result(0, answer, region_hint(LayoutHintClass::Table, 300.0, 600.0)),
            region_result(1, answer, region_hint(LayoutHintClass::Table, 300.0, 600.0)),
        ],
        None,
    );

    assert_eq!(document.tables.len(), 2);
    let ids: ahash::AHashSet<_> = document.elements.iter().map(|element| element.id.clone()).collect();
    assert_eq!(ids.len(), document.elements.len());
}

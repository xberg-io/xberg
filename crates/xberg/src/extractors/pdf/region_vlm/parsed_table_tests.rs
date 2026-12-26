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
        "above\n\n| Name | Note |\n| --- | --- |\n| **Bold** | one<br>two |\n| Tag | \\<script\\>x\\</script\\> |\n\nbelow\n"
    );
}

/// Guard: a note between two tables stays between them, each table once; main renders this the same.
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
fn should_keep_what_follows_a_table_answer_with_an_unterminated_fence() {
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
        "above\n\n\\`\\`\\`\n| A | B |\n\\| --- | --- |\n| 1 | 2 |\n\nafter\n\n## Next\n"
    );
}

#[test]
fn should_parse_a_table_answer_wrapped_in_one_fence_into_a_table() {
    for opening in ["```", "```markdown", "```md", "```Markdown"] {
        let document = table_answer_document(&format!(
            "{opening}\n| Name | Qty |\n| --- | --- |\n| Bolts | 12 |\n```\n"
        ));

        assert_eq!(document.tables.len(), 1, "{opening}");
        assert_eq!(
            document.tables[0].cells,
            [["Name", "Qty"], ["Bolts", "12"]],
            "{opening}"
        );
        assert_eq!(
            crate::rendering::render_markdown(&document),
            "above\n\n| Name | Qty |\n| --- | --- |\n| Bolts | 12 |\n\nbelow\n",
            "{opening}"
        );
    }
}

#[test]
fn should_keep_the_rows_of_a_table_answer_without_a_table_on_their_own_lines() {
    let answer = "| Name | Qty |\n| Bolts | 12 |";
    let document = table_answer_document(answer);

    assert!(document.tables.is_empty());
    assert_eq!(
        crate::rendering::render_markdown(&document),
        "above\n\n| Name | Qty |\n| Bolts | 12 |\n\nbelow\n"
    );
}

#[test]
fn should_keep_the_native_table_and_warn_when_a_table_answer_is_over_the_cell_limit() {
    let mut document = InternalDocument::default();
    let table = table_at(&mut document, 1, "native", 340.0, 580.0);
    document.tables[0].cells = vec![vec!["Name".into(), "Qty".into()], vec!["Bolts".into(), "12".into()]];
    document.elements.push(table);
    let limits = crate::extractors::security::SecurityLimits {
        max_table_cells: 3,
        ..Default::default()
    };

    inject_region_results(
        &mut document,
        vec![region_result(
            0,
            "| Name | Qty | Unit |\n| --- | --- | --- |\n| Bolts | 12 | box |",
            region_hint(LayoutHintClass::Table, 300.0, 600.0),
        )],
        Some(&limits),
    );

    assert_eq!(
        texts(&document),
        ["table:| Name | Qty |\n| --- | --- |\n| Bolts | 12 |\n"]
    );
    assert_eq!(document.tables.len(), 1);
    assert_eq!(document.processing_warnings.len(), 1);
    assert_eq!(document.processing_warnings[0].source, "region_vlm");
}

#[test]
fn should_demote_a_heading_in_a_table_answer_to_a_paragraph() {
    let document = table_answer_document("# Revenue\n\n| Name | Qty |\n| --- | --- |\n| Bolts | 12 |");

    let kinds: Vec<_> = document.elements.iter().map(|element| element.kind).collect();
    assert_eq!(
        kinds,
        [
            ElementKind::Paragraph,
            ElementKind::Paragraph,
            ElementKind::Table { table_index: 0 },
            ElementKind::Paragraph
        ]
    );
    assert_eq!(document.elements[1].text, "Revenue");
    assert_eq!(
        crate::rendering::render_markdown(&document),
        "above\n\nRevenue\n\n| Name | Qty |\n| --- | --- |\n| Bolts | 12 |\n\nbelow\n"
    );
}

#[test]
fn should_list_the_answers_table_on_its_prebuilt_page_in_place_of_the_native_one() {
    let mut document = InternalDocument::default();
    let table = table_at(&mut document, 1, "native", 340.0, 580.0);
    document.tables[0].cells = vec![vec!["Name".into(), "Qty".into()], vec!["Bolts".into(), "12".into()]];
    document.elements.push(table);
    let mut pages: Vec<crate::types::PageContent> = (1..=2)
        .map(|page_number| crate::types::PageContent {
            page_number,
            content: String::new(),
            tables: Vec::new(),
            image_indices: Vec::new(),
            image_preprocessing: None,
            hierarchy: None,
            is_blank: None,
            layout_regions: Vec::new(),
            speaker_notes: None,
            section_name: None,
            sheet_name: None,
            ocr_confidence: None,
            native_content: None,
            geometry: None,
            viewports: Vec::new(),
        })
        .collect();
    super::super::pages::reconcile_native_page_tables(&mut pages, &document.tables);
    document.prebuilt_pages = Some(pages);

    inject_region_results(
        &mut document,
        vec![region_result(
            0,
            "| Name | Qty |\n| --- | --- |\n| Bolts | 12 |",
            region_hint(LayoutHintClass::Table, 300.0, 600.0),
        )],
        None,
    );
    super::super::native_finalize::reconcile_region_answer_pages(
        &mut document,
        crate::types::ExtractionMethod::Native,
        &[],
    );

    let pages = document.prebuilt_pages.as_ref().expect("pages");
    assert_eq!(pages[0].tables.len(), 1);
    assert_eq!(pages[0].tables[0].bounding_box, Some(REGION_BOX));
    assert_eq!(pages[0].tables[0].cells, [["Name", "Qty"], ["Bolts", "12"]]);
    assert!(pages[1].tables.is_empty());
}

#[test]
fn should_give_two_identical_paragraph_answers_distinct_ids() {
    let mut document = InternalDocument::default();
    document.elements.push(paragraph_at(1, "one", 650.0, 700.0));
    document.elements.push(page_break());
    document.elements.push(paragraph_at(2, "two", 650.0, 700.0));
    inject_region_results(
        &mut document,
        vec![
            region_result(0, "A bar chart", region_hint(LayoutHintClass::Picture, 300.0, 600.0)),
            region_result(1, "A bar chart", region_hint(LayoutHintClass::Picture, 300.0, 600.0)),
        ],
        None,
    );

    let answers: Vec<_> = document
        .elements
        .iter()
        .filter(|element| element.text == "A bar chart")
        .map(|element| element.id.clone())
        .collect();
    assert_eq!(answers.len(), 2);
    assert_ne!(answers[0], answers[1]);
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

/// Guard against printing the table twice (in prose and from `tables`); main also writes it once.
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

/// Guard against printing the table twice (in prose and from `tables`); main also writes it once.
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
    assert_eq!(listed, [(1, "Item"), (2, "page-two")]);
    assert_eq!(
        texts(&document),
        [
            "table:| Item | Q1 | Q2 | Q3 |\n| --- | --- | --- | --- |\n| North | 10 | 20 | 30 |\n| South | 11 | 21 | 31 |\n".to_string(),
            "break".to_string(),
            "table:| page-two |\n| --- |\n".to_string(),
        ]
    );
}

#[test]
fn should_list_a_table_answer_replacing_nothing_before_the_tables_of_later_pages() {
    let mut document = InternalDocument::default();
    let first = table_at(&mut document, 1, "page-one", 650.0, 700.0);
    document.elements.push(first);
    let later = table_at(&mut document, 2, "page-two", 340.0, 580.0);
    document.elements.push(page_break());
    document.elements.push(later);

    inject_region_results(
        &mut document,
        vec![region_result(
            0,
            "| Name | Qty |\n| --- | --- |\n| Bolts | 12 |",
            region_hint(LayoutHintClass::Table, 300.0, 600.0),
        )],
        None,
    );

    let listed: Vec<(u32, &str)> = document
        .tables
        .iter()
        .map(|table| (table.page_number, table.cells[0][0].as_str()))
        .collect();
    assert_eq!(listed, [(1, "page-one"), (1, "Name"), (2, "page-two")]);
    assert_eq!(
        texts(&document),
        [
            "table:| page-one |\n| --- |\n".to_string(),
            "table:| Name | Qty |\n| --- | --- |\n| Bolts | 12 |\n".to_string(),
            "break".to_string(),
            "table:| page-two |\n| --- |\n".to_string(),
        ]
    );
}

#[test]
fn should_accept_an_answer_as_large_as_the_native_table_it_replaces_when_both_are_over_the_limit() {
    let mut document = InternalDocument::default();
    let table = table_at(&mut document, 1, "native", 340.0, 580.0);
    document.tables[0].cells = vec![
        vec!["Name".into(), "Qty".into(), "Unit".into()],
        vec!["Bolts".into(), "12".into(), "box".into()],
    ];
    document.elements.push(table);
    let limits = crate::extractors::security::SecurityLimits {
        max_table_cells: 4,
        ..Default::default()
    };

    inject_region_results(
        &mut document,
        vec![region_result(
            0,
            "| Name | Qty | Unit |\n| --- | --- | --- |\n| Bolts | 12 | box |",
            region_hint(LayoutHintClass::Table, 300.0, 600.0),
        )],
        Some(&limits),
    );

    assert_eq!(document.tables.len(), 1);
    assert_eq!(document.tables[0].bounding_box, Some(REGION_BOX));
    assert_eq!(
        document.tables[0].cells,
        [["Name", "Qty", "Unit"], ["Bolts", "12", "box"]]
    );
    assert!(document.processing_warnings.is_empty());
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

#[test]
fn should_refuse_a_table_answer_that_would_take_the_document_over_the_cell_limit() {
    let answer = "| Name | Qty |\n| --- | --- |\n| Bolts | 12 |";
    let mut document = InternalDocument::default();
    document.elements.push(paragraph_at(1, "one", 650.0, 700.0));
    document.elements.push(page_break());
    document.elements.push(paragraph_at(2, "two", 650.0, 700.0));
    let limits = crate::extractors::security::SecurityLimits {
        max_table_cells: 6,
        ..Default::default()
    };

    inject_region_results(
        &mut document,
        vec![
            region_result(0, answer, region_hint(LayoutHintClass::Table, 300.0, 600.0)),
            region_result(1, answer, region_hint(LayoutHintClass::Table, 300.0, 600.0)),
        ],
        Some(&limits),
    );

    let listed: Vec<u32> = document.tables.iter().map(|table| table.page_number).collect();
    assert_eq!(listed, [1]);
    // The second region holds no native content, so its answer stays as text.
    assert_eq!(texts(&document)[3..], ["two".to_string(), answer.to_string()]);
    assert_eq!(document.processing_warnings.len(), 1);
    assert!(
        document.processing_warnings[0]
            .message
            .starts_with("page 2: kept the VLM answer of a table region as text, ")
    );
}

#[test]
fn should_not_count_the_native_table_an_answer_replaces_against_the_cell_limit() {
    let mut document = InternalDocument::default();
    let table = table_at(&mut document, 1, "native", 340.0, 580.0);
    document.tables[0].cells = vec![vec!["Name".into(), "Qty".into()], vec!["Bolts".into(), "12".into()]];
    document.elements.push(table);
    let limits = crate::extractors::security::SecurityLimits {
        max_table_cells: 6,
        ..Default::default()
    };

    inject_region_results(
        &mut document,
        vec![region_result(
            0,
            "| Name | Qty |\n| --- | --- |\n| Bolts | 12 |",
            region_hint(LayoutHintClass::Table, 300.0, 600.0),
        )],
        Some(&limits),
    );

    assert_eq!(document.tables.len(), 1);
    assert_eq!(document.tables[0].bounding_box, Some(REGION_BOX));
    assert!(document.processing_warnings.is_empty());
}

#[test]
fn should_not_count_the_language_of_an_answers_fence_as_a_carried_native_cell() {
    let mut document = InternalDocument::default();
    let table = table_at(&mut document, 1, "native", 340.0, 580.0);
    document.tables[0].cells = vec![vec!["Language".into()], vec!["Markdown".into()], vec!["Python".into()]];
    document.elements.push(table);

    inject_region_results(
        &mut document,
        vec![region_result(
            0,
            "```markdown\n| Language |\n| --- |\n| Python |\n```",
            region_hint(LayoutHintClass::Table, 300.0, 600.0),
        )],
        None,
    );

    assert_eq!(
        texts(&document),
        [
            "table:| Language |\n| --- |\n| Python |\n",
            "table:| Language |\n| --- |\n| Markdown |\n| Python |\n",
        ]
    );
}

#[test]
fn should_keep_an_over_limit_answer_for_a_region_without_native_content_as_text() {
    let answer = "```markdown\n| Name | Qty |\n| --- | --- |\n| Bolts | 12 |\n```";
    let mut document = InternalDocument {
        escape_markdown: true,
        ..Default::default()
    };
    document.elements.push(paragraph_at(1, "above", 650.0, 700.0));
    let limits = crate::extractors::security::SecurityLimits {
        max_table_cells: 3,
        ..Default::default()
    };

    inject_region_results(
        &mut document,
        vec![region_result(
            0,
            answer,
            region_hint(LayoutHintClass::Table, 300.0, 600.0),
        )],
        Some(&limits),
    );

    assert!(document.tables.is_empty());
    assert_eq!(
        crate::rendering::render_markdown(&document),
        "above\n\n| Name | Qty |\n\\| --- | --- |\n| Bolts | 12 |\n"
    );
    assert_eq!(document.processing_warnings.len(), 1);
    assert!(
        document.processing_warnings[0]
            .message
            .starts_with("page 1: kept the VLM answer of a table region as text, ")
    );
}

#[test]
fn should_accept_an_answer_no_larger_than_a_native_table_already_over_the_limit() {
    let mut document = InternalDocument::default();
    let table = table_at(&mut document, 1, "native", 340.0, 580.0);
    document.tables[0].cells = vec![vec!["Name".into(), "Qty".into()], vec!["Bolts".into(), "12".into()]];
    document.elements.push(table);
    let limits = crate::extractors::security::SecurityLimits {
        max_table_cells: 4,
        ..Default::default()
    };
    // The native table's 4 cells plus another 4-cell table outside the region already exceed the limit.
    let outside = table_at(&mut document, 1, "outside", 50.0, 90.0);
    document.tables[1].cells = vec![vec!["a".into(), "b".into()], vec!["c".into(), "d".into()]];
    document.elements.push(outside);

    inject_region_results(
        &mut document,
        vec![region_result(
            0,
            "| Name | Qty |\n| --- | --- |\n| Bolts | 12 |",
            region_hint(LayoutHintClass::Table, 300.0, 600.0),
        )],
        Some(&limits),
    );

    let boxes: Vec<_> = document.tables.iter().map(|table| table.bounding_box).collect();
    assert_eq!(
        boxes,
        [Some(REGION_BOX), Some(super::replace_tests::page_box(50.0, 90.0))]
    );
    assert!(document.processing_warnings.is_empty());
}

#[test]
fn should_strip_only_one_fence_that_wraps_the_whole_answer() {
    let table = "| A |\n| --- |\n| 1 |\n";
    for wrapped in [
        "```\n| A |\n| --- |\n| 1 |\n```",
        "``` markdown\n| A |\n| --- |\n| 1 |\n```",
        "~~~md\n| A |\n| --- |\n| 1 |\n~~~",
        "```markdown\n| A |\n| --- |\n| 1 |\n````",
        "````md\n| A |\n| --- |\n| 1 |\n`````  ",
        "~~~\n| A |\n| --- |\n| 1 |\n~~~~",
    ] {
        assert_eq!(strip_wrapping_fence(wrapped), table, "{wrapped:?}");
    }
    assert_eq!(
        strip_wrapping_fence("```markdown\r\n| A |\r\n| --- |\r\n| 1 |\r\n```\r\n"),
        "| A |\r\n| --- |\r\n| 1 |\r\n"
    );
    for kept in [
        "```\n| A |\n```\n\nNote after the fence",
        "```\n| A |\n```\n```\n| B |\n```",
        "```python\nprint(1)\n```",
        "```\n| A |\n~~~",
        "````\n| A |\n```",
        "```\n| A |\n``` x",
        "```\n| A |\n```~",
        "| A |\n| --- |\n| 1 |",
    ] {
        assert_eq!(strip_wrapping_fence(kept), kept, "{kept:?}");
    }
}

use super::*;
use crate::types::internal_builder::InternalDocumentBuilder;

#[test]
fn test_empty_document() {
    let b = InternalDocumentBuilder::new("test");
    let doc = b.build();
    let json_str = render_json(&doc);
    let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
    assert!(parsed.get("title").is_none() || parsed["title"].is_null());
    assert_eq!(parsed["body"], serde_json::json!([]));
}

#[test]
fn test_single_paragraph() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_paragraph("Hello world", vec![], None, None);
    let doc = b.build();
    let json_str = render_json(&doc);
    let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
    assert_eq!(parsed["body"].as_array().unwrap().len(), 1);
    assert_eq!(parsed["body"][0]["type"], "paragraph");
    assert_eq!(parsed["body"][0]["text"], "Hello world");
}

#[test]
fn test_heading_creates_section() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_heading(1, "Chapter 1", None, None);
    b.push_paragraph("Chapter content", vec![], None, None);
    let doc = b.build();
    let json_str = render_json(&doc);
    let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
    assert_eq!(parsed["body"].as_array().unwrap().len(), 1);
    let section = &parsed["body"][0];
    assert_eq!(section["type"], "section");
    assert_eq!(section["heading"], "Chapter 1");
    assert_eq!(section["level"], 1);
    assert_eq!(section["body"][0]["type"], "paragraph");
    assert_eq!(section["body"][0]["text"], "Chapter content");
}

#[test]
fn test_nested_sections() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_heading(1, "Chapter 1", None, None);
    b.push_paragraph("Intro", vec![], None, None);
    b.push_heading(2, "Section 1.1", None, None);
    b.push_paragraph("Sub content", vec![], None, None);
    let doc = b.build();
    let json_str = render_json(&doc);
    let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
    let section = &parsed["body"][0];
    assert_eq!(section["type"], "section");
    assert_eq!(section["heading"], "Chapter 1");
    assert_eq!(section["level"], 1);
    assert_eq!(section["body"].as_array().unwrap().len(), 2);
    assert_eq!(section["body"][0]["type"], "paragraph");
    let sub_section = &section["body"][1];
    assert_eq!(sub_section["type"], "section");
    assert_eq!(sub_section["heading"], "Section 1.1");
    assert_eq!(sub_section["level"], 2);
    assert_eq!(sub_section["body"][0]["text"], "Sub content");
}

#[test]
fn test_table_in_json() {
    let mut b = InternalDocumentBuilder::new("test");
    let cells = vec![
        vec!["A".to_string(), "B".to_string()],
        vec!["1".to_string(), "2".to_string()],
        vec!["3".to_string(), "4".to_string()],
    ];
    b.push_table_from_cells(&cells, None, None);
    let doc = b.build();
    let json_str = render_json(&doc);
    let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
    let table = &parsed["body"][0];
    assert_eq!(table["type"], "table");
    assert_eq!(table["headers"], serde_json::json!(["A", "B"]));
    assert_eq!(table["rows"], serde_json::json!([["1", "2"], ["3", "4"]]));
}

#[test]
fn test_code_block() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_code("print('hello')", Some("python"), None, None);
    let doc = b.build();
    let json_str = render_json(&doc);
    let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
    let code = &parsed["body"][0];
    assert_eq!(code["type"], "code");
    assert_eq!(code["text"], "print('hello')");
    assert_eq!(code["language"], "python");
}

#[test]
fn test_code_block_no_language() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_code("some code", None, None, None);
    let doc = b.build();
    let json_str = render_json(&doc);
    let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
    let code = &parsed["body"][0];
    assert_eq!(code["type"], "code");
    assert_eq!(code["text"], "some code");
    assert!(code.get("language").is_none() || code["language"].is_null());
}

#[test]
fn test_list() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_list(false);
    b.push_list_item("Item 1", false, vec![], None, None);
    b.push_list_item("Item 2", false, vec![], None, None);
    b.end_list();
    let doc = b.build();
    let json_str = render_json(&doc);
    let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
    let list = &parsed["body"][0];
    assert_eq!(list["type"], "list");
    assert_eq!(list["ordered"], false);
    assert_eq!(
        list["items"],
        serde_json::json!([{ "text": "Item 1" }, { "text": "Item 2" }])
    );
}

#[test]
fn test_ordered_list() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_list(true);
    b.push_list_item("First", true, vec![], None, None);
    b.push_list_item("Second", true, vec![], None, None);
    b.end_list();
    let doc = b.build();
    let json_str = render_json(&doc);
    let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
    let list = &parsed["body"][0];
    assert_eq!(list["type"], "list");
    assert_eq!(list["ordered"], true);
    assert_eq!(
        list["items"],
        serde_json::json!([{ "text": "First" }, { "text": "Second" }])
    );
}

#[test]
fn test_formula() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_formula("E = mc^2", None, None);
    let doc = b.build();
    let json_str = render_json(&doc);
    let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
    let formula = &parsed["body"][0];
    assert_eq!(formula["type"], "formula");
    assert_eq!(formula["text"], "E = mc^2");
}

#[test]
fn test_title_from_title_element() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_title("My Document", None, None);
    b.push_paragraph("Content", vec![], None, None);
    let doc = b.build();
    let json_str = render_json(&doc);
    let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
    assert_eq!(parsed["title"], "My Document");
    assert_eq!(parsed["body"].as_array().unwrap().len(), 1);
    assert_eq!(parsed["body"][0]["type"], "paragraph");
}

#[test]
fn test_blockquote() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_quote_start();
    b.push_paragraph("Quoted text", vec![], None, None);
    b.push_quote_end();
    let doc = b.build();
    let json_str = render_json(&doc);
    let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
    let bq = &parsed["body"][0];
    assert_eq!(bq["type"], "blockquote");
    assert_eq!(bq["body"][0]["type"], "paragraph");
    assert_eq!(bq["body"][0]["text"], "Quoted text");
}

#[test]
fn test_sibling_sections() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_heading(1, "Chapter 1", None, None);
    b.push_paragraph("Content 1", vec![], None, None);
    b.push_heading(1, "Chapter 2", None, None);
    b.push_paragraph("Content 2", vec![], None, None);
    let doc = b.build();
    let json_str = render_json(&doc);
    let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
    assert_eq!(parsed["body"].as_array().unwrap().len(), 2);
    assert_eq!(parsed["body"][0]["heading"], "Chapter 1");
    assert_eq!(parsed["body"][1]["heading"], "Chapter 2");
}

#[test]
fn test_valid_json_output() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_title("Test", None, None);
    b.push_heading(1, "H1", None, None);
    b.push_paragraph("Para", vec![], None, None);
    b.push_heading(2, "H2", None, None);
    b.push_code("code", Some("rust"), None, None);
    b.push_formula("x^2", None, None);
    let doc = b.build();
    let json_str = render_json(&doc);
    let result: Result<serde_json::Value, _> = serde_json::from_str(&json_str);
    assert!(result.is_ok(), "JSON output is not valid: {}", json_str);
}

fn rendered_body(builder: InternalDocumentBuilder) -> serde_json::Value {
    let parsed: serde_json::Value = serde_json::from_str(&render_json(&builder.build())).unwrap();
    parsed["body"].clone()
}

#[test]
fn quote_inside_quote_keeps_the_outer_content() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_quote_start();
    b.push_paragraph("outer before", vec![], None, None);
    b.push_quote_start();
    b.push_paragraph("inner", vec![], None, None);
    b.push_quote_end();
    b.push_paragraph("outer after", vec![], None, None);
    b.push_quote_end();
    b.push_paragraph("outside", vec![], None, None);

    assert_eq!(
        rendered_body(b),
        serde_json::json!([
            { "type": "blockquote", "body": [
                { "type": "paragraph", "text": "outer before" },
                { "type": "blockquote", "body": [{ "type": "paragraph", "text": "inner" }] },
                { "type": "paragraph", "text": "outer after" },
            ] },
            { "type": "paragraph", "text": "outside" },
        ])
    );
}

#[test]
fn nested_list_stays_under_its_parent_item() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_list(false);
    b.push_list_item("parent", false, vec![], None, None);
    b.push_list(true);
    b.push_list_item("child", true, vec![], None, None);
    b.end_list();
    b.push_paragraph("parent continued", vec![], None, None);
    b.push_list_item("sibling", false, vec![], None, None);
    b.end_list();

    assert_eq!(
        rendered_body(b),
        serde_json::json!([{ "type": "list", "ordered": false, "items": [
            { "text": "parent", "body": [
                { "type": "list", "ordered": true, "items": [{ "text": "child" }] },
                { "type": "paragraph", "text": "parent continued" },
            ] },
            { "text": "sibling" },
        ] }])
    );
}

#[test]
fn heading_inside_quote_opens_no_section() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_heading(1, "Chapter", None, None);
    b.push_quote_start();
    b.push_paragraph("before", vec![], None, None);
    b.push_heading(2, "Quoted heading", None, None);
    b.push_paragraph("after", vec![], None, None);
    b.push_quote_end();
    b.push_paragraph("outside", vec![], None, None);

    assert_eq!(
        rendered_body(b),
        serde_json::json!([{ "type": "section", "heading": "Chapter", "level": 1, "body": [
            { "type": "blockquote", "body": [
                { "type": "paragraph", "text": "before" },
                { "type": "heading", "text": "Quoted heading", "level": 2 },
                { "type": "paragraph", "text": "after" },
            ] },
            { "type": "paragraph", "text": "outside" },
        ] }])
    );
}

#[test]
fn nesting_past_the_limit_stays_in_the_innermost_container() {
    let mut b = InternalDocumentBuilder::new("test");
    for _ in 0..MAX_CONTAINER_DEPTH + 3 {
        b.push_quote_start();
    }
    b.push_paragraph("deep", vec![], None, None);
    for _ in 0..MAX_CONTAINER_DEPTH + 3 {
        b.push_quote_end();
    }
    b.push_paragraph("outside", vec![], None, None);

    let body = rendered_body(b);

    let innermost = format!("/0{}", "/body/0".repeat(MAX_CONTAINER_DEPTH));
    assert_eq!(
        body.pointer(&innermost),
        Some(&serde_json::json!({ "type": "paragraph", "text": "deep" }))
    );
    assert_eq!(body[1], serde_json::json!({ "type": "paragraph", "text": "outside" }));
}

#[test]
fn table_without_a_header_row_keeps_every_row() {
    let mut b = InternalDocumentBuilder::new("test");
    let cells = vec![
        vec!["1".to_string(), "2".to_string()],
        vec!["3".to_string(), "4".to_string()],
    ];
    b.push_table_from_cells_with_header(&cells, false, None, None, None);

    assert_eq!(
        rendered_body(b),
        serde_json::json!([{ "type": "table", "headers": [], "rows": [["1", "2"], ["3", "4"]] }])
    );
}

#[test]
fn nested_list_and_quoted_heading_match_the_schema() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_list(false);
    b.push_list_item("parent", false, vec![], None, None);
    b.push_list(false);
    b.push_list_item("child", false, vec![], None, None);
    b.end_list();
    b.end_list();
    b.push_quote_start();
    b.push_heading(2, "Quoted heading", None, None);
    b.push_quote_end();
    let document: serde_json::Value = serde_json::from_str(&render_json(&b.build())).unwrap();

    assert_eq!(
        document["body"],
        serde_json::json!([
            { "type": "list", "ordered": false, "items": [
                { "text": "parent", "body": [
                    { "type": "list", "ordered": false, "items": [{ "text": "child" }] },
                ] },
            ] },
            { "type": "blockquote", "body": [{ "type": "heading", "text": "Quoted heading", "level": 2 }] },
        ])
    );

    let schema: serde_json::Value =
        serde_json::from_str(include_str!("../../../../../schemas/document-content.schema.json")).unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    let errors: Vec<String> = validator
        .iter_errors(&document)
        .map(|error| error.to_string())
        .collect();
    assert_eq!(errors, Vec::<String>::new());
}

#[test]
fn should_list_annotations_with_offsets_into_the_emitted_string() {
    use crate::types::builder::{bold, italic, link};

    let mut b = InternalDocumentBuilder::new("test");
    let heading = b.push_heading(1, "Scope", None, None);
    b.set_annotations(heading, vec![italic(0, 5)]);
    b.push_paragraph(
        "see docs",
        vec![link(4, 8, "https://example.com/a", Some("Docs")), bold(2, 40)],
        None,
        None,
    );
    b.push_list(true);
    let item = b.push_list_item("bold item", true, vec![bold(0, 4)], None, None);
    b.set_list_item_source_label(item, "B.");
    b.end_list();

    assert_eq!(
        rendered_body(b),
        serde_json::json!([{ "type": "section", "heading": "Scope", "level": 1,
            "annotations": [{ "start": 0, "end": 5, "kind": { "annotation_type": "italic" } }],
            "body": [
                { "type": "paragraph", "text": "see docs", "annotations": [
                    { "start": 4, "end": 8, "kind": {
                        "annotation_type": "link", "url": "https://example.com/a", "title": "Docs" } },
                ] },
                { "type": "list", "ordered": true, "items": [{ "text": "B. bold item", "annotations": [
                    { "start": 3, "end": 7, "kind": { "annotation_type": "bold" } },
                ] }] },
            ] }])
    );
}

#[test]
fn should_list_cell_annotations_by_row_counting_the_header() {
    let mut b = InternalDocumentBuilder::new("test");
    let cells = vec![vec!["Name".to_string()], vec!["guide".to_string()]];
    let table = crate::types::Table {
        cells,
        cell_annotations: vec![crate::types::TableCellAnnotation {
            row: 1,
            col: 0,
            annotation: crate::types::builder::link(0, 5, "https://example.com/g", None),
        }],
        ..Default::default()
    };
    b.push_table(table, None, None);

    assert_eq!(
        rendered_body(b),
        serde_json::json!([{ "type": "table", "headers": ["Name"], "rows": [["guide"]], "cell_annotations": [
            { "row": 1, "col": 0, "annotation": { "start": 0, "end": 5, "kind": {
                "annotation_type": "link", "url": "https://example.com/g" } } },
        ] }])
    );
}

#[test]
fn should_list_title_annotations_beside_the_title() {
    use crate::types::builder::link;

    let mut b = InternalDocumentBuilder::new("test");
    let title = b.push_title("My guide", None, None);
    b.set_annotations(title, vec![link(3, 8, "https://example.com/t", None)]);
    let parsed: serde_json::Value = serde_json::from_str(&render_json(&b.build())).unwrap();

    assert_eq!(
        parsed,
        serde_json::json!({
            "title": "My guide",
            "title_annotations": [{ "start": 3, "end": 8, "kind": {
                "annotation_type": "link", "url": "https://example.com/t" } }],
            "body": [],
        })
    );
}

#[test]
fn should_move_heading_annotations_past_the_source_label() {
    use crate::types::builder::bold;

    let mut b = InternalDocumentBuilder::new("test");
    let heading = b.push_heading(1, "Scope", None, None);
    b.set_annotations(heading, vec![bold(0, 5)]);
    b.set_list_item_source_label(heading, "1.");

    assert_eq!(
        rendered_body(b),
        serde_json::json!([{ "type": "section", "heading": "1. Scope", "level": 1, "body": [],
            "annotations": [{ "start": 3, "end": 8, "kind": { "annotation_type": "bold" } }] }])
    );
}

#[test]
fn should_list_annotations_on_every_other_text_node() {
    use crate::types::builder::bold;
    use crate::types::ocr_elements::{OcrBoundingGeometry, OcrConfidence, OcrElementLevel};

    let mut b = InternalDocumentBuilder::new("test");
    for index in [
        b.push_code("code", Some("rust"), None, None),
        b.push_formula("x = 1", None, None),
        b.push_citation("Citation", "cite", None),
        b.push_slide(1, Some("Slide"), None),
        b.push_definition_term("Term", None),
        b.push_definition_description("Description", None),
        b.push_admonition("note", Some("Admonition"), None),
        b.push_raw_block("html", "<hr>", None),
        b.push_footnote_definition("Footnote", "fn1", None),
        b.push_comment_definition("Comment", "c1", None),
        b.push_ocr_text(
            "Scanned",
            OcrElementLevel::Line,
            OcrBoundingGeometry::default(),
            OcrConfidence::default(),
            None,
            None,
            None,
        ),
    ] {
        b.set_annotations(index, vec![bold(0, 4)]);
    }
    let unparsed = b.push_metadata_block(&[], None);
    b.set_text(unparsed, "Unparsed block");
    b.set_annotations(unparsed, vec![bold(0, 4)]);

    let marks = serde_json::json!([{ "start": 0, "end": 4, "kind": { "annotation_type": "bold" } }]);
    assert_eq!(
        rendered_body(b),
        serde_json::json!([
            { "type": "code", "text": "code", "language": "rust", "annotations": marks },
            { "type": "formula", "text": "x = 1", "annotations": marks },
            { "type": "citation", "text": "Citation", "id": "cite", "annotations": marks },
            { "type": "slide", "number": 1, "title": "Slide", "annotations": marks },
            { "type": "definition_term", "text": "Term", "annotations": marks },
            { "type": "definition_description", "text": "Description", "annotations": marks },
            { "type": "admonition", "kind": "note", "title": "Admonition", "text": "Admonition",
                "annotations": marks },
            { "type": "raw_block", "text": "<hr>", "format": "html", "annotations": marks },
            { "type": "comment_definition", "text": "Comment", "id": "c1", "annotations": marks },
            { "type": "paragraph", "text": "Scanned", "annotations": marks },
            { "type": "metadata_block", "entries": [], "text": "Unparsed block", "annotations": marks },
            { "type": "footnote_definition", "text": "Footnote", "id": "fn1", "annotations": marks },
        ])
    );
}

#[test]
fn should_list_only_annotations_that_fit_their_text_or_table() {
    use crate::types::builder::bold;
    use crate::types::document_structure::{AnnotationKind, TextAnnotation};

    let math = |start, end| TextAnnotation {
        start,
        end,
        kind: AnnotationKind::math(false),
    };
    let mut b = InternalDocumentBuilder::new("test");
    b.push_paragraph("$x$ and y", vec![math(0, 3), math(8, 9)], None, None);
    let table = crate::types::Table {
        cells: vec![vec!["Name".to_string()]],
        cell_annotations: vec![crate::types::TableCellAnnotation {
            row: 9,
            col: 0,
            annotation: bold(0, 4),
        }],
        ..Default::default()
    };
    b.push_table(table, None, None);

    assert_eq!(
        rendered_body(b),
        serde_json::json!([
            { "type": "paragraph", "text": "$x$ and y", "annotations": [
                { "start": 0, "end": 3, "kind": {
                    "annotation_type": "custom", "name": "xberg.math", "value": "inline" } },
            ] },
            { "type": "table", "headers": ["Name"], "rows": [] },
        ])
    );
}

fn document_with_a_read_image() -> InternalDocument {
    let mut b = InternalDocumentBuilder::new("docx");
    let image = crate::types::ExtractedImage {
        ocr_result: Some(Box::new(crate::types::ExtractedDocument {
            content: "Crate 17".to_string(),
            ..Default::default()
        })),
        ..Default::default()
    };
    b.push_image(None, image, None, None);
    b.build()
}

#[test]
fn should_write_the_ocr_text_of_an_image() {
    let mut doc = document_with_a_read_image();
    let parsed: serde_json::Value = serde_json::from_str(&render_json(&doc)).unwrap();
    assert_eq!(parsed["body"][0]["type"], "image");
    assert_eq!(parsed["body"][0]["ocr_text"], "Crate 17");

    doc.ocr_text_only = true;
    let parsed: serde_json::Value = serde_json::from_str(&render_json(&doc)).unwrap();
    assert_eq!(
        parsed["body"],
        serde_json::json!([{ "type": "paragraph", "text": "Crate 17" }])
    );
}

#[test]
fn should_keep_every_title() {
    let mut b = InternalDocumentBuilder::new("doctags");
    b.push_title("First", None, None);
    b.push_title("Second", None, None);
    let parsed: serde_json::Value = serde_json::from_str(&render_json(&b.build())).unwrap();
    assert_eq!(parsed["title"], "First");
    assert_eq!(
        parsed["body"],
        serde_json::json!([{ "type": "section", "heading": "Second", "level": 1, "body": [] }])
    );
}

#[test]
fn an_alert_body_is_nested_in_its_admonition() {
    let mut b = InternalDocumentBuilder::new("markdown");
    let alert = b.push_admonition("warning", None, None);
    b.push_heading(2, "First", None, None);
    b.push_paragraph("Do not power off.", vec![], None, None);
    b.close_admonition_blocks(alert);
    b.push_paragraph("After.", vec![], None, None);

    let parsed: serde_json::Value = serde_json::from_str(&render_json(&b.build())).unwrap();
    let body = parsed["body"].as_array().unwrap();
    assert_eq!(body.len(), 2, "{parsed}");
    assert_eq!(body[0]["type"], "admonition");
    assert_eq!(body[0]["kind"], "warning");
    let nested = body[0]["body"].to_string();
    assert!(
        nested.contains("First") && nested.contains("Do not power off."),
        "{nested}"
    );
    assert_eq!(body[1], serde_json::json!({ "type": "paragraph", "text": "After." }));
}

#[test]
fn alerts_nested_past_the_depth_limit_keep_their_text() {
    let mut b = InternalDocumentBuilder::new("markdown");
    let alerts: Vec<u32> = (0..MAX_CONTAINER_DEPTH + 6)
        .map(|level| {
            let alert = b.push_admonition("note", None, None);
            b.push_paragraph(&format!("level {level}."), vec![], None, None);
            alert
        })
        .collect();
    for alert in alerts.into_iter().rev() {
        b.close_admonition_blocks(alert);
    }
    b.push_paragraph("After.", vec![], None, None);

    let rendered = render_json(&b.build());
    for level in 0..MAX_CONTAINER_DEPTH + 6 {
        assert_eq!(
            rendered.matches(&format!("\"level {level}.\"")).count(),
            1,
            "level {level}"
        );
    }
    let parsed: serde_json::Value = serde_json::from_str(&rendered).unwrap();
    let body = parsed["body"].as_array().unwrap();
    assert_eq!(body.len(), 2, "the text after the alerts stays outside them");
    assert_eq!(body[1]["text"], "After.");
}

#[test]
fn annotations_move_past_the_name_of_an_image_in_their_sentence() {
    let mark = crate::types::internal::INLINE_IMAGE_MARK;
    let mut b = InternalDocumentBuilder::new("markdown");
    let paragraph = b.push_paragraph("Press  now", vec![], None, None);
    b.set_annotations(
        paragraph,
        vec![crate::types::builder::bold(0, 5), crate::types::builder::italic(7, 10)],
    );
    let images = serde_json::json!({
        "text": format!("Press {mark} now"),
        "images": [{ "alt": "the key", "url": "key.png" }],
    });
    b.set_attributes(
        paragraph,
        [(
            crate::types::internal::MARKDOWN_INLINE_IMAGES_ATTRIBUTE.to_owned(),
            images.to_string(),
        )]
        .into_iter()
        .collect(),
    );

    let parsed: serde_json::Value = serde_json::from_str(&render_json(&b.build())).unwrap();
    let paragraph = &parsed["body"][0];
    let text = paragraph["text"].as_str().unwrap();
    assert_eq!(text, "Press [Image: the key (key.png)] now");
    let marked: Vec<&str> = paragraph["annotations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|annotation| {
            let at = |key: &str| annotation[key].as_u64().unwrap() as usize;
            &text[at("start")..at("end")]
        })
        .collect();
    assert_eq!(marked, ["Press", "now"]);
}

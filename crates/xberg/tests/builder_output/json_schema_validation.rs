//! Validates that `render_json()` output conforms to the JSON Schema
//! defined in `schemas/document-content.schema.json`.

use bytes::Bytes;
use std::borrow::Cow;
use std::collections::{BTreeSet, HashSet};
use xberg::rendering::render_json;
use xberg::types::extraction::ExtractedImage;
use xberg::types::internal_builder::InternalDocumentBuilder;
use xberg::{
    AnnotationKind, AnnotationPoint, BoundingBox, MeasureData, OcrBoundingGeometry, OcrConfidence, OcrElementLevel,
    PdfAnnotation, PdfAnnotationType, Table, TableCellAnnotation, TextAnnotation,
};

/// Load the JSON Schema once and return the parsed value.
fn load_schema() -> serde_json::Value {
    let raw = include_str!("../../../../schemas/document-content.schema.json");
    serde_json::from_str(raw).expect("schema is valid JSON")
}

/// Validate a JSON string against the document-content schema.
/// Panics with a descriptive message on validation failure.
fn validate_json(json_str: &str) {
    let schema = load_schema();
    let instance: serde_json::Value = serde_json::from_str(json_str).expect("output is valid JSON");
    let validator = jsonschema::validator_for(&schema).expect("schema compiles");
    let mut errors = Vec::new();
    for error in validator.iter_errors(&instance) {
        errors.push(format!("  - {error}"));
    }
    if !errors.is_empty() {
        panic!(
            "JSON Schema validation failed for document:\n{}\nErrors:\n{}",
            serde_json::to_string_pretty(&instance).unwrap_or_default(),
            errors.join("\n")
        );
    }
}

fn make_image(description: Option<String>, source_path: Option<String>, data: Bytes) -> ExtractedImage {
    ExtractedImage {
        data,
        format: Cow::Borrowed("png"),
        image_index: 0,
        page_number: None,
        width: None,
        height: None,
        colorspace: None,
        bits_per_component: None,
        is_mask: false,
        description,
        ocr_result: None,
        bounding_box: None,
        source_path,
        image_kind: None,
        kind_confidence: None,
        cluster_id: None,
        caption: None,
        qr_codes: Vec::new(),
    }
}

#[test]
fn test_empty_document_validates() {
    let b = InternalDocumentBuilder::new("test");
    let doc = b.build();
    let json_str = render_json(&doc);
    validate_json(&json_str);
}

#[test]
fn test_headings_and_paragraphs_validate() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_title("My Document", None, None);
    b.push_heading(1, "Introduction", None, None);
    b.push_paragraph("This is the intro.", vec![], None, None);
    b.push_heading(2, "Details", None, None);
    b.push_paragraph("Some details here.", vec![], None, None);
    b.push_heading(1, "Conclusion", None, None);
    b.push_paragraph("Final thoughts.", vec![], None, None);
    let doc = b.build();
    let json_str = render_json(&doc);
    validate_json(&json_str);
}

#[test]
fn test_tables_code_blocks_and_lists_validate() {
    let mut b = InternalDocumentBuilder::new("test");

    let cells = vec![
        vec!["Name".to_string(), "Age".to_string()],
        vec!["Alice".to_string(), "30".to_string()],
        vec!["Bob".to_string(), "25".to_string()],
    ];
    b.push_table_from_cells(&cells, None, None);

    b.push_code("fn main() {}", Some("rust"), None, None);

    b.push_code("echo hello", None, None, None);

    b.push_list(false);
    b.push_list_item("Apples", false, vec![], None, None);
    b.push_list_item("Bananas", false, vec![], None, None);
    b.end_list();

    b.push_list(true);
    b.push_list_item("First", true, vec![], None, None);
    b.push_list_item("Second", true, vec![], None, None);
    b.end_list();

    let doc = b.build();
    let json_str = render_json(&doc);
    validate_json(&json_str);
}

#[test]
fn test_images_formulas_blockquotes_validate() {
    let mut b = InternalDocumentBuilder::new("test");

    let image = make_image(
        Some("A diagram".to_string()),
        None,
        Bytes::from_static(b"fake-png-data"),
    );
    b.push_image(Some("A diagram"), image, None, None);

    let image2 = make_image(None, Some("/images/photo.jpg".to_string()), Bytes::new());
    b.push_image(None, image2, None, None);

    b.push_formula("E = mc^2", None, None);
    b.push_formula("\\int_0^1 x^2 dx", None, None);

    b.push_quote_start();
    b.push_paragraph("To be or not to be.", vec![], None, None);
    b.push_quote_end();

    let doc = b.build();
    let json_str = render_json(&doc);
    validate_json(&json_str);
}

#[test]
fn test_complex_nested_document_validates() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_title("Complex Document", None, None);

    b.push_heading(1, "Overview", None, None);
    b.push_paragraph("This document tests all node types.", vec![], None, None);

    b.push_heading(2, "Data", None, None);
    let cells = vec![
        vec!["Key".to_string(), "Value".to_string()],
        vec!["x".to_string(), "1".to_string()],
    ];
    b.push_table_from_cells(&cells, None, None);
    b.push_code("let x = 1;", Some("rust"), None, None);

    b.push_heading(1, "Appendix", None, None);
    b.push_formula("a^2 + b^2 = c^2", None, None);

    b.push_list(false);
    b.push_list_item("Note 1", false, vec![], None, None);
    b.push_list_item("Note 2", false, vec![], None, None);
    b.end_list();

    b.push_quote_start();
    b.push_paragraph("Important quote.", vec![], None, None);
    b.push_quote_end();

    let doc = b.build();
    let json_str = render_json(&doc);
    validate_json(&json_str);
}

fn annotation(start: u32, end: u32, kind: AnnotationKind) -> TextAnnotation {
    TextAnnotation { start, end, kind }
}

fn every_annotation_kind() -> Vec<TextAnnotation> {
    [
        AnnotationKind::Bold,
        AnnotationKind::Italic,
        AnnotationKind::Underline,
        AnnotationKind::Strikethrough,
        AnnotationKind::Code,
        AnnotationKind::Subscript,
        AnnotationKind::Superscript,
        AnnotationKind::Link {
            url: "https://example.com".to_string(),
            title: Some("Example".to_string()),
        },
        AnnotationKind::Highlight,
        AnnotationKind::Color {
            value: "#ff0000".to_string(),
        },
        AnnotationKind::FontSize {
            value: "12pt".to_string(),
        },
        AnnotationKind::Custom {
            name: "mark".to_string(),
            value: None,
        },
    ]
    .into_iter()
    .map(|kind| annotation(0, 4, kind))
    .collect()
}

fn pdf_annotation() -> PdfAnnotation {
    let bounds = BoundingBox {
        x0: 1.0,
        y0: 2.0,
        x1: 3.0,
        y1: 4.0,
    };
    PdfAnnotation {
        annotation_type: PdfAnnotationType::PolyLine,
        content: Some("note".to_string()),
        page_number: 1,
        bounding_box: Some(bounds),
        author: Some("author".to_string()),
        modified: Some("D:20240115120000Z".to_string()),
        color: Some("#ff0000".to_string()),
        subject: Some("subject".to_string()),
        quad_points: Some(vec![bounds]),
        marked_text: Some("marked".to_string()),
        vertices: Some(vec![AnnotationPoint { x: 1.0, y: 2.0 }]),
        ink_list: Some(vec![vec![AnnotationPoint { x: 3.0, y: 4.0 }]]),
        measure: Some(MeasureData {
            subtype: Some("RL".to_string()),
            scale_ratio: Some("1/4 in = 1 ft".to_string()),
            x: Some(vec![1.0]),
            y: Some(vec![1.0]),
            distance: Some(vec![1.0]),
            area: Some(vec![1.0]),
            angle: Some(vec![1.0]),
            slope: Some(vec![1.0]),
            origin: Some("origin".to_string()),
        }),
    }
}

fn collect_node_types(value: &serde_json::Value, found: &mut BTreeSet<String>) {
    match value {
        serde_json::Value::Array(values) => values.iter().for_each(|value| collect_node_types(value, found)),
        serde_json::Value::Object(map) => {
            if let Some(node_type) = map.get("type").and_then(serde_json::Value::as_str) {
                found.insert(node_type.to_string());
            }
            map.values().for_each(|value| collect_node_types(value, found));
        }
        _ => {}
    }
}

#[test]
fn test_every_element_kind_validates() {
    let mut b = InternalDocumentBuilder::new("test");
    let title = b.push_title("Title", None, None);
    b.set_annotations(title, every_annotation_kind());
    let heading = b.push_heading(1, "Heading", None, None);
    b.set_annotations(heading, every_annotation_kind());
    b.push_paragraph("Paragraph", every_annotation_kind(), None, None);
    b.push_list(false);
    b.push_list_item("Item", false, every_annotation_kind(), None, None);
    b.end_list();
    b.push_quote_start();
    let quoted = b.push_heading(2, "Quoted", None, None);
    b.set_annotations(quoted, every_annotation_kind());
    b.push_quote_end();
    b.push_group_start(Some("group"), None);
    b.push_group_end();
    let table = Table {
        cells: vec![vec!["Head".to_string()], vec!["Cell".to_string()]],
        cell_annotations: vec![TableCellAnnotation {
            row: 1,
            col: 0,
            annotation: annotation(
                0,
                4,
                AnnotationKind::Link {
                    url: "https://example.com".to_string(),
                    title: None,
                },
            ),
        }],
        ..Default::default()
    };
    b.push_table(table, None, None);
    let image = make_image(Some("A diagram".to_string()), None, Bytes::from_static(b"data"));
    b.push_image(Some("A diagram"), image, None, None);
    for index in [
        b.push_code("code", Some("rust"), None, None),
        b.push_formula("x = 1", None, None),
        b.push_citation("Citation", "cite", None),
        b.push_slide(1, Some("Slide"), None),
        b.push_definition_term("Term", None),
        b.push_definition_description("Description", None),
        b.push_admonition("note", Some("Admonition"), None),
        b.push_raw_block("html", "<hr>", None),
        b.push_footnote_ref("1", "fn1", None),
        b.push_footnote_definition("Footnote", "fn1", None),
        b.push_comment_ref("c", "c1", None),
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
        b.set_annotations(index, every_annotation_kind());
    }
    b.push_metadata_block(&[("Key".to_string(), "Value".to_string())], None);
    let unparsed = b.push_metadata_block(&[], None);
    b.set_text(unparsed, "Unparsed block");
    b.set_annotations(unparsed, every_annotation_kind());
    b.push_page_break();
    b.set_pdf_annotations(vec![pdf_annotation()]);
    let doc = b.build();

    let kinds: HashSet<_> = doc
        .elements
        .iter()
        .map(|element| std::mem::discriminant(&element.kind))
        .collect();
    assert_eq!(kinds.len(), 27, "the document must hold every element kind");

    let json_str = render_json(&doc);
    validate_json(&json_str);

    let document: serde_json::Value = serde_json::from_str(&json_str).expect("output is valid JSON");
    let mut node_types = BTreeSet::new();
    collect_node_types(&document["body"], &mut node_types);
    let expected: BTreeSet<String> = [
        "admonition",
        "blockquote",
        "citation",
        "code",
        "comment_definition",
        "comment_ref",
        "definition_description",
        "definition_term",
        "footnote_definition",
        "footnote_ref",
        "formula",
        "heading",
        "image",
        "list",
        "metadata_block",
        "page_break",
        "paragraph",
        "raw_block",
        "section",
        "slide",
        "table",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    assert_eq!(node_types, expected);
}

#[test]
fn test_unknown_node_type_is_rejected() {
    let validator = jsonschema::validator_for(&load_schema()).expect("schema compiles");

    assert!(validator.is_valid(&serde_json::json!({ "body": [{ "type": "paragraph", "text": "x" }] })));
    assert!(!validator.is_valid(&serde_json::json!({ "body": [{ "type": "unknown", "text": "x" }] })));
}

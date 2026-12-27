use super::*;
use crate::types::document_structure::{AnnotationKind, ContentLayer, TextAnnotation};
use crate::types::internal_builder::InternalDocumentBuilder;

#[test]
fn test_render_djot_title() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_title("My Document", None, None);
    let doc = b.build();
    let out = render_djot(&doc);
    assert_eq!(out, "# My Document\n");
}

#[test]
fn test_render_djot_heading_levels() {
    for level in 1u8..=6 {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_heading(level, "Heading", None, None);
        let doc = b.build();
        let out = render_djot(&doc);
        let hashes = "#".repeat(level as usize);
        assert!(
            out.starts_with(&format!("{} Heading", hashes)),
            "level {}: got {}",
            level,
            out
        );
    }
}

#[test]
fn test_render_djot_paragraph() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_paragraph("Hello world.", vec![], None, None);
    let doc = b.build();
    let out = render_djot(&doc);
    assert_eq!(out, "Hello world.\n");
}

#[test]
fn test_render_djot_unordered_list() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_list(false);
    b.push_list_item("Alpha", false, vec![], None, None);
    b.push_list_item("Beta", false, vec![], None, None);
    b.end_list();
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(out.contains("- Alpha\n"), "got: {}", out);
    assert!(out.contains("- Beta\n"), "got: {}", out);
}

#[test]
fn test_render_djot_ordered_list() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_list(true);
    b.push_list_item("First", true, vec![], None, None);
    b.push_list_item("Second", true, vec![], None, None);
    b.end_list();
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(out.contains("1. First\n"), "got: {}", out);
    assert!(out.contains("2. Second\n"), "got: {}", out);
}

/// #### FAILS against unfixed code
/// `InternalElement::set_list_item_source_label` does not exist on unfixed
/// code, so this does not compile without the fix. Once compiled, it proves
/// two things: a captured literal source label (here "B.") is written out
/// verbatim instead of the synthesized "1.", and a *sibling* item with no
/// label of its own still gets the ordinal it would have held either way
/// (2, not 1) -- `next_list_number` is called for every ordered item,
/// labeled or not, precisely so this doesn't happen.
#[cfg(feature = "pdf")]
#[test]
fn test_render_djot_ordered_list_with_a_literal_source_label() {
    use crate::types::internal::{ElementKind, InternalElement};

    let mut doc = InternalDocument::new("pdf");
    doc.push_element(InternalElement::text(ElementKind::ListStart { ordered: true }, "", 0));
    let mut labeled = InternalElement::text(ElementKind::ListItem { ordered: true }, "General Provisions.", 1);
    labeled.set_list_item_source_label("B.");
    doc.push_element(labeled);
    doc.push_element(InternalElement::text(
        ElementKind::ListItem { ordered: true },
        "Second item",
        1,
    ));
    doc.push_element(InternalElement::text(ElementKind::ListEnd, "", 0));

    let out = render_djot(&doc);
    assert!(out.contains("- B. General Provisions.\n"), "got: {out}");
    assert!(out.contains("2. Second item\n"), "got: {out}");
}

/// The source labels the DOCX, PDF and image extractors attach to a numbered
/// item go through the shared `djot_ordered_marker`, so these pin what every
/// Djot render paints for each label shape: a decimal label becomes the
/// item's ordered marker (not a bullet with the number as visible text),
/// while a label the marker syntax cannot express stays a bullet with the
/// label written out.
#[test]
fn test_render_djot_ordered_list_with_a_decimal_source_label() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_list(true);
    let first = b.push_list_item("General Provisions.", true, vec![], None, None);
    b.set_list_item_source_label(first, "1.");
    let second = b.push_list_item("Scope.", true, vec![], None, None);
    b.set_list_item_source_label(second, "2.");
    b.end_list();
    let out = render_djot(&b.build());
    assert!(out.contains("1. General Provisions.\n"), "got: {out}");
    assert!(out.contains("2. Scope.\n"), "got: {out}");
    assert!(!out.contains("- 1."), "got: {out}");
}

#[test]
fn test_render_djot_ordered_list_with_an_upper_letter_source_label() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_list(true);
    let first = b.push_list_item("General Provisions.", true, vec![], None, None);
    b.set_list_item_source_label(first, "B.");
    b.end_list();
    let out = render_djot(&b.build());
    assert!(out.contains("- B. General Provisions.\n"), "got: {out}");
}

#[test]
fn test_render_djot_ordered_list_with_a_parenthesized_source_label() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_list(true);
    let first = b.push_list_item("General Provisions.", true, vec![], None, None);
    b.set_list_item_source_label(first, "(a)");
    b.end_list();
    let out = render_djot(&b.build());
    assert!(out.contains("- (a) General Provisions.\n"), "got: {out}");
}

#[test]
fn test_render_djot_nested_list() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_list(false);
    b.push_list_item("Outer", false, vec![], None, None);
    b.push_list(false);
    b.push_list_item("Inner", false, vec![], None, None);
    b.end_list();
    b.end_list();
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(out.contains("- Outer\n"), "got: {}", out);
    assert!(out.contains("  - Inner\n"), "got: {}", out);
}

#[test]
fn should_keep_the_structure_of_a_nested_djot_list() {
    use jotdown::{Container, Event};

    let mut b = InternalDocumentBuilder::new("test");
    b.push_list(false);
    b.push_list_item("Outer", false, vec![], None, None);
    b.push_list(false);
    b.push_list_item("Inner", false, vec![], None, None);
    b.end_list();
    b.push_list_item("Next", false, vec![], None, None);
    b.end_list();
    let out = render_djot(&b.build());

    let structure: Vec<String> = jotdown::Parser::new(&out)
        .filter_map(|event| match event {
            Event::Start(Container::List { .. }, _) => Some("list".to_string()),
            Event::End(Container::List { .. }) => Some("/list".to_string()),
            Event::Start(Container::ListItem, _) => Some("item".to_string()),
            Event::End(Container::ListItem) => Some("/item".to_string()),
            Event::Str(text) => Some(text.to_string()),
            _ => None,
        })
        .collect();
    assert_eq!(
        structure,
        [
            "list", "item", "Outer", "list", "item", "Inner", "/item", "/list", "/item", "item", "Next", "/item",
            "/list"
        ],
        "{out}"
    );
}

#[test]
fn test_render_djot_code_block_with_language() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_code("print('hi')", Some("python"), None, None);
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(out.contains("```python\n"), "got: {}", out);
    assert!(out.contains("print('hi')"), "got: {}", out);
}

#[test]
fn test_render_djot_formula() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_formula("x^2 + y^2 = z^2", None, None);
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(out.contains("$$\n"), "got: {}", out);
    assert!(out.contains("x^2 + y^2 = z^2"), "got: {}", out);
}

#[test]
fn test_render_djot_table() {
    let mut b = InternalDocumentBuilder::new("test");
    let cells = vec![
        vec!["Col1".to_string(), "Col2".to_string()],
        vec!["A".to_string(), "B".to_string()],
    ];
    b.push_table_from_cells(&cells, None, None);
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(out.contains("| Col1 | Col2 |"), "got: {}", out);
    assert!(out.contains("| A | B |"), "got: {}", out);
}

#[test]
fn should_render_inline_markup_in_table_cells_from_published_annotations() {
    let table = crate::types::Table {
        cells: vec![
            vec!["Name".to_string(), "Where".to_string()],
            vec!["guide".to_string(), "See the guide".to_string()],
            vec!["call".to_string(), "Use run()".to_string()],
        ],
        cell_annotations: vec![
            crate::types::TableCellAnnotation {
                row: 1,
                col: 1,
                annotation: crate::types::builder::link(4, 13, "https://example.com/guide", None),
            },
            crate::types::TableCellAnnotation {
                row: 2,
                col: 1,
                annotation: crate::types::builder::code(4, 9),
            },
        ],
        ..Default::default()
    };
    let mut b = InternalDocumentBuilder::new("test");
    b.push_table(table, None, None);
    let out = render_djot(&b.build());
    assert!(
        out.contains("| guide | See [the guide](https://example.com/guide) |"),
        "{out}"
    );
    assert!(out.contains("| call | Use `run()` |"), "{out}");
}

#[test]
fn test_render_djot_image() {
    let mut b = InternalDocumentBuilder::new("test");
    let image = crate::types::ExtractedImage {
        data: bytes::Bytes::new(),
        format: std::borrow::Cow::Borrowed("png"),
        image_index: 0,
        page_number: None,
        width: None,
        height: None,
        colorspace: None,
        bits_per_component: None,
        is_mask: false,
        description: Some("A diagram".to_string()),
        ocr_result: None,
        bounding_box: None,
        source_path: None,
        image_kind: None,
        kind_confidence: None,
        cluster_id: None,
        caption: None,
        qr_codes: Vec::new(),
    };
    b.push_image(Some("A diagram"), image, None, None);
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(out.contains("![A diagram]()"), "got: {}", out);
}

#[test]
fn test_render_djot_page_break() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_page_break();
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(!out.contains("---"), "PageBreak should not render as ---, got: {}", out);
}

#[test]
fn test_render_djot_slide() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_slide(1, Some("Slide Title"), None);
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(out.contains("---"), "got: {}", out);
    assert!(out.contains("## Slide Title"), "got: {}", out);
}

#[test]
fn test_render_djot_definition_term_and_description() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_definition_term("Term", None);
    b.push_definition_description("The definition", None);
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(out.contains("Term\n"), "got: {}", out);
    assert!(out.contains(": The definition"), "got: {}", out);
}

#[test]
fn test_render_djot_admonition_with_title() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_admonition("warning", Some("Careful!"), None);
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(out.contains("::: warning"), "got: {}", out);
    assert!(out.contains("**Careful!**"), "got: {}", out);
    assert!(out.contains(":::"), "got: {}", out);
}

#[test]
fn test_render_djot_admonition_without_title() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_admonition("note", None, None);
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(out.contains("::: note"), "got: {}", out);
}

#[test]
fn test_render_djot_raw_block() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_raw_block("tex", "\\LaTeX{}", None);
    let doc = b.build();
    let out = render_djot(&doc);
    assert_eq!(out, "\\LaTeX{}\n");
}

#[test]
fn should_write_a_table_id_as_literal_text_in_its_anchor() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_table_from_cells(&[vec!["x".to_string()]], None, None);
    let mut doc = b.build();
    doc.tables[0].table_id = Some("a]\n<b>".to_string());
    doc.table_anchors = true;

    let out = render_djot(&doc);

    assert!(out.starts_with("[TABLE:a\\] \\<b>]\n\n"), "got: {out}");
}

#[test]
fn test_render_djot_metadata_block() {
    let mut b = InternalDocumentBuilder::new("test");
    let entries = vec![("Author".to_string(), "Bob".to_string())];
    b.push_metadata_block(&entries, None);
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(out.contains("*Author*: Bob"), "got: {}", out);
}

#[test]
fn test_render_djot_empty_document() {
    let b = InternalDocumentBuilder::new("test");
    let doc = b.build();
    let out = render_djot(&doc);
    assert_eq!(out, "");
}

#[test]
fn test_render_djot_bold_annotation() {
    let mut b = InternalDocumentBuilder::new("test");
    let ann = vec![TextAnnotation {
        start: 0,
        end: 5,
        kind: AnnotationKind::Bold,
    }];
    b.push_paragraph("Hello world", ann, None, None);
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(out.contains("*Hello* world"), "got: {}", out);
}

#[test]
fn test_render_djot_italic_annotation() {
    let mut b = InternalDocumentBuilder::new("test");
    let ann = vec![TextAnnotation {
        start: 0,
        end: 5,
        kind: AnnotationKind::Italic,
    }];
    b.push_paragraph("Hello world", ann, None, None);
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(out.contains("_Hello_ world"), "got: {}", out);
}

#[test]
fn test_render_djot_code_annotation() {
    let mut b = InternalDocumentBuilder::new("test");
    let ann = vec![TextAnnotation {
        start: 0,
        end: 4,
        kind: AnnotationKind::Code,
    }];
    b.push_paragraph("code rest", ann, None, None);
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(out.contains("`code`"), "got: {}", out);
}

#[test]
fn test_render_djot_link_annotation() {
    let mut b = InternalDocumentBuilder::new("test");
    let ann = vec![TextAnnotation {
        start: 0,
        end: 4,
        kind: AnnotationKind::Link {
            url: "https://example.com".to_string(),
            title: None,
        },
    }];
    b.push_paragraph("link text", ann, None, None);
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(out.contains("[link](https://example.com)"), "got: {}", out);
}

#[test]
fn test_render_djot_strikethrough_annotation() {
    let mut b = InternalDocumentBuilder::new("test");
    let ann = vec![TextAnnotation {
        start: 0,
        end: 3,
        kind: AnnotationKind::Strikethrough,
    }];
    b.push_paragraph("old new", ann, None, None);
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(out.contains("{-old-}"), "got: {}", out);
}

#[test]
fn test_render_djot_underline_annotation() {
    let mut b = InternalDocumentBuilder::new("test");
    let ann = vec![TextAnnotation {
        start: 0,
        end: 4,
        kind: AnnotationKind::Underline,
    }];
    b.push_paragraph("text rest", ann, None, None);
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(out.contains("[text]{.underline}"), "got: {}", out);
}

#[test]
fn test_render_djot_multiple_non_overlapping_annotations() {
    let mut b = InternalDocumentBuilder::new("test");
    let ann = vec![
        TextAnnotation {
            start: 0,
            end: 5,
            kind: AnnotationKind::Bold,
        },
        TextAnnotation {
            start: 6,
            end: 11,
            kind: AnnotationKind::Italic,
        },
    ];
    b.push_paragraph("Hello world", ann, None, None);
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(out.contains("*Hello*"), "got: {}", out);
    assert!(out.contains("_world_"), "got: {}", out);
}

#[test]
fn test_render_djot_overlapping_annotations_inner_nested() {
    let mut b = InternalDocumentBuilder::new("test");
    let ann = vec![
        TextAnnotation {
            start: 0,
            end: 11,
            kind: AnnotationKind::Bold,
        },
        TextAnnotation {
            start: 6,
            end: 11,
            kind: AnnotationKind::Italic,
        },
    ];
    b.push_paragraph("Hello world", ann, None, None);
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(out.contains("*Hello _world_*"), "got: {}", out);
}

#[test]
fn should_keep_italic_of_bold_italic_run_in_djot_issue_4712() {
    let mut b = InternalDocumentBuilder::new("test");
    let ann = vec![
        TextAnnotation {
            start: 6,
            end: 13,
            kind: AnnotationKind::Bold,
        },
        TextAnnotation {
            start: 14,
            end: 22,
            kind: AnnotationKind::Bold,
        },
        TextAnnotation {
            start: 23,
            end: 37,
            kind: AnnotationKind::Bold,
        },
        TextAnnotation {
            start: 23,
            end: 37,
            kind: AnnotationKind::Italic,
        },
        TextAnnotation {
            start: 6,
            end: 13,
            kind: AnnotationKind::Color {
                value: "#FF0000".to_string(),
            },
        },
        TextAnnotation {
            start: 19,
            end: 22,
            kind: AnnotationKind::Color {
                value: "#FF0000".to_string(),
            },
        },
        TextAnnotation {
            start: 23,
            end: 37,
            kind: AnnotationKind::Color {
                value: "#0000FF".to_string(),
            },
        },
    ];
    b.push_paragraph("plain boldred bold red bolditalicblue end", ann, None, None);
    let out = render_djot(&b.build());
    assert_eq!(out, "plain *boldred* *bold red* *_bolditalicblue_* end\n");
}

#[test]
fn test_render_djot_blockquote() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_quote_start();
    b.push_paragraph("Quoted.", vec![], None, None);
    b.push_quote_end();
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(out.contains("> Quoted."), "got: {}", out);
}

#[test]
fn test_render_djot_nested_blockquote() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_quote_start();
    b.push_quote_start();
    b.push_paragraph("Deep.", vec![], None, None);
    b.push_quote_end();
    b.push_quote_end();
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(out.contains("> > Deep."), "got: {}", out);
}

#[test]
fn test_render_djot_list_inside_blockquote() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_quote_start();
    b.push_list(false);
    b.push_list_item("Item in quote", false, vec![], None, None);
    b.end_list();
    b.push_quote_end();
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(out.contains("> - Item in quote"), "got: {}", out);
}

#[test]
fn test_render_djot_footnote() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_paragraph("See note", vec![], None, None);
    b.push_footnote_ref("1", "fn1", None);
    let def = b.push_footnote_definition("A note.", "fn1", None);
    b.set_layer(def, ContentLayer::Footnote);
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(out.contains("[^1]"), "got: {}", out);
    assert!(out.contains("[^1]: A note."), "got: {}", out);
}

#[test]
fn test_render_djot_footnote_ref_joins_the_block_it_follows() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_heading(1, "Title", None, None);
    b.push_footnote_ref("1", "fn1", None);
    b.push_paragraph("See note", vec![], None, None);
    b.push_footnote_ref("2", "fn2", None);
    b.push_footnote_ref("3", "fn3", None);
    b.push_quote_start();
    b.push_paragraph("Quoted", vec![], None, None);
    b.push_footnote_ref("4", "fn4", None);
    b.push_quote_end();
    b.push_table_from_cells(&[vec!["a".to_string(), "b".to_string()]], None, None);
    b.push_footnote_ref("5", "fn5", None);
    b.push_paragraph("Last", vec![], None, None);
    for n in 1..=5 {
        let def = b.push_footnote_definition("A note.", &format!("fn{n}"), None);
        b.set_layer(def, ContentLayer::Footnote);
    }
    let out = render_djot(&b.build());
    assert!(
        out.starts_with("# Title[^1]\n\nSee note[^2][^3]\n\n> Quoted[^4]\n"),
        "got: {}",
        out
    );
    // A table cannot take an inline marker, so the reference becomes its own paragraph.
    assert!(out.contains("|\n\n[^5]\n\nLast\n"), "got: {}", out);
}

#[test]
fn test_render_djot_multiple_footnotes() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_footnote_ref("a", "fn1", None);
    b.push_footnote_ref("b", "fn2", None);
    let d1 = b.push_footnote_definition("Note 1.", "fn1", None);
    let d2 = b.push_footnote_definition("Note 2.", "fn2", None);
    b.set_layer(d1, ContentLayer::Footnote);
    b.set_layer(d2, ContentLayer::Footnote);
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(out.contains("[^1]"), "got: {}", out);
    assert!(out.contains("[^2]"), "got: {}", out);
    assert!(out.contains("[^1]: Note 1."), "got: {}", out);
    assert!(out.contains("[^2]: Note 2."), "got: {}", out);
}

#[test]
fn test_render_djot_citation() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_citation("Doe 2023", "doe2023", None);
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(out.contains("[^doe2023]: Doe 2023"), "got: {}", out);
}

#[test]
fn test_render_djot_normalizes_multiple_spaces() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_paragraph("Hello   world  foo", vec![], None, None);
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(
        out.contains("Hello world foo"),
        "multiple spaces should collapse, got: {}",
        out
    );
}

#[test]
fn test_render_djot_normalizes_newlines_to_spaces() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_paragraph("Hello\nworld\nfoo", vec![], None, None);
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(
        out.contains("Hello world foo"),
        "newlines should become spaces, got: {}",
        out
    );
}

#[test]
fn test_render_djot_strips_control_characters() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_paragraph("Hello\x02world", vec![], None, None);
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(
        out.contains("Helloworld"),
        "control chars should be stripped, got: {}",
        out
    );
    assert!(!out.contains('\x02'), "STX should be removed, got: {}", out);
}

#[test]
fn test_render_djot_normalizes_heading_text() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_heading(2, "Hello   world", None, None);
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(
        out.contains("## Hello world"),
        "heading text should be normalized, got: {}",
        out
    );
}

#[test]
fn test_render_djot_normalizes_list_item_text() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_list(false);
    b.push_list_item("Hello   world", false, vec![], None, None);
    b.end_list();
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(
        out.contains("- Hello world"),
        "list item text should be normalized, got: {}",
        out
    );
}

#[test]
fn test_render_djot_normalizes_annotated_text() {
    let mut b = InternalDocumentBuilder::new("test");
    let ann = vec![TextAnnotation {
        start: 0,
        end: 13,
        kind: AnnotationKind::Bold,
    }];
    b.push_paragraph("Hello   world rest", ann, None, None);
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(
        out.contains("*Hello world*"),
        "annotated text should be normalized, got: {}",
        out
    );
}

#[test]
fn test_render_djot_code_block_no_language() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_code("x = 1", None, None, None);
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(
        out.contains("```\n"),
        "no-lang code block should have bare fence, got: {}",
        out
    );
}

#[test]
fn test_djot_markdown_heading_parity() {
    use crate::rendering::render_markdown;

    let mut b = InternalDocumentBuilder::new("test");
    b.push_heading(1, "Title", None, None);
    b.push_heading(2, "Section", None, None);
    b.push_heading(3, "Subsection", None, None);
    let doc = b.build();

    let djot_out = render_djot(&doc);
    let md_out = render_markdown(&doc);

    assert!(djot_out.contains("# Title"), "djot heading 1, got: {}", djot_out);
    assert!(md_out.contains("# Title"), "md heading 1, got: {}", md_out);
    assert!(djot_out.contains("## Section"), "djot heading 2, got: {}", djot_out);
    assert!(md_out.contains("## Section"), "md heading 2, got: {}", md_out);
    assert!(djot_out.contains("### Subsection"), "djot heading 3, got: {}", djot_out);
    assert!(md_out.contains("### Subsection"), "md heading 3, got: {}", md_out);
}

#[test]
fn test_djot_markdown_table_content_parity() {
    use crate::rendering::render_markdown;

    let mut b = InternalDocumentBuilder::new("test");
    let cells = vec![
        vec!["Name".to_string(), "Value".to_string()],
        vec!["Alpha".to_string(), "100".to_string()],
        vec!["Beta".to_string(), "200".to_string()],
    ];
    b.push_table_from_cells(&cells, None, None);
    let doc = b.build();

    let djot_out = render_djot(&doc);
    let md_out = render_markdown(&doc);

    for cell in &["Name", "Value", "Alpha", "100", "Beta", "200"] {
        assert!(
            djot_out.contains(cell),
            "djot missing cell '{}', got: {}",
            cell,
            djot_out
        );
        assert!(md_out.contains(cell), "md missing cell '{}', got: {}", cell, md_out);
    }
}

#[test]
fn test_djot_markdown_block_count_parity() {
    use crate::rendering::render_markdown;

    let mut b = InternalDocumentBuilder::new("test");
    b.push_heading(1, "Title", None, None);
    b.push_paragraph("First paragraph.", vec![], None, None);
    b.push_paragraph("Second paragraph.", vec![], None, None);
    b.push_list(false);
    b.push_list_item("Item A", false, vec![], None, None);
    b.push_list_item("Item B", false, vec![], None, None);
    b.end_list();
    b.push_code("x = 1", Some("python"), None, None);
    let doc = b.build();

    let djot_out = render_djot(&doc);
    let md_out = render_markdown(&doc);

    let djot_blocks: Vec<&str> = djot_out.lines().filter(|l| !l.trim().is_empty()).collect();
    let md_blocks: Vec<&str> = md_out.lines().filter(|l| !l.trim().is_empty()).collect();

    assert!(
        djot_blocks.len() >= md_blocks.len() - 1,
        "djot block count ({}) should be close to markdown ({})\ndjot:\n{}\nmd:\n{}",
        djot_blocks.len(),
        md_blocks.len(),
        djot_out,
        md_out,
    );

    for text in &[
        "Title",
        "First paragraph",
        "Second paragraph",
        "Item A",
        "Item B",
        "x = 1",
    ] {
        assert!(djot_out.contains(text), "djot missing '{}', got: {}", text, djot_out);
        assert!(md_out.contains(text), "md missing '{}', got: {}", text, md_out);
    }
}

/// Regression #914: render_djot must not emit image markup for orphaned
/// `ElementKind::Image` elements — i.e. when `doc.images` is empty.
#[test]
fn test_image_out_of_bounds_index_dropped() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_paragraph("Only text.", vec![], None, None);
    b.push_element(crate::types::internal::InternalElement::text(
        ElementKind::Image { image_index: 99 },
        "",
        0,
    ));
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(
        !out.contains("image_99"),
        "out-of-bounds image must be dropped; got: {}",
        out
    );
    assert!(out.contains("Only text."), "paragraph must still render; got: {}", out);
}

#[test]
fn test_image_out_of_bounds_index_with_desc_renders() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_element(crate::types::internal::InternalElement::text(
        ElementKind::Image { image_index: 99 },
        "Missing image",
        0,
    ));
    let doc = b.build();
    let out = render_djot(&doc);
    assert!(out.contains("![Missing image]()"), "got: {}", out);
}
#[test]
fn should_render_issue_2123_nested_math_as_native_djot() {
    let text = r"$\alpha  + `b`$";
    let annotations = vec![
        TextAnnotation {
            start: 0,
            end: text.len() as u32,
            kind: AnnotationKind::math(false),
        },
        TextAnnotation {
            start: 0,
            end: text.len() as u32,
            kind: AnnotationKind::Bold,
        },
        TextAnnotation {
            start: 0,
            end: text.len() as u32,
            kind: AnnotationKind::Link {
                url: "https://example.com".into(),
                title: None,
            },
        },
    ];
    let output = render_djot_annotated(&Spelling::new(&RenderSettings::default()), text, &annotations);
    assert_eq!(output, r"[*$``\alpha  + `b` ``*](https://example.com)");
    let events: Vec<_> = jotdown::Parser::new(&output).collect();
    let literals: Vec<_> = events
        .iter()
        .filter_map(|event| {
            if let jotdown::Event::Str(value) = event {
                Some(value.as_ref())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(literals, [r"\alpha  + `b`"]);

    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                event,
                jotdown::Event::Start(jotdown::Container::Math { display: false }, _)
            ))
            .count(),
        1
    );
}

#[test]
fn should_keep_issue_2123_math_inside_transparent_djot_annotation() {
    let text = r"$\alpha  + x$";
    for kind in [
        AnnotationKind::Color {
            value: "red".to_string(),
        },
        AnnotationKind::FontSize {
            value: "12pt".to_string(),
        },
        AnnotationKind::Custom {
            name: "style".to_string(),
            value: None,
        },
    ] {
        let annotations = vec![
            TextAnnotation {
                start: 0,
                end: text.len() as u32,
                kind: AnnotationKind::math(false),
            },
            TextAnnotation {
                start: 0,
                end: text.len() as u32,
                kind,
            },
            TextAnnotation {
                start: 0,
                end: text.len() as u32,
                kind: AnnotationKind::Bold,
            },
        ];
        assert_eq!(
            render_djot_annotated(&Spelling::new(&RenderSettings::default()), text, &annotations),
            r"*$`\alpha  + x`*",
            "{annotations:?}"
        );
    }
}

#[test]
fn should_drop_nested_markup_under_transparent_djot_annotation() {
    for kind in [
        AnnotationKind::Color {
            value: "red".to_string(),
        },
        AnnotationKind::FontSize {
            value: "12pt".to_string(),
        },
        AnnotationKind::Custom {
            name: "style".to_string(),
            value: None,
        },
    ] {
        let annotations = vec![
            TextAnnotation { start: 0, end: 5, kind },
            TextAnnotation {
                start: 0,
                end: 5,
                kind: AnnotationKind::Bold,
            },
        ];
        assert_eq!(
            render_djot_annotated(&Spelling::new(&RenderSettings::default()), "plain", &annotations),
            "plain",
            "{annotations:?}"
        );
    }
}

fn leader_paragraph_doc(text: &str, marked: bool) -> InternalDocument {
    use crate::types::internal::{ElementKind, InternalElement, MARKDOWN_ROW_LINES_ATTRIBUTE};

    let mut doc = InternalDocument::new("image");
    let mut paragraph = InternalElement::text(ElementKind::Paragraph, text, 0);
    if marked {
        paragraph
            .attributes
            .get_or_insert_with(Default::default)
            .insert(MARKDOWN_ROW_LINES_ATTRIBUTE.to_string(), String::new());
    }
    doc.push_element(paragraph);
    doc
}

#[test]
fn a_row_lines_paragraph_renders_each_line_as_its_own_djot_paragraph() {
    let marked = leader_paragraph_doc("Water .... 36\r\n\nStreet .... 17\nPool .... 16\n", true);
    assert_eq!(
        render_djot(&marked).trim_end(),
        "Water ..\\.. 36\n\nStreet ..\\.. 17\n\nPool ..\\.. 16"
    );
}

#[test]
fn a_paragraph_without_the_row_lines_marker_keeps_joining_its_lines_in_djot() {
    let unmarked = leader_paragraph_doc("Water .... 36\nStreet .... 17", false);
    assert_eq!(render_djot(&unmarked).trim_end(), "Water .... 36 Street .... 17");
}

fn marked_row_lines_element(text: &str) -> crate::types::internal::InternalElement {
    use crate::types::internal::{ElementKind, InternalElement, MARKDOWN_ROW_LINES_ATTRIBUTE};

    let mut paragraph = InternalElement::text(ElementKind::Paragraph, text, 0);
    paragraph
        .attributes
        .get_or_insert_with(Default::default)
        .insert(MARKDOWN_ROW_LINES_ATTRIBUTE.to_string(), String::new());
    paragraph
}

#[test]
fn a_footnote_ref_after_a_row_lines_paragraph_joins_its_last_row() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_element(marked_row_lines_element("Water .... 36\nStreet .... 17"));
    b.push_footnote_ref("1", "fn1", None);
    let def = b.push_footnote_definition("A note.", "fn1", None);
    b.set_layer(def, ContentLayer::Footnote);
    assert_eq!(
        render_djot(&b.build()),
        "Water ..\\.. 36\n\nStreet ..\\.. 17[^1]\n\n\n[^1]: A note.\n"
    );
}

#[test]
fn row_lines_that_start_with_block_syntax_are_escaped() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_element(marked_row_lines_element(
        "1. Intro .... 5\n2) Scope .... 9\n| Water .... 36\n- Pool .... 4\n# Park .... 7\n> Lot .... 2\nPlain .... 1",
    ));
    assert_eq!(
        render_djot(&b.build()),
        "1\\. Intro ..\\.. 5\n\n2\\) Scope ..\\.. 9\n\n\\| Water ..\\.. 36\n\n\\- Pool ..\\.. 4\n\n\\# Park ..\\.. 7\n\n\\> Lot ..\\.. 2\n\nPlain ..\\.. 1\n"
    );
}

#[test]
fn a_row_lines_paragraph_with_annotations_keeps_its_single_paragraph_in_djot() {
    let mut paragraph = marked_row_lines_element("Water .... 36\nStreet .... 17");
    paragraph.annotations = vec![TextAnnotation {
        start: 0,
        end: 5,
        kind: AnnotationKind::Bold,
    }];
    let mut b = InternalDocumentBuilder::new("test");
    b.push_element(paragraph);
    assert_eq!(render_djot(&b.build()), "*Water* .... 36 Street .... 17\n");
}

#[test]
fn a_row_lines_paragraph_inside_a_blockquote_quotes_every_row() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_quote_start();
    let mut paragraph = marked_row_lines_element("Water .... 36\nStreet .... 17");
    paragraph.depth = 1;
    b.push_element(paragraph);
    b.push_quote_end();
    assert_eq!(
        render_djot(&b.build()),
        "> Water ..\\.. 36\n> \n> Street ..\\.. 17\n>\n"
    );
}

#[test]
fn row_lines_that_start_with_any_djot_list_marker_are_escaped() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_element(marked_row_lines_element(
        "I. Introduction .... 3\nA. Appendix .... 40\niv. Index .... 9\na) Note .... 2\n(1) Aim .... 4\n(a) Scope .... 5\n(ii) Terms .... 6\n: Term .... 8",
    ));
    assert_eq!(
        render_djot(&b.build()),
        "I\\. Introduction ..\\.. 3\n\nA\\. Appendix ..\\.. 40\n\niv\\. Index ..\\.. 9\n\na\\) Note ..\\.. 2\n\n\\(1) Aim ..\\.. 4\n\n\\(a) Scope ..\\.. 5\n\n\\(ii) Terms ..\\.. 6\n\n\\: Term ..\\.. 8\n"
    );
}

#[test]
fn row_lines_escape_punctuation_starts_but_not_hashtags_or_decimals() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_element(marked_row_lines_element(concat!(
        "+ Pool .... 4\n* Park .... 7\n### Lot .... 2\n1.5 Units .... 3\n1.\n-\n---\n- - -\n***\n",
        "#hashtag .... 1\nPlan A. .... 2\n--- Rule .... 6\n-5 .... 1\n::: note\n``` rust",
    )));
    assert_eq!(
        render_djot(&b.build()),
        concat!(
            "\\+ Pool ..\\.. 4\n\n\\* Park ..\\.. 7\n\n\\#\\#\\# Lot ..\\.. 2\n\n1.5 Units ..\\.. 3\n\n1\\.\n\n\\-\n\n",
            "\\-\\-\\-\n\n\\- - -\n\n\\*\\*\\*\n\n#hashtag ..\\.. 1\n\nPlan A. ..\\.. 2\n\n\\-\\-\\- Rule ..\\.. 6\n\n",
            "\\-5 ..\\.. 1\n\n\\:\\:\\: note\n\n\\`\\`\\` rust\n"
        )
    );
}

#[test]
fn row_lines_of_ordinary_prose_only_escape_the_leader_dots() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_element(marked_row_lines_element(
        "I am .... 1\nA big .... 2\ni.e. .... 3\nI.e. .... 4\nDr. Smith .... 5",
    ));
    assert_eq!(
        render_djot(&b.build()),
        "I am ..\\.. 1\n\nA big ..\\.. 2\n\ni.e. ..\\.. 3\n\nI.e. ..\\.. 4\n\nDr. Smith ..\\.. 5\n"
    );
}

#[test]
fn a_lowercase_roman_run_row_is_escaped_like_a_list_label() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_element(marked_row_lines_element("mix. .... 6"));
    assert_eq!(render_djot(&b.build()), "mix\\. ..\\.. 6\n");
}

/// Row texts that must each stay one paragraph with their text kept: every ASCII punctuation
/// character as a whole row, before a word and before a space and a word, the block syntax the
/// parser reads from a row start, and the label forms that must stay plain text.
fn row_escape_matrix() -> Vec<String> {
    let mut rows: Vec<String> = Vec::new();
    for punctuation in (0u8..128).map(char::from).filter(char::is_ascii_punctuation) {
        rows.push(punctuation.to_string());
        rows.push(format!("{punctuation} word .... 1"));
        rows.push(format!("{punctuation}word .... 1"));
    }
    for punctuation in (0u8..128).map(char::from).filter(char::is_ascii_punctuation) {
        rows.push(format!("a{punctuation}b .... 1"));
        rows.push(format!("[word] {punctuation}x{punctuation} .... 1"));
        rows.push(format!("[word_a] {punctuation}x{punctuation}y_z .... 1"));
    }
    rows.extend(
        [
            "::: note",
            ":::",
            "```",
            "``` rust",
            "````",
            "~~~",
            "~~~ x",
            "[^1]: note .... 2",
            "[^a]: note",
            "[ref]: http://a.example",
            "[ref]:",
            "[a]: b",
            "^ caption .... 3",
            "{.a}",
            "1. Intro .... 5",
            "2) Scope .... 9",
            "(1) Aim .... 4",
            "(a) Scope .... 5",
            "I. Introduction .... 3",
            "iv. Index .... 9",
            "a) Note .... 2",
            "1.",
            "- - -",
            "--- Rule .... 6",
            "### Lot .... 2",
            "1.5 Units .... 3",
            "#hashtag .... 1",
            "I am .... 1",
            "Plan A. .... 2",
        ]
        .map(String::from),
    );
    rows
}

/// Text of each paragraph that the Djot parser reads from `output`.
fn djot_paragraph_texts(output: &str) -> Vec<String> {
    let mut paragraphs: Vec<String> = Vec::new();
    let mut open = false;
    for event in jotdown::Parser::new(output) {
        match event {
            jotdown::Event::Start(jotdown::Container::Paragraph, _) => {
                open = true;
                paragraphs.push(String::new());
            }
            jotdown::Event::End(jotdown::Container::Paragraph) => open = false,
            jotdown::Event::Str(value) if open => paragraphs.last_mut().unwrap().push_str(&value),
            // The parser turns `...`, `--`, `---` and quotes into events of their own.
            jotdown::Event::Ellipsis if open => paragraphs.last_mut().unwrap().push_str("..."),
            jotdown::Event::EnDash if open => paragraphs.last_mut().unwrap().push_str("--"),
            jotdown::Event::EmDash if open => paragraphs.last_mut().unwrap().push_str("---"),
            jotdown::Event::LeftSingleQuote | jotdown::Event::RightSingleQuote if open => {
                paragraphs.last_mut().unwrap().push('\'');
            }
            jotdown::Event::LeftDoubleQuote | jotdown::Event::RightDoubleQuote if open => {
                paragraphs.last_mut().unwrap().push('"');
            }
            _ => {}
        }
    }
    paragraphs
}

#[test]
fn every_row_text_keeps_three_paragraphs_in_either_layout() {
    let rows = row_escape_matrix();
    assert!(rows.len() >= 95, "the matrix holds {} rows", rows.len());
    let mut lost: Vec<String> = Vec::new();
    for row in &rows {
        for layout in [
            ["Intro .... 5", row.as_str(), "Tail .... 9"],
            [row.as_str(), "Intro .... 5", "Tail .... 9"],
        ] {
            let mut b = InternalDocumentBuilder::new("test");
            b.push_element(marked_row_lines_element(&layout.join("\n")));
            let output = render_djot(&b.build());
            if djot_paragraph_texts(&output) != layout {
                lost.push(format!("{layout:?} -> {output:?}"));
            }
        }
    }
    assert!(
        lost.is_empty(),
        "{} layouts changed the Djot structure:\n{}",
        lost.len(),
        lost.join("\n")
    );
}

fn render_rows(rows: &[&str]) -> String {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_element(marked_row_lines_element(&rows.join("\n")));
    render_djot(&b.build())
}

#[test]
fn a_row_that_starts_with_an_escaped_delimiter_shows_its_own_backslash() {
    for delimiter in ["*", "_", "{", "[", "`", "~", "^", "=", "+", "-"] {
        let closing = match delimiter {
            "{" => "}",
            "[" => "]",
            // A closing backtick would open a code span of its own and swallow the rest of the row.
            "`" => "",
            other => other,
        };
        let row = format!("\\{delimiter}word{closing} .... 1");
        let layout = ["Intro .... 5", row.as_str(), "Tail .... 9"];
        let output = render_rows(&layout);
        assert_eq!(djot_paragraph_texts(&output), layout, "row {row:?} -> {output:?}");
    }
    assert_eq!(render_rows(&["\\*note* .... 3"]), "\\\\\\*note\\* ..\\.. 3\n");
}

#[test]
fn a_row_with_a_bracketed_word_keeps_the_underscores_and_stars_after_it() {
    for row in [
        "[snake_case] and a_b .... 3",
        "[ref_1] see ref_2 .... 5",
        "[file_name] report_final .... 7",
        "[x*] y*z .... 3",
    ] {
        let layout = ["Intro .... 5", row, "Tail .... 9"];
        let output = render_rows(&layout);
        assert_eq!(djot_paragraph_texts(&output), layout, "row {row:?} -> {output:?}");
    }
    assert_eq!(
        render_rows(&["[snake_case] and a_b .... 3"]),
        "\\[snake\\_case\\] and a\\_b ..\\.. 3\n"
    );
}

#[test]
fn a_row_with_a_bracketed_word_and_attributes_keeps_its_text() {
    for row in ["[a]{.x} .... 1", "word{.x} .... 1"] {
        let layout = ["Intro .... 5", row, "Tail .... 9"];
        let output = render_rows(&layout);
        assert_eq!(djot_paragraph_texts(&output), layout, "row {row:?} -> {output:?}");
    }
    assert_eq!(render_rows(&["[a]{.x} .... 1"]), "\\[a\\]\\{.x\\} ..\\.. 1\n");
}

#[test]
fn a_backslash_in_a_row_is_shown_and_frees_no_delimiter() {
    for row in ["{\\*x* .... 1", "[_]\\_x_ .... 2"] {
        let layout = ["Intro .... 5", row, "Tail .... 9"];
        let output = render_rows(&layout);
        assert_eq!(djot_paragraph_texts(&output), layout, "row {row:?} -> {output:?}");
    }
    assert_eq!(
        render_rows(&["{\\*x* .... 1", "[_]\\_x_ .... 2"]),
        "\\{\\\\\\*x\\* ..\\.. 1\n\n\\[\\_\\]\\\\\\_x\\_ ..\\.. 2\n"
    );
}

#[test]
fn a_row_that_starts_with_hyphens_escapes_each_hyphen() {
    let output = render_rows(&["--- Rule .... 6"]);
    assert_eq!(output, "\\-\\-\\- Rule ..\\.. 6\n");
    let events: Vec<_> = jotdown::Parser::new(&output).collect();
    assert!(!events.iter().any(|event| matches!(event, jotdown::Event::EnDash)));
    assert!(!events.iter().any(|event| matches!(event, jotdown::Event::EmDash)));
}

#[test]
fn a_row_with_a_sign_after_a_brace_escapes_the_sign() {
    for row in ["{+ins+} .... 1", "{=mark=} .... 2", "{-del-} .... 3"] {
        let layout = ["Intro .... 5", row, "Tail .... 9"];
        let output = render_rows(&layout);
        assert_eq!(djot_paragraph_texts(&output), layout, "row {row:?} -> {output:?}");
    }
    assert_eq!(
        render_rows(&["{+ins+} .... 1", "x {=m=} .... 2", "{-d-} .... 3"]),
        "\\{\\+ins+\\} ..\\.. 1\n\nx \\{\\=m=\\} ..\\.. 2\n\n\\{\\-d-\\} ..\\.. 3\n"
    );
}

#[test]
fn a_row_preserves_safe_punctuation_and_escapes_quotes_and_colons() {
    let rows = [
        "Chapter 3: Introduction .... 5",
        "A-B + C = D .... 1",
        "Dr. Smith (b) |x| #5 $6 \"q\" 'r' !s >t .... 2",
        "a:b .... 3",
    ];
    let output = render_rows(&rows);
    assert_eq!(
        output,
        concat!(
            "Chapter 3: Introduction ..\\.. 5\n\nA-B + C = D ..\\.. 1\n\n",
            "Dr. Smith (b) |x| #5 $6 \\\"q\\\" \\'r\\' !s >t ..\\.. 2\n\na\\:b ..\\.. 3\n"
        )
    );
}

#[test]
fn a_row_with_an_autolink_or_a_tag_keeps_its_text() {
    for row in ["<https://a.example> .... 1", "[a] <b@c.d> .... 2", "x <b>y</b> .... 3"] {
        let layout = ["Intro .... 5", row, "Tail .... 9"];
        let output = render_rows(&layout);
        assert_eq!(djot_paragraph_texts(&output), layout, "row {row:?} -> {output:?}");
    }
}

#[test]
fn a_row_that_opens_with_a_marker_and_a_delimiter_pair_keeps_its_text() {
    // On the unescaped row the opener holds the delimiter that follows it, so the pair stays text.
    // Escaping only the opener would free the pair to become emphasis, strong text or a superscript.
    for row in [
        "{_!_",
        "{*#*",
        "{~a~",
        "{:+:",
        "{:a:",
        "[^!^",
        "[_]_",
        "![^]",
        "[]{}",
        ":_:_",
        "{_word_ .... 1",
        "[^word^ .... 1",
    ] {
        let layout = ["Intro .... 5", row, "Tail .... 9"];
        let mut b = InternalDocumentBuilder::new("test");
        b.push_element(marked_row_lines_element(&layout.join("\n")));
        let output = render_djot(&b.build());
        assert_eq!(djot_paragraph_texts(&output), layout, "row {row:?} -> {output:?}");
    }
}

#[test]
fn a_row_that_opens_with_brackets_and_braces_keeps_its_text() {
    // After an escaped `[` the `]` is plain, and a `{...}` that follows it would read as attributes.
    for row in ["[]{}", "[]{.a}", "[]{#id}"] {
        let layout = ["Intro .... 5", row, "Tail .... 9"];
        let mut b = InternalDocumentBuilder::new("test");
        b.push_element(marked_row_lines_element(&layout.join("\n")));
        let output = render_djot(&b.build());
        assert_eq!(djot_paragraph_texts(&output), layout, "row {row:?} -> {output:?}");
    }
}

fn paragraph_roundtrip_html(text: &str, annotations: Vec<TextAnnotation>) -> String {
    let mut builder = InternalDocumentBuilder::new("test");
    builder.push_paragraph(text, annotations, None, None);
    builder.push_paragraph("Tail", vec![], None, None);
    let output = render_djot(&builder.build());
    jotdown::html::render_to_string(jotdown::Parser::new(&output))
}

#[test]
fn paragraph_block_prefixes_keep_literal_text_and_tail() {
    let cases = [
        ("::: note", "::: note"),
        ("::::", "::::"),
        ("```rust", "```rust"),
        ("~~~rust", "~~~rust"),
        ("[ref]: target", "[ref]: target"),
        ("[^1]: note", "[^1]: note"),
        ("[snake_case]: a_b", "[snake_case]: a_b"),
        ("- item", "- item"),
        ("+ item", "+ item"),
        ("* item", "* item"),
        ("1. item", "1. item"),
        ("a) item", "a) item"),
        ("(iv) item", "(iv) item"),
        ("# heading", "# heading"),
        ("> quote", "&gt; quote"),
        ("---", "---"),
        ("* * *", "* * *"),
        ("{.note}", "{.note}"),
        ("{.snake_case key=\"a_b\"}", "{.snake_case key=\"a_b\"}"),
        ("[ref name]: target", "[ref name]: target"),
        ("[^snake_case]: note", "[^snake_case]: note"),
        ("--- * ---", "--- * ---"),
        (" ::: note", "::: note"),
        ("| a |", "| a |"),
        (": definition", ": definition"),
        ("::: café 日本語", "::: café 日本語"),
        ("1. café 日本語", "1. café 日本語"),
        ("[réf]: café 日本語", "[réf]: café 日本語"),
    ];
    let failures: Vec<_> = cases
        .iter()
        .filter_map(|(source, expected)| {
            let html = paragraph_roundtrip_html(source, vec![]);
            let expected = format!("<p>{expected}</p>\n<p>Tail</p>\n");
            (html != expected).then(|| format!("{source:?}: expected {expected:?}, got {html:?}"))
        })
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn paragraph_inline_syntax_keeps_its_interpretation() {
    for (source, expected) in [
        ("*bold*", "<strong>bold</strong>"),
        ("|*bold*|", "|<strong>bold</strong>|"),
        ("~~~*bold*", "~~~<strong>bold</strong>"),
        (r"~~~a\*b*", "~~~a*b*"),
        (
            "|[link](https://example.com)|",
            "|<a href=\"https://example.com\">link</a>|",
        ),
        (r"|a\*b*|", "|a*b*|"),
        ("_emphasis_", "<em>emphasis</em>"),
        ("`code`", "<code>code</code>"),
        (
            "[link](https://example.com)",
            "<a href=\"https://example.com\">link</a>",
        ),
        (r"\*word*", "*word*"),
        (r"\\word", r"\word"),
        ("[snake_case] and a_b", "[snake_case] and a_b"),
        ("#hashtag", "#hashtag"),
        ("1.5", "1.5"),
        ("日本語 _text_", "日本語 <em>text</em>"),
        ("- item *bold*", "- item <strong>bold</strong>"),
        ("# heading _em_", "# heading <em>em</em>"),
    ] {
        assert_eq!(
            paragraph_roundtrip_html(source, vec![]),
            format!("<p>{expected}</p>\n<p>Tail</p>\n"),
            "{source:?}"
        );
    }
}

#[test]
fn paragraph_annotations_keep_their_inline_markup() {
    for (kind, expected) in [
        (AnnotationKind::Bold, "<strong>text</strong>"),
        (AnnotationKind::Italic, "<em>text</em>"),
        (AnnotationKind::Code, "<code>text</code>"),
        (
            AnnotationKind::Link {
                url: "https://example.com".into(),
                title: None,
            },
            "<a href=\"https://example.com\">text</a>",
        ),
    ] {
        let annotations = vec![TextAnnotation { start: 0, end: 4, kind }];
        assert_eq!(
            paragraph_roundtrip_html("text", annotations),
            format!("<p>{expected}</p>\n<p>Tail</p>\n")
        );
    }
}

#[test]
fn paragraph_block_prefix_keeps_a_following_annotation() {
    let annotations = vec![TextAnnotation {
        start: 2,
        end: 6,
        kind: AnnotationKind::Bold,
    }];
    assert_eq!(
        paragraph_roundtrip_html("# text", annotations),
        "<p># <strong>text</strong></p>\n<p>Tail</p>\n"
    );
}

#[test]
fn paragraph_compact_table_prefix_keeps_its_annotation() {
    let annotations = vec![TextAnnotation {
        start: 1,
        end: 5,
        kind: AnnotationKind::Bold,
    }];
    assert_eq!(
        paragraph_roundtrip_html("|text|", annotations),
        "<p>|<strong>text</strong>|</p>\n<p>Tail</p>\n"
    );
}

#[test]
fn paragraph_fence_prefix_keeps_its_annotation() {
    let annotations = vec![TextAnnotation {
        start: 3,
        end: 7,
        kind: AnnotationKind::Bold,
    }];
    assert_eq!(
        paragraph_roundtrip_html("~~~text", annotations),
        "<p>~~~<strong>text</strong></p>\n<p>Tail</p>\n"
    );
}

#[test]
fn paragraph_attribute_prefix_preserves_existing_escape_exactly() {
    let mut builder = InternalDocumentBuilder::new("test");
    builder.push_paragraph(r"{.a} 1\*2", vec![], None, None);
    let output = render_djot(&builder.build());
    assert_eq!(output, "\\{\\.a\\} 1\\*2\n");
    assert_eq!(
        jotdown::html::render_to_string(jotdown::Parser::new(&output)),
        "<p>{.a} 1*2</p>\n"
    );
}

#[test]
fn paragraph_attribute_prefix_preserves_inline_bold_exactly() {
    let mut builder = InternalDocumentBuilder::new("test");
    builder.push_paragraph("{.a} *bold*", vec![], None, None);
    let output = render_djot(&builder.build());
    assert_eq!(output, "\\{\\.a\\} *bold*\n");
    assert_eq!(
        jotdown::html::render_to_string(jotdown::Parser::new(&output)),
        "<p>{.a} <strong>bold</strong></p>\n"
    );
}

#[test]
fn paragraph_attribute_prefix_preserves_rendered_annotation_exactly() {
    let mut builder = InternalDocumentBuilder::new("test");
    builder.push_paragraph(
        "{.a} text",
        vec![TextAnnotation {
            start: 5,
            end: 9,
            kind: AnnotationKind::Bold,
        }],
        None,
        None,
    );
    let output = render_djot(&builder.build());
    assert_eq!(output, "\\{\\.a\\} *text*\n");
    assert_eq!(
        jotdown::html::render_to_string(jotdown::Parser::new(&output)),
        "<p>{.a} <strong>text</strong></p>\n"
    );
}

#[test]
fn paragraph_braced_inline_syntax_keeps_its_interpretation() {
    for (source, expected) in [
        ("{-removed-}", "<del>removed</del>"),
        ("{+inserted+}", "<ins>inserted</ins>"),
        ("{=highlight=}", "<mark>highlight</mark>"),
        ("{plain}", "{plain}"),
        ("^caption", "^caption"),
        (r"{\*x*}", "{*x*}"),
    ] {
        assert_eq!(
            paragraph_roundtrip_html(source, vec![]),
            format!("<p>{expected}</p>\n<p>Tail</p>\n"),
            "{source:?}"
        );
    }
}

#[test]
fn paragraph_caption_marker_after_a_real_table_stays_a_paragraph() {
    let mut builder = InternalDocumentBuilder::new("test");
    builder.push_table_from_cells(&[vec!["Header".into()], vec!["Cell".into()]], None, None);
    builder.push_paragraph("^ caption", vec![], None, None);
    builder.push_paragraph("Tail", vec![], None, None);
    let output = render_djot(&builder.build());
    assert_eq!(output, "| Header |\n| --- |\n| Cell |\n\n\\^ caption\n\nTail\n");
    let html = jotdown::html::render_to_string(jotdown::Parser::new(&output));
    assert!(html.contains("<table>"), "{html}");
    assert!(html.contains("Header") && html.contains("Cell"), "{html}");
    assert!(html.contains("</table>\n<p>^ caption</p>\n<p>Tail</p>"), "{html}");
    assert!(!html.contains("<caption"), "{html}");
}

#[test]
fn paragraph_thematic_breaks_remain_literal_exactly() {
    for (source, expected) in [
        ("---", "\\-\\-\\-\n"),
        ("* * *", "\\* \\* \\*\n"),
        ("--- * ---", "\\-\\-\\- \\* \\-\\-\\-\n"),
    ] {
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_paragraph(source, vec![], None, None);
        let output = render_djot(&builder.build());
        assert_eq!(output, expected);
        assert_eq!(djot_paragraph_texts(&output), [source]);
    }
}

#[test]
fn paragraph_complex_attribute_prefix_preserves_literal_syntax_and_inline_suffix() {
    for (source, expected) in [
        (
            r#"{.snake_case key="a_b"} *bold*"#,
            r#"{.snake_case key="a_b"} <strong>bold</strong>"#,
        ),
        (r#"{.a key="a}b"} 1\*2"#, r#"{.a key="a}b"} 1*2"#),
        (r#"{.a key="a\*b"} *bold*"#, r#"{.a key="a*b"} <strong>bold</strong>"#),
    ] {
        assert_eq!(
            paragraph_roundtrip_html(source, vec![]),
            format!("<p>{expected}</p>\n<p>Tail</p>\n"),
            "{source:?}"
        );
    }
}

#[test]
fn repeated_attribute_spans_remain_visible_before_inline_markup() {
    for (source, escaped) in [
        ("{.a} {.b} x_y _z_", r"\{\.a\} \{\.b\} x_y _z_"),
        ("{.a}{.b} x_y _z_", r"\{\.a\}\{\.b\} x_y _z_"),
        ("{.a}\u{a0}{.b} x_y _z_", "\\{\\.a\\}\u{a0}\\{\\.b\\} x_y _z_"),
    ] {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_paragraph(source, vec![], None, None);
        let output = render_djot(&b.build());
        assert_eq!(output, format!("{escaped}\n"));
        let visible = source.strip_suffix("_z_").unwrap();
        assert_eq!(
            jotdown::html::render_to_string(jotdown::Parser::new(&output)),
            format!("<p>{visible}<em>z</em></p>\n")
        );
    }
}

#[test]
fn ocr_block_openers_stay_in_paragraphs() {
    use crate::types::ocr_elements::OcrElementLevel;

    for (source, escaped) in [
        ("::: note", r"\:\:\: note"),
        ("# x", r"\# x"),
        ("- x", r"\- x"),
        ("| a | b |", r"\| a | b |"),
        ("[ref]: http://a.example", r"[ref]\: http://a.example"),
        ("> quote", r"\> quote"),
        ("---", r"\-\-\-"),
        ("```rust", r"\`\`\`rust"),
        ("1. x", r"1\. x"),
        ("[^1]: note", r"[\^1]\: note"),
        ("{.a}", r"\{\.a\}"),
    ] {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_paragraph(source, vec![], None, None);
        b.push_paragraph("Tail", vec![], None, None);
        let mut doc = b.build();
        doc.elements[0].kind = ElementKind::OcrText {
            level: OcrElementLevel::Line,
        };
        let output = render_djot(&doc);
        assert_eq!(output, format!("{escaped}\n\nTail\n"));
        assert_eq!(djot_paragraph_texts(&output), [source, "Tail"], "{output:?}");
    }
}

#[test]
fn block_openers_remain_literal_in_container_text() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_list(false);
    b.push_list_item("# x", false, vec![], None, None);
    b.end_list();
    let output = render_djot(&b.build());
    assert_eq!(output, "- \\# x\n");
    assert_eq!(
        jotdown::html::render_to_string(jotdown::Parser::new(&output)),
        "<ul>\n<li>\n# x\n</li>\n</ul>\n"
    );

    let mut b = InternalDocumentBuilder::new("test");
    b.push_definition_term("# term", None);
    b.push_definition_description("- description", None);
    assert_eq!(render_djot(&b.build()), "\\# term\n: \\- description\n");

    let mut b = InternalDocumentBuilder::new("test");
    let index = b.push_admonition("note", None, None);
    let mut doc = b.build();
    doc.elements[index as usize].text = "::: body".into();
    assert_eq!(render_djot(&doc), "::: note\n\\:\\:\\: body\n:::\n");
}

#[test]
fn image_ocr_block_openers_stay_literal_on_every_line() {
    for (mime, format) in [("text/plain", None), ("text/markdown", Some("plain"))] {
        let mut b = InternalDocumentBuilder::new("test");
        let image = crate::types::ExtractedImage {
            ocr_result: Some(Box::new(crate::types::ExtractedDocument {
                content: "# x\n\n- y".into(),
                mime_type: mime.into(),
                metadata: crate::types::Metadata {
                    output_format: format.map(str::to_owned),
                    ..Default::default()
                },
                ..Default::default()
            })),
            ..Default::default()
        };
        b.push_image(Some("Image"), image, None, None);
        let output = render_djot(&b.build());
        assert_eq!(output, "![Image]()\n\n\\# x\n\n\\- y\n", "{mime} {format:?}");
        assert_eq!(djot_paragraph_texts(&output), ["Image", "# x", "- y"]);
    }
}

#[test]
fn block_prefix_escapes_preserve_indentation_and_inline_text_exactly() {
    for (source, expected) in [
        (" {.a} _z_", r" \{\.a\} _z_"),
        (" [ref]: target", r" [ref]\: target"),
        ("[snake_case]: a_b", r"[snake_case]\: a_b"),
        ("[snake_case] and a_b", "[snake_case] and a_b"),
        ("[^snake_case]: note", r"[\^snake_case]\: note"),
        ("```rust_lang", r"\`\`\`rust_lang"),
        (":::note_class", r"\:\:\:note_class"),
        (r#"{.a key="a\\*b"} x"#, r#"\{\.a key\=\"a\\\*b\"\} x"#),
        ("\u{a0}^ caption", "\u{a0}\\^ caption"),
    ] {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_paragraph(source, vec![], None, None);
        assert_eq!(render_djot(&b.build()), format!("{expected}\n"), "{source:?}");
    }
}

#[test]
fn a_thematic_break_only_escapes_the_first_line() {
    assert_eq!(escape_block_prefix("---\nx_y _z_", false), "\\-\\-\\-\nx_y _z_");
}

#[test]
fn list_items_keep_their_inline_annotations() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_list(false);
    b.push_list_item(
        "bold",
        false,
        vec![TextAnnotation {
            start: 0,
            end: 4,
            kind: AnnotationKind::Bold,
        }],
        None,
        None,
    );
    b.end_list();
    let output = render_djot(&b.build());
    assert_eq!(output, "- *bold*\n");
    assert_eq!(
        jotdown::html::render_to_string(jotdown::Parser::new(&output)),
        "<ul>\n<li>\n<strong>bold</strong>\n</li>\n</ul>\n"
    );
}

#[test]
fn literal_rows_keep_straight_double_quotes() {
    let output = render_rows(&["Say \"hello\""]);
    assert_eq!(
        jotdown::html::render_to_string(jotdown::Parser::new(&output)),
        "<p>Say \"hello\"</p>\n"
    );
}

#[test]
fn literal_rows_keep_straight_single_quotes_and_apostrophes() {
    let output = render_rows(&["Read 'draft' and don't"]);
    assert_eq!(
        jotdown::html::render_to_string(jotdown::Parser::new(&output)),
        "<p>Read 'draft' and don't</p>\n"
    );
}

#[test]
fn literal_rows_keep_dot_runs_and_single_periods() {
    for text in ["Wait... page .... 3", "A..B and Dr. Smith", "é.....日本 .... 9"] {
        let output = render_rows(&[text]);
        assert_eq!(
            jotdown::html::render_to_string(jotdown::Parser::new(&output)),
            format!("<p>{text}</p>\n")
        );
    }
}

#[test]
fn a_leader_run_escapes_one_dot_per_three_of_the_run() {
    assert_eq!(
        render_rows(&["Introduction ........ 3"]),
        "Introduction ..\\...\\... 3\n"
    );
}

#[test]
fn a_three_dot_run_escapes_its_third_dot_only() {
    assert_eq!(render_rows(&["Wait... page"]), "Wait..\\. page\n");
}

#[test]
fn a_one_or_two_dot_run_stays_unescaped() {
    assert_eq!(render_rows(&["A..B and Dr. Smith"]), "A..B and Dr. Smith\n");
}

/// Each row names the guard in `escape_block_prefix` that decides it: deleting that guard alone
/// turns its row red. `...x` stays covered by either the rule or the row-start escape, and the
/// backslash of `\....` by either the backslash or the row-start escape. Every row is checked
/// before the test fails so one red row cannot hide the others.
#[test]
fn a_leader_run_of_any_length_round_trips_without_an_ellipsis_event() {
    let spaced: Vec<String> = (1..=12).map(|dots| format!("Start {} End", ".".repeat(dots))).collect();
    let mut rows: Vec<(&str, &str)> = spaced
        .iter()
        .map(|row| ("every-third-dot rule", row.as_str()))
        .collect();
    rows.extend([
        ("every-third-dot rule", "a...b"),
        ("every-third-dot rule", "(...)"),
        ("every-third-dot rule", "a....b"),
        ("row-start escape", "- Intro .... 3"),
        ("row-start escape", "1. Intro .... 3"),
        ("restart after an escape", "a......b"),
        ("backslash escape", "...\\..."),
        ("backslash escape", "..\\."),
        ("rule or row-start escape", "...x"),
        ("rule, then row-start or backslash escape", "\\...."),
    ]);
    let failed: Vec<String> = rows
        .iter()
        .filter_map(|(guard, row)| {
            let output = render_rows(&[row]);
            let ellipsis = jotdown::Parser::new(&output).any(|event| matches!(event, jotdown::Event::Ellipsis));
            let kept = djot_paragraph_texts(&output) == [*row];
            (ellipsis || !kept).then(|| format!("[{guard}] {row:?} -> {output:?}"))
        })
        .collect();
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

#[test]
fn literal_rows_keep_dash_runs_and_single_hyphens() {
    for text in ["A--B---C----D", "é--日本 and A-B"] {
        let output = render_rows(&[text]);
        assert_eq!(
            jotdown::html::render_to_string(jotdown::Parser::new(&output)),
            format!("<p>{text}</p>\n")
        );
    }
}

#[test]
fn literal_rows_pin_smart_punctuation_escapes_exactly() {
    assert_eq!(
        render_rows(&["Say \"hello\" and 'draft'... -- next"]),
        concat!(r#"Say \"hello\" and \'draft\'..\. \-\- next"#, "\n")
    );
}

#[test]
fn ordinary_paragraphs_keep_smart_punctuation() {
    assert_eq!(
        paragraph_roundtrip_html("Say \"hello\" and 'draft'... -- next", vec![]),
        "<p>Say “hello” and ‘draft’… – next</p>\n<p>Tail</p>\n"
    );
}

#[test]
fn paragraph_and_ocr_line_breaks_cannot_open_a_new_block() {
    use crate::types::ocr_elements::OcrElementLevel;

    for kind in [
        ElementKind::Paragraph,
        ElementKind::OcrText {
            level: OcrElementLevel::Line,
        },
    ] {
        for (source, html) in [
            ("x\n# y", "<p>x # y</p>\n"),
            ("x\n- y", "<p>x - y</p>\n"),
            ("x\n\n# y", "<p>x # y</p>\n"),
            ("x\n\n- y", "<p>x - y</p>\n"),
        ] {
            let mut b = InternalDocumentBuilder::new("test");
            b.push_paragraph(source, vec![], None, None);
            let mut doc = b.build();
            doc.elements[0].kind = kind;
            let output = render_djot(&doc);
            assert_eq!(
                jotdown::html::render_to_string(jotdown::Parser::new(&output)),
                html,
                "{output:?}"
            );
        }
    }
}

#[test]
fn image_ocr_preserves_declared_markup() {
    for (mime, format) in [
        ("text/markdown", None),
        ("text/djot", None),
        ("text/x-djot", None),
        ("image/png", Some("markdown")),
        ("image/png", Some("djot")),
    ] {
        let mut b = InternalDocumentBuilder::new("test");
        let image = crate::types::ExtractedImage {
            ocr_result: Some(Box::new(crate::types::ExtractedDocument {
                content: "# OCR\n\n*bold*".into(),
                mime_type: mime.into(),
                metadata: crate::types::Metadata {
                    output_format: format.map(str::to_owned),
                    ..Default::default()
                },
                ..Default::default()
            })),
            ..Default::default()
        };
        b.push_image(Some("Image"), image, None, None);
        let output = render_djot(&b.build());
        assert_eq!(output, "![Image]()\n\n# OCR\n\n*bold*\n", "{mime} {format:?}");
        let html = jotdown::html::render_to_string(jotdown::Parser::new(&output));
        assert!(html.contains(">OCR</h1>"), "{html}");
        assert!(html.contains("<p><strong>bold</strong></p>"), "{html}");
    }
}

#[test]
fn footnotes_keep_inline_markup_and_smart_punctuation() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_paragraph("See note", vec![], None, None);
    b.push_footnote_ref("1", "fn1", None);
    let note = b.push_footnote_definition("*bold* ... --", "fn1", None);
    b.set_layer(note, ContentLayer::Footnote);
    let output = render_djot(&b.build());
    let html = jotdown::html::render_to_string(jotdown::Parser::new(&output));
    assert!(html.contains("<strong>bold</strong> … –"), "{html}");
}

fn heading_texts(output: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut current: Option<String> = None;
    for event in jotdown::Parser::new(output) {
        match event {
            jotdown::Event::Start(jotdown::Container::Heading { .. }, _) => current = Some(String::new()),
            jotdown::Event::End(jotdown::Container::Heading { .. }) => found.extend(current.take()),
            jotdown::Event::Str(value) => {
                if let Some(text) = current.as_mut() {
                    text.push_str(&value);
                }
            }
            _ => {}
        }
    }
    found
}

#[test]
fn test_render_djot_headings_titles_and_slide_titles_keep_block_start_text_unescaped() {
    let mut failures = Vec::new();
    for text in ["1. Introduction", "A. Heading", "- x", "# x", "> x", "1) x", "+ x"] {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_title(text, None, None);
        b.push_heading(2, text, None, None);
        b.push_slide(1, Some(text), None);
        let out = render_djot(&b.build());
        if out.contains('\\') {
            failures.push(format!("escape in heading text {text:?}: {out}"));
        }
        if heading_texts(&out) != [text, text, text] {
            failures.push(format!("round trip of {text:?}: {out}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn test_render_djot_headings_titles_and_slide_titles_keep_a_leading_brace_as_text() {
    let mut failures = Vec::new();
    for text in ["{.x} Intro", "{#id} Intro", "{=fmt} Intro", "{ Intro"] {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_title(text, None, None);
        b.push_heading(2, text, None, None);
        b.push_slide(1, Some(text), None);
        let out = render_djot(&b.build());
        if heading_texts(&out) != [text, text, text] {
            failures.push(format!("round trip of {text:?}: {out}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn test_render_djot_paragraph_still_escapes_block_start_text() {
    for (text, escaped) in [("1. Introduction", "1\\. Introduction"), ("# x", "\\# x")] {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_paragraph(text, vec![], None, None);
        let out = render_djot(&b.build());
        assert_eq!(out, format!("{escaped}\n"));
    }
}

#[test]
fn test_render_djot_heading_keeps_an_annotation_that_starts_with_a_brace() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_heading(2, "{x} tail", None, None);
    let mut doc = b.build();
    for element in doc.elements.iter_mut() {
        if matches!(element.kind, ElementKind::Heading { .. }) {
            element.annotations = vec![TextAnnotation {
                start: 0,
                end: 3,
                kind: AnnotationKind::Strikethrough,
            }];
        }
    }
    assert_eq!(render_djot(&doc), "## {-{x}-} tail\n");
}

#[test]
fn test_render_djot_heading_keeps_brace_text_after_whitespace_or_a_second_attribute_group() {
    let mut failures = Vec::new();
    for text in [
        " {.x} Intro",
        "\t{.x} Intro",
        "\u{1}{.x} Intro",
        "  {#id} Intro",
        "\u{c}{#id} Intro",
        "{.a} {.b} z",
        "{.x}{#y} z",
    ] {
        let expected: String = text.chars().filter(|c| !c.is_control() || *c == '\t').collect();
        let mut b = InternalDocumentBuilder::new("test");
        b.push_title(text, None, None);
        b.push_heading(2, text, None, None);
        b.push_slide(1, Some(text), None);
        let out = render_djot(&b.build());
        let texts: Vec<String> = heading_texts(&out).iter().map(|t| t.trim().to_string()).collect();
        let want = expected.trim().to_string();
        if texts != [want.clone(), want.clone(), want] {
            failures.push(format!("round trip of {text:?}: {out:?} gave {texts:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn test_render_djot_heading_keeps_brace_text_under_an_annotation_that_writes_no_marker() {
    let kinds = [
        AnnotationKind::Color { value: "red".into() },
        AnnotationKind::FontSize { value: "12pt".into() },
        AnnotationKind::Custom {
            name: "style".into(),
            value: None,
        },
    ];
    for kind in kinds {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_heading(2, "{.x} tail", None, None);
        let mut doc = b.build();
        for element in doc.elements.iter_mut() {
            if matches!(element.kind, ElementKind::Heading { .. }) {
                element.annotations = vec![TextAnnotation {
                    start: 0,
                    end: 4,
                    kind: kind.clone(),
                }];
            }
        }
        let out = render_djot(&doc);
        assert_eq!(heading_texts(&out), ["{.x} tail"], "{kind:?}: {out:?}");
    }
}

#[test]
fn test_render_djot_heading_keeps_plain_text_that_looks_like_an_annotation_marker() {
    for text in ["{=x=} y", "{-x-} y"] {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_heading(2, text, None, None);
        let out = render_djot(&b.build());
        assert_eq!(heading_texts(&out), [text], "{out:?}");
    }
}

#[test]
fn test_render_djot_heading_escapes_a_brace_when_a_marker_annotation_writes_nothing() {
    for text in ["{.x} tail", "{=x=} y", "{-x-} y"] {
        for kind in [AnnotationKind::Strikethrough, AnnotationKind::Highlight] {
            let out = render_heading_kinds(text, &[TextAnnotation { start: 0, end: 0, kind }]);
            assert_eq!(count_marks(&out), 0, "{text:?}: {out:?}");
            assert_eq!(heading_texts(&out), [text, text, text], "{text:?}: {out:?}");
        }
    }
}

fn render_heading_kinds(text: &str, annotations: &[TextAnnotation]) -> String {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_title(text, None, None);
    b.push_heading(2, text, None, None);
    b.push_slide(1, Some(text), None);
    let mut doc = b.build();
    for element in doc.elements.iter_mut() {
        element.annotations = annotations.to_vec();
    }
    render_djot(&doc)
}

fn count_marks(output: &str) -> usize {
    jotdown::Parser::new(output)
        .filter(|event| {
            matches!(
                event,
                jotdown::Event::Start(jotdown::Container::Delete | jotdown::Container::Mark, _)
            )
        })
        .count()
}

#[test]
fn test_render_djot_heading_keeps_a_mark_after_leading_whitespace_or_a_control_character() {
    let mut failures = Vec::new();
    let cases = [
        (" x tail", 1, 2),
        ("  x tail", 2, 3),
        ("\tx tail", 1, 2),
        ("\u{1}x tail", 1, 2),
        (" {x} tail", 1, 4),
        (" 1. Intro", 1, 3),
    ];
    for (text, start, end) in cases {
        for kind in [AnnotationKind::Strikethrough, AnnotationKind::Highlight] {
            let out = render_heading_kinds(text, &[TextAnnotation { start, end, kind }]);
            if count_marks(&out) != 3 {
                failures.push(format!("mark lost in {text:?} at {start}..{end}: {out:?}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn test_render_djot_heading_keeps_a_mark_after_leading_whitespace_beside_inline_math() {
    for kind in [AnnotationKind::Strikethrough, AnnotationKind::Highlight] {
        let annotations = [
            TextAnnotation { start: 1, end: 2, kind },
            TextAnnotation {
                start: 3,
                end: 6,
                kind: AnnotationKind::math(false),
            },
        ];
        let out = render_heading_kinds(" x $y$", &annotations);
        assert_eq!(count_marks(&out), 3, "{out:?}");
        assert!(out.contains("$`y`"), "{out:?}");
    }
}

#[test]
fn test_render_djot_heading_keeps_mark_text_under_an_annotation_that_is_not_a_mark() {
    let mut failures = Vec::new();
    for text in ["{=x=} y", "{-x-} y"] {
        let annotations = [
            (0, 5, AnnotationKind::Color { value: "red".into() }),
            (0, 5, AnnotationKind::FontSize { value: "12pt".into() }),
            (0, 0, AnnotationKind::Bold),
            (0, 0, AnnotationKind::Color { value: "red".into() }),
        ];
        for (start, end, kind) in annotations {
            let out = render_heading_kinds(text, &[TextAnnotation { start, end, kind }]);
            if count_marks(&out) != 0 || heading_texts(&out) != [text, text, text] {
                failures.push(format!("{text:?} at {start}..{end} read as markup: {out:?}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn test_render_djot_heading_keeps_mark_text_when_an_earlier_annotation_hides_the_mark() {
    let annotations = [
        TextAnnotation {
            start: 0,
            end: 6,
            kind: AnnotationKind::Color { value: "red".into() },
        },
        TextAnnotation {
            start: 1,
            end: 6,
            kind: AnnotationKind::Strikethrough,
        },
    ];
    let out = render_heading_kinds(" {-x-} y", &annotations);
    let texts: Vec<String> = heading_texts(&out).iter().map(|t| t.trim().to_string()).collect();
    assert_eq!(count_marks(&out), 0, "{out:?}");
    assert_eq!(texts, ["{-x-} y", "{-x-} y", "{-x-} y"], "{out:?}");
}

#[test]
fn should_drop_script_link_destinations_in_djot() {
    let mut b = InternalDocumentBuilder::new("test");
    let ann = vec![TextAnnotation {
        start: 0,
        end: 4,
        kind: AnnotationKind::Link {
            url: "JavaScript:alert(1)".to_string(),
            title: None,
        },
    }];
    b.push_paragraph("link text", ann, None, None);
    let out = render_djot(&b.build());
    assert_eq!(out, "link text\n");
}

#[test]
fn should_drop_script_image_sources_in_djot() {
    let mut doc = InternalDocument::new("html");
    doc.images.push(crate::types::ExtractedImage {
        source_path: Some("javascript:alert(1)".into()),
        description: Some("pic".into()),
        ..Default::default()
    });
    doc.push_element(crate::types::internal::InternalElement::text(
        ElementKind::Image { image_index: 0 },
        "",
        0,
    ));
    let out = render_djot(&doc);
    assert!(!out.contains("javascript"), "got: {out}");
    assert!(out.contains("![pic]()"), "got: {out}");
}

#[test]
fn should_write_recorded_pdf_table_cell_scripts_as_djot_markers_gh3505() {
    use crate::types::TableCellAnnotation;
    let mut builder = crate::types::internal_builder::InternalDocumentBuilder::new("pdf");
    let cells = vec![vec!["Value".to_string()], vec!["x2 and H2O".to_string()]];
    let element = builder.push_table_from_cells(&cells, Some(1), None);
    let scripts = vec![
        TableCellAnnotation {
            row: 1,
            col: 0,
            annotation: crate::types::builder::superscript(1, 2),
        },
        TableCellAnnotation {
            row: 1,
            col: 0,
            annotation: crate::types::builder::subscript(8, 9),
        },
    ];
    builder.set_cell_annotations(element, scripts);
    let djot = render_djot(&builder.build());
    assert!(djot.contains("| x^2^ and H~2~O |"), "{djot}");
}

#[test]
fn should_nest_coextensive_cell_scripts_and_keep_escapes_and_open_code_gh3505() {
    let cells = vec![vec!["x".to_string(), "\\*H2O `x~".to_string()]];
    let mut scripts = ahash::AHashMap::new();
    scripts.insert(
        (0, 0),
        vec![
            crate::types::builder::superscript(0, 1),
            crate::types::builder::subscript(0, 1),
        ],
    );
    scripts.insert((0, 1), vec![crate::types::builder::subscript(3, 4)]);
    let marked = cells_with_djot_scripts(&RenderSettings::default(), &cells, &scripts);
    assert_eq!(marked, [["~^x^~", "\\*H~2~O `x~"]]);
}

#[test]
fn should_not_keep_an_escape_across_an_inserted_script_marker_gh3505() {
    let cells = vec![vec!["\\*".to_string()]];
    let mut scripts = ahash::AHashMap::new();
    scripts.insert((0, 0), vec![crate::types::builder::superscript(0, 1)]);
    assert_eq!(
        cells_with_djot_scripts(&RenderSettings::default(), &cells, &scripts),
        [["^\\\\^*"]]
    );
}

fn heading_list_and(follow: impl FnOnce(&mut InternalDocumentBuilder)) -> String {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_heading(1, "Title", None, None);
    b.push_list(false);
    b.push_list_item("one", false, vec![], None, None);
    b.push_list_item("two", false, vec![], None, None);
    b.end_list();
    follow(&mut b);
    render_djot(&b.build())
}

#[test]
fn should_end_a_list_with_a_blank_line_before_a_table_gh3577() {
    let out = heading_list_and(|b| {
        b.push_table_from_cells(
            &[
                vec!["H".to_string(), "V".to_string()],
                vec!["a".to_string(), "1".to_string()],
            ],
            None,
            None,
        );
    });
    assert_eq!(out, "# Title\n\n- one\n- two\n\n| H | V |\n| --- | --- |\n| a | 1 |\n");
}

#[test]
fn should_end_a_list_with_a_blank_line_before_a_paragraph_gh3577() {
    let out = heading_list_and(|b| {
        b.push_paragraph("After.", vec![], None, None);
    });
    assert_eq!(out, "# Title\n\n- one\n- two\n\nAfter.\n");
}

#[test]
fn should_set_a_table_inside_an_open_list_apart_from_the_item_gh3577() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_list(false);
    b.push_list_item("before", false, vec![], None, None);
    b.push_table_from_cells(&[vec!["x".to_string()]], None, None);
    b.end_list();
    let out = render_djot(&b.build());
    assert_eq!(out, "- before\n\n| x |\n| --- |\n");
}

#[test]
fn should_end_a_list_in_a_blockquote_with_a_quoted_blank_line_gh3577() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_quote_start();
    b.push_list(false);
    b.push_list_item("one", false, vec![], None, None);
    b.end_list();
    b.push_paragraph("After.", vec![], None, None);
    b.push_quote_end();
    let out = render_djot(&b.build());
    assert_eq!(out, "> - one\n> \n> After.\n>\n");
}

#[test]
fn should_end_only_the_outermost_list_with_a_blank_line_gh3577() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_list(false);
    b.push_list_item("Outer", false, vec![], None, None);
    b.push_list(false);
    b.push_list_item("Inner", false, vec![], None, None);
    b.end_list();
    b.push_list_item("Next", false, vec![], None, None);
    b.end_list();
    b.push_paragraph("After.", vec![], None, None);
    let out = render_djot(&b.build());
    // How the sublist itself is set off from `Outer` is not part of this contract.
    assert!(out.contains("  - Inner\n- Next\n\nAfter.\n"), "got: {out}");
}

#[test]
fn a_backslash_in_a_source_label_is_escaped() {
    assert_eq!(escape_djot_label(r"a\b"), r"a\\b");
}

#[test]
fn code_fence_is_longer_than_any_backtick_run_in_the_code() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_code("a\n```\nb", Some("rust `x`"), None, None);
    assert_eq!(render_djot(&b.build()), "````rustx\na\n```\nb\n````\n");
}

#[test]
fn code_language_with_a_leading_equals_sign_stays_a_code_block() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_code("<b>x</b>", Some("=html"), None, None);
    assert_eq!(render_djot(&b.build()), "```html\n<b>x</b>\n```\n");
}

#[test]
fn formula_fence_is_longer_than_a_dollar_run_in_the_formula() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_formula("a\n$$\nb", None, None);
    assert_eq!(render_djot(&b.build()), "$$$\na\n$$\nb\n$$$\n");
}

#[test]
fn code_annotation_holding_a_backtick_takes_a_longer_delimiter() {
    let span = render_djot_span(&Spelling::new(&RenderSettings::default()), "a`b", &AnnotationKind::Code);
    assert_eq!(span, "``a`b``");
}

#[test]
fn link_destination_and_title_stay_inside_their_parentheses() {
    let link = |url: &str, title: Option<&str>| {
        let kind = AnnotationKind::Link {
            url: url.to_string(),
            title: title.map(str::to_string),
        };
        render_djot_span(&Spelling::new(&RenderSettings::default()), "x", &kind)
    };
    assert_eq!(link("https://e.test/a_(b)", None), "[x](https://e.test/a_(b))");
    assert_eq!(link("https://e.test/a)b", None), "[x](https://e.test/a%29b)");
    assert_eq!(
        link("https://e.test/", Some("say \"hi\")\nnow")),
        "[x](https://e.test/ \"say \\\"hi\\\"\\) now\")"
    );
}

#[test]
fn image_alt_text_is_written_as_literal_text() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_element(InternalElement::text(
        ElementKind::Image { image_index: 0 },
        "a](b)\n\n# c",
        0,
    ));
    assert_eq!(render_djot(&b.build()).trim(), "![a\\](b) # c]()");
}

#[test]
fn metadata_entries_and_admonition_titles_are_written_as_literal_text() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_metadata_block(&[("k]".to_string(), "`<v>`{=html}".to_string())], None);
    let admonition = b.push_admonition("warning other", Some("T\n:::"), None);
    b.set_owned_text(admonition, String::new());
    assert_eq!(
        render_djot(&b.build()),
        "*k\\]*: \\`\\<v>\\`\\{=html\\}\n\n::: warning\n**T :::**\n\n:::\n"
    );
}

#[test]
fn an_alert_body_stays_inside_its_div() {
    let mut b = InternalDocumentBuilder::new("markdown");
    let alert = b.push_admonition("warning", None, None);
    b.push_paragraph("Do not power off.", vec![], None, None);
    b.close_admonition_blocks(alert);
    b.push_paragraph("After.", vec![], None, None);

    assert_eq!(
        render_djot(&b.build()),
        "::: warning\nDo not power off.\n:::\n\nAfter.\n"
    );
}

#[test]
fn annotation_author_and_text_stay_on_their_bullet() {
    let annotation = crate::types::annotations::PdfAnnotation {
        annotation_type: crate::types::annotations::PdfAnnotationType::Text,
        content: Some("one\n\n# two [x]".to_string()),
        page_number: 1,
        bounding_box: None,
        author: Some("A\n<b>".to_string()),
        modified: None,
        marked_text: None,
        color: None,
        subject: None,
        quad_points: None,
        vertices: None,
        ink_list: None,
        measure: None,
    };
    assert_eq!(
        render_annotations_djot(&[annotation]),
        "## Annotations\n\n- _Text_ (page 1) by A \\<b>: one # two \\[x\\]\n\n"
    );
}

#[test]
fn list_item_source_labels_are_written_as_literal_text() {
    for ordered in [false, true] {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_list(ordered);
        let item = b.push_list_item("Item", ordered, vec![], None, None);
        b.set_list_item_source_label(item, "[^*a*]{x}");
        b.end_list();
        assert_eq!(
            render_djot(&b.build()).trim(),
            r"- \[\^\*a\*\]\{x\} Item",
            "ordered: {ordered}"
        );
    }
}

#[test]
fn citation_and_comment_keys_are_written_as_literal_text() {
    let mut citation = InternalDocumentBuilder::new("test");
    citation.push_citation("x", "a]b", None);
    assert_eq!(render_djot(&citation.build()), "[^a\\]b]: x\n");

    let mut comment = InternalDocumentBuilder::new("test");
    comment.push_comment_definition("x", "a]b", None);
    assert_eq!(render_djot(&comment.build()), "[^a\\]b]: x\n");
}

#[test]
fn image_source_path_stays_inside_its_parentheses() {
    let mut b = InternalDocumentBuilder::new("test");
    let image = crate::types::ExtractedImage {
        source_path: Some("https://e.test/a)b".to_string()),
        ..Default::default()
    };
    b.push_image(Some("d"), image, None, None);
    assert_eq!(render_djot(&b.build()).trim(), "![d](https://e.test/a%29b)");
}

#[test]
fn plain_text_forms_no_raw_span_unsafe_link_or_attribute() {
    for (source, expected) in [
        ("see `<b>x</b>`{=html} here", "see `<b>x</b>`\\{=html} here"),
        ("[a](javascript:b)", "[a\\](javascript:b)"),
        ("go <javascript:b> now", "go \\<javascript:b> now"),
        ("word{data-a=\"b\"}", "word\\{data-a=\"b\"}"),
    ] {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_paragraph(source, vec![], None, None);
        b.push_heading(2, source, None, None);
        b.push_citation(source, "c", None);
        let output = render_djot(&b.build());
        assert_eq!(output, format!("{expected}\n\n## {expected}\n\n[^c]: {expected}\n"));
    }
}

#[test]
fn an_attribute_key_that_starts_like_a_mark_is_escaped() {
    assert_eq!(
        inert::keep_inert("{_a=\"b\"}\ntext", inert::BLOCKS),
        "\\{_a=\"b\"}\ntext"
    );
}

#[test]
fn a_table_cell_forms_no_unsafe_link() {
    let mut b = InternalDocumentBuilder::new("test");
    b.push_table_from_cells(&[vec!["[a](\n\njavascript:b)".to_string()]], None, None);
    assert_eq!(render_djot(&b.build()), "| [a\\](  javascript:b) |\n| --- |\n");
}

#[test]
fn a_safe_link_and_plain_braces_keep_their_bytes() {
    let source = "[a](https://example.com) {plain} <https://example.com> x < y";
    let mut b = InternalDocumentBuilder::new("test");
    b.push_paragraph(source, vec![], None, None);
    assert_eq!(render_djot(&b.build()), format!("{source}\n"));
}

#[test]
fn a_nested_alert_closes_inside_the_longer_fence_of_its_parent() {
    let mut b = InternalDocumentBuilder::new("markdown");
    let outer = b.push_admonition("note", None, None);
    b.push_paragraph("Outer.", vec![], None, None);
    let inner = b.push_admonition("warning", None, None);
    b.push_paragraph("Inner.", vec![], None, None);
    b.close_admonition_blocks(inner);
    b.close_admonition_blocks(outer);

    assert_eq!(
        render_djot(&b.build()),
        ":::: note\nOuter.\n\n::: warning\nInner.\n:::\n::::\n"
    );
}

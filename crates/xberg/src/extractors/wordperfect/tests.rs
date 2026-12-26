use super::*;

pub(super) fn build_document(doc: &WpdDocument) -> InternalDocument {
    build_wordperfect_internal_document(doc, SecurityBudget::from_config(&ExtractionConfig::default()))
        .expect("document within the default limits")
}

#[test]
fn test_wordperfect_extractor_plugin_interface() {
    let extractor = WordPerfectExtractor::new();
    assert_eq!(extractor.name(), "wordperfect-extractor");
    assert_eq!(extractor.version(), env!("CARGO_PKG_VERSION"));
    assert_eq!(extractor.priority(), 50);
    assert_eq!(extractor.supported_mime_types(), &["application/vnd.wordperfect"]);
}

#[test]
fn test_wordperfect_extractor_initialize_shutdown() {
    let extractor = WordPerfectExtractor::new();
    assert!(extractor.initialize().is_ok());
    assert!(extractor.shutdown().is_ok());
}

#[test]
fn test_wordperfect_extractor_default() {
    let extractor = WordPerfectExtractor;
    assert_eq!(extractor.name(), "wordperfect-extractor");
}

#[test]
fn test_build_document_simple_paragraph_with_bold() {
    let doc = WpdDocument {
        events: vec![
            WpdEvent::BoldStart,
            WpdEvent::Text("Hello".to_string()),
            WpdEvent::BoldEnd,
            WpdEvent::Space,
            WpdEvent::Text("world".to_string()),
            WpdEvent::ParagraphEnd,
        ],
        metadata: WpdMetadata::default(),
    };

    let internal_doc = build_document(&doc);
    assert_eq!(internal_doc.elements.len(), 1);
    let elem = &internal_doc.elements[0];
    assert_eq!(elem.text, "Hello world");
    assert_eq!(elem.kind, crate::types::internal::ElementKind::Paragraph);
    assert_eq!(elem.annotations.len(), 1);
    assert_eq!(elem.annotations[0].kind, AnnotationKind::Bold);
    assert_eq!(elem.annotations[0].start, 0);
    assert_eq!(elem.annotations[0].end, 5);
}

#[test]
fn test_build_document_heading() {
    let doc = WpdDocument {
        events: vec![
            WpdEvent::HeadingStart { level: 2 },
            WpdEvent::Text("Title".to_string()),
            WpdEvent::ParagraphEnd,
        ],
        metadata: WpdMetadata::default(),
    };

    let internal_doc = build_document(&doc);
    assert_eq!(internal_doc.elements.len(), 1);
    assert_eq!(
        internal_doc.elements[0].kind,
        crate::types::internal::ElementKind::Heading { level: 2 }
    );
    assert_eq!(internal_doc.elements[0].text, "Title");
}

#[test]
fn test_build_document_list() {
    let doc = WpdDocument {
        events: vec![
            WpdEvent::ListItemStart {
                ordered: true,
                level: 1,
                counter: 1,
            },
            WpdEvent::Text("First".to_string()),
            WpdEvent::ParagraphEnd,
            WpdEvent::ListItemEnd,
            WpdEvent::ListItemStart {
                ordered: true,
                level: 1,
                counter: 2,
            },
            WpdEvent::Text("Second".to_string()),
            WpdEvent::ParagraphEnd,
            WpdEvent::ListItemEnd,
        ],
        metadata: WpdMetadata::default(),
    };

    let internal_doc = build_document(&doc);
    use crate::types::internal::ElementKind;
    assert_eq!(internal_doc.elements[0].kind, ElementKind::ListStart { ordered: true });
    assert_eq!(internal_doc.elements[1].kind, ElementKind::ListItem { ordered: true });
    assert_eq!(internal_doc.elements[1].text, "First");
    assert_eq!(internal_doc.elements[2].kind, ElementKind::ListItem { ordered: true });
    assert_eq!(internal_doc.elements[2].text, "Second");
    assert_eq!(internal_doc.elements[3].kind, ElementKind::ListEnd);
}

#[test]
fn test_build_document_table() {
    let doc = WpdDocument {
        events: vec![
            WpdEvent::TableStart,
            WpdEvent::RowStart { header: true },
            WpdEvent::CellStart {
                column: 0,
                col_span: 1,
                row_span: 1,
            },
            WpdEvent::Text("A".to_string()),
            WpdEvent::CellEnd,
            WpdEvent::CellStart {
                column: 1,
                col_span: 1,
                row_span: 1,
            },
            WpdEvent::Text("B".to_string()),
            WpdEvent::CellEnd,
            WpdEvent::RowEnd,
            WpdEvent::RowStart { header: false },
            WpdEvent::CellStart {
                column: 0,
                col_span: 1,
                row_span: 1,
            },
            WpdEvent::Text("1".to_string()),
            WpdEvent::CellEnd,
            WpdEvent::CellStart {
                column: 1,
                col_span: 1,
                row_span: 1,
            },
            WpdEvent::Text("2".to_string()),
            WpdEvent::CellEnd,
            WpdEvent::RowEnd,
            WpdEvent::TableEnd,
        ],
        metadata: WpdMetadata::default(),
    };

    let internal_doc = build_document(&doc);
    use crate::types::internal::ElementKind;
    assert_eq!(internal_doc.elements.len(), 1);
    assert!(matches!(internal_doc.elements[0].kind, ElementKind::Table { .. }));
    assert_eq!(internal_doc.tables.len(), 1);
    assert_eq!(
        internal_doc.tables[0].cells,
        vec![
            vec!["A".to_string(), "B".to_string()],
            vec!["1".to_string(), "2".to_string()],
        ]
    );
    let attrs = internal_doc.elements[0].attributes.as_ref().unwrap();
    assert_eq!(attrs.get("header_rows").unwrap(), "0");
}

#[test]
fn test_build_document_footnote() {
    let doc = WpdDocument {
        events: vec![
            WpdEvent::Text("See".to_string()),
            WpdEvent::NoteStart { endnote: false },
            WpdEvent::Text("A footnote body.".to_string()),
            WpdEvent::NoteEnd,
            WpdEvent::Text("here.".to_string()),
            WpdEvent::ParagraphEnd,
        ],
        metadata: WpdMetadata::default(),
    };

    let internal_doc = build_document(&doc);
    use crate::types::internal::ElementKind;

    let ref_elem = internal_doc
        .elements
        .iter()
        .find(|e| e.kind == ElementKind::FootnoteRef)
        .expect("expected a FootnoteRef element");
    assert_eq!(ref_elem.anchor.as_deref(), Some("fn1"));

    let def_elem = internal_doc
        .elements
        .iter()
        .find(|e| e.kind == ElementKind::FootnoteDefinition)
        .expect("expected a FootnoteDefinition element");
    assert_eq!(def_elem.text, "A footnote body.");
    assert_eq!(def_elem.anchor.as_deref(), Some("fn1"));

    let trailing = internal_doc
        .elements
        .iter()
        .find(|e| e.kind == ElementKind::Paragraph && e.text == "here.");
    assert!(trailing.is_some(), "text after NoteEnd should form its own paragraph");
}

const NOTE_BODY: &str = "The determination coefficient R2 equals 0.87; café.";

fn document_with_note(endnote: bool) -> InternalDocument {
    build_document(&WpdDocument {
        events: vec![
            WpdEvent::Text("Before the note.".to_string()),
            WpdEvent::NoteStart { endnote },
            WpdEvent::Text(NOTE_BODY.to_string()),
            WpdEvent::NoteEnd,
            WpdEvent::Text("After the note.".to_string()),
            WpdEvent::ParagraphEnd,
        ],
        metadata: WpdMetadata::default(),
    })
}

fn assert_note_body_is_rendered_once(content: &str) {
    assert_eq!(
        content.matches(NOTE_BODY).count(),
        1,
        "the complete note body must occur exactly once: {content:?}"
    );
    assert_eq!(content.matches("Before the note.").count(), 1);
    assert_eq!(content.matches("After the note.").count(), 1);
}

fn assert_note_survives_final_rendering(output_format: crate::core::config::OutputFormat, endnote: bool) {
    let plain = matches!(output_format, crate::core::config::OutputFormat::Plain);
    let result = crate::extraction::derive::derive_extraction_result(document_with_note(endnote), false, output_format);
    let content = if plain {
        &result.content
    } else {
        result
            .formatted_content
            .as_deref()
            .expect("requested format must render")
    };
    assert_note_body_is_rendered_once(content);
}

#[test]
fn should_render_wordperfect_footnote_body_in_plain() {
    assert_note_survives_final_rendering(crate::core::config::OutputFormat::Plain, false);
}

#[test]
fn should_render_wordperfect_endnote_body_in_plain() {
    assert_note_survives_final_rendering(crate::core::config::OutputFormat::Plain, true);
}

#[test]
fn should_render_wordperfect_note_bodies_in_markdown() {
    for endnote in [false, true] {
        assert_note_survives_final_rendering(crate::core::config::OutputFormat::Markdown, endnote);
    }
}

#[test]
fn should_render_wordperfect_note_bodies_in_html() {
    for endnote in [false, true] {
        assert_note_survives_final_rendering(crate::core::config::OutputFormat::Html, endnote);
    }
}

#[test]
fn should_render_wordperfect_note_bodies_in_djot() {
    for endnote in [false, true] {
        assert_note_survives_final_rendering(crate::core::config::OutputFormat::Djot, endnote);
    }
}

#[test]
#[should_panic(expected = "the complete note body must occur exactly once")]
fn should_reject_final_plain_output_with_a_missing_note_body() {
    let mut document = document_with_note(false);
    document
        .elements
        .retain(|element| element.kind != crate::types::internal::ElementKind::FootnoteDefinition);
    let result =
        crate::extraction::derive::derive_extraction_result(document, false, crate::core::config::OutputFormat::Plain);
    assert_note_body_is_rendered_once(&result.content);
}

#[test]
fn test_build_document_header_and_footer_are_bracketed() {
    let doc = WpdDocument {
        events: vec![
            WpdEvent::HeaderStart,
            WpdEvent::Text("Running Header".to_string()),
            WpdEvent::HeaderEnd,
            WpdEvent::Text("Body text.".to_string()),
            WpdEvent::ParagraphEnd,
            WpdEvent::FooterStart,
            WpdEvent::Text("Running Footer".to_string()),
            WpdEvent::FooterEnd,
        ],
        metadata: WpdMetadata::default(),
    };

    let internal_doc = build_document(&doc);

    let header = internal_doc
        .elements
        .iter()
        .find(|e| e.text == "Running Header")
        .unwrap();
    assert_eq!(header.layer, ContentLayer::Header);

    let footer = internal_doc
        .elements
        .iter()
        .find(|e| e.text == "Running Footer")
        .unwrap();
    assert_eq!(footer.layer, ContentLayer::Footer);

    let body = internal_doc.elements.iter().find(|e| e.text == "Body text.").unwrap();
    assert_eq!(body.layer, ContentLayer::Body);
}

#[test]
fn test_build_document_aside_tagged_and_kept_separate() {
    let doc = WpdDocument {
        events: vec![
            WpdEvent::Text("Main text.".to_string()),
            WpdEvent::AsideStart {
                kind: "comment".to_string(),
            },
            WpdEvent::Text("A reviewer comment.".to_string()),
            WpdEvent::AsideEnd,
            WpdEvent::ParagraphEnd,
        ],
        metadata: WpdMetadata::default(),
    };

    let internal_doc = build_document(&doc);

    let aside = internal_doc
        .elements
        .iter()
        .find(|e| e.text == "A reviewer comment.")
        .expect("aside body pushed as its own element");
    assert_eq!(aside.attributes.as_ref().unwrap().get("aside_kind").unwrap(), "comment");

    let main = internal_doc
        .elements
        .iter()
        .find(|e| e.text == "Main text.")
        .expect("main text not spliced with aside content");
    assert_ne!(main.text, "Main text.A reviewer comment.");
}

#[test]
fn test_build_document_metadata() {
    let doc = WpdDocument {
        events: vec![],
        metadata: WpdMetadata {
            title: Some("My Doc".to_string()),
            author: Some("Jane Doe".to_string()),
            subject: Some("A subject".to_string()),
            keywords: Some("k1, k2".to_string()),
            raw: vec![],
        },
    };

    let internal_doc = build_document(&doc);
    assert_eq!(internal_doc.metadata.title.as_deref(), Some("My Doc"));
    assert_eq!(internal_doc.metadata.authors, Some(vec!["Jane Doe".to_string()]));
    assert_eq!(internal_doc.metadata.subject.as_deref(), Some("A subject"));
    assert_eq!(internal_doc.metadata.keywords, Some(vec!["k1, k2".to_string()]));
}

#[test]
fn test_formatting_spanning_a_footnote_anchor_is_preserved() {
    // Regression: a bold run bracketing a footnote anchor must stay bold on
    // both the pre-anchor and post-anchor text (the note flush must not drop
    // the still-open span).
    let doc = WpdDocument {
        events: vec![
            WpdEvent::BoldStart,
            WpdEvent::Text("before".to_string()),
            WpdEvent::NoteStart { endnote: false },
            WpdEvent::Text("note body".to_string()),
            WpdEvent::NoteEnd,
            WpdEvent::Text("after".to_string()),
            WpdEvent::BoldEnd,
            WpdEvent::ParagraphEnd,
        ],
        metadata: WpdMetadata::default(),
    };

    let internal_doc = build_document(&doc);
    let before = internal_doc
        .elements
        .iter()
        .find(|e| e.text == "before")
        .expect("pre-anchor paragraph");
    assert_eq!(before.annotations.len(), 1);
    assert_eq!(before.annotations[0].kind, AnnotationKind::Bold);
    assert_eq!((before.annotations[0].start, before.annotations[0].end), (0, 6));

    let after = internal_doc
        .elements
        .iter()
        .find(|e| e.text == "after")
        .expect("post-anchor paragraph");
    assert_eq!(after.annotations.len(), 1, "formatting must continue after the note");
    assert_eq!(after.annotations[0].kind, AnnotationKind::Bold);
    assert_eq!((after.annotations[0].start, after.annotations[0].end), (0, 5));
}

#[test]
fn test_table_cell_inline_formatting_rendered_as_markdown() {
    // Regression: bold/italic/link inside a cell were dropped entirely.
    let doc = WpdDocument {
        events: vec![
            WpdEvent::TableStart,
            WpdEvent::RowStart { header: false },
            WpdEvent::CellStart {
                column: 0,
                col_span: 1,
                row_span: 1,
            },
            WpdEvent::BoldStart,
            WpdEvent::Text("Hi".to_string()),
            WpdEvent::BoldEnd,
            WpdEvent::CellEnd,
            WpdEvent::RowEnd,
            WpdEvent::TableEnd,
        ],
        metadata: WpdMetadata::default(),
    };

    let internal_doc = build_document(&doc);
    assert_eq!(internal_doc.tables.len(), 1);
    assert_eq!(internal_doc.tables[0].cells, vec![vec!["**Hi**".to_string()]]);
}

#[test]
fn test_whitespace_list_item_does_not_leak_into_next_element() {
    // Regression: a whitespace-only list item carrying a closed annotation
    // must not leave stale text/annotation on `main` that leaks forward.
    let doc = WpdDocument {
        events: vec![
            WpdEvent::ListItemStart {
                ordered: true,
                level: 1,
                counter: 1,
            },
            WpdEvent::BoldStart,
            WpdEvent::Text(" ".to_string()),
            WpdEvent::BoldEnd,
            WpdEvent::ListItemEnd,
            WpdEvent::Text("Hello".to_string()),
            WpdEvent::ParagraphEnd,
        ],
        metadata: WpdMetadata::default(),
    };

    let internal_doc = build_document(&doc);
    let hello = internal_doc
        .elements
        .iter()
        .find(|e| e.text.trim() == "Hello")
        .expect("Hello element");
    assert_eq!(hello.text, "Hello", "leading whitespace must not leak in");
    assert!(hello.annotations.is_empty(), "stray annotation must not leak in");
}

#[test]
fn test_nested_table_does_not_destroy_outer_table() {
    // Regression: an inner table nested in a cell clobbered the outer
    // TableBuilder; the outer table must survive and the inner text folds
    // into the enclosing cell.
    let doc = WpdDocument {
        events: vec![
            WpdEvent::TableStart,
            WpdEvent::RowStart { header: false },
            WpdEvent::CellStart {
                column: 0,
                col_span: 1,
                row_span: 1,
            },
            WpdEvent::Text("outer".to_string()),
            WpdEvent::TableStart,
            WpdEvent::RowStart { header: false },
            WpdEvent::CellStart {
                column: 0,
                col_span: 1,
                row_span: 1,
            },
            WpdEvent::Text("inner".to_string()),
            WpdEvent::CellEnd,
            WpdEvent::RowEnd,
            WpdEvent::TableEnd,
            WpdEvent::CellEnd,
            WpdEvent::RowEnd,
            WpdEvent::TableEnd,
        ],
        metadata: WpdMetadata::default(),
    };

    let internal_doc = build_document(&doc);
    assert_eq!(internal_doc.tables.len(), 1, "outer table must not be lost");
    assert!(internal_doc.tables[0].cells[0][0].contains("outer"));
}

#[test]
fn test_footnote_inside_table_cell_does_not_reorder_before_table() {
    // Regression: a note anchored in a cell pushed a standalone FootnoteRef
    // ahead of the deferred Table element. It must fold inline instead.
    use crate::types::internal::ElementKind;
    let doc = WpdDocument {
        events: vec![
            WpdEvent::TableStart,
            WpdEvent::RowStart { header: false },
            WpdEvent::CellStart {
                column: 0,
                col_span: 1,
                row_span: 1,
            },
            WpdEvent::Text("cell".to_string()),
            WpdEvent::NoteStart { endnote: false },
            WpdEvent::Text("note".to_string()),
            WpdEvent::NoteEnd,
            WpdEvent::CellEnd,
            WpdEvent::RowEnd,
            WpdEvent::TableEnd,
        ],
        metadata: WpdMetadata::default(),
    };

    let internal_doc = build_document(&doc);
    assert_eq!(internal_doc.tables.len(), 1);
    assert!(
        !internal_doc.elements.iter().any(|e| e.kind == ElementKind::FootnoteRef),
        "nested note must not emit a standalone FootnoteRef"
    );
    assert!(
        internal_doc.tables[0].cells[0][0].contains("[1]"),
        "inline marker folded into cell"
    );
}

#[tokio::test]
async fn test_extract_content_empty_document_errors() {
    use crate::core::config::ExtractionConfig;

    let extractor = WordPerfectExtractor::new();
    let config = ExtractionConfig::default();
    // Not a valid WordPerfect document; extract_document should fail fast
    // rather than panicking on malformed/empty input.
    let result = extractor
        .extract_content(b"not a wordperfect document", "application/vnd.wordperfect", &config)
        .await;
    assert!(result.is_err());
}

#[test]
fn wordperfect_header_and_footer_text_renders_only_when_the_content_filter_includes_it() {
    use crate::core::config::{ContentFilterConfig, OutputFormat};
    let doc = WpdDocument {
        events: vec![
            WpdEvent::HeaderStart,
            WpdEvent::Text("Running header".to_string()),
            WpdEvent::HeaderEnd,
            WpdEvent::Text("Body text.".to_string()),
            WpdEvent::ParagraphEnd,
            WpdEvent::FooterStart,
            WpdEvent::Text("Running footer".to_string()),
            WpdEvent::FooterEnd,
        ],
        metadata: WpdMetadata::default(),
    };
    for format in [OutputFormat::Markdown, OutputFormat::Plain] {
        for (headers, footers) in [(true, true), (true, false), (false, true), (false, false)] {
            let mut internal = build_document(&doc);
            internal.apply_furniture_filter(&ContentFilterConfig {
                include_headers: headers,
                include_footers: footers,
                ..Default::default()
            });
            let content = crate::extraction::derive::derive_extraction_result(internal, false, format.clone()).content;
            assert!(content.contains("Body text."), "{content}");
            assert_eq!(content.contains("Running header"), headers, "{format:?} {content}");
            assert_eq!(content.contains("Running footer"), footers, "{format:?} {content}");
            if let Some(at) = content.find("Running header") {
                assert!(at > content.find("Body text.").unwrap(), "{content}");
            }
        }
    }
}

#[test]
fn wordperfect_header_and_footer_text_is_not_rendered_by_default() {
    let doc = WpdDocument {
        events: vec![
            WpdEvent::HeaderStart,
            WpdEvent::Text("Running header".to_string()),
            WpdEvent::HeaderEnd,
            WpdEvent::Text("Body text.".to_string()),
            WpdEvent::ParagraphEnd,
        ],
        metadata: WpdMetadata::default(),
    };
    let content = crate::extraction::derive::derive_extraction_result(
        build_document(&doc),
        false,
        crate::core::config::OutputFormat::Plain,
    )
    .content;
    assert_eq!(content.trim(), "Body text.");
}

fn header_only_document() -> WpdDocument {
    WpdDocument {
        events: vec![
            WpdEvent::HeaderStart,
            WpdEvent::Text("Running header".to_string()),
            WpdEvent::HeaderEnd,
        ],
        metadata: WpdMetadata::default(),
    }
}

#[test]
fn wordperfect_finish_applies_the_content_filter_through_the_extraction_config() {
    use crate::core::config::{ContentFilterConfig, OutputFormat};
    let doc = WpdDocument {
        events: vec![
            WpdEvent::HeaderStart,
            WpdEvent::Text("Running header".to_string()),
            WpdEvent::HeaderEnd,
            WpdEvent::Text("Body text.".to_string()),
            WpdEvent::ParagraphEnd,
        ],
        metadata: WpdMetadata::default(),
    };
    for headers in [true, false] {
        let config = ExtractionConfig {
            content_filter: Some(ContentFilterConfig {
                include_headers: headers,
                ..Default::default()
            }),
            ..Default::default()
        };
        let internal = finish_wordperfect_document(&doc, "application/vnd.wordperfect", &config).unwrap();
        let content = crate::extraction::derive::derive_extraction_result(internal, false, OutputFormat::Plain).content;
        assert_eq!(content.contains("Running header"), headers, "{content}");
        assert!(content.contains("Body text."), "{content}");
    }
}

#[test]
fn wordperfect_header_only_document_is_returned_even_when_the_filter_drops_it() {
    let internal = finish_wordperfect_document(
        &header_only_document(),
        "application/vnd.wordperfect",
        &ExtractionConfig::default(),
    )
    .unwrap();
    assert_eq!(internal.elements.len(), 1);
    let config = ExtractionConfig {
        content_filter: Some(crate::core::config::ContentFilterConfig::default()),
        ..Default::default()
    };
    let filtered =
        finish_wordperfect_document(&header_only_document(), "application/vnd.wordperfect", &config).unwrap();
    assert!(filtered.elements.is_empty());
}

#[test]
fn wordperfect_document_with_no_content_is_an_error() {
    let empty = WpdDocument {
        events: vec![],
        metadata: WpdMetadata::default(),
    };
    assert!(finish_wordperfect_document(&empty, "application/vnd.wordperfect", &ExtractionConfig::default()).is_err());
}

#[test]
fn wordperfect_repeated_header_is_emitted_once_and_a_header_table_takes_the_header_layer() {
    let doc = WpdDocument {
        events: vec![
            WpdEvent::HeaderStart,
            WpdEvent::Text("Same".to_string()),
            WpdEvent::HeaderEnd,
            WpdEvent::HeaderStart,
            WpdEvent::Text("Same".to_string()),
            WpdEvent::HeaderEnd,
            WpdEvent::HeaderStart,
            WpdEvent::TableStart,
            WpdEvent::RowStart { header: false },
            WpdEvent::CellStart {
                column: 0,
                col_span: 1,
                row_span: 1,
            },
            WpdEvent::Text("Cell".to_string()),
            WpdEvent::CellEnd,
            WpdEvent::RowEnd,
            WpdEvent::TableEnd,
            WpdEvent::HeaderEnd,
            WpdEvent::Text("Body text.".to_string()),
            WpdEvent::ParagraphEnd,
        ],
        metadata: WpdMetadata::default(),
    };
    let internal = build_document(&doc);
    let headers: Vec<_> = internal
        .elements
        .iter()
        .filter(|e| e.layer == ContentLayer::Header)
        .collect();
    assert_eq!(headers.iter().filter(|e| e.text == "Same").count(), 1);
    assert!(
        headers
            .iter()
            .any(|e| matches!(e.kind, crate::types::internal::ElementKind::Table { .. }))
    );
    let body_tables = internal
        .elements
        .iter()
        .filter(|e| {
            e.layer == ContentLayer::Body && matches!(e.kind, crate::types::internal::ElementKind::Table { .. })
        })
        .count();
    assert_eq!(body_tables, 0);
    let position = |text: &str| internal.elements.iter().position(|e| e.text == text).unwrap();
    let table_at = internal
        .elements
        .iter()
        .position(|e| matches!(e.kind, crate::types::internal::ElementKind::Table { .. }))
        .unwrap();
    assert!(table_at > position("Body text."), "the header table follows the body");
}

#[test]
fn wordperfect_header_table_keeps_its_place_among_the_header_paragraphs() {
    let doc = WpdDocument {
        events: vec![
            WpdEvent::HeaderStart,
            WpdEvent::TableStart,
            WpdEvent::RowStart { header: false },
            WpdEvent::CellStart {
                column: 0,
                col_span: 1,
                row_span: 1,
            },
            WpdEvent::Text("Cell".to_string()),
            WpdEvent::CellEnd,
            WpdEvent::RowEnd,
            WpdEvent::TableEnd,
            WpdEvent::Text("Caption".to_string()),
            WpdEvent::HeaderEnd,
            WpdEvent::Text("Body text.".to_string()),
            WpdEvent::ParagraphEnd,
        ],
        metadata: WpdMetadata::default(),
    };
    let internal = build_document(&doc);
    let order: Vec<bool> = internal
        .elements
        .iter()
        .map(|e| matches!(e.kind, crate::types::internal::ElementKind::Table { .. }))
        .collect();
    let caption = internal.elements.iter().position(|e| e.text == "Caption").unwrap();
    let table = order.iter().position(|is_table| *is_table).unwrap();
    assert!(table < caption, "table before the caption that follows it");
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[tokio::test]
async fn extract_path_matches_extract_content_on_fixtures() {
    use crate::core::config::ExtractionConfig;

    let extractor = WordPerfectExtractor::new();
    let config = ExtractionConfig::default();
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test_documents/wordperfect");
    let mut compared = 0;
    for name in ["corel_wp6.wpd", "wp_mac1.wpd", "wp_mac3.wpd", "wp42.wp"] {
        let path = dir.join(name);
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("missing fixture {path:?}: {e}"));
        let from_bytes = extractor
            .extract_content(&bytes, "application/vnd.wordperfect", &config)
            .await;
        let from_path = extractor
            .extract_path(&path, "application/vnd.wordperfect", &config)
            .await;
        match (from_bytes, from_path) {
            (Ok(a), Ok(b)) => {
                assert!(!a.elements.is_empty(), "{name}: fixture produced no elements");
                assert_eq!(
                    serde_json::to_string(&a.elements).unwrap(),
                    serde_json::to_string(&b.elements).unwrap(),
                    "{name}"
                );
                assert_eq!(a.mime_type, b.mime_type, "{name}");
            }
            (Err(a), Err(b)) => assert_eq!(a.to_string(), b.to_string(), "{name}"),
            (a, b) => panic!("{name}: bytes and path disagree: {a:?} vs {b:?}"),
        }
        compared += 1;
    }
    assert_eq!(compared, 4);
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[tokio::test]
async fn extract_path_enforces_the_size_limit_and_reports_a_missing_file() {
    use crate::core::config::ExtractionConfig;

    let extractor = WordPerfectExtractor::new();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test_documents/wordperfect/corel_wp6.wpd");
    let config = ExtractionConfig {
        security_limits: Some(crate::SecurityLimits {
            max_content_size: 8,
            ..Default::default()
        }),
        ..Default::default()
    };
    let err = extractor
        .extract_path(&path, "application/vnd.wordperfect", &config)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("exceeds size limit"), "unexpected: {err}");

    let missing = extractor
        .extract_path(
            &path.with_file_name("missing.wpd"),
            "application/vnd.wordperfect",
            &ExtractionConfig::default(),
        )
        .await;
    assert!(matches!(missing, Err(crate::XbergError::Io(_))));
}

/// A table whose first cell holds `text`, followed by `rows` rows that the cell covers.
fn covered_rows_document(text: &str, col_span: u32, rows: usize) -> WpdDocument {
    let mut events = vec![
        WpdEvent::TableStart,
        WpdEvent::RowStart { header: false },
        WpdEvent::CellStart {
            column: 0,
            col_span,
            row_span: 1,
        },
        WpdEvent::Text(text.to_string()),
        WpdEvent::CellEnd,
        WpdEvent::RowEnd,
    ];
    for _ in 0..rows {
        events.extend([
            WpdEvent::RowStart { header: false },
            WpdEvent::CoveredCell { column: 0 },
            WpdEvent::RowEnd,
        ]);
    }
    events.push(WpdEvent::TableEnd);
    WpdDocument {
        events,
        metadata: WpdMetadata::default(),
    }
}

fn limited_to(max_content_size: usize) -> ExtractionConfig {
    ExtractionConfig {
        security_limits: Some(crate::extractors::security::SecurityLimits {
            max_content_size,
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[test]
fn should_stop_when_covered_cells_repeat_more_text_than_the_content_limit() {
    for document in [
        covered_rows_document("0123456789", 1, 11),
        covered_rows_document("0123456789", 12, 0),
    ] {
        let error = finish_wordperfect_document(&document, "application/vnd.wordperfect", &limited_to(100))
            .expect_err("110 repeated bytes exceed the limit");

        assert!(error.to_string().contains("Content too large"), "{error}");
    }
}

#[test]
fn should_repeat_covered_cell_text_up_to_the_content_limit() {
    let document = covered_rows_document("0123456789", 1, 10);

    let internal = finish_wordperfect_document(&document, "application/vnd.wordperfect", &limited_to(100))
        .expect("100 repeated bytes are within the limit");

    assert_eq!(internal.tables[0].cells, vec![vec!["0123456789".to_string()]; 11]);
}

#[test]
fn should_charge_spanned_cell_copies_before_making_them() {
    let mut budget = SecurityBudget::from_config(&limited_to(100));
    let mut table = TableBuilder::default();
    table.start_cell(12);
    table.cell_ctx.append("0123456789");

    let error = table
        .end_cell(&mut budget)
        .expect_err("110 repeated bytes exceed the limit");

    assert!(error.to_string().contains("Content too large"), "{error}");
    assert_eq!(table.current_row, Vec::<String>::new());
}

#[test]
fn should_render_cell_markers_closing_before_opening_at_one_position() {
    let annotation = |start, end, kind| TextAnnotation { start, end, kind };
    let annotations = [
        annotation(2, 4, AnnotationKind::Italic),
        annotation(0, 2, AnnotationKind::Bold),
    ];

    assert_eq!(annotations_to_markdown("abcde", &annotations), "**ab***cd*e");
}

#[test]
fn should_render_a_cell_with_many_formatting_runs() {
    let runs = 100_000u32;
    let text = "ab".repeat(runs as usize);
    let annotations: Vec<TextAnnotation> = (0..runs)
        .map(|run| TextAnnotation {
            start: run * 2,
            end: run * 2 + 1,
            kind: AnnotationKind::Bold,
        })
        .collect();

    assert_eq!(
        annotations_to_markdown(&text, &annotations),
        "**a**b".repeat(runs as usize)
    );
}

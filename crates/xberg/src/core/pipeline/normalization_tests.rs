use super::*;
use crate::core::config::OutputFormat;
use crate::types::builder::superscript;
use crate::types::document_structure::{DocumentNode, DocumentStructure, GridCell, NodeContent, TableGrid};
use crate::types::internal_builder::InternalDocumentBuilder;

const HEADING: &str = "Cafe\u{301}";
const BODY: &str = "x2 belongs to ACCOUNT-1234.";
const MARKDOWN: &str = "# Caf\u{e9}\n\nx<sup>2</sup> belongs to ACCOUNT-1234.\n";

fn document() -> InternalDocument {
    let mut builder = InternalDocumentBuilder::new("test");
    builder.push_heading(1, HEADING, Some(1), None);
    builder.push_paragraph(BODY, vec![superscript(1, 2)], Some(1), None);
    builder.build()
}

fn config() -> ExtractionConfig {
    ExtractionConfig {
        output_format: OutputFormat::Markdown,
        enable_quality_processing: false,
        use_cache: false,
        ocr_mode: crate::OcrMode::Disabled,
        ..Default::default()
    }
}

fn assert_markup_survives(result: &ExtractedDocument) {
    assert_eq!(result.content, MARKDOWN);
    assert!(result.processing_warnings.iter().all(|w| w.source != "output_format"));
}

#[cfg(feature = "tokio-runtime")]
mod asynchronous {
    use super::*;
    use crate::plugins::{Plugin, PostProcessor, ProcessingStage};
    use std::sync::Arc;

    struct ReplaceAccount {
        both_surfaces: bool,
    }

    impl Plugin for ReplaceAccount {
        fn name(&self) -> &str {
            "normalization-account-replacement"
        }
    }

    #[async_trait::async_trait]
    impl PostProcessor for ReplaceAccount {
        async fn process(&self, result: &mut ExtractedDocument, _: &ExtractionConfig) -> Result<()> {
            result.content = result.content.replace("ACCOUNT-1234", "[REDACTED]");
            if self.both_surfaces
                && let Some(formatted) = result.formatted_content.as_mut()
            {
                *formatted = formatted.replace("ACCOUNT-1234", "[REDACTED]");
            }
            Ok(())
        }

        fn processing_stage(&self) -> ProcessingStage {
            ProcessingStage::Late
        }
    }

    async fn processed(edit: Option<bool>) -> ExtractedDocument {
        let state = Arc::new(initialization::ProcessorRegistryState::new_isolated());
        if let Some(both_surfaces) = edit {
            state.register(Arc::new(ReplaceAccount { both_surfaces })).unwrap();
        }
        run_pipeline_with_isolated_registry(document(), &config(), state)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn canonical_normalization_preserves_rendered_heading_and_script() {
        assert_markup_survives(&processed(None).await);
    }

    #[tokio::test]
    async fn a_plain_text_edit_still_discards_the_stale_rendering() {
        let result = processed(Some(false)).await;
        assert_eq!(result.content, "Café\nx2 belongs to [REDACTED].");
        assert!(result.processing_warnings.iter().any(|w| w.source == "output_format"));
        assert!(!result.content.contains("ACCOUNT-1234"));
    }

    #[tokio::test]
    async fn a_processor_that_updates_both_surfaces_retains_its_rendering() {
        let result = processed(Some(true)).await;
        assert_eq!(result.content, MARKDOWN.replace("ACCOUNT-1234", "[REDACTED]"));
        assert!(result.processing_warnings.iter().all(|w| w.source != "output_format"));
    }
}

#[cfg(not(feature = "tokio-runtime"))]
#[tokio::test]
async fn canonical_normalization_without_a_runtime_feature_preserves_rendered_heading_and_script() {
    assert_markup_survives(&run_pipeline(document(), &config()).await.unwrap());
}

#[test]
fn a_canonical_plain_text_change_keeps_formatted_identifiers_byte_exact() {
    let rendered = "# Cafe\u{301}\n\n[resource](https://example.test/e\u{301})\n";
    let source = FormattedSource::of("Cafe\u{301}", rendered);
    let mut result = ExtractedDocument {
        content: "Café".into(),
        formatted_content: Some(rendered.into()),
        ..Default::default()
    };
    discard_diverged_formatted_content(&mut result, Some(&source));
    assert_eq!(result.formatted_content.as_deref(), Some(rendered));
    assert!(result.processing_warnings.is_empty());
}

fn nfc_page(content: &str, native_content: Option<&str>) -> crate::types::PageContent {
    crate::types::PageContent {
        page_number: 1,
        content: content.to_owned(),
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
        native_content: native_content.map(str::to_owned),
        geometry: None,
        viewports: Vec::new(),
    }
}

#[test]
fn normalize_nfc_keeps_already_nfc_text_in_its_original_buffers() {
    let text = "Café, naïve, Straße 東京";
    let mut result = ExtractedDocument {
        content: text.to_owned(),
        pages: Some(vec![nfc_page(text, Some(text))]),
        ..Default::default()
    };
    let content_buffer = result.content.as_ptr();
    let pages = result.pages.as_ref().unwrap();
    let page_buffer = pages[0].content.as_ptr();
    let native_buffer = pages[0].native_content.as_ref().unwrap().as_ptr();

    normalize_nfc(&mut result, &[]);

    assert_eq!(result.content, text);
    assert_eq!(result.content.as_ptr(), content_buffer);
    let page = &result.pages.as_ref().unwrap()[0];
    assert_eq!(page.content, text);
    assert_eq!(page.content.as_ptr(), page_buffer);
    assert_eq!(page.native_content.as_deref(), Some(text));
    assert_eq!(page.native_content.as_ref().unwrap().as_ptr(), native_buffer);
}

#[test]
fn normalize_nfc_still_composes_decomposed_content_and_pages() {
    let mut result = ExtractedDocument {
        content: "Cafe\u{301} na\u{131}ve".to_owned(),
        pages: Some(vec![nfc_page("Cafe\u{301}", Some("e\u{301}t\u{e9}"))]),
        ..Default::default()
    };

    normalize_nfc(&mut result, &[]);

    assert_eq!(result.content, "Caf\u{e9} na\u{131}ve");
    let page = &result.pages.as_ref().unwrap()[0];
    assert_eq!(page.content, "Caf\u{e9}");
    assert_eq!(page.native_content.as_deref(), Some("\u{e9}t\u{e9}"));
}

#[test]
fn normalize_nfc_skips_an_nfc_page_beside_a_decomposed_one() {
    let mut result = ExtractedDocument {
        content: "Caf\u{e9}".to_owned(),
        pages: Some(vec![nfc_page("Caf\u{e9}", None), nfc_page("Cafe\u{301}", None)]),
        ..Default::default()
    };
    let nfc_page_buffer = result.pages.as_ref().unwrap()[0].content.as_ptr();

    normalize_nfc(&mut result, &[]);

    let pages = result.pages.as_ref().unwrap();
    assert_eq!(pages[0].content.as_ptr(), nfc_page_buffer);
    assert_eq!(pages[1].content, "Caf\u{e9}");
}

#[test]
fn compatibility_characters_are_not_treated_as_canonical_equivalents() {
    let rendered = "x<sup>2</sup>\n";
    let source = FormattedSource::of("x²", rendered);
    let mut result = ExtractedDocument {
        content: "x2".into(),
        formatted_content: Some(rendered.into()),
        ..Default::default()
    };
    discard_diverged_formatted_content(&mut result, Some(&source));
    assert!(result.formatted_content.is_none());
    assert_eq!(result.processing_warnings.len(), 1);
    assert_eq!(result.processing_warnings[0].source, "output_format");
}

#[test]
fn terminal_nfc_keeps_the_internal_document() {
    let mut result = ExtractedDocument {
        content: "h\u{e3}lf".into(),
        internal_document: Some(document()),
        ..Default::default()
    };
    discard_diverged_internal_document(&mut result, Some(&TextFingerprint::of("ha\u{303}lf")));
    assert!(result.internal_document.is_some());
}

#[test]
fn a_rewrite_beside_terminal_nfc_still_discards_the_internal_document() {
    let mut result = ExtractedDocument {
        content: "[REDACTED] h\u{e3}lf".into(),
        internal_document: Some(document()),
        ..Default::default()
    };
    discard_diverged_internal_document(&mut result, Some(&TextFingerprint::of("ACCOUNT-1234 ha\u{303}lf")));
    assert!(result.internal_document.is_none());
}

#[test]
fn normalize_nfc_composes_the_kept_internal_document() {
    let mut document = document();
    document.tables.push(crate::types::tables::Table {
        cells: vec![vec!["ha\u{303}lf".to_owned()]],
        ..Default::default()
    });
    let mut result = ExtractedDocument {
        content: "Caf\u{e9}".into(),
        internal_document: Some(document),
        ..Default::default()
    };

    normalize_nfc(&mut result, &[]);

    let document = result.internal_document.unwrap();
    assert_eq!(document.elements[0].text, "Caf\u{e9}");
    assert_eq!(document.tables[0].cells, [["h\u{e3}lf"]]);
}

#[test]
fn normalize_nfc_moves_annotations_with_the_composed_element_text() {
    let text = format!("e\u{301}{BODY}");
    let mut builder = InternalDocumentBuilder::new("test");
    builder.push_paragraph(&text, vec![superscript(4, 5)], Some(1), None);
    let mut result = ExtractedDocument {
        content: "\u{e9}".into(),
        internal_document: Some(builder.build()),
        ..Default::default()
    };

    normalize_nfc(&mut result, &[]);

    let document = result.internal_document.unwrap();
    let paragraph = &document.elements[0];
    assert_eq!(paragraph.text, format!("\u{e9}{BODY}"));
    let [annotation] = paragraph.annotations.as_slice() else {
        panic!("{:?}", paragraph.annotations);
    };
    assert_eq!((annotation.start, annotation.end), (3, 4));
    assert_eq!(&paragraph.text[3..4], "2");
}

#[test]
fn normalize_nfc_composes_public_tables_and_element_attributes() {
    let table = crate::types::tables::Table {
        cells: vec![vec!["ha\u{303}lf".to_owned()]],
        columns: Some(vec!["ha\u{303}lf".to_owned()]),
        ..Default::default()
    };
    let mut page = nfc_page("Caf\u{e9}", None);
    page.tables.push(std::sync::Arc::new(table.clone()));
    let mut document = document();
    document.elements[0]
        .attributes
        .get_or_insert_with(Default::default)
        .insert("title".to_owned(), "Cafe\u{301}".to_owned());
    document.elements[0]
        .attributes
        .get_or_insert_with(Default::default)
        .insert("src".to_owned(), "cafe\u{301}.png".to_owned());
    for key in ["caption", "speaker"] {
        document.elements[0]
            .attributes
            .get_or_insert_with(Default::default)
            .insert(key.to_owned(), "Cafe\u{301}".to_owned());
    }
    let image = crate::types::ExtractedImage {
        description: Some("Cafe\u{301}".to_owned()),
        caption: Some("Cafe\u{301}".to_owned()),
        ..Default::default()
    };
    document.images.push(image.clone());
    let mut result = ExtractedDocument {
        content: "Caf\u{e9}".into(),
        images: Some(vec![image]),
        tables: vec![std::sync::Arc::new(table)],
        pages: Some(vec![page]),
        internal_document: Some(document),
        ..Default::default()
    };

    normalize_nfc(&mut result, &[]);

    for table in [&result.tables[0], &*result.pages.as_ref().unwrap()[0].tables[0]] {
        assert_eq!(table.cells, [["h\u{e3}lf"]]);
        assert_eq!(crate::table_to_markdown(table), "| h\u{e3}lf |\n| --- |\n");
        assert_eq!(table.columns.as_deref(), Some(&["h\u{e3}lf".to_owned()][..]));
        assert!(table.has_header_row());
    }
    let document = result.internal_document.unwrap();
    for image in result.images.iter().flatten().chain(&document.images) {
        assert_eq!(image.description.as_deref(), Some("Caf\u{e9}"));
        assert_eq!(image.caption.as_deref(), Some("Caf\u{e9}"));
    }
    let attributes = document.elements[0].attributes.clone().unwrap();
    assert_eq!(attributes["title"], "Caf\u{e9}");
    assert_eq!(attributes["src"], "cafe\u{301}.png");
    assert_eq!(attributes["caption"], "Caf\u{e9}");
    assert_eq!(attributes["speaker"], "Caf\u{e9}");
}

#[test]
fn normalize_nfc_moves_cell_annotations_with_the_composed_cell() {
    let table = crate::types::tables::Table {
        cells: vec![vec!["ha\u{303}lf".to_owned()]],
        cell_annotations: vec![crate::types::TableCellAnnotation {
            row: 0,
            col: 0,
            annotation: superscript(4, 5),
        }],
        ..Default::default()
    };
    let mut result = ExtractedDocument {
        content: "h\u{e3}lf".into(),
        tables: vec![std::sync::Arc::new(table)],
        ..Default::default()
    };

    normalize_nfc(&mut result, &[]);

    let annotation = &result.tables[0].cell_annotations[0].annotation;
    assert_eq!((annotation.start, annotation.end), (3, 4));
    assert_eq!(&result.tables[0].cells[0][0][3..4], "l");
}

#[test]
fn normalize_nfc_keeps_code_and_raw_element_text_exact() {
    let mut builder = InternalDocumentBuilder::new("test");
    builder.push_paragraph(
        "Cafe\u{301}",
        vec![crate::types::builder::link(
            0,
            1,
            "https://e\u{301}.example",
            Some("Cafe\u{301}"),
        )],
        Some(1),
        None,
    );
    builder.push_code("s = \"e\u{301}\"", Some("python"), Some(1), None);
    builder.push_raw_block("html", "<p>e\u{301}</p>", Some(1));
    builder.push_formula("e\u{301}", Some(1), None);
    builder.push_metadata_block(&[("title".to_owned(), "Cafe\u{301}".to_owned())], Some(1));
    builder.push_group_start(Some("Cafe\u{301}"), Some(1));
    builder.push_group_end();
    let mut result = ExtractedDocument {
        content: "Caf\u{e9}".into(),
        internal_document: Some(builder.build()),
        ..Default::default()
    };

    normalize_nfc(&mut result, &[]);

    let elements = result.internal_document.unwrap().elements;
    let texts: Vec<&str> = elements[..5].iter().map(|element| element.text.as_str()).collect();
    assert_eq!(
        texts,
        [
            "Caf\u{e9}",
            "s = \"e\u{301}\"",
            "<p>e\u{301}</p>",
            "e\u{301}",
            "title: Cafe\u{301}"
        ]
    );
    let crate::types::AnnotationKind::Link { url, title } = &elements[0].annotations[0].kind else {
        panic!("{:?}", elements[0].annotations);
    };
    assert_eq!(url, "https://e\u{301}.example");
    assert_eq!(title.as_deref(), Some("Caf\u{e9}"));
    assert_eq!(elements[4].attributes.as_ref().unwrap()["title"], "Cafe\u{301}");
    assert_eq!(elements[5].attributes.as_ref().unwrap()["label"], "Caf\u{e9}");
}

fn structure_node(content: NodeContent, annotations: Vec<crate::types::TextAnnotation>) -> DocumentNode {
    DocumentNode {
        id: String::new(),
        content,
        parent: None,
        children: vec![],
        content_layer: Default::default(),
        page: Some(1),
        page_end: None,
        bbox: None,
        annotations,
        attributes: None,
    }
}

#[test]
fn normalize_nfc_composes_the_document_structure_like_the_elements() {
    let mut structure = DocumentStructure::new();
    structure.nodes = vec![
        structure_node(
            NodeContent::Paragraph {
                text: format!("e\u{301}{BODY}"),
            },
            vec![superscript(4, 5)],
        ),
        structure_node(
            NodeContent::Table {
                grid: TableGrid {
                    rows: 1,
                    cols: 1,
                    cells: vec![GridCell {
                        content: "ha\u{303}lf".to_owned(),
                        row: 0,
                        col: 0,
                        row_span: 1,
                        col_span: 1,
                        is_header: false,
                        bbox: None,
                        heading_level: None,
                        style_name: None,
                    }],
                },
            },
            Vec::new(),
        ),
        structure_node(
            NodeContent::Code {
                text: "e\u{301}".to_owned(),
                language: None,
            },
            Vec::new(),
        ),
        structure_node(
            NodeContent::Image {
                description: Some("Cafe\u{301}".to_owned()),
                image_index: None,
                src: Some("cafe\u{301}.png".to_owned()),
            },
            Vec::new(),
        ),
        structure_node(
            NodeContent::Group {
                label: Some("Cafe\u{301}".to_owned()),
                heading_level: None,
                heading_text: Some("Cafe\u{301}".to_owned()),
            },
            Vec::new(),
        ),
        structure_node(
            NodeContent::Slide {
                number: 1,
                title: Some("Cafe\u{301}".to_owned()),
            },
            Vec::new(),
        ),
        structure_node(
            NodeContent::Admonition {
                kind: "note\u{301}".to_owned(),
                title: Some("Cafe\u{301}".to_owned()),
            },
            Vec::new(),
        ),
        structure_node(
            NodeContent::DefinitionItem {
                term: "Cafe\u{301}".to_owned(),
                definition: "the\u{301}".to_owned(),
            },
            Vec::new(),
        ),
        structure_node(
            NodeContent::Citation {
                key: "cafe\u{301}2024".to_owned(),
                text: "Cafe\u{301}".to_owned(),
            },
            Vec::new(),
        ),
    ];
    let mut result = ExtractedDocument {
        content: "\u{e9}".into(),
        document: Some(structure),
        ..Default::default()
    };

    normalize_nfc(&mut result, &[]);

    let nodes = result.document.unwrap().nodes;
    let NodeContent::Paragraph { text } = &nodes[0].content else {
        panic!("{:?}", nodes[0].content);
    };
    assert_eq!(*text, format!("\u{e9}{BODY}"));
    assert_eq!((nodes[0].annotations[0].start, nodes[0].annotations[0].end), (3, 4));
    let NodeContent::Table { grid } = &nodes[1].content else {
        panic!("{:?}", nodes[1].content);
    };
    assert_eq!(grid.cells[0].content, "h\u{e3}lf");
    assert_eq!(
        nodes[2].content,
        NodeContent::Code {
            text: "e\u{301}".to_owned(),
            language: None
        }
    );
    let cafe = || Some("Caf\u{e9}".to_owned());
    assert_eq!(
        nodes[3].content,
        NodeContent::Image {
            description: cafe(),
            image_index: None,
            src: Some("cafe\u{301}.png".to_owned()),
        }
    );
    assert_eq!(
        nodes[4].content,
        NodeContent::Group {
            label: cafe(),
            heading_level: None,
            heading_text: cafe(),
        }
    );
    assert_eq!(
        nodes[5].content,
        NodeContent::Slide {
            number: 1,
            title: cafe()
        }
    );
    assert_eq!(
        nodes[6].content,
        NodeContent::Admonition {
            kind: "note\u{301}".to_owned(),
            title: cafe(),
        }
    );
    assert_eq!(
        nodes[7].content,
        NodeContent::DefinitionItem {
            term: "Caf\u{e9}".to_owned(),
            definition: "th\u{e9}".to_owned(),
        }
    );
    assert_eq!(
        nodes[8].content,
        NodeContent::Citation {
            key: "cafe\u{301}2024".to_owned(),
            text: "Caf\u{e9}".to_owned(),
        }
    );
}

fn remapped(text: &str, start: u32, end: u32) -> (String, u32, u32) {
    let mut text = text.to_owned();
    let mut annotations = [superscript(start, end)];
    nfc_annotated_text(&mut text, &mut annotations);
    (text, annotations[0].start, annotations[0].end)
}

#[test]
fn annotation_ending_between_a_letter_and_its_accent_grows_over_the_accent() {
    assert_eq!(remapped("e\u{301}x", 0, 1), ("\u{e9}x".to_owned(), 0, 2));
}

#[test]
fn annotation_starting_between_a_letter_and_its_accent_grows_over_the_letter() {
    assert_eq!(remapped("e\u{301}x", 1, 4), ("\u{e9}x".to_owned(), 0, 3));
}

#[test]
fn annotation_ending_at_the_text_end_ends_at_the_composed_end() {
    assert_eq!(remapped("Cafe\u{301}", 0, 6), ("Caf\u{e9}".to_owned(), 0, 5));
}

#[test]
fn zero_length_annotation_stays_zero_length() {
    assert_eq!(remapped("e\u{301}x", 3, 3), ("\u{e9}x".to_owned(), 2, 2));
}

/// U+0CC6 and U+0CC2 compose to U+0CCA, which composes with U+0CD5 to U+0CCB, though U+0CC2 and
/// U+0CD5 do not compose with each other (#3977).
const KANNADA_TWO_STEP: &str = "\u{c95}\u{cc6}\u{cc2}\u{cd5}x";

#[test]
fn annotation_on_a_mark_of_a_two_step_composition_covers_the_composed_letter() {
    assert_eq!(remapped(KANNADA_TWO_STEP, 9, 12), ("\u{c95}\u{ccb}x".to_owned(), 3, 6));
}

#[test]
fn annotation_after_a_two_step_composition_moves_onto_the_same_text() {
    assert_eq!(remapped(KANNADA_TWO_STEP, 12, 13), ("\u{c95}\u{ccb}x".to_owned(), 6, 7));
}

#[test]
fn annotation_before_a_hangul_vowel_that_composes_with_nothing_keeps_its_width() {
    assert_eq!(
        remapped("A\u{1161}e\u{301}", 0, 1),
        ("A\u{1161}\u{e9}".to_owned(), 0, 1)
    );
}

#[test]
fn annotation_on_a_hangul_lead_grows_over_the_vowel_that_joins_it() {
    assert_eq!(
        remapped("\u{1100}\u{1161}e\u{301}", 0, 3),
        ("\u{ac00}\u{e9}".to_owned(), 0, 3)
    );
}

fn definition_item_after_nfc(term: &str, definition: &str) -> (NodeContent, (u32, u32)) {
    let mut structure = DocumentStructure::new();
    structure.nodes = vec![structure_node(
        NodeContent::DefinitionItem {
            term: term.to_owned(),
            definition: definition.to_owned(),
        },
        vec![superscript(4, 5)],
    )];
    let mut result = ExtractedDocument {
        content: "\u{e9}".into(),
        document: Some(structure),
        ..Default::default()
    };
    normalize_nfc(&mut result, &[]);
    let node = result.document.unwrap().nodes.remove(0);
    (node.content, (node.annotations[0].start, node.annotations[0].end))
}

#[test]
fn normalize_nfc_moves_the_annotations_of_a_definition_term_with_the_term() {
    let (content, range) = definition_item_after_nfc("e\u{301}x2", "the\u{301}");
    assert_eq!(
        content,
        NodeContent::DefinitionItem {
            term: "\u{e9}x2".to_owned(),
            definition: "th\u{e9}".to_owned(),
        }
    );
    assert_eq!(range, (3, 4));
}

/// A description without a term carries its own element's annotations, which index the definition.
#[test]
fn normalize_nfc_moves_the_annotations_of_a_definition_without_a_term_with_the_definition() {
    let (content, range) = definition_item_after_nfc("", "e\u{301}x2");
    assert_eq!(
        content,
        NodeContent::DefinitionItem {
            term: String::new(),
            definition: "\u{e9}x2".to_owned(),
        }
    );
    assert_eq!(range, (3, 4));
}

/// A letter followed by `pairs` U+0F74 U+0F73. U+0F73 decomposes to two marks that NFC sorts
/// with U+0F74, so the whole run is one stretch that NFC rewrites together.
fn tibetan_mark_run(pairs: usize) -> String {
    format!("\u{f40}{}", "\u{f74}\u{f73}".repeat(pairs))
}

#[test]
fn annotation_inside_a_run_too_long_to_compose_piecewise_grows_to_the_whole_run() {
    let text = tibetan_mark_run(100_000);
    let middle = 3 + 6 * 50_000;
    let (composed, start, end) = remapped(&text, middle as u32, (middle + 3) as u32);
    assert_eq!(composed.len(), 3 + 9 * 100_000, "each U+0F73 decomposes to two marks");
    assert_eq!((start, end), (0, composed.len() as u32));
}

/// CPU time of the calling thread, so time the scheduler gives other processes is not counted. ~keep
#[cfg(unix)]
#[allow(unsafe_code)]
fn thread_clock() -> std::time::Duration {
    let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `now` is a live, writable timespec for the whole call. ~keep
    let status = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut now) };
    assert_eq!(status, 0, "the thread CPU clock must be readable");
    std::time::Duration::new(now.tv_sec as u64, now.tv_nsec as u32)
}

#[cfg(not(unix))]
fn thread_clock() -> std::time::Duration {
    static ORIGIN: std::sync::OnceLock<web_time::Instant> = std::sync::OnceLock::new();
    ORIGIN.get_or_init(web_time::Instant::now).elapsed()
}

/// Moving an offset inside a run of marks costs a bounded amount per step, not a pass over the
/// run. Quadratic growth makes the large run about 64x slower than the small one; linear growth
/// about 8x. The floor keeps a fast small run from turning timer noise into a failure. ~keep
#[test]
fn moving_an_offset_inside_a_long_run_of_marks_scales_linearly() {
    let time = |pairs: usize| {
        let text = tibetan_mark_run(pairs);
        let middle = (3 + 6 * (pairs / 2)) as u32;
        let start = thread_clock();
        let (composed, _, end) = remapped(&text, middle, middle + 3);
        assert_eq!(end as usize, composed.len());
        thread_clock() - start
    };
    let small = time(500).max(std::time::Duration::from_millis(20));
    let large = time(4_000);
    assert!(
        large < small * 24,
        "500 pairs took {small:?}, 4000 pairs took {large:?}"
    );
}

/// U+212B decomposes to `A` and a ring that compose again to U+00C5, which NFC never joins to the
/// text before it, so each sign is its own stretch however many follow.
#[test]
fn annotation_on_one_of_many_singleton_signs_moves_onto_that_sign() {
    let text = format!("x{}", "\u{212b}".repeat(64));
    assert_eq!(remapped(&text, 1, 4), (format!("x{}", "\u{c5}".repeat(64)), 1, 3));
}

#[test]
fn annotation_on_one_of_many_cjk_compatibility_ideographs_moves_onto_that_ideograph() {
    let text: String = std::iter::once('x').chain('\u{f900}'..='\u{f940}').collect();
    let (composed, start, end) = remapped(&text, 1, 4);
    assert_eq!(composed.chars().count(), 66);
    assert_eq!((start, end), (1, 4));
}

/// Hangul vowel jamo may join the syllable before them, so a long run of them is one stretch,
/// though stream-safe: an annotation in a short run keeps its width, one in a long run grows to
/// the whole stretch.
#[test]
fn annotation_in_a_run_of_hangul_vowels_keeps_its_width_unless_the_run_is_long() {
    let vowels = |count: usize| "\u{1161}".repeat(count);
    let short = format!("x{}e\u{301}", vowels(3));
    assert_eq!(remapped(&short, 1, 4), (format!("x{}\u{e9}", vowels(3)), 1, 4));
    let long = format!("x{}e\u{301}", vowels(65));
    let run_end = 1 + 3 * 65;
    assert_eq!(remapped(&long, 4, 7), (format!("x{}\u{e9}", vowels(65)), 0, run_end));
}

#[test]
fn a_same_length_rewrite_is_not_taken_for_terminal_nfc() {
    let mut result = ExtractedDocument {
        content: "hxlf".into(),
        formatted_content: Some("# half\n".into()),
        internal_document: Some(document()),
        ..Default::default()
    };
    discard_diverged_internal_document(&mut result, Some(&TextFingerprint::of("half")));
    assert!(result.internal_document.is_none());

    discard_diverged_formatted_content(&mut result, Some(&FormattedSource::of("half", "# half\n")));
    assert!(result.formatted_content.is_none());
}

#[test]
fn normalize_nfc_composes_a_description_attribute() {
    let mut document = document();
    document.elements[0]
        .attributes
        .get_or_insert_with(Default::default)
        .insert("description".to_owned(), "Cafe\u{301}".to_owned());
    let mut result = ExtractedDocument {
        content: "Caf\u{e9}".into(),
        internal_document: Some(document),
        ..Default::default()
    };

    normalize_nfc(&mut result, &[]);

    let attributes = result.internal_document.unwrap().elements[0]
        .attributes
        .clone()
        .unwrap();
    assert_eq!(attributes["description"], "Caf\u{e9}");
}

#[test]
fn normalize_nfc_composes_a_page_table_whose_only_decomposed_text_is_a_column_name() {
    let table = crate::types::tables::Table {
        cells: vec![vec!["half".to_owned()]],
        columns: Some(vec!["ha\u{303}lf".to_owned()]),
        ..Default::default()
    };
    let mut page = nfc_page("Caf\u{e9}", None);
    page.tables.push(std::sync::Arc::new(table));
    let mut result = ExtractedDocument {
        content: "Caf\u{e9}".into(),
        pages: Some(vec![page]),
        ..Default::default()
    };

    normalize_nfc(&mut result, &[]);

    let table = &result.pages.unwrap()[0].tables[0];
    assert_eq!(table.columns.as_deref(), Some(&["h\u{e3}lf".to_owned()][..]));
}

#[test]
fn normalize_nfc_composes_a_link_title_in_a_table_whose_text_is_already_nfc() {
    let table = crate::types::tables::Table {
        cells: vec![vec!["site".to_owned()]],
        cell_annotations: vec![crate::types::TableCellAnnotation {
            row: 0,
            col: 0,
            annotation: crate::types::builder::link(0, 4, "https://example.com", Some("Cafe\u{301}")),
        }],
        ..Default::default()
    };
    let mut result = ExtractedDocument {
        content: "site".into(),
        tables: vec![std::sync::Arc::new(table)],
        ..Default::default()
    };

    normalize_nfc(&mut result, &[]);

    match &result.tables[0].cell_annotations[0].annotation.kind {
        crate::types::AnnotationKind::Link { title, .. } => assert_eq!(title.as_deref(), Some("Caf\u{e9}")),
        other => panic!("unexpected annotation {other:?}"),
    }
}

#[test]
fn annotation_starting_inside_a_character_keeps_its_range() {
    assert_eq!(remapped("\u{e9}e\u{301}x", 1, 4), ("\u{e9}\u{e9}x".to_owned(), 1, 4));
}

#[test]
fn a_text_fingerprint_matches_only_the_text_it_was_taken_from() {
    let fingerprint = TextFingerprint::of("ha\u{303}lf");
    assert!(fingerprint.is_content("ha\u{303}lf"));
    assert!(!fingerprint.is_content("h\u{e3}lf"));
    assert!(!fingerprint.is_content("ha\u{303}lf "));
    assert!(!fingerprint.is_content(""));
    #[cfg(feature = "quality")]
    {
        assert!(fingerprint.is_nfc_of_content("h\u{e3}lf"));
        assert!(!fingerprint.is_nfc_of_content("hxlf"));
    }
}

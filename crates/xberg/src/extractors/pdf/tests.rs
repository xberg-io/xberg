use super::*;
#[cfg(feature = "ocr")]
use crate::core::config::OcrQualityThresholds;
use crate::types::internal::ElementSource;
#[cfg(all(feature = "pdf", feature = "ocr"))]
use serial_test::serial;

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn test_table_label(table: &crate::types::Table) -> &str {
    table
        .cells
        .first()
        .and_then(|row| row.first())
        .map(String::as_str)
        .unwrap_or("")
}

#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
mod formula_insertion_tests {
    use super::*;
    use crate::core::config::OutputFormat;
    use crate::types::document_structure::NodeContent;
    use crate::types::internal::{Relationship, RelationshipKind, RelationshipTarget};

    #[test]
    fn formula_evidence_uses_cli_full_format_for_both_outcomes() {
        let log = tempfile::NamedTempFile::new().unwrap();
        let subscriber = tracing_subscriber::fmt()
            .with_env_filter("info,xberg::extractors::pdf::formula_evidence=debug")
            .with_writer(log.reopen().unwrap())
            .with_ansi(false)
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            let _extract = tracing::info_span!("extract_file", xberg.operation = "extract_file").entered();
            let _pipeline = tracing::info_span!("xberg.pipeline", xberg.pipeline.stage = "extraction").entered();
            trace_formula_recognition(1, 2, 0);
            trace_formula_recognition(2, 0, 3);
            trace_formula_recognition(3, 0, 0);
        });

        let log = std::fs::read_to_string(log.path()).unwrap();
        let events: Vec<_> = log.lines().map(|line| line.split_once(" DEBUG ").unwrap().1).collect();
        let prefix = concat!(
            "extract_file{xberg.operation=\"extract_file\"}:xberg.pipeline{xberg.pipeline.stage=\"extraction\"}: ",
            "xberg::extractors::pdf::formula_evidence: native PDF formula recognition applied"
        );
        assert_eq!(
            events,
            [
                format!("{prefix} page=1 replaced=2 synthesized=0"),
                format!("{prefix} page=2 replaced=0 synthesized=3"),
            ]
        );
    }

    fn paragraph(text: &str, page: u32) -> InternalElement {
        let mut element = InternalElement::text(ElementKind::Paragraph, text, 0).with_page(page);
        element.bbox = Some(crate::types::BoundingBox {
            x0: 0.0,
            y0: 100.0,
            x1: 100.0,
            y1: 150.0,
        });
        element
    }

    fn formula(page: u32) -> crate::types::Formula {
        crate::types::Formula {
            latex: "x^{2}+1".to_string(),
            page: Some(page),
            bbox: Some(crate::types::BoundingBox {
                x0: 0.0,
                y0: 200.0,
                x1: 100.0,
                y1: 250.0,
            }),
        }
    }

    #[test]
    fn consecutive_empty_pages_keep_all_element_ids_unique() {
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(paragraph("Source on third page", 3));
        doc.push_element(paragraph("Target on third page", 3));
        let old_ids: Vec<_> = doc.elements.iter().map(|element| element.id.clone()).collect();
        doc.push_relationship(Relationship {
            source: 0,
            target: RelationshipTarget::Index(1),
            kind: RelationshipKind::CrossReference,
        });
        insert_missing_formula_elements(&mut doc, vec![(formula(1), true), (formula(2), true)]);
        let retained: Vec<_> = doc
            .elements
            .iter()
            .filter(|element| element.page == Some(3))
            .map(|element| element.id.clone())
            .collect();
        assert_eq!(retained, old_ids);
        let relationship = &doc.relationships[0];
        assert_eq!(doc.elements[relationship.source as usize].id, old_ids[0]);
        let RelationshipTarget::Index(target) = relationship.target else {
            panic!("indexed target")
        };
        assert_eq!(doc.elements[target as usize].id, old_ids[1]);
        let unique: std::collections::BTreeSet<_> = doc.elements.iter().map(|element| element.id.to_string()).collect();
        assert_eq!(
            unique.len(),
            doc.elements.len(),
            "new page boundaries must have unique IDs"
        );
    }

    #[test]
    fn formula_above_first_page_element_stays_after_its_page_break() {
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(paragraph("First page prose", 1));
        doc.push_element(InternalElement::text(ElementKind::PageBreak, "", 0));
        doc.push_element(paragraph("Second page prose", 2));
        insert_missing_formula_elements(&mut doc, vec![(formula(2), true)]);
        let result = crate::extraction::derive::derive_extraction_result(doc, true, OutputFormat::DocTags);
        let rendered = result.formatted_content.as_deref().expect("rendered DocTags");
        let boundary = rendered.find("<page_break>").expect("existing page boundary");
        let math = rendered.find("<formula>").expect("recognized formula");
        assert!(
            boundary < math,
            "DocTags must put page-two math after the page boundary: {}",
            rendered
        );
        assert_eq!(rendered.matches("<page_break>").count(), 1);
        let structure = result.document.expect("derived structure");
        let boundary = structure
            .nodes
            .iter()
            .position(|node| matches!(node.content, NodeContent::PageBreak))
            .unwrap();
        let math = structure
            .nodes
            .iter()
            .position(|node| matches!(node.content, NodeContent::Formula { .. }))
            .unwrap();
        assert!(boundary < math);
        assert_eq!(structure.nodes[math].page, Some(2));
        assert!(rendered.contains("Second page prose"));
    }

    fn list_document(start_page: Option<u32>, first_item_above_math: bool, ordered: bool) -> InternalDocument {
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(paragraph("First page prose", 1));
        doc.push_element(InternalElement::text(ElementKind::PageBreak, "", 0));
        let mut start = InternalElement::text(ElementKind::ListStart { ordered }, "", 0);
        start.page = start_page;
        doc.push_element(start);
        for (index, text) in ["First retained item", "Second retained item"].into_iter().enumerate() {
            let mut item = paragraph(text, 2);
            item.kind = ElementKind::ListItem { ordered };
            item.depth = 1;
            if index == 0 && first_item_above_math {
                item.bbox = Some(crate::types::BoundingBox {
                    x0: 0.0,
                    y0: 300.0,
                    x1: 100.0,
                    y1: 350.0,
                });
            }
            doc.push_element(item);
        }
        doc.push_element(InternalElement::text(ElementKind::ListEnd, "", 0));
        doc
    }

    fn assert_formula_list_integrity(doc: InternalDocument, math_after_list: bool, ordered: bool) {
        let result = crate::extraction::derive::derive_extraction_result(doc, true, OutputFormat::Markdown);
        let rendered = result.formatted_content.as_deref().expect("rendered Markdown");
        let first = rendered.find("First retained item").expect("first item retained");
        let second = rendered.find("Second retained item").expect("second item retained");
        let math = rendered.find("x^{2}+1").expect("math retained");
        assert_eq!(
            first < math,
            math_after_list,
            "container-boundary placement: {rendered}"
        );
        assert!(first < second, "existing item order must be retained: {rendered}");
        assert_eq!(
            second < math,
            math_after_list,
            "math must stay outside the intact list: {rendered}"
        );
        if ordered {
            assert!(
                rendered.contains("1. First retained item"),
                "first ordinal retained: {rendered}"
            );
            assert!(
                rendered.contains("2. Second retained item"),
                "second ordinal retained: {rendered}"
            );
        }
        let structure = result.document.expect("derived structure");
        let items: Vec<_> = structure
            .nodes
            .iter()
            .filter(|node| matches!(node.content, NodeContent::ListItem { .. }))
            .collect();
        assert_eq!(items.len(), 2);
        for item in items {
            let parent = item.parent.expect("every original item retains a list parent");
            assert!(matches!(
                structure.nodes[parent.0 as usize].content,
                NodeContent::List { .. }
            ));
        }
        let math = structure
            .nodes
            .iter()
            .find(|node| matches!(node.content, NodeContent::Formula { .. }))
            .unwrap();
        assert_eq!(
            math.parent, None,
            "no source evidence assigns standalone detected math to a list item"
        );
        assert_eq!(
            structure
                .nodes
                .iter()
                .filter(|node| matches!(node.content, NodeContent::List { .. }))
                .count(),
            1,
            "the original list must not be split"
        );
        for list in structure
            .nodes
            .iter()
            .filter(|node| matches!(node.content, NodeContent::List { .. }))
        {
            assert!(!list.children.is_empty(), "the original list must retain its children");
            assert!(
                list.children
                    .iter()
                    .all(|index| matches!(structure.nodes[index.0 as usize].content, NodeContent::ListItem { .. }))
            );
        }
    }

    #[test]
    fn formula_between_list_items_preserves_both_items_container_ownership() {
        let mut doc = list_document(None, true, false);
        insert_missing_formula_elements(&mut doc, vec![(formula(2), true)]);
        assert_formula_list_integrity(doc, true, false);
    }

    #[test]
    fn formula_above_page_attributed_list_start_keeps_container_ownership() {
        let mut doc = list_document(Some(2), false, false);
        insert_missing_formula_elements(&mut doc, vec![(formula(2), true)]);
        assert_formula_list_integrity(doc, false, false);
    }

    #[test]
    fn formula_between_ordered_items_preserves_single_list_and_numbering() {
        let mut doc = list_document(Some(2), true, true);
        insert_missing_formula_elements(&mut doc, vec![(formula(2), true)]);
        assert_formula_list_integrity(doc, true, true);
    }

    #[test]
    fn formulas_deferred_after_one_container_keep_recognition_order() {
        let mut doc = list_document(Some(2), true, true);
        let first = formula(2);
        let mut second = formula(2);
        second.latex = "y^{2}+1".to_string();
        second.bbox = Some(crate::types::BoundingBox {
            x0: 0.0,
            y0: 160.0,
            x1: 100.0,
            y1: 190.0,
        });
        doc.formulas = vec![first.clone(), second.clone()];
        let side_channel = serde_json::to_value(&doc.formulas).unwrap();
        insert_missing_formula_elements(&mut doc, vec![(first, true), (second, true)]);
        assert_eq!(serde_json::to_value(&doc.formulas).unwrap(), side_channel);
        assert_formula_list_integrity(doc.clone(), true, true);
        let result = crate::extraction::derive::derive_extraction_result(doc, true, OutputFormat::Markdown);
        assert_eq!(serde_json::to_value(&result.formulas).unwrap(), side_channel);
        let rendered = result.formatted_content.as_deref().expect("rendered Markdown");
        let first = rendered.find("x^{2}+1").expect("first recognized formula");
        let second = rendered.find("y^{2}+1").expect("second recognized formula");
        assert!(
            first < second,
            "shared-boundary insertion must retain recognition order: {rendered}"
        );
        let structure = result.document.expect("derived structure");
        let formulas: Vec<_> = structure
            .nodes
            .iter()
            .filter_map(|node| match &node.content {
                NodeContent::Formula { text } => {
                    assert_eq!(node.parent, None);
                    assert_eq!(node.page, Some(2));
                    Some(text.as_str())
                }
                _ => None,
            })
            .collect();
        assert_eq!(formulas, ["x^{2}+1", "y^{2}+1"]);
    }

    #[test]
    fn deferred_formula_batch_keeps_original_following_formula_after_new_math() {
        let mut doc = list_document(Some(2), true, true);
        let mut original = InternalElement::text(ElementKind::Formula, "c^{2}+1", 0).with_page(2);
        original.bbox = Some(crate::types::BoundingBox {
            x0: 0.0,
            y0: 0.0,
            x1: 100.0,
            y1: 50.0,
        });
        let original_id = original.id.clone();
        doc.push_element(original);
        insert_missing_formula_elements(&mut doc, vec![(formula(2), true)]);
        assert_formula_list_integrity(doc.clone(), true, true);
        assert_eq!(
            doc.elements
                .iter()
                .find(|element| element.text == "c^{2}+1")
                .unwrap()
                .id,
            original_id
        );
        let result = crate::extraction::derive::derive_extraction_result(doc, true, OutputFormat::Markdown);
        let rendered = result.formatted_content.as_deref().expect("rendered Markdown");
        let recognized = rendered.find("x^{2}+1").expect("new recognized formula");
        let original = rendered.find("c^{2}+1").expect("original formula");
        assert!(
            recognized < original,
            "deferral must not jump over original following math: {rendered}"
        );
        let structure = result.document.expect("derived structure");
        let formulas: Vec<_> = structure
            .nodes
            .iter()
            .filter_map(|node| match &node.content {
                NodeContent::Formula { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(formulas, ["x^{2}+1", "c^{2}+1"]);
    }

    #[test]
    fn formula_inside_cross_page_container_keeps_sidechannel_and_body_unchanged() {
        let mut doc = list_document(Some(2), true, false);
        doc.elements[4].page = Some(3);
        doc.elements
            .insert(4, InternalElement::text(ElementKind::PageBreak, "", 0));
        doc.formulas.push(formula(2));
        doc.push_relationship(Relationship {
            source: 3,
            target: RelationshipTarget::Index(5),
            kind: RelationshipKind::CrossReference,
        });
        let old_elements = serde_json::to_value(&doc.elements).unwrap();
        let old_relationships = doc.relationships.clone();
        let old_formulas = serde_json::to_value(&doc.formulas).unwrap();
        insert_missing_formula_elements(&mut doc, vec![(formula(2), true)]);
        assert_eq!(
            serde_json::to_value(&doc.elements).unwrap(),
            old_elements,
            "ambiguous cross-page ownership must not alter body, IDs, or geometry"
        );
        assert_eq!(doc.relationships, old_relationships);
        assert_eq!(serde_json::to_value(&doc.formulas).unwrap(), old_formulas);
        assert_eq!(doc.processing_warnings.len(), 1);
        assert_eq!(doc.processing_warnings[0].source, "formula_recognition");
        assert!(
            doc.processing_warnings[0]
                .message
                .contains("same-page container boundary")
        );
    }

    #[test]
    fn formula_before_first_list_item_stays_outside_the_list() {
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(paragraph("First page prose", 1));
        doc.push_element(InternalElement::text(ElementKind::PageBreak, "", 0));
        doc.push_element(InternalElement::text(ElementKind::ListStart { ordered: false }, "", 0));
        for text in ["First retained item", "Second retained item"] {
            let mut item = paragraph(text, 2);
            item.kind = ElementKind::ListItem { ordered: false };
            item.depth = 1;
            doc.push_element(item);
        }
        doc.push_element(InternalElement::text(ElementKind::ListEnd, "", 0));
        insert_missing_formula_elements(&mut doc, vec![(formula(2), true)]);
        let result = crate::extraction::derive::derive_extraction_result(doc, true, OutputFormat::Markdown);
        let rendered = result.formatted_content.as_deref().expect("rendered Markdown");
        let math = rendered.find("x^{2}+1").expect("rendered math");
        assert!(math < rendered.find("- First retained item").expect("first list item"));
        assert!(
            rendered.contains("- Second retained item"),
            "both items must remain in the list: {}",
            rendered
        );
        let structure = result.document.expect("derived structure");
        let math = structure
            .nodes
            .iter()
            .find(|node| matches!(node.content, NodeContent::Formula { .. }))
            .unwrap();
        assert_eq!(math.parent, None);
        let list = structure
            .nodes
            .iter()
            .find(|node| matches!(node.content, NodeContent::List { .. }))
            .unwrap();
        assert_eq!(list.children.len(), 2, "the existing list must retain both children");
        assert!(
            list.children
                .iter()
                .all(|index| matches!(structure.nodes[index.0 as usize].content, NodeContent::ListItem { .. }))
        );
    }
}

#[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[tokio::test(flavor = "current_thread")]
async fn native_pdf_blocking_phase_does_not_starve_the_timeout_driver() {
    let work = spawn_pdf_blocking(|| {
        std::thread::sleep(std::time::Duration::from_millis(100));
        Ok::<_, crate::XbergError>(())
    });

    let result = tokio::time::timeout(std::time::Duration::from_millis(10), work).await;

    assert!(
        result.is_err(),
        "the timeout must fire while native PDF work is still running"
    );
}

#[cfg(feature = "pdf")]
#[test]
fn native_pdf_blocking_phase_stops_when_cancelled() {
    let token = crate::cancellation::CancellationToken::new();
    token.cancel();
    let config = ExtractionConfig {
        runtime: crate::core::config::ExtractionRuntime::with_token(token),
        ..Default::default()
    };

    let error = ensure_pdf_not_cancelled(&config).expect_err("cancelled native PDF work must stop");

    assert!(matches!(error, crate::XbergError::Cancelled));
}

#[cfg(feature = "pdf")]
#[test]
fn a_failure_of_a_cancelled_extraction_is_reported_as_cancellation() {
    let failure = || Err::<(), _>(crate::XbergError::parsing("the engine stopped".to_string()));
    let token = crate::cancellation::CancellationToken::new();
    let config = ExtractionConfig {
        runtime: crate::core::config::ExtractionRuntime {
            cancel_token: Some(token.clone()),
            ..Default::default()
        },
        ..Default::default()
    };

    let live = report_cancellation(failure(), &config).expect_err("the failure is kept");
    assert!(matches!(live, crate::XbergError::Parsing { .. }), "{live:?}");

    token.cancel();
    let cancelled = report_cancellation(failure(), &config).expect_err("cancelled");
    assert!(matches!(cancelled, crate::XbergError::Cancelled), "{cancelled:?}");
    let partial = report_cancellation(Ok(()), &config).expect_err("cancelled");
    assert!(matches!(partial, crate::XbergError::Cancelled), "{partial:?}");
}

#[cfg(feature = "pdf")]
#[test]
fn should_suppress_extracted_pdf_metadata_when_disabled() {
    let mut metadata = Metadata {
        output_format: Some("markdown".to_string()),
        ..Default::default()
    };
    let extracted = crate::pdf::metadata::PdfExtractionMetadata {
        title: Some("Document title".to_string()),
        subject: Some("Document subject".to_string()),
        authors: Some(vec!["Author".to_string()]),
        keywords: Some(vec!["keyword".to_string()]),
        created_at: Some("2026-01-01".to_string()),
        modified_at: Some("2026-01-02".to_string()),
        created_by: Some("Producer".to_string()),
        pdf_specific: crate::pdf::metadata::PdfMetadata {
            page_count: Some(2),
            ..Default::default()
        },
        page_structure: Some(crate::types::PageStructure {
            total_count: 2,
            unit_type: crate::types::PageUnitType::Page,
            boundaries: None,
            pages: None,
        }),
    };

    apply_extracted_pdf_metadata(&mut metadata, extracted, false);

    assert_eq!(metadata.output_format.as_deref(), Some("markdown"));
    assert!(metadata.title.is_none());
    assert!(metadata.subject.is_none());
    assert!(metadata.authors.is_none());
    assert!(metadata.keywords.is_none());
    assert!(metadata.created_at.is_none());
    assert!(metadata.modified_at.is_none());
    assert!(metadata.created_by.is_none());
    assert!(metadata.pages.is_none());
    assert!(metadata.format.is_none());
}

#[cfg(feature = "pdf")]
#[tokio::test]
async fn should_validate_direct_pdf_config_before_opening_document() {
    let config = ExtractionConfig {
        pdf_options: Some(crate::core::config::PdfConfig {
            top_margin_fraction: Some(f32::NAN),
            ..Default::default()
        }),
        ..Default::default()
    };

    let error = PdfExtractor::new()
        .extract_content(b"not a PDF", "application/pdf", &config)
        .await
        .expect_err("invalid direct PDF config must fail before parsing");

    assert!(matches!(error, crate::XbergError::Validation { .. }));
    assert!(error.to_string().contains("top_margin_fraction"));
}

fn coverage_native_text() -> String {
    (0..OCR_MERGE_POLICY.min_native_tokens_for_structure_coverage)
        .map(|index| format!("token{index}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// `ExtractedDocument.pages` is derived from `element.page`, so a flat document with no
/// page tags yields `pages: None` -- which a caller cannot distinguish from "this
/// document has no pages". Reported against a 16-page scanned PDF where native mode
/// returned 16 pages and enabling OCR returned `None`, so `list(doc.pages)` raised
/// TypeError on the very mode that exists to give per-page OCR routing.
#[test]
fn should_tag_flat_document_paragraphs_with_their_page_numbers() {
    let text = "Page one body.\n\nPage two body.\n\nPage three body.";
    let first = text.find("Page two").expect("page two");
    let second = text.find("Page three").expect("page three");
    let boundaries = vec![
        crate::types::PageBoundary {
            byte_start: 0,
            byte_end: first,
            page_number: 1,
        },
        crate::types::PageBoundary {
            byte_start: first,
            byte_end: second,
            page_number: 2,
        },
        crate::types::PageBoundary {
            byte_start: second,
            byte_end: text.len(),
            page_number: 3,
        },
    ];

    let doc = flat_pdf_document(text, "application/pdf", Some(&boundaries));

    assert_eq!(doc.elements.len(), 3, "one paragraph per page");
    assert_eq!(
        doc.elements.iter().map(|e| e.page).collect::<Vec<_>>(),
        vec![Some(1), Some(2), Some(3)],
        "every paragraph must carry the page its content is on"
    );
}

/// Without boundaries the pre-existing untagged behaviour stands, so a caller that has
/// no page information is no worse off than before.
#[test]
fn should_leave_flat_document_untagged_when_no_boundaries_are_available() {
    let doc = flat_pdf_document("Only body.\n\nSecond para.", "application/pdf", None);

    assert_eq!(doc.elements.len(), 2);
    assert!(
        doc.elements.iter().all(|e| e.page.is_none()),
        "no boundaries means no page attribution, not a guessed one"
    );
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn fallback_ocr_spans_accept_repeated_pages_with_one_ordered_placement() {
    let text = "Préface\nReport\nReport\nEpilogue";
    let pages = ["Report", "", "Report"].map(str::to_string);
    let spans = boundaries_for_ocr_output(
        ExtractionMethod::Ocr,
        text,
        None,
        None,
        Some(&pages),
        &Default::default(),
    )
    .expect("the two nonempty pages have one ordered placement");
    let first_start = "Préface\n".len();
    let first_end = first_start + pages[0].len();
    let second_start = first_end + "\n".len();

    assert_eq!(
        spans
            .iter()
            .map(|b| (b.page_number, b.byte_start, b.byte_end))
            .collect::<Vec<_>>(),
        vec![
            (1, first_start, first_end),
            (2, first_end, first_end),
            (3, second_start, second_start + pages[2].len())
        ]
    );
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn fallback_ocr_spans_leave_a_transcript_with_a_preamble_substring_untagged() {
    let text = "Préface: Reporting summary\nReport\nSecond page";
    let pages = ["Report", "Second page"].map(str::to_string);
    let spans = boundaries_for_ocr_output(
        ExtractionMethod::Ocr,
        text,
        None,
        None,
        Some(&pages),
        &Default::default(),
    );

    assert!(spans.is_none());
    let doc = flat_pdf_document(text, "application/pdf", spans.as_deref());
    assert_eq!(doc.elements.len(), 1);
    assert_eq!(doc.elements[0].text, text);
    assert_eq!(doc.elements[0].page, None);
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn fallback_ocr_spans_reject_ambiguous_complete_and_overlapping_matches() {
    let repeated_pages = ["Report", "Second page"].map(str::to_string);
    assert!(ordered_ocr_page_spans("Report\nReport\nSecond page", &repeated_pages).is_none());

    let overlapping_page = ["ababa"].map(str::to_string);
    assert!(ordered_ocr_page_spans("abababa", &overlapping_page).is_none());
}

#[test]
fn should_fall_back_to_native_text_when_structure_drops_substantial_content() {
    let native_text = coverage_native_text();
    let represented = native_text.split_whitespace().take(13).collect::<Vec<_>>().join(" ");
    let mut structured = InternalDocument::new("pdf");
    structured.push_element(InternalElement::text(ElementKind::Heading { level: 1 }, represented, 0));

    let (selected, is_structured) = select_native_pdf_document(&native_text, "application/pdf", Some(structured), None);

    assert!(!is_structured);
    assert_eq!(selected.elements.len(), 1);
    assert_eq!(selected.elements[0].text, native_text);
}

#[test]
fn should_keep_structure_when_native_token_coverage_meets_floor() {
    let native_text = coverage_native_text();
    let represented = native_text.split_whitespace().take(14).collect::<Vec<_>>().join(" ");
    let mut structured = InternalDocument::new("pdf");
    structured.push_element(InternalElement::text(ElementKind::Heading { level: 1 }, represented, 0));

    let (selected, is_structured) = select_native_pdf_document(&native_text, "application/pdf", Some(structured), None);

    assert!(is_structured);
    assert!(matches!(selected.elements[0].kind, ElementKind::Heading { level: 1 }));
}

fn native_text_with_bullet_glyphs() -> String {
    (0..OCR_MERGE_POLICY.min_native_tokens_for_structure_coverage)
        .map(|index| format!("\u{2022} word{index} \u{2011}"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn should_keep_structure_when_it_only_drops_bullet_and_dash_glyphs() {
    let native_text = native_text_with_bullet_glyphs();
    let words = (0..OCR_MERGE_POLICY.min_native_tokens_for_structure_coverage)
        .map(|index| format!("word{index}"))
        .collect::<Vec<_>>()
        .join(" ");
    let mut structured = InternalDocument::new("pdf");
    structured.push_element(InternalElement::text(ElementKind::Heading { level: 1 }, words, 0));

    let (_, is_structured) = select_native_pdf_document(&native_text, "application/pdf", Some(structured), None);

    assert!(is_structured);
}

#[test]
fn should_fall_back_when_words_are_missing_despite_ignored_bullet_glyphs() {
    let native_text = native_text_with_bullet_glyphs();
    let words = (0..OCR_MERGE_POLICY.min_native_tokens_for_structure_coverage / 2)
        .map(|index| format!("word{index}"))
        .collect::<Vec<_>>()
        .join(" ");
    let mut structured = InternalDocument::new("pdf");
    structured.push_element(InternalElement::text(ElementKind::Heading { level: 1 }, words, 0));

    let (selected, is_structured) = select_native_pdf_document(&native_text, "application/pdf", Some(structured), None);

    assert!(!is_structured);
    assert_eq!(selected.elements[0].text, native_text);
}

fn words_text(count: usize) -> String {
    (0..count)
        .map(|index| format!("word{index}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// A page of equations: the native text writes each as `$$..$$` TeX the structure rebuilt another way.
#[test]
fn should_keep_structure_when_native_text_only_adds_its_own_math_tokens() {
    let words = words_text(OCR_MERGE_POLICY.min_native_tokens_for_structure_coverage);
    let equations = (0..OCR_MERGE_POLICY.min_native_tokens_for_structure_coverage)
        .map(|index| format!("$$({index}x+1)(x-{index})(x^{{2}}+3)$$"))
        .collect::<Vec<_>>()
        .join(" ");
    let native_text = format!("{words} {equations}");
    let mut structured = InternalDocument::new("pdf");
    structured.push_element(InternalElement::text(ElementKind::Paragraph, words, 0));

    let (_, is_structured) = select_native_pdf_document(&native_text, "application/pdf", Some(structured), None);

    assert!(is_structured);
}

/// The same page with prose words missing from the structure still falls back to the native text.
#[test]
fn should_fall_back_when_prose_is_missing_beside_native_math() {
    let words = words_text(OCR_MERGE_POLICY.min_native_tokens_for_structure_coverage);
    let native_text = format!("{words} $$x^{{2}}+1$$");
    let mut structured = InternalDocument::new("pdf");
    structured.push_element(InternalElement::text(
        ElementKind::Paragraph,
        words_text(OCR_MERGE_POLICY.min_native_tokens_for_structure_coverage / 2),
        0,
    ));

    let (_, is_structured) = select_native_pdf_document(&native_text, "application/pdf", Some(structured), None);

    assert!(!is_structured);
}

/// A lone `$` (a price) opens no math: the words after it still count.
#[test]
fn should_count_words_after_an_unpaired_dollar() {
    assert_eq!(without_math_spans("cost $5 and more"), "cost $5 and more");
    assert_eq!(without_math_spans("a $x^{2}$ b $$y$$ c"), "a   b   c");
}

/// A borrowed token key is equal to, and hashes like, the `str::to_lowercase` of its word,
/// including where lowercasing is not per-character ASCII: final sigma, dotted capital I and the
/// Kelvin sign.
#[test]
fn pdf_token_keys_match_the_lowercased_tokens() {
    let text = "Coverage COVERAGE coverage ΟΔΟΣ οδος İstanbul \u{212A}elvin Été été naïve — (Title), 42 \
                SupercalifragilisticExpialidociousAndMore supercalifragilisticexpialidociousandmore \
                supercalifragilisticexpialidociousandmost \
                ÜBERSCHALLGESCHWINDIGKEITSFLUGZEUGINGENIEUR überschallgeschwindigkeitsflugzeugingenieur";
    let keys = pdf_token_keys(text).collect::<Vec<_>>();
    let lowered = normalized_pdf_tokens(text).collect::<Vec<_>>();
    let expected = text
        .split_whitespace()
        .map(|word| {
            word.trim_matches(|character: char| character.is_ascii_punctuation())
                .to_lowercase()
        })
        .filter(|word| word.chars().any(char::is_alphanumeric))
        .collect::<Vec<_>>();

    assert_eq!(lowered, expected);
    assert_eq!(keys.len(), expected.len());
    let hasher = ahash::RandomState::new();
    for (key, word) in keys.iter().zip(&expected) {
        let owned = PdfToken::Lowered(word.clone());
        assert!(*key == owned, "{word}");
        assert_eq!(hasher.hash_one(key), hasher.hash_one(&owned), "{word}");
    }
    assert!(keys[0] == keys[1] && keys[1] == keys[2]);
    assert!(keys[3] == keys[4], "ΟΔΟΣ lowercases to the final-sigma spelling");
    assert!(keys[0] != keys[3]);

    // ~keep Words past PDF_TOKEN_HASH_CHUNK bytes hash over more than one chunk.
    for long in &keys[12..] {
        assert!(long.stored().len() > PDF_TOKEN_HASH_CHUNK, "{}", long.stored());
    }
    assert!(matches!(keys[15], PdfToken::Lowered(_)) && matches!(keys[16], PdfToken::Raw(_)));
    for (left, right) in [(12, 13), (15, 16)] {
        assert!(keys[left] == keys[right], "{}", keys[left].stored());
        assert_eq!(hasher.hash_one(&keys[left]), hasher.hash_one(&keys[right]));
    }
    assert!(
        keys[13] != keys[14],
        "a difference past the first chunk keeps tokens apart"
    );
}

/// With no VLM, a table is checked against the text on whitespace words: a value written with inline math is
/// not its loose words, so the table is still added (a region answer's finer words would call it represented).
#[test]
fn should_add_a_table_whose_values_the_text_writes_as_inline_math() {
    let mut doc = InternalDocument::new("pdf");
    doc.push_element(InternalElement::text(
        ElementKind::Paragraph,
        "$hm^{2}$ 18,100$^{5}$ north south east west",
        0,
    ));
    doc.push_table(crate::types::Table {
        cells: vec![
            ["hm 2", "5 18,100", "north south", "east west"]
                .map(str::to_string)
                .to_vec(),
        ],
        ..Default::default()
    });

    inject_unrepresented_table_elements(&mut doc, true, |_| ElementSource::Native);

    let added = doc.elements.get(1).map(|element| &element.kind);
    assert!(
        matches!(added, Some(ElementKind::Table { table_index: 0 })),
        "{added:?}"
    );
}

/// The number of table elements added when one paragraph holds every word of one table.
fn table_elements_added(
    element_page: Option<u32>,
    element_source: Option<ElementSource>,
    table_page: u32,
    table_source: ElementSource,
) -> usize {
    let mut doc = InternalDocument::new("pdf");
    let mut paragraph = InternalElement::text(
        ElementKind::Paragraph,
        "alpha bravo charlie delta echo foxtrot golf hotel",
        0,
    );
    paragraph.page = element_page;
    paragraph.source = element_source;
    doc.push_element(paragraph);
    doc.push_table(crate::types::Table {
        cells: vec![
            ["alpha", "bravo", "charlie", "delta"].map(str::to_string).to_vec(),
            ["echo", "foxtrot", "golf", "hotel"].map(str::to_string).to_vec(),
        ],
        page_number: table_page,
        ..Default::default()
    });

    inject_unrepresented_table_elements(&mut doc, true, |_| table_source);

    doc.elements
        .iter()
        .filter(|element| matches!(element.kind, ElementKind::Table { .. }))
        .count()
}

#[test]
fn should_add_a_table_whose_words_sit_only_on_another_page() {
    let added = table_elements_added(Some(1), Some(ElementSource::Native), 2, ElementSource::Native);

    assert_eq!(added, 1);
}

#[test]
fn should_add_an_ocr_table_whose_words_sit_in_native_text_without_a_page() {
    let added = table_elements_added(None, Some(ElementSource::Native), 1, ElementSource::Ocr);

    assert_eq!(added, 1);
}

#[test]
fn should_not_repeat_an_ocr_table_that_native_text_of_its_page_holds() {
    let added = table_elements_added(Some(2), Some(ElementSource::Native), 2, ElementSource::Ocr);

    assert_eq!(added, 0);
}

#[test]
fn should_not_repeat_a_table_that_untagged_text_without_a_page_holds() {
    let added = table_elements_added(None, None, 1, ElementSource::Ocr);

    assert_eq!(added, 0);
}

#[test]
fn should_not_repeat_a_native_table_that_an_ocr_read_without_a_page_holds() {
    let added = table_elements_added(None, Some(ElementSource::Ocr), 1, ElementSource::Native);

    assert_eq!(added, 0);
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn should_tag_each_flat_paragraph_of_a_mixed_document_with_its_read() {
    let replacements = ahash::AHashMap::from([(2, "read words".to_string())]);
    let boundaries = [
        crate::types::PageBoundary {
            byte_start: 0,
            byte_end: 11,
            page_number: 1,
        },
        crate::types::PageBoundary {
            byte_start: 13,
            byte_end: 23,
            page_number: 2,
        },
    ];

    let (document, _, _) = select_pdf_document(
        ExtractionMethod::Mixed,
        "layer words\n\nread words",
        "application/pdf",
        None,
        None,
        Some(&replacements),
        None,
        Some(&boundaries),
        &crate::core::config::OutputFormat::Plain,
    );

    let sources: Vec<_> = document.elements.iter().map(|element| element.source).collect();
    assert_eq!(sources, [Some(ElementSource::Native), Some(ElementSource::Ocr)]);
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn should_tag_the_merged_elements_of_a_mixed_native_document_with_their_reads() {
    let mut native = InternalDocument::new("pdf");
    native.push_element(InternalElement::text(ElementKind::Paragraph, "layer words", 0).with_page(1));
    native.push_element(InternalElement::text(ElementKind::Paragraph, "stale words", 0).with_page(2));
    let replacements = ahash::AHashMap::from([(2, "read words".to_string())]);

    let (document, _, _) = select_pdf_document(
        ExtractionMethod::Mixed,
        "layer words\n\nread words",
        "application/pdf",
        Some(native),
        None,
        Some(&replacements),
        None,
        None,
        &crate::core::config::OutputFormat::Plain,
    );

    let sources: Vec<_> = document
        .elements
        .iter()
        .filter(|element| !matches!(element.kind, ElementKind::PageBreak))
        .map(|element| (element.text.as_str(), element.source))
        .collect();
    assert_eq!(
        sources,
        [
            ("layer words", Some(ElementSource::Native)),
            ("read words", Some(ElementSource::Ocr)),
        ]
    );
}

/// Two text pages and a third page whose only text is a free-text annotation.
#[cfg(feature = "pdf")]
fn two_text_pages_and_an_annotation_page_pdf(annotation_text: &str) -> Vec<u8> {
    use lopdf::content::{Content, Operation};
    use lopdf::{Document, Object, Stream, dictionary};

    let mut document = Document::with_version("1.5");
    let pages_id = document.new_object_id();
    let font_id = document.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
    });
    let page_texts = [
        "Healthy native prose fills the first page of this ordinary document",
        "The original native words stay on the second page",
        "",
    ];
    let page_ids: Vec<_> = page_texts
        .iter()
        .map(|text| {
            let content = Content {
                operations: vec![
                    Operation::new("BT", vec![]),
                    Operation::new("Tf", vec!["F1".into(), 12.into()]),
                    Operation::new("Td", vec![72.into(), 400.into()]),
                    Operation::new("Tj", vec![Object::string_literal(*text)]),
                    Operation::new("ET", vec![]),
                ],
            };
            let content_id = document.add_object(Stream::new(
                dictionary! {},
                content.encode().expect("fixture page content must encode"),
            ));
            document.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => pages_id,
                "Contents" => content_id,
                "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
                "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            })
        })
        .collect();
    let annotation = document.add_object(dictionary! {
        "Type" => "Annot",
        "Subtype" => "FreeText",
        "Rect" => vec![10.into(), 10.into(), 250.into(), 35.into()],
        "Contents" => Object::string_literal(annotation_text),
    });
    document
        .get_object_mut(page_ids[2])
        .and_then(Object::as_dict_mut)
        .expect("third page dictionary")
        .set("Annots", vec![Object::Reference(annotation)]);
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => page_ids.into_iter().map(Object::Reference).collect::<Vec<_>>(),
            "Count" => 3,
        }),
    );
    let catalog_id = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    document.trailer.set("Root", catalog_id);

    let mut bytes = Vec::new();
    document.save_to(&mut bytes).expect("annotation fixture must serialize");
    bytes
}

#[cfg(feature = "pdf")]
#[tokio::test]
async fn should_tag_an_appended_annotation_paragraph_as_native() {
    const ANNOTATION: &str = "Recovered annotation on the third page";
    let config = ExtractionConfig {
        use_cache: false,
        ocr_mode: crate::OcrMode::Disabled,
        output_format: crate::core::config::OutputFormat::Markdown,
        ..Default::default()
    };

    let document = PdfExtractor::new()
        .extract_content(
            &two_text_pages_and_an_annotation_page_pdf(ANNOTATION),
            "application/pdf",
            &config,
        )
        .await
        .expect("native extraction succeeds");

    // Only the structured document emits page breaks; the flat one already holds the annotation. ~keep
    assert!(
        document
            .elements
            .iter()
            .any(|element| matches!(element.kind, ElementKind::PageBreak)),
        "{:?}",
        document.elements
    );
    let annotation_sources: Vec<_> = document
        .elements
        .iter()
        .filter(|element| element.text == ANNOTATION)
        .map(|element| element.source)
        .collect();
    assert_eq!(annotation_sources, [Some(ElementSource::Native)]);
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn should_tag_the_elements_of_a_native_or_ocr_document_with_its_read() {
    for (method, expected) in [
        (ExtractionMethod::Native, ElementSource::Native),
        (ExtractionMethod::Ocr, ElementSource::Ocr),
    ] {
        let (document, _, _) = select_pdf_document(
            method,
            "first words\n\nsecond words",
            "application/pdf",
            None,
            None,
            None,
            None,
            None,
            &crate::core::config::OutputFormat::Plain,
        );

        let sources: Vec<_> = document.elements.iter().map(|element| element.source).collect();
        assert_eq!(sources, [Some(expected), Some(expected)]);
    }
}

#[cfg(all(feature = "liter-llm", feature = "layout-detection"))]
#[test]
fn should_tag_the_elements_of_a_region_answer_as_vlm() {
    for markdown in ["a description", "| a | b |\n| --- | --- |\n| 1 | 2 |"] {
        let mut document = InternalDocument::new("pdf");

        region_vlm::inject_region_results(
            &mut document,
            vec![region_vlm::RegionVlmResult {
                page_index: 0,
                markdown: markdown.to_string(),
                hint: crate::pdf::structure::types::LayoutHint {
                    class_name: crate::pdf::structure::types::LayoutHintClass::Table,
                    confidence: 0.9,
                    left: 50.0,
                    bottom: 600.0,
                    right: 400.0,
                    top: 750.0,
                },
            }],
            None,
        );

        let sources: Vec<_> = document.elements.iter().map(|element| element.source).collect();
        assert_eq!(sources, [Some(ElementSource::Vlm)], "{markdown:?}");
    }
}

/// Two occurrences of a native token are backed by one represented occurrence only once.
#[test]
fn structure_coverage_consumes_one_represented_occurrence_per_native_token() {
    let words = words_text(OCR_MERGE_POLICY.min_native_tokens_for_structure_coverage);
    let native_text = format!("{words} word0");
    let mut structured = InternalDocument::new("pdf");
    structured.push_element(InternalElement::text(ElementKind::Paragraph, words, 0));

    let native_token_count = OCR_MERGE_POLICY.min_native_tokens_for_structure_coverage + 1;
    assert_eq!(
        structured_native_token_coverage(&structured, &native_text),
        Some(OCR_MERGE_POLICY.min_native_tokens_for_structure_coverage as f64 / native_token_count as f64)
    );
}

#[test]
fn should_count_table_cells_as_structured_native_text() {
    let native_text = coverage_native_text();
    let mut structured = InternalDocument::new("pdf");
    structured.tables.push(crate::types::Table {
        cells: vec![native_text.split_whitespace().map(str::to_string).collect()],
        ..Default::default()
    });

    let (_, is_structured) = select_native_pdf_document(&native_text, "application/pdf", Some(structured), None);

    assert!(is_structured);
}

#[test]
fn should_not_apply_structure_coverage_gate_to_trivial_native_text() {
    let mut structured = InternalDocument::new("pdf");
    structured.push_element(InternalElement::text(ElementKind::Heading { level: 1 }, "Title", 0));

    let (selected, is_structured) =
        select_native_pdf_document("Title and body", "application/pdf", Some(structured), None);

    assert!(is_structured);
    assert!(matches!(selected.elements[0].kind, ElementKind::Heading { level: 1 }));
}

#[cfg(all(feature = "pdf", feature = "layout-detection"))]
fn gate_decision(run_layout: bool) -> crate::pdf::layout_gate::PageGateDecision {
    crate::pdf::layout_gate::PageGateDecision {
        run_layout,
        reason: if run_layout {
            crate::pdf::layout_gate::GateReason::TableText
        } else {
            crate::pdf::layout_gate::GateReason::PlainText
        },
    }
}

/// Gate-skipped pages carry placeholder rasters; any skip must refuse
/// raster reuse so OCR never reads a blank square.
#[cfg(all(
    feature = "pdf",
    feature = "layout-detection",
    any(feature = "ocr", feature = "ocr-pipeline")
))]
#[test]
fn markdown_layout_rasters_are_reusable_only_when_ungated_and_unrotated() {
    assert!(markdown_layout_reusable_for_ocr(None, &[]));
    assert!(markdown_layout_reusable_for_ocr(
        Some(&[gate_decision(true), gate_decision(true)]),
        &[0, 0]
    ));
    assert!(!markdown_layout_reusable_for_ocr(
        Some(&[gate_decision(true), gate_decision(false)]),
        &[0, 0]
    ));
    for rotation in [90, 180, 270] {
        assert!(!markdown_layout_reusable_for_ocr(None, &[rotation]));
    }
}

#[cfg(all(
    feature = "pdf",
    feature = "layout-detection",
    any(feature = "ocr", feature = "ocr-pipeline")
))]
#[test]
fn gated_markdown_layout_pages_stay_usable_for_native_unless_rotated() {
    let gated = [gate_decision(true), gate_decision(false)];
    assert!(!markdown_layout_reusable_for_ocr(Some(&gated), &[0, 0]));
    assert!(markdown_layout_page_usable_for_native(0));
    assert!(markdown_layout_page_usable_for_native(360));
    for rotation in [90, 180, 270] {
        assert!(!markdown_layout_page_usable_for_native(rotation));
        assert!(!markdown_layout_reusable_for_ocr(None, &[0, rotation]));
    }
}

/// #4300: the structure render ignores the `images` block, while OCR renders at the DPI that
/// block asks for (#1577), so OCR reuses the structure rasters only without one.
#[cfg(all(
    feature = "pdf",
    feature = "layout-detection",
    any(feature = "ocr", feature = "ocr-pipeline")
))]
#[test]
fn markdown_layout_rasters_are_withheld_from_ocr_under_an_images_config_gh4300() {
    let content = bytes::Bytes::from(crate::pdf::render::build_minimal_pdf_with_mediabox(612.0, 792.0));
    for (images_config, reused) in [(None, true), (Some(Default::default()), false)] {
        let config = ExtractionConfig {
            images: images_config,
            ..Default::default()
        };
        let mut images = Some(vec![std::sync::Arc::new(image::RgbImage::new(10, 10))]);
        let mut detections = Some(vec![crate::layout::DetectionResult::new(10, 10, Vec::new())]);
        let mut acceleration_override = None;
        let mut rendered_pages = vec![true];
        #[cfg(any(feature = "formula-recognition", feature = "liter-llm"))]
        let mut native_only = None;

        native_routing::withhold_unreusable_layout(
            &config,
            &content,
            None,
            None,
            native_routing::MarkdownLayoutInputs {
                images: &mut images,
                detections: &mut detections,
                acceleration_override: &mut acceleration_override,
                rendered_pages: &mut rendered_pages,
                degraded_pages: &[],
                #[cfg(any(feature = "formula-recognition", feature = "liter-llm"))]
                native_only: &mut native_only,
            },
        );

        assert_eq!(images.is_some(), reused);
        assert_eq!(detections.is_some(), reused);
    }
}

/// A structure raster that left out an over-budget image is not OCR input: OCR renders its own.
#[cfg(all(
    feature = "pdf",
    feature = "layout-detection",
    any(feature = "ocr", feature = "ocr-pipeline")
))]
#[test]
fn degraded_markdown_layout_rasters_are_withheld_from_ocr() {
    let content = bytes::Bytes::from(crate::pdf::render::build_minimal_pdf_with_mediabox(612.0, 792.0));
    for (degraded_pages, reused) in [(&[][..], true), (&[0][..], false)] {
        let config = ExtractionConfig::default();
        let mut images = Some(vec![std::sync::Arc::new(image::RgbImage::new(10, 10))]);
        let mut detections = Some(vec![crate::layout::DetectionResult::new(10, 10, Vec::new())]);
        let mut acceleration_override = None;
        let mut rendered_pages = vec![true];
        #[cfg(any(feature = "formula-recognition", feature = "liter-llm"))]
        let mut native_only = None;

        native_routing::withhold_unreusable_layout(
            &config,
            &content,
            None,
            None,
            native_routing::MarkdownLayoutInputs {
                images: &mut images,
                detections: &mut detections,
                acceleration_override: &mut acceleration_override,
                rendered_pages: &mut rendered_pages,
                degraded_pages,
                #[cfg(any(feature = "formula-recognition", feature = "liter-llm"))]
                native_only: &mut native_only,
            },
        );

        assert_eq!(images.is_some(), reused, "degraded_pages={degraded_pages:?}");
        assert_eq!(detections.is_some(), reused, "degraded_pages={degraded_pages:?}");
    }
}

/// The layout rasters are held past routing only for a reader that will look at them.
#[cfg(all(
    feature = "pdf",
    feature = "layout-detection",
    feature = "formula-recognition",
    any(feature = "ocr", feature = "ocr-pipeline")
))]
#[test]
fn layout_rasters_are_kept_past_routing_only_for_a_configured_reader() {
    let mut config = ExtractionConfig::default();
    assert!(!layout_rasters_read_after_routing(&config));

    config.layout = Some(crate::core::config::LayoutDetectionConfig::default());
    assert!(!layout_rasters_read_after_routing(&config));

    config.layout = Some(crate::core::config::LayoutDetectionConfig {
        formula_model: Some(crate::core::config::layout::FormulaModel::LatexOcr),
        ..Default::default()
    });
    assert!(layout_rasters_read_after_routing(&config));
}

/// One rotated page must not withhold the other pages' layout from the native readers, and must
/// itself read as a skipped page: placeholder raster, no detections and no hints.
#[cfg(all(
    feature = "pdf",
    feature = "layout-detection",
    any(feature = "formula-recognition", feature = "liter-llm")
))]
#[test]
fn rotated_pages_alone_are_withheld_from_native_layout_readers() {
    use crate::layout::{BBox, DetectionResult, LayoutClass, LayoutDetection};
    use crate::pdf::structure::types::{LayoutHint, LayoutHintClass};
    use native_routing::usable_native_layout_inputs;

    type PageLayout = (
        Vec<std::sync::Arc<image::RgbImage>>,
        Vec<DetectionResult>,
        Vec<Vec<LayoutHint>>,
    );
    // One table region on every page, each page's raster a shade of its own.
    let layout = |pages: usize| -> PageLayout {
        let table = LayoutDetection::new(LayoutClass::Table, 0.9, BBox::new(10.0, 20.0, 190.0, 120.0));
        let hint = LayoutHint {
            class_name: LayoutHintClass::Table,
            confidence: 0.9,
            left: 7.0,
            bottom: 600.0,
            right: 590.0,
            top: 760.0,
        };
        (
            (0..pages)
                .map(|page| {
                    std::sync::Arc::new(image::RgbImage::from_pixel(
                        200,
                        300,
                        image::Rgb([10 + 40 * page as u8; 3]),
                    ))
                })
                .collect(),
            (0..pages)
                .map(|_| DetectionResult::new(200, 300, vec![table.clone()]))
                .collect(),
            (0..pages).map(|_| vec![hint.clone()]).collect(),
        )
    };
    let withhold = |rotations: &[u32]| -> Option<PageLayout> {
        let (images, detections, mut hints) = layout(rotations.len());
        let (images, detections, _) =
            usable_native_layout_inputs((Some(images), Some(detections), None), Some(&mut hints), rotations, &[])?;
        Some((images.expect("rasters"), detections.expect("detections"), hints))
    };

    let (images, detections, hints) = layout(3);
    let (kept_images, kept_detections, kept_hints) =
        withhold(&[0, 90, 0]).expect("the unrotated pages keep their layout");
    for page in [0, 2] {
        assert_eq!(kept_images[page], images[page]);
        assert_eq!(
            format!("{:?}", kept_detections[page]),
            format!("{:?}", detections[page])
        );
        assert_eq!(format!("{:?}", kept_hints[page]), format!("{:?}", hints[page]));
    }
    assert_eq!(*kept_images[1], layout_runner::render_failure_placeholder());
    assert!(kept_detections[1].detections.is_empty());
    assert!(
        kept_hints[1].is_empty(),
        "hints are cleared with the detections they pair with"
    );

    let (images, detections, hints) = layout(2);
    let (kept_images, kept_detections, kept_hints) = withhold(&[180, 0]).expect("the unrotated page keeps its layout");
    assert_eq!(kept_images[1], images[1]);
    assert_eq!(format!("{:?}", kept_detections[1]), format!("{:?}", detections[1]));
    assert_eq!(format!("{:?}", kept_hints[1]), format!("{:?}", hints[1]));
    assert_eq!(*kept_images[0], layout_runner::render_failure_placeholder());
    assert!(kept_detections[0].detections.is_empty());
    assert!(kept_hints[0].is_empty(), "a rotated first page is withheld too");

    let (images, detections, hints) = layout(2);
    let (kept_images, kept_detections, kept_hints) = withhold(&[0, 0]).expect("unrotated pages keep their layout");
    assert_eq!(kept_images, images);
    assert_eq!(format!("{kept_detections:?}"), format!("{detections:?}"));
    assert_eq!(format!("{kept_hints:?}"), format!("{hints:?}"));

    assert!(
        withhold(&[90, 270]).is_none(),
        "a document with no unrotated page restores nothing"
    );
}

/// A page rendered without an over-budget image holds blank where that image was: its crops must not
/// reach a table, formula or region reader, while the pages that rendered whole keep their layout.
#[cfg(all(
    feature = "pdf",
    feature = "layout-detection",
    any(feature = "formula-recognition", feature = "liter-llm")
))]
#[test]
fn image_omitted_pages_are_withheld_from_native_layout_readers() {
    use crate::layout::{BBox, DetectionResult, LayoutClass, LayoutDetection};
    use crate::pdf::structure::types::{LayoutHint, LayoutHintClass};

    let picture = LayoutDetection::new(LayoutClass::Picture, 0.9, BBox::new(10.0, 20.0, 190.0, 120.0));
    let hint = LayoutHint {
        class_name: LayoutHintClass::Picture,
        confidence: 0.9,
        left: 7.0,
        bottom: 600.0,
        right: 590.0,
        top: 760.0,
    };
    let inputs = || {
        (
            Some(
                std::iter::repeat_with(|| {
                    std::sync::Arc::new(image::RgbImage::from_pixel(200, 300, image::Rgb([9; 3])))
                })
                .take(2)
                .collect::<Vec<_>>(),
            ),
            Some(vec![DetectionResult::new(200, 300, vec![picture.clone()]); 2]),
            None,
        )
    };

    let mut hints = vec![vec![hint.clone()], vec![hint.clone()]];
    let (images, detections, _) =
        native_routing::usable_native_layout_inputs(inputs(), Some(&mut hints), &[0, 0], &[1])
            .expect("the whole page keeps its layout");
    let (images, detections) = (images.expect("rasters"), detections.expect("detections"));
    assert_eq!(*images[0], image::RgbImage::from_pixel(200, 300, image::Rgb([9; 3])));
    assert_eq!(detections[0].detections.len(), 1);
    assert_eq!(hints[0].len(), 1);
    assert_eq!(*images[1], layout_runner::render_failure_placeholder());
    assert!(
        detections[1].detections.is_empty(),
        "no region is cropped from the degraded raster"
    );
    assert!(hints[1].is_empty());

    assert!(
        native_routing::usable_native_layout_inputs(inputs(), None, &[0, 0], &[0, 1]).is_none(),
        "a document whose every page is degraded restores nothing"
    );
}

/// The kept native pages leave the withholding with the provider their layout run ended on.
#[cfg(all(
    feature = "pdf",
    feature = "layout-detection",
    any(feature = "formula-recognition", feature = "liter-llm")
))]
#[test]
fn withheld_native_layout_keeps_the_provider_of_its_layout_run() {
    use crate::core::config::acceleration::{AccelerationConfig, ExecutionProviderType};
    use crate::layout::DetectionResult;

    let carried = AccelerationConfig {
        provider: ExecutionProviderType::Cpu,
        ..Default::default()
    };
    let kept = native_routing::usable_native_layout_inputs(
        (
            Some(vec![
                std::sync::Arc::new(image::RgbImage::new(20, 30)),
                std::sync::Arc::new(image::RgbImage::new(20, 30)),
            ]),
            Some(vec![
                DetectionResult::new(20, 30, Vec::new()),
                DetectionResult::new(20, 30, Vec::new()),
            ]),
            Some(carried),
        ),
        None,
        &[90, 0],
        &[],
    );

    let (_, _, acceleration) = kept.expect("the unrotated page keeps its layout");
    assert_eq!(
        acceleration.map(|acceleration| acceleration.provider),
        Some(ExecutionProviderType::Cpu),
        "the kept pages carry the provider their layout run ended on"
    );
}

/// Layout inputs that OCR cannot reuse go to the native readers with the provider their layout run ended on,
/// and the Markdown inputs no longer hold that provider, so OCR cannot read it by mistake.
#[cfg(all(
    feature = "pdf",
    feature = "layout-detection",
    any(feature = "formula-recognition", feature = "liter-llm"),
    any(feature = "ocr", feature = "ocr-pipeline")
))]
#[test]
fn withholding_unreusable_layout_moves_its_provider_to_the_native_readers() {
    use crate::core::config::acceleration::{AccelerationConfig, ExecutionProviderType};
    use crate::core::config::layout::{FormulaModel, LayoutDetectionConfig};
    use crate::layout::DetectionResult;
    use crate::pdf::layout_gate::{GateReason, PageGateDecision};

    // Each build depends on a single native reader, so the other cannot mask its failure: the formula
    // model where `formula-recognition` is built, the VLM region reader otherwise. ~keep
    let vlm_only = !cfg!(feature = "formula-recognition");
    let config = ExtractionConfig {
        layout: Some(LayoutDetectionConfig {
            formula_model: Some(FormulaModel::LatexOcr),
            vlm_regions: vlm_only.then(crate::core::config::layout::VlmRegionConfig::default),
            ..Default::default()
        }),
        ocr: vlm_only.then(|| crate::core::config::OcrConfig {
            vlm_config: Some(crate::core::config::LlmConfig {
                model: "openai/gpt-4o-mini".to_string(),
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut images = Some(vec![std::sync::Arc::new(image::RgbImage::new(20, 30))]);
    let mut detections = Some(vec![DetectionResult::new(20, 30, Vec::new())]);
    let mut acceleration = Some(AccelerationConfig {
        provider: ExecutionProviderType::Cpu,
        ..Default::default()
    });
    let mut rendered_pages = vec![true];
    let mut native_only = None;
    // The gate skipped the page, so OCR cannot reuse this layout run.
    let skipped = [PageGateDecision {
        run_layout: false,
        reason: GateReason::PlainText,
    }];

    native_routing::withhold_unreusable_layout(
        &config,
        &bytes::Bytes::new(),
        Some(&skipped),
        None,
        native_routing::MarkdownLayoutInputs {
            images: &mut images,
            detections: &mut detections,
            acceleration_override: &mut acceleration,
            rendered_pages: &mut rendered_pages,
            degraded_pages: &[],
            native_only: &mut native_only,
        },
    );

    assert!(
        images.is_none() && detections.is_none() && acceleration.is_none(),
        "OCR keeps none of the withheld layout run"
    );
    let (_, _, held) = native_only.expect("the native readers keep the withheld pages");
    assert_eq!(
        held.map(|acceleration| acceleration.provider),
        Some(ExecutionProviderType::Cpu),
        "the native readers read on the provider the withheld layout run ended on"
    );
}

/// The whole-document fallback holds a copy of the Markdown inputs for the native readers. The
/// copy keeps the provider the Markdown layout run ended on, next to its rasters and detections.
#[cfg(all(
    feature = "pdf",
    feature = "layout-detection",
    any(feature = "formula-recognition", feature = "liter-llm")
))]
#[test]
fn the_held_copy_of_the_markdown_inputs_keeps_the_provider_of_its_layout_run() {
    use crate::core::config::acceleration::{AccelerationConfig, ExecutionProviderType};
    use crate::layout::DetectionResult;

    let mut images = Some(vec![std::sync::Arc::new(image::RgbImage::from_pixel(
        20,
        30,
        image::Rgb([90; 3]),
    ))]);
    let mut detections = Some(vec![DetectionResult::new(20, 30, Vec::new())]);
    let mut acceleration = Some(AccelerationConfig {
        provider: ExecutionProviderType::Cpu,
        ..Default::default()
    });
    let mut rendered_pages = vec![true];
    let mut native_only = None;
    let layout = native_routing::MarkdownLayoutInputs {
        images: &mut images,
        detections: &mut detections,
        acceleration_override: &mut acceleration,
        rendered_pages: &mut rendered_pages,
        degraded_pages: &[],
        native_only: &mut native_only,
    };

    let (held_images, held_detections, held_acceleration) = layout.clone_for_native_reads();

    assert_eq!(held_images.expect("the rasters are held").len(), 1);
    assert_eq!(held_detections.expect("the detections are held").len(), 1);
    assert_eq!(
        held_acceleration.map(|acceleration| acceleration.provider),
        Some(ExecutionProviderType::Cpu),
        "the held copy reads on the provider its layout run ended on"
    );
    assert!(
        layout.images.is_some() && layout.detections.is_some(),
        "the whole read still consumes the originals"
    );
}

#[cfg(all(
    feature = "pdf",
    feature = "layout-detection",
    any(feature = "ocr", feature = "ocr-pipeline")
))]
#[test]
fn cpu_layout_retry_override_controls_downstream_ocr_models() {
    use crate::core::config::{
        acceleration::{AccelerationConfig, ExecutionProviderType},
        layout::LayoutDetectionConfig,
    };

    let config = ExtractionConfig {
        layout: Some(LayoutDetectionConfig {
            acceleration: Some(AccelerationConfig {
                provider: ExecutionProviderType::CoreMl,
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    };
    let effective = config_with_layout_acceleration_override(
        &config,
        Some(AccelerationConfig {
            provider: ExecutionProviderType::Cpu,
            ..Default::default()
        }),
    );

    assert_eq!(
        effective
            .resolved_layout_acceleration()
            .map(|acceleration| acceleration.provider.clone()),
        Some(ExecutionProviderType::Cpu)
    );
    assert_eq!(
        config
            .resolved_layout_acceleration()
            .map(|acceleration| acceleration.provider.clone()),
        Some(ExecutionProviderType::CoreMl)
    );
}

#[cfg(all(feature = "pdf", feature = "layout-detection"))]
#[test]
fn layout_gate_metadata_reports_one_indexed_skipped_pages_and_all_reasons() {
    let decisions = [gate_decision(true), gate_decision(false), gate_decision(false)];
    let (gated, reasons) = layout_gate_metadata(Some(&decisions));
    assert_eq!(gated, Some(vec![2, 3]));
    assert_eq!(
        reasons,
        Some(vec![
            "table_text".to_string(),
            "plain_text".to_string(),
            "plain_text".to_string()
        ])
    );

    assert_eq!(layout_gate_metadata(None), (None, None));
}

#[cfg(feature = "pdf")]
fn pdf_test_document(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../test_documents/pdf/{name}"))
}

#[cfg(feature = "pdf")]
fn extraction_method(result: &crate::types::ExtractedDocument) -> Option<ExtractionMethod> {
    result.extraction_method
}

#[cfg(feature = "ocr")]
#[test]
fn should_report_native_when_mixed_ocr_accepts_no_replacements() {
    let replacements = ahash::AHashMap::new();

    assert_eq!(
        extraction_method_after_mixed_ocr(&replacements),
        ExtractionMethod::Native
    );
}

#[cfg(feature = "ocr")]
#[test]
fn should_report_mixed_when_ocr_replacement_survives() {
    let replacements = ahash::AHashMap::from([(2, "authoritative OCR text".to_string())]);

    assert_eq!(
        extraction_method_after_mixed_ocr(&replacements),
        ExtractionMethod::Mixed
    );
}

#[cfg(feature = "ocr")]
#[test]
fn should_build_full_ocr_boundaries_against_exact_output_text() {
    let page_texts = vec![
        "first page  ".to_string(),
        "repeated page".to_string(),
        "repeated page".to_string(),
    ];
    let text = "<page 1>first page  <page 2>repeated page<page 3>repeated page";
    let config = ExtractionConfig {
        pages: Some(crate::core::config::PageConfig {
            insert_page_markers: true,
            marker_format: "<page {page_num}>".into(),
            ..Default::default()
        }),
        ..Default::default()
    };

    let boundaries = boundaries_for_ocr_output(ExtractionMethod::Ocr, text, None, None, Some(&page_texts), &config)
        .expect("full OCR page texts should produce exact boundaries");

    assert_eq!(boundaries.len(), 3);
    for (boundary, expected) in boundaries.iter().zip(&page_texts) {
        assert_eq!(
            &text[boundary.byte_start..boundary.byte_end],
            expected,
            "each boundary must slice the exact OCR page text"
        );
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn source_strip_frames_survive_plain_and_structured_document_selection() {
    let key = "ocr_source_strip_original_frames";
    let frame = serde_json::json!([{
        "page_number": 1, "rendered_width": 450, "rendered_height": 12000,
        "processed_width": 154, "processed_height": 4096,
    }]);
    let mut page = InternalDocument::new("pdf");
    page.push_element(InternalElement::text(ElementKind::Paragraph, "accepted OCR text", 0));
    page.metadata.additional.insert(key.into(), frame.clone());
    let pages = ahash::AHashMap::from([(1, page)]);
    let replacements = ahash::AHashMap::from([(1, "accepted OCR text".to_owned())]);
    let boundaries = [crate::types::PageBoundary {
        page_number: 1,
        byte_start: 0,
        byte_end: "accepted OCR text".len(),
    }];
    for format in [
        crate::core::config::OutputFormat::Plain,
        crate::core::config::OutputFormat::Markdown,
    ] {
        let (document, _, _) = select_pdf_document(
            ExtractionMethod::Mixed,
            "accepted OCR text",
            "application/pdf",
            None,
            None,
            Some(&replacements),
            Some(&pages),
            Some(&boundaries),
            &format,
        );
        assert_eq!(document.metadata.additional.get(key), Some(&frame));
        assert_eq!(
            document
                .metadata
                .additional
                .get(crate::ocr_metadata_keys::OCR_SOURCE_STRIP_ORIGINAL_FRAME_METADATA_KEY),
            Some(&frame[0]),
        );
        assert_eq!(crate::rendering::render_plain(&document).trim(), "accepted OCR text");
    }
    let (native, _, _) = select_pdf_document(
        ExtractionMethod::Native,
        "native text",
        "application/pdf",
        None,
        None,
        Some(&replacements),
        Some(&pages),
        None,
        &crate::core::config::OutputFormat::Plain,
    );
    assert!(!native.metadata.additional.contains_key(key));
}

#[cfg(feature = "ocr")]
#[test]
fn should_collect_requested_elements_when_plain_mixed_output_skips_structure_merge() {
    let mut page = InternalDocument::new("pdf");
    page.prebuilt_ocr_elements = Some(vec![crate::types::OcrElement {
        text: "accepted OCR element".to_string(),
        page_number: 1,
        ..Default::default()
    }]);
    let structured_pages = ahash::AHashMap::from([(1, page)]);
    let replacements = ahash::AHashMap::from([(1, "accepted OCR text".to_string())]);

    let (plain, _, _) = select_pdf_document(
        ExtractionMethod::Mixed,
        "accepted OCR text",
        "application/pdf",
        None,
        None,
        Some(&replacements),
        Some(&structured_pages),
        None,
        &crate::core::config::OutputFormat::Plain,
    );
    assert!(plain.prebuilt_ocr_elements.is_none());

    let elements = accepted_mixed_ocr_elements(&structured_pages);
    assert_eq!(elements.len(), 1);
    assert_eq!(elements[0].text, "accepted OCR element");
    assert_eq!(elements[0].page_number, 1);
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn should_preserve_tables_without_injecting_text_when_plain_mixed_skips_structure_merge() {
    let table_markdown = "| hidden OCR table |\n| --- |\n";
    let mut page = InternalDocument::new("pdf");
    page.tables.push(crate::types::Table {
        cells: vec![vec!["hidden OCR table".to_string()]],
        page_number: 2,
        ..Default::default()
    });
    let structured_pages = ahash::AHashMap::from([(2, page)]);
    let replacements = ahash::AHashMap::from([(2, "accepted OCR text".to_string())]);

    let (mut plain, _, _) = select_pdf_document(
        ExtractionMethod::Mixed,
        "accepted OCR text",
        "application/pdf",
        None,
        None,
        Some(&replacements),
        Some(&structured_pages),
        None,
        &crate::core::config::OutputFormat::Plain,
    );
    assert!(plain.tables.is_empty());

    let tables = accepted_mixed_ocr_tables(&structured_pages);
    attach_unrepresented_tables(&mut plain, tables);
    inject_unrepresented_table_elements(&mut plain, false, |_| ElementSource::Native);

    assert_eq!(plain.tables.len(), 1);
    assert_eq!(plain.tables[0].page_number, 2);
    assert_eq!(crate::table_to_markdown(&plain.tables[0]), table_markdown);
    assert!(!crate::rendering::render_plain(&plain).contains(table_markdown));
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn mixed_plain_admits_rendered_inline_prose_beside_a_table() {
    let root = tempfile::tempdir().unwrap();
    crate::utils::test_support::run_child_test(
        "extractors::pdf::tests::mixed_plain_inline_with_diagnostic_child",
        "XBERG_MIXED_PLAIN_DIAGNOSTIC_ROOT",
        root.path(),
        |_| {},
    );
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
#[ignore = "run in an isolated subprocess to capture debug diagnostics"]
fn mixed_plain_inline_with_diagnostic_child() {
    let Some(root) = crate::utils::test_support::child_test_root("XBERG_MIXED_PLAIN_DIAGNOSTIC_ROOT") else {
        return;
    };
    use crate::core::config::OutputFormat;
    use crate::types::PageBoundary;

    let source = r#"# Status

**Gross**

# **Typed heading**

- **Typed item**

  ```
  raw code
  ```

> **Quoted total**
> **Quoted due**

**Total** &nbsp; for a\_b and [review notes][review], literal **raw labels**. Value >**10**. \
Continues here.

| Name | Count |
| --- | --- |
| North\\| **Gross** |

After: `a b`.

- Reference note.

  [review]: https://example.org "keep - > this""#;
    let mut text = source.to_owned();
    let bounds = [PageBoundary {
        page_number: 1,
        byte_start: 0,
        byte_end: source.len(),
    }];
    let mut replacements = ahash::AHashMap::from([(1, text.clone())]);
    let documents = ahash::AHashMap::from([(1, mixed_plain_inline_document())]);

    let odd_pipe = source.replace(r"North\\|", r"North\|");
    assert_mixed_plain_declines_with_diagnostic(
        &odd_pipe,
        &odd_pipe,
        &documents,
        &root,
        "Plain page omitted or changed accepted table cells",
    );
    let mut incomplete = documents.clone();
    incomplete.get_mut(&1).unwrap().elements.last_mut().unwrap().text =
        r#"[review]: https://example.org "keep - this""#.into();
    let fallback = source.replace(
        r"| Name | Count |
| --- | --- |
| North\\| **Gross** |",
        r"Name Count
North\\ **Gross**",
    );
    assert_mixed_plain_declines_with_diagnostic(
        source,
        &fallback,
        &incomplete,
        &root,
        "Plain page omitted accepted prose",
    );

    for method in [ExtractionMethod::Native, ExtractionMethod::Ocr] {
        ocr::render_mixed_plain_pages(
            method,
            &mut text,
            &bounds,
            &mut replacements,
            &documents,
            &OutputFormat::Plain,
        );
        assert_eq!(text, source);
        assert_eq!(replacements[&1], source);
    }

    ocr::render_mixed_plain_pages(
        ExtractionMethod::Mixed,
        &mut text,
        &bounds,
        &mut replacements,
        &documents,
        &OutputFormat::Plain,
    );
    assert_eq!(
        text,
        "# Status\n\nGross\n\nTyped heading\nTyped item\n```\nraw code\n```\n\nQuoted total Quoted due\n\nTotal for a_b and review notes, literal **raw labels**. Value >10. Continues here.\n\nName Count\nNorth\\\\ **Gross**\n\nAfter: a b.\n\nReference note.\n[review]: https://example.org \"keep - > this\""
    );
    assert_eq!(replacements[&1], text);
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn mixed_plain_inline_document() -> InternalDocument {
    use crate::types::Table;

    let mut document = InternalDocument::new("pdf");
    for (kind, text) in [
        (ElementKind::Paragraph, "# Status"),
        (ElementKind::Paragraph, "Gross"),
        (ElementKind::Heading { level: 1 }, "Typed heading"),
        (ElementKind::ListItem { ordered: false }, "Typed item"),
        (ElementKind::RawBlock, "```\nraw code\n```"),
        (ElementKind::Paragraph, "Quoted total Quoted due"),
    ] {
        document.push_element(InternalElement::text(kind, text, 0).with_page(1));
    }
    document.push_element(
        InternalElement::text(
            ElementKind::Paragraph,
            "Total for a_b and review notes, literal **raw labels**. Value >10. Continues here.",
            0,
        )
        .with_page(1),
    );
    let table_index = document.push_table(Table {
        cells: vec![
            vec!["Name".into(), "Count".into()],
            vec![r"North\\".into(), "**Gross**".into()],
        ],
        page_number: 1,
        ..Default::default()
    });
    document.push_element(InternalElement::text(ElementKind::Table { table_index }, "", 0).with_page(1));
    document.push_element(InternalElement::text(ElementKind::Paragraph, "After: a b.", 0).with_page(1));
    document.push_element(
        InternalElement::text(ElementKind::ListItem { ordered: false }, "Reference note.", 0).with_page(1),
    );
    document.push_element(
        InternalElement::text(
            ElementKind::Paragraph,
            r#"[review]: https://example.org "keep - > this""#,
            0,
        )
        .with_page(1),
    );
    document
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn mixed_plain_declines_elements_that_add_words_to_the_accepted_table() {
    let root = tempfile::tempdir().unwrap();
    crate::utils::test_support::run_child_test(
        "extractors::pdf::tests::mixed_plain_added_words_with_diagnostic_child",
        "XBERG_MIXED_PLAIN_ADDED_WORDS_ROOT",
        root.path(),
        |_| {},
    );
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
#[ignore = "run in an isolated subprocess to capture debug diagnostics"]
fn mixed_plain_added_words_with_diagnostic_child() {
    use crate::types::Table;

    let Some(root) = crate::utils::test_support::child_test_root("XBERG_MIXED_PLAIN_ADDED_WORDS_ROOT") else {
        return;
    };
    let cells: Vec<Vec<String>> = vec![vec!["Name".into(), "Count".into()], vec!["North".into(), "2".into()]];
    let source = crate::rendering::common::render_table_markdown(&cells);
    let source = source.trim_end();
    let document = |before: Option<&str>, after: Option<&str>| {
        let mut document = InternalDocument::new("pdf");
        if let Some(text) = before {
            document.push_element(InternalElement::text(ElementKind::Paragraph, text, 0).with_page(1));
        }
        let table_index = document.push_table(Table {
            cells: cells.clone(),
            page_number: 1,
            ..Default::default()
        });
        document.push_element(InternalElement::text(ElementKind::Table { table_index }, "", 0).with_page(1));
        if let Some(text) = after {
            document.push_element(InternalElement::text(ElementKind::Paragraph, text, 0).with_page(1));
        }
        ahash::AHashMap::from([(1, document)])
    };

    // A cell the table assembly failed to suppress repeats as its own paragraph.
    assert_mixed_plain_declines_with_diagnostic(
        source,
        "Name Count\nNorth 2",
        &document(Some("Name"), None),
        &root,
        "Plain page omitted or changed accepted table cells",
    );
    assert_mixed_plain_declines_with_diagnostic(
        source,
        "Name Count\nNorth 2",
        &document(None, Some("North")),
        &root,
        "Plain page added text absent from the accepted transcript",
    );

    // A word inside a code span's group continues neither its literal nor its projected spelling.
    let prose = format!("Before `a b` after.\n\n{source}");
    assert_mixed_plain_declines_with_diagnostic(
        &prose,
        "Before `a b` after.\n\nName Count\nNorth 2",
        &document(Some("Before a x b after."), None),
        &root,
        "Plain page omitted accepted prose",
    );
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn mixed_plain_accepts_a_heading_marker_whether_or_not_the_element_spells_it() {
    use crate::core::config::OutputFormat;
    use crate::types::{PageBoundary, Table};

    let cells: Vec<Vec<String>> = vec![vec!["Name".into(), "Count".into()], vec!["North".into(), "2".into()]];
    let source = format!(
        "# Status\n\n{}",
        crate::rendering::common::render_table_markdown(&cells).trim_end()
    );
    let render = |heading: InternalElement| {
        let mut document = InternalDocument::new("pdf");
        document.push_element(heading.with_page(1));
        let table_index = document.push_table(Table {
            cells: cells.clone(),
            page_number: 1,
            ..Default::default()
        });
        document.push_element(InternalElement::text(ElementKind::Table { table_index }, "", 0).with_page(1));
        let mut text = source.clone();
        let bounds = [PageBoundary {
            page_number: 1,
            byte_start: 0,
            byte_end: text.len(),
        }];
        let mut replacements = ahash::AHashMap::from([(1, text.clone())]);
        ocr::render_mixed_plain_pages(
            ExtractionMethod::Mixed,
            &mut text,
            &bounds,
            &mut replacements,
            &ahash::AHashMap::from([(1, document)]),
            &OutputFormat::Plain,
        );
        text
    };

    assert_eq!(
        render(InternalElement::text(ElementKind::Paragraph, "# Status", 0)),
        "# Status\n\nName Count\nNorth 2"
    );
    assert_eq!(
        render(InternalElement::text(ElementKind::Heading { level: 1 }, "Status", 0)),
        "Status\nName Count\nNorth 2"
    );
    // Keep the accepted heading marker while rendering the typed table.
    assert_eq!(
        render(InternalElement::text(ElementKind::Paragraph, "## Status", 0)),
        "# Status\n\nName Count\nNorth 2"
    );
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn mixed_plain_keeps_section_labels_the_transcript_lacks_on_a_three_table_page() {
    use crate::core::config::OutputFormat;
    use crate::types::{PageBoundary, Table};

    let tables: [Vec<Vec<String>>; 3] = [
        vec![vec!["North".into(), "10".into()], vec!["South".into(), "20".into()]],
        vec![vec!["Staff".into(), "5".into()], vec!["Tools".into(), "3".into()]],
        vec![vec!["Fund".into(), "Plan".into()], vec!["Parks".into(), "4".into()]],
    ];
    let markdown = |cells: &Vec<Vec<String>>| {
        crate::rendering::common::render_table_markdown(cells)
            .trim_end()
            .to_owned()
    };
    // The transcript dropped the two section labels with the region of its first two tables.
    let source = format!(
        "Budget 2030\n\n{}\n\n{}\n\nNet change 7\n\n{}",
        markdown(&tables[0]),
        markdown(&tables[1]),
        markdown(&tables[2])
    );
    // Assembly kept the paragraph that the first two tables carry, so it repeats their cells.
    let render = |paragraph: &str| {
        let mut document = InternalDocument::new("pdf");
        use crate::types::BoundingBox;

        let mut prose = InternalElement::text(ElementKind::Paragraph, paragraph, 0).with_page(1);
        prose.bbox = Some(BoundingBox {
            x0: 10.0,
            y0: 80.0,
            x1: 500.0,
            y1: 740.0,
        });
        document.push_element(prose);
        for (cells, y0) in tables.iter().zip([500.0, 350.0, 10.0]) {
            let table_index = document.push_table(Table {
                cells: cells.clone(),
                page_number: 1,
                bounding_box: Some(BoundingBox {
                    x0: 20.0,
                    y0,
                    x1: 490.0,
                    y1: y0 + 60.0,
                }),
                ..Default::default()
            });
            document.push_element(InternalElement::text(ElementKind::Table { table_index }, "", 0).with_page(1));
        }
        let mut text = source.clone();
        let bounds = [PageBoundary {
            page_number: 1,
            byte_start: 0,
            byte_end: text.len(),
        }];
        let mut replacements = ahash::AHashMap::from([(1, text.clone())]);
        ocr::render_mixed_plain_pages(
            ExtractionMethod::Mixed,
            &mut text,
            &bounds,
            &mut replacements,
            &ahash::AHashMap::from([(1, document)]),
            &OutputFormat::Plain,
        );
        assert_eq!(replacements[&1], text);
        text
    };

    // The paragraph already holds the cells of the first two tables, so their typed copies go.
    let last = "Fund Plan\nParks 4";
    let labelled = "Budget 2030\nIncomeGroups\nNorth 10\nSouth 20\nCostGroups\nStaff 5\nTools 3\nNet change 7";
    assert_eq!(render(labelled), format!("{labelled}\n\n{last}"));
    // Writer bounds cannot establish whether a repeated prefix on another line is a copy.
    let repeated_prose = labelled.replace("IncomeGroups", "Budget 2030 IncomeGroups");
    assert_eq!(render(&repeated_prose), format!("{repeated_prose}\n\n{last}"));
    let adjacent_heading = labelled.replace("IncomeGroups", "Budget 2030 revised\nIncomeGroups");
    assert_eq!(render(&adjacent_heading), format!("{adjacent_heading}\n\n{last}"));
    // A partial repeat does not establish a duplicate of the accepted line.
    let partial_repeat = labelled.replace("IncomeGroups", "Budget IncomeGroups");
    assert_eq!(render(&partial_repeat), format!("{partial_repeat}\n\n{last}"));
    // A heading can legitimately reuse an earlier heading after an intervening line.
    let revised_heading = labelled.replace("IncomeGroups", "Overview\nBudget 2030 revised\nIncomeGroups");
    assert_eq!(render(&revised_heading), format!("{revised_heading}\n\n{last}"));
    // A label that is part of a transcript word, such as "Park" beside "Parks", is still a word the transcript lacks.
    let partial = "Budget 2030\nPark\nNorth 10\nSouth 20\nStaff 5\nTools 3\nNet change 7";
    assert_eq!(render(partial), format!("{partial}\n\n{last}"));
    // A label before the first transcript paragraph is kept as well.
    let leading = "Summary\nBudget 2030\nNorth 10\nSouth 20\nStaff 5\nTools 3\nNet change 7";
    assert_eq!(render(leading), format!("{leading}\n\n{last}"));
    // A decline keeps the accepted section order and converts only the table blocks.
    let fallback = "Budget 2030\n\nNorth 10\nSouth 20\n\nStaff 5\nTools 3\n\nNet change 7\n\nFund Plan\nParks 4";
    assert_eq!(
        render("Budget 2030\nNorth 10\nSouth 20\nStaff 5\nTools 3\nNet change 7"),
        fallback
    );
    // A label does not excuse transcript words out of order: the line "Net change 7" comes before the first table.
    assert_eq!(render("IncomeGroups\nNet change 7\nBudget 2030"), fallback);
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn mixed_plain_keeps_a_label_before_emphasis_the_transcript_lacks() {
    use crate::core::config::OutputFormat;
    use crate::types::{PageBoundary, Table};

    let cells = vec![vec!["North".to_owned(), "10".to_owned()]];
    let source = format!(
        "**Budget** 2030\n\n{}",
        crate::rendering::common::render_table_markdown(&cells).trim_end()
    );
    let mut document = InternalDocument::new("pdf");
    document.push_element(InternalElement::text(ElementKind::Paragraph, "Summary\nBudget 2030", 0).with_page(1));
    let table_index = document.push_table(Table {
        cells,
        page_number: 1,
        ..Default::default()
    });
    document.push_element(InternalElement::text(ElementKind::Table { table_index }, "", 0).with_page(1));
    let mut text = source.clone();
    let bounds = [PageBoundary {
        page_number: 1,
        byte_start: 0,
        byte_end: text.len(),
    }];
    let mut replacements = ahash::AHashMap::from([(1, text.clone())]);
    ocr::render_mixed_plain_pages(
        ExtractionMethod::Mixed,
        &mut text,
        &bounds,
        &mut replacements,
        &ahash::AHashMap::from([(1, document)]),
        &OutputFormat::Plain,
    );
    // The label comes before the emphasis group starts, so the group itself still matches whole.
    assert_eq!(text, "Summary\nBudget 2030\n\nNorth 10");
}

/// NACA Report 1135, page 25: the transcript holds the table and then its text lines once more.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn mixed_plain_prints_the_lines_of_a_table_once() {
    use crate::core::config::OutputFormat;
    use crate::types::{PageBoundary, Table};

    let cells = vec![
        vec!["3.05".to_owned(), "2526 7226".to_owned()],
        vec!["3.06".to_owned(), "2489".to_owned()],
    ];
    let table = crate::rendering::common::render_table_markdown(&cells);
    let mut text = format!("{table}\n2526 7226\n\n3.05\n2490\n\nSee 2489\n\n3.06");
    let mut document = InternalDocument::new("pdf");
    let table_index = document.push_table(Table {
        cells,
        page_number: 1,
        ..Default::default()
    });
    document.push_element(InternalElement::text(ElementKind::Table { table_index }, "", 0).with_page(1));
    document.push_element(InternalElement::text(ElementKind::Paragraph, "3.06", 0).with_page(1));
    let bounds = [PageBoundary {
        page_number: 1,
        byte_start: 0,
        byte_end: text.len(),
    }];
    let mut replacements = ahash::AHashMap::from([(1, text.clone())]);
    ocr::render_mixed_plain_pages(
        ExtractionMethod::Mixed,
        &mut text,
        &bounds,
        &mut replacements,
        &ahash::AHashMap::from([(1, document)]),
        &OutputFormat::Plain,
    );
    // `2490` is another reading, and the page carries `3.06` as a line of its own.
    assert_eq!(text, "3.05 2526 7226\n3.06 2489\n\n2490\n\nSee 2489\n\n3.06");
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn mixed_plain_admits_shared_writer_cell_with_backslash_and_pipe() {
    use crate::core::config::OutputFormat;
    use crate::types::{PageBoundary, Table};

    let cells = vec![vec!["Name".into(), "Count".into()], vec![r"A\|B".into(), "2".into()]];
    let mut text = crate::rendering::common::render_table_markdown(&cells)
        .trim_end()
        .to_owned();
    let bounds = [PageBoundary {
        page_number: 1,
        byte_start: 0,
        byte_end: text.len(),
    }];
    let mut replacements = ahash::AHashMap::from([(1, text.clone())]);
    let mut document = InternalDocument::new("pdf");
    let table_index = document.push_table(Table {
        cells,
        page_number: 1,
        ..Default::default()
    });
    document.push_element(InternalElement::text(ElementKind::Table { table_index }, "", 0).with_page(1));
    ocr::render_mixed_plain_pages(
        ExtractionMethod::Mixed,
        &mut text,
        &bounds,
        &mut replacements,
        &ahash::AHashMap::from([(1, document)]),
        &OutputFormat::Plain,
    );
    assert_eq!(text, "Name Count\nA\\|B 2");
    assert_eq!(replacements[&1], text);
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn assert_mixed_plain_declines_with_diagnostic(
    source: &str,
    expected: &str,
    documents: &ahash::AHashMap<u32, InternalDocument>,
    root: &std::path::Path,
    reason: &str,
) {
    use crate::core::config::OutputFormat;
    use crate::types::PageBoundary;

    let log = tempfile::NamedTempFile::new_in(root).unwrap();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::DEBUG)
        .with_writer(log.reopen().unwrap())
        .finish();
    let bounds = [PageBoundary {
        page_number: 1,
        byte_start: 0,
        byte_end: source.len(),
    }];
    let mut text = source.to_owned();
    let mut replacements = ahash::AHashMap::from([(1, text.clone())]);
    tracing::subscriber::with_default(subscriber, || {
        ocr::render_mixed_plain_pages(
            ExtractionMethod::Mixed,
            &mut text,
            &bounds,
            &mut replacements,
            documents,
            &OutputFormat::Plain,
        );
    });
    assert_eq!(text, expected);
    assert_eq!(replacements[&1], expected);
    let log = std::fs::read_to_string(log.path()).unwrap();
    assert!(log.contains("Declined mixed OCR Plain page rendering"), "{log}");
    assert!(
        log.contains(" WARN "),
        "a declined page is reported as degraded output: {log}"
    );
    assert!(log.contains("page=1"), "{log}");
    assert!(log.contains(reason), "{log}");
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn mixed_plain_derives_prose_and_tables_from_elements_and_reconciles_following_pages() {
    use crate::core::config::OutputFormat;
    use crate::types::{PageBoundary, Table};

    let table = Table {
        cells: vec![
            vec!["Name".into(), "Count".into()],
            vec!["A|B \n South".into(), "<br> literal".into()],
        ],
        page_number: 2,
        ..Default::default()
    };
    let table_markdown = crate::table_to_markdown(&table);
    let raw_table_page = format!(
        "Lead | prose\n\n{}\n\n| Status --- pending |",
        table_markdown.trim_end()
    );
    let raw_ocr_page = "Raw OCR line one\nRaw OCR line two";
    let native_page = "Native neighbor";
    let bodies = [raw_ocr_page, raw_table_page.as_str(), native_page];
    let mut text = bodies.join("\n\n");
    let boundaries: Vec<_> = bodies
        .iter()
        .enumerate()
        .scan(0, |start, (index, body)| {
            let boundary = PageBoundary {
                page_number: index as u32 + 1,
                byte_start: *start,
                byte_end: *start + body.len(),
            };
            *start = boundary.byte_end + 2;
            Some(boundary)
        })
        .collect();

    let mut table_page = InternalDocument::new("pdf");
    table_page.push_element(InternalElement::text(ElementKind::Paragraph, "Lead | prose", 0).with_page(2));
    let table_index = table_page.push_table(table);
    table_page.push_element(InternalElement::text(ElementKind::Table { table_index }, "", 0).with_page(2));
    table_page.push_element(InternalElement::text(ElementKind::Paragraph, "| Status --- pending |", 0).with_page(2));
    let mut non_table_page = InternalDocument::new("pdf");
    non_table_page
        .push_element(InternalElement::text(ElementKind::Paragraph, "Structured OCR alternative", 0).with_page(1));
    let pages = ahash::AHashMap::from([(2, table_page), (1, non_table_page)]);
    let mut replacements = ahash::AHashMap::from([(2, raw_table_page.clone()), (1, raw_ocr_page.to_owned())]);

    let original = text.clone();
    for format in [OutputFormat::Markdown, OutputFormat::Html, OutputFormat::Djot] {
        ocr::render_mixed_plain_pages(
            ExtractionMethod::Mixed,
            &mut text,
            &boundaries,
            &mut replacements,
            &pages,
            &format,
        );
        assert_eq!(text, original);
        assert_eq!(replacements[&2], raw_table_page);
    }

    let mut incomplete = pages.clone();
    incomplete.get_mut(&2).unwrap().elements.last_mut().unwrap().text = "Status pending".into();
    ocr::render_mixed_plain_pages(
        ExtractionMethod::Mixed,
        &mut text,
        &boundaries,
        &mut replacements,
        &incomplete,
        &OutputFormat::Plain,
    );
    let fallback = "Lead | prose\n\nName Count\nA|B \n South <br> literal\n\n| Status --- pending |";
    assert_eq!(text, [raw_ocr_page, fallback, native_page].join("\n\n"));
    assert_eq!(replacements[&2], fallback);

    text = original;
    replacements.insert(2, raw_table_page.clone());
    ocr::render_mixed_plain_pages(
        ExtractionMethod::Mixed,
        &mut text,
        &boundaries,
        &mut replacements,
        &pages,
        &OutputFormat::Plain,
    );
    let expected = [
        raw_ocr_page,
        "Lead | prose\n\nName Count\nA|B \n South <br> literal\n\n| Status --- pending |",
        native_page,
    ];
    assert_eq!(text, expected.join("\n\n"));
    assert_mixed_plain_marker_keeps_repeated_neighbor(&raw_table_page, expected[1], &pages);
    let boundaries = ocr::boundaries_after_replacements(&boundaries, &replacements);
    let (document, _, _) = select_pdf_document(
        ExtractionMethod::Mixed,
        &text,
        "application/pdf",
        None,
        None,
        Some(&replacements),
        Some(&pages),
        Some(&boundaries),
        &OutputFormat::Plain,
    );
    assert_mixed_plain_public_page_ranges(document, boundaries, expected);
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn assert_mixed_plain_marker_keeps_repeated_neighbor(
    raw_table_page: &str,
    plain_table_page: &str,
    pages: &ahash::AHashMap<u32, InternalDocument>,
) {
    use crate::core::config::OutputFormat;
    use crate::types::PageBoundary;

    let marker = "[3] ";
    let mut marked = format!("{raw_table_page}{marker}{raw_table_page}");
    let marked_bounds = [
        PageBoundary {
            page_number: 2,
            byte_start: 0,
            byte_end: raw_table_page.len(),
        },
        PageBoundary {
            page_number: 3,
            byte_start: raw_table_page.len() + marker.len(),
            byte_end: marked.len(),
        },
    ];
    let mut marked_replacements = ahash::AHashMap::from([(2, raw_table_page.to_owned())]);
    ocr::render_mixed_plain_pages(
        ExtractionMethod::Mixed,
        &mut marked,
        &marked_bounds,
        &mut marked_replacements,
        pages,
        &OutputFormat::Plain,
    );
    assert_eq!(marked, format!("{}{marker}{raw_table_page}", plain_table_page));
}

/// The document arrives from `select_pdf_document`'s Mixed arm with `ocr_internal_doc: None`,
/// so it is `flat_pdf_document`'s: a `pdf`-source document. The OCR text page list therefore
/// never changes its derivation (#3014), which is why the helper asserts no list and does not
/// force one before deriving.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn assert_mixed_plain_public_page_ranges(
    mut document: InternalDocument,
    boundaries: Vec<crate::types::PageBoundary>,
    expected: [&str; 3],
) {
    use crate::types::{ExtractedDocument, PageStructure, PageUnitType};

    document.prebuilt_pages = Some(
        expected
            .iter()
            .enumerate()
            .map(|(index, body)| {
                serde_json::from_value(serde_json::json!({"page_number": index + 1, "content": body})).unwrap()
            })
            .collect(),
    );
    document.metadata.pages = Some(PageStructure {
        total_count: 3,
        unit_type: PageUnitType::Page,
        boundaries: Some(boundaries),
        pages: None,
    });

    let public = ExtractedDocument::from(document);
    assert_eq!(public.content, expected.join("\n\n"));
    let public_pages = public.pages.as_ref().unwrap();
    let ranges = public.metadata.pages.as_ref().unwrap().boundaries.as_ref().unwrap();
    assert_eq!(public_pages.len(), expected.len());
    assert_eq!(ranges.len(), expected.len());
    for ((page, range), expected_body) in public_pages.iter().zip(ranges).zip(expected) {
        assert_eq!(page.page_number, range.page_number);
        assert_eq!(page.content, expected_body);
        assert_eq!(
            public.content.get(range.byte_start..range.byte_end),
            Some(expected_body)
        );
    }
}

#[cfg(all(feature = "pdf", feature = "ocr", feature = "chunking"))]
fn assert_occurs_once(haystack: &str, needle: &str, projection: &str) {
    assert_eq!(
        haystack.matches(needle).count(),
        1,
        "mixed OCR text must occur exactly once in {projection}: {haystack}"
    );
}

/// A single letter-sized page with an empty `Contents` stream -- no native text at all,
/// so the OCR fallback decision always flags it as a whole-document failure and the gate
/// deterministically returns `OcrGateOutcome::RunFallback`.
#[cfg(all(feature = "pdf", feature = "ocr"))]
fn blank_letter_page_pdf() -> Vec<u8> {
    use lopdf::{Document, Object, Stream, dictionary};

    let mut document = Document::with_version("1.5");
    let pages_id = document.new_object_id();
    let content_id = document.add_object(Stream::new(dictionary! {}, Vec::new()));
    let page_id = document.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        "Resources" => dictionary! {},
        "Contents" => content_id,
    });
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
        }),
    );
    let catalog_id = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    document.trailer.set("Root", catalog_id);

    let mut bytes = Vec::new();
    document.save_to(&mut bytes).expect("fixture PDF must serialize");
    bytes
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
fn mixed_native_and_scanned_pdf() -> Vec<u8> {
    use lopdf::content::{Content, Operation};
    use lopdf::{Document, Object, Stream, dictionary};

    let mut document = Document::with_version("1.5");
    let pages_id = document.new_object_id();
    let font_id = document.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });

    let native_content = Content {
        operations: vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec!["F1".into(), 18.into()]),
            Operation::new("Td", vec![72.into(), 720.into()]),
            Operation::new(
                "Tj",
                vec![Object::string_literal(
                    "Issue 1281 native text remains on page one with enough meaningful words to pass the automatic per-page quality gate and preserve mixed routing.",
                )],
            ),
            Operation::new("ET", vec![]),
        ],
    };
    let native_content_id = document.add_object(Stream::new(
        dictionary! {},
        native_content.encode().expect("native PDF content must encode"),
    ));
    let native_page_id = document.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => native_content_id,
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
    });

    let image_id = document.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => 1,
            "Height" => 1,
            "ColorSpace" => "DeviceGray",
            "BitsPerComponent" => 8,
        },
        vec![0],
    ));
    let scanned_content = Content {
        operations: vec![
            Operation::new("q", vec![]),
            Operation::new(
                "cm",
                vec![612.into(), 0.into(), 0.into(), 792.into(), 0.into(), 0.into()],
            ),
            Operation::new("Do", vec![Object::Name(b"Scan".to_vec())]),
            Operation::new("Q", vec![]),
        ],
    };
    let scanned_content_id = document.add_object(Stream::new(
        dictionary! {},
        scanned_content.encode().expect("scanned PDF content must encode"),
    ));
    let scanned_page_id = document.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => scanned_content_id,
        "Resources" => dictionary! { "XObject" => dictionary! { "Scan" => image_id } },
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
    });

    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![native_page_id.into(), scanned_page_id.into()],
            "Count" => 2,
        }),
    );
    let catalog_id = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    document.trailer.set("Root", catalog_id);

    let mut bytes = Vec::new();
    document.save_to(&mut bytes).expect("mixed PDF fixture must serialize");
    bytes
}

/// A PDF of `page_count` pages, each a full-page image `XObject` with no text layer, the
/// same scanned-page shape `mixed_native_and_scanned_pdf` uses for its one scanned page,
/// repeated. Letter `MediaBox` on every page (612x792pt) so the render batch peak is
/// uniform and predictable at the default 150 dpi: about 20.3MB per page.
#[cfg(all(feature = "pdf", feature = "ocr"))]
fn all_scanned_pages_pdf(page_count: u32) -> Vec<u8> {
    use lopdf::content::{Content, Operation};
    use lopdf::{Document, Object, Stream, dictionary};

    let mut document = Document::with_version("1.5");
    let pages_id = document.new_object_id();

    let image_id = document.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => 1,
            "Height" => 1,
            "ColorSpace" => "DeviceGray",
            "BitsPerComponent" => 8,
        },
        vec![0],
    ));

    let mut page_ids = Vec::new();
    for _ in 0..page_count {
        let scanned_content = Content {
            operations: vec![
                Operation::new("q", vec![]),
                Operation::new(
                    "cm",
                    vec![612.into(), 0.into(), 0.into(), 792.into(), 0.into(), 0.into()],
                ),
                Operation::new("Do", vec![Object::Name(b"Scan".to_vec())]),
                Operation::new("Q", vec![]),
            ],
        };
        let content_id = document.add_object(Stream::new(
            dictionary! {},
            scanned_content.encode().expect("scanned page content must encode"),
        ));
        let page_id = document.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
            "Resources" => dictionary! { "XObject" => dictionary! { "Scan" => image_id } },
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        });
        page_ids.push(page_id.into());
    }

    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => page_ids,
            "Count" => i64::from(page_count),
        }),
    );
    let catalog_id = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    document.trailer.set("Root", catalog_id);

    let mut bytes = Vec::new();
    document
        .save_to(&mut bytes)
        .expect("all-scanned PDF fixture must serialize");
    bytes
}

/// A single-page PDF whose only font is `Type0`/`Identity-H` with no `/CIDSystemInfo`
/// ordering on its descendant `CIDFontType2`, and, when `with_tounicode` is `false`, no
/// `/ToUnicode` either -- so xberg_native_pdf's §9.10.2 mapping cascade has no route to
/// Unicode and falls back to a CID-as-Unicode echo (`MappingProvenance::Fallback`, issue
/// #1254's signal, same font shape as that issue's own reproducer). CIDs are chosen equal
/// to the Unicode codepoints of `text` (big-endian, two bytes each), so the echoed native
/// text reads as ordinary ASCII -- structurally indistinguishable from real prose by every
/// character-class heuristic, which is the shape of issue #1667's defect. No embedded font
/// program: the mapping decision does not depend on one.
///
/// When `with_tounicode` is `true`, an identity `/ToUnicode` CMap over printable ASCII
/// (§9.10.3) is attached, which resolves `MappingProvenance::ToUnicode` -- a mapping tier
/// the font's own file data backs, not a fallback echo -- so the page must NOT be routed
/// to OCR under `Auto` (issue #1696's false-positive control: the fix must not treat every
/// Type0 font as suspect, only ones with no usable mapping tier at all).
#[cfg(all(feature = "pdf", feature = "ocr"))]
fn identity_h_mapping_pdf(text: &str, with_tounicode: bool) -> Vec<u8> {
    use lopdf::content::{Content, Operation};
    use lopdf::{Document, Object, Stream, dictionary};

    let cid_bytes: Vec<u8> = text.chars().flat_map(|c| (c as u32 as u16).to_be_bytes()).collect();

    let mut document = Document::with_version("1.5");
    let pages_id = document.new_object_id();

    let descriptor_id = document.add_object(dictionary! {
        "Type" => "FontDescriptor",
        "FontName" => "Synth+Fallback",
        "Flags" => 4,
        "FontBBox" => vec![0.into(), (-200).into(), 1000.into(), 900.into()],
        "ItalicAngle" => 0,
        "Ascent" => 800,
        "Descent" => (-200),
        "CapHeight" => 700,
        "StemV" => 80,
    });
    let descendant_id = document.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "CIDFontType2",
        "BaseFont" => "Synth+Fallback",
        "CIDSystemInfo" => dictionary! {
            "Registry" => Object::string_literal("Adobe"),
            "Ordering" => Object::string_literal("Identity"),
            "Supplement" => 0,
        },
        "FontDescriptor" => descriptor_id,
        "CIDToGIDMap" => "Identity",
        "DW" => 600,
    });

    // Identity mapping over printable ASCII (0x20-0x7E), which is the range `text`'s
    // codepoints are drawn from in every caller. Sequential `beginbfrange` form (ISO
    // 32000-1:2008 §9.10.3): a single dst start value, code and dst increment together. ~keep
    const TO_UNICODE_CMAP: &[u8] = b"/CIDInit /ProcSet findresource begin\n\
            12 dict begin\n\
            begincmap\n\
            /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
            /CMapName /Adobe-Identity-UCS def\n\
            1 begincodespacerange\n\
            <0000> <FFFF>\n\
            endcodespacerange\n\
            1 beginbfrange\n\
            <0020> <007E> <0020>\n\
            endbfrange\n\
            endcmap\n\
            CMapName currentdict /CMap defineresource pop\n\
            end\n\
            end";
    let to_unicode_id =
        with_tounicode.then(|| document.add_object(Stream::new(dictionary! {}, TO_UNICODE_CMAP.to_vec())));

    let mut font_dict = dictionary! {
        "Type" => "Font",
        "Subtype" => "Type0",
        "BaseFont" => "Synth+Fallback",
        "Encoding" => "Identity-H",
        "DescendantFonts" => vec![descendant_id.into()],
        // Deliberately no /ToUnicode when `with_tounicode` is false: severs every route to
        // Unicode (issue #1254).
    };
    if let Some(id) = to_unicode_id {
        font_dict.set("ToUnicode", id);
    }
    let font_id = document.add_object(font_dict);

    let content = Content {
        operations: vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec!["F1".into(), 18.into()]),
            Operation::new("Td", vec![72.into(), 720.into()]),
            Operation::new("Tj", vec![Object::string_literal(cid_bytes)]),
            Operation::new("ET", vec![]),
        ],
    };
    let content_id = document.add_object(Stream::new(
        dictionary! {},
        content
            .encode()
            .expect("fabricated-provenance fixture content must encode"),
    ));
    let page_id = document.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content_id,
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
    });

    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
        }),
    );
    let catalog_id = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    document.trailer.set("Root", catalog_id);

    let mut bytes = Vec::new();
    document
        .save_to(&mut bytes)
        .expect("fabricated-provenance fixture must serialize");
    bytes
}

/// A single-page PDF, modeled on [`identity_h_mapping_pdf`], whose `/ToUnicode` CMap
/// resolves every CID not to itself but to a ROT-`shift`ed letter (`a`-`z`/`A`-`Z` wrap
/// within their own case; every other character passes through unshifted). Unlike
/// [`identity_h_mapping_pdf`]'s `with_tounicode: false` case, this font DOES carry a
/// `/ToUnicode` CMap, so provenance resolves `MappingProvenance::ToUnicode` -- a real,
/// file-backed mapping tier -- not `Fallback`. Issue #1667's provenance signal must
/// therefore NOT fire on this fixture; only issue #1696's language-plausibility detector
/// can catch a `shift != 0` page, which is exactly the gap this builder exists to exercise.
///
/// CIDs are chosen equal to the Unicode codepoints of `text`, mirroring
/// [`identity_h_mapping_pdf`], so `shift: 0` is a structurally identical no-op control that
/// must extract `text` verbatim.
#[cfg(all(feature = "pdf", feature = "ocr"))]
fn shifted_to_unicode_pdf(text: &str, shift: u8) -> Vec<u8> {
    shifted_to_unicode_pdf_pages(text, shift, 1, false)
}

/// [`shifted_to_unicode_pdf`] with `pages` identical pages; with `healthy_first_page` the first one
/// is mapped without the shift and the others carry no text at all, so only they need OCR.
#[cfg(all(feature = "pdf", feature = "ocr"))]
fn shifted_to_unicode_pdf_pages(text: &str, shift: u8, pages: usize, healthy_first_page: bool) -> Vec<u8> {
    use lopdf::content::{Content, Operation};
    use lopdf::{Document, Object, Stream, dictionary};

    fn rot(c: char, shift: u8) -> char {
        let shift = shift % 26;
        if c.is_ascii_lowercase() {
            ((((c as u8 - b'a') + shift) % 26) + b'a') as char
        } else if c.is_ascii_uppercase() {
            ((((c as u8 - b'A') + shift) % 26) + b'A') as char
        } else {
            c
        }
    }

    let cid_bytes: Vec<u8> = text.chars().flat_map(|c| (c as u32 as u16).to_be_bytes()).collect();

    let mut document = Document::with_version("1.5");
    let pages_id = document.new_object_id();

    let add_font = |document: &mut Document, shift: u8| {
        let descriptor_id = document.add_object(dictionary! {
            "Type" => "FontDescriptor",
            "FontName" => "Synth+Shifted",
            "Flags" => 4,
            "FontBBox" => vec![0.into(), (-200).into(), 1000.into(), 900.into()],
            "ItalicAngle" => 0,
            "Ascent" => 800,
            "Descent" => (-200),
            "CapHeight" => 700,
            "StemV" => 80,
        });
        let descendant_id = document.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "CIDFontType2",
            "BaseFont" => "Synth+Shifted",
            "CIDSystemInfo" => dictionary! {
                "Registry" => Object::string_literal("Adobe"),
                "Ordering" => Object::string_literal("Identity"),
                "Supplement" => 0,
            },
            "FontDescriptor" => descriptor_id,
            "CIDToGIDMap" => "Identity",
            "DW" => 600,
        });

        // Per-character `bfchar` entries rather than a `bfrange`: a ROT shift is not a fixed
        // offset once case wraps (`z` -> `a`, `Z` -> `A`), so each distinct source character
        // needs its own explicit mapping entry.
        let mut distinct: Vec<char> = text.chars().collect();
        distinct.sort_unstable();
        distinct.dedup();
        let mut bfchar_body = String::new();
        for c in &distinct {
            let mapped = rot(*c, shift);
            bfchar_body.push_str(&format!("<{:04X}> <{:04X}>\n", *c as u32, mapped as u32));
        }
        let to_unicode_cmap = format!(
            "/CIDInit /ProcSet findresource begin\n\
                 12 dict begin\n\
                 begincmap\n\
                 /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
                 /CMapName /Adobe-Identity-UCS def\n\
                 1 begincodespacerange\n\
                 <0000> <FFFF>\n\
                 endcodespacerange\n\
                 {} beginbfchar\n\
                 {}\
                 endbfchar\n\
                 endcmap\n\
                 CMapName currentdict /CMap defineresource pop\n\
                 end\n\
                 end",
            distinct.len(),
            bfchar_body
        );
        let to_unicode_id = document.add_object(Stream::new(dictionary! {}, to_unicode_cmap.into_bytes()));

        let font_dict = dictionary! {
            "Type" => "Font",
            "Subtype" => "Type0",
            "BaseFont" => "Synth+Shifted",
            "Encoding" => "Identity-H",
            "DescendantFonts" => vec![descendant_id.into()],
            "ToUnicode" => to_unicode_id,
        };
        document.add_object(font_dict)
    };
    let font_id = add_font(&mut document, shift);
    let first_page_font_id = if healthy_first_page {
        add_font(&mut document, 0)
    } else {
        font_id
    };

    let content = Content {
        operations: vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec!["F1".into(), 18.into()]),
            Operation::new("Td", vec![72.into(), 720.into()]),
            Operation::new("Tj", vec![Object::string_literal(cid_bytes)]),
            Operation::new("ET", vec![]),
        ],
    };
    let content_id = document.add_object(Stream::new(
        dictionary! {},
        content.encode().expect("shifted-mapping fixture content must encode"),
    ));
    let textless_content_id = document.add_object(Stream::new(dictionary! {}, b"q Q".to_vec()));
    let page_ids: Vec<Object> = (0..pages)
        .map(|index| {
            let page_font_id = if index == 0 { first_page_font_id } else { font_id };
            let page_content_id = if healthy_first_page && index > 0 {
                textless_content_id
            } else {
                content_id
            };
            document
                .add_object(dictionary! {
                    "Type" => "Page",
                    "Parent" => pages_id,
                    "Contents" => page_content_id,
                    "Resources" => dictionary! { "Font" => dictionary! { "F1" => page_font_id } },
                    "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
                })
                .into()
        })
        .collect();

    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Count" => page_ids.len() as i64,
            "Kids" => page_ids,
        }),
    );
    let catalog_id = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    document.trailer.set("Root", catalog_id);

    let mut bytes = Vec::new();
    document
        .save_to(&mut bytes)
        .expect("shifted-mapping fixture must serialize");
    bytes
}

/// Genuine English prose, single line, well over 600 characters -- three full
/// `language_detection::CHUNK_SIZE` chunks -- so `shifted_to_unicode_pdf`'s language-
/// plausibility detector has enough prose to render a verdict on (issue #1696). Public
/// domain (US Declaration of Independence, opening), pure ASCII letters/spaces so it
/// round-trips through a two-byte CID exactly.
#[cfg(all(feature = "pdf", feature = "ocr"))]
const WRONG_MAPPING_PROSE: &str = "When in the course of human events it becomes necessary \
        for one people to dissolve the political bands which have connected them with another \
        and to assume among the powers of the earth the separate and equal station to which the \
        laws of nature and of natures god entitle them a decent respect to the opinions of \
        mankind requires that they should declare the causes which impel them to the separation \
        we hold these truths to be self evident that all men are created equal that they are \
        endowed by their creator with certain unalienable rights that among these are life \
        liberty and the pursuit of happiness that to secure these rights governments are \
        instituted among men deriving their just powers from the consent of the governed";

/// ROT-`shift` over ASCII letters only, mirroring `shifted_to_unicode_pdf`'s own mapping so
/// the assertions below can predict the extracted text without re-deriving it.
#[cfg(all(feature = "pdf", feature = "ocr"))]
fn rot_ascii_letters(text: &str, shift: u8) -> String {
    let shift = shift % 26;
    text.chars()
        .map(|c| {
            if c.is_ascii_lowercase() {
                ((((c as u8 - b'a') + shift) % 26) + b'a') as char
            } else if c.is_ascii_uppercase() {
                ((((c as u8 - b'A') + shift) % 26) + b'A') as char
            } else {
                c
            }
        })
        .collect()
}

/// xberg#1696: a `/ToUnicode` CMap that resolves every glyph to a real, file-backed
/// character, but consistently the WRONG one (a ROT-3 shift), reads as ordinary,
/// structurally-clean prose to every character-shape heuristic -- including issue #1667's
/// provenance check, since the mapping tier really is `ToUnicode`, not `Fallback`. Only the
/// language/dictionary-plausibility signal can see that the decoded text is not English (or
/// any real language) at all.
#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr"))]
async fn test_auto_strategy_routes_wrong_mapping_page_to_ocr() {
    use crate::core::config::{OcrConfig, PageConfig};

    const OCR_TEXT: &str = "issue sixteen ninety six wrong mapping ocr replacement text";
    let plugins = mock_ocr_set("pdf-1696-auto-wrong-mapping-routing", OCR_TEXT);
    let shifted = rot_ascii_letters(WRONG_MAPPING_PROSE, 3);

    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: "pdf-1696-auto-wrong-mapping-routing".to_string(),
            language: vec!["eng".to_string()],
            ..Default::default()
        }),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let internal = PdfExtractor::new()
        .extract_content(
            &shifted_to_unicode_pdf(WRONG_MAPPING_PROSE, 3),
            "application/pdf",
            &config,
        )
        .await
        .expect("wrong-mapping PDF extraction should succeed");
    let derived =
        crate::extraction::derive::derive_extraction_result(internal, false, crate::core::config::OutputFormat::Plain);

    assert!(
        !derived.content.contains(&shifted),
        "the wrong-mapped native text must not survive to the final content: {:?}",
        derived.content
    );
    assert_eq!(
        derived.content.matches(OCR_TEXT).count(),
        1,
        "Auto-routed OCR content must occur exactly once: {:?}",
        derived.content
    );
    assert_eq!(
        derived.extraction_method,
        Some(ExtractionMethod::Ocr),
        "Auto strategy must record extraction_method: ocr for a wrong-mapped page"
    );

    let implausible_text_pages = derived.metadata.format.as_ref().and_then(|format| match format {
        crate::types::FormatMetadata::Pdf(pdf) => pdf.implausible_text_pages.clone(),
        _ => None,
    });
    assert_eq!(
        implausible_text_pages,
        Some(vec![1]),
        "the wrong-mapped page must be listed in implausible_text_pages"
    );
}

/// `shift: 0` control for the test above: a real `/ToUnicode` CMap whose mapping happens to
/// be the identity (equivalent to a correctly authored font) must never be routed to OCR --
/// the language-plausibility signal must not treat every `/ToUnicode`-bearing font as
/// suspect, only ones whose decoded text does not read as a real language.
#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr"))]
async fn test_auto_strategy_keeps_native_text_for_identity_to_unicode() {
    use crate::core::config::{OcrConfig, PageConfig};

    const OCR_TEXT: &str = "mock ocr text that must never appear in a clean extraction";
    let plugins = mock_ocr_set("pdf-1696-identity-false-positive", OCR_TEXT);

    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: "pdf-1696-identity-false-positive".to_string(),
            language: vec!["eng".to_string()],
            ..Default::default()
        }),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let internal = PdfExtractor::new()
        .extract_content(
            &shifted_to_unicode_pdf(WRONG_MAPPING_PROSE, 0),
            "application/pdf",
            &config,
        )
        .await
        .expect("identity-mapped PDF extraction should succeed");
    let derived =
        crate::extraction::derive::derive_extraction_result(internal, false, crate::core::config::OutputFormat::Plain);

    assert!(
        derived.content.contains(WRONG_MAPPING_PROSE),
        "genuinely mapped native text must survive to the final content: {:?}",
        derived.content
    );
    assert!(
        !derived.content.contains(OCR_TEXT),
        "a page whose ToUnicode mapping happens to be identity must not be routed to OCR: {:?}",
        derived.content
    );
    assert_eq!(
        derived.extraction_method,
        Some(ExtractionMethod::Native),
        "Auto strategy must keep extraction_method: native for a genuinely legible page"
    );

    let implausible_text_pages = derived.metadata.format.as_ref().and_then(|format| match format {
        crate::types::FormatMetadata::Pdf(pdf) => pdf.implausible_text_pages.clone(),
        _ => None,
    });
    assert_eq!(
        implausible_text_pages,
        Some(Vec::new()),
        "a page that reads as real English must not be listed as implausible"
    );
}

/// Table rows, not sentences: the line carries five alphabetic words but is over a third
/// ASCII digits, so the prose gate's digit-ratio bound rejects all of it. The mapping is
/// genuine and the text is correct; the document simply holds no prose for a language check
/// to read. This is the shape of an invoice, a form or an agenda packet -- exactly the
/// documents people scan (issue #1709). ~keep
#[cfg(all(feature = "pdf", feature = "ocr"))]
fn no_prose_table_text() -> String {
    (1..=25)
        .map(|row| format!("Item {row:04} Qty 12 Unit 45.00 Tax 3.75 Total 48.75"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Issue #1709: the language-plausibility check abstains on a page with too little prose to
/// judge, and an abstention is invisible. `implausible_text_pages: []` means both "every
/// page was checked and is fine" and "no page could be checked at all", so a caller holding
/// a document whose text layer decodes to the wrong letters cannot tell it from a clean one.
///
/// The document here is legitimate and correctly mapped, so it must stay native and must
/// flag no page. What must change is that the caller can see the check did not run.
#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr"))]
async fn test_document_without_prose_reports_that_plausibility_was_not_evaluated() {
    use crate::core::config::{OcrConfig, PageConfig};

    const OCR_TEXT: &str = "mock ocr text that must never appear for a legitimate table";
    let plugins = mock_ocr_set("pdf-1709-no-prose-abstention", OCR_TEXT);
    let table_text = no_prose_table_text();

    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: "pdf-1709-no-prose-abstention".to_string(),
            language: vec!["eng".to_string()],
            ..Default::default()
        }),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let internal = PdfExtractor::new()
        .extract_content(&shifted_to_unicode_pdf(&table_text, 0), "application/pdf", &config)
        .await
        .expect("table-only PDF extraction should succeed");
    let derived =
        crate::extraction::derive::derive_extraction_result(internal, false, crate::core::config::OutputFormat::Plain);

    assert_eq!(
        derived.extraction_method,
        Some(ExtractionMethod::Native),
        "a legitimate table document must stay native: {:?}",
        derived.extraction_method
    );
    assert!(
        !derived.content.contains(OCR_TEXT),
        "a legitimate table document must not be routed to OCR: {:?}",
        derived.content
    );

    let implausible_text_pages = derived.metadata.format.as_ref().and_then(|format| match format {
        crate::types::FormatMetadata::Pdf(pdf) => pdf.implausible_text_pages.clone(),
        _ => None,
    });
    assert_eq!(
        implausible_text_pages,
        Some(Vec::new()),
        "no page of a legitimate table document may be flagged as implausible"
    );

    let warnings = &derived.processing_warnings;
    assert!(
        warnings.iter().any(|warning| warning.message.contains("1709")),
        "a document the plausibility check could not judge on any page must say so, so that \
             an empty implausible_text_pages is not read as a clean bill of health: {warnings:?}"
    );
}

/// Forced OCR discards the native text layer, so the caller never receives the text the
/// plausibility check abstained on. Reporting the abstention there would describe content
/// nobody got and would close by advising the very thing the caller already did.
#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr"))]
async fn test_forced_ocr_does_not_report_a_plausibility_abstention() {
    use crate::core::config::{OcrConfig, PageConfig};

    const OCR_TEXT: &str = "forced ocr replacement text for the table only fixture of issue \
            one thousand seven hundred and nine with plenty of additional alphanumeric content \
            so the native alnum retention guard keeps this replacement in place";
    let plugins = mock_ocr_set("pdf-1709-forced-ocr-abstention", OCR_TEXT);
    let table_text = no_prose_table_text();

    let config = ExtractionConfig {
        ocr_mode: crate::OcrMode::Force,
        ocr: Some(OcrConfig {
            backend: "pdf-1709-forced-ocr-abstention".to_string(),
            language: vec!["eng".to_string()],
            ..Default::default()
        }),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let internal = PdfExtractor::new()
        .extract_content(&shifted_to_unicode_pdf(&table_text, 0), "application/pdf", &config)
        .await
        .expect("forced-OCR extraction of a table-only PDF should succeed");
    let derived =
        crate::extraction::derive::derive_extraction_result(internal, false, crate::core::config::OutputFormat::Plain);

    assert_eq!(
        derived.extraction_method,
        Some(ExtractionMethod::Ocr),
        "force_ocr must produce OCR text: {:?}",
        derived.extraction_method
    );

    let warnings = &derived.processing_warnings;
    assert!(
        !warnings.iter().any(|warning| warning.message.contains("1709")),
        "a caller who forced OCR must not be told the native layer could not be checked: \
             {warnings:?}"
    );
}

/// xberg#1338's "explicit OCR config" rule stays intact for the plausibility signal too: a
/// wrong-mapped page must not be silently, automatically OCR'd when the caller never
/// configured `ocr`. The defect must instead be surfaced as a warning, and the page's
/// native (implausible) text is what the caller gets back.
#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr"))]
#[serial]
async fn test_wrong_mapping_page_without_ocr_config_warns_and_keeps_native() {
    use crate::core::config::PageConfig;

    let shifted = rot_ascii_letters(WRONG_MAPPING_PROSE, 3);

    let config = ExtractionConfig {
        ocr: None,
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    };

    let internal = PdfExtractor::new()
        .extract_content(
            &shifted_to_unicode_pdf(WRONG_MAPPING_PROSE, 3),
            "application/pdf",
            &config,
        )
        .await
        .expect("wrong-mapping PDF extraction without an ocr config should still succeed");
    let derived =
        crate::extraction::derive::derive_extraction_result(internal, false, crate::core::config::OutputFormat::Plain);

    assert!(
        derived.content.contains(&shifted),
        "without an explicit ocr config the wrong-mapped native text must be kept: {:?}",
        derived.content
    );
    assert_eq!(
        derived.extraction_method,
        Some(ExtractionMethod::Native),
        "Auto strategy must not silently OCR a page with no explicit ocr config"
    );

    let warnings = &derived.processing_warnings;
    assert!(
        warnings.iter().any(|warning| warning.message.contains("1696")),
        "the defect must be surfaced as a warning naming issue #1696 when no ocr config is \
             present: {warnings:?}"
    );

    let implausible_text_pages = derived.metadata.format.as_ref().and_then(|format| match format {
        crate::types::FormatMetadata::Pdf(pdf) => pdf.implausible_text_pages.clone(),
        _ => None,
    });
    assert_eq!(
        implausible_text_pages,
        Some(vec![1]),
        "the metadata must still record the implausible page even though it was not OCR'd"
    );
}

/// The opt-in `OcrStrategy::ScannedPages` strategy reads `scanned_pages`, which
/// `record_implausible_text_pages` merges the language-plausibility signal into --
/// `scanned_pages_to_ocr` must therefore pick up a wrong-mapped page without needing its
/// own separate consultation of `implausible_text_pages`.
#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr"))]
async fn test_scanned_pages_strategy_ocrs_implausible_pages() {
    use crate::core::config::{OcrConfig, PageConfig};

    // Long enough that its alnum count clears `MIN_OCR_NATIVE_ALNUM_RETENTION_RATIO`
    // against `WRONG_MAPPING_PROSE`'s ~600 native alnum characters: that unrelated guard
    // (`ocr::document`, #1678-era) rejects an OCR replacement that "recovers" less than
    // half of a page the character-shape gate still calls structurally healthy -- which a
    // wrong-but-ordinary-looking ROT-3 mapping does, despite being unreadable. A short mock
    // string would be rejected by that guard before this test ever exercises the routing
    // decision it is meant to check. ~keep
    const OCR_TEXT: &str = "scanned pages strategy ocr replacement text for issue one thousand \
            six hundred ninety six demonstrating that the language plausibility signal correctly \
            routed this wrong mapped page through the mixed native and ocr merge path under the \
            configured scanned pages strategy and confirming the ocr backend actually produced \
            this replacement content for the page under test with plenty of additional \
            alphanumeric characters to clear the native alnum retention guard";
    let plugins = mock_ocr_set("pdf-1696-scanned-pages-strategy", OCR_TEXT);

    let config = ExtractionConfig {
        ocr_mode: crate::OcrMode::ScannedPages { min_confidence: 0.7 },
        ocr: Some(OcrConfig {
            backend: "pdf-1696-scanned-pages-strategy".to_string(),
            language: vec!["eng".to_string()],
            ..Default::default()
        }),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let internal = PdfExtractor::new()
        .extract_content(
            &shifted_to_unicode_pdf(WRONG_MAPPING_PROSE, 3),
            "application/pdf",
            &config,
        )
        .await
        .expect("wrong-mapping PDF extraction under ScannedPages should succeed");
    let derived =
        crate::extraction::derive::derive_extraction_result(internal, false, crate::core::config::OutputFormat::Plain);

    assert_eq!(
        derived.content.matches(OCR_TEXT).count(),
        1,
        "ScannedPages must route the implausible page to OCR via the merged scanned_pages \
             field: {:?}",
        derived.content
    );
    // The `ScannedPages` strategy always routes through the mixed OCR/native merge path
    // (`extract_mixed_ocr_native`), which reports `Mixed` whenever any page was replaced --
    // never `Ocr`, which is reserved for the whole-document `force_ocr`/`Auto` fallback
    // path. See `test_scanned_page_strategy_automatically_routes_only_the_scan_to_ocr` for
    // the same assertion on an unrelated fixture. ~keep
    assert_eq!(derived.extraction_method, Some(ExtractionMethod::Mixed));
}

/// Two pages: page one holds invented labels, each drawn one letter at a time (a letter, a space glyph, a
/// letter), six labels to a row, so its native text reads as one-letter words; page two is ordinary prose.
/// Only page one fails the native-text check, and only on its one-letter words. ~keep
#[cfg(all(feature = "pdf", feature = "ocr"))]
fn letter_by_letter_labels_pdf(labels: &[&str]) -> Vec<u8> {
    use lopdf::content::{Content, Operation};
    use lopdf::{Document, Object, Stream, dictionary};

    let mut document = Document::with_version("1.5");
    let pages_id = document.new_object_id();
    let font_id = document.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Courier",
    });
    let mut label_ops = vec![
        Operation::new("BT", vec![]),
        Operation::new("Tf", vec!["F1".into(), 6.into()]),
    ];
    for (row, row_labels) in labels.chunks(6).enumerate() {
        let y = 760.0 - 8.0 * row as f32;
        let mut x = 40.0_f32;
        for label in row_labels {
            for glyph in label.chars().flat_map(|letter| [letter, ' ']) {
                label_ops.push(Operation::new(
                    "Tm",
                    vec![1.into(), 0.into(), 0.into(), 1.into(), x.into(), y.into()],
                ));
                label_ops.push(Operation::new("Tj", vec![Object::string_literal(glyph.to_string())]));
                x += 3.6;
            }
            x += 3.6;
        }
    }
    label_ops.push(Operation::new("ET", vec![]));
    let mut prose_ops = vec![
        Operation::new("BT", vec![]),
        Operation::new("Tf", vec!["F1".into(), 11.into()]),
    ];
    for (row, line) in [
        "The committee reviewed the annual budget and approved the proposal for the new library.",
        "Members asked for a report on maintenance costs before the next meeting in the spring.",
        "The chair thanked the volunteers and closed the session after the final vote was counted.",
    ]
    .iter()
    .enumerate()
    {
        prose_ops.push(Operation::new(
            "Td",
            vec![
                (if row == 0 { 40 } else { 0 }).into(),
                (if row == 0 { 700 } else { -16 }).into(),
            ],
        ));
        prose_ops.push(Operation::new("Tj", vec![Object::string_literal(*line)]));
    }
    prose_ops.push(Operation::new("ET", vec![]));
    let mut page_ids = Vec::new();
    for operations in [label_ops, prose_ops] {
        let content_id = document.add_object(Stream::new(
            dictionary! {},
            Content { operations }.encode().expect("label page content must encode"),
        ));
        page_ids.push(document.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        }));
    }
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => page_ids.iter().map(|id| Object::Reference(*id)).collect::<Vec<_>>(),
            "Count" => 2,
        }),
    );
    let catalog_id = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    document.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).expect("label page PDF must serialize");
    bytes
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
const LABEL_PAGE_WORDS: [&str; 6] = ["OAKLEAF", "MARLOW", "TERNWICK", "HOLLIS", "BRAMBLE", "SEDGE"];

/// The content that an extraction of the two-page document returns when the OCR backend answers `ocr_text`. ~keep
#[cfg(all(feature = "pdf", feature = "ocr"))]
async fn label_page_content_with_ocr(name: &'static str, ocr_text: &'static str) -> String {
    use crate::core::config::{OcrConfig, OcrPipelineConfig, OcrPipelineStage, PageConfig};

    let plugins = mock_ocr_set(name, ocr_text);
    let labels: Vec<&str> = (0..300)
        .map(|n| LABEL_PAGE_WORDS[(n * 5 + n / 3) % LABEL_PAGE_WORDS.len()])
        .collect();
    // An explicit one-stage pipeline: the route that judges each OCR page against its native text. ~keep
    let stage = OcrPipelineStage {
        backend: name.to_string(),
        priority: 100,
        language: None,
        preprocessing: None,
        tesseract_config: None,
        paddle_ocr_settings: None,
        vlm_config: None,
        backend_options: None,
    };
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: name.to_string(),
            language: vec!["eng".to_string()],
            pipeline: Some(OcrPipelineConfig {
                stages: vec![stage],
                quality_thresholds: crate::core::config::OcrQualityThresholds::default(),
            }),
            ..Default::default()
        }),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());
    let internal = PdfExtractor::new()
        .extract_content(&letter_by_letter_labels_pdf(&labels), "application/pdf", &config)
        .await
        .expect("the label document must extract");
    crate::extraction::derive::derive_extraction_result(internal, false, crate::core::config::OutputFormat::Plain)
        .content
}

/// OCR that answers a few words for the label page keeps under half of its letters: the page keeps its
/// native text (#4015). ~keep
#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr"))]
#[serial]
async fn test_letter_by_letter_label_page_keeps_native_text_when_ocr_reads_little() {
    const OCR_TEXT: &str = "OAKLEAF MARLOW TERNWICK";
    let content = label_page_content_with_ocr("pdf-4015-reads-little", OCR_TEXT).await;
    assert!(
        content.split_whitespace().count() > 1500,
        "the native letters must stay: {} words",
        content.split_whitespace().count()
    );
    assert!(
        !content.contains(OCR_TEXT),
        "the three-word OCR answer must not replace the page"
    );
    assert!(content.contains("annual budget"), "page two keeps its native text");
}

/// Control: OCR that reads every label as a whole word keeps all the letters, so its text replaces the
/// one-letter words of the page, as before (#4015). ~keep
#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr"))]
#[serial]
async fn test_letter_by_letter_label_page_still_goes_to_ocr_when_ocr_reads_it_all() {
    let labels: Vec<&str> = (0..300)
        .map(|n| LABEL_PAGE_WORDS[(n * 5 + n / 3) % LABEL_PAGE_WORDS.len()])
        .collect();
    let ocr_text: &'static str = Box::leak(labels.join(" ").into_boxed_str());
    let content = label_page_content_with_ocr("pdf-4015-reads-all", ocr_text).await;
    assert!(
        content.contains(ocr_text),
        "OCR text that keeps every letter replaces the page: {content:?}"
    );
    assert!(content.contains("annual budget"), "page two keeps its native text");
}

/// A single page with a non-origin, negative-origin `MediaBox [10 -100 622 692]` (GH#1653)
/// and two font sizes -- a 24pt heading line and a 10pt body paragraph, both at known raw
/// user-space positions -- so hierarchy clustering assigns a heading level to the first and
/// leaves the second as body text. `rotate` optionally sets `/Rotate` on the page (GH#1654).
#[cfg(feature = "pdf")]
fn coordinate_frame_test_pdf(rotate: Option<i32>) -> Vec<u8> {
    coordinate_frame_test_pdf_with_crop(rotate, None)
}

#[cfg(feature = "pdf")]
fn coordinate_frame_test_pdf_with_crop(rotate: Option<i32>, crop_box: Option<[i32; 4]>) -> Vec<u8> {
    use lopdf::content::{Content, Operation};
    use lopdf::{Document, Object, Stream, dictionary};

    let mut document = Document::with_version("1.5");
    let pages_id = document.new_object_id();
    let font_id = document.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });

    let content = Content {
        operations: vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec!["F1".into(), 24.into()]),
            Operation::new("Td", vec![82.into(), 500.into()]),
            Operation::new("Tj", vec![Object::string_literal("Coordinate Frame Heading")]),
            Operation::new("ET", vec![]),
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec!["F1".into(), 10.into()]),
            Operation::new("Td", vec![82.into(), 460.into()]),
            Operation::new(
                "Tj",
                vec![Object::string_literal(
                    "This is a body paragraph with enough ordinary words to cluster as body text below the heading.",
                )],
            ),
            Operation::new("ET", vec![]),
        ],
    };
    let content_id = document.add_object(Stream::new(
        dictionary! {},
        content.encode().expect("coordinate frame fixture content must encode"),
    ));

    let mut page_dict = dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content_id,
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
        "MediaBox" => vec![10.into(), (-100).into(), 622.into(), 692.into()],
    };
    if let Some(rotate) = rotate {
        page_dict.set("Rotate", rotate);
    }
    if let Some(crop_box) = crop_box {
        page_dict.set(
            "CropBox",
            vec![
                crop_box[0].into(),
                crop_box[1].into(),
                crop_box[2].into(),
                crop_box[3].into(),
            ],
        );
    }
    let page_id = document.add_object(page_dict);

    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
        }),
    );
    let catalog_id = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    document.trailer.set("Root", catalog_id);

    let mut bytes = Vec::new();
    document
        .save_to(&mut bytes)
        .expect("coordinate frame fixture PDF must serialize");
    bytes
}

#[cfg(feature = "pdf")]
fn coordinate_frame_extraction_config() -> ExtractionConfig {
    use crate::core::config::{HierarchyConfig, PdfConfig};

    ExtractionConfig {
        pdf_options: Some(PdfConfig {
            hierarchy: Some(HierarchyConfig {
                enabled: true,
                ..HierarchyConfig::default()
            }),
            ..PdfConfig::default()
        }),
        ..ExtractionConfig::default()
    }
}

#[tokio::test]
#[cfg(feature = "pdf")]
async fn pdf_page_coordinate_frame_reports_raw_media_box_origin_and_unswapped_extent() {
    let content = coordinate_frame_test_pdf(None);
    let config = coordinate_frame_extraction_config();
    let extractor = PdfExtractor::new();
    let result = extractor
        .extract_content(&content, "application/pdf", &config)
        .await
        .expect("coordinate frame fixture must extract");

    let frames = result
        .metadata
        .additional
        .get("pdf_page_coordinate_frames")
        .expect("pdf_page_coordinate_frames must be present for a page with a usable MediaBox")
        .as_array()
        .expect("pdf_page_coordinate_frames must be a JSON array");
    assert_eq!(frames.len(), 1, "exactly one page has a usable MediaBox");

    let frame = &frames[0];
    assert_eq!(frame["page_number"], serde_json::json!(1));
    assert_eq!(frame["origin_x"], serde_json::json!(10.0));
    assert_eq!(frame["origin_y"], serde_json::json!(-100.0));
    assert_eq!(frame["width"], serde_json::json!(612.0));
    assert_eq!(frame["height"], serde_json::json!(792.0));
    assert_eq!(frame["unit"], serde_json::json!("point"));
    assert_eq!(frame["origin"], serde_json::json!("bottom_left"));
    assert_eq!(frame["clockwise_rotation"], serde_json::json!(0));

    let typed = &result.pdf_page_coordinate_frames;
    assert_eq!(typed.len(), 1);
    assert_eq!(typed[0].page_number, 1);
    assert_eq!((typed[0].origin_x, typed[0].origin_y), (10.0, -100.0));
    assert_eq!((typed[0].width, typed[0].height), (612.0, 792.0));
    assert_eq!(
        serde_json::to_value(typed[0]).expect("typed frame serializes"),
        *frame,
        "the typed field and the additional key must carry the same record"
    );
}

#[tokio::test]
#[cfg(feature = "pdf")]
async fn pdf_page_coordinate_frame_reports_rotation_without_swapping_extent() {
    let content = coordinate_frame_test_pdf(Some(90));
    let config = coordinate_frame_extraction_config();
    let extractor = PdfExtractor::new();
    let result = extractor
        .extract_content(&content, "application/pdf", &config)
        .await
        .expect("rotated coordinate frame fixture must extract");

    let frames = result
        .metadata
        .additional
        .get("pdf_page_coordinate_frames")
        .expect("pdf_page_coordinate_frames must be present for a page with a usable MediaBox")
        .as_array()
        .expect("pdf_page_coordinate_frames must be a JSON array");
    assert_eq!(frames.len(), 1);

    let frame = &frames[0];
    assert_eq!(frame["clockwise_rotation"], serde_json::json!(90));
    // Deliberately un-swapped: this describes raw PDF user space, not the displayed frame.
    assert_eq!(frame["width"], serde_json::json!(612.0));
    assert_eq!(frame["height"], serde_json::json!(792.0));
    let typed = result
        .pdf_page_coordinate_frames
        .first()
        .expect("typed rotated PDF frame must be present");
    assert_eq!(typed.clockwise_rotation, 90);
    assert_eq!((typed.width, typed.height), (612.0, 792.0));
}

#[tokio::test]
#[cfg(feature = "pdf")]
async fn pdf_page_coordinate_frame_reports_media_box_not_crop_box() {
    let content = coordinate_frame_test_pdf_with_crop(None, Some([50, 50, 500, 600]));
    let config = coordinate_frame_extraction_config();
    let extractor = PdfExtractor::new();
    let result = extractor
        .extract_content(&content, "application/pdf", &config)
        .await
        .expect("cropped coordinate frame fixture must extract");

    let typed = result
        .pdf_page_coordinate_frames
        .first()
        .expect("the page frame must be present");
    assert_eq!(typed.page_number, 1);
    assert_eq!((typed.origin_x, typed.origin_y), (10.0, -100.0));
    assert_eq!((typed.width, typed.height), (612.0, 792.0));
    assert_eq!(
        result.metadata.additional.get("pdf_page_coordinate_frames"),
        Some(&serde_json::json!([typed])),
        "the additional key must mirror the typed frame exactly"
    );
}

#[tokio::test]
#[cfg(feature = "pdf")]
async fn pdf_page_coordinate_frame_omits_page_with_malformed_rotation() {
    let content = coordinate_frame_test_pdf(Some(135));
    let config = coordinate_frame_extraction_config();
    let extractor = PdfExtractor::new();
    let result = extractor
        .extract_content(&content, "application/pdf", &config)
        .await
        .expect("malformed-rotation fixture must still extract successfully");

    assert!(
        !result.elements.is_empty(),
        "extraction must otherwise be unaffected by the malformed /Rotate"
    );

    match result.metadata.additional.get("pdf_page_coordinate_frames") {
        None => {}
        Some(value) => {
            let frames = value.as_array().expect("pdf_page_coordinate_frames must be an array");
            assert!(
                frames.is_empty(),
                "page with malformed /Rotate must be omitted entirely, got {frames:?}"
            );
        }
    }
    assert!(
        result.pdf_page_coordinate_frames.is_empty(),
        "a page with malformed /Rotate must have no typed frame either"
    );
}

#[test]
fn flat_plain_text_retains_table_asset_without_duplicate_rendering() {
    const TABLE_TEXT: &str = "Account balance 42";

    let mut doc = InternalDocument::new("pdf");
    doc.push_element(InternalElement::text(ElementKind::Paragraph, TABLE_TEXT, 0));
    let table = crate::types::Table {
        cells: vec![vec!["Account balance".to_string(), "42".to_string()]],
        page_number: 1,
        bounding_box: None,
        ..Default::default()
    };

    attach_unrepresented_tables(&mut doc, vec![table]);
    inject_unrepresented_table_elements(&mut doc, false, |_| ElementSource::Native);

    assert_eq!(doc.tables.len(), 1, "table assets must remain available to callers");
    assert!(
        !doc.elements
            .iter()
            .any(|element| matches!(element.kind, ElementKind::Table { .. })),
        "flat plain text must not append a second renderable copy of native table text"
    );

    let result =
        crate::extraction::derive::derive_extraction_result(doc, true, crate::core::config::OutputFormat::Plain);
    assert_eq!(result.content.matches(TABLE_TEXT).count(), 1);
    assert_eq!(result.tables.len(), 1);
}

#[test]
fn table_element_injection_remains_available_for_structured_output() {
    let mut doc = InternalDocument::new("pdf");
    let table = crate::types::Table {
        cells: vec![vec!["Heading".to_string(), "Value".to_string()]],
        page_number: 1,
        bounding_box: None,
        ..Default::default()
    };

    attach_unrepresented_tables(&mut doc, vec![table]);
    inject_unrepresented_table_elements(&mut doc, true, |_| ElementSource::Native);

    assert_eq!(doc.tables.len(), 1);
    assert_eq!(
        doc.elements
            .iter()
            .filter(|element| matches!(element.kind, ElementKind::Table { .. }))
            .count(),
        1,
        "structured and OCR paths must still be able to render attached table assets"
    );
}

/// pdfa_031: the structure-coverage safeguard falls back to `flat_pdf_document`,
/// which carries no `Table` element, so a table reconstructed from prose that is
/// still in the flat text used to be rendered a second time.
#[test]
fn structured_output_skips_tables_already_present_in_the_element_stream() {
    let mut doc = InternalDocument::new("pdf");
    doc.push_element(InternalElement::text(
        ElementKind::Paragraph,
        "Persons committed to the custody of a sheriff shall be confined\nin the facilities designated by law.",
        0,
    ));
    let table = crate::types::Table {
        cells: vec![
            vec![
                "Persons committed to the custody".to_string(),
                "of a sheriff".to_string(),
            ],
            vec![
                "shall be confined in the facilities".to_string(),
                "designated by law".to_string(),
            ],
        ],
        page_number: 1,
        bounding_box: None,
        ..Default::default()
    };

    attach_unrepresented_tables(&mut doc, vec![table]);
    inject_unrepresented_table_elements(&mut doc, true, |_| ElementSource::Native);

    assert_eq!(doc.tables.len(), 1, "table assets must remain available to callers");
    assert!(
        !doc.elements
            .iter()
            .any(|element| matches!(element.kind, ElementKind::Table { .. })),
        "a table whose cells are already rendered must not be injected a second time"
    );
}

#[test]
fn structured_output_still_injects_tables_missing_from_the_element_stream() {
    let mut doc = InternalDocument::new("pdf");
    doc.push_element(InternalElement::text(
        ElementKind::Paragraph,
        "Narrative prose that shares none of the tabulated content.",
        0,
    ));
    let table = crate::types::Table {
        cells: vec![
            vec!["Region".to_string(), "Revenue".to_string(), "Growth".to_string()],
            vec!["North".to_string(), "1200".to_string(), "4 percent".to_string()],
            vec!["South".to_string(), "980".to_string(), "7 percent".to_string()],
        ],
        page_number: 1,
        bounding_box: None,
        ..Default::default()
    };

    attach_unrepresented_tables(&mut doc, vec![table]);
    inject_unrepresented_table_elements(&mut doc, true, |_| ElementSource::Native);

    assert_eq!(
        doc.elements
            .iter()
            .filter(|element| matches!(element.kind, ElementKind::Table { .. }))
            .count(),
        1,
        "dropped table content must still be recovered by injection"
    );
}

/// The containment check abstains below `OCR_MERGE_POLICY.min_table_tokens_for_containment`, so a
/// short table cannot be suppressed by an incidental token overlap.
#[test]
fn short_tables_are_injected_even_when_their_tokens_appear_in_the_text() {
    let mut doc = InternalDocument::new("pdf");
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "total 42 balance", 0));
    let table = crate::types::Table {
        cells: vec![vec!["Total".to_string(), "42".to_string()]],
        page_number: 1,
        bounding_box: None,
        ..Default::default()
    };

    attach_unrepresented_tables(&mut doc, vec![table]);
    inject_unrepresented_table_elements(&mut doc, true, |_| ElementSource::Native);

    assert_eq!(
        doc.elements
            .iter()
            .filter(|element| matches!(element.kind, ElementKind::Table { .. }))
            .count(),
        1
    );
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn ocr_tables_replace_native_tables_and_are_sorted() {
    let table = |label: &str, page_number| crate::types::Table {
        cells: vec![vec![label.to_string()]],
        page_number,
        bounding_box: None,
        ..Default::default()
    };
    let mut tables = vec![table("native", 1)];

    replace_tables_with_ocr_output(&mut tables, vec![table("ocr-page-2", 2), table("ocr-page-1", 1)]);

    assert_eq!(tables.len(), 2);
    assert_eq!(test_table_label(&tables[0]), "ocr-page-1");
    assert_eq!(test_table_label(&tables[1]), "ocr-page-2");
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn empty_ocr_tables_preserve_native_tables() {
    let mut tables = vec![crate::types::Table {
        cells: vec![vec!["native".to_string()]],
        page_number: 1,
        bounding_box: None,
        ..Default::default()
    }];

    replace_tables_with_ocr_output(&mut tables, Vec::new());

    assert_eq!(tables.len(), 1);
    assert_eq!(test_table_label(&tables[0]), "native");
}

/// GH#1670: a mixed-path document where only page 2 goes to OCR must keep the native
/// tables of every other page. The bug replaced the whole document's table list with only
/// page 2's OCR table, dropping pages 1 and 3 entirely.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn mixed_ocr_tables_replace_only_the_pages_ocr_produced_a_table_for() {
    let native_table = |page_number| crate::types::Table {
        cells: vec![vec![format!("native-page-{page_number}")]],
        page_number,
        bounding_box: None,
        ..Default::default()
    };
    let mut tables = vec![native_table(1), native_table(2), native_table(3)];

    let mut ocr_page = InternalDocument::new("pdf");
    ocr_page.tables.push(crate::types::Table {
        cells: vec![vec!["ocr-page-2".to_string()]],
        page_number: 2,
        bounding_box: None,
        ..Default::default()
    });
    let structured_pages = ahash::AHashMap::from([(2, ocr_page)]);

    merge_mixed_ocr_tables(&mut tables, &structured_pages);

    assert_eq!(
        tables.len(),
        3,
        "pages 1 and 3 were never sent to OCR; their native tables must survive"
    );
    assert_eq!(test_table_label(&tables[0]), "native-page-1");
    assert_eq!(
        test_table_label(&tables[1]),
        "ocr-page-2",
        "page 2 went to OCR; its native table is superseded"
    );
    assert_eq!(test_table_label(&tables[2]), "native-page-3");
}

/// A read can find one of the two tables of a page, or the lower third of one.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn an_ocr_table_replaces_only_the_native_tables_that_it_covers() {
    let table = |label: &str, y0: f64, y1: f64| crate::types::Table {
        cells: vec![vec![label.to_string()]],
        page_number: 1,
        bounding_box: Some(crate::types::BoundingBox {
            x0: 50.0,
            y0,
            x1: 550.0,
            y1,
        }),
        ..Default::default()
    };
    let merged = |ocr: &[crate::types::Table]| {
        let mut tables = vec![table("upper", 400.0, 700.0), table("lower", 50.0, 350.0)];
        let mut ocr_page = InternalDocument::new("pdf");
        ocr_page.tables.extend(ocr.iter().cloned());
        merge_mixed_ocr_tables(&mut tables, &ahash::AHashMap::from([(1, ocr_page)]));
        tables.iter().map(test_table_label).collect::<Vec<_>>().join(" ")
    };
    assert_eq!(merged(&[table("ocr", 395.0, 690.0)]), "lower ocr");
    assert_eq!(
        merged(&[table("ocr", 50.0, 150.0)]),
        "upper lower ocr",
        "a third of a table"
    );
    assert_eq!(merged(&[table("specks", 760.0, 780.0)]), "upper lower specks");
    assert_eq!(
        merged(&[table("a", 50.0, 150.0), table("b", 160.0, 260.0)]),
        "upper a b",
        "two parts of one table"
    );
}

/// A page that goes to OCR but whose OCR pass finds no table must keep its native table,
/// the same rule `replace_tables_with_ocr_output` applies when OCR finds nothing anywhere.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn a_page_ocr_ran_on_but_found_no_table_for_keeps_its_native_table() {
    let mut tables = vec![crate::types::Table {
        cells: vec![vec!["native-page-1".to_string()]],
        page_number: 1,
        bounding_box: None,
        ..Default::default()
    }];

    // Page 1 went to OCR (it is a key in structured_pages) but produced no table there.
    let structured_pages = ahash::AHashMap::from([(1, InternalDocument::new("pdf"))]);

    merge_mixed_ocr_tables(&mut tables, &structured_pages);

    assert_eq!(tables.len(), 1);
    assert_eq!(test_table_label(&tables[0]), "native-page-1");
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn full_ocr_flat_fallback_never_selects_stale_native_document() {
    let mut native = InternalDocument::new("pdf");
    native.push_element(InternalElement::text(ElementKind::Paragraph, "stale native content", 0));

    let (doc, origin, structured) = select_pdf_document(
        ExtractionMethod::Ocr,
        "authoritative OCR content",
        "application/pdf",
        Some(native),
        None,
        None,
        None,
        None,
        &crate::core::config::OutputFormat::Markdown,
    );

    assert_eq!(origin, PdfDocumentOrigin::Ocr);
    assert!(!structured);
    assert!(
        doc.elements
            .iter()
            .any(|element| element.text == "authoritative OCR content")
    );
    assert!(
        !doc.elements
            .iter()
            .any(|element| element.text == "stale native content")
    );
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn mixed_origin_replaces_only_targeted_structured_page() {
    let mut native = InternalDocument::new("pdf");
    let table = crate::types::Table {
        cells: vec![vec!["native table".to_string()]],
        page_number: 2,
        bounding_box: None,
        ..Default::default()
    };
    native.tables.push(table.clone());
    native.push_element(InternalElement::text(ElementKind::Paragraph, "native page one", 0).with_page(1));
    native.push_element(InternalElement::text(ElementKind::PageBreak, "", 0));
    native.push_element(InternalElement::text(ElementKind::Paragraph, "stale page two", 0).with_page(2));
    native.push_element(InternalElement::text(ElementKind::Table { table_index: 0 }, "", 0).with_page(2));
    let mut results = ahash::AHashMap::new();
    results.insert(2, "OCR page two".to_string());

    let (mut doc, origin, structured) = select_pdf_document(
        ExtractionMethod::Mixed,
        "flat text must not be selected",
        "application/pdf",
        Some(native),
        None,
        Some(&results),
        None,
        None,
        &crate::core::config::OutputFormat::Markdown,
    );

    assert_eq!(origin, PdfDocumentOrigin::Mixed);
    assert!(structured);
    assert!(doc.elements.iter().any(|element| element.text == "native page one"));
    assert!(doc.elements.iter().any(|element| element.text == "OCR page two"));
    assert!(!doc.elements.iter().any(|element| element.text == "stale page two"));
    attach_unrepresented_tables(&mut doc, vec![table]);
    inject_unrepresented_table_elements(&mut doc, false, |_| ElementSource::Native);
    assert_eq!(doc.tables.len(), 1, "structured table data must remain available");
    assert!(
        !doc.elements
            .iter()
            .any(|element| matches!(element.kind, ElementKind::Table { .. })),
        "target-page table markup must not be re-injected after OCR replacement"
    );
}

/// A fully scanned PDF has no native text layer at all, so
/// `extract_document_structure_from_segments` (native pipeline) runs over zero
/// segments, produces zero elements, and its caller collapses that to
/// `pre_rendered_doc: None` (see `extraction.rs`'s `Ok(_) => None` arm). Before this
/// fix, `ExtractionMethod::Mixed`'s `None` branch ignored `structured_ocr_pages`
/// entirely and returned `flat_pdf_document`, which only ever emits `Paragraph`
/// elements -- discarding every heading the document-global OCR heuristic recovered
/// (matches the `ordinance_2197_scanned.pdf` field observation: `blocks_to_paragraphs`
/// found ~71 headings, but the returned document, and its rendered markdown, had zero).
/// Fails on unfixed code: `doc.elements` has no `Heading` (only the flat `Paragraph`
/// from `text`), and the rendered markdown has no `#` line.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn mixed_without_native_document_still_renders_ocr_structure_as_markdown() {
    let mut results = ahash::AHashMap::new();
    results.insert(1u32, "ANNUAL REPORT OVERVIEW\n\nReport body text.".to_string());

    let mut structured_page = InternalDocument::new("pdf");
    structured_page.push_element(
        InternalElement::text(ElementKind::Heading { level: 1 }, "ANNUAL REPORT OVERVIEW", 0).with_page(1),
    );
    structured_page.push_element(InternalElement::text(ElementKind::Paragraph, "Report body text.", 0).with_page(1));
    let mut structured_pages = ahash::AHashMap::new();
    structured_pages.insert(1u32, structured_page);

    let text = "ANNUAL REPORT OVERVIEW\n\nReport body text.";
    let boundaries = vec![crate::types::PageBoundary {
        byte_start: 0,
        byte_end: text.len(),
        page_number: 1,
    }];

    let (doc, origin, structured) = select_pdf_document(
        ExtractionMethod::Mixed,
        text,
        "application/pdf",
        None, // no native document -- the fully-scanned-PDF case
        None,
        Some(&results),
        Some(&structured_pages),
        Some(&boundaries),
        &crate::core::config::OutputFormat::Markdown,
    );

    assert_eq!(origin, PdfDocumentOrigin::Mixed);
    assert!(
        structured,
        "a document assembled from OCR-recovered structure must be reported as structured"
    );
    assert!(
        doc.elements
            .iter()
            .any(|element| matches!(element.kind, ElementKind::Heading { .. })),
        "expected a Heading element to survive the merge when there is no native document; \
             got element kinds: {:?}",
        doc.elements.iter().map(|element| &element.kind).collect::<Vec<_>>()
    );

    let markdown = crate::rendering::render_markdown(&doc);
    assert!(
        markdown.contains("# ANNUAL REPORT OVERVIEW"),
        "OCR document-global heading structure must reach the rendered markdown even when \
             native xberg_native_pdf extraction produced no structured document: {markdown:?}"
    );
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn full_ocr_structured_without_ocr_tables_injects_native_fallback_once() {
    let ocr_doc = InternalDocument::new("pdf");
    let table = crate::types::Table {
        cells: vec![vec!["native fallback".to_string()]],
        page_number: 1,
        bounding_box: None,
        ..Default::default()
    };
    let (mut doc, origin, structured) = select_pdf_document(
        ExtractionMethod::Ocr,
        "OCR content",
        "application/pdf",
        None,
        Some(ocr_doc),
        None,
        None,
        None,
        &crate::core::config::OutputFormat::Markdown,
    );
    let allow_injection = !structured || (origin == PdfDocumentOrigin::Ocr && doc.tables.is_empty());

    attach_unrepresented_tables(&mut doc, vec![table]);
    inject_unrepresented_table_elements(&mut doc, allow_injection, |_| ElementSource::Native);

    assert_eq!(doc.tables.len(), 1);
    assert_eq!(
        doc.elements
            .iter()
            .filter(|element| matches!(element.kind, ElementKind::Table { .. }))
            .count(),
        1
    );
}

#[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-pipeline")))]
#[test]
fn preparing_ocr_layout_inputs_transfers_raster_ownership() {
    let image = image::RgbImage::from_pixel(4, 3, image::Rgb([1, 2, 3]));
    let original_pixels = image.as_ptr();
    let detections = vec![crate::layout::DetectionResult {
        page_width: 4,
        page_height: 3,
        detections: Vec::new(),
        deformation: None,
    }];

    let (images, detections) = prepare_ocr_layout_inputs(vec![std::sync::Arc::new(image)], detections);

    let image::DynamicImage::ImageRgb8(transferred) = &images[0] else {
        panic!("RGB raster must retain its storage type");
    };
    assert_eq!(transferred.as_ptr(), original_pixels);
    assert_eq!((detections[0].page_width, detections[0].page_height), (4, 3));
}

#[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-pipeline")))]
#[test]
fn preparing_ocr_layout_inputs_discards_only_mismatched_page_detections() {
    let images = vec![
        std::sync::Arc::new(image::RgbImage::new(4, 3)),
        std::sync::Arc::new(image::RgbImage::new(8, 6)),
    ];
    let detections = vec![
        crate::layout::DetectionResult {
            page_width: 4,
            page_height: 3,
            detections: Vec::new(),
            deformation: None,
        },
        crate::layout::DetectionResult {
            page_width: 16,
            page_height: 12,
            detections: Vec::new(),
            deformation: None,
        },
    ];

    let (_, detections) = prepare_ocr_layout_inputs(images, detections);

    assert_eq!((detections[0].page_width, detections[0].page_height), (4, 3));
    assert_eq!((detections[1].page_width, detections[1].page_height), (8, 6));
    assert!(detections[1].detections.is_empty());
}

#[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-pipeline")))]
#[test]
fn preparing_ocr_layout_inputs_repairs_detection_cardinality() {
    let images = vec![
        std::sync::Arc::new(image::RgbImage::new(4, 3)),
        std::sync::Arc::new(image::RgbImage::new(8, 6)),
    ];

    let (_, detections) = prepare_ocr_layout_inputs(images, Vec::new());

    assert_eq!(detections.len(), 2);
    assert_eq!((detections[0].page_width, detections[0].page_height), (4, 3));
    assert_eq!((detections[1].page_width, detections[1].page_height), (8, 6));
}

#[cfg(feature = "ocr")]
fn mk_decision(fallback: bool, whole_doc_failure: bool, failing_pages: Vec<u32>) -> ocr::OcrFallbackDecision {
    ocr::OcrFallbackDecision {
        stats: ocr::NativeTextStats::default(),
        avg_non_whitespace: 0.0,
        avg_alnum: 0.0,
        fallback,
        failing_pages,
        whole_doc_failure,
    }
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
struct MockPdfOcrBackend {
    name: &'static str,
    content: &'static str,
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
impl crate::plugins::Plugin for MockPdfOcrBackend {
    fn name(&self) -> &str {
        self.name
    }

    fn version(&self) -> String {
        "1.0.0".to_string()
    }

    fn initialize(&self) -> crate::Result<()> {
        Ok(())
    }

    fn shutdown(&self) -> crate::Result<()> {
        Ok(())
    }
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
#[async_trait::async_trait]
impl crate::plugins::OcrBackend for MockPdfOcrBackend {
    fn backend_type(&self) -> crate::plugins::OcrBackendType {
        crate::plugins::OcrBackendType::Custom
    }

    fn supports_language(&self, _lang: &str) -> bool {
        true
    }

    async fn process_image(
        &self,
        _image_bytes: &[u8],
        _config: &crate::core::config::OcrConfig,
    ) -> crate::Result<crate::types::ExtractedDocument> {
        Ok(crate::types::ExtractedDocument {
            content: self.content.to_string(),
            mime_type: std::borrow::Cow::Borrowed("text/plain"),
            ..Default::default()
        })
    }
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
fn mock_ocr_set(name: &'static str, content: &'static str) -> std::sync::Arc<crate::plugins::set::PluginSet> {
    crate::plugins::set::PluginSet::with_ocr_backends([std::sync::Arc::new(MockPdfOcrBackend { name, content })])
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
struct FailingPdfOcrBackend {
    name: &'static str,
    message: &'static str,
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
impl crate::plugins::Plugin for FailingPdfOcrBackend {
    fn name(&self) -> &str {
        self.name
    }

    fn version(&self) -> String {
        "1.0.0".to_string()
    }

    fn initialize(&self) -> crate::Result<()> {
        Ok(())
    }

    fn shutdown(&self) -> crate::Result<()> {
        Ok(())
    }
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
#[async_trait::async_trait]
impl crate::plugins::OcrBackend for FailingPdfOcrBackend {
    fn backend_type(&self) -> crate::plugins::OcrBackendType {
        crate::plugins::OcrBackendType::Custom
    }

    fn supports_language(&self, _lang: &str) -> bool {
        true
    }

    async fn process_image(
        &self,
        _image_bytes: &[u8],
        _config: &crate::core::config::OcrConfig,
    ) -> crate::Result<crate::types::ExtractedDocument> {
        Err(crate::XbergError::Plugin {
            message: self.message.to_string(),
            plugin_name: self.name.to_string(),
        })
    }
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
fn failing_ocr_set(name: &'static str, message: &'static str) -> std::sync::Arc<crate::plugins::set::PluginSet> {
    crate::plugins::set::PluginSet::with_ocr_backends([std::sync::Arc::new(FailingPdfOcrBackend { name, message })])
}

/// A backend that reports the two metadata keys `PageContent.ocr_confidence` is built from
/// (`mean_text_conf`, `word_count`) on a declared, calibrated scale -- the shape a real
/// Tesseract page arrives in, without needing tessdata on the machine running the test.
#[cfg(all(feature = "pdf", feature = "ocr"))]
struct ConfidenceReportingOcrBackend {
    name: &'static str,
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
const CONFIDENCE_MOCK_TEXT: &str = "Ordinance number twenty seventeen authorizes the municipal drainage \
                                        improvement program described throughout this recorded document";
#[cfg(all(feature = "pdf", feature = "ocr"))]
const CONFIDENCE_MOCK_MEAN_TEXT_CONF: i64 = 87;
#[cfg(all(feature = "pdf", feature = "ocr"))]
const CONFIDENCE_MOCK_WORD_COUNT: u32 = 16;
#[cfg(all(feature = "pdf", feature = "ocr"))]
const CONFIDENCE_MOCK_SCALE_MAX: f64 = 100.0;

#[cfg(all(feature = "pdf", feature = "ocr"))]
impl crate::plugins::Plugin for ConfidenceReportingOcrBackend {
    fn name(&self) -> &str {
        self.name
    }

    fn version(&self) -> String {
        "1.0.0".to_string()
    }

    fn initialize(&self) -> crate::Result<()> {
        Ok(())
    }

    fn shutdown(&self) -> crate::Result<()> {
        Ok(())
    }
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
#[async_trait::async_trait]
impl crate::plugins::OcrBackend for ConfidenceReportingOcrBackend {
    fn backend_type(&self) -> crate::plugins::OcrBackendType {
        crate::plugins::OcrBackendType::Custom
    }

    fn supports_language(&self, _lang: &str) -> bool {
        true
    }

    fn capabilities(&self) -> crate::plugins::OcrCapabilities {
        crate::plugins::OcrCapabilities {
            confidence_semantics: crate::plugins::ConfidenceSemantics::Legibility {
                scale_max: CONFIDENCE_MOCK_SCALE_MAX,
            },
            ..Default::default()
        }
    }

    async fn process_image(
        &self,
        _image_bytes: &[u8],
        _config: &crate::core::config::OcrConfig,
    ) -> crate::Result<crate::types::ExtractedDocument> {
        let mut document = crate::types::ExtractedDocument {
            content: CONFIDENCE_MOCK_TEXT.to_string(),
            mime_type: std::borrow::Cow::Borrowed("text/plain"),
            ..Default::default()
        };
        document.metadata.additional.insert(
            std::borrow::Cow::Borrowed("mean_text_conf"),
            serde_json::Value::from(CONFIDENCE_MOCK_MEAN_TEXT_CONF),
        );
        document.metadata.additional.insert(
            std::borrow::Cow::Borrowed("word_count"),
            serde_json::Value::from(CONFIDENCE_MOCK_WORD_COUNT),
        );
        Ok(document)
    }
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
fn confidence_reporting_ocr_set(name: &'static str) -> std::sync::Arc<crate::plugins::set::PluginSet> {
    crate::plugins::set::PluginSet::with_ocr_backends([std::sync::Arc::new(ConfidenceReportingOcrBackend { name })])
}

/// Git-tracked, one-page scanned fixture with no native text layer. Embedded rather than
/// read at runtime so a missing file is a compile error, not a silently skipped test. ~keep
#[cfg(all(feature = "pdf", feature = "ocr"))]
const SCANNED_HELLO_PDF: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/ocr/scanned_hello.pdf"
));

/// #1568 -- the force-OCR route (`config.ocr_mode.forces_all()` -> `run_ocr_with_layout` ->
/// `extract_with_ocr`). Fails on unfixed code: `ocr_confidence` was `None` on every page
/// because the per-page confidence the OCR loop already computes was never returned.
#[cfg(all(feature = "pdf", feature = "ocr"))]
#[tokio::test]
async fn force_ocr_route_attaches_page_ocr_confidence() {
    use crate::core::config::{OcrConfig, PageConfig};

    const BACKEND_NAME: &str = "pdf-page-confidence-force-ocr-mock";
    let plugins = confidence_reporting_ocr_set(BACKEND_NAME);

    let config = ExtractionConfig {
        use_cache: false,
        ocr_mode: crate::OcrMode::Force,
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            ..Default::default()
        }),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let internal = PdfExtractor::new()
        .extract_content(SCANNED_HELLO_PDF, "application/pdf", &config)
        .await
        .expect("force-OCR extraction of the scanned fixture must succeed");

    let pages = internal
        .prebuilt_pages
        .as_ref()
        .expect("extract_pages must produce page contents");
    assert_eq!(pages.len(), 1, "the fixture is a single-page scan: {pages:?}");
    let confidence = pages[0]
        .ocr_confidence
        .as_ref()
        .expect("an OCR'd page must carry its confidence summary");
    assert_eq!(confidence.backend, BACKEND_NAME);
    assert_eq!(confidence.word_count, CONFIDENCE_MOCK_WORD_COUNT);
    assert_eq!(
        confidence.score,
        Some(CONFIDENCE_MOCK_MEAN_TEXT_CONF as f64 / CONFIDENCE_MOCK_SCALE_MAX),
        "a calibrated backend's raw confidence must be normalized by its own scale"
    );
}

/// GH#1892: `numeric_repair` on the whole-document route (`force_ocr` -> `run_ocr_with_layout`
/// -> `extract_with_ocr`), which had no repair call at all while the `force_ocr_pages` route
/// repaired from the same flag.
///
/// ~keep This asserts the *wiring*, which the unit tests on
/// `apply_numeric_repair_to_whole_document_ocr` cannot: those call the helper directly and pass
/// identically with both call sites deleted. The `numeric_repair: false` control is what makes
/// the positive assertion mean something -- without it, a fixture whose number the repair never
/// touched would read the same as a working repair.
#[cfg(all(feature = "pdf", feature = "ocr"))]
#[tokio::test]
async fn force_ocr_route_applies_numeric_repair() {
    use crate::core::config::OcrConfig;

    const BACKEND_NAME: &str = "pdf-1892-force-ocr-numeric-repair";
    const OCR_TEXT: &str = "Total operating revenue 1172 dollars";
    let plugins = mock_ocr_set(BACKEND_NAME, OCR_TEXT);

    let config_for = |numeric_repair: bool| {
        ExtractionConfig {
            use_cache: false,
            ocr_mode: crate::OcrMode::Force,
            ocr: Some(OcrConfig {
                backend: BACKEND_NAME.to_string(),
                numeric_repair,
                ..Default::default()
            }),
            ..Default::default()
        }
        .with_plugin_set(plugins.clone())
    };

    let plain_content = |config: ExtractionConfig| async move {
        let internal = PdfExtractor::new()
            .extract_content(SCANNED_HELLO_PDF, "application/pdf", &config)
            .await
            .expect("force-OCR extraction of the scanned fixture must succeed");
        crate::extraction::derive::derive_extraction_result(internal, false, crate::core::config::OutputFormat::Plain)
            .content
    };

    let unrepaired = plain_content(config_for(false)).await;
    let repaired = plain_content(config_for(true)).await;

    assert!(
        unrepaired.contains("1172"),
        "control: with the flag off the mock's bare number must survive, or this test measures \
             nothing: {unrepaired:?}"
    );
    assert!(
        repaired.contains("1,172"),
        "force_ocr takes the whole-document route, so `numeric_repair` must reach it: {repaired:?}"
    );
    assert!(
        !repaired.contains("1172"),
        "and the bare form must be replaced, not merely accompanied: {repaired:?}"
    );
}

/// Issue #3014: the OCR text page list of the PDF extractor's own documents changes no output.
/// The one reader of `InternalDocument::ocr_text_pages` (`is_ocr_page_text`) treats every page
/// of a `pdf`, `image` or `ocr` source as OCR text before it looks at the list, and the PDF
/// extractor builds such a document itself (source format `pdf`), so no list it builds for one
/// can ever change a derived result. The control below forces the list empty and set to both
/// pages on the same document and derives both to prove the outputs stay equal, and the fix
/// attaches no list to it. An adopted OCR backend document of another source format is the
/// exception -- `select_pdf_document`'s Ocr arm returns it verbatim and the list's reader
/// honors the marks there -- see
/// `an_adopted_hocr_document_keeps_the_extractors_marks_and_rerenders_its_pages`. Documents of
/// other formats still get the list from their own extractor: `fold_embedded_image_ocr_text`
/// marks the page of, say, a DOCX whose embedded picture's read is folded into it, and
/// #2902's re-rendering honors the mark there.
#[cfg(all(feature = "pdf", feature = "ocr"))]
#[tokio::test]
async fn a_pdfs_ocr_text_page_list_is_not_built_and_changes_no_output() {
    use crate::core::config::{OcrConfig, PageConfig};

    const BACKEND_NAME: &str = "pdf-2939-discarded-read-marking";
    const ACCEPTED_TEXT: &str = "Healthy native prose fills the first page of this ordinary document";
    const NATIVE_PAGE_TWO_TEXT: &str = "The original native words stay on the second page";
    // Twenty short alphabetic tokens beside five long ones: a fragmented ratio of 4/5 (20
    // of the 25 words), above the 0.35 default threshold, over the 20-word minimum the
    // noise check requires. A mock read this fragmented is exactly the shape
    // `discard_suspected_ocr_noise` discards.
    const NOISY_TEXT: &str = "aa bb cc dd ee ff gg hh ii jj kk ll mm nn oo pp qq rr ss tt \
         gathering exercises remaining television understanding";

    // The pages have clearly different MediaBox heights, so the page renders are clearly
    // different PNG heights at any sane render DPI: the short page's read is accepted, the
    // tall page's read is the noise the gate discards.
    struct SizeSensitiveOcrBackend {
        name: &'static str,
    }
    impl crate::plugins::Plugin for SizeSensitiveOcrBackend {
        fn name(&self) -> &str {
            self.name
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }
    #[async_trait::async_trait]
    impl crate::plugins::OcrBackend for SizeSensitiveOcrBackend {
        fn backend_type(&self) -> crate::plugins::OcrBackendType {
            crate::plugins::OcrBackendType::Custom
        }
        fn supports_language(&self, _lang: &str) -> bool {
            true
        }
        async fn process_image(
            &self,
            image_bytes: &[u8],
            _config: &crate::core::config::OcrConfig,
        ) -> crate::Result<crate::types::ExtractedDocument> {
            let noisy = png_height(image_bytes).is_some_and(|height| height >= 1200);
            Ok(crate::types::ExtractedDocument {
                content: if noisy {
                    NOISY_TEXT.to_string()
                } else {
                    ACCEPTED_TEXT.to_string()
                },
                mime_type: std::borrow::Cow::Borrowed("text/plain"),
                ..Default::default()
            })
        }
    }
    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([std::sync::Arc::new(SizeSensitiveOcrBackend {
        name: BACKEND_NAME,
    })]);

    let config = ExtractionConfig {
        use_cache: false,
        ocr_mode: crate::OcrMode::Force,
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            quality_thresholds: Some(OcrQualityThresholds {
                discard_suspected_ocr_noise: true,
                ..Default::default()
            }),
            ..Default::default()
        }),
        pages: Some(PageConfig {
            extract_pages: true,
            keep_native_content: true,
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let internal = PdfExtractor::new()
        .extract_content(&two_page_native_text_pdf(), "application/pdf", &config)
        .await
        .expect("forced-OCR extraction of the two-page fixture must succeed");

    // Controls: the noise gate really discarded page 2's read -- the page keeps its native text
    // (GH#3013), which also proves the read was discarded and not merely empty -- while page 1's
    // accepted read is the page's content.
    let pages = internal
        .prebuilt_pages
        .as_ref()
        .expect("extract_pages must produce page contents");
    assert_eq!(pages.len(), 2, "the fixture has two pages: {pages:?}");
    assert_eq!(pages[0].content, ACCEPTED_TEXT, "page 1's accepted read is its content");
    assert_eq!(
        pages[1].content, NATIVE_PAGE_TWO_TEXT,
        "page 2's discarded read left no OCR text, so the page keeps its native text: {:?}",
        pages[1].content
    );
    assert_eq!(
        pages[1].native_content.as_deref(),
        None,
        "the discarded page was not replaced, so nothing is recorded in `native_content`"
    );

    // Control: the list empty and set to both pages derive the same output from the same
    // document, so the list is provably off the wire for a PDF. This holds before and after
    // the fix; the emptiness assertion below is what the fix turns green.
    let mut with_list = internal.clone();
    with_list.ocr_text_pages = vec![1, 2];
    let empty_list = crate::types::ExtractedDocument::from(internal.clone());
    let full_list = crate::types::ExtractedDocument::from(with_list);
    assert_eq!(
        empty_list.content, full_list.content,
        "the OCR text page list must not change the derived content of a pdf source"
    );
    let page_bodies = |result: &crate::types::ExtractedDocument| {
        result.pages.as_ref().map(|pages| {
            pages
                .iter()
                .map(|page| (page.page_number, page.content.clone()))
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(
        page_bodies(&empty_list),
        page_bodies(&full_list),
        "the OCR text page list must not change the derived pages of a pdf source"
    );
    let boundaries = |result: &crate::types::ExtractedDocument| {
        result
            .metadata
            .pages
            .as_ref()
            .and_then(|structure| structure.boundaries.clone())
            .map(|boundaries| {
                boundaries
                    .iter()
                    .map(|boundary| (boundary.page_number, boundary.byte_start, boundary.byte_end))
                    .collect::<Vec<_>>()
            })
    };
    assert_eq!(
        boundaries(&empty_list),
        boundaries(&full_list),
        "the OCR text page list must not change the derived page boundaries of a pdf source"
    );

    // The fix: no marking that cannot change a result is built (#3014).
    assert!(
        internal.ocr_text_pages.is_empty(),
        "the PDF extractor must not build the OCR text page list: its one reader treats every \
         page of a pdf source as OCR text before it looks at the list (#3014): {:?}",
        internal.ocr_text_pages
    );
}

/// Issue GH#3013: on the whole-document route (`force_ocr`), each page's text is replaced with its
/// read, and a read the noise gate discarded arrives as an empty string -- so the page's content
/// lost its native text. A discarded read replaces nothing: the page keeps its native text,
/// untouched (`native_content` unset), while the accepted page keeps its read.
#[cfg(all(feature = "pdf", feature = "ocr"))]
#[test]
#[serial]
fn forced_ocr_restores_a_discarded_pages_native_text() {
    const FIXTURE_STACK_BYTES: usize = 16 * 1024 * 1024;
    std::thread::Builder::new()
        .stack_size(FIXTURE_STACK_BYTES)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("the fixture runtime builds")
                .block_on(check_forced_ocr_discarded_page_restoration());
        })
        .expect("the fixture thread starts")
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
const RESTORE_BACKEND_NAME: &str = "pdf-3013-discarded-read-restore";
#[cfg(all(feature = "pdf", feature = "ocr"))]
const RESTORE_NATIVE_PAGE_ONE: &str = "Healthy native prose fills the first page of this ordinary document";
#[cfg(all(feature = "pdf", feature = "ocr"))]
const RESTORE_ACCEPTED_TEXT: &str = "The accepted OCR transcript reports 1172 units on page one";
#[cfg(all(feature = "pdf", feature = "ocr"))]
const RESTORE_NATIVE_PAGE_TWO: &str = "The original native words stay on the second page";
// Twenty short alphabetic tokens beside five long ones: a fragmented ratio above the 0.35
// default threshold over the 20-word minimum the noise check requires. A mock read this
// fragmented is exactly the shape `discard_suspected_ocr_noise` discards.
#[cfg(all(feature = "pdf", feature = "ocr"))]
const RESTORE_NOISY_TEXT: &str = "aa bb cc dd ee ff gg hh ii jj kk ll mm nn oo pp qq rr ss tt \
     gathering exercises remaining television understanding";

// The pages have clearly different MediaBox heights (300 and 1584 pt), so the renders are
// clearly different PNG heights: the short page's read is accepted, the tall page's read is
// the noise the gate discards. The 1200 px split holds below 288 dpi, where the short page
// still renders under it.
#[cfg(all(feature = "pdf", feature = "ocr"))]
struct SizeSensitiveOcrBackend {
    document_pages: &'static [&'static str],
    name: &'static str,
}
#[cfg(all(feature = "pdf", feature = "ocr"))]
impl crate::plugins::Plugin for SizeSensitiveOcrBackend {
    fn name(&self) -> &str {
        self.name
    }
    fn version(&self) -> String {
        "1.0.0".to_string()
    }
    fn initialize(&self) -> crate::Result<()> {
        Ok(())
    }
    fn shutdown(&self) -> crate::Result<()> {
        Ok(())
    }
}
#[cfg(all(feature = "pdf", feature = "ocr"))]
#[async_trait::async_trait]
impl crate::plugins::OcrBackend for SizeSensitiveOcrBackend {
    fn backend_type(&self) -> crate::plugins::OcrBackendType {
        crate::plugins::OcrBackendType::Custom
    }
    fn supports_language(&self, _lang: &str) -> bool {
        true
    }
    async fn process_image(
        &self,
        image_bytes: &[u8],
        _config: &crate::core::config::OcrConfig,
    ) -> crate::Result<crate::types::ExtractedDocument> {
        let noisy = png_height(image_bytes).is_some_and(|height| height >= 1200);
        Ok(crate::types::ExtractedDocument {
            content: if noisy {
                RESTORE_NOISY_TEXT.to_string()
            } else {
                RESTORE_ACCEPTED_TEXT.to_string()
            },
            mime_type: std::borrow::Cow::Borrowed("text/plain"),
            ..Default::default()
        })
    }
    fn capabilities(&self) -> crate::plugins::OcrCapabilities {
        crate::plugins::OcrCapabilities {
            document_processing: true,
            ..Default::default()
        }
    }
    async fn process_document(
        &self,
        _path: &std::path::Path,
        _config: &crate::core::config::OcrConfig,
    ) -> crate::Result<crate::types::ExtractedDocument> {
        Ok(crate::types::ExtractedDocument {
            content: format!(
                "{PLUGIN_PREAMBLE}\n{}\n{PLUGIN_EPILOGUE}",
                self.document_pages.join("\n")
            ),
            pages: Some(
                self.document_pages
                    .iter()
                    .enumerate()
                    .map(|(index, text)| text_layer_page((index + 1) as u32, text))
                    .collect(),
            ),
            ..Default::default()
        })
    }
}
#[cfg(all(feature = "pdf", feature = "ocr"))]
fn restoration_set(
    name: &'static str,
    document_pages: &'static [&'static str],
) -> std::sync::Arc<crate::plugins::set::PluginSet> {
    crate::plugins::set::PluginSet::with_ocr_backends([std::sync::Arc::new(SizeSensitiveOcrBackend {
        name,
        document_pages,
    })])
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
async fn check_forced_ocr_discarded_page_restoration() {
    let plugins = restoration_set(RESTORE_BACKEND_NAME, &PLUGIN_PAGE_TEXTS);
    for (numeric_repair, (extract_pages, keep_native_content)) in [false, true]
        .into_iter()
        .flat_map(|repair| [(true, true), (true, false), (false, false)].map(|pages| (repair, pages)))
    {
        for output_format in [
            crate::core::config::OutputFormat::Plain,
            crate::core::config::OutputFormat::Markdown,
        ] {
            run_forced_ocr_restoration_case(
                &plugins,
                numeric_repair,
                extract_pages,
                keep_native_content,
                output_format,
            )
            .await;
        }
    }
    assert_restoration_with_annotation_fallback(
        &plugins,
        RESTORE_BACKEND_NAME,
        RESTORE_ACCEPTED_TEXT,
        RESTORE_NATIVE_PAGE_TWO,
    )
    .await;
    assert_marker_body_collision_omits_public_ranges().await;
    #[cfg(feature = "tokio-runtime")]
    {
        assert_document_plugin_page_ranges(&plugins, RESTORE_BACKEND_NAME).await;
        assert_blank_document_plugin_page_is_not_restored().await;
    }
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
async fn run_forced_ocr_restoration_case(
    plugins: &std::sync::Arc<crate::plugins::set::PluginSet>,
    numeric_repair: bool,
    extract_pages: bool,
    keep_native_content: bool,
    output_format: crate::core::config::OutputFormat,
) {
    use crate::core::config::{OcrConfig, PageConfig};

    let accepted_text = if numeric_repair {
        "The accepted OCR transcript reports 1,172 units on page one"
    } else {
        RESTORE_ACCEPTED_TEXT
    };
    let insert_page_markers =
        numeric_repair && !extract_pages && output_format == crate::core::config::OutputFormat::Plain;
    let config = ExtractionConfig {
        use_cache: false,
        ocr_mode: crate::OcrMode::Force,
        output_format: output_format.clone(),
        include_document_structure: true,
        ocr: Some(OcrConfig {
            backend: RESTORE_BACKEND_NAME.to_string(),
            numeric_repair,
            quality_thresholds: Some(OcrQualityThresholds {
                discard_suspected_ocr_noise: true,
                ..Default::default()
            }),
            ..Default::default()
        }),
        pages: (extract_pages || insert_page_markers).then_some(PageConfig {
            extract_pages,
            insert_page_markers,
            keep_native_content,
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());
    let case = format!(
        "numeric_repair: {numeric_repair}, extract_pages: {extract_pages}, \
         keep_native_content: {keep_native_content}, {output_format:?}"
    );

    let internal = PdfExtractor::new()
        .extract_content(&two_page_native_text_pdf(), "application/pdf", &config)
        .await
        .expect("forced-OCR extraction of the two-page fixture must succeed");

    // Control: the noise gate really discarded page 2's read.
    assert!(
        internal
            .processing_warnings
            .iter()
            .any(|warning| warning.message.contains("Page 2") && warning.message.contains("discarded")),
        "the gate must have discarded page 2's read ({case}): {:?}",
        internal.processing_warnings
    );

    let result = crate::core::pipeline::run_pipeline(internal, &config)
        .await
        .expect("configured output renders");
    let is_markdown = output_format == crate::core::config::OutputFormat::Markdown;
    assert_forced_ocr_restoration(
        &result,
        accepted_text,
        insert_page_markers,
        keep_native_content,
        is_markdown,
        extract_pages,
        &case,
    );
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
fn assert_forced_ocr_restoration(
    result: &crate::types::ExtractedDocument,
    accepted_text: &str,
    insert_page_markers: bool,
    keep_native_content: bool,
    is_markdown: bool,
    extract_pages: bool,
    case: &str,
) {
    let (expected_format, page_suffix) = if is_markdown { ("markdown", "\n") } else { ("plain", "") };
    assert_eq!(result.metadata.output_format.as_deref(), Some(expected_format));
    assert_public_pdf_paragraph(result, 2, RESTORE_NATIVE_PAGE_TWO);
    let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(
        words(&result.content),
        if insert_page_markers {
            format!("<!-- PAGE 1 --> {accepted_text} <!-- PAGE 2 --> {RESTORE_NATIVE_PAGE_TWO}")
        } else {
            format!("{accepted_text} {RESTORE_NATIVE_PAGE_TWO}")
        },
        "the document carries the discarded page's native text after page 1's read ({case}): {:?}",
        result.content
    );

    if !extract_pages {
        assert!(
            result.pages.is_none(),
            "pages are returned only when requested ({case})"
        );
        return;
    }
    let pages = result.pages.as_ref().expect("the OCR route supplies page output");
    assert_eq!(pages.len(), 2, "the fixture has two pages ({case}): {pages:?}");
    assert_eq!(
        pages[0].content,
        format!("{accepted_text}{page_suffix}"),
        "page 1's accepted read is its content, not restored ({case})"
    );
    assert_eq!(
        pages[0].native_content.as_deref(),
        keep_native_content.then_some(RESTORE_NATIVE_PAGE_ONE),
        "only an accepted replacement records the original text ({case})"
    );
    assert_eq!(
        pages[1].content,
        format!("{RESTORE_NATIVE_PAGE_TWO}{page_suffix}"),
        "page 2's discarded read leaves its native text in place ({case}): {:?}",
        pages[1].content
    );
    assert_eq!(
        pages[1].native_content, None,
        "a page whose read was discarded was not replaced, so no native text is recorded ({case})"
    );
    assert_eq!(
        pages[1].is_blank,
        Some(false),
        "the restored native text decides the page's blankness ({case})"
    );
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
async fn assert_marker_body_collision_omits_public_ranges() {
    use crate::core::config::{OutputFormat, PageConfig};

    const FIRST_BODY: &str = "Recognized page one";
    let bodies = [FIRST_BODY, "Restored page two"].map(str::to_string);
    for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let config = ExtractionConfig {
            use_cache: false,
            output_format,
            pages: Some(PageConfig {
                extract_pages: true,
                insert_page_markers: true,
                marker_format: format!("Marker {{page_num}}\n{FIRST_BODY}\n\n"),
                ..Default::default()
            }),
            ..Default::default()
        };
        let text = ocr::join_run_pages(&bodies, ocr_page_marker_format(&config), 0);
        let spans = ocr_page_body_spans(&text, &bodies, &config).expect("structural marker and body spans");
        assert!(spans[0].byte_start > 0);
        assert_eq!(&text[spans[0].byte_start..spans[0].byte_end], FIRST_BODY);

        let mut internal = flat_pdf_document(&text, "application/pdf", Some(&spans));
        internal.metadata.pages = Some(crate::types::PageStructure {
            total_count: 2,
            unit_type: crate::types::PageUnitType::Page,
            boundaries: Some(spans),
            pages: None,
        });
        let result = crate::core::pipeline::run_pipeline(internal, &config)
            .await
            .expect("the marked PDF renders");
        let pages = result.pages.as_deref().expect("both page bodies are retained");
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].content.trim(), FIRST_BODY);
        assert_eq!(result.content.matches(pages[0].content.as_str()).count(), 3);
        assert!(
            result
                .metadata
                .pages
                .as_ref()
                .is_some_and(|pages| pages.boundaries.is_none())
        );
        assert!(
            result
                .processing_warnings
                .iter()
                .any(|warning| warning.source == "page_boundaries")
        );
    }
}

#[cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]
async fn assert_blank_document_plugin_page_is_not_restored() {
    use crate::core::config::{OcrConfig, PageConfig};

    const BACKEND: &str = "pdf-3013-blank-document-plugin";
    const PAGE_TEXTS: [&str; 2] = ["The document plugin recognized the first page", ""];
    let plugins = restoration_set(BACKEND, &PAGE_TEXTS);
    let file = tempfile::NamedTempFile::new().expect("temporary PDF");
    std::fs::write(file.path(), two_page_native_text_pdf()).expect("write PDF fixture");

    for force_ocr in [true, false] {
        let config = ExtractionConfig {
            use_cache: false,
            ocr_mode: if force_ocr {
                crate::OcrMode::Force
            } else {
                crate::OcrMode::Auto
            },
            output_format: crate::core::config::OutputFormat::Plain,
            ocr: Some(OcrConfig {
                backend: BACKEND.into(),
                quality_thresholds: Some(OcrQualityThresholds {
                    min_total_non_whitespace: 1_000,
                    min_non_whitespace_per_page: 1_000.0,
                    ..Default::default()
                }),
                ..Default::default()
            }),
            pages: Some(PageConfig {
                extract_pages: true,
                keep_native_content: true,
                ..Default::default()
            }),
            ..Default::default()
        }
        .with_plugin_set(plugins.clone());
        let internal = PdfExtractor::new()
            .extract_path(file.path(), "application/pdf", &config)
            .await
            .expect("document plugin OCR succeeds");
        let result = crate::core::pipeline::run_pipeline(internal, &config)
            .await
            .expect("plugin transcript renders");
        assert_eq!(result.extraction_method, Some(ExtractionMethod::Ocr));
        assert_eq!(
            result.content,
            format!("{PLUGIN_PREAMBLE}\n\n{}\n\n{PLUGIN_EPILOGUE}", PAGE_TEXTS[0]),
            "the document plugin transcript is authoritative (force_ocr={force_ocr})"
        );
        let pages = result.pages.as_deref().expect("the plugin supplies two pages");
        assert_eq!(pages[1].is_blank, Some(true));
        assert_eq!(pages[1].native_content.as_deref(), Some(RESTORE_NATIVE_PAGE_TWO));
        assert_public_pdf_page_ranges(&result, &PAGE_TEXTS);
    }
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
const PLUGIN_PAGE_TEXTS: [&str; 2] = ["Repeated OCR paragraph", "Repeated OCR paragraph"];

#[cfg(all(feature = "pdf", feature = "ocr"))]
const PLUGIN_PREAMBLE: &str = "OCR transcript résumé";

#[cfg(all(feature = "pdf", feature = "ocr"))]
const PLUGIN_EPILOGUE: &str = "End of OCR transcript";

#[cfg(all(feature = "pdf", feature = "ocr"))]
fn assert_public_pdf_paragraph(result: &crate::types::ExtractedDocument, page: u32, expected: &str) {
    use crate::types::document_structure::NodeContent;

    let document = result.document.as_ref().expect("configured public document structure");
    assert!(
        document.nodes.iter().any(|node| {
            node.page == Some(page) && matches!(&node.content, NodeContent::Paragraph { text } if text == expected)
        }),
        "missing paragraph {expected:?} on page {page}: {:?}",
        document.nodes
    );
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
async fn assert_restoration_with_annotation_fallback(
    plugins: &std::sync::Arc<crate::plugins::set::PluginSet>,
    backend: &str,
    accepted: &str,
    restored: &str,
) {
    let config = ExtractionConfig {
        use_cache: false,
        ocr_mode: crate::OcrMode::Force,
        output_format: crate::core::config::OutputFormat::Plain,
        include_document_structure: true,
        ocr: Some(crate::core::config::OcrConfig {
            backend: backend.into(),
            quality_thresholds: Some(OcrQualityThresholds {
                discard_suspected_ocr_noise: true,
                ..Default::default()
            }),
            ..Default::default()
        }),
        pages: Some(crate::core::config::PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());
    let internal = PdfExtractor::new()
        .extract_content(
            &native_text_pdf_with_optional_annotation(true),
            "application/pdf",
            &config,
        )
        .await
        .expect("forced OCR with annotation fallback succeeds");
    assert!(
        internal.processing_warnings.iter().any(|warning| {
            warning.source == "pdf_annotations" && warning.message.contains("text-bearing annotation")
        })
    );
    assert!(
        internal
            .processing_warnings
            .iter()
            .any(|warning| { warning.message.contains("Page 2") && warning.message.contains("discarded") })
    );

    let result = crate::core::pipeline::run_pipeline(internal, &config)
        .await
        .expect("plain output renders");
    assert_public_pdf_paragraph(&result, 2, restored);
    assert_public_pdf_paragraph(&result, 3, OCR_RESTORE_ANNOTATION);
    assert_public_pdf_page_ranges(&result, &[accepted, restored, OCR_RESTORE_ANNOTATION]);
}

#[cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]
async fn assert_document_plugin_page_ranges(plugins: &std::sync::Arc<crate::plugins::set::PluginSet>, backend: &str) {
    let file = tempfile::NamedTempFile::new().expect("temporary PDF");
    std::fs::write(file.path(), two_page_native_text_pdf()).expect("write PDF fixture");
    let config = ExtractionConfig {
        use_cache: false,
        ocr_mode: crate::OcrMode::Force,
        include_document_structure: true,
        output_format: crate::core::config::OutputFormat::Markdown,
        ocr: Some(crate::core::config::OcrConfig {
            backend: backend.into(),
            ..Default::default()
        }),
        pages: Some(crate::core::config::PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());
    let internal = PdfExtractor::new()
        .extract_path(file.path(), "application/pdf", &config)
        .await
        .expect("document-level OCR succeeds");
    let result = crate::core::pipeline::run_pipeline(internal, &config)
        .await
        .expect("Markdown output renders");
    assert_eq!(result.metadata.output_format.as_deref(), Some("markdown"));
    for (index, expected) in PLUGIN_PAGE_TEXTS.iter().enumerate() {
        assert_public_pdf_paragraph(&result, (index + 1) as u32, expected);
    }
    assert_eq!(
        result.content,
        format!(
            "{PLUGIN_PREAMBLE}\n\n{}\n\n{PLUGIN_EPILOGUE}\n",
            PLUGIN_PAGE_TEXTS.join("\n\n")
        )
    );
    let rendered_pages = PLUGIN_PAGE_TEXTS.map(|text| format!("{text}\n"));
    assert_public_pdf_page_ranges(&result, &rendered_pages.each_ref().map(String::as_str));
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
fn assert_public_pdf_page_ranges(result: &crate::types::ExtractedDocument, expected: &[&str]) {
    let pages = result.pages.as_deref().expect("public pages");
    let ranges = result
        .metadata
        .pages
        .as_ref()
        .and_then(|pages| pages.boundaries.as_deref())
        .expect("public page boundaries");
    assert_eq!(pages.len(), expected.len());
    assert_eq!(ranges.len(), expected.len());
    let mut previous_end = 0;
    for ((page, range), expected) in pages.iter().zip(ranges).zip(expected) {
        assert_eq!(page.page_number, range.page_number);
        assert_eq!(page.content, *expected);
        assert!(range.byte_start >= previous_end);
        assert_eq!(result.content.get(range.byte_start..range.byte_end), Some(*expected));
        previous_end = range.byte_end;
    }
}

/// Issue #3014, the OCR route its deletion missed: `select_pdf_document`'s Ocr arm returns an
/// adopted OCR backend document verbatim, and such a document keeps its own source format -- a
/// plugin's `hocr` structure is not one of the `pdf`/`image`/`ocr` sources `is_ocr_page_text`
/// treats as OCR text on every page, so there the list IS read, and #2902's re-rendering
/// honors the marks. The extractor therefore attaches the list it built exactly for that
/// document, exactly as before #3014; the control above pins that its own `pdf`-source
/// documents keep none.
#[cfg(all(feature = "pdf", feature = "ocr"))]
#[test]
fn an_adopted_hocr_document_keeps_the_extractors_marks_and_rerenders_its_pages() {
    use crate::core::config::OutputFormat;
    use crate::extractors::security::SecurityLimits;
    use crate::types::document_structure::{DocumentNode, DocumentStructure, NodeContent};

    const NODE_TEXT: &str = "Adopted paragraph one";
    // The backend's transcript differs from the structure it contributed, so the prebuilt page
    // text is not found in the derived content and #2902's re-rendering is what maps the page.
    const TRANSCRIPT: &str = "Raw page transcript one";

    // A backend result describes one page: every node sits on page 1.
    let mut structure = DocumentStructure {
        nodes: vec![DocumentNode {
            id: String::new(),
            content: NodeContent::Paragraph {
                text: NODE_TEXT.to_string(),
            },
            parent: None,
            children: Vec::new(),
            content_layer: Default::default(),
            page: Some(1),
            page_end: None,
            bbox: None,
            annotations: Vec::new(),
            attributes: None,
        }],
        source_format: Some("hocr".to_string()),
        relationships: Vec::new(),
        node_types: Vec::new(),
    };
    structure.finalize_node_types();
    let mut plugin_result = crate::types::ExtractedDocument {
        content: TRANSCRIPT.to_string(),
        mime_type: std::borrow::Cow::Borrowed("text/plain"),
        document: Some(structure),
        ..Default::default()
    };
    crate::extraction::derive::adopt_public_ocr_document(&mut plugin_result, &SecurityLimits::default())
        .expect("the plugin's structure must adopt");
    let adopted = plugin_result
        .ocr_internal_document
        .take()
        .expect("adoption must produce the internal document");
    assert_eq!(
        adopted.source_format, "hocr",
        "an adopted document keeps the plugin's own source format"
    );

    // `select_pdf_document`'s Ocr arm returns the backend's document verbatim: only the MIME
    // type is overwritten, so the plugin's source format survives the selection and the list's
    // reader reads the list on it.
    let (selected, origin, structured) = select_pdf_document(
        ExtractionMethod::Ocr,
        "unrelated seed text",
        "application/pdf",
        None,
        Some(adopted.clone()),
        None,
        None,
        None,
        &OutputFormat::Plain,
    );
    assert_eq!(origin, PdfDocumentOrigin::Ocr);
    assert!(structured);
    assert_eq!(
        selected.source_format, "hocr",
        "the Ocr arm must not overwrite an adopted document's source format"
    );

    // The extractor's own marking build (#2939): the pages whose whole-document read the output
    // kept are reported, and the pages' contents carry the read.
    let mut pages = vec![text_layer_page(1, TRANSCRIPT)];
    let marks = replace_pages_with_ocr_page_texts(pages.as_mut_slice(), &[TRANSCRIPT.to_string()], None, false);
    assert_eq!(marks, vec![1], "the read was kept, so its page is reported");

    let boundaries_metadata = || crate::types::PageStructure {
        total_count: 1,
        unit_type: crate::types::PageUnitType::Page,
        boundaries: Some(vec![crate::types::PageBoundary {
            byte_start: 0,
            byte_end: 40,
            page_number: 1,
        }]),
        pages: None,
    };

    // The decision under test: the adopted hocr document is exactly the source the list's
    // reader honors it on, so the extractor's marks are attached exactly as before #3014 --
    // extended beside any list the adopter already carries, not overwriting it.
    let mut marked = selected;
    marked.prebuilt_pages = Some(pages);
    marked.metadata.pages = Some(boundaries_metadata());
    marked.ocr_text_pages = vec![7];
    attach_ocr_text_page_marks(&mut marked, marks);
    assert_eq!(
        marked.ocr_text_pages,
        vec![7, 1],
        "an adopted hocr document keeps the extractor's marks beside the adopter's own: its \
         source format is what the list's reader honors the list on"
    );

    // #2902: the marked page is re-rendered from its element, and the boundary survives because
    // the re-rendered page is located in the content.
    let marked_result = crate::extraction::derive::derive_extraction_result(marked, false, OutputFormat::Plain);
    let marked_pages = marked_result.pages.as_ref().expect("pages are derived");
    assert_eq!(
        marked_pages[0].content, NODE_TEXT,
        "page 1 is re-rendered from its adopted element"
    );
    let marked_boundaries = marked_result
        .metadata
        .pages
        .as_ref()
        .and_then(|structure| structure.boundaries.clone())
        .expect("the boundary survives the re-render");
    assert_eq!(
        marked_boundaries
            .iter()
            .map(|boundary| boundary.page_number)
            .collect::<Vec<_>>(),
        vec![1],
        "the page stays bounded once the marks are attached"
    );
    assert!(
        !marked_result
            .processing_warnings
            .iter()
            .any(|warning| warning.source == "page_boundaries"),
        "no page diverges once the marks are attached: {:?}",
        marked_result.processing_warnings
    );

    // The same document without the marks -- what dropping the build outright produced -- keeps
    // the prebuilt text and loses the boundary: the reader reports the page as diverging.
    for stale_end in [40, NODE_TEXT.len()] {
        let mut structure = boundaries_metadata();
        structure.boundaries.as_mut().unwrap()[0].byte_end = stale_end;
        assert_unmarked_hocr_transcript(adopted.clone(), structure, TRANSCRIPT, NODE_TEXT);
    }
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
fn assert_unmarked_hocr_transcript(
    mut unmarked: InternalDocument,
    structure: crate::types::PageStructure,
    transcript: &str,
    node_text: &str,
) {
    unmarked.prebuilt_pages = Some(vec![text_layer_page(1, transcript)]);
    unmarked.metadata.pages = Some(structure);
    let result =
        crate::extraction::derive::derive_extraction_result(unmarked, false, crate::core::config::OutputFormat::Plain);
    let pages = result.pages.as_ref().expect("pages are derived");
    assert_eq!(result.content, node_text);
    assert_eq!(pages[0].content, transcript, "an unmarked page keeps its prebuilt text");
    assert!(
        result
            .metadata
            .pages
            .as_ref()
            .is_some_and(|structure| structure.boundaries.is_none()),
        "the unmarked page's boundary is dropped even when it is in bounds"
    );
    assert!(
        result
            .processing_warnings
            .iter()
            .any(|warning| warning.source == "page_boundaries"),
        "the unmarked page is reported as diverging"
    );
    assert!(
        !result
            .metadata
            .additional
            .contains_key("xberg:internal:adopted-ocr-document"),
        "adoption provenance stays internal"
    );
}

/// Issue #3014's default arm: a backend contribution with no `source_format` adopts as `ocr`
/// (`derive::adopt_public_ocr_document`), and `ocr` is one of the sources the list's reader
/// treats as OCR text on every page, so the extractor attaches nothing there: the reader
/// never consults the list on such a document, and whatever the extractor built for it stays
/// off the wire -- exactly the control the `pdf`-source test above pins for its own documents.
#[cfg(all(feature = "pdf", feature = "ocr"))]
#[test]
fn an_adopted_document_without_a_source_format_defaults_to_ocr_and_keeps_no_marks() {
    use crate::core::config::OutputFormat;
    use crate::extractors::security::SecurityLimits;
    use crate::types::document_structure::{DocumentNode, DocumentStructure, NodeContent};

    const NODE_TEXT: &str = "Default-source paragraph one";

    // The same plugin contribution the `hocr` sibling makes, with the source format absent:
    // adoption defaults it to `ocr`.
    let mut structure = DocumentStructure {
        nodes: vec![DocumentNode {
            id: String::new(),
            content: NodeContent::Paragraph {
                text: NODE_TEXT.to_string(),
            },
            parent: None,
            children: Vec::new(),
            content_layer: Default::default(),
            page: Some(1),
            page_end: None,
            bbox: None,
            annotations: Vec::new(),
            attributes: None,
        }],
        source_format: None,
        relationships: Vec::new(),
        node_types: Vec::new(),
    };
    structure.finalize_node_types();
    let mut plugin_result = crate::types::ExtractedDocument {
        content: "Raw page transcript one".to_string(),
        mime_type: std::borrow::Cow::Borrowed("text/plain"),
        document: Some(structure),
        ..Default::default()
    };
    crate::extraction::derive::adopt_public_ocr_document(&mut plugin_result, &SecurityLimits::default())
        .expect("the plugin's structure must adopt");
    let adopted = plugin_result
        .ocr_internal_document
        .take()
        .expect("adoption must produce the internal document");
    assert_eq!(
        adopted.source_format, "ocr",
        "a contribution without a source format adopts as ocr"
    );

    let (selected, origin, structured) = select_pdf_document(
        ExtractionMethod::Ocr,
        "unrelated seed text",
        "application/pdf",
        None,
        Some(adopted),
        None,
        None,
        None,
        &OutputFormat::Plain,
    );
    assert_eq!(origin, PdfDocumentOrigin::Ocr);
    assert!(structured);
    assert_eq!(
        selected.source_format, "ocr",
        "the Ocr arm must not overwrite an adopted document's defaulted source format"
    );

    // The decision under test: `ocr` is a source the list's reader treats as OCR text on
    // every page, so the extractor's marks could never change a derived result and are not
    // attached -- the list stays as the adopter left it.
    let mut marked = selected;
    attach_ocr_text_page_marks(&mut marked, vec![1]);
    assert!(
        marked.ocr_text_pages.is_empty(),
        "an adopted ocr-source document keeps no marks: its reader treats every page as OCR \
         text before it looks at the list: {:?}",
        marked.ocr_text_pages
    );
}

/// The height from a PNG header, or `None` for bytes that are not a PNG. Page renders reach
/// an OCR backend as PNG bytes, so this tells two page renders apart by their height.
#[cfg(all(feature = "pdf", feature = "ocr"))]
fn png_height(bytes: &[u8]) -> Option<u32> {
    if bytes.len() < 24 || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return None;
    }
    Some(u32::from_be_bytes(bytes[20..24].try_into().ok()?))
}

/// A two-page PDF whose every page carries a healthy native text layer, and whose pages have
/// clearly different heights so a page render identifies its page by size: page 1 is a small
/// (200x300 pt) page, page 2 a tall (1224x1584 pt) one.
#[cfg(any(
    all(feature = "pdf", feature = "ocr"),
    all(
        feature = "pdf",
        feature = "ocr-pipeline",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    )
))]
pub(super) fn two_page_native_text_pdf() -> Vec<u8> {
    native_text_pdf_with_optional_annotation(false)
}

#[cfg(any(
    all(feature = "pdf", feature = "ocr"),
    all(
        feature = "pdf",
        feature = "ocr-pipeline",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    )
))]
const OCR_RESTORE_ANNOTATION: &str = "Recovered annotation on the third page";

#[cfg(any(
    all(feature = "pdf", feature = "ocr"),
    all(
        feature = "pdf",
        feature = "ocr-pipeline",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    )
))]
fn native_text_pdf_with_optional_annotation(add_annotation_page: bool) -> Vec<u8> {
    use lopdf::content::{Content, Operation};
    use lopdf::{Document, Object, Stream, dictionary};

    let page_one_text = "Healthy native prose fills the first page of this ordinary document";
    let page_two_text = "The original native words stay on the second page";

    let mut document = Document::new();
    let pages_id = document.add_object(dictionary! { "Type" => "Pages" });
    let font_id = document.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
    });
    let mut page = |media_box: [i64; 4], text: &str| {
        let content = Content {
            operations: vec![
                Operation::new("BT", vec![]),
                Operation::new("Tf", vec!["F1".into(), 12.into()]),
                Operation::new("Td", vec![10.into(), (media_box[3] - 20).into()]),
                Operation::new("Tj", vec![Object::string_literal(text)]),
                Operation::new("ET", vec![]),
            ],
        };
        let content_id = document.add_object(Stream::new(
            dictionary! {},
            content.encode().expect("fixture page content must encode"),
        ));
        document.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
            "MediaBox" => media_box.iter().map(|value| (*value).into()).collect::<Vec<Object>>(),
        })
    };
    let page_one_id = page([0, 0, 200, 300], page_one_text);
    let page_two_id = page([0, 0, 1224, 1584], page_two_text);

    let mut kids: Vec<Object> = vec![page_one_id.into(), page_two_id.into()];
    if add_annotation_page {
        let page_three_id = page([0, 0, 1224, 1584], "");
        let annotation = document.add_object(dictionary! {
            "Type" => "Annot",
            "Subtype" => "FreeText",
            "Rect" => vec![10.into(), 10.into(), 250.into(), 35.into()],
            "Contents" => Object::string_literal(OCR_RESTORE_ANNOTATION),
        });
        document
            .get_object_mut(page_three_id)
            .and_then(Object::as_dict_mut)
            .expect("third page dictionary")
            .set("Annots", vec![Object::Reference(annotation)]);
        kids.push(page_three_id.into());
    }
    let page_count = kids.len() as i64;

    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => kids,
            "Count" => page_count,
        }),
    );
    let catalog_id = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    document.trailer.set("Root", catalog_id);

    let mut bytes = Vec::new();
    document.save_to(&mut bytes).expect("two-page fixture must serialize");
    bytes
}

/// xberg#1665: the render batch peak scales with the configured thread budget alone, with
/// no notion of `security_limits.max_content_size`. A 4-page batch of Letter (612x792pt)
/// pages at the default 150 dpi estimates to about 4 x 20.3MB = 81MB; with
/// `max_content_size` set to 50MiB (well above any one page, but below the whole batch),
/// the pre-fix code renders and validates the FULL 4-page batch and rejects it outright.
/// `force_ocr_pages` is the explicit-request route (`extract_mixed_ocr_native`), which
/// keeps a real validation failure a hard error rather than a silent native-text fallback
/// (see the `~keep` comment on its call site), so on the base tree this call returns `Err`.
/// The batch is no longer measured against that limit at all: each page's own peak is
/// checked on its own, and 20.3MB clears a 50MiB limit, so all four pages reach OCR in one
/// batch and the thread budget stops being the reason OCR turns off.
#[cfg(all(feature = "pdf", feature = "ocr"))]
#[tokio::test]
async fn large_thread_budget_does_not_turn_off_ocr_at_a_fixed_content_limit() {
    use crate::core::config::{OcrConfig, PageConfig};
    use crate::extractors::security::SecurityLimits;

    const OCR_TEXT: &str = "issue sixteen sixty five recovered scanned page text";
    let plugins = mock_ocr_set("pdf-1665-batch-peak-thread-budget", OCR_TEXT);

    let config = ExtractionConfig {
        runtime: crate::core::config::ExtractionRuntime {
            max_threads: Some(4),
            ..Default::default()
        },
        ocr_mode: crate::OcrMode::ForcePages {
            pages: vec![1, 2, 3, 4],
        },
        security_limits: Some(SecurityLimits {
            max_content_size: 50 * 1024 * 1024,
            ..Default::default()
        }),
        ocr: Some(OcrConfig {
            backend: "pdf-1665-batch-peak-thread-budget".to_string(),
            language: vec!["eng".to_string()],
            ..Default::default()
        }),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let result = PdfExtractor::new()
        .extract_content(&all_scanned_pages_pdf(4), "application/pdf", &config)
        .await;

    let internal = result.expect(
        "a thread budget wider than the content limit must still complete: the batch must \
             shrink, not reject every scanned page",
    );
    let pages = internal
        .prebuilt_pages
        .as_ref()
        .expect("extract_pages must produce page contents");
    assert_eq!(pages.len(), 4, "the fixture has four pages: {pages:?}");
    for page in pages {
        assert!(
            page.content.contains(OCR_TEXT),
            "page {} must carry OCR'd text, not an empty native fallback: {:?}",
            page.page_number,
            page.content
        );
    }
}

/// #1568 -- the mixed / scanned-pages route (`config.force_ocr_pages` ->
/// `extract_mixed_ocr_native`). Covered separately from the force-OCR route above because
/// the two dispatch through entirely different code paths, and a fix to one leaves the
/// other silently reporting `None`. Also pins the "absent means not OCR'd" contract: the
/// natively extracted page must keep `ocr_confidence: None`.
#[cfg(all(feature = "pdf", feature = "ocr"))]
#[tokio::test]
async fn scanned_pages_route_attaches_page_ocr_confidence_only_to_ocred_pages() {
    use crate::core::config::{OcrConfig, PageConfig};

    const BACKEND_NAME: &str = "pdf-page-confidence-mixed-mock";
    let plugins = confidence_reporting_ocr_set(BACKEND_NAME);

    let config = ExtractionConfig {
        use_cache: false,
        ocr_mode: crate::OcrMode::ForcePages { pages: vec![2] },
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            ..Default::default()
        }),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let internal = PdfExtractor::new()
        .extract_content(&mixed_native_and_scanned_pdf(), "application/pdf", &config)
        .await
        .expect("targeted OCR of page 2 must succeed");

    let pages = internal
        .prebuilt_pages
        .as_ref()
        .expect("extract_pages must produce page contents");
    assert_eq!(pages.len(), 2, "the fixture has two pages: {pages:?}");
    assert!(
        pages[0].ocr_confidence.is_none(),
        "page 1 was extracted natively and must not carry a fabricated confidence: {:?}",
        pages[0].ocr_confidence
    );
    let confidence = pages[1]
        .ocr_confidence
        .as_ref()
        .expect("the OCR'd page must carry its confidence summary");
    assert_eq!(confidence.backend, BACKEND_NAME);
    assert_eq!(confidence.word_count, CONFIDENCE_MOCK_WORD_COUNT);
    assert_eq!(
        confidence.score,
        Some(CONFIDENCE_MOCK_MEAN_TEXT_CONF as f64 / CONFIDENCE_MOCK_SCALE_MAX)
    );
}

#[test]
fn test_pdf_extractor_plugin_interface() {
    let extractor = PdfExtractor::new();
    assert_eq!(extractor.name(), "pdf-extractor");
    assert!(extractor.initialize().is_ok());
    assert!(extractor.shutdown().is_ok());
}

/// The condition under which a failed automatic OCR fallback must propagate instead of
/// returning an empty success. Observed on a real scanned document whose pages exceeded
/// `security_limits.max_content_size`: extraction returned `ok`, empty content,
/// `extraction_method: native`, `ocr_used: false`, `quality_score: 0.0`, and the caller had
/// no way to distinguish that from a genuinely empty PDF. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn a_failed_ocr_fallback_with_no_native_text_is_a_total_loss() {
    assert!(
        failed_ocr_fallback_is_total_loss(""),
        "no native text at all is a total loss"
    );
    assert!(
        failed_ocr_fallback_is_total_loss("\n\n  \t "),
        "whitespace-only native text is as total a loss as none: it carries no content"
    );
    assert!(
        failed_ocr_fallback_is_total_loss("\u{FFFD}\u{FFFD} \u{FFFD}"),
        "text of only lost-glyph markers carries no content either"
    );
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn a_failed_ocr_fallback_with_native_text_still_returns_that_text() {
    assert!(
        !failed_ocr_fallback_is_total_loss("Ordinance No. 2024-17"),
        "native text below the OCR trigger is still worth returning with a warning"
    );
    assert!(
        !failed_ocr_fallback_is_total_loss("  x  "),
        "a single meaningful character is not a total loss"
    );
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
#[tokio::test]
async fn automatic_ocr_failure_with_no_native_text_returns_an_error() {
    const BACKEND_NAME: &str = "pdf-total-loss-ocr-failure";
    const FAILURE: &str = "deliberate total-loss OCR failure";
    let plugins = failing_ocr_set(BACKEND_NAME, FAILURE);
    let content = crate::pdf::render::build_minimal_pdf_with_mediabox(612.0, 792.0);
    let config = ExtractionConfig {
        use_cache: false,
        ocr: Some(crate::core::config::OcrConfig {
            backend: BACKEND_NAME.to_string(),
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let error = PdfExtractor::new()
        .extract_content(&content, "application/pdf", &config)
        .await
        .expect_err("a failed automatic OCR fallback with no native text must not report success");

    assert_eq!(error.kind(), crate::ErrorKind::AllPagesOcrFailed);
    assert_eq!(error.code(), 1022);
    assert_eq!(error.error_type(), "ocr_all_pages_failed");
    #[cfg(feature = "api")]
    {
        assert_eq!(error.api_status_category(), crate::error::ApiStatusCategory::Internal);
    }

    match error {
        crate::XbergError::Ocr { message, source } => {
            assert!(
                message.contains(FAILURE),
                "the backend failure must propagate, got: {message}"
            );
            assert!(matches!(
                source
                    .as_deref()
                    .and_then(|error| error.source())
                    .and_then(|error| error.downcast_ref::<crate::XbergError>()),
                Some(crate::XbergError::Plugin { plugin_name, message })
                    if plugin_name == BACKEND_NAME && message == FAILURE
            ));
        }
        other => panic!("the typed OCR failure must propagate, got: {other}"),
    }
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
#[tokio::test]
async fn automatic_ocr_failure_with_native_text_returns_native_content_and_warning() {
    use crate::core::config::{OcrConfig, PageConfig};

    const BACKEND_NAME: &str = "pdf-native-fallback-ocr-failure";
    const FAILURE: &str = "deliberate recoverable OCR failure";
    const NATIVE_TEXT: &str = "Issue 1281 native text remains on page one";
    let plugins = failing_ocr_set(BACKEND_NAME, FAILURE);
    let config = ExtractionConfig {
        use_cache: false,
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            ..Default::default()
        }),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let internal = PdfExtractor::new()
        .extract_content(&mixed_native_and_scanned_pdf(), "application/pdf", &config)
        .await
        .expect("native text must remain available when targeted OCR fails");

    assert!(
        internal.content().contains(NATIVE_TEXT),
        "the native page text must survive: {}",
        internal.content()
    );
    assert_eq!(internal.ocr_page_failures.len(), 1);
    assert_eq!(internal.ocr_page_failures[0].page, 2);
    assert!(internal.ocr_page_failures[0].error.contains(FAILURE));
    assert!(!internal.ocr_page_failures[0].recovered);
    let warnings = internal
        .processing_warnings
        .iter()
        .filter(|warning| warning.source == "ocr")
        .collect::<Vec<_>>();
    // Three distinct OCR-source warnings belong here, not duplicates: one reports that
    // targeted OCR itself failed for page 2, one records the XObject retry that preceded
    // that failure, and the last says the language-plausibility check (issue #1709) could
    // not judge that page's retained native text at all. Assert on each warning's content
    // rather than a bare count, so a real regression in any one fails loudly. ~keep
    let fallback_failure_warnings = warnings
        .iter()
        .filter(|warning| warning.message.contains(FAILURE))
        .collect::<Vec<_>>();
    assert_eq!(
        fallback_failure_warnings.len(),
        1,
        "expected exactly one OCR fallback-failure warning: {warnings:?}"
    );

    let plausibility_abstention_warnings = warnings
        .iter()
        .filter(|warning| warning.message.contains("could not judge"))
        .collect::<Vec<_>>();
    assert_eq!(
        plausibility_abstention_warnings.len(),
        1,
        "expected exactly one plausibility-check abstention warning: {warnings:?}"
    );

    let xobject_retry_warnings = warnings
        .iter()
        .filter(|warning| {
            warning.message.contains("Page 2 contains 1 image XObject(s)")
                && warning.message.contains("retried on the embedded image bytes")
        })
        .collect::<Vec<_>>();
    assert_eq!(
        xobject_retry_warnings.len(),
        1,
        "expected exactly one page-2 XObject retry warning: {warnings:?}"
    );

    assert_eq!(
        warnings.len(),
        fallback_failure_warnings.len() + plausibility_abstention_warnings.len() + xobject_retry_warnings.len(),
        "unexpected extra OCR-source warning(s): {warnings:?}"
    );

    let result =
        crate::extraction::derive::derive_extraction_result(internal, true, crate::core::config::OutputFormat::Plain);
    assert_eq!(extraction_method(&result), Some(ExtractionMethod::Native));
    assert!(!result.metadata.ocr_used);
}

#[test]
fn test_pdf_extractor_supported_mime_types() {
    let extractor = PdfExtractor::new();
    let mime_types = extractor.supported_mime_types();
    assert_eq!(mime_types.len(), 1);
    assert!(mime_types.contains(&"application/pdf"));
}

#[cfg(feature = "ocr")]
#[test]
fn test_should_fallback_to_ocr_for_empty_text() {
    assert!(ocr::evaluate_native_text_for_ocr("", Some(1), &OcrQualityThresholds::default()).fallback);
}

#[cfg(feature = "ocr")]
#[test]
fn test_should_not_fallback_for_meaningful_text() {
    let sample = "This page has searchable vector text and should avoid OCR.";
    assert!(!ocr::evaluate_native_text_for_ocr(sample, Some(1), &OcrQualityThresholds::default()).fallback);
}

#[cfg(feature = "ocr")]
#[test]
fn test_should_fallback_for_punctuation_only_text() {
    let sample = " . , ; : -- -- ";
    assert!(ocr::evaluate_native_text_for_ocr(sample, Some(2), &OcrQualityThresholds::default()).fallback);
}

#[cfg(feature = "ocr")]
#[test]
fn test_per_page_ocr_no_boundaries_falls_back_to_whole_doc() {
    let text = "This document has enough meaningful words for evaluation purposes here.";
    let decision = ocr::evaluate_per_page_ocr(text, None, Some(1), &OcrQualityThresholds::default());
    assert!(!decision.fallback);
}

#[cfg(feature = "ocr")]
#[test]
fn test_per_page_ocr_empty_boundaries_falls_back_to_whole_doc() {
    let text = "This document has enough meaningful words for evaluation purposes here.";
    let decision = ocr::evaluate_per_page_ocr(text, Some(&[]), Some(1), &OcrQualityThresholds::default());
    assert!(!decision.fallback);
}

#[cfg(feature = "ocr")]
#[test]
fn test_per_page_ocr_all_pages_good() {
    use crate::types::PageBoundary;

    let page1 = "This first page has plenty of meaningful searchable text content here.";
    let page2 = "This second page also has plenty of meaningful searchable text content.";
    let text = format!("{}{}", page1, page2);
    let boundaries = vec![
        PageBoundary {
            byte_start: 0,
            byte_end: page1.len(),
            page_number: 1,
        },
        PageBoundary {
            byte_start: page1.len(),
            byte_end: text.len(),
            page_number: 2,
        },
    ];

    let decision = ocr::evaluate_per_page_ocr(&text, Some(&boundaries), Some(2), &OcrQualityThresholds::default());
    assert!(!decision.fallback);
}

#[cfg(feature = "ocr")]
#[test]
fn test_per_page_ocr_one_bad_page_triggers_fallback() {
    use crate::types::PageBoundary;

    let good_page = "This page has plenty of meaningful searchable text content for extraction.";
    let bad_page = " . ; ";
    let text = format!("{}{}", good_page, bad_page);
    let boundaries = vec![
        PageBoundary {
            byte_start: 0,
            byte_end: good_page.len(),
            page_number: 1,
        },
        PageBoundary {
            byte_start: good_page.len(),
            byte_end: text.len(),
            page_number: 2,
        },
    ];

    let decision = ocr::evaluate_per_page_ocr(&text, Some(&boundaries), Some(2), &OcrQualityThresholds::default());
    assert!(decision.fallback);
}

#[cfg(feature = "ocr")]
#[test]
fn test_per_page_ocr_empty_page_triggers_fallback() {
    use crate::types::PageBoundary;

    let good_page = "This page has plenty of meaningful searchable text content for extraction.";
    let empty_page = "";
    let text = format!("{}{}", good_page, empty_page);
    let boundaries = vec![
        PageBoundary {
            byte_start: 0,
            byte_end: good_page.len(),
            page_number: 1,
        },
        PageBoundary {
            byte_start: good_page.len(),
            byte_end: text.len(),
            page_number: 2,
        },
    ];

    let decision = ocr::evaluate_per_page_ocr(&text, Some(&boundaries), Some(2), &OcrQualityThresholds::default());
    assert!(decision.fallback);
}

#[cfg(feature = "ocr")]
#[test]
fn test_per_page_ocr_preserves_document_stats_on_fallback() {
    use crate::types::PageBoundary;

    let good_page = "This page has plenty of meaningful searchable text content for extraction.";
    let bad_page = " . ; ";
    let text = format!("{}{}", good_page, bad_page);
    let boundaries = vec![
        PageBoundary {
            byte_start: 0,
            byte_end: good_page.len(),
            page_number: 1,
        },
        PageBoundary {
            byte_start: good_page.len(),
            byte_end: text.len(),
            page_number: 2,
        },
    ];

    let decision = ocr::evaluate_per_page_ocr(&text, Some(&boundaries), Some(2), &OcrQualityThresholds::default());
    assert!(decision.fallback);
    assert!(decision.stats.non_whitespace > 0);
    assert!(decision.stats.meaningful_words > 0);
}

#[cfg(feature = "ocr")]
#[test]
fn test_per_page_ocr_invalid_boundaries_skipped() {
    use crate::types::PageBoundary;

    let text = "This page has plenty of meaningful searchable text content for extraction.";
    let boundaries = vec![
        PageBoundary {
            byte_start: 0,
            byte_end: text.len(),
            page_number: 1,
        },
        PageBoundary {
            byte_start: 999,
            byte_end: 9999,
            page_number: 2,
        },
    ];

    let decision = ocr::evaluate_per_page_ocr(text, Some(&boundaries), Some(1), &OcrQualityThresholds::default());
    assert!(!decision.fallback);
}

#[cfg(feature = "ocr")]
#[test]
fn test_per_page_ocr_multi_page_correct_page_count() {
    let text = "ab cd ef";
    let decision_wrong = ocr::evaluate_native_text_for_ocr(text, None, &OcrQualityThresholds::default());
    let decision_correct = ocr::evaluate_native_text_for_ocr(text, Some(20), &OcrQualityThresholds::default());
    assert!(
        decision_correct.avg_non_whitespace < decision_wrong.avg_non_whitespace,
        "Correct page count should produce lower per-page averages"
    );
}

/// #1336 bug 2: `ScannedPages` must honor its own whole-document-failure
/// signal (OCR every page) rather than discarding it and relying on the
/// caller's fallthrough to the `Auto` gate.
#[cfg(feature = "ocr")]
#[test]
fn test_scanned_pages_to_ocr_returns_full_page_set_on_whole_doc_failure() {
    use crate::core::config::OcrConfig;
    use crate::pdf::metadata::{PdfExtractionMetadata, PdfMetadata};

    let config = ExtractionConfig {
        ocr_mode: crate::OcrMode::ScannedPages { min_confidence: 0.7 },
        ocr: Some(OcrConfig::default()),
        ..Default::default()
    };

    let pdf_metadata = PdfExtractionMetadata {
        title: None,
        subject: None,
        authors: None,
        keywords: None,
        created_at: None,
        modified_at: None,
        created_by: None,
        pdf_specific: PdfMetadata {
            page_count: Some(3),
            scanned_pages: Some(Vec::new()),
            ..Default::default()
        },
        page_structure: None,
    };

    // Empty native text everywhere triggers `whole_doc_failure` in the per-page gate.
    let pages = scanned_pages_to_ocr(&config, &pdf_metadata, "", None);

    assert_eq!(
        pages,
        Some(vec![1, 2, 3]),
        "whole-doc failure under ScannedPages must OCR every page, not discard the signal"
    );
}

/// Whole-doc failure with an unknown page count must not fabricate a page
/// range; falling through to `None` (the `Auto` gate) is the safe default.
#[cfg(feature = "ocr")]
#[test]
fn test_scanned_pages_to_ocr_falls_through_when_page_count_unknown() {
    use crate::core::config::OcrConfig;
    use crate::pdf::metadata::{PdfExtractionMetadata, PdfMetadata};

    let config = ExtractionConfig {
        ocr_mode: crate::OcrMode::ScannedPages { min_confidence: 0.7 },
        ocr: Some(OcrConfig::default()),
        ..Default::default()
    };

    let pdf_metadata = PdfExtractionMetadata {
        title: None,
        subject: None,
        authors: None,
        keywords: None,
        created_at: None,
        modified_at: None,
        created_by: None,
        pdf_specific: PdfMetadata {
            page_count: None,
            scanned_pages: Some(Vec::new()),
            ..Default::default()
        },
        page_structure: None,
    };

    let pages = scanned_pages_to_ocr(&config, &pdf_metadata, "", None);

    assert_eq!(pages, None);
}

/// Metadata for a `ScannedPages` routing test: `page_count` pages, of which
/// `scanned_pages` were flagged by scan detection.
#[cfg(feature = "ocr")]
fn scanned_pages_metadata(
    page_count: Option<u32>,
    scanned_pages: Vec<u32>,
) -> crate::pdf::metadata::PdfExtractionMetadata {
    use crate::pdf::metadata::{PdfExtractionMetadata, PdfMetadata};

    PdfExtractionMetadata {
        title: None,
        subject: None,
        authors: None,
        keywords: None,
        created_at: None,
        modified_at: None,
        created_by: None,
        pdf_specific: PdfMetadata {
            page_count,
            scanned_pages: Some(scanned_pages),
            ..Default::default()
        },
        page_structure: None,
    }
}

/// GH#1752. Leaving `ocr_scanned_page_quality_gate` unset must reproduce the derived
/// answer for every shape of `ocr` block.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn scanned_page_quality_gate_unset_reproduces_the_presence_of_an_ocr_block() {
    use crate::core::config::OcrConfig;

    for ocr in [None, Some(OcrConfig::default())] {
        let config = ExtractionConfig {
            ocr: ocr.clone(),
            ..Default::default()
        };
        assert_eq!(
            config.ocr_scanned_page_quality_gate, None,
            "the setting must default to None"
        );
        assert_eq!(
            scanned_page_quality_gate_enabled(&config),
            ocr.is_some(),
            "with the setting unset the gate must follow the presence of an `ocr` block"
        );
    }
}

/// The same input the whole-document-failure test uses, but with the gate explicitly off:
/// only the pages scan detection flagged may be selected. This is the setting that avoids
/// paying for recognition across a whole mixed document.
#[cfg(feature = "ocr")]
#[test]
fn scanned_page_quality_gate_off_selects_detected_scans_only_despite_an_ocr_block() {
    use crate::core::config::OcrConfig;

    let config = ExtractionConfig {
        ocr_mode: crate::OcrMode::ScannedPages { min_confidence: 0.7 },
        ocr: Some(OcrConfig::default()),
        ocr_scanned_page_quality_gate: Some(false),
        ..Default::default()
    };
    let pdf_metadata = scanned_pages_metadata(Some(3), vec![2]);

    // Empty native text would trigger `whole_doc_failure` and select all three pages if
    // the gate were running. ~keep
    assert_eq!(
        scanned_pages_to_ocr(&config, &pdf_metadata, "", None),
        Some(vec![2]),
        "with the gate off only detected scans may be selected"
    );
}

/// The mirror image: the gate on with no `ocr` block must behave exactly like the gate on
/// with one, reading `OcrConfig::default()`'s thresholds.
#[cfg(feature = "ocr")]
#[test]
fn scanned_page_quality_gate_on_without_an_ocr_block_matches_the_gate_with_one() {
    use crate::core::config::OcrConfig;

    let pdf_metadata = scanned_pages_metadata(Some(3), Vec::new());

    let with_block = ExtractionConfig {
        ocr_mode: crate::OcrMode::ScannedPages { min_confidence: 0.7 },
        ocr: Some(OcrConfig::default()),
        ..Default::default()
    };
    let without_block = ExtractionConfig {
        ocr_mode: crate::OcrMode::ScannedPages { min_confidence: 0.7 },
        ocr: None,
        ocr_scanned_page_quality_gate: Some(true),
        ..Default::default()
    };

    assert_eq!(
        scanned_pages_to_ocr(&without_block, &pdf_metadata, "", None),
        Some(vec![1, 2, 3]),
        "the gate must run on default thresholds when switched on without an `ocr` block"
    );
    assert_eq!(
        scanned_pages_to_ocr(&without_block, &pdf_metadata, "", None),
        scanned_pages_to_ocr(&with_block, &pdf_metadata, "", None),
        "and must reach the same answer as the same gate with a default `ocr` block"
    );
}

/// The pre-GH#1752 pin: with the setting unset and no `ocr` block, `ScannedPages` selects
/// detected scans only, even on input that would fail the gate outright.
#[cfg(feature = "ocr")]
#[test]
fn scanned_page_quality_gate_unset_without_an_ocr_block_selects_detected_scans_only() {
    let config = ExtractionConfig {
        ocr_mode: crate::OcrMode::ScannedPages { min_confidence: 0.7 },
        ocr: None,
        ..Default::default()
    };

    assert_eq!(
        scanned_pages_to_ocr(&config, &scanned_pages_metadata(Some(3), vec![2]), "", None),
        Some(vec![2]),
    );
    assert_eq!(
        scanned_pages_to_ocr(&config, &scanned_pages_metadata(Some(3), Vec::new()), "", None),
        None,
        "no detected scan and no gate means nothing to select"
    );
}

/// GH#1752 F1: mirrors `near_empty_fallback_unset_reproduces_the_1338_carve_out`'s oracle
/// pattern below, which already compares `near_empty_ocr_fallback_applies`'s `Some(true)`
/// arm against `automatic_ocr_backend_is_registered()` directly rather than forcing a
/// particular build's registry state. Switched on without an `ocr` block,
/// `scanned_page_quality_gate_enabled` must require a registered automatic backend the
/// same way; before a fix it returned `true` unconditionally, which let
/// `scanned_pages_to_ocr` enter the per-page gate (and its `whole_doc_failure` branch,
/// selecting every page) with no backend able to run OCR on any of them.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn scanned_page_quality_gate_on_without_an_ocr_block_requires_a_registered_backend() {
    let config = ExtractionConfig {
        ocr: None,
        ocr_scanned_page_quality_gate: Some(true),
        ..Default::default()
    };
    assert_eq!(
        scanned_page_quality_gate_enabled(&config),
        automatic_ocr_backend_is_registered(crate::plugins::set::default_plugin_set()),
        "switched on without an `ocr` block, the gate must require a registered automatic \
             backend, exactly like its sibling `near_empty_ocr_fallback_applies`'s `Some(true)` arm"
    );
}

/// GH#1752 / #1338. `ocr_near_empty_fallback` unset must reproduce the derived condition:
/// always with an `ocr` block, and without one only for genuinely absent native text.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn near_empty_fallback_unset_reproduces_the_1338_carve_out() {
    use crate::core::config::OcrConfig;

    let with_block = ExtractionConfig {
        ocr: Some(OcrConfig::default()),
        ..Default::default()
    };
    let without_block = ExtractionConfig::default();

    assert_eq!(with_block.ocr_near_empty_fallback, None);
    assert_eq!(without_block.ocr_near_empty_fallback, None);

    assert!(
        near_empty_ocr_fallback_applies(&with_block, "a page with plenty of real native text"),
        "an explicit `ocr` block keeps its full per-page gate behaviour"
    );
    assert!(
        !near_empty_ocr_fallback_applies(&without_block, "a page with plenty of real native text"),
        "without a block, a legitimately sparse or short PDF must stay native (#1338)"
    );
    assert_eq!(
        near_empty_ocr_fallback_applies(&without_block, "   \n  "),
        automatic_ocr_backend_is_registered(crate::plugins::set::default_plugin_set()),
        "without a block, genuinely absent native text reaches OCR iff a backend is registered"
    );
}

/// Text made only of U+FFFD holds no content: every glyph of the page lost its Unicode value.
/// Without an `ocr` block the fallback must treat it like empty text, or a page that is
/// fully undecodable stops reaching OCR once the extractor keeps the U+FFFD. A page with
/// real text beside the U+FFFD stays native.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn near_empty_fallback_treats_undecodable_only_text_as_absent_text() {
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use std::sync::Arc;

    struct StandInBackend(String);
    impl Plugin for StandInBackend {
        fn name(&self) -> &str {
            &self.0
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }
    #[async_trait::async_trait]
    impl OcrBackend for StandInBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(
            &self,
            _: &[u8],
            _: &crate::core::config::OcrConfig,
        ) -> crate::Result<crate::types::ExtractedDocument> {
            Ok(crate::types::ExtractedDocument::default())
        }
    }

    let name = crate::core::config::OcrConfig::default().backend;
    let plugins = crate::plugins::set::PluginSet::with_only_ocr_backend(Arc::new(StandInBackend(name)));
    let without_block = ExtractionConfig::default().with_plugin_set(plugins.clone());

    let lost = near_empty_ocr_fallback_applies(&without_block, "\u{FFFD}\u{FFFD} \n\u{FFFD}");
    let mixed = near_empty_ocr_fallback_applies(&without_block, "A real word \u{FFFD}");
    let backend_present = automatic_ocr_backend_is_registered(&plugins);

    assert!(backend_present, "the test needs an automatic backend to be registered");
    assert!(lost, "text of only U+FFFD reaches OCR like empty text");
    assert!(!mixed, "text with real words beside U+FFFD stays native");
}

/// Switched on, the fallback stops requiring *completely* empty text -- that is the whole
/// point: a scanned page carrying only a page label or scanner stamp must reach OCR. It
/// still consults the backend registry exactly as the derived condition does.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn near_empty_fallback_on_without_an_ocr_block_drops_the_empty_text_requirement() {
    let opted_in = ExtractionConfig {
        ocr: None,
        ocr_near_empty_fallback: Some(true),
        ..Default::default()
    };
    let derived = ExtractionConfig::default();

    assert_eq!(
        near_empty_ocr_fallback_applies(&opted_in, "Page 3 of 412"),
        automatic_ocr_backend_is_registered(crate::plugins::set::default_plugin_set()),
        "the stamp-only page must now be judged by the quality gate, not by the empty-text test"
    );
    assert_eq!(
        near_empty_ocr_fallback_applies(&opted_in, "Page 3 of 412"),
        near_empty_ocr_fallback_applies(&derived, ""),
        "and the backend requirement is unchanged: only the text test widened"
    );
}

/// Switched off, the fallback never runs, even with an explicit `ocr` block.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn near_empty_fallback_off_suppresses_the_branch_even_with_an_ocr_block() {
    use crate::core::config::OcrConfig;

    let config = ExtractionConfig {
        ocr: Some(OcrConfig::default()),
        ocr_near_empty_fallback: Some(false),
        ..Default::default()
    };

    assert!(!near_empty_ocr_fallback_applies(&config, ""));
    assert!(!near_empty_ocr_fallback_applies(&config, "real native text"));
}

/// GH#1890. `record_implausible_text_pages` warns that implausible pages were not routed to
/// OCR; the `else if` in `extract_core_native` decides whether they actually are. Those
/// are one fact, and the warning used to re-derive it, which made them disagree for two
/// configurations. This is an oracle test, not a table of expectations: it compares the
/// observable warning against `near_empty_ocr_fallback_applies` itself, so any future
/// divergence fails here regardless of which side moved. `#[serial]` because the predicate's
/// `Some(true)`-without-a-block arm consults the process-global OCR backend registry that the
/// mock-backend tests in this module mutate. ~keep
#[cfg(all(feature = "pdf", feature = "ocr"))]
#[test]
#[serial]
fn the_unrouted_implausible_page_warning_tracks_the_routing_predicate() {
    use crate::core::config::OcrConfig;

    let implausible = rot_ascii_letters(WRONG_MAPPING_PROSE, 3);
    let boundaries = vec![crate::types::PageBoundary {
        page_number: 1,
        byte_start: 0,
        byte_end: implausible.len(),
    }];

    for ocr_block in [None, Some(OcrConfig::default())] {
        for near_empty_fallback in [None, Some(true), Some(false)] {
            let config = ExtractionConfig {
                ocr: ocr_block.clone(),
                ocr_near_empty_fallback: near_empty_fallback,
                ..Default::default()
            };
            let mut pdf_metadata = scanned_pages_metadata(Some(1), Vec::new());
            let mut warnings = Vec::new();

            let branch_runs = near_empty_ocr_fallback_applies(&config, &implausible);
            record_implausible_text_pages(
                &config,
                &mut pdf_metadata,
                &implausible,
                Some(&boundaries),
                &mut warnings,
            );

            assert_eq!(
                pdf_metadata.pdf_specific.implausible_text_pages,
                Some(vec![1]),
                "the ROT-3 page must be flagged as implausible, or this case asserts nothing \
                     (ocr_block: {}, ocr_near_empty_fallback: {near_empty_fallback:?})",
                ocr_block.is_some()
            );

            let warned = warnings
                .iter()
                .any(|warning| warning.message.contains("do not read as any real detectable language"));
            assert_eq!(
                warned,
                !branch_runs,
                "the not-routed-to-OCR warning must be emitted exactly when the automatic OCR \
                     branch will not run, and suppressed exactly when it will (ocr_block: {}, \
                     ocr_near_empty_fallback: {near_empty_fallback:?}, branch_runs: {branch_runs})",
                ocr_block.is_some()
            );
        }
    }
}

#[tokio::test]
#[cfg(feature = "pdf")]
async fn test_pdf_batch_mode_validates_page_config_enabled() {
    use crate::core::config::PageConfig;

    let extractor = PdfExtractor::new();

    let config = ExtractionConfig {
        pages: Some(PageConfig {
            extract_pages: true,
            insert_page_markers: false,
            marker_format: "<!-- PAGE {page_num} -->".to_string(),
            keep_native_content: false,
        }),
        ..Default::default()
    };

    let pdf_path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test_documents/pdf/google_doc_document.pdf");
    if let Ok(content) = std::fs::read(pdf_path) {
        let result = extractor.extract_content(&content, "application/pdf", &config).await;
        assert!(
            result.is_ok(),
            "Failed to extract PDF with page config: {:?}",
            result.err()
        );

        let extraction_result = result.unwrap();
        let extraction_result = crate::extraction::derive::derive_extraction_result(
            extraction_result,
            true,
            crate::core::config::OutputFormat::Plain,
        );
        assert!(
            !extraction_result.content.is_empty(),
            "Content should be extracted from PDF"
        );
    }
}

#[tokio::test]
#[cfg(feature = "pdf")]
async fn test_pdf_batch_mode_derives_pages_with_page_config_absent() {
    let extractor = PdfExtractor::new();
    let config = ExtractionConfig::default();

    let pdf_path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test_documents/pdf/google_doc_document.pdf");
    if let Ok(content) = std::fs::read(pdf_path) {
        let result = extractor.extract_content(&content, "application/pdf", &config).await;
        assert!(
            result.is_ok(),
            "Failed to extract PDF without page config: {:?}",
            result.err()
        );

        let extraction_result = result.unwrap();
        let extraction_result = crate::extraction::derive::derive_extraction_result(
            extraction_result,
            true,
            crate::core::config::OutputFormat::Plain,
        );
        assert!(
            extraction_result.pages.is_some(),
            "Pages should always be derived: the default config leaves annotation extraction \
                 off, which forces per-page tracking for the annotation fallback regardless of an \
                 explicit pages config"
        );
    }
}

/// GH CI E2E `test_pdf_hierarchy_config`: `pdf_options.hierarchy.enabled` used to be a silent
/// no-op. A `PageHierarchy` can only hang off a `PageContent`, and `page_contents` is produced
/// only when `pages.extract_pages` is set -- which `PageConfig::default()` leaves `false` and
/// nothing in the hierarchy config points at. Headings were detected, then dropped.
#[tokio::test]
#[cfg(feature = "pdf")]
async fn test_pdf_hierarchy_enabled_populates_page_hierarchy_without_explicit_page_config() {
    use crate::core::config::{HierarchyConfig, PdfConfig};

    let pdf_path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test_documents/pdf/embedded_images_tables.pdf");
    let Ok(content) = std::fs::read(pdf_path) else {
        return;
    };

    let config = ExtractionConfig {
        pdf_options: Some(PdfConfig {
            hierarchy: Some(HierarchyConfig {
                enabled: true,
                ..HierarchyConfig::default()
            }),
            ..PdfConfig::default()
        }),
        ..ExtractionConfig::default()
    };

    let extractor = PdfExtractor::new();
    let result = extractor
        .extract_content(&content, "application/pdf", &config)
        .await
        .expect("hierarchy extraction should succeed");
    let result =
        crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

    let pages = result.pages.as_ref().expect("hierarchy request must produce pages");
    let hierarchy = pages[0]
        .hierarchy
        .as_ref()
        .expect("pages[0].hierarchy must be populated when hierarchy.enabled is true");
    assert!(
        !hierarchy.blocks.is_empty(),
        "hierarchy must carry at least one block; got block_count={}",
        hierarchy.block_count
    );
}

#[tokio::test]
#[cfg(feature = "pdf")]
async fn test_pdf_page_marker_validation() {
    use crate::core::config::PageConfig;

    let extractor = PdfExtractor::new();

    let config = ExtractionConfig {
        pages: Some(PageConfig {
            extract_pages: true,
            insert_page_markers: true,
            marker_format: "\n\n<!-- PAGE {page_num} -->\n\n".to_string(),
            keep_native_content: false,
        }),
        ..Default::default()
    };

    let pdf_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test_documents/pdf/multi_page.pdf");
    if let Ok(content) = std::fs::read(pdf_path) {
        let result = extractor.extract_content(&content, "application/pdf", &config).await;
        assert!(
            result.is_ok(),
            "Failed to extract PDF with page markers: {:?}",
            result.err()
        );

        let extraction_result = crate::core::pipeline::run_pipeline(result.unwrap(), &config)
            .await
            .expect("the pipeline renders the page markers");
        let marker_placeholder = "<!-- PAGE ";
        if extraction_result.content.len() > 100 {
            assert!(
                extraction_result.content.contains(marker_placeholder),
                "Page markers should be inserted when configured and document has multiple pages"
            );
        }
    }
}

/// #1451: `max_pages` must reject a document once its page count is known, before
/// per-page work (OCR/layout/rendering) starts. Against the unfixed extractor there is
/// no `max_pages` field to set, so this test fails to compile; once the field exists but
/// enforcement is missing, `extract_content` would return `Ok` here instead of the
/// expected `SecurityError::TooManyPages`.
#[tokio::test]
#[cfg(feature = "pdf")]
async fn should_reject_document_exceeding_max_pages() {
    let pdf_path = pdf_test_document("multi_page.pdf");
    let Ok(content) = std::fs::read(&pdf_path) else {
        return;
    };
    let real_page_count = xberg_native_pdf::PdfDocument::from_bytes(content.clone())
        .expect("fixture must parse")
        .page_count()
        .expect("fixture must expose a page count");
    assert!(
        real_page_count > 1,
        "fixture must have more than one page to exercise the limit"
    );

    let extractor = PdfExtractor::new();
    let config = ExtractionConfig {
        security_limits: Some(crate::extractors::security::SecurityLimits {
            max_pages: Some(real_page_count - 1),
            ..Default::default()
        }),
        ..Default::default()
    };

    let result = extractor.extract_content(&content, "application/pdf", &config).await;
    let error = result.expect_err("a document over max_pages must be rejected");
    let message = error.to_string();
    assert!(
        message.contains("too many pages") || message.contains("max_pages"),
        "error must name the limit that was hit: {message}"
    );
}

/// A base64-encoded, 3-page, AES-256 (R6) encrypted PDF whose user password is the
/// obviously-fake literal `xberg-test-fake-password-1451`. No corpus fixture requires a
/// real user password to open: every encrypted PDF under `test_documents/pdf/` (including
/// `password_protected.pdf`, despite the name) authenticates with the empty password and
/// only restricts copy/edit permissions, so none of them exercise the password-required
/// path this test targets. Built with `qpdf --encrypt ... 256` from a minimal 3-page
/// document and verified with `qpdf --check` (fails with no password or the wrong one,
/// succeeds and reports 3 pages with the correct one) before being embedded here.
#[cfg(feature = "pdf")]
const ENCRYPTED_THREE_PAGE_PDF_BASE64: &str = concat!(
    "JVBERi0xLjcKJb/3ov4KMSAwIG9iago8PCAvRXh0ZW5zaW9ucyA8PCAvQURCRSA8PCAvQmFzZVZlcnNpb24gLzEuNyAv",
    "RXh0ZW5zaW9uTGV2ZWwgOCA+PiA+PiAvUGFnZXMgMiAwIFIgL1R5cGUgL0NhdGFsb2cgPj4KZW5kb2JqCjIgMCBvYmoK",
    "PDwgL0NvdW50IDMgL0tpZHMgWyAzIDAgUiA0IDAgUiA1IDAgUiBdIC9UeXBlIC9QYWdlcyA+PgplbmRvYmoKMyAwIG9i",
    "ago8PCAvQ29udGVudHMgNiAwIFIgL01lZGlhQm94IFsgMCAwIDIwMCAyMDAgXSAvUGFyZW50IDIgMCBSIC9SZXNvdXJj",
    "ZXMgPDwgL0ZvbnQgPDwgL0YxIDcgMCBSID4+ID4+IC9UeXBlIC9QYWdlID4+CmVuZG9iago0IDAgb2JqCjw8IC9Db250",
    "ZW50cyA4IDAgUiAvTWVkaWFCb3ggWyAwIDAgMjAwIDIwMCBdIC9QYXJlbnQgMiAwIFIgL1Jlc291cmNlcyA8PCAvRm9u",
    "dCA8PCAvRjEgNyAwIFIgPj4gPj4gL1R5cGUgL1BhZ2UgPj4KZW5kb2JqCjUgMCBvYmoKPDwgL0NvbnRlbnRzIDkgMCBS",
    "IC9NZWRpYUJveCBbIDAgMCAyMDAgMjAwIF0gL1BhcmVudCAyIDAgUiAvUmVzb3VyY2VzIDw8IC9Gb250IDw8IC9GMSA3",
    "IDAgUiA+PiA+PiAvVHlwZSAvUGFnZSA+PgplbmRvYmoKNiAwIG9iago8PCAvRmlsdGVyIC9GbGF0ZURlY29kZSAvTGVu",
    "Z3RoIDgwID4+CnN0cmVhbQq/uprLnpDr1L1WYuji7aoo8FC/AmNCG9HIRQLXttVpBBc7g+Wbs7gcxVkaZNEjLHKAT0E4",
    "zK38JxdAJjfL7XkpkCbptuaCZCGvvfQ0dyrxlWVuZHN0cmVhbQplbmRvYmoKNyAwIG9iago8PCAvQmFzZUZvbnQgL0hl",
    "bHZldGljYSAvU3VidHlwZSAvVHlwZTEgL1R5cGUgL0ZvbnQgPj4KZW5kb2JqCjggMCBvYmoKPDwgL0ZpbHRlciAvRmxh",
    "dGVEZWNvZGUgL0xlbmd0aCA4MCA+PgpzdHJlYW0K4JE0iPOQNpJRjCvrfuVuZ8G+7e3bbkuci4qETQEnA0RfeOqEZe5q",
    "L81EqqU/h7+KsfI+uoIT6tBO4uAdnj/i0054F0Q6VoQWb0PkpOiMLy1lbmRzdHJlYW0KZW5kb2JqCjkgMCBvYmoKPDwg",
    "L0ZpbHRlciAvRmxhdGVEZWNvZGUgL0xlbmd0aCA4MCA+PgpzdHJlYW0KKqDRR85TmYv59t1N7OdBCttbZfgU8lsnHRFY",
    "MueyVRSwbBDvnujXiRLztgcPFiS4XexkTW/ikEXnPHq9uFq1VDpPVQNpaRQlZKf9xlAUveVlbmRzdHJlYW0KZW5kb2Jq",
    "CjEwIDAgb2JqCjw8IC9DRiA8PCAvU3RkQ0YgPDwgL0F1dGhFdmVudCAvRG9jT3BlbiAvQ0ZNIC9BRVNWMyAvTGVuZ3Ro",
    "IDMyID4+ID4+IC9GaWx0ZXIgL1N0YW5kYXJkIC9MZW5ndGggMjU2IC9PIDw0ZmQzOTFhNjY0MzdlZjFkYzEwNDMxOGVj",
    "OTZhNDY1OTM5OWNhMzY2YTY1MTBmZjhkNTI1N2FjMmJiOGRmMGNkMGRiZjkzYTc4MDgzYTkzOGRhYzBlMjcwMzliMTMw",
    "ZmM+IC9PRSA8NDkwZTZlNzI0OGM2NmZkMjZjOTdjMzE3MWVlNjVlNjc0Yjk1YWM2ZWI1MTI1ZjVlZmVkMDBmOTI3NmQw",
    "Y2YxMj4gL1AgLTQgL1Blcm1zIDw1NmI5YWRkMWJiMWI2YjUwZGYyMjg3NWM1Njc5YTJmMz4gL1IgNiAvU3RtRiAvU3Rk",
    "Q0YgL1N0ckYgL1N0ZENGIC9VIDw0NTNlNjI2Y2JmZTI1MGE5N2FmNDllZWEzMmYwOWFmOWMyZDk4Y2MzMWM2ZGQ1NDdj",
    "NjkwYzU1NTMwZDhjN2ViYjA2MzdlN2JjZmZmMDdkZThmYjc2NmFmNWQ4ZDM1NWY+IC9VRSA8MTA0YWEyZjAzNDBiMTEw",
    "ZGEzZTFmMGQ0ODQ3NmQyOWMyZTExNmYxOTRlZTBjMjFmYWFiMzkzNDFiZmU2NjMyZT4gL1YgNSA+PgplbmRvYmoKeHJl",
    "ZgowIDExCjAwMDAwMDAwMDAgNjU1MzUgZiAKMDAwMDAwMDAxNSAwMDAwMCBuIAowMDAwMDAwMTMwIDAwMDAwIG4gCjAw",
    "MDAwMDAyMDEgMDAwMDAgbiAKMDAwMDAwMDMyOSAwMDAwMCBuIAowMDAwMDAwNDU3IDAwMDAwIG4gCjAwMDAwMDA1ODUg",
    "MDAwMDAgbiAKMDAwMDAwMDczNSAwMDAwMCBuIAowMDAwMDAwODA1IDAwMDAwIG4gCjAwMDAwMDA5NTUgMDAwMDAgbiAK",
    "MDAwMDAwMTEwNSAwMDAwMCBuIAp0cmFpbGVyIDw8IC9Sb290IDEgMCBSIC9TaXplIDExIC9JRCBbPGU4ODhiODFiZjdj",
    "YzRhODE3NzQ3YmM4ZDZlZTgxYzgxPjxmYzI0MzUwMTY1NzA4NjdhNDYzNTZiYTFiYWE5ZGVhND5dIC9FbmNyeXB0IDEw",
    "IDAgUiA+PgpzdGFydHhyZWYKMTY1MwolJUVPRgo=",
);

#[cfg(feature = "pdf")]
const ENCRYPTED_THREE_PAGE_PDF_PASSWORD: &str = "xberg-test-fake-password-1451";

/// An obviously-fake literal that is not this fixture's password, and is not empty.
#[cfg(feature = "pdf")]
const WRONG_PDF_PASSWORD: &str = "xberg-test-fake-wrong-password-1879";

/// `PdfDocument::authenticate` reports a rejected password as `Ok(false)`, not as an `Err`,
/// so `open_pdf_document` -- which mapped the error and dropped the bool -- accepted every
/// wrong password. That is why no `pdf_page_count` fixture could prove a binding forwards
/// its password argument: the page tree reads unauthenticated, and authentication itself
/// never failed either. The extraction path (`open_bytes_with_passwords`) always read the
/// bool and is unaffected. GH#1879.
#[test]
#[cfg(feature = "pdf")]
fn should_reject_a_wrong_pdf_password_rather_than_ignore_it() {
    use base64::Engine as _;

    let content = base64::engine::general_purpose::STANDARD
        .decode(ENCRYPTED_THREE_PAGE_PDF_BASE64)
        .expect("fixture must be valid base64");

    let error = crate::pdf_page_count(&content, Some(WRONG_PDF_PASSWORD))
        .expect_err("a wrong non-empty user password must not authenticate");
    assert!(
        error.to_string().contains("authenticate"),
        "the error must name authentication as the cause: {error}"
    );

    assert_eq!(
        crate::pdf_page_count(&content, Some(ENCRYPTED_THREE_PAGE_PDF_PASSWORD))
            .expect("the correct user password must authenticate"),
        3,
        "the correct password must still open the document"
    );
    assert_eq!(
        crate::pdf_page_count(&content, None).expect("an unauthenticated page-tree read must still succeed"),
        3,
        "the page tree is structure, not encrypted data, so omitting the password is not an error"
    );
}

/// The corpus fixture whose user password is empty is still the right document for a
/// binding-level wrong-password test: the empty password authenticates, and any non-empty
/// password is rejected. So the e2e fixture needs no new corpus object. GH#1879.
#[test]
#[cfg(feature = "pdf")]
fn should_reject_a_non_empty_password_on_a_pdf_whose_user_password_is_empty() {
    let Some(content) = crate::utils::read_test_fixture("pdf/password_protected.pdf") else {
        return;
    };

    assert_eq!(
        crate::pdf_page_count(&content, None).expect("an encrypted page tree reads without a password"),
        2
    );
    assert_eq!(
        crate::pdf_page_count(&content, Some("")).expect("the empty user password authenticates"),
        2
    );
    let error = crate::pdf_page_count(&content, Some(WRONG_PDF_PASSWORD))
        .expect_err("a non-empty password is neither the user nor the owner password");
    assert!(
        error.to_string().contains("authenticate"),
        "the error must name authentication as the cause: {error}"
    );
}

/// An encrypted document is subject to `max_pages` like any other. This is a
/// characterization test, NOT a regression test — it passes against the pre-fix code
/// too, and it is kept because the behaviour is worth pinning, not because it catches
/// anything.
///
/// It was originally written believing `xberg_native_pdf` refuses to count an unauthenticated
/// document's pages, so an encrypted PDF would skip the cap. That is false, and measuring
/// it is what settled the design: a PDF's page tree is structure, not string or stream
/// data, so `xberg_native_pdf::PdfDocument::from_bytes(..).page_count()` returns 3 for this
/// AES-256/R6 fixture with no password at all. A sweep of all 488 PDFs in
/// `test_documents/` found exactly one document the unauthenticated count cannot handle
/// (`corrupt_truncated.pdf`), which `lopdf` also cannot read and which fails extraction
/// anyway. So `enforce_page_limit` needs no password handling.
///
/// The fixture: 3 pages, AES-256/R6, built with `qpdf --encrypt ... 256` and verified
/// with `qpdf --check` before embedding. Its password is the obviously-fake literal
/// `xberg-test-fake-password-1451`. No corpus fixture requires a real user password —
/// every encrypted PDF under `test_documents/pdf/` (including `password_protected.pdf`,
/// despite the name) opens with the empty password and only restricts copy/edit.
#[tokio::test]
#[cfg(feature = "pdf")]
async fn encrypted_document_over_max_pages_is_rejected_like_any_other() {
    use crate::core::config::pdf::PdfConfig;
    use base64::Engine as _;

    let content = base64::engine::general_purpose::STANDARD
        .decode(ENCRYPTED_THREE_PAGE_PDF_BASE64)
        .expect("fixture must be valid base64");

    let extractor = PdfExtractor::new();
    let config = ExtractionConfig {
        security_limits: Some(crate::extractors::security::SecurityLimits {
            max_pages: Some(2),
            ..Default::default()
        }),
        pdf_options: Some(PdfConfig {
            passwords: Some(vec![ENCRYPTED_THREE_PAGE_PDF_PASSWORD.to_string()]),
            ..Default::default()
        }),
        ..Default::default()
    };

    let result = extractor.extract_content(&content, "application/pdf", &config).await;
    let error = result.expect_err("an encrypted document over max_pages must be rejected like any other");
    let message = error.to_string();
    assert!(
        message.contains("too many pages") || message.contains("max_pages"),
        "error must name the limit that was hit: {message}"
    );
}

/// A document exactly at the configured `max_pages` ceiling must extract in full — a
/// limit that rejects the boundary case too is not the fix the issue asked for.
#[tokio::test]
#[cfg(feature = "pdf")]
async fn should_extract_fully_when_page_count_is_at_max_pages() {
    let pdf_path = pdf_test_document("multi_page.pdf");
    let Ok(content) = std::fs::read(&pdf_path) else {
        return;
    };
    let real_page_count = xberg_native_pdf::PdfDocument::from_bytes(content.clone())
        .expect("fixture must parse")
        .page_count()
        .expect("fixture must expose a page count");

    let extractor = PdfExtractor::new();
    let config = ExtractionConfig {
        security_limits: Some(crate::extractors::security::SecurityLimits {
            max_pages: Some(real_page_count),
            ..Default::default()
        }),
        ..Default::default()
    };

    let result = extractor.extract_content(&content, "application/pdf", &config).await;
    let doc = result.expect("a document exactly at max_pages must extract fully, not be rejected");
    assert!(
        !doc.elements.is_empty(),
        "extraction at the boundary must still produce content, not an empty truncated result"
    );
}

/// Configuration for the `max_pages` reuse tests: capped or uncapped, with optional passwords
/// and an optional PDF page limit set on the cancellation token.
#[cfg(feature = "pdf")]
fn page_limit_reuse_config(
    max_pages: Option<usize>,
    passwords: Option<Vec<String>>,
    limit: Option<usize>,
) -> ExtractionConfig {
    use crate::core::config::pdf::PdfConfig;

    let mut token = crate::cancellation::CancellationToken::new();
    token.pdf_page_limit = limit;
    ExtractionConfig {
        use_cache: false,
        ocr_mode: crate::OcrMode::Disabled,
        runtime: crate::core::config::ExtractionRuntime::with_token(token),
        security_limits: max_pages.map(|max_pages| crate::extractors::security::SecurityLimits {
            max_pages: Some(max_pages),
            ..Default::default()
        }),
        pdf_options: Some(PdfConfig {
            passwords,
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[cfg(feature = "pdf")]
fn plain_pdf_output(doc: crate::types::internal::InternalDocument) -> (String, Vec<String>) {
    let warnings = doc
        .processing_warnings
        .iter()
        .map(|warning| warning.message.to_string())
        .collect();
    let content =
        crate::extraction::derive::derive_extraction_result(doc, false, crate::core::config::OutputFormat::Plain)
            .content;
    (content, warnings)
}

/// `max_pages` reuses the document it counted for the main native extraction: one parse, with
/// the same rendered output and page-limit warning as an uncapped run.
#[tokio::test]
#[cfg(feature = "pdf")]
#[serial_test::serial]
async fn max_pages_shares_the_counted_document_without_changing_the_page_limit_view() {
    let extractor = PdfExtractor::new();
    let mut content = build_two_page_text_pdf();
    if let Some(position) = content.windows(8).position(|window| window == b"Page one") {
        content[position + 5] = b'X';
    }
    let (baseline_text, baseline_warnings) = plain_pdf_output(
        extractor
            .extract_content(
                &content,
                "application/pdf",
                &page_limit_reuse_config(None, None, Some(1)),
            )
            .await
            .expect("the uncapped page-limited extraction succeeds"),
    );
    crate::pdf::native::reset_native_document_opens(&content);
    let (capped_text, capped_warnings) = plain_pdf_output(
        extractor
            .extract_content(
                &content,
                "application/pdf",
                &page_limit_reuse_config(Some(5), None, Some(1)),
            )
            .await
            .expect("the capped page-limited extraction succeeds"),
    );
    assert_eq!(
        crate::pdf::native::native_document_opens(&content),
        1,
        "max_pages must count and extract from one native parse"
    );
    assert_eq!(capped_text, baseline_text);
    assert_eq!(capped_warnings, baseline_warnings);
}

/// The layout pass and the native read share one parse of the document. No page is selected, so
/// the layout pass opens the document and loads no model.
#[tokio::test]
#[cfg(all(feature = "pdf", feature = "layout-detection", feature = "tokio-runtime"))]
async fn a_text_layer_extraction_with_a_layout_pass_parses_the_document_once() {
    let mut content = build_two_page_text_pdf();
    let position = content
        .windows(8)
        .position(|window| window == b"Page one")
        .expect("the fixture names its first page");
    content[position + 7] = b'1';
    let config = ExtractionConfig {
        use_layout_for_markdown: true,
        ocr_mode: crate::OcrMode::Disabled,
        layout: Some(Default::default()),
        ..Default::default()
    };
    let selection = crate::core::layout_pages::LayoutPageSelection::new(Vec::new());
    crate::pdf::native::reset_native_document_opens(&content);

    let document = crate::core::layout_pages::LayoutPagesExtractor::extract_with_layout_pages(
        &PdfExtractor::new(),
        &content,
        "application/pdf",
        &config,
        &selection,
    )
    .await
    .expect("the text-layer extraction succeeds");

    assert_eq!(crate::pdf::native::native_document_opens(&content), 1);
    let (text, _) = plain_pdf_output(document);
    assert!(text.contains("Page on1"), "{text}");
}

/// Forced OCR renders its pages from the document the native read parsed.
#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]
async fn a_forced_ocr_extraction_parses_the_document_once() {
    use crate::core::config::OcrConfig;

    const BACKEND_NAME: &str = "pdf-one-parse-force-ocr-mock";
    const OCR_TEXT: &str = "Text read from the page raster";
    let plugins = mock_ocr_set(BACKEND_NAME, OCR_TEXT);
    let config = ExtractionConfig {
        use_cache: false,
        ocr_mode: crate::OcrMode::Force,
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());
    // A trailing comment gives this test its own open count.
    let mut content = SCANNED_HELLO_PDF.to_vec();
    content.extend_from_slice(b"\n% forced OCR parse count\n");
    crate::pdf::native::reset_native_document_opens(&content);

    let document = PdfExtractor::new()
        .extract_content(&content, "application/pdf", &config)
        .await
        .expect("the forced OCR extraction succeeds");

    assert_eq!(crate::pdf::native::native_document_opens(&content), 1);
    let (text, _) = plain_pdf_output(document);
    assert!(text.contains(OCR_TEXT), "{text}");
}

/// OCR of selected pages renders them from the document the native read parsed.
#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]
async fn a_selected_page_ocr_extraction_parses_the_document_once() {
    use crate::core::config::OcrConfig;

    const BACKEND_NAME: &str = "pdf-one-parse-selected-page-ocr-mock";
    const OCR_TEXT: &str = "Text read from the page raster";
    let config = ExtractionConfig {
        use_cache: false,
        ocr_mode: crate::OcrMode::ForcePages { pages: vec![1] },
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(mock_ocr_set(BACKEND_NAME, OCR_TEXT));
    // A trailing comment gives this test its own open count.
    let mut content = SCANNED_HELLO_PDF.to_vec();
    content.extend_from_slice(b"\n% selected page OCR parse count\n");
    crate::pdf::native::reset_native_document_opens(&content);

    let document = PdfExtractor::new()
        .extract_content(&content, "application/pdf", &config)
        .await
        .expect("the selected-page OCR extraction succeeds");

    assert_eq!(crate::pdf::native::native_document_opens(&content), 1);
    let (text, _) = plain_pdf_output(document);
    assert!(text.contains(OCR_TEXT), "{text}");
}

/// The layout pass of forced OCR shares the native read's parse. No page is selected, so it loads
/// no model.
#[tokio::test]
#[cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "layout-detection",
    feature = "tokio-runtime"
))]
async fn a_forced_ocr_extraction_with_a_layout_pass_parses_the_document_once() {
    use crate::core::config::OcrConfig;

    const BACKEND_NAME: &str = "pdf-one-parse-force-ocr-layout-mock";
    const OCR_TEXT: &str = "Text read from the page raster";
    let plugins = mock_ocr_set(BACKEND_NAME, OCR_TEXT);
    let config = ExtractionConfig {
        use_cache: false,
        ocr_mode: crate::OcrMode::Force,
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            ..Default::default()
        }),
        layout: Some(Default::default()),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());
    let selection = crate::core::layout_pages::LayoutPageSelection::new(Vec::new());
    // A trailing comment gives this test its own open count.
    let mut content = SCANNED_HELLO_PDF.to_vec();
    content.extend_from_slice(b"\n% forced OCR with layout parse count\n");
    crate::pdf::native::reset_native_document_opens(&content);

    let document = crate::core::layout_pages::LayoutPagesExtractor::extract_with_layout_pages(
        &PdfExtractor::new(),
        &content,
        "application/pdf",
        &config,
        &selection,
    )
    .await
    .expect("the forced OCR extraction succeeds");

    assert_eq!(crate::pdf::native::native_document_opens(&content), 1);
    let (text, _) = plain_pdf_output(document);
    assert!(text.contains(OCR_TEXT), "{text}");
}

/// One page set in a font resource that is not a dictionary, which the page render reports.
#[cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "layout-detection",
    feature = "tokio-runtime"
))]
fn unreadable_font_pdf() -> Vec<u8> {
    use lopdf::{Document, Object, Stream, dictionary};

    let mut pdf = Document::with_version("1.7");
    let pages = pdf.new_object_id();
    let font = pdf.add_object(Object::string_literal("NotAFontDict"));
    let content = pdf.add_object(Stream::new(
        dictionary! {},
        b"BT /F1 24 Tf 72 700 Td (Hello) Tj ET".to_vec(),
    ));
    let page = pdf.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages,
        "MediaBox" => vec![0.into(), 0.into(), 300.into(), 792.into()],
        "Contents" => content, "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
    });
    pdf.objects.insert(
        pages,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![Object::Reference(page)], "Count" => 1 }),
    );
    let catalog = pdf.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    pdf.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    bytes
}

/// The explicit layout-page route reports each document's render warnings on that document only,
/// also when two extractions of one configuration run at once.
#[tokio::test]
#[cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "layout-detection",
    feature = "tokio-runtime"
))]
async fn a_layout_page_extraction_reports_only_its_own_render_warnings() {
    use crate::core::config::OcrConfig;
    use crate::core::layout_pages::{LayoutPageSelection, LayoutPagesExtractor};

    const BACKEND_NAME: &str = "pdf-layout-pages-render-warning-mock";
    let config = ExtractionConfig {
        use_cache: false,
        ocr_mode: crate::OcrMode::Force,
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            ..Default::default()
        }),
        layout: Some(Default::default()),
        ..Default::default()
    }
    .with_plugin_set(mock_ocr_set(BACKEND_NAME, "Text read from the page raster"));
    let selection = LayoutPageSelection::new(Vec::new());
    let extractor = PdfExtractor::new();
    let noisy = unreadable_font_pdf();
    let clean = crate::pdf::render::build_minimal_pdf_with_mediabox(300.0, 792.0);

    let (noisy_document, clean_document) = tokio::join!(
        extractor.extract_with_layout_pages(&noisy, "application/pdf", &config, &selection),
        extractor.extract_with_layout_pages(&clean, "application/pdf", &config, &selection),
    );
    let render_warnings = |document: crate::Result<crate::types::internal::InternalDocument>| {
        document
            .expect("the forced OCR extraction succeeds")
            .processing_warnings
            .into_iter()
            .filter(|warning| warning.source == "pdf-render")
            .count()
    };

    assert_eq!(render_warnings(noisy_document), 1);
    assert_eq!(render_warnings(clean_document), 0);
}

/// The shared document is withheld under the settings that change what a page reads as.
#[test]
#[cfg(all(
    feature = "pdf",
    any(feature = "ocr", feature = "ocr-pipeline", feature = "layout-detection")
))]
fn the_document_is_not_shared_when_a_setting_changes_what_a_page_reads_as() {
    let document = std::sync::Arc::new(
        crate::pdf::native::PdfReopen::default()
            .open(build_two_page_text_pdf())
            .expect("the fixture opens"),
    );
    let white_text = ExtractionConfig {
        pdf_options: Some(crate::core::config::PdfConfig {
            keep_white_text: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    let structured = ExtractionConfig {
        include_document_structure: true,
        ..Default::default()
    };

    assert!(config_with_shared_document(&white_text, Some(&document)).is_none());
    assert!(config_with_shared_document(&structured, Some(&document)).is_none());
    let shared = config_with_shared_document(&ExtractionConfig::default(), Some(&document))
        .expect("the default settings share the document");
    let held = shared
        .runtime
        .native_document
        .as_ref()
        .expect("the copy carries the document");
    assert!(std::sync::Arc::ptr_eq(held, &document));
}

/// `max_pages` keeps the configured passwords and their error for the one preopened document.
#[tokio::test]
#[cfg(feature = "pdf")]
#[serial_test::serial]
async fn max_pages_shares_the_counted_document_without_changing_the_password_view() {
    use base64::Engine as _;

    let extractor = PdfExtractor::new();
    let encrypted = base64::engine::general_purpose::STANDARD
        .decode(ENCRYPTED_THREE_PAGE_PDF_BASE64)
        .expect("fixture must be valid base64");
    let password = Some(vec![ENCRYPTED_THREE_PAGE_PDF_PASSWORD.to_string()]);
    let (encrypted_baseline, _) = plain_pdf_output(
        extractor
            .extract_content(
                &encrypted,
                "application/pdf",
                &page_limit_reuse_config(None, password.clone(), None),
            )
            .await
            .expect("the uncapped encrypted extraction succeeds"),
    );
    let (encrypted_capped, _) = plain_pdf_output(
        extractor
            .extract_content(
                &encrypted,
                "application/pdf",
                &page_limit_reuse_config(Some(3), password, None),
            )
            .await
            .expect("the capped encrypted extraction succeeds"),
    );
    assert_eq!(encrypted_capped, encrypted_baseline);
    let error = extractor
        .extract_content(
            &encrypted,
            "application/pdf",
            &page_limit_reuse_config(Some(3), None, None),
        )
        .await
        .expect_err("the capped path still requires the password");
    assert!(
        error.to_string().contains("encrypted") || error.to_string().contains("password"),
        "the password error must remain actionable: {error}"
    );
}

/// The default `SecurityLimits` (no override) must extract a multi-page document exactly
/// as before #1451: `max_pages` defaulting to anything other than `None` (unlimited) would
/// silently start rejecting existing callers' documents.
#[tokio::test]
#[cfg(feature = "pdf")]
async fn should_extract_normally_with_default_security_limits() {
    let pdf_path = pdf_test_document("multi_page.pdf");
    let Ok(content) = std::fs::read(&pdf_path) else {
        return;
    };

    let extractor = PdfExtractor::new();
    let config = ExtractionConfig::default();

    let result = extractor.extract_content(&content, "application/pdf", &config).await;
    assert!(
        result.is_ok(),
        "default security limits must not reject a normal multi-page document: {:?}",
        result.err()
    );
}

/// Proves the `PdfBackend::Pdfium` dispatch branch in `extract_core` (#702):
/// selecting pdfium must fail with a specific, actionable error naming the
/// backend and telling the caller what to do, rather than the native parser's
/// generic "corrupt file" error. Content is deliberately not a valid PDF --
/// dispatch must happen before any parsing, so a real pdfium rejection never
/// reaches the parser at all.
///
/// Fails against unfixed code: `extract_core` unconditionally calls
/// `extract_core_native` and never reads `PdfConfig::backend`, so `content`
/// gets handed straight to `xberg_native_pdf`. The native parser rejects the garbage
/// bytes with an `XbergError::Parsing` whose message describes a corrupt/invalid
/// PDF and never contains the word "pdfium" -- the
/// `message.contains("pdfium")` assertion below fails.
///
/// Gated on `not(feature = "pdf-pdfium")`: this exercises the *stub* rejection
/// wording. With `pdf-pdfium` enabled the real engine runs instead (see
/// `pdfium_engine`), whose error text this assertion does not describe.
#[tokio::test]
#[cfg(all(feature = "pdf", not(feature = "pdf-pdfium")))]
async fn pdfium_backend_is_rejected_with_actionable_error_not_generic_parse_failure() {
    let extractor = PdfExtractor::new();
    let mut config = ExtractionConfig::default();
    config.pdf_options = Some(crate::core::config::PdfConfig {
        backend: crate::core::config::PdfBackend::Pdfium,
        ..Default::default()
    });

    let result = extractor
        .extract_content(b"not a real pdf", "application/pdf", &config)
        .await;

    let error = result.expect_err("selecting pdfium must fail, not silently extract via xberg_native_pdf");
    let message = error.to_string();
    assert!(
        message.contains("pdfium"),
        "error must name the requested backend 'pdfium', got: {message}"
    );
    assert!(
        message.contains("native"),
        "error must tell the caller what to do (use native instead), got: {message}"
    );
}

/// Proves there is no silent fallback (#702's core danger): given a document
/// `xberg_native_pdf` can extract perfectly well, selecting `PdfBackend::Pdfium` must
/// still fail rather than quietly returning `xberg_native_pdf`'s output mislabeled as
/// pdfium. Uses a real, valid multi-page PDF specifically to rule out "it failed
/// because the input was bad" as an explanation for the error.
///
/// Fails against unfixed code: `extract_core` ignores `PdfConfig::backend`
/// entirely and always calls `extract_core_native`, so `result.is_ok()` is `true`
/// pre-fix (the exact silent-fallback failure mode #702 exists to close) instead
/// of the `false` asserted here.
///
/// Gated on `not(feature = "pdf-pdfium")`: with the real engine enabled, a valid
/// document legitimately extracting via pdfium is the whole point (see
/// `pdfium_engine_serializes_concurrent_extractions_when_the_library_is_available` below), not
/// a silent fallback -- this test's premise (pdfium selection must always fail)
/// only holds for the stub.
#[tokio::test]
#[cfg(all(feature = "pdf", not(feature = "pdf-pdfium")))]
async fn pdfium_backend_never_silently_falls_back_to_xberg_native_pdf_output() {
    let pdf_path = pdf_test_document("multi_page.pdf");
    let Ok(content) = std::fs::read(&pdf_path) else {
        return;
    };

    let extractor = PdfExtractor::new();
    let mut config = ExtractionConfig::default();
    config.pdf_options = Some(crate::core::config::PdfConfig {
        backend: crate::core::config::PdfBackend::Pdfium,
        ..Default::default()
    });

    let result = extractor.extract_content(&content, "application/pdf", &config).await;
    assert!(
        result.is_err(),
        "pdfium selected on a document xberg_native_pdf could extract fine must still error, \
             not silently return xberg_native_pdf's output under the caller's pdfium selection"
    );
}

/// Proves the `pdf-pdfium` engine (#702) actually extracts text and metadata
/// through pdfium rather than reusing `xberg_native_pdf` output. `multi_page.pdf` is a
/// 5-page document whose first page's text is known ahead of time (verified
/// with `pdftotext` against the fixture). Four requests run concurrently to
/// regression-test serialization of Pdfium's process-global C API.
///
/// Requires a real `libpdfium` on the system library search path (or
/// `PDFIUM_DYNAMIC_LIB_PATH` pointing at one) -- this repository provisions
/// neither today, so this test skips (rather than fails) when
/// `pdfium_engine::bind_once` cannot load the library. That is an environment
/// gap, not a code defect; asserting the error is specifically
/// `XbergError::MissingDependency` (rather than string-matching the message)
/// still proves the failure came from library loading and not from the stub
/// rejection or some other error being swallowed.
///
/// Fails against unfixed code: the stub `extract_core_pdfium` unconditionally
/// returns `XbergError::Validation` (never attempting to load pdfium), so on a
/// machine without `libpdfium` installed the `matches!(err,
/// XbergError::MissingDependency(_))` assertion below fails -- the error variant
/// is `Validation`, not `MissingDependency` -- and on a machine *with*
/// `libpdfium` installed the stub still returns `Validation` unconditionally, so
/// `result.is_ok()` never becomes `true` and the `.expect`-equivalent match's
/// `Ok` arm is never reached; either way the real extraction assertions further
/// down never run against unfixed code.
#[tokio::test]
#[cfg(all(feature = "pdf", feature = "pdf-pdfium"))]
async fn pdfium_engine_serializes_concurrent_extractions_when_the_library_is_available() {
    // Skip-on-absence is right for a developer without the bucket-fetched corpus, but it must
    // never be how CI passes. `XBERG_REQUIRE_PDFIUM` (set by the `pdfium-engine` job) turns
    // every skip in this test into a failure, following the same truthy-env convention as
    // `XBERG_REQUIRE_MODELS` in tests/candle_backends.rs. Without it this test reports success
    // whenever libpdfium cannot be loaded -- which is exactly how the engine ended up with no
    // executed coverage at all. ~keep
    let require_pdfium = matches!(
        std::env::var("XBERG_REQUIRE_PDFIUM").as_deref(),
        Ok("1" | "true" | "yes")
    );

    let pdf_path = pdf_test_document("multi_page.pdf");
    let content = match std::fs::read(&pdf_path) {
        Ok(content) => content,
        Err(err) => {
            assert!(
                !require_pdfium,
                "XBERG_REQUIRE_PDFIUM is set but the fixture at {} could not be read ({err}); \
                     a fixture-fetch failure is a checkout bug, never a reason to report success",
                pdf_path.display()
            );
            return;
        }
    };

    let extractor = PdfExtractor::new();
    let mut config = ExtractionConfig::default();
    config.pdf_options = Some(crate::core::config::PdfConfig {
        backend: crate::core::config::PdfBackend::Pdfium,
        ..Default::default()
    });

    let (first, second, third, fourth) = tokio::join!(
        extractor.extract_content(&content, "application/pdf", &config),
        extractor.extract_content(&content, "application/pdf", &config),
        extractor.extract_content(&content, "application/pdf", &config),
        extractor.extract_content(&content, "application/pdf", &config),
    );
    let results = [first, second, third, fourth];

    if let Some(err) = results.iter().find_map(|result| result.as_ref().err()) {
        if matches!(err, crate::XbergError::MissingDependency(_)) {
            assert!(
                !require_pdfium,
                "XBERG_REQUIRE_PDFIUM is set, so a real libpdfium was supposed to be loadable, \
                     but binding failed: {err:?}. Returning here would report success without ever \
                     exercising the engine."
            );
            return;
        }

        panic!("concurrent pdfium extraction failed: {err:?}");
    }

    for document in results.into_iter().flatten() {
        let result = crate::extraction::derive::derive_extraction_result(
            document,
            true,
            crate::core::config::OutputFormat::Plain,
        );

        assert!(
            result.content.contains("The Evolution of the Word Processor"),
            "expected the fixture's real first-page heading in pdfium output, got: {:?}",
            result.content
        );
        assert!(
            result.content.contains("Christopher Latham Sholes"),
            "expected real body text from the fixture in pdfium output, got: {:?}",
            result.content
        );

        let page_count = result.metadata.format.as_ref().and_then(|format| match format {
            crate::types::FormatMetadata::Pdf(pdf) => pdf.page_count,
            _ => None,
        });
        assert_eq!(page_count, Some(5), "multi_page.pdf has 5 pages");
    }
}

#[tokio::test]
#[cfg(feature = "pdf")]
async fn test_pdf_exposes_native_extraction_method() {
    let extractor = PdfExtractor::new();
    let config = ExtractionConfig::default();
    let pdf_path = pdf_test_document("google_doc_document.pdf");

    if let Ok(content) = std::fs::read(pdf_path) {
        let result = extractor
            .extract_content(&content, "application/pdf", &config)
            .await
            .expect("native PDF extraction should succeed");
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

        assert_eq!(extraction_method(&result), Some(ExtractionMethod::Native));
    }
}

#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr"))]
async fn test_pdf_exposes_ocr_extraction_method() {
    use crate::core::config::OcrConfig;

    let plugins = mock_ocr_set("pdf-extraction-method-ocr", "mock OCR text");
    let extractor = PdfExtractor::new();
    let config = ExtractionConfig {
        ocr_mode: crate::OcrMode::Force,
        ocr: Some(OcrConfig {
            backend: "pdf-extraction-method-ocr".to_string(),
            language: vec!["eng".to_string()],
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());
    let pdf_path = pdf_test_document("multi_page.pdf");

    if let Ok(content) = std::fs::read(pdf_path) {
        let result = extractor
            .extract_content(&content, "application/pdf", &config)
            .await
            .expect("forced OCR extraction should succeed");
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

        assert_eq!(extraction_method(&result), Some(ExtractionMethod::Ocr));
    }
}

/// #1575: a backend warning and its `additional` metadata (psm/language) must survive the
/// whole `PdfExtractor::extract_content` call, not just `extract_with_ocr_for_page`'s own
/// return value. `doc.metadata` is fully replaced by a fresh `Metadata { .. }` literal
/// partway through this extractor (see the `#1575` comment above that assignment) --
/// without the take-then-restore fix there, this end-to-end test would see an empty
/// `metadata.additional` even though the lower-level pipeline test already passes.
#[cfg(all(feature = "pdf", feature = "ocr"))]
struct WarningMetadataPdfOcrBackend {
    name: &'static str,
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
impl crate::plugins::Plugin for WarningMetadataPdfOcrBackend {
    fn name(&self) -> &str {
        self.name
    }
    fn version(&self) -> String {
        "1.0.0".to_string()
    }
    fn initialize(&self) -> crate::Result<()> {
        Ok(())
    }
    fn shutdown(&self) -> crate::Result<()> {
        Ok(())
    }
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
#[async_trait::async_trait]
impl crate::plugins::OcrBackend for WarningMetadataPdfOcrBackend {
    fn backend_type(&self) -> crate::plugins::OcrBackendType {
        crate::plugins::OcrBackendType::Custom
    }
    fn supports_language(&self, _lang: &str) -> bool {
        true
    }
    async fn process_image(
        &self,
        _image_bytes: &[u8],
        _config: &crate::core::config::OcrConfig,
    ) -> crate::Result<crate::types::ExtractedDocument> {
        let mut additional = ahash::AHashMap::new();
        additional.insert(std::borrow::Cow::Borrowed("psm"), serde_json::json!("11"));
        additional.insert(std::borrow::Cow::Borrowed("language"), serde_json::json!("eng"));
        Ok(crate::types::ExtractedDocument {
            content: "mock OCR text".to_string(),
            metadata: crate::types::Metadata {
                additional,
                ..Default::default()
            },
            processing_warnings: vec![crate::types::ProcessingWarning {
                source: std::borrow::Cow::Borrowed("tesseract"),
                message: std::borrow::Cow::Borrowed(
                    "Tesseract removed 1 OCR line(s) because their dictionary-check ratio exceeded 0.60.",
                ),
            }],
            ..Default::default()
        })
    }
}

#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr"))]
async fn test_pdf_ocr_route_surfaces_backend_warning_and_metadata() {
    const BACKEND_NAME: &str = "pdf-warning-metadata-ocr";
    let plugins =
        crate::plugins::set::PluginSet::with_ocr_backends([std::sync::Arc::new(WarningMetadataPdfOcrBackend {
            name: BACKEND_NAME,
        })]);

    let extractor = PdfExtractor::new();
    let config = ExtractionConfig {
        ocr_mode: crate::OcrMode::Force,
        ocr: Some(crate::core::config::OcrConfig {
            backend: BACKEND_NAME.to_string(),
            language: vec!["eng".to_string()],
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());
    let pdf_path = pdf_test_document("multi_page.pdf");
    let content = std::fs::read(pdf_path).expect("fixture must be present");

    let result = extractor
        .extract_content(&content, "application/pdf", &config)
        .await
        .expect("forced OCR extraction should succeed");

    assert_eq!(
        result.processing_warnings.len(),
        1,
        "expected exactly the backend's own warning: {:?}",
        result.processing_warnings
    );
    assert_eq!(result.processing_warnings[0].source, "tesseract");
    assert_eq!(
        result.processing_warnings[0].message,
        "Tesseract removed 1 OCR line(s) because their dictionary-check ratio exceeded 0.60."
    );
    assert_eq!(
        result.metadata.additional.get("psm"),
        Some(&serde_json::json!("11")),
        "psm must survive the `doc.metadata = Metadata {{ .. }}` reassignment: {:?}",
        result.metadata.additional
    );
    assert_eq!(
        result.metadata.additional.get("language"),
        Some(&serde_json::json!("eng")),
        "language must survive the `doc.metadata = Metadata {{ .. }}` reassignment: {:?}",
        result.metadata.additional
    );
}

#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr"))]
/// #1576: any `ImageExtractionConfig` -- default fields included -- must not suppress
/// document-level page OCR on a scanned PDF. Before the fix, `ImageExtractionConfig::
/// default()` (`run_ocr_on_images: true`) left `pages[0].content` empty because the
/// `RunFallback` gate read `run_ocr_on_images` as "skip page OCR", even though that field
/// only controls whether separately extracted images get their own OCR pass. ~keep
async fn images_config_does_not_suppress_scanned_page_ocr() {
    use crate::core::config::{ImageExtractionConfig, OcrConfig, PageConfig};

    const BACKEND_NAME: &str = "pdf-1576-images-config-does-not-suppress-ocr";
    const RECOVERED_TEXT: &str = "recovered scan text";
    let plugins = mock_ocr_set(BACKEND_NAME, RECOVERED_TEXT);
    // A single blank page (no `Contents` text) has empty native text, which the OCR
    // fallback decision (`ocr::scoring::OcrFallbackDecision`) always flags as a whole-
    // document failure -- deterministically exercising `OcrGateOutcome::RunFallback`,
    // unlike `force_ocr` which bypasses this gate entirely (see the comment on
    // `failed_ocr_fallback_is_total_loss` above).
    let content = blank_letter_page_pdf();

    let base_config = ExtractionConfig {
        use_cache: false,
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            language: vec!["eng".to_string()],
            ..Default::default()
        }),
        pages: Some(PageConfig {
            extract_pages: true,
            insert_page_markers: false,
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    for (label, images) in [
        ("no images config", None),
        (
            "ImageExtractionConfig::default()",
            Some(ImageExtractionConfig::default()),
        ),
    ] {
        let config = ExtractionConfig {
            images,
            ..base_config.clone()
        }
        .with_plugin_set(plugins.clone());
        let internal = PdfExtractor::new()
            .extract_content(&content, "application/pdf", &config)
            .await
            .unwrap_or_else(|e| panic!("{label}: scanned-page OCR extraction should succeed: {e}"));
        let result = crate::extraction::derive::derive_extraction_result(
            internal,
            true,
            crate::core::config::OutputFormat::Plain,
        );
        let pages = result
            .pages
            .as_ref()
            .unwrap_or_else(|| panic!("{label}: pages must be present"));
        assert!(!pages.is_empty(), "{label}: at least one page must be present");
        assert!(
            pages[0].content.contains(RECOVERED_TEXT),
            "{label}: pages[0].content must carry the OCR text, got {:?}",
            pages[0].content
        );
        assert_eq!(
            extraction_method(&result),
            Some(ExtractionMethod::Ocr),
            "{label}: a fully scanned page must report ExtractionMethod::Ocr"
        );
    }
}

#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr"))]
async fn should_report_native_when_forced_page_ocr_is_rejected() {
    use crate::core::config::{OcrConfig, PageConfig};

    let plugins = mock_ocr_set("pdf-rejected-mixed-method", "a");
    let content =
        std::fs::read(pdf_test_document("multi_page.pdf")).expect("mixed extraction-method fixture must be available");
    let config = ExtractionConfig {
        ocr_mode: crate::OcrMode::ForcePages { pages: vec![1] },
        use_cache: false,
        ocr: Some(OcrConfig {
            backend: "pdf-rejected-mixed-method".to_string(),
            ..Default::default()
        }),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let internal = PdfExtractor::new()
        .extract_content(&content, "application/pdf", &config)
        .await
        .expect("rejected page OCR should preserve the native result");
    let result =
        crate::extraction::derive::derive_extraction_result(internal, true, crate::core::config::OutputFormat::Plain);

    assert_eq!(extraction_method(&result), Some(ExtractionMethod::Native));
    assert!(!result.metadata.ocr_used);
}

#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr", feature = "chunking"))]
async fn test_mixed_pdf_ocr_survives_full_postprocessing() {
    use crate::core::config::{ChunkingConfig, OcrConfig, PageConfig};

    // Must recover at least MIN_OCR_NATIVE_ALNUM_RETENTION_RATIO (0.5) of page one's 1897
    // alphanumeric characters, or `accepted_ocr_page_replacements` vetoes the replacement as
    // destructive (`ocr/scoring.rs`, guard added by 10680fca4e6) and the page silently stays
    // native. This text carries 1151, a ratio of 0.61. A short marker string cannot exercise
    // this test's subject at all -- it is rejected before any substitution happens. ~keep
    const OCR_TEXT: &str = "Issue 1281 authoritative OCR replacement on page one. The Evolution of the Word \
            Processor. The concept of the word processor predates modern computers and has evolved through several \
            technological milestones. Pre-Digital Era, nineteenth to early twentieth century. The origins of word \
            processing can be traced back to the invention of the typewriter in the mid nineteenth century. Patented \
            in 1868 by Christopher Latham Sholes, the typewriter revolutionized written communication. It enabled \
            people to produce legible, professional documents far more efficiently than handwriting ever allowed. \
            During this period the term word processing did not yet exist, but the typewriter laid the groundwork. \
            Later advances such as carbon paper for duplicates and the electric typewriter introduced by IBM in 1935 \
            improved speed. Together these refinements steadily increased the convenience and reliability of everyday \
            document creation. Mechanical composition gave way to electronic storage as magnetic media made revision \
            practical for the first time. Dedicated word processing machines briefly dominated offices before general \
            purpose computers absorbed the role. By the late twentieth century the printed page had become an artifact \
            of software rather than of mechanism. That transition is the through line connecting every milestone \
            described on the remainder of this page.";
    const RETAINED_PAGE_TWO_MARKER: &str = "Other notable software from this era included WordPerfect";
    let plugins = mock_ocr_set("pdf-extraction-method-mixed", OCR_TEXT);
    let extractor = PdfExtractor::new();
    let pdf_path = pdf_test_document("multi_page.pdf");
    let content = std::fs::read(pdf_path).expect("mixed OCR fixture must be available");
    let native_config = ExtractionConfig {
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());
    let native = extractor
        .extract_content(&content, "application/pdf", &native_config)
        .await
        .expect("native PDF extraction should succeed");
    let native =
        crate::extraction::derive::derive_extraction_result(native, true, crate::core::config::OutputFormat::Plain);
    let native_pages = native.pages.expect("native extraction must expose pages");
    let stale_page_one = native_pages[0].content.clone();

    let config = ExtractionConfig {
        ocr_mode: crate::OcrMode::ForcePages { pages: vec![1] },
        output_format: crate::core::config::OutputFormat::Markdown,
        include_document_structure: true,
        use_cache: false,
        ocr: Some(OcrConfig {
            backend: "pdf-extraction-method-mixed".to_string(),
            language: vec!["eng".to_string()],
            ..Default::default()
        }),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        chunking: Some(ChunkingConfig {
            max_size: OCR_TEXT.chars().count() + 1,
            overlap: 0,
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());
    let internal = extractor
        .extract_content(&content, "application/pdf", &config)
        .await
        .expect("mixed OCR/native extraction should succeed");
    let derived = crate::extraction::derive::derive_extraction_result(
        internal.clone(),
        true,
        crate::core::config::OutputFormat::Markdown,
    );
    // Substitution happens inside `extract_content`, not in `run_pipeline`, so the OCR text is
    // already in place here; the assertions after `run_pipeline` cover the later stages
    // (chunking, document structure) rather than the substitution itself. The old form of this
    // check sliced `derived.content` with `metadata.pages.boundaries`, which index the raw
    // concatenated text and not the rendered string -- see `core::pipeline::features`. ~keep
    let derived_pages = derived.pages.as_ref().expect("derived extraction must expose pages");
    assert!(
        derived_pages[0].content.contains(OCR_TEXT),
        "page one must carry the accepted OCR replacement"
    );
    assert!(
        derived_pages[1].content.contains(RETAINED_PAGE_TWO_MARKER),
        "page-two derived content must retain native text"
    );
    assert_occurs_once(&derived.content, OCR_TEXT, "derived plain content");
    assert_occurs_once(
        derived
            .formatted_content
            .as_deref()
            .expect("derived Markdown output must exist"),
        OCR_TEXT,
        "derived Markdown output",
    );
    let result = crate::core::pipeline::run_pipeline(internal, &config)
        .await
        .expect("mixed OCR post-processing should succeed");

    assert_eq!(extraction_method(&result), Some(ExtractionMethod::Mixed));
    assert_occurs_once(&result.content, OCR_TEXT, "post-processed Markdown content");
    assert!(!result.content.contains(&stale_page_one));
    assert!(result.content.contains(RETAINED_PAGE_TWO_MARKER));

    let pages = result.pages.as_ref().expect("mixed extraction must expose pages");
    assert_occurs_once(&pages[0].content, OCR_TEXT, "page one");
    assert!(!pages[0].content.contains(&stale_page_one));
    assert_occurs_once(&pages[1].content, RETAINED_PAGE_TWO_MARKER, "retained page two");
    assert!(!pages[1].content.contains(OCR_TEXT));

    let document = result.document.as_ref().expect("document structure must be derived");
    let ocr_nodes: Vec<_> = document
        .nodes
        .iter()
        .filter(|node| node.content.text().is_some_and(|text| text.contains(OCR_TEXT)))
        .collect();
    assert_eq!(ocr_nodes.len(), 1, "document structure must not duplicate OCR text");
    assert_eq!(ocr_nodes[0].page, Some(1));
    assert!(
        !document
            .nodes
            .iter()
            .any(|node| node.content.text().is_some_and(|text| text.contains(&stale_page_one)))
    );

    let chunks = result.chunks.as_slice();
    let ocr_chunks: Vec<_> = chunks.iter().filter(|chunk| chunk.content.contains(OCR_TEXT)).collect();
    assert_eq!(ocr_chunks.len(), 1, "chunks must not duplicate OCR text");
    assert_eq!(ocr_chunks[0].metadata.first_page, Some(1));
    assert_eq!(ocr_chunks[0].metadata.last_page, Some(1));
}

#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr", feature = "chunking"))]
async fn test_scanned_page_strategy_automatically_routes_only_the_scan_to_ocr() {
    use crate::core::config::{ChunkingConfig, OcrConfig, PageConfig};

    const NATIVE_TEXT: &str = "Issue 1281 native text remains on page one";
    const OCR_TEXT: &str = "Issue 1281 automatic OCR replacement on page two.";
    let plugins = mock_ocr_set("pdf-automatic-mixed-routing", OCR_TEXT);
    let config = ExtractionConfig {
        ocr_mode: crate::OcrMode::ScannedPages { min_confidence: 0.7 },
        output_format: crate::core::config::OutputFormat::Markdown,
        include_document_structure: true,
        use_cache: false,
        ocr: Some(OcrConfig {
            backend: "pdf-automatic-mixed-routing".to_string(),
            language: vec!["eng".to_string()],
            ..Default::default()
        }),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        chunking: Some(ChunkingConfig {
            max_size: OCR_TEXT.chars().count() + 1,
            overlap: 0,
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let internal = PdfExtractor::new()
        .extract_content(&mixed_native_and_scanned_pdf(), "application/pdf", &config)
        .await
        .expect("automatic mixed PDF extraction should succeed");
    let derived = crate::extraction::derive::derive_extraction_result(
        internal.clone(),
        true,
        crate::core::config::OutputFormat::Markdown,
    );
    assert_occurs_once(&derived.content, OCR_TEXT, "automatic derived content");
    assert_occurs_once(
        derived
            .formatted_content
            .as_deref()
            .expect("automatic derived Markdown output must exist"),
        OCR_TEXT,
        "automatic derived Markdown output",
    );
    let result = crate::core::pipeline::run_pipeline(internal, &config)
        .await
        .expect("automatic mixed PDF post-processing should succeed");

    assert_eq!(extraction_method(&result), Some(ExtractionMethod::Mixed));
    assert_occurs_once(&result.content, NATIVE_TEXT, "automatic mixed Markdown content");
    assert_occurs_once(&result.content, OCR_TEXT, "automatic mixed Markdown content");
    let pages = result
        .pages
        .as_ref()
        .expect("automatic mixed extraction must expose pages");
    assert_eq!(pages.len(), 2);
    assert!(pages[0].content.contains(NATIVE_TEXT));
    assert!(!pages[0].content.contains(OCR_TEXT));
    assert_occurs_once(&pages[1].content, OCR_TEXT, "automatically OCR'd page two");
    assert!(!pages[1].content.contains(NATIVE_TEXT));

    let document = result.document.as_ref().expect("document structure must be derived");
    let ocr_nodes: Vec<_> = document
        .nodes
        .iter()
        .filter(|node| node.content.text().is_some_and(|text| text.contains(OCR_TEXT)))
        .collect();
    assert_eq!(ocr_nodes.len(), 1);
    assert_eq!(ocr_nodes[0].page, Some(2));

    let chunks = result.chunks.as_slice();
    let ocr_chunks: Vec<_> = chunks.iter().filter(|chunk| chunk.content.contains(OCR_TEXT)).collect();
    assert_eq!(ocr_chunks.len(), 1, "automatic chunks must not duplicate OCR text");
    assert_eq!(ocr_chunks[0].metadata.first_page, Some(2));
    assert_eq!(ocr_chunks[0].metadata.last_page, Some(2));
}

/// GH#2064: when the automatic OCR of the detected scanned pages fails as a whole, each
/// selected page gets a record beside the route-level warning.
#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr"))]
#[serial]
async fn route_level_failure_records_each_scanned_page() {
    use crate::core::config::OcrConfig;

    const NATIVE_TEXT: &str = "Issue 1281 native text remains on page one";
    let config = ExtractionConfig {
        ocr_mode: crate::OcrMode::ScannedPages { min_confidence: 0.7 },
        use_cache: false,
        ocr: Some(OcrConfig {
            backend: "pdf-2064-backend-that-is-not-registered".to_string(),
            ..Default::default()
        }),
        ..Default::default()
    };

    let internal = PdfExtractor::new()
        .extract_content(&mixed_native_and_scanned_pdf(), "application/pdf", &config)
        .await
        .expect("a failed automatic OCR run must keep the native text");
    let result =
        crate::extraction::derive::derive_extraction_result(internal, false, crate::core::config::OutputFormat::Plain);

    assert!(
        result.content.contains(NATIVE_TEXT),
        "the native page must survive: {:?}",
        result.content
    );
    let route_warning = result
        .processing_warnings
        .iter()
        .find(|warning| {
            warning
                .message
                .starts_with("Automatic OCR of detected scanned pages [2] failed (")
        })
        .unwrap_or_else(|| {
            panic!(
                "the route-level warning must be present: {:?}",
                result.processing_warnings
            )
        });
    let failures = result.ocr_page_failures.as_slice();
    assert_eq!(failures.len(), 1, "only the scanned page is recorded: {failures:?}");
    let failure = &failures[0];
    assert_eq!(failure.page, 2);
    assert!(!failure.recovered, "the scanned page has no native text to keep");
    assert_eq!(
        route_warning.message,
        format!(
            "Automatic OCR of detected scanned pages [2] failed ({}); those pages retain their native text, \
                 which may be empty or incomplete.",
            failure.error
        ),
        "the record carries the same error as the warning"
    );
}

/// GH#2064: the same records when the targeted fallback of the default `Auto` strategy fails
/// as a whole.
#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr"))]
#[serial]
async fn targeted_fallback_failure_records_each_selected_page() {
    use crate::core::config::OcrConfig;

    const NATIVE_TEXT: &str = "Issue 1281 native text remains on page one";
    let config = ExtractionConfig {
        use_cache: false,
        ocr: Some(OcrConfig {
            backend: "pdf-2064-backend-that-is-not-registered".to_string(),
            ..Default::default()
        }),
        ..Default::default()
    };

    let internal = PdfExtractor::new()
        .extract_content(&mixed_native_and_scanned_pdf(), "application/pdf", &config)
        .await
        .expect("a failed targeted OCR fallback must keep the native text");
    let result =
        crate::extraction::derive::derive_extraction_result(internal, false, crate::core::config::OutputFormat::Plain);

    assert!(
        result.content.contains(NATIVE_TEXT),
        "the native page must survive: {:?}",
        result.content
    );
    let route_warning = result
        .processing_warnings
        .iter()
        .find(|warning| warning.message.starts_with("Targeted OCR fallback failed ("))
        .unwrap_or_else(|| {
            panic!(
                "the route-level warning must be present: {:?}",
                result.processing_warnings
            )
        });
    let failures = result.ocr_page_failures.as_slice();
    assert_eq!(failures.len(), 1, "only the selected page is recorded: {failures:?}");
    let failure = &failures[0];
    assert_eq!(failure.page, 2);
    assert!(!failure.recovered, "the selected page has no native text to keep");
    assert_eq!(
        route_warning.message,
        format!(
            "Targeted OCR fallback failed ({}) for pages [2]; those pages retain native text that was below the \
                 OCR-trigger quality threshold and may be empty or incomplete.",
            failure.error
        ),
        "the record carries the same error as the warning"
    );
}

/// xberg#1667: a native text layer produced by a fabricated character mapping
/// (`MappingProvenance::Fallback`) reads as ordinary, structurally-clean ASCII prose, so
/// `NativeTextStats`' character-class checks pass it at `quality_score: 1.0` and OCR never
/// fires -- under the DEFAULT `OcrStrategy::Auto`, not the opt-in `ScannedPages` strategy the
/// existing scanned-page-routing tests use. The fix reads the fabricated-provenance signal
/// (already computed for issue #1254) from the `Auto` gate too, so this page must route to
/// OCR even though every character-shape heuristic would call it clean.
#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr"))]
async fn test_auto_strategy_routes_fabricated_provenance_page_to_ocr() {
    use crate::core::config::{OcrConfig, PageConfig};

    const OCR_TEXT: &str = "issue sixteen sixty seven automatic ocr replacement text";
    let plugins = mock_ocr_set("pdf-1667-auto-provenance-routing", OCR_TEXT);

    // Echoes back as ordinary ASCII prose (CID == Unicode codepoint under the
    // CID-as-Unicode fallback), well past every `OcrQualityThresholds` default: > 64
    // non-whitespace chars, several words at or above the 4-char "meaningful" length, no
    // fragmentation, no repeats. A clean-looking page, on paper.
    const FABRICATED_NATIVE_TEXT: &str = "synthetic fabricated text used only to confirm that automatic routing reaches the configured ocr backend correctly";

    let config = ExtractionConfig {
        // `OcrStrategy::Auto` is `#[default]`; left unset deliberately, this is the path
        // every caller who does not opt into `ScannedPages` takes.
        ocr: Some(OcrConfig {
            backend: "pdf-1667-auto-provenance-routing".to_string(),
            language: vec!["eng".to_string()],
            ..Default::default()
        }),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let internal = PdfExtractor::new()
        .extract_content(
            &identity_h_mapping_pdf(FABRICATED_NATIVE_TEXT, false),
            "application/pdf",
            &config,
        )
        .await
        .expect("fabricated-provenance PDF extraction should succeed");
    let derived =
        crate::extraction::derive::derive_extraction_result(internal, false, crate::core::config::OutputFormat::Plain);

    assert!(
        !derived.content.contains(FABRICATED_NATIVE_TEXT),
        "the fabricated native text must not survive to the final content: {:?}",
        derived.content
    );
    assert_eq!(
        derived.content.matches(OCR_TEXT).count(),
        1,
        "Auto-routed OCR content must occur exactly once: {:?}",
        derived.content
    );
    assert_eq!(
        derived.extraction_method,
        Some(ExtractionMethod::Ocr),
        "Auto strategy must record extraction_method: ocr for a fabricated-provenance page"
    );
}

#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr"))]
#[serial]
async fn fabricated_mapping_page_records_effective_block_psm_in_page_metadata() {
    use crate::core::config::{OcrConfig, PageConfig};

    const FABRICATED_NATIVE_TEXT: &str =
        "synthetic fabricated text used to verify the per page segmentation mode recorded after automatic ocr routing";
    let config = ExtractionConfig {
        ocr: Some(OcrConfig::default()),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    };

    let internal = PdfExtractor::new()
        .extract_content(
            &identity_h_mapping_pdf(FABRICATED_NATIVE_TEXT, false),
            "application/pdf",
            &config,
        )
        .await
        .expect("fabricated-provenance PDF extraction should succeed");
    assert_eq!(
        internal
            .metadata
            .additional
            .get(crate::ocr_metadata_keys::OCR_PAGE_SEGMENTATION_MODES_METADATA_KEY),
        Some(&serde_json::json!([{ "page_number": 1, "psm": 6 }]))
    );
}

/// `identity_h_mapping_pdf`'s unmapped text drawn invisibly over an inset scan: a text
/// raster covering half the page, like a scanned sheet painted with margins, under an
/// unreadable text layer.
#[cfg(all(feature = "pdf", feature = "ocr"))]
fn inset_scan_with_unmapped_text_layer_pdf(text: &str) -> Vec<u8> {
    use lopdf::{Document, Object, Stream, dictionary};

    let mut document =
        Document::load_mem(&identity_h_mapping_pdf(text, false)).expect("fabricated-provenance fixture must load");
    let page_id = *document.get_pages().get(&1).expect("fixture has one page");
    let scan = image::load_from_memory(include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/ocr/lone_quantity_invoice.png"
    )))
    .expect("scan fixture must decode")
    .resize(1275, 1650, image::imageops::FilterType::Triangle)
    .to_luma8();
    let (width, height) = scan.dimensions();
    let image_id = document.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => width,
            "Height" => height,
            "ColorSpace" => "DeviceGray",
            "BitsPerComponent" => 8,
        },
        scan.into_raw(),
    ));

    // 432 x 559 pt on a Letter page is half its area: an inset scan, not a figure.
    let mut content = b"q 432 0 0 559 90 116 cm /Scan Do Q\n3 Tr\n".to_vec();
    content.extend(document.get_page_content(page_id));
    document
        .change_page_content(page_id, content)
        .expect("replace fixture page content");
    document
        .get_object_mut(page_id)
        .and_then(Object::as_dict_mut)
        .expect("page dictionary")
        .get_mut(b"Resources")
        .and_then(Object::as_dict_mut)
        .expect("page resources")
        .set("XObject", dictionary! { "Scan" => image_id });

    let mut bytes = Vec::new();
    document.save_to(&mut bytes).expect("fixture PDF must serialize");
    bytes
}

/// Block mode is for a page whose unmapped text is what OCR reads. A scan whose text layer
/// is unmapped is still a scan, and keeps the segmentation mode a scan gets: block mode
/// loses the table reconstruction on a scanned table.
#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr"))]
#[serial]
async fn scanned_page_with_unmapped_text_layer_keeps_the_scan_segmentation_mode() {
    use crate::core::config::{OcrConfig, PageConfig};

    const FABRICATED_NATIVE_TEXT: &str = "synthetic fabricated text layer drawn invisibly over an inset scan so the page is routed by its unmapped characters";
    let config = ExtractionConfig {
        ocr: Some(OcrConfig::default()),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    };

    let internal = PdfExtractor::new()
        .extract_content(
            &inset_scan_with_unmapped_text_layer_pdf(FABRICATED_NATIVE_TEXT),
            "application/pdf",
            &config,
        )
        .await
        .expect("inset scan with an unmapped text layer should extract");
    let fabricated_text_pages = internal.metadata.format.as_ref().and_then(|format| match format {
        crate::types::FormatMetadata::Pdf(pdf) => pdf.fabricated_text_pages.clone(),
        _ => None,
    });
    assert_eq!(
        fabricated_text_pages,
        Some(vec![1]),
        "the fixture must be routed by its unmapped text layer"
    );
    let entries = internal
        .metadata
        .additional
        .get(crate::ocr_metadata_keys::OCR_PAGE_SEGMENTATION_MODES_METADATA_KEY)
        .and_then(serde_json::Value::as_array)
        .expect("the OCR'd page must record its effective segmentation mode");

    assert_eq!(entries.len(), 1, "one OCR'd page: {entries:?}");
    assert_eq!(entries[0]["page_number"], serde_json::json!(1));
    assert_ne!(
        entries[0]["psm"],
        serde_json::json!(6),
        "a scan must not take block mode because its text layer is unmapped"
    );
}

#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr"))]
#[serial]
async fn explicit_force_ocr_does_not_apply_the_automatic_block_mode() {
    use crate::core::config::{OcrConfig, PageConfig};

    const FABRICATED_NATIVE_TEXT: &str = "synthetic fabricated text used to verify explicit whole document ocr retains the caller controlled segmentation mode";
    let config = ExtractionConfig {
        ocr_mode: crate::OcrMode::Force,
        ocr: Some(OcrConfig::default()),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    };

    let internal = PdfExtractor::new()
        .extract_content(
            &identity_h_mapping_pdf(FABRICATED_NATIVE_TEXT, false),
            "application/pdf",
            &config,
        )
        .await
        .expect("explicit whole-document OCR should succeed");
    let entries = internal
        .metadata
        .additional
        .get(crate::ocr_metadata_keys::OCR_PAGE_SEGMENTATION_MODES_METADATA_KEY)
        .and_then(serde_json::Value::as_array);

    assert!(entries.is_none_or(|entries| entries.iter().all(|entry| entry["psm"] != serde_json::json!(6))));
}

#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr"))]
#[serial]
async fn explicit_force_ocr_pages_does_not_apply_the_automatic_block_mode() {
    use crate::core::config::{OcrConfig, PageConfig};

    const FABRICATED_NATIVE_TEXT: &str = "synthetic fabricated text used to verify explicit selected page ocr retains the caller controlled segmentation mode";
    let config = ExtractionConfig {
        ocr_mode: crate::OcrMode::ForcePages { pages: vec![1] },
        ocr: Some(OcrConfig::default()),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    };

    let internal = PdfExtractor::new()
        .extract_content(
            &identity_h_mapping_pdf(FABRICATED_NATIVE_TEXT, false),
            "application/pdf",
            &config,
        )
        .await
        .expect("explicit selected-page OCR should succeed");
    let entries = internal
        .metadata
        .additional
        .get(crate::ocr_metadata_keys::OCR_PAGE_SEGMENTATION_MODES_METADATA_KEY)
        .and_then(serde_json::Value::as_array);

    assert!(entries.is_none_or(|entries| entries.iter().all(|entry| entry["psm"] != serde_json::json!(6))));
}

/// xberg#1696's false-positive control: a Type0/Identity-H font that DOES carry a
/// `/ToUnicode` CMap resolves `MappingProvenance::ToUnicode`, never `Fallback`, so
/// `apply_flagged_pages` (issue #1667's fix) must not route it to OCR --
/// the fix targets fonts with no usable mapping tier at all, not every Type0 font.
/// Reported alongside #1667's own test since both extract the same fixture shape through
/// the real `run.rs`/`font_dict.rs` provenance path, differing only in `/ToUnicode`
/// presence.
#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr"))]
async fn test_auto_strategy_keeps_native_text_when_page_carries_tounicode_map() {
    use crate::core::config::{OcrConfig, PageConfig};

    const OCR_TEXT: &str = "mock ocr text that must never appear in a clean extraction";
    let plugins = mock_ocr_set("pdf-1696-tounicode-false-positive", OCR_TEXT);

    // > 64 non-whitespace chars (`OcrQualityThresholds::min_total_non_whitespace`'s
    // default): a shorter fixture never reaches the fabricated-ratio check at all,
    // which would make the mutation-testing control below pass for the wrong reason. ~keep
    const NATIVE_TEXT: &str = "genuinely mapped native text read from the ToUnicode character map identity range covering printable ascii glyphs correctly";

    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: "pdf-1696-tounicode-false-positive".to_string(),
            language: vec!["eng".to_string()],
            ..Default::default()
        }),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let internal = PdfExtractor::new()
        .extract_content(&identity_h_mapping_pdf(NATIVE_TEXT, true), "application/pdf", &config)
        .await
        .expect("ToUnicode-mapped PDF extraction should succeed");
    let derived =
        crate::extraction::derive::derive_extraction_result(internal, false, crate::core::config::OutputFormat::Plain);

    assert!(
        derived.content.contains(NATIVE_TEXT),
        "genuinely mapped native text must survive to the final content: {:?}",
        derived.content
    );
    assert!(
        !derived.content.contains(OCR_TEXT),
        "a page with a real ToUnicode mapping must not be routed to OCR: {:?}",
        derived.content
    );
    assert_eq!(
        derived.extraction_method,
        Some(ExtractionMethod::Native),
        "Auto strategy must keep extraction_method: native for a genuinely mapped page"
    );

    let fabricated_text_pages = derived.metadata.format.as_ref().and_then(|format| match format {
        crate::types::FormatMetadata::Pdf(pdf) => pdf.fabricated_text_pages.clone(),
        _ => None,
    });
    assert_eq!(
        fabricated_text_pages,
        Some(Vec::new()),
        "a page whose mapping resolves via ToUnicode must not be listed as fabricated"
    );
}

#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr"))]
async fn test_pdf_force_ocr_without_ocr_config() {
    use crate::core::config::ExtractionConfig;

    let extractor = PdfExtractor::new();

    let config = ExtractionConfig {
        ocr_mode: crate::OcrMode::Force,
        ocr: None,
        ..Default::default()
    };

    let pdf_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test_documents/pdf/multi_page.pdf");
    if let Ok(content) = std::fs::read(pdf_path) {
        let result = extractor.extract_content(&content, "application/pdf", &config).await;

        if let Err(e) = result {
            assert!(
                !e.to_string().contains("OCR config required for force_ocr"),
                "Should not require manual OCR config when force_ocr is true"
            );
        }
    }
}

/// Verifies that per-page OCR text segments correctly override native page
/// content in each `PageContent` entry (#928).
#[cfg(all(feature = "pdf", feature = "ocr"))]
#[tokio::test]
async fn test_ocr_page_texts_override_native_page_content() {
    use crate::core::config::OcrConfig;
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::ExtractedDocument;
    use std::sync::Arc;

    struct PerPageMockBackend;

    #[async_trait::async_trait]
    impl OcrBackend for PerPageMockBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, data: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            let width = image::load_from_memory(data)
                .expect("mock input must be an image")
                .width();
            let target_dpi = if width == 1 { 150 } else { 300 };
            Ok(ExtractedDocument {
                content: format!("ocr-page-{width}"),
                metadata: crate::types::Metadata {
                    image_preprocessing: Some(crate::types::ImagePreprocessingMetadata {
                        original_dimensions: (100, 200).into(),
                        original_dpi: (72.0, 72.0).into(),
                        target_dpi,
                        scale_factor: 1.0,
                        auto_adjusted: false,
                        final_dpi: target_dpi,
                        new_dimensions: None,
                        resample_method: "LANCZOS3".to_string(),
                        dimension_clamped: false,
                        calculated_dpi: None,
                        skipped_resize: true,
                        resize_error: None,
                    }),
                    ..Default::default()
                },
                ..Default::default()
            })
        }
        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                document_processing: false,
                ..Default::default()
            }
        }
    }

    impl Plugin for PerPageMockBackend {
        fn name(&self) -> &str {
            "per-page-ocr-mock-928"
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(PerPageMockBackend)]);

    use image::ImageEncoder as _;
    let make_png = |width| {
        let img = image::DynamicImage::new_rgb8(width, 1);
        let rgb = img.to_rgb8();
        let (w, h) = rgb.dimensions();
        let mut buf = std::io::Cursor::new(Vec::new());
        image::codecs::png::PngEncoder::new(&mut buf)
            .write_image(&rgb, w, h, image::ColorType::Rgb8.into())
            .unwrap();
        image::load_from_memory(&buf.into_inner()).unwrap()
    };
    let images = vec![make_png(1), make_png(2)];

    let config = crate::core::config::ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: "per-page-ocr-mock-928".to_string(),
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let result = super::ocr::extract_with_ocr(
        None,
        Some(&images),
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        None,
    )
    .await;

    let (_text, _conf, _tables, _elems, _doc, _llm, page_texts, _rasters, _formulas, preprocessing, _) =
        result.expect("extract_with_ocr should succeed");

    assert_eq!(page_texts.len(), 2, "expected one entry per page");
    assert!(page_texts[0].starts_with("ocr-page-"), "page 0 should have OCR text");
    assert!(page_texts[1].starts_with("ocr-page-"), "page 1 should have OCR text");
    assert_ne!(page_texts[0], page_texts[1], "each page should get unique OCR text");
    let mut target_dpis = preprocessing
        .into_iter()
        .map(|(page, metadata)| (page, metadata.target_dpi))
        .collect::<Vec<_>>();
    target_dpis.sort_unstable();
    assert_eq!(target_dpis, vec![(1, 150), (2, 300)]);
}

/// Verifies that when a VLM returns a single string for a multi-page PDF,
/// the guard clears stale native text on secondary pages (#928).
#[cfg(feature = "ocr")]
#[test]
fn test_vlm_single_string_guard_clears_secondary_pages() {
    use crate::types::PageContent;

    let vlm_text = "whole-doc VLM summary".to_string();
    let pts = vec![vlm_text.clone()];

    let mut pages: Vec<PageContent> = (1u32..=3u32)
        .map(|n| PageContent {
            page_number: n,
            content: format!("native page {n}"),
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

    replace_pages_with_ocr_page_texts(&mut pages, &pts, None, false);

    assert_eq!(pages[0].content, vlm_text, "page 1 should carry the VLM text");
    assert!(pages[1].content.is_empty(), "page 2 must be cleared by VLM guard");
    assert!(pages[2].content.is_empty(), "page 3 must be cleared by VLM guard");
    assert_eq!(
        pages[0].is_blank,
        Some(false),
        "page 1 has VLM content so must not be blank"
    );
    assert_eq!(pages[1].is_blank, Some(true), "page 2 was cleared so must be blank");
    assert_eq!(pages[2].is_blank, Some(true), "page 3 was cleared so must be blank");
}

#[cfg(feature = "ocr")]
fn text_layer_page(page_number: u32, content: &str) -> crate::types::PageContent {
    crate::types::PageContent {
        page_number,
        content: content.to_string(),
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
    }
}

#[cfg(feature = "ocr")]
#[test]
fn ocr_text_replaces_the_text_layer_and_keeps_it_only_when_asked() {
    let mut kept = text_layer_page(1, "Ref KX-204");
    replace_page_content_with_ocr_text(&mut kept, "Ref KX-2O4", true);
    assert_eq!(kept.content, "Ref KX-2O4");
    assert_eq!(kept.native_content.as_deref(), Some("Ref KX-204"));
    assert_eq!(kept.is_blank, Some(false));

    let mut dropped = text_layer_page(1, "Ref KX-204");
    replace_page_content_with_ocr_text(&mut dropped, "Ref KX-2O4", false);
    assert_eq!(dropped.content, "Ref KX-2O4");
    assert_eq!(dropped.native_content, None);
}

#[cfg(feature = "ocr")]
#[test]
fn ocr_text_equal_to_the_text_layer_is_not_stored_twice() {
    let mut same = text_layer_page(1, "Ref KX-204");
    replace_page_content_with_ocr_text(&mut same, "Ref KX-204", true);
    assert_eq!(same.content, "Ref KX-204");
    assert_eq!(same.native_content, None);

    let mut different = text_layer_page(1, "Ref KX-204");
    replace_page_content_with_ocr_text(&mut different, "Ref KX-204 ", true);
    assert_eq!(different.native_content.as_deref(), Some("Ref KX-204"));
}

#[cfg(feature = "ocr")]
#[test]
fn a_blank_text_layer_is_not_kept() {
    for blank in ["", " \n\t "] {
        let mut page = text_layer_page(1, blank);
        replace_page_content_with_ocr_text(&mut page, "scanned words", true);
        assert_eq!(page.content, "scanned words");
        assert_eq!(page.native_content, None, "text layer {blank:?}");
    }

    let mut one_character = text_layer_page(1, "7");
    replace_page_content_with_ocr_text(&mut one_character, "scanned words", true);
    assert_eq!(one_character.native_content.as_deref(), Some("7"));
}

#[cfg(feature = "ocr")]
#[test]
fn pages_cleared_by_a_single_ocr_text_keep_their_text_layer() {
    let pts = vec!["whole document text".to_string()];
    let mut pages: Vec<_> = (1u32..=3u32)
        .map(|n| text_layer_page(n, &format!("native page {n}")))
        .collect();

    replace_pages_with_ocr_page_texts(&mut pages, &pts, None, true);

    assert_eq!(pages[0].content, "whole document text");
    assert_eq!(pages[0].native_content.as_deref(), Some("native page 1"));
    for (page, native) in pages
        .iter()
        .zip(["native page 1", "native page 2", "native page 3"])
        .skip(1)
    {
        assert!(page.content.is_empty(), "page {} must be cleared", page.page_number);
        assert_eq!(page.is_blank, Some(true));
        assert_eq!(page.native_content.as_deref(), Some(native));
    }

    let mut not_kept: Vec<_> = (1u32..=2u32)
        .map(|n| text_layer_page(n, &format!("native page {n}")))
        .collect();
    replace_pages_with_ocr_page_texts(&mut not_kept, &pts, None, false);
    assert!(not_kept[1].content.is_empty());
    assert_eq!(not_kept[1].native_content, None);
}

/// GH#3013: on the whole-document route a read the noise gate discarded arrives as an empty
/// string, and writing it into the page replaced the page's native text with nothing. A
/// discarded read replaces nothing: the page keeps its native text, `native_content` stays unset
/// because the page was not replaced, and only accepted reads are reported (#2939).
#[cfg(feature = "ocr")]
#[test]
fn a_discarded_ocr_read_keeps_the_pages_native_text() {
    let pts = vec!["accepted page one read".to_string(), String::new()];

    let mut kept: Vec<_> = (1u32..=2u32)
        .map(|n| text_layer_page(n, &format!("native page {n}")))
        .collect();
    let restored = ["accepted page one read", "native page 2"].map(str::to_string);
    let marks = replace_pages_with_ocr_page_texts(&mut kept, &pts, Some(&restored), true);
    assert_eq!(marks, vec![1], "only the accepted read is reported");
    assert_eq!(
        kept[0].content, "accepted page one read",
        "the accepted read replaces the text layer"
    );
    assert_eq!(kept[0].native_content.as_deref(), Some("native page 1"));
    assert_eq!(
        kept[1].content, "native page 2",
        "a discarded read leaves the page's native text in place"
    );
    assert_eq!(
        kept[1].native_content, None,
        "a page that was not replaced records no native text, even under keep_native_content"
    );
    assert_eq!(
        kept[1].is_blank,
        Some(false),
        "the restored native text decides the page's blankness"
    );

    let mut dropped: Vec<_> = (1u32..=2u32)
        .map(|n| text_layer_page(n, &format!("native page {n}")))
        .collect();
    replace_pages_with_ocr_page_texts(&mut dropped, &pts, Some(&restored), false);
    assert_eq!(
        dropped[1].content, "native page 2",
        "the restore does not depend on keep_native_content"
    );
    assert_eq!(dropped[1].native_content, None);
}

/// A single OCR text is the text of the whole document and is written to the first page, so the
/// later pages are cleared -- but an empty single text read nothing, so no page is written and
/// every page keeps its native text (GH#3013).
#[cfg(feature = "ocr")]
#[test]
fn an_empty_whole_document_ocr_read_replaces_no_page() {
    let pts = vec![String::new()];
    let mut pages: Vec<_> = (1u32..=3u32)
        .map(|n| text_layer_page(n, &format!("native page {n}")))
        .collect();

    let restored = ["native page 1", "native page 2", "native page 3"].map(str::to_string);
    let marks = replace_pages_with_ocr_page_texts(&mut pages, &pts, Some(&restored), true);

    assert!(marks.is_empty(), "an empty read is not accepted");
    assert_eq!(
        pages[0].native_content, None,
        "page 1's discarded read did not replace it, so no native text is recorded"
    );
    assert_eq!(
        pages[0].is_blank,
        Some(false),
        "the restored native text decides the page's blankness"
    );
    for (page, native) in pages.iter().zip(["native page 1", "native page 2", "native page 3"]) {
        assert_eq!(page.content, native, "page {} keeps its native text", page.page_number);
    }
    for page in &pages {
        assert_eq!(page.native_content, None, "page {} was not replaced", page.page_number);
    }
}

/// GH#3013: the document agrees with the pages. A discarded read in the middle of the document
/// puts the page's native text back between its neighbours, in the text, the structured
/// document and the page texts the boundaries are computed from.
#[cfg(feature = "ocr")]
#[test]
fn a_discarded_read_in_the_middle_is_restored_into_the_document() {
    use crate::types::internal::{ElementKind, InternalDocument, InternalElement};

    let config = ExtractionConfig {
        pages: Some(crate::core::config::PageConfig {
            insert_page_markers: true,
            marker_format: "[read one, page {page_num}]".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let reads = vec!["read one".to_string(), String::new(), "read three".to_string()];
    let natives = vec!["native 1".into(), "native\u{fffd}2".into(), "native 3".into()];
    let mut text = "[read one, page 1]read one[read one, page 2][read one, page 3]read three".to_string();
    let mut document = InternalDocument::new("pdf");
    document.push_element(InternalElement::text(ElementKind::Paragraph, "read one", 0).with_page(1));
    document.push_element(InternalElement::text(ElementKind::Paragraph, "read three", 0).with_page(3));
    let mut document = Some(document);

    let (pages, lost_glyphs) = restore_discarded_page_reads(&mut text, &mut document, &reads, &natives, &config)
        .expect("the discarded page is restored");

    assert_eq!(
        text,
        "[read one, page 1]read one[read one, page 2]native 2[read one, page 3]read three"
    );
    assert_eq!(lost_glyphs, vec![(2, 1)]);
    assert_eq!(pages, vec!["read one", "native 2", "read three"]);
    let paragraphs: Vec<(&str, Option<u32>)> = document
        .as_ref()
        .expect("the document is kept")
        .elements
        .iter()
        .filter(|element| matches!(element.kind, ElementKind::Paragraph))
        .map(|element| (element.text.as_str(), element.page))
        .collect();
    assert_eq!(
        paragraphs,
        vec![("read one", Some(1)), ("native 2", Some(2)), ("read three", Some(3))]
    );
    assert!(
        !document.as_ref().is_some_and(|document| document
            .elements
            .iter()
            .any(|e| matches!(e.kind, ElementKind::OcrText { .. }))),
        "restored native text is not an OCR element"
    );
    let boundaries = ocr_page_body_spans(&text, &pages, &config).expect("the page texts are located");
    assert_eq!(boundaries[0].byte_start, "[read one, page 1]".len());
    for (boundary, page) in boundaries.iter().zip(&pages) {
        assert_eq!(&text[boundary.byte_start..boundary.byte_end], page.as_str());
    }
}

#[cfg(feature = "ocr")]
#[test]
fn ordered_ocr_spans_do_not_make_a_plugin_transcript_safe_to_rewrite() {
    let config = ExtractionConfig::default();
    let reads = vec!["accepted read".into(), String::new()];
    let natives = vec!["native one".into(), "native two".into()];
    let mut text = "accepted read\n\n\n".to_string();

    assert!(boundaries_for_ocr_output(ExtractionMethod::Ocr, &text, None, None, Some(&reads), &config).is_some());
    assert!(restore_discarded_page_reads(&mut text, &mut None, &reads, &natives, &config).is_none());
    assert_eq!(text, "accepted read\n\n\n");
}

/// GH#3013: a single blank read stands for the whole document and discards every page, so the
/// document is the native text of all pages; a read that kept every page restores nothing.
#[cfg(feature = "ocr")]
#[test]
fn a_blank_whole_document_read_restores_every_page_and_complete_reads_restore_none() {
    let natives: Vec<String> = (1..=3).map(|n| format!("native {n}")).collect();

    let config = ExtractionConfig::default();
    let mut text = String::new();
    let mut document = None;
    let (pages, lost_glyphs) =
        restore_discarded_page_reads(&mut text, &mut document, &[String::new()], &natives, &config)
            .expect("a blank whole-document read discards every page");
    assert_eq!(text, "native 1\n\nnative 2\n\nnative 3");
    assert_eq!(pages, natives);
    assert!(lost_glyphs.is_empty());

    let reads: Vec<String> = (1..=3).map(|n| format!("read {n}")).collect();
    let mut text = "read 1\n\nread 2\n\nread 3".to_string();
    assert_eq!(
        restore_discarded_page_reads(&mut text, &mut None, &reads, &natives, &config),
        None
    );
    assert_eq!(text, "read 1\n\nread 2\n\nread 3", "an accepted read is never replaced");
}

#[cfg(feature = "ocr")]
#[test]
fn ordered_ocr_page_spans_should_return_none_for_all_empty_bodies() {
    let pages = [String::new(), String::new()];
    assert!(ordered_ocr_page_spans("\n\n", &pages).is_none());
}

#[cfg(feature = "ocr")]
#[test]
fn discarded_page_restore_should_return_none_when_native_page_count_differs() {
    let reads = ["accepted".to_string(), String::new()];
    let natives = ["native one", "native two", "native three"].map(str::to_string);
    let mut text = "accepted\n\n".to_string();

    assert_eq!(
        restore_discarded_page_reads(&mut text, &mut None, &reads, &natives, &ExtractionConfig::default()),
        None
    );
    assert_eq!(text, "accepted\n\n");
}

#[cfg(feature = "ocr")]
#[test]
fn discarded_page_restore_should_keep_two_newlines_between_pages() {
    let reads = ["accepted", "", "third"].map(str::to_string);
    let natives = ["native one", "restored", "native three"].map(str::to_string);
    let mut text = "accepted\n\n\n\nthird".to_string();

    assert_eq!(
        restore_discarded_page_reads(&mut text, &mut None, &reads, &natives, &ExtractionConfig::default()),
        Some((["accepted", "restored", "third"].map(str::to_string).to_vec(), vec![]))
    );
    assert_eq!(text, "accepted\n\nrestored\n\nthird");
}

#[cfg(feature = "ocr")]
#[test]
fn ocr_page_marks_should_include_only_pages_with_a_nonblank_read() {
    for (reads, expected) in [
        (&["whole document"][..], vec![1]),
        (&["", "second page"][..], vec![2]),
        (&["first page", " \t", "third page"][..], vec![1, 3]),
    ] {
        let mut pages = [1, 2, 3].map(|number| text_layer_page(number, "native text"));
        let reads: Vec<_> = reads.iter().map(|read| (*read).to_string()).collect();
        assert_eq!(
            replace_pages_with_ocr_page_texts(&mut pages, &reads, None, false),
            expected
        );
    }
}

/// Regression for #1095: when OCR texts are written into existing PageContent entries,
/// is_blank must be recalculated from the new content, not left stale from native extraction.
///
/// Simulates scanned PDF pages (all blank natively) receiving OCR content.
#[cfg(feature = "ocr")]
#[test]
fn test_ocr_page_texts_update_is_blank_on_existing_pages() {
    use crate::types::PageContent;

    let pts = vec!["page one content".to_string(), "page two content".to_string()];

    let mut pages: Vec<PageContent> = (1u32..=2u32)
        .map(|n| PageContent {
            page_number: n,
            content: String::new(),
            tables: Vec::new(),
            image_indices: Vec::new(),
            image_preprocessing: None,
            hierarchy: None,
            is_blank: Some(true),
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

    replace_pages_with_ocr_page_texts(&mut pages, &pts, None, false);

    assert_eq!(
        pages[0].is_blank,
        Some(false),
        "page with OCR content must not be blank"
    );
    assert_eq!(
        pages[1].is_blank,
        Some(false),
        "page with OCR content must not be blank"
    );
}

/// Regression for #1095: pages built from OCR texts when no native pages exist
/// must have is_blank derived from the OCR content, not left as None.
#[cfg(feature = "ocr")]
#[test]
fn test_ocr_scratch_pages_is_blank_set_from_content() {
    use crate::extraction::blank_detection::is_page_text_blank;
    use crate::types::PageContent;

    let pts = vec!["substantial ocr content".to_string(), String::new()];

    let page_contents: Vec<PageContent> = pts
        .into_iter()
        .enumerate()
        .map(|(i, text)| {
            let content = crate::pdf::text::fix_pdf_control_chars(&text).into_owned();
            let is_blank = Some(is_page_text_blank(&content));
            PageContent {
                page_number: (i + 1) as u32,
                content,
                tables: Vec::new(),
                image_indices: vec![],
                image_preprocessing: None,
                hierarchy: None,
                is_blank,
                layout_regions: Vec::new(),
                speaker_notes: None,
                section_name: None,
                sheet_name: None,
                ocr_confidence: None,
                native_content: None,
                geometry: None,
                viewports: Vec::new(),
            }
        })
        .collect();

    assert_eq!(
        page_contents[0].is_blank,
        Some(false),
        "page with content must not be blank"
    );
    assert_eq!(
        page_contents[1].is_blank,
        Some(true),
        "page with empty content must be blank"
    );
}

/// Integration regression for #1095: force_ocr on a scanned (non-searchable) PDF with
/// extract_pages=true must produce pages where is_blank reflects OCR content, not stale
/// native-extraction state.
#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr"))]
async fn test_force_ocr_sets_is_blank_from_ocr_content() {
    use crate::core::config::{OcrConfig, PageConfig};

    let plugins = mock_ocr_set("is-blank-fix-1095", "extracted ocr text content here");
    let extractor = PdfExtractor::new();
    let config = ExtractionConfig {
        ocr_mode: crate::OcrMode::Force,
        ocr: Some(OcrConfig {
            backend: "is-blank-fix-1095".to_string(),
            language: vec!["eng".to_string()],
            ..Default::default()
        }),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let pdf_path = pdf_test_document("non_searchable.pdf");
    let content = std::fs::read(&pdf_path).unwrap_or_else(|e| panic!("non_searchable.pdf must be readable: {e}"));
    let result = extractor
        .extract_content(&content, "application/pdf", &config)
        .await
        .expect("extraction should succeed");
    let result =
        crate::extraction::derive::derive_extraction_result(result, false, crate::core::config::OutputFormat::Plain);

    let pages = result.pages.expect("pages must be present when extract_pages=true");
    assert!(!pages.is_empty(), "must have at least one page");
    for page in &pages {
        assert_eq!(
            page.is_blank,
            Some(false),
            "page {} has OCR content, is_blank must be Some(false) (issue #1095)",
            page.page_number
        );
    }
}

/// Regression for #1293: `metadata.pages.pages[].is_blank` must agree with the
/// top-level `pages[].is_blank` for OCR'd pages. Previously `PageInfo.is_blank`
/// was computed once from native content in `build_page_structure` and never
/// refreshed after OCR text overwrote `PageContent`, so a scanned page with no
/// native text but real OCR text reported `is_blank=true` in metadata while the
/// top-level page reported `is_blank=false`.
#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr"))]
async fn test_metadata_page_info_is_blank_matches_page_content_after_ocr() {
    use crate::core::config::{OcrConfig, PageConfig};

    let plugins = mock_ocr_set("is-blank-metadata-fix-1293", "extracted ocr text content here");
    let extractor = PdfExtractor::new();
    let config = ExtractionConfig {
        ocr_mode: crate::OcrMode::Force,
        ocr: Some(OcrConfig {
            backend: "is-blank-metadata-fix-1293".to_string(),
            language: vec!["eng".to_string()],
            ..Default::default()
        }),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let pdf_path = pdf_test_document("non_searchable.pdf");
    let content = std::fs::read(&pdf_path).unwrap_or_else(|e| panic!("non_searchable.pdf must be readable: {e}"));
    let result = extractor
        .extract_content(&content, "application/pdf", &config)
        .await
        .expect("extraction should succeed");
    let result =
        crate::extraction::derive::derive_extraction_result(result, false, crate::core::config::OutputFormat::Plain);

    let pages = result
        .pages
        .clone()
        .expect("pages must be present when extract_pages=true");
    let metadata_pages = result
        .metadata
        .pages
        .as_ref()
        .and_then(|structure| structure.pages.as_ref())
        .expect("metadata.pages.pages must be present when extract_pages=true");

    assert!(!pages.is_empty(), "must have at least one page");
    assert_eq!(
        pages.len(),
        metadata_pages.len(),
        "page counts must match between the two sources"
    );

    for page in &pages {
        let info = metadata_pages
            .iter()
            .find(|p| p.number == page.page_number)
            .unwrap_or_else(|| panic!("metadata.pages.pages missing entry for page {}", page.page_number));
        assert_eq!(
            info.is_blank, page.is_blank,
            "page {}: metadata.pages.pages[].is_blank ({:?}) must match top-level pages[].is_blank ({:?}) (issue #1293)",
            page.page_number, info.is_blank, page.is_blank
        );
        assert_eq!(
            info.is_blank,
            Some(false),
            "page {} has OCR content, metadata is_blank must be Some(false) (issue #1293)",
            page.page_number
        );
    }
}

/// ocr_inline_images=true on a text-only PDF (no embedded images) must succeed
/// and return an empty images list, not panic or error.
#[tokio::test]
// `ocr_inline_images` is rejected by config validation unless an OCR BACKEND is
// compiled in, so the `pdf`-only feature leg cannot run this test -- gating it on
// `pdf` alone left that leg permanently red for a reason unrelated to PDF.
// `ocr`, not `ocr-pipeline`: `ocr = ["ocr-pipeline", ...]`, so the pipeline can be
// enabled with no backend registered, which fails one step later instead. ~keep
#[cfg(all(feature = "pdf", feature = "ocr"))]
async fn test_pdf_ocr_inline_images_no_images_in_document() {
    use crate::core::config::ExtractionConfig;
    use crate::core::config::pdf::PdfConfig;

    let extractor = PdfExtractor::new();

    let pdf_path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test_documents/pdf/code_and_formula.pdf");

    if !pdf_path.exists() {
        panic!("missing test fixture: {pdf_path:?}");
    }

    let content = std::fs::read(pdf_path).expect("Failed to read PDF");

    let config = ExtractionConfig {
        pdf_options: Some(PdfConfig {
            ocr_inline_images: true,
            ..Default::default()
        }),
        ..Default::default()
    };

    let result = extractor
        .extract_content(&content, "application/pdf", &config)
        .await
        .expect("Extraction should succeed even when there are no images to OCR");

    for img in &result.images {
        assert!(img.ocr_result.is_none(), "text-only PDF should produce no OCR results");
    }
}

/// ocr_inline_images=true with config.ocr=None must use TesseractConfig::default()
/// and not panic.
#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr"))]
async fn test_pdf_ocr_inline_images_no_ocr_config() {
    use crate::core::config::ExtractionConfig;
    use crate::core::config::pdf::PdfConfig;

    let extractor = PdfExtractor::new();

    let pdf_path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test_documents/pdf/embedded_images_tables.pdf");

    assert!(
        pdf_path.exists(),
        "missing test fixture: {pdf_path:?} — add embedded_images_tables.pdf to test_documents/pdf/"
    );

    let content = std::fs::read(pdf_path).expect("Failed to read PDF");

    let config = ExtractionConfig {
        ocr: None,
        pdf_options: Some(PdfConfig {
            ocr_inline_images: true,
            ..Default::default()
        }),
        ..Default::default()
    };

    let _result = extractor
        .extract_content(&content, "application/pdf", &config)
        .await
        .expect("Extraction with ocr=None and ocr_inline_images=true must not panic");
}

/// Regression for issue #917: a mixed document with good aggregate text but a
/// scanned page must still reach OCR. Before the fix, `has_substantive_doc=true`
/// alone suppressed OCR even when `decision.fallback=true`.
///
/// Tests `evaluate_ocr_skip_gate` directly — the function that the production
/// path delegates to — so that reverting `&& !decision_fallback` breaks this test.
#[cfg(feature = "ocr")]
#[test]
fn test_ocr_gate_runs_ocr_when_substantive_doc_but_fallback_needed() {
    let thresholds = OcrQualityThresholds::default();

    let outcome = ocr::evaluate_ocr_skip_gate(true, 500, 0.9, &mk_decision(true, true, vec![]), &thresholds);
    assert_eq!(
        outcome,
        ocr::OcrGateOutcome::RunFallback,
        "substantive doc must not suppress OCR when per-page fallback is needed (issue #917)"
    );
}

/// Counterpart: when no per-page fallback is needed, a substantive doc correctly
/// skips OCR. Ensures the fix doesn't over-correct and always run OCR.
#[cfg(feature = "ocr")]
#[test]
fn test_ocr_gate_skips_when_substantive_doc_and_no_fallback() {
    let thresholds = OcrQualityThresholds::default();

    let outcome = ocr::evaluate_ocr_skip_gate(true, 500, 0.9, &mk_decision(false, false, vec![]), &thresholds);
    assert_eq!(
        outcome,
        ocr::OcrGateOutcome::SkipSubstantive,
        "OCR should be skipped when doc is substantive and no per-page fallback is needed"
    );
}

/// Regression for #987: image placeholders must appear in Markdown output when
/// `force_ocr` is used and `config.images.inject_placeholders = true`.
///
/// Uses a mock OCR backend so the test is independent of tessdata availability.
/// Image elements are appended after text on the OCR path; positional interleaving
/// is a known follow-up (tracked separately).
#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr"))]
async fn test_inject_placeholders_present_on_force_ocr_path() {
    use crate::core::config::{ImageExtractionConfig, OcrConfig, OutputFormat};

    let plugins = mock_ocr_set("inject-placeholder-ocr", "mock page text");
    let extractor = PdfExtractor::new();

    let pdf_path = pdf_test_document("embedded_images_tables.pdf");
    assert!(
        pdf_path.exists(),
        "missing test fixture: {pdf_path:?} — add embedded_images_tables.pdf to test_documents/pdf/"
    );
    let content = std::fs::read(&pdf_path).expect("failed to read embedded_images_tables.pdf");

    let config = crate::core::config::ExtractionConfig {
        output_format: OutputFormat::Markdown,
        ocr_mode: crate::OcrMode::Force,
        ocr: Some(OcrConfig {
            backend: "inject-placeholder-ocr".to_string(),
            language: vec!["eng".to_string()],
            ..Default::default()
        }),
        images: Some(ImageExtractionConfig {
            extract_images: true,
            inject_placeholders: true,
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let result = extractor
        .extract_content(&content, "application/pdf", &config)
        .await
        .expect("force_ocr extraction with images should succeed");

    let result = crate::extraction::derive::derive_extraction_result(result, true, OutputFormat::Markdown);

    if result.images.as_ref().is_some_and(|imgs| !imgs.is_empty()) {
        assert!(
            result.formatted_content.as_deref().unwrap_or("").contains("![") || result.content.contains("!["),
            "Markdown must contain image placeholders on the force_ocr path when inject_placeholders=true"
        );
    }
}

/// Verifies that `inject_placeholders` defaults to false when only
/// `pdf_options.extract_images` is set and `config.images` is absent,
/// so callers who never touched `config.images` do not get unexpected placeholders.
#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr"))]
async fn test_inject_placeholders_absent_when_only_pdf_options_set() {
    use crate::core::config::{OcrConfig, OutputFormat, pdf::PdfConfig};

    let plugins = mock_ocr_set("inject-placeholder-absent-ocr", "mock page text");
    let extractor = PdfExtractor::new();

    let pdf_path = pdf_test_document("embedded_images_tables.pdf");
    assert!(
        pdf_path.exists(),
        "missing test fixture: {pdf_path:?} — add embedded_images_tables.pdf to test_documents/pdf/"
    );
    let content = std::fs::read(&pdf_path).expect("failed to read embedded_images_tables.pdf");

    let config = crate::core::config::ExtractionConfig {
        output_format: OutputFormat::Markdown,
        ocr_mode: crate::OcrMode::Force,
        ocr: Some(OcrConfig {
            backend: "inject-placeholder-absent-ocr".to_string(),
            language: vec!["eng".to_string()],
            ..Default::default()
        }),
        pdf_options: Some(PdfConfig {
            extract_images: true,
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let result = extractor
        .extract_content(&content, "application/pdf", &config)
        .await
        .expect("force_ocr extraction with pdf_options should succeed");

    let result = crate::extraction::derive::derive_extraction_result(result, true, OutputFormat::Markdown);

    let markdown = result.formatted_content.as_deref().unwrap_or(&result.content);
    assert!(
        !markdown.contains("!["),
        "Markdown must NOT contain image placeholders when config.images is absent (inject_placeholders defaults to false)"
    );
}

/// GH#1668 end to end: `include_document_structure` alone, with `output_format`
/// left at its `Plain` default and no hierarchy config, must trigger the
/// structured native pass. Before the fix, this config silently took the flat
/// path (`flat_pdf_document`, paragraph-only elements), so the structure tree
/// this flag asks for came back holding nothing but `paragraph` nodes even
/// though `embedded_images_tables.pdf` has a native table `counts.tables`
/// reports correctly either way.
#[tokio::test]
#[cfg(feature = "pdf")]
async fn test_include_document_structure_alone_triggers_the_structured_path() {
    use crate::core::config::OutputFormat;

    let extractor = PdfExtractor::new();
    let pdf_path = pdf_test_document("embedded_images_tables.pdf");
    assert!(
        pdf_path.exists(),
        "missing test fixture: {pdf_path:?} — add embedded_images_tables.pdf to test_documents/pdf/"
    );
    let content = std::fs::read(&pdf_path).expect("failed to read embedded_images_tables.pdf");

    let config = crate::core::config::ExtractionConfig {
        include_document_structure: true,
        ..Default::default()
    };

    let result = extractor
        .extract_content(&content, "application/pdf", &config)
        .await
        .expect("native extraction with include_document_structure should succeed");

    let result = crate::extraction::derive::derive_extraction_result(result, true, OutputFormat::Plain);

    let structure = result
        .document
        .as_ref()
        .expect("include_document_structure=true must populate the document field");
    assert!(
        structure.node_types.iter().any(|kind| kind != "paragraph"),
        "structure must hold a non-paragraph node kind on a document with a native table; got {:?}",
        structure.node_types
    );
}

/// GH#1668 review follow-up: `test_include_document_structure_alone_triggers_the_structured_path`
/// only asserts `node_types`, never `content`, so it cannot catch a change that keeps the
/// structure tree correct while reverting the plain-text rendering the changelog also
/// promises. `mod.rs`'s `select_pdf_document` Mixed-branch merge already gates a similar
/// merge on `output_format != Plain` (see the comment there); a later change of that shape
/// applied to the native path would silently revert this fix without failing the existing
/// test. This test pins the plain-text side directly: with `include_document_structure` set,
/// `Plain` output must still come from the structured document, so each table row renders as
/// its own line (`render_table_plain` is `row.join(" ")` per row); the flag left off renders the
/// rows the same way.
#[tokio::test]
#[cfg(feature = "pdf")]
async fn plain_output_with_document_structure_renders_each_table_row_on_its_own_line() {
    use crate::core::config::OutputFormat;

    let extractor = PdfExtractor::new();
    let pdf_path = pdf_test_document("embedded_images_tables.pdf");
    assert!(
        pdf_path.exists(),
        "missing test fixture: {pdf_path:?} — add embedded_images_tables.pdf to test_documents/pdf/"
    );
    let content = std::fs::read(&pdf_path).expect("failed to read embedded_images_tables.pdf");

    let flat_config = crate::core::config::ExtractionConfig {
        include_document_structure: false,
        ..Default::default()
    };
    let flat_result = extractor
        .extract_content(&content, "application/pdf", &flat_config)
        .await
        .expect("native extraction without include_document_structure should succeed");
    let flat_result = crate::extraction::derive::derive_extraction_result(flat_result, false, OutputFormat::Plain);

    let structured_config = crate::core::config::ExtractionConfig {
        include_document_structure: true,
        ..Default::default()
    };
    let structured_result = extractor
        .extract_content(&content, "application/pdf", &structured_config)
        .await
        .expect("native extraction with include_document_structure should succeed");
    let structured_result =
        crate::extraction::derive::derive_extraction_result(structured_result, true, OutputFormat::Plain);

    assert_eq!(
        flat_result.tables.len(),
        1,
        "fixture must carry exactly one native table with include_document_structure off"
    );
    assert_eq!(
        structured_result.tables.len(),
        1,
        "fixture must carry exactly one native table with include_document_structure on"
    );

    let table = &structured_result.tables[0];
    for row in &table.cells {
        let rendered_row = row.join(" ");
        assert!(
            structured_result.content.lines().any(|line| line == rendered_row),
            "expected table row {rendered_row:?} to render as its own line in the structured Plain content; got {:?}",
            structured_result.content
        );
    }

    for row in &table.cells {
        let rendered_row = row.join(" ");
        assert!(
            flat_result.content.lines().any(|line| line == rendered_row),
            "expected table row {rendered_row:?} to render as its own line without the document structure too; got {:?}",
            flat_result.content
        );
    }
}

/// Regression for #1355: when `force_ocr` renders a page blank (as xberg_native_pdf does
/// for a page whose only visible content is an image XObject it silently failed to
/// decode) but the page actually carries image XObjects, OCR must be retried on the
/// embedded image bytes and the recovery must be surfaced as a `ProcessingWarning`.
///
/// The mock backend returns an empty string for its first invocation (standing in
/// for the blank whole-page render) and real text for every subsequent call. Because
/// `embedded_images_tables.pdf` has exactly one page, the whole-page OCR call is
/// always the first call the backend receives, so the fallback calls that follow in
/// the same per-page loop deterministically observe call index >= 1.
#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr"))]
async fn test_force_ocr_image_xobject_fallback_recovers_blank_page_and_warns() {
    use crate::core::config::OcrConfig;
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::ExtractedDocument;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const BACKEND_NAME: &str = "blank-then-image-fallback-mock-1355";

    struct BlankThenImageMockBackend {
        call_count: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl OcrBackend for BlankThenImageMockBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _lang: &str) -> bool {
            true
        }
        async fn process_image(&self, _image_bytes: &[u8], _config: &OcrConfig) -> crate::Result<ExtractedDocument> {
            let call_index = self.call_count.fetch_add(1, Ordering::SeqCst);
            let content = if call_index == 0 {
                String::new()
            } else {
                "IMG_TEXT".to_string()
            };
            Ok(ExtractedDocument {
                content,
                ..Default::default()
            })
        }
        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                document_processing: false,
                ..Default::default()
            }
        }
    }

    impl Plugin for BlankThenImageMockBackend {
        fn name(&self) -> &str {
            BACKEND_NAME
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(BlankThenImageMockBackend {
        call_count: AtomicUsize::new(0),
    })]);

    let extractor = PdfExtractor::new();
    let pdf_path = pdf_test_document("embedded_images_tables.pdf");
    assert!(
        pdf_path.exists(),
        "missing test fixture: {pdf_path:?} — add embedded_images_tables.pdf to test_documents/pdf/"
    );
    let content = std::fs::read(&pdf_path).expect("failed to read embedded_images_tables.pdf");

    let config = crate::core::config::ExtractionConfig {
        ocr_mode: crate::OcrMode::Force,
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            language: vec!["eng".to_string()],
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let result = extractor
        .extract_content(&content, "application/pdf", &config)
        .await
        .expect("force_ocr extraction should succeed");
    let result =
        crate::extraction::derive::derive_extraction_result(result, false, crate::core::config::OutputFormat::Plain);

    assert!(
        !crate::extraction::blank_detection::is_page_text_blank(&result.content),
        "page content must be recovered from the embedded-image OCR fallback, not left blank; got {:?}",
        result.content
    );
    assert!(
        result.content.contains("IMG_TEXT"),
        "recovered content must come from the per-image fallback OCR call; got {:?}",
        result.content
    );
    assert!(
        result
            .processing_warnings
            .iter()
            .any(|w| w.source == "ocr" && w.message.contains("image XObject")),
        "expected a ProcessingWarning with source 'ocr' mentioning 'image XObject'; got: {:?}",
        result.processing_warnings
    );
}

/// False-positive guard for #1355: when the whole-page OCR result is not blank, the
/// image-XObject fallback must never fire, even on a page that has real embedded
/// images (`embedded_images_tables.pdf`) — no fallback warning, and page text
/// unchanged from whatever the (mock) OCR backend returned.
#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr"))]
async fn test_force_ocr_image_xobject_fallback_does_not_fire_on_non_blank_page() {
    use crate::core::config::OcrConfig;

    const BACKEND_NAME: &str = "non-blank-no-fallback-mock-1355";
    const SENTINEL: &str = "genuine OCR text, not blank";

    let plugins = mock_ocr_set(BACKEND_NAME, SENTINEL);

    let extractor = PdfExtractor::new();
    let pdf_path = pdf_test_document("embedded_images_tables.pdf");
    let content = std::fs::read(&pdf_path).expect("failed to read embedded_images_tables.pdf");

    let config = crate::core::config::ExtractionConfig {
        ocr_mode: crate::OcrMode::Force,
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            language: vec!["eng".to_string()],
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let result = extractor
        .extract_content(&content, "application/pdf", &config)
        .await
        .expect("force_ocr extraction should succeed");
    let result =
        crate::extraction::derive::derive_extraction_result(result, false, crate::core::config::OutputFormat::Plain);

    // The fixture also carries real tables that get merged into the final content
    // independently of OCR (unrelated to this fix), so assert the OCR-produced text
    // is present unchanged rather than an exact match on the whole document body.
    assert!(
        result.content.starts_with(SENTINEL),
        "non-blank OCR output must pass through unchanged when the fallback never fires; got {:?}",
        result.content
    );
    assert!(
        !result.content.contains("IMG_TEXT"),
        "the image fallback must never run when the whole-page OCR result was not blank; got {:?}",
        result.content
    );
    assert!(
        !result
            .processing_warnings
            .iter()
            .any(|w| w.message.contains("image XObject")),
        "no image-fallback warning must be added when the whole-page OCR result was not blank; got: {:?}",
        result.processing_warnings
    );
}

/// Fallback must win over the non-text skip even with a pre-rendered document. ~keep
/// Otherwise scanned ToC-like pages are suppressed. ~keep
#[cfg(feature = "ocr")]
#[test]
fn test_ocr_gate_fallback_overrides_non_textual_skip() {
    let thresholds = OcrQualityThresholds::default();

    let outcome = ocr::evaluate_ocr_skip_gate(true, 500, 0.1, &mk_decision(true, false, vec![]), &thresholds);
    assert_eq!(
        outcome,
        ocr::OcrGateOutcome::RunFallback,
        "fallback must route to OCR rather than being suppressed as non-text"
    );

    let control = ocr::evaluate_ocr_skip_gate(true, 500, 0.1, &mk_decision(false, false, vec![]), &thresholds);
    assert_eq!(
        control,
        ocr::OcrGateOutcome::SkipNonText,
        "genuinely non-textual content without a fallback decision must still skip OCR"
    );
}

/// Hybrid PDF: per-page check fires on specific pages while the whole-document
/// quality check passes. Gate must route to RunFallbackOnPages, not RunFallback.
#[cfg(feature = "ocr")]
#[test]
fn test_ocr_gate_targets_specific_pages_on_hybrid_pdf() {
    let thresholds = OcrQualityThresholds::default();

    let outcome = ocr::evaluate_ocr_skip_gate(false, 500, 0.9, &mk_decision(true, false, vec![3, 7]), &thresholds);
    assert_eq!(
        outcome,
        ocr::OcrGateOutcome::RunFallbackOnPages(vec![3, 7]),
        "hybrid PDF with specific failing pages must route to targeted OCR"
    );
}

/// Whole-document failure with no per-page list → full document OCR (existing behaviour).
#[cfg(feature = "ocr")]
#[test]
fn test_ocr_gate_full_document_when_whole_doc_failure() {
    let thresholds = OcrQualityThresholds::default();
    let outcome = ocr::evaluate_ocr_skip_gate(false, 500, 0.9, &mk_decision(true, true, vec![]), &thresholds);
    assert_eq!(outcome, ocr::OcrGateOutcome::RunFallback);
}

/// Edge case: whole-doc failure is true AND per-page list is populated.
/// Whole-doc failure dominates (the document is fundamentally bad).
#[cfg(feature = "ocr")]
#[test]
fn test_ocr_gate_whole_doc_failure_dominates_per_page_list() {
    let thresholds = OcrQualityThresholds::default();
    let outcome = ocr::evaluate_ocr_skip_gate(false, 500, 0.9, &mk_decision(true, true, vec![1, 2, 3]), &thresholds);
    assert_eq!(
        outcome,
        ocr::OcrGateOutcome::RunFallback,
        "whole-doc failure must trigger full OCR even when per-page list is populated"
    );
}

/// evaluate_per_page_ocr must collect ALL failing pages, not short-circuit on the first.
/// This is the core regression the original implementation had.
#[cfg(feature = "ocr")]
#[test]
fn test_evaluate_per_page_ocr_collects_all_failing_pages() {
    use crate::types::PageBoundary;

    let good = "This page has plenty of meaningful searchable text content for extraction.";
    let bad = " . ; ";
    let text = format!("{}{}{}{}", good, bad, good, bad);
    let boundaries = vec![
        PageBoundary {
            byte_start: 0,
            byte_end: good.len(),
            page_number: 1,
        },
        PageBoundary {
            byte_start: good.len(),
            byte_end: good.len() + bad.len(),
            page_number: 2,
        },
        PageBoundary {
            byte_start: good.len() + bad.len(),
            byte_end: 2 * good.len() + bad.len(),
            page_number: 3,
        },
        PageBoundary {
            byte_start: 2 * good.len() + bad.len(),
            byte_end: text.len(),
            page_number: 4,
        },
    ];

    let decision = ocr::evaluate_per_page_ocr(&text, Some(&boundaries), Some(4), &OcrQualityThresholds::default());
    assert!(decision.fallback);
    assert_eq!(
        decision.failing_pages,
        vec![2, 4],
        "all failing pages must be collected, not just the first"
    );
    assert!(
        !decision.whole_doc_failure,
        "whole-doc check should pass when half the document has good text"
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_per_page_ocr_keeps_good_page_when_document_average_fails() {
    use crate::types::PageBoundary;

    let good = "Native words remain searchable with the page table.";
    let mut boundaries = vec![PageBoundary {
        byte_start: 0,
        byte_end: good.len(),
        page_number: 1,
    }];
    boundaries.extend((2..=10).map(|page_number| PageBoundary {
        byte_start: good.len(),
        byte_end: good.len(),
        page_number,
    }));

    let decision = ocr::evaluate_per_page_ocr(good, Some(&boundaries), Some(10), &OcrQualityThresholds::default());

    assert_eq!(decision.failing_pages, (2..=10).collect::<Vec<_>>());
    assert!(!decision.whole_doc_failure);
    assert_eq!(
        ocr::evaluate_ocr_skip_gate(false, good.len(), 0.1, &decision, &OcrQualityThresholds::default()),
        ocr::OcrGateOutcome::RunFallbackOnPages((2..=10).collect())
    );
}

/// When every page fails the per-page quality check, the gate must route to
/// RunFallback (ExtractionMethod::Ocr), not RunFallbackOnPages (ExtractionMethod::Mixed).
/// A document where every page needs OCR is not a mixed document.
#[cfg(feature = "ocr")]
#[test]
fn test_all_pages_failing_routes_to_run_fallback_not_mixed() {
    use crate::types::PageBoundary;

    let bad = " . ; ";
    let text = format!("{}{}", bad, bad);
    let boundaries = vec![
        PageBoundary {
            byte_start: 0,
            byte_end: bad.len(),
            page_number: 1,
        },
        PageBoundary {
            byte_start: bad.len(),
            byte_end: text.len(),
            page_number: 2,
        },
    ];

    let decision = ocr::evaluate_per_page_ocr(&text, Some(&boundaries), Some(2), &OcrQualityThresholds::default());
    assert!(decision.fallback);
    assert_eq!(decision.failing_pages, vec![1, 2]);
    assert!(
        decision.whole_doc_failure,
        "all pages failing must set whole_doc_failure so gate routes to RunFallback"
    );

    let outcome = ocr::evaluate_ocr_skip_gate(false, text.len(), 0.1, &decision, &OcrQualityThresholds::default());
    assert_eq!(
        outcome,
        ocr::OcrGateOutcome::RunFallback,
        "all-pages-failing must produce RunFallback (Ocr), not RunFallbackOnPages (Mixed)"
    );
}

/// Mock backend that records the OcrConfig it receives so tests can assert
/// that fields like output_format are forwarded correctly.
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
struct ConfigCapturingBackend {
    name: &'static str,
    sentinel: &'static str,
    received_config: std::sync::Arc<std::sync::Mutex<Option<crate::core::config::OcrConfig>>>,
}

#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
impl crate::plugins::Plugin for ConfigCapturingBackend {
    fn name(&self) -> &str {
        self.name
    }
    fn version(&self) -> String {
        "0.0.0".to_string()
    }
    fn initialize(&self) -> crate::Result<()> {
        Ok(())
    }
    fn shutdown(&self) -> crate::Result<()> {
        Ok(())
    }
}

#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[async_trait::async_trait]
impl crate::plugins::OcrBackend for ConfigCapturingBackend {
    fn backend_type(&self) -> crate::plugins::OcrBackendType {
        crate::plugins::OcrBackendType::Custom
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    async fn process_image(
        &self,
        _image_bytes: &[u8],
        config: &crate::core::config::OcrConfig,
    ) -> crate::Result<crate::types::ExtractedDocument> {
        *self.received_config.lock().unwrap() = Some(config.clone());
        Ok(crate::types::ExtractedDocument {
            content: self.sentinel.to_string(),
            mime_type: std::borrow::Cow::Borrowed("text/plain"),
            ocr_elements: Some(vec![crate::types::OcrElement {
                text: "backend element".to_string(),
                page_number: 1,
                ..Default::default()
            }]),
            ..Default::default()
        })
    }
}

#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[tokio::test]
async fn a_pdf_read_is_not_leveled_by_the_shared_preprocessing_block() {
    use crate::core::config::{OcrConfig, PdfConfig};
    use std::sync::{Arc, Mutex};

    const BACKEND_NAME: &str = "mock-pdf-page-frame";
    let received_config = Arc::new(Mutex::new(None));
    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(ConfigCapturingBackend {
        name: BACKEND_NAME,
        sentinel: "page frame read",
        received_config: Arc::clone(&received_config),
    })]);
    let content = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/repros/label-scan-over-image-budget/label-scan.pdf"
    ));
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            tesseract_config: Some(crate::types::TesseractConfig::default()),
            preprocessing: Some(crate::types::ImagePreprocessingConfig::default()),
            ..Default::default()
        }),
        ocr_embedded_images: Some(false),
        ocr_near_empty_fallback: Some(false),
        use_cache: false,
        pdf_options: Some(PdfConfig {
            extract_tables: false,
            ocr_inline_images: true,
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    PdfExtractor::new()
        .extract_content(content, "application/pdf", &config)
        .await
        .expect("PDF extraction must succeed");

    let received = received_config.lock().unwrap().take().expect("the backend was called");
    assert!(received.call_context.page_frame_fixed);
    assert!(!crate::core::config::ocr::deskew_request::requested(&received));
}

#[cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]
#[tokio::test]
async fn a_pdf_embedded_picture_read_is_not_leveled_by_the_shared_preprocessing_block() {
    use crate::core::config::OcrConfig;
    use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
    use std::sync::{Arc, Mutex};

    const BACKEND_NAME: &str = "mock-pdf-picture-page-frame";
    let received_config = Arc::new(Mutex::new(None));
    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(ConfigCapturingBackend {
        name: BACKEND_NAME,
        sentinel: "picture read",
        received_config: Arc::clone(&received_config),
    })]);

    let mut png = Vec::new();
    image::RgbImage::from_pixel(100, 100, image::Rgb([255, 255, 255]))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let mut doc = InternalDocument::new("pdf");
    let image_index = doc.push_image(crate::types::ExtractedImage {
        data: bytes::Bytes::from(png),
        format: std::borrow::Cow::Borrowed("png"),
        width: Some(100),
        height: Some(100),
        ..Default::default()
    });
    doc.push_element(InternalElement::text(ElementKind::Image { image_index }, "", 0));
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            tesseract_config: Some(crate::types::TesseractConfig::default()),
            preprocessing: Some(crate::types::ImagePreprocessingConfig::default()),
            ..Default::default()
        }),
        ocr_embedded_images: Some(true),
        use_cache: false,
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    crate::core::pipeline::run_pipeline(doc, &config)
        .await
        .expect("the pipeline must succeed");

    let received = received_config.lock().unwrap().take().expect("the backend was called");
    assert!(received.call_context.page_frame_fixed);
    assert!(!crate::core::config::ocr::deskew_request::requested(&received));
}

#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[tokio::test]
async fn test_ocr_inline_images_respects_global_disable() {
    use crate::core::config::{OcrConfig, PdfConfig};
    use std::sync::{Arc, Mutex};

    const BACKEND_NAME: &str = "mock-inline-ocr-global-disable";
    const SENTINEL: &str = "inline image OCR ran";
    let received_config = Arc::new(Mutex::new(None));
    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(ConfigCapturingBackend {
        name: BACKEND_NAME,
        sentinel: SENTINEL,
        received_config: Arc::clone(&received_config),
    })]);
    let content = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/repros/label-scan-over-image-budget/label-scan.pdf"
    ));
    let extractor = PdfExtractor::new();

    for (disable_ocr, ocr_enabled) in [(true, true), (false, false), (false, true)] {
        let expect_ocr = !disable_ocr && ocr_enabled;
        for extract_images in [false, true] {
            let config = ExtractionConfig {
                ocr_mode: if disable_ocr {
                    crate::OcrMode::Disabled
                } else {
                    crate::OcrMode::Auto
                },
                ocr: Some(OcrConfig {
                    backend: BACKEND_NAME.to_string(),
                    enabled: ocr_enabled,
                    ..Default::default()
                }),
                ocr_embedded_images: Some(false),
                ocr_near_empty_fallback: Some(false),
                use_cache: false,
                pdf_options: Some(PdfConfig {
                    extract_images,
                    extract_tables: false,
                    ocr_inline_images: true,
                    ..Default::default()
                }),
                ..Default::default()
            }
            .with_plugin_set(plugins.clone());
            let result = extractor
                .extract_content(content, "application/pdf", &config)
                .await
                .expect("PDF extraction must succeed");

            assert_eq!(received_config.lock().unwrap().take().is_some(), expect_ocr);
            if extract_images || expect_ocr {
                assert!(!result.images.is_empty(), "fixture must yield an embedded image");
                for image in &result.images {
                    assert!(!image.data.is_empty(), "the extracted image must contain data");
                    assert_eq!(
                        image.ocr_result.as_ref().map(|result| result.content.as_str()),
                        expect_ocr.then_some(SENTINEL)
                    );
                }
            } else {
                assert!(result.images.is_empty(), "OCR-only images must not be loaded");
            }
        }
    }
}

/// Regression for #1088: ocr_inline_images must call the backend named in
/// OcrConfig.backend, not always Tesseract via OcrProcessor.
///
/// Uses the existing mock_ocr_set helper. The sentinel string
/// appearing in img.ocr_result.content proves which backend ran — no separate
/// AtomicBool needed.
///
/// Fixture note: with_images.pdf is used here (not embedded_images_tables.pdf)
/// because xberg_native_pdf reliably extracts its single raster XObject.
#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr"))]
async fn test_ocr_inline_images_uses_configured_backend() {
    const BACKEND_NAME: &str = "mock-inline-ocr-routing-1088";
    const SENTINEL: &str = "__inline_ocr_sentinel_1088__";
    let plugins = mock_ocr_set(BACKEND_NAME, SENTINEL);

    let pdf_path = pdf_test_document("with_images.pdf");
    assert!(pdf_path.exists(), "missing test fixture: {pdf_path:?}");
    let content = std::fs::read(&pdf_path).expect("read fixture");

    let config = crate::core::config::ExtractionConfig {
        ocr: Some(crate::core::config::OcrConfig {
            backend: BACKEND_NAME.to_string(),
            ..Default::default()
        }),
        pdf_options: Some(crate::core::config::pdf::PdfConfig {
            ocr_inline_images: true,
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let result = PdfExtractor::new()
        .extract_content(&content, "application/pdf", &config)
        .await
        .expect("extraction must not fail");

    assert!(
        !result.images.is_empty(),
        "with_images.pdf must yield at least one embedded image; \
             fixture may need replacing if xberg_native_pdf no longer extracts from it"
    );

    let images_with_ocr: Vec<_> = result.images.iter().filter(|img| img.ocr_result.is_some()).collect();

    assert!(
        !images_with_ocr.is_empty(),
        "at least one image must have an ocr_result when ocr_inline_images=true"
    );

    for img in &images_with_ocr {
        let nested = img.ocr_result.as_ref().unwrap();
        let content = nested.content.as_str();
        assert!(
            content.contains(SENTINEL),
            "ocr_result content '{content}' does not contain sentinel — \
                 backend routing is still going through hardcoded Tesseract"
        );
        assert!(
            nested.ocr_elements.is_none(),
            "a custom inline-image backend must not bypass the caller's absent element policy"
        );
    }
}

#[cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]
#[tokio::test]
async fn inline_image_ocr_backend_cancellation_stops_pdf_extraction() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const BACKEND_NAME: &str = "pdf-inline-image-ocr-cancel";

    #[derive(Default)]
    struct CancelInlineImage(AtomicUsize);

    impl crate::plugins::Plugin for CancelInlineImage {
        fn name(&self) -> &str {
            BACKEND_NAME
        }
    }

    #[async_trait::async_trait]
    impl crate::plugins::OcrBackend for CancelInlineImage {
        fn backend_type(&self) -> crate::plugins::OcrBackendType {
            crate::plugins::OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(
            &self,
            _: &[u8],
            _: &crate::core::config::OcrConfig,
        ) -> crate::Result<crate::types::ExtractedDocument> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(crate::XbergError::Cancelled)
        }
    }

    let backend = Arc::new(CancelInlineImage::default());
    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([backend.clone()]);
    let config = ExtractionConfig {
        use_cache: false,
        // With no requested OCR pages, only the inline-image route can call the backend. ~keep
        ocr_mode: crate::OcrMode::ForcePages { pages: Vec::new() },
        ocr: Some(crate::core::config::OcrConfig {
            backend: BACKEND_NAME.to_string(),
            ..Default::default()
        }),
        pdf_options: Some(crate::core::config::pdf::PdfConfig {
            extract_images: true,
            ocr_inline_images: true,
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let result = PdfExtractor::new()
        .extract_content(SCANNED_HELLO_PDF, "application/pdf", &config)
        .await;
    assert_eq!(
        backend.0.load(Ordering::SeqCst),
        1,
        "the embedded image must reach OCR exactly once"
    );
    assert!(
        matches!(result, Err(crate::XbergError::Cancelled)),
        "inline-image backend cancellation must survive the warning fallback: {result:?}"
    );
}

/// Verifies that the extraction-level output_format is forwarded to the backend
/// via OcrConfig.output_format. This mirrors the standalone image extractor
/// (image.rs) and allows backends that produce format-aware output (e.g. Markdown
/// table rendering) to behave correctly for inline PDF images.
#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr"))]
async fn test_ocr_inline_images_forwards_output_format() {
    use std::sync::{Arc, Mutex};
    const BACKEND_NAME: &str = "mock-inline-ocr-format-1088";
    const SENTINEL: &str = "__format_sentinel_1088__";

    let received_config = Arc::new(Mutex::new(None));
    let backend = Arc::new(ConfigCapturingBackend {
        name: BACKEND_NAME,
        sentinel: SENTINEL,
        received_config: Arc::clone(&received_config),
    });
    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([backend]);

    let pdf_path = pdf_test_document("with_images.pdf");
    assert!(pdf_path.exists(), "missing test fixture: {pdf_path:?}");
    let content = std::fs::read(&pdf_path).expect("read fixture");

    let config = crate::core::config::ExtractionConfig {
        output_format: crate::core::config::OutputFormat::Markdown,
        ocr: Some(crate::core::config::OcrConfig {
            backend: BACKEND_NAME.to_string(),
            ..Default::default()
        }),
        pdf_options: Some(crate::core::config::pdf::PdfConfig {
            ocr_inline_images: true,
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let result = PdfExtractor::new()
        .extract_content(&content, "application/pdf", &config)
        .await
        .expect("extraction must not fail");

    if result.images.is_empty() {
        panic!("with_images.pdf must yield images; fixture may need replacing");
    }

    let captured = received_config.lock().unwrap();
    let captured_config = captured
        .as_ref()
        .expect("backend was never called — no images were processed");
    assert_eq!(
        captured_config.output_format,
        Some(crate::core::config::OutputFormat::Markdown),
        "output_format was not forwarded to the inline-image OCR backend"
    );
}

/// When ocr_inline_images is false the mock backend must NOT be called even
/// though it is registered as the configured backend.
#[tokio::test]
#[cfg(all(feature = "pdf", feature = "ocr"))]
async fn test_ocr_inline_images_disabled_does_not_call_backend() {
    const BACKEND_NAME: &str = "mock-inline-ocr-disabled-1088";
    let plugins = mock_ocr_set(BACKEND_NAME, "should-never-appear");

    let pdf_path = pdf_test_document("with_images.pdf");
    assert!(pdf_path.exists(), "missing test fixture: {pdf_path:?}");
    let content = std::fs::read(&pdf_path).expect("read fixture");

    let config = crate::core::config::ExtractionConfig {
        ocr: Some(crate::core::config::OcrConfig {
            backend: BACKEND_NAME.to_string(),
            ..Default::default()
        }),
        pdf_options: Some(crate::core::config::pdf::PdfConfig {
            ocr_inline_images: false,
            extract_images: true,
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let result = PdfExtractor::new()
        .extract_content(&content, "application/pdf", &config)
        .await
        .expect("extraction must not fail");

    assert!(
        !result.images.is_empty(),
        "with_images.pdf must yield images; fixture may need replacing"
    );
    for img in &result.images {
        assert!(
            img.ocr_result.is_none(),
            "img {} on page {:?} has ocr_result even though ocr_inline_images=false",
            img.image_index,
            img.page_number,
        );
    }
}

/// Tests form field extraction from a PDF.
/// Uses an existing test PDF rather than creating one programmatically.
/// This is a simple smoke test to verify that form field extraction works
/// and doesn't panic or crash the extraction pipeline.
/// Path to the vendored fillable-form fixture (AcroForm with text, button,
/// and choice fields).
#[cfg(feature = "pdf")]
fn form_test_document() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test_documents/vendored/pdfium-render/form-test.pdf")
}

/// End-to-end: a real AcroForm PDF yields populated, correctly-typed
/// `form_fields` on the extractor's `InternalDocument` carrier.
#[tokio::test]
#[cfg(feature = "pdf")]
async fn test_form_field_extraction_enabled() {
    let content = std::fs::read(form_test_document()).expect("read form-test.pdf fixture");

    let config = crate::core::config::ExtractionConfig {
        pdf_options: Some(crate::core::config::pdf::PdfConfig {
            extract_form_fields: true,
            ..Default::default()
        }),
        ..Default::default()
    };

    let internal_doc = PdfExtractor::new()
        .extract_content(&content, "application/pdf", &config)
        .await
        .expect("extraction must not fail");

    assert!(
        !internal_doc.form_fields.is_empty(),
        "AcroForm PDF must yield form fields, got none"
    );
    assert!(
        internal_doc.form_fields.iter().all(|f| !f.full_name.is_empty()),
        "every extracted field must have a full_name"
    );
    assert!(
        internal_doc
            .form_fields
            .iter()
            .any(|f| f.field_type == crate::types::FormFieldType::Text),
        "fixture has text fields; at least one must map to FormFieldType::Text"
    );
}

/// With `extract_form_fields = false`, the same AcroForm PDF yields no fields.
#[tokio::test]
#[cfg(feature = "pdf")]
async fn test_form_field_extraction_disabled() {
    let content = std::fs::read(form_test_document()).expect("read form-test.pdf fixture");

    let config = crate::core::config::ExtractionConfig {
        pdf_options: Some(crate::core::config::pdf::PdfConfig {
            extract_form_fields: false,
            ..Default::default()
        }),
        ..Default::default()
    };

    let internal_doc = PdfExtractor::new()
        .extract_content(&content, "application/pdf", &config)
        .await
        .expect("extraction must not fail");

    assert!(
        internal_doc.form_fields.is_empty(),
        "form fields must be empty when extract_form_fields is disabled"
    );
}

/// Tests that form fields are properly extracted and carried through the pipeline
/// using the InternalDocument.form_fields carrier (not metadata.additional).
/// This test manually constructs an InternalDocument with form_fields to verify
/// the carrier pattern works end-to-end, without relying on a complex PDF fixture.
#[test]
#[cfg(feature = "pdf")]
fn test_form_fields_carrier_via_internal_document() {
    let mut doc = InternalDocument::new("pdf");
    doc.mime_type = "application/pdf".to_string();

    doc.form_fields = vec![crate::types::PdfFormField {
        name: "full_name".to_string(),
        full_name: "form.full_name".to_string(),
        field_type: crate::types::FormFieldType::Text,
        value: Some("Ada Lovelace".to_string()),
        default_value: Some("Default Name".to_string()),
        flags: 0,
        page: None,
        bbox: None,
        max_length: None,
        tooltip: None,
    }];

    assert_eq!(doc.form_fields.len(), 1);
    let field = &doc.form_fields[0];
    assert_eq!(field.name, "full_name");
    assert_eq!(field.value, Some("Ada Lovelace".to_string()));
    assert_eq!(field.field_type, crate::types::FormFieldType::Text);

    assert!(
        doc.metadata.additional.get("_pdf_form_fields").is_none(),
        "metadata.additional should not contain _pdf_form_fields (leak check)"
    );

    let result =
        crate::extraction::derive::derive_extraction_result(doc, false, crate::core::config::OutputFormat::Plain);

    assert_eq!(result.form_fields.len(), 1);
    assert_eq!(result.form_fields[0].name, "full_name");
    assert_eq!(result.form_fields[0].value, Some("Ada Lovelace".to_string()));
}

/// Tests that with form_fields extraction disabled, the result contains no form fields.
#[test]
#[cfg(feature = "pdf")]
fn test_form_fields_disabled_no_leak() {
    let mut doc = InternalDocument::new("pdf");
    doc.mime_type = "application/pdf".to_string();

    assert!(doc.form_fields.is_empty());

    assert!(doc.metadata.additional.get("_pdf_form_fields").is_none());

    let result =
        crate::extraction::derive::derive_extraction_result(doc, false, crate::core::config::OutputFormat::Plain);

    assert!(result.form_fields.is_empty());
}

/// Two stroked boxes joined by a line that ends in a filled arrowhead, with a
/// label centred in each box. Mirrors the fixture in
/// `tests/diagram_dot_pdf.rs`, kept local so this unit test can inspect
/// `InternalDocument::diagrams` directly rather than through the renderer.
#[cfg(feature = "pdf")]
fn two_boxes_and_an_arrow_pdf() -> Vec<u8> {
    use lopdf::{Document, Object, Stream, dictionary};

    let content = b"1 w 0 0 0 RG
10 150 80 30 re S
10 20 80 30 re S
50 150 m 50 56 l S
46 56 m 54 56 l 50 50 l h f
BT /F1 12 Tf 30 160 Td (Alpha) Tj ET
BT /F1 12 Tf 30 30 Td (Beta) Tj ET
"
    .to_vec();

    let mut document = Document::with_version("1.5");
    let pages_id = document.new_object_id();
    let font_id = document.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let content_id = document.add_object(Stream::new(dictionary! {}, content));
    let page_id = document.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content_id,
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
        "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
    });
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
        }),
    );
    let catalog_id = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    document.trailer.set("Root", catalog_id);

    let mut bytes = Vec::new();
    document.save_to(&mut bytes).expect("fixture PDF must save");
    bytes
}

/// #579 defect: recovery ran on every PDF regardless of the requested
/// output format, so an ordinary document paid for a second full text
/// pass on any page that happened to look graph-shaped. `diagrams` is
/// internal, so this has to be a unit test here rather than in the
/// integration suite, which can only see the rendered `content` string —
/// and `content` looks identical whether recovery ran and was discarded
/// or never ran at all, so it cannot tell the two apart.
#[cfg(feature = "pdf")]
#[tokio::test]
async fn recovery_is_skipped_unless_dot_output_is_requested() {
    let bytes = two_boxes_and_an_arrow_pdf();
    let extractor = PdfExtractor::new();

    let plain_doc = extractor
        .extract_content(&bytes, "application/pdf", &ExtractionConfig::default())
        .await
        .expect("plain extraction must succeed");
    assert_eq!(
        plain_doc.diagrams.len(),
        0,
        "diagram recovery must not run for non-dot output"
    );

    let dot_config = ExtractionConfig {
        output_format: crate::core::config::OutputFormat::Custom("dot".to_string()),
        ..Default::default()
    };
    let dot_doc = extractor
        .extract_content(&bytes, "application/pdf", &dot_config)
        .await
        .expect("dot extraction must succeed");
    assert_eq!(dot_doc.diagrams.len(), 1, "diagram recovery must run for dot output");
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn should_attach_distinct_preprocessing_metadata_to_each_pdf_page() {
    fn preprocessing(target_dpi: i32, final_dpi: i32) -> crate::types::ImagePreprocessingMetadata {
        crate::types::ImagePreprocessingMetadata {
            original_dimensions: (100, 200).into(),
            original_dpi: (72.0, 72.0).into(),
            target_dpi,
            scale_factor: 1.0,
            auto_adjusted: false,
            final_dpi,
            new_dimensions: None,
            resample_method: "LANCZOS3".to_string(),
            dimension_clamped: false,
            calculated_dpi: None,
            skipped_resize: true,
            resize_error: None,
        }
    }

    let mut pages = Some(vec![
        crate::types::PageContent {
            page_number: 1,
            content: "first".to_string(),
            tables: Vec::new(),
            image_indices: Vec::new(),
            image_preprocessing: None,
            hierarchy: None,
            is_blank: Some(false),
            layout_regions: Vec::new(),
            speaker_notes: None,
            section_name: None,
            sheet_name: None,
            ocr_confidence: None,
            native_content: None,
            geometry: None,
            viewports: Vec::new(),
        },
        crate::types::PageContent {
            page_number: 2,
            content: "second".to_string(),
            tables: Vec::new(),
            image_indices: Vec::new(),
            image_preprocessing: None,
            hierarchy: None,
            is_blank: Some(false),
            layout_regions: Vec::new(),
            speaker_notes: None,
            section_name: None,
            sheet_name: None,
            ocr_confidence: None,
            native_content: None,
            geometry: None,
            viewports: Vec::new(),
        },
    ]);
    let by_page = ahash::AHashMap::from([(1, preprocessing(150, 150)), (2, preprocessing(300, 300))]);
    let root_metadata = super::attach_pdf_preprocessing_metadata(&mut pages, &by_page);

    let pages = pages.expect("PDF OCR pages must remain present");
    assert_eq!(
        pages[0]
            .image_preprocessing
            .as_ref()
            .map(|metadata| metadata.target_dpi),
        Some(150)
    );
    assert_eq!(
        pages[1]
            .image_preprocessing
            .as_ref()
            .map(|metadata| metadata.target_dpi),
        Some(300)
    );
    assert_eq!(
        root_metadata.as_ref().map(|metadata| metadata.target_dpi),
        Some(150),
        "the singular compatibility field must deterministically report the first preprocessed page"
    );
}

/// The native PDF stages run on the blocking pool, which inherits neither the caller's scoped
/// subscriber nor its span.
///
/// Runs in a child process. While the scoped subscriber below is the only live dispatcher,
/// tracing-core resolves a callsite's interest from the registering thread's default alone, so a
/// sibling test that first reaches `xberg.pdf.text_pass` (or calls `rebuild_interest_cache`) on
/// a subscriber-less thread caches it as `never` for the whole process.
#[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[test]
fn native_pdf_stage_spans_keep_the_callers_subscriber_and_span() {
    const CHILD_VARIABLE: &str = "XBERG_NATIVE_PDF_STAGE_SPANS_CHILD";
    let module = module_path!().strip_prefix("xberg::").expect("crate module prefix");
    let test_name = format!("{module}::native_pdf_stage_spans_keep_the_callers_subscriber_and_span");
    if std::env::var(CHILD_VARIABLE).as_deref() == Ok(test_name.as_str()) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime")
            .block_on(native_pdf_stage_spans_under_a_scoped_subscriber());
        return;
    }
    let output = std::process::Command::new(std::env::current_exe().expect("test executable"))
        .args(["--exact", &test_name, "--nocapture"])
        .env(CHILD_VARIABLE, &test_name)
        .output()
        .expect("isolated native PDF span test");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success()
            && stdout.contains("running 1 test")
            && stdout.lines().any(|line| line == format!("test {test_name} ... ok"))
            && stdout.contains("test result: ok. 1 passed; 0 failed; 0 ignored;"),
        "the child must run exactly this test and pass:\n{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr),
    );
}

#[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
async fn native_pdf_stage_spans_under_a_scoped_subscriber() {
    use std::sync::{Arc, Mutex};
    use tracing_subscriber::layer::SubscriberExt;

    type Recorded = Vec<(String, Vec<String>)>;

    #[derive(Clone, Default)]
    struct Ancestry(Arc<Mutex<Recorded>>);

    impl<S> tracing_subscriber::Layer<S> for Ancestry
    where
        S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
    {
        fn on_new_span(
            &self,
            attrs: &tracing::span::Attributes<'_>,
            id: &tracing::span::Id,
            ctx: tracing_subscriber::layer::Context<'_, S>,
        ) {
            let ancestors = ctx
                .span(id)
                .map(|span| {
                    span.scope()
                        .skip(1)
                        .map(|ancestor| ancestor.name().to_string())
                        .collect()
                })
                .unwrap_or_default();
            self.0
                .lock()
                .unwrap()
                .push((attrs.metadata().name().to_string(), ancestors));
        }
    }

    let capture = Ancestry::default();
    let _guard = tracing::subscriber::set_default(tracing_subscriber::registry().with(capture.clone()));
    let caller = tracing::info_span!("native_pdf_caller");
    let result = tracing::Instrument::instrument(
        PdfExtractor::new().extract_content(
            &build_two_page_text_pdf(),
            "application/pdf",
            &ExtractionConfig::default(),
        ),
        caller,
    )
    .await;
    result.expect("the native extraction succeeds");

    let recorded = capture.0.lock().unwrap();
    let text_pass: Vec<_> = recorded
        .iter()
        .filter(|(name, _)| name == "xberg.pdf.text_pass")
        .collect();
    assert!(
        !text_pass.is_empty(),
        "the text pass span reached the caller's subscriber"
    );
    assert!(
        text_pass
            .iter()
            .all(|(_, ancestors)| ancestors.iter().any(|name| name == "native_pdf_caller")),
        "every text pass span descends from the caller's span: {text_pass:?}"
    );
}

/// A minimal 2-page PDF carrying real text content, for tests that only need page
/// structure and must not depend on the `test_documents/` corpus (see `read_test_fixture`).
#[cfg(feature = "pdf")]
fn build_two_page_text_pdf() -> Vec<u8> {
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets: Vec<usize> = Vec::new();

    offsets.push(pdf.len());
    pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

    offsets.push(pdf.len());
    pdf.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>\nendobj\n");

    offsets.push(pdf.len());
    pdf.extend_from_slice(
        b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
              /Contents 5 0 R /Resources << /Font << /F1 7 0 R >> >> >>\nendobj\n",
    );

    offsets.push(pdf.len());
    pdf.extend_from_slice(
        b"4 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
              /Contents 6 0 R /Resources << /Font << /F1 7 0 R >> >> >>\nendobj\n",
    );

    let stream1 = "BT /F1 12 Tf 72 700 Td (Page one has real text content here.) Tj ET\n";
    offsets.push(pdf.len());
    pdf.extend_from_slice(
        format!(
            "5 0 obj\n<< /Length {} >>\nstream\n{}\nendstream\nendobj\n",
            stream1.len(),
            stream1
        )
        .as_bytes(),
    );

    let stream2 = "BT /F1 12 Tf 72 700 Td (Page two has different text content here.) Tj ET\n";
    offsets.push(pdf.len());
    pdf.extend_from_slice(
        format!(
            "6 0 obj\n<< /Length {} >>\nstream\n{}\nendstream\nendobj\n",
            stream2.len(),
            stream2
        )
        .as_bytes(),
    );

    offsets.push(pdf.len());
    pdf.extend_from_slice(
        b"7 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica \
              /Encoding /WinAnsiEncoding >>\nendobj\n",
    );

    let xref_pos = pdf.len();
    let total_objs = offsets.len() + 1;
    pdf.extend_from_slice(format!("xref\n0 {}\n", total_objs).as_bytes());
    pdf.extend_from_slice(b"0000000000 65535 f\r\n");
    for &off in &offsets {
        pdf.extend_from_slice(format!("{off:010} 00000 n\r\n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
            total_objs, xref_pos
        )
        .as_bytes(),
    );
    pdf
}

/// GH#1752: `metadata.pages` must be populated when `ocr_near_empty_fallback = Some(true)`
/// is set with no `ocr` block, at parity with what an `ocr` block alone already produced.
///
/// Before the fix, `page_structure_was_implicitly_tracked` in `extraction.rs` discarded the
/// page structure whenever `config.ocr` was `None`, regardless of the two settings GH#1752
/// gave the near-empty-fallback and scanned-page-quality-gate behaviours. Both configs here
/// set `pdf_options: None` and `pages: None` so `force_boundary_page_tracking` is `true`,
/// the only condition under which this site is reachable. Config X (an `ocr` block) is
/// checked first as a control -- asserting it is `Some` before checking config Y rules out a
/// fixture that simply never produces page structure at all, which would make the Y
/// assertion pass vacuously.
#[cfg(feature = "pdf")]
#[tokio::test]
async fn metadata_pages_populated_for_near_empty_fallback_without_ocr_block() {
    use crate::core::config::OcrConfig;

    let pdf = build_two_page_text_pdf();
    let extractor = PdfExtractor::new();

    let config_x = ExtractionConfig {
        ocr: Some(OcrConfig::default()),
        pdf_options: None,
        pages: None,
        ..ExtractionConfig::default()
    };
    let result_x = extractor
        .extract_content(&pdf, "application/pdf", &config_x)
        .await
        .expect("extraction with an `ocr` block must succeed");
    let result_x =
        crate::extraction::derive::derive_extraction_result(result_x, false, crate::core::config::OutputFormat::Plain);
    let pages_x = result_x
        .metadata
        .pages
        .as_ref()
        .expect("control: an `ocr` block alone must populate metadata.pages");

    let config_y = ExtractionConfig {
        ocr: None,
        ocr_near_empty_fallback: Some(true),
        pdf_options: None,
        pages: None,
        ..ExtractionConfig::default()
    };
    let result_y = extractor
        .extract_content(&pdf, "application/pdf", &config_y)
        .await
        .expect("extraction with ocr_near_empty_fallback must succeed");
    let result_y =
        crate::extraction::derive::derive_extraction_result(result_y, false, crate::core::config::OutputFormat::Plain);
    let pages_y = result_y.metadata.pages.as_ref().expect(
        "ocr_near_empty_fallback = Some(true) without an `ocr` block must also populate \
             metadata.pages (GH#1752)",
    );

    assert_eq!(
        pages_y.total_count, pages_x.total_count,
        "page counts must match between the two configurations"
    );
}

/// `scanned_math.pdf` plus a prose page the `auto` layout gate skips.
#[cfg(all(feature = "ocr", feature = "formula-recognition", feature = "layout-detection"))]
fn scanned_math_then_prose_pdf() -> Vec<u8> {
    use lopdf::{Document, Object, Stream, dictionary};

    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ocr/scanned_math.pdf");
    let bytes = std::fs::read(path).expect("read scanned_math.pdf fixture");
    let mut document = Document::load_mem(&bytes).expect("scanned_math.pdf must parse");
    let pages_id = document
        .catalog()
        .and_then(|catalog| catalog.get(b"Pages"))
        .and_then(Object::as_reference)
        .expect("fixture has a page tree");
    let font_id = document.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let mut content = String::from("BT /F1 10 Tf 72 720 Td 14 TL\n");
    for line in 0..45 {
        content.push_str(&format!(
            "(Line {line} of steady single column prose with enough characters to pass the floor.) Tj T*\n"
        ));
    }
    content.push_str("ET");
    let content_id = document.add_object(Stream::new(dictionary! {}, content.into_bytes()));
    let page_id = document.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
        "Contents" => content_id,
    });
    let pages = document
        .get_object_mut(pages_id)
        .and_then(Object::as_dict_mut)
        .expect("page tree root is a dictionary");
    pages
        .get_mut(b"Kids")
        .and_then(Object::as_array_mut)
        .expect("page tree root has kids")
        .push(page_id.into());
    pages.set("Count", 2);

    let mut out = Vec::new();
    document.save_to(&mut out).expect("fixture PDF must serialize");
    out
}

#[cfg(all(feature = "ocr", feature = "formula-recognition", feature = "layout-detection"))]
#[tokio::test]
#[serial]
#[ignore = "runs the RT-DETR layout and RapidLaTeXOCR models (~310 MB, downloaded on first use)"]
async fn auto_gate_skipping_a_page_keeps_formula_recognition_on_the_pages_it_ran() {
    let content = scanned_math_then_prose_pdf();
    let config = ExtractionConfig {
        use_layout_for_markdown: true,
        ocr_mode: crate::OcrMode::Disabled,
        layout: Some(crate::core::config::LayoutDetectionConfig {
            strategy: crate::core::config::layout::LayoutStrategy::Auto,
            formula_model: Some(crate::core::config::layout::FormulaModel::LatexOcr),
            ..Default::default()
        }),
        ..Default::default()
    };

    let doc = PdfExtractor::new()
        .extract_content(&content, "application/pdf", &config)
        .await
        .expect("extraction must not fail");

    assert!(
        doc.formulas.iter().any(|formula| formula.page == Some(1)),
        "the gate ran layout on page 1, so its formula regions must be recognised; got {:?}",
        doc.formulas.iter().map(|f| (f.page, &f.latex)).collect::<Vec<_>>()
    );
}

/// The native pass runs on a blocking worker, and a model that fails to load there must keep the
/// document out of the cache of the task that waits for it.
#[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[tokio::test]
async fn a_stage_failure_on_the_native_worker_reaches_the_calling_task() {
    use crate::core::extractor::cacheability;

    cacheability::scope(async {
        super::spawn_pdf_blocking(|| {
            cacheability::block_publication_after_untyped_stage_failure();
            Ok(())
        })
        .await
        .expect("the worker succeeds");
        assert!(!cacheability::can_publish_outer_result());
    })
    .await;
}

/// A panicking blocking task fails the call with the same `Other` error the Tokio blocking task
/// reports, instead of resuming the panic on the extracting task.
#[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[tokio::test]
async fn a_stage_panic_on_the_blocking_pdf_thread_returns_an_error() {
    let error = super::spawn_pdf_blocking_until_stopped(None, || -> Result<()> { panic!("worker exploded") })
        .await
        .expect_err("a panicking worker must fail the call");
    let message = error.to_string();
    assert!(matches!(&error, crate::XbergError::Other(_)), "got {error:?}");
    assert_eq!(message, "internal error in blocking task: worker exploded");
}

/// ~keep A mixed PDF whose native page and scanned page each hold a table, extracted with the layout
/// model and without the table model. The native pass and the OCR pass each raise the
/// `pdf_tables` warning, and the returned document must carry it once.
///
/// The layout model is real. The child process gets a private Hugging Face cache that holds the
/// layout model only and runs offline, so the table model fails to load on both passes. Set
/// `XBERG_SKIP_LIVE_HF=1` to skip the test where the layout model cannot be fetched.
#[cfg(all(feature = "pdf", feature = "ocr", feature = "layout-detection"))]
mod mixed_pdf_table_model_warning {
    use super::super::PdfExtractor;
    use crate::core::config::layout::LayoutDetectionConfig;
    use crate::core::config::{ExtractionConfig, OcrConfig};
    use crate::plugins::InternalDocumentExtractor;
    use lopdf::content::{Content, Operation};
    use lopdf::{Document, Object, Stream, dictionary};

    const CACHE_ROOT: &str = "XBERG_TABLE_MODEL_WARNING_TEST_HF_CACHE";
    const BACKEND_NAME: &str = "mixed-pdf-table-model-warning-test-backend";
    const ROWS: [[&str; 4]; 7] = [
        ["Region", "Q1 revenue", "Q2 revenue", "Change"],
        ["North", "12,400", "13,050", "+5.2%"],
        ["South", "9,870", "9,410", "-4.7%"],
        ["East", "15,230", "16,880", "+10.8%"],
        ["West", "11,005", "11,640", "+5.8%"],
        ["Central", "7,320", "7,515", "+2.7%"],
        ["Total", "55,825", "58,495", "+4.8%"],
    ];

    /// ~keep A ruled table of `ROWS` with a title above it, drawn as native text and lines.
    fn table_page_operations() -> Vec<Operation> {
        const LEFT: f32 = 72.0;
        const TOP: f32 = 640.0;
        const COLUMN_WIDTH: f32 = 117.0;
        const ROW_HEIGHT: f32 = 28.0;
        let width = COLUMN_WIDTH * ROWS[0].len() as f32;
        let height = ROW_HEIGHT * ROWS.len() as f32;
        let mut operations = vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec!["F1".into(), 16.into()]),
            Operation::new("Td", vec![LEFT.into(), (TOP + 30.0).into()]),
            Operation::new("Tj", vec![Object::string_literal("Quarterly revenue by region")]),
            Operation::new("ET", vec![]),
            Operation::new("w", vec![1.into()]),
        ];
        for row in 0..=ROWS.len() {
            let y = TOP - ROW_HEIGHT * row as f32;
            operations.push(Operation::new("m", vec![LEFT.into(), y.into()]));
            operations.push(Operation::new("l", vec![(LEFT + width).into(), y.into()]));
        }
        for column in 0..=ROWS[0].len() {
            let x = LEFT + COLUMN_WIDTH * column as f32;
            operations.push(Operation::new("m", vec![x.into(), TOP.into()]));
            operations.push(Operation::new("l", vec![x.into(), (TOP - height).into()]));
        }
        operations.push(Operation::new("S", vec![]));
        for (row_index, row) in ROWS.iter().enumerate() {
            for (column_index, cell) in row.iter().enumerate() {
                let x = LEFT + COLUMN_WIDTH * column_index as f32 + 8.0;
                let y = TOP - ROW_HEIGHT * row_index as f32 - 19.0;
                operations.push(Operation::new("BT", vec![]));
                operations.push(Operation::new("Tf", vec!["F1".into(), 11.into()]));
                operations.push(Operation::new("Td", vec![x.into(), y.into()]));
                operations.push(Operation::new("Tj", vec![Object::string_literal(*cell)]));
                operations.push(Operation::new("ET", vec![]));
            }
        }
        operations
    }

    fn add_scan(document: &mut Document, scan: &image::RgbImage) -> lopdf::ObjectId {
        document.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => scan.width() as i64,
                "Height" => scan.height() as i64,
                "ColorSpace" => "DeviceRGB",
                "BitsPerComponent" => 8,
            },
            scan.as_raw().clone(),
        ))
    }

    fn page_content(
        page: &Option<Vec<Operation>>,
        font_id: lopdf::ObjectId,
        scan_id: Option<lopdf::ObjectId>,
    ) -> (Vec<Operation>, lopdf::Dictionary) {
        match page {
            Some(operations) => (
                operations.clone(),
                dictionary! { "Font" => dictionary! { "F1" => font_id } },
            ),
            None => (
                vec![
                    Operation::new("q", vec![]),
                    Operation::new(
                        "cm",
                        vec![612.into(), 0.into(), 0.into(), 792.into(), 0.into(), 0.into()],
                    ),
                    Operation::new("Do", vec![Object::Name(b"Scan".to_vec())]),
                    Operation::new("Q", vec![]),
                ],
                dictionary! {
                    "XObject" => dictionary! { "Scan" => scan_id.expect("a scanned page needs a raster") }
                },
            ),
        }
    }

    /// ~keep A PDF of the given page contents. Each page is a US Letter page; `scan` is the raster a
    /// page without operations shows across its whole area.
    fn pdf(pages: &[Option<Vec<Operation>>], scan: Option<&image::RgbImage>) -> Vec<u8> {
        let mut document = Document::with_version("1.5");
        let pages_id = document.new_object_id();
        let font_id = document.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
        });
        let scan_id = scan.map(|scan| add_scan(&mut document, scan));
        let mut kids: Vec<Object> = Vec::new();
        for page in pages {
            let (operations, resources) = page_content(page, font_id, scan_id);
            let content_id = document.add_object(Stream::new(
                dictionary! {},
                Content { operations }.encode().expect("page content must encode"),
            ));
            let page_id = document.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => pages_id,
                "Contents" => content_id,
                "Resources" => resources,
                "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            });
            kids.push(page_id.into());
        }
        let count = kids.len() as i64;
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => count }),
        );
        let catalog_id = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        document.trailer.set("Root", catalog_id);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).expect("the PDF fixture must serialize");
        bytes
    }

    /// ~keep The number of `pdf_tables` warnings on the returned document, and all of its warnings.
    async fn table_model_warning_count(
        plugins: &std::sync::Arc<crate::plugins::set::PluginSet>,
        content: &[u8],
    ) -> (usize, Vec<crate::types::ProcessingWarning>) {
        let config = ExtractionConfig {
            ocr_mode: crate::OcrMode::ScannedPages { min_confidence: 0.7 },
            use_cache: false,
            ocr: Some(OcrConfig {
                backend: BACKEND_NAME.to_string(),
                ..Default::default()
            }),
            layout: Some(LayoutDetectionConfig::default()),
            use_layout_for_markdown: true,
            output_format: crate::core::config::OutputFormat::Markdown,
            ..Default::default()
        }
        .with_plugin_set(plugins.clone());
        let doc = PdfExtractor::new()
            .extract_content(content, "application/pdf", &config)
            .await
            .expect("the extraction must succeed");
        let count = doc
            .processing_warnings
            .iter()
            .filter(|warning| warning.source == "pdf_tables")
            .count();
        (count, doc.processing_warnings)
    }

    fn run_without_table_model(child: &str) {
        if std::env::var("XBERG_SKIP_LIVE_HF").ok().as_deref() == Some("1") {
            eprintln!("XBERG_SKIP_LIVE_HF=1, skipping");
            return;
        }
        // The model comes from the Xberg cache once `xberg cache warm` has run, else from the
        // Hugging Face cache. The child reads only a private Xberg cache that holds this one
        // model (`<XBERG_CACHE_DIR>/layout/rtdetr/model.onnx`, where `LayoutModelManager::new(None)`
        // looks first) and an empty offline Hugging Face cache, so no table model resolves.
        let layout_model = crate::layout::LayoutModelManager::new(None)
            .ensure_rtdetr_model()
            .expect("the layout model must be available");
        let cache = tempfile::TempDir::new().unwrap();
        let staged = cache.path().join("layout").join("rtdetr").join("model.onnx");
        std::fs::create_dir_all(staged.parent().expect("the staged model has a parent")).unwrap();
        std::fs::copy(&layout_model, &staged).expect("copy the layout model into the private cache");
        let hf_cache = cache.path().join("huggingface");
        std::fs::create_dir_all(&hf_cache).unwrap();

        crate::utils::test_support::run_child_test(child, CACHE_ROOT, cache.path(), |command| {
            command
                .env("XBERG_CACHE_DIR", cache.path())
                .env("HF_HUB_CACHE", &hf_cache)
                .env("HF_HUB_OFFLINE", "1")
                .env_remove("HUGGINGFACE_HUB_OFFLINE");
        });
    }

    #[test]
    fn mixed_pdf_without_the_table_model_returns_one_table_model_warning() {
        run_without_table_model(
            "extractors::pdf::tests::mixed_pdf_table_model_warning::mixed_pdf_without_the_table_model_child",
        );
    }

    #[test]
    fn force_ocr_pdf_without_the_table_model_returns_one_table_model_warning() {
        run_without_table_model(
            "extractors::pdf::tests::mixed_pdf_table_model_warning::force_ocr_pdf_without_the_table_model_child",
        );
    }

    #[test]
    fn image_without_the_table_model_returns_one_table_model_warning() {
        run_without_table_model(
            "extractors::pdf::tests::mixed_pdf_table_model_warning::image_without_the_table_model_child",
        );
    }

    #[tokio::test]
    #[ignore = "run in an isolated subprocess by the force-OCR warning parent"]
    async fn force_ocr_pdf_without_the_table_model_child() {
        if crate::utils::test_support::child_test_root(CACHE_ROOT).is_none() {
            return;
        }
        let plugins = super::mock_ocr_set(BACKEND_NAME, "Region Q1 revenue Q2 revenue Change");
        let config = ExtractionConfig {
            ocr_mode: crate::OcrMode::Force,
            use_cache: false,
            ocr: Some(OcrConfig {
                backend: BACKEND_NAME.to_string(),
                ..Default::default()
            }),
            layout: Some(LayoutDetectionConfig::default()),
            ..Default::default()
        }
        .with_plugin_set(plugins.clone());
        let content = pdf(&[Some(table_page_operations())], None);
        let (native_count, native_warnings) = table_model_warning_count(&plugins, &content).await;
        assert_eq!(
            native_count, 1,
            "control: the same table fixture must raise the native warning: {native_warnings:?}"
        );
        let doc = PdfExtractor::new()
            .extract_content(&content, "application/pdf", &config)
            .await
            .expect("force-OCR extraction must succeed with the missing table model");
        let warnings: Vec<_> = doc
            .processing_warnings
            .iter()
            .filter(|warning| warning.source == "pdf_tables")
            .collect();
        assert_eq!(warnings.len(), 1, "got {:?}", doc.processing_warnings);
    }

    #[tokio::test]
    #[ignore = "run in an isolated subprocess by image_without_the_table_model_returns_one_table_model_warning"]
    async fn image_without_the_table_model_child() {
        if crate::utils::test_support::child_test_root(CACHE_ROOT).is_none() {
            return;
        }
        let plugins = super::mock_ocr_set(BACKEND_NAME, "Region Q1 revenue Q2 revenue Change");
        let native = pdf(&[Some(table_page_operations())], None);
        let (native_count, native_warnings) = table_model_warning_count(&plugins, &native).await;
        assert_eq!(
            native_count, 1,
            "control: the same table fixture must raise the native warning: {native_warnings:?}"
        );
        let png = crate::pdf::render::render_pdf_page_to_png(&native, 0, Some(150), None)
            .expect("the native table page must render");
        let config = ExtractionConfig {
            use_cache: false,
            ocr: Some(OcrConfig {
                element_config: Some(crate::types::OcrElementConfig {
                    include_elements: true,
                    min_level: crate::types::OcrElementLevel::Word,
                    ..Default::default()
                }),
                ..Default::default()
            }),
            layout: Some(LayoutDetectionConfig::default()),
            ..Default::default()
        }
        .with_plugin_set(plugins.clone());
        let doc = crate::extractors::image::ImageExtractor::new()
            .extract_content(&png, "image/png", &config)
            .await
            .expect("image extraction must succeed with real OCR and the missing table model");
        assert!(
            doc.prebuilt_ocr_elements
                .as_ref()
                .is_some_and(|elements| !elements.is_empty()),
            "the real OCR pass must produce positioned elements before table recognition is tested"
        );
        let warnings: Vec<_> = doc
            .processing_warnings
            .iter()
            .filter(|warning| warning.source == "image_tables")
            .collect();
        assert_eq!(warnings.len(), 1, "got {:?}", doc.processing_warnings);
    }

    #[tokio::test]
    #[ignore = "run in an isolated subprocess by mixed_pdf_without_the_table_model_returns_one_table_model_warning"]
    async fn mixed_pdf_without_the_table_model_child() {
        if crate::utils::test_support::child_test_root(CACHE_ROOT).is_none() {
            return;
        }
        let plugins = super::mock_ocr_set(BACKEND_NAME, "Region Q1 revenue Q2 revenue Change");

        let native_only = pdf(&[Some(table_page_operations())], None);
        let png = crate::pdf::render::render_pdf_page_to_png(&native_only, 0, Some(150), None)
            .expect("the native table page must render");
        let scan = image::load_from_memory(&png)
            .expect("the rendered page must decode")
            .to_rgb8();
        let scanned_only = pdf(&[None], Some(&scan));
        let mixed = pdf(&[Some(table_page_operations()), None], Some(&scan));

        let (native_count, native_warnings) = table_model_warning_count(&plugins, &native_only).await;
        assert_eq!(
            native_count, 1,
            "control: the native page must raise the warning: {native_warnings:?}"
        );
        let (scanned_count, scanned_warnings) = table_model_warning_count(&plugins, &scanned_only).await;
        assert_eq!(
            scanned_count, 1,
            "control: the scanned page must raise the warning: {scanned_warnings:?}"
        );

        let (mixed_count, mixed_warnings) = table_model_warning_count(&plugins, &mixed).await;
        assert_eq!(
            mixed_count, 1,
            "the mixed PDF must carry the warning once: {mixed_warnings:?}"
        );
    }
}

#[cfg(all(
    feature = "pdf",
    any(feature = "ocr", feature = "ocr-pipeline"),
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]
mod native_text_stop_tests {
    use super::*;
    use crate::cancellation::CancellationToken;

    fn config_with(token: &CancellationToken) -> ExtractionConfig {
        ExtractionConfig {
            runtime: crate::core::config::ExtractionRuntime::with_token(token.clone()),
            ..Default::default()
        }
    }

    #[test]
    fn a_stop_with_an_unread_page_marks_the_native_text_as_stopped() {
        let token = CancellationToken::new();
        token.request_stop();
        token.note_unread_page(3);

        assert!(native_text_stopped_by_time_limit(&config_with(&token)));
    }

    #[test]
    fn a_stop_without_an_unread_page_is_not_a_stopped_native_text() {
        let token = CancellationToken::new();
        token.request_stop();

        assert!(!native_text_stopped_by_time_limit(&config_with(&token)));
    }

    #[test]
    fn an_unread_page_without_a_stop_is_not_a_stopped_native_text() {
        let token = CancellationToken::new();
        token.note_unread_page(3);

        assert!(!native_text_stopped_by_time_limit(&config_with(&token)));
    }

    #[test]
    fn a_config_without_a_token_is_not_a_stopped_native_text() {
        assert!(!native_text_stopped_by_time_limit(&ExtractionConfig::default()));
    }

    fn hierarchy_config(token: &CancellationToken) -> ExtractionConfig {
        use crate::core::config::{HierarchyConfig, PdfConfig};

        ExtractionConfig {
            runtime: crate::core::config::ExtractionRuntime::with_token(token.clone()),
            pdf_options: Some(PdfConfig {
                hierarchy: Some(HierarchyConfig {
                    enabled: true,
                    ..HierarchyConfig::default()
                }),
                ..PdfConfig::default()
            }),
            ..ExtractionConfig::default()
        }
    }

    fn extract_native(config: ExtractionConfig) -> NativeBlockingOutput {
        extract_native_bytes(two_page_native_text_pdf(), config)
    }

    fn extract_native_bytes(content: Vec<u8>, config: ExtractionConfig) -> NativeBlockingOutput {
        extract_native_blocking(NativeBlockingInput {
            content: content.into(),
            config,
            #[cfg(feature = "layout-detection")]
            layout_images: None,
            #[cfg(feature = "layout-detection")]
            layout_results: None,
            #[cfg(feature = "layout-detection")]
            layout_hints: None,
            #[cfg(feature = "layout-detection")]
            layout_acceleration_override: None,
            #[cfg(feature = "layout-detection")]
            region_text_layout: None,
            preopened_native: None,
        })
        .expect("the native extraction must succeed")
    }

    /// #3029: the stages after the text loop re-read every page, so after a stop they outlast the
    /// grace period and the pages already read are lost. The structure pass reads the pages itself,
    /// not the text loop's output, so it runs after a stop unless it is skipped on purpose.
    #[test]
    fn a_text_loop_cut_short_by_the_time_limit_skips_the_stages_after_it() {
        let finished = CancellationToken::new();
        let control = extract_native(hierarchy_config(&finished)).extraction;
        assert!(
            control.document.is_some(),
            "control: a finished text loop builds the document structure"
        );
        assert!(
            control
                .warnings
                .iter()
                .all(|warning| warning.source != "pdf_time_limit")
        );

        let token = CancellationToken::new();
        token.request_stop();
        let stopped = extract_native(hierarchy_config(&token)).extraction;

        assert!(
            token.cut_short_by_time_limit(),
            "the stop must have cut the text loop short"
        );
        assert!(stopped.document.is_none(), "no document structure after the time limit");
        assert!(
            stopped
                .warnings
                .iter()
                .any(|warning| warning.source == "pdf_time_limit"),
            "the skipped stages must be reported: {:?}",
            stopped.warnings
        );
    }

    /// The stages after a cut-short text loop include tables and images, which a fixture that has
    /// them proves: they come back empty only because of the stop, not because the page has none.
    #[test]
    fn a_text_loop_cut_short_by_the_time_limit_returns_no_tables_or_images() {
        use crate::core::config::PdfConfig;

        let content = std::fs::read(pdf_test_document("embedded_images_tables.pdf"))
            .expect("the corpus fixture embedded_images_tables.pdf must be present");
        let config_with = |token: &CancellationToken| ExtractionConfig {
            runtime: crate::core::config::ExtractionRuntime::with_token(token.clone()),
            pdf_options: Some(PdfConfig {
                extract_images: true,
                ..PdfConfig::default()
            }),
            ..ExtractionConfig::default()
        };

        let finished = CancellationToken::new();
        let control = extract_native_bytes(content.clone(), config_with(&finished)).extraction;
        assert!(!control.tables.is_empty(), "control: the fixture has tables");
        assert!(
            control.images.as_ref().is_some_and(|images| !images.is_empty()),
            "control: the fixture has images"
        );

        let token = CancellationToken::new();
        token.request_stop();
        let stopped = extract_native_bytes(content, config_with(&token)).extraction;

        assert!(token.cut_short_by_time_limit());
        assert!(stopped.tables.is_empty(), "no tables after the time limit");
        assert!(stopped.images.is_none(), "no images after the time limit");
    }

    /// A time limit that ends inside the table loop returns the tables of the pages read and says
    /// that tables were cut.
    #[test]
    fn a_table_loop_cut_short_by_the_time_limit_returns_the_tables_read() {
        use crate::pdf::native::table::{STOP_AFTER_RULED_PAGE, ruled_table_pages_pdf};

        // Plain output asks for no structure pass, so tables are what the limit cuts. ~keep
        let plain_config = |token: &CancellationToken| ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Plain,
            ..config_with(token)
        };
        let finished = CancellationToken::new();
        let control = extract_native_bytes(ruled_table_pages_pdf(3), plain_config(&finished)).extraction;
        assert_eq!(control.tables.len(), 3, "control: one table per page");

        let token = CancellationToken::new();
        STOP_AFTER_RULED_PAGE.set(Some(0));
        // Outline OCR depends on which backends the process has registered. ~keep
        let config = ExtractionConfig {
            ocr_near_empty_fallback: Some(false),
            ..plain_config(&token)
        };
        let stopped = extract_native_bytes(ruled_table_pages_pdf(3), config).extraction;
        STOP_AFTER_RULED_PAGE.set(None);

        assert_eq!(stopped.tables.len(), 1);
        assert!(token.cut_short_by_time_limit());
        assert_eq!(token.first_unread_page(), None);
        assert_eq!(
            time_limit_messages(&stopped.warnings),
            vec![skipped_after_limit(&["tables", "form fields"], true)]
        );
    }

    fn time_limit_messages(warnings: &[crate::types::ProcessingWarning]) -> Vec<String> {
        warnings
            .iter()
            .filter(|warning| warning.source == "pdf_time_limit")
            .map(|warning| warning.message.to_string())
            .collect()
    }

    /// The warning naming `stages`, led by scan grading where that stage is compiled in and the
    /// stop came before it ran.
    fn skipped_after_limit(stages: &[&str], before_grading: bool) -> String {
        let grading = before_grading && cfg!(any(feature = "ocr", feature = "ocr-pipeline"));
        let stages: Vec<&str> = grading
            .then_some("scan grading")
            .into_iter()
            .chain(stages.iter().copied())
            .collect();
        format!(
            "Skipped after extraction_timeout_secs was reached: {}.",
            stages.join(", ")
        )
    }

    /// Run the native extraction with a stop requested as the segment read after it starts.
    fn extract_stopped_at_segment_read(content: Vec<u8>, config: ExtractionConfig) -> NativeBlockingOutput {
        use crate::pdf::native::hierarchy::script_evidence::STOP_BEFORE_SEGMENT_CARRIERS;

        STOP_BEFORE_SEGMENT_CARRIERS.set(true);
        let output = extract_native_bytes(content, config);
        assert!(!STOP_BEFORE_SEGMENT_CARRIERS.take(), "the segment read must have run");
        output
    }

    fn structure_config(token: &CancellationToken, extract_tables: bool) -> ExtractionConfig {
        let mut config = hierarchy_config(token);
        config.ocr_near_empty_fallback = Some(false);
        if let Some(pdf) = config.pdf_options.as_mut() {
            pdf.extract_tables = extract_tables;
            pdf.extract_form_fields = false;
        }
        config
    }

    /// A structure built from a partial segment read would drop the text of the unread pages.
    #[test]
    fn a_segment_read_cut_short_by_the_time_limit_keeps_all_the_text() {
        use crate::pdf::native::table::ruled_table_pages_pdf;

        let finished = CancellationToken::new();
        let control = extract_native_bytes(ruled_table_pages_pdf(3), structure_config(&finished, false)).extraction;
        assert!(control.document.is_some(), "control: the structure is built");

        let token = CancellationToken::new();
        let stopped =
            extract_stopped_at_segment_read(ruled_table_pages_pdf(3), structure_config(&token, false)).extraction;

        assert!(token.cut_short_by_time_limit());
        assert_eq!(token.first_unread_page(), None);
        assert!(stopped.document.is_none(), "no structure from a partial read");
        assert_eq!(stopped.text, control.text);
        assert_eq!(
            time_limit_messages(&stopped.warnings),
            vec![skipped_after_limit(&["document structure"], false)]
        );
    }

    /// The segment read that follows the table loops is not part of them: the tables are complete.
    #[test]
    fn a_stop_after_the_table_loops_does_not_report_tables_as_skipped() {
        use crate::pdf::native::table::ruled_table_pages_pdf;

        let finished = CancellationToken::new();
        let control = extract_native_bytes(ruled_table_pages_pdf(3), structure_config(&finished, true)).extraction;
        assert_eq!(control.tables.len(), 3, "control: one table per page");

        let token = CancellationToken::new();
        let stopped =
            extract_stopped_at_segment_read(ruled_table_pages_pdf(3), structure_config(&token, true)).extraction;

        assert_eq!(stopped.tables.len(), 3);
        assert_eq!(
            time_limit_messages(&stopped.warnings),
            vec![skipped_after_limit(&["document structure"], true)]
        );
    }

    /// Runs the whole extractor on the two-page fixture and returns the derived document.
    async fn extract_whole(config: &ExtractionConfig) -> crate::types::ExtractedDocument {
        let internal = PdfExtractor::new()
            .extract_content(&two_page_native_text_pdf(), "application/pdf", config)
            .await
            .expect("the extraction must succeed");
        crate::extraction::derive::derive_extraction_result(internal, true, crate::core::config::OutputFormat::Plain)
    }

    fn implausible_text_pages(result: &crate::types::ExtractedDocument) -> Option<Vec<u32>> {
        result.metadata.format.as_ref().and_then(|format| match format {
            crate::types::FormatMetadata::Pdf(pdf) => pdf.implausible_text_pages.clone(),
            _ => None,
        })
    }

    /// #3030: pages after a stopped text loop are unread, not scans, so the plausibility check
    /// must not judge them: it would report an empty list as a clean bill of health.
    #[tokio::test]
    async fn a_stopped_text_loop_skips_the_plausibility_check() {
        let finished = CancellationToken::new();
        let control = extract_whole(&config_with(&finished)).await;
        assert!(
            implausible_text_pages(&control).is_some(),
            "control: a finished text loop runs the check and records its (empty) result"
        );

        let token = CancellationToken::new();
        token.request_stop();
        let stopped = extract_whole(&config_with(&token)).await;

        assert!(
            token.cut_short_by_time_limit(),
            "the stop must have cut the text loop short"
        );
        assert_eq!(
            implausible_text_pages(&stopped),
            None,
            "the check must not run on a stopped text loop"
        );
    }

    /// #3030: forced OCR on a stopped text loop would read none of the unread pages and fail the
    /// call, losing the pages already read, so the native result is returned instead.
    #[cfg(feature = "ocr")]
    #[tokio::test]
    async fn a_stopped_text_loop_skips_forced_ocr() {
        use crate::core::config::OcrConfig;

        let plugins = mock_ocr_set("native-stop-forced-ocr", "mock OCR text");
        let forced = |token: &CancellationToken| {
            ExtractionConfig {
                ocr_mode: crate::OcrMode::Force,
                ocr: Some(OcrConfig {
                    backend: "native-stop-forced-ocr".to_string(),
                    language: vec!["eng".to_string()],
                    ..Default::default()
                }),
                ..config_with(token)
            }
            .with_plugin_set(plugins.clone())
        };

        let finished = CancellationToken::new();
        let control = extract_whole(&forced(&finished)).await;
        assert_eq!(
            extraction_method(&control),
            Some(ExtractionMethod::Ocr),
            "control: forced OCR runs when the text loop finished"
        );

        let token = CancellationToken::new();
        token.request_stop();
        let stopped = extract_whole(&forced(&token)).await;

        assert!(token.cut_short_by_time_limit());
        assert_eq!(
            extraction_method(&stopped),
            Some(ExtractionMethod::Native),
            "no OCR route may run on pages the stop left unread"
        );
    }
}

#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
mod unread_page_blank_flag_tests {
    use super::*;
    use crate::types::{OcrPageFailure, PageContent, PageInfo, PageStructure, PageUnitType};

    fn content_page(page_number: u32, is_blank: Option<bool>) -> PageContent {
        PageContent {
            page_number,
            content: String::new(),
            tables: Vec::new(),
            image_indices: Vec::new(),
            image_preprocessing: None,
            hierarchy: None,
            is_blank,
            layout_regions: Vec::new(),
            speaker_notes: None,
            section_name: None,
            sheet_name: None,
            ocr_confidence: None,
            native_content: None,
            geometry: None,
            viewports: Vec::new(),
        }
    }

    fn structure(flags: &[(u32, Option<bool>)]) -> PageStructure {
        PageStructure {
            total_count: flags.len() as u32,
            unit_type: PageUnitType::Page,
            boundaries: None,
            pages: Some(
                flags
                    .iter()
                    .map(|&(number, is_blank)| PageInfo {
                        number,
                        title: None,
                        dimensions: None,
                        image_count: None,
                        table_count: None,
                        hidden: None,
                        has_vector_graphics: false,
                        is_blank,
                    })
                    .collect(),
            ),
        }
    }

    fn failure(page: u32, error: &str, recovered: bool) -> OcrPageFailure {
        OcrPageFailure {
            page,
            error: error.to_string(),
            recovered,
        }
    }

    #[test]
    fn a_page_the_time_limit_left_unread_is_not_flagged_blank_but_a_read_blank_page_is() {
        let mut contents = Some(vec![
            content_page(1, Some(false)),
            content_page(2, Some(true)),
            content_page(3, Some(true)),
        ]);
        let mut structure = Some(structure(&[(1, Some(false)), (2, Some(true)), (3, Some(true))]));
        let failures = [failure(3, ocr::TIME_LIMIT_UNREAD_PAGE_ERROR, false)];

        clear_blank_flag_of_unread_pages(&mut contents, &mut structure, &failures);

        let flags: Vec<_> = contents.unwrap().iter().map(|page| page.is_blank).collect();
        assert_eq!(
            flags,
            [Some(false), Some(true), None],
            "only the unread page loses the flag"
        );
        let info: Vec<_> = structure
            .unwrap()
            .pages
            .unwrap()
            .iter()
            .map(|page| page.is_blank)
            .collect();
        assert_eq!(info, [Some(false), Some(true), None]);
    }

    #[test]
    fn other_failures_and_recovered_pages_keep_their_blank_flag() {
        let mut contents = Some(vec![content_page(1, Some(true)), content_page(2, Some(true))]);
        let mut structure = None;
        let failures = [
            failure(1, "the backend crashed", false),
            failure(2, ocr::TIME_LIMIT_UNREAD_PAGE_ERROR, true),
        ];

        clear_blank_flag_of_unread_pages(&mut contents, &mut structure, &failures);

        assert!(contents.unwrap().iter().all(|page| page.is_blank == Some(true)));
    }

    /// Backend that reads page 1 and then asks for the time-limit stop, as the timeout wrapper does
    /// when the limit passes while the first page is being recognized.
    #[cfg(feature = "ocr")]
    struct StoppingOcrBackend {
        token: crate::cancellation::CancellationToken,
        calls: std::sync::atomic::AtomicUsize,
    }

    #[cfg(feature = "ocr")]
    impl crate::plugins::Plugin for StoppingOcrBackend {
        fn name(&self) -> &str {
            "unread-page-stopping-backend"
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    #[cfg(feature = "ocr")]
    #[async_trait::async_trait]
    impl crate::plugins::OcrBackend for StoppingOcrBackend {
        fn backend_type(&self) -> crate::plugins::OcrBackendType {
            crate::plugins::OcrBackendType::Custom
        }
        fn supports_language(&self, _lang: &str) -> bool {
            true
        }
        async fn process_image(
            &self,
            _image_bytes: &[u8],
            _config: &crate::core::config::OcrConfig,
        ) -> crate::Result<crate::types::ExtractedDocument> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.token.request_stop();
            Ok(crate::types::ExtractedDocument {
                content: "Text read from the first page before the stop".to_string(),
                mime_type: std::borrow::Cow::Borrowed("text/plain"),
                ..Default::default()
            })
        }
    }

    /// #3056 through the whole extractor and the derivation of the result: the stop arrives after
    /// page 1, pages 2 and 3 are never read, and no later stage may give them a blank flag. The
    /// per-page flags in the page contents and in the page structure must agree.
    #[cfg(feature = "ocr")]
    #[tokio::test]
    async fn pages_a_stop_left_unread_keep_no_blank_flag_through_the_whole_extraction() {
        use crate::core::config::{OcrConfig, PageConfig};

        let token = crate::cancellation::CancellationToken::new();
        let backend = std::sync::Arc::new(StoppingOcrBackend {
            token: token.clone(),
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        let plugins = crate::plugins::set::PluginSet::with_ocr_backends([backend.clone()]);
        let config = ExtractionConfig {
            runtime: crate::core::config::ExtractionRuntime {
                max_threads: Some(1),
                cancel_token: Some(token.clone()),
                ..Default::default()
            },
            pages: Some(PageConfig {
                extract_pages: true,
                ..Default::default()
            }),
            ocr: Some(OcrConfig {
                backend: "unread-page-stopping-backend".to_string(),
                language: vec!["eng".to_string()],
                ..Default::default()
            }),
            ..Default::default()
        }
        .with_plugin_set(plugins.clone());

        let result = extract_whole_pdf(&shifted_to_unicode_pdf_pages(WRONG_MAPPING_PROSE, 0, 4, true), &config).await;

        assert_eq!(
            backend.calls.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "only the first OCR page was read"
        );
        let unread: Vec<u32> = result
            .ocr_page_failures
            .iter()
            .filter(|failure| failure.error == ocr::TIME_LIMIT_UNREAD_PAGE_ERROR)
            .map(|failure| failure.page)
            .collect();
        assert_eq!(unread, [3, 4], "the pages after the stop are listed as unread");

        let pages = result.pages.as_deref().expect("page contents were requested");
        let structure = result
            .metadata
            .pages
            .as_ref()
            .and_then(|structure| structure.pages.as_ref())
            .expect("page structure");
        for page in [3u32, 4] {
            let content = pages.iter().find(|p| p.page_number == page).expect("page content");
            assert_eq!(content.is_blank, None, "unread page {page} must not be flagged blank");
            let info = structure.iter().find(|p| p.number == page).expect("page info");
            assert_eq!(
                info.is_blank, None,
                "unread page {page} is flagged in the page structure"
            );
        }
        let from_contents: Vec<_> = pages.iter().map(|p| (p.page_number, p.is_blank)).collect();
        let from_structure: Vec<_> = structure.iter().map(|p| (p.number, p.is_blank)).collect();
        assert_eq!(from_contents, from_structure, "the two per-page flag lists must agree");
        assert!(
            from_contents[0].1 == Some(false),
            "the page that was read keeps its flag"
        );
    }

    #[cfg(feature = "ocr")]
    async fn extract_whole_pdf(content: &[u8], config: &ExtractionConfig) -> crate::types::ExtractedDocument {
        let internal = PdfExtractor::new()
            .extract_content(content, "application/pdf", config)
            .await
            .expect("the extraction must succeed");
        crate::extraction::derive::derive_extraction_result(internal, true, crate::core::config::OutputFormat::Plain)
    }

    /// Backend whose first call reads a page and asks for the time-limit stop, and whose later calls
    /// recognize for `SLOW_PAGE` on a blocking thread, as a Tesseract page under load does.
    #[cfg(feature = "ocr")]
    struct SlowAfterStopBackend {
        token: crate::cancellation::CancellationToken,
        calls: std::sync::atomic::AtomicUsize,
        fail_after_stop: bool,
    }

    #[cfg(feature = "ocr")]
    const SLOW_PAGE: std::time::Duration = std::time::Duration::from_secs(9);

    #[cfg(feature = "ocr")]
    impl crate::plugins::Plugin for SlowAfterStopBackend {
        fn name(&self) -> &str {
            "slow-after-stop-backend"
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    #[cfg(feature = "ocr")]
    #[async_trait::async_trait]
    impl crate::plugins::OcrBackend for SlowAfterStopBackend {
        fn backend_type(&self) -> crate::plugins::OcrBackendType {
            crate::plugins::OcrBackendType::Custom
        }
        fn supports_language(&self, _lang: &str) -> bool {
            true
        }
        async fn process_image(
            &self,
            _image_bytes: &[u8],
            _config: &crate::core::config::OcrConfig,
        ) -> crate::Result<crate::types::ExtractedDocument> {
            if self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                if self.fail_after_stop {
                    self.token.set_deadline(web_time::Instant::now());
                } else {
                    self.token.request_stop();
                }
            } else if self.fail_after_stop {
                assert!(self.token.time_limit_reached());
                assert!(!self.token.stop_requested());
                return Err(crate::XbergError::Plugin {
                    message: "recognition stopped".to_string(),
                    plugin_name: "slow-after-stop-backend".to_string(),
                });
            } else {
                tokio::task::spawn_blocking(|| std::thread::sleep(SLOW_PAGE))
                    .await
                    .expect("the sleeping task must not panic");
            }
            Ok(crate::types::ExtractedDocument {
                content: "Text read from a page".to_string(),
                mime_type: std::borrow::Cow::Borrowed("text/plain"),
                ..Default::default()
            })
        }
    }

    /// #3055: a page still being recognized when the stop arrives must not hold the call past the
    /// grace. Two workers read pages 2 and 3; whichever the backend serves first asks for the stop and the
    /// other would take 9 s. The call has to return in a few seconds with that page and page 4 unread.
    #[cfg(feature = "ocr")]
    #[tokio::test]
    #[serial]
    async fn a_page_still_recognizing_after_the_stop_is_abandoned_not_awaited() {
        assert_page_unread_after_stop(false).await;
    }

    #[cfg(feature = "ocr")]
    #[tokio::test]
    #[serial]
    async fn a_page_whose_recognition_fails_after_deadline_without_stop_flag_is_unread() {
        assert_page_unread_after_stop(true).await;
    }

    #[cfg(feature = "ocr")]
    async fn assert_page_unread_after_stop(fail_after_stop: bool) {
        use crate::core::config::OcrConfig;

        let token = crate::cancellation::CancellationToken::new();
        let backend = std::sync::Arc::new(SlowAfterStopBackend {
            token: token.clone(),
            calls: std::sync::atomic::AtomicUsize::new(0),
            fail_after_stop,
        });
        let plugins = crate::plugins::set::PluginSet::with_ocr_backends([backend.clone()]);
        let config = ExtractionConfig {
            runtime: crate::core::config::ExtractionRuntime {
                max_threads: Some(2),
                cancel_token: Some(token.clone()),
                ..Default::default()
            },
            ocr: Some(OcrConfig {
                backend: "slow-after-stop-backend".to_string(),
                language: vec!["eng".to_string()],
                ..Default::default()
            }),
            ..Default::default()
        }
        .with_plugin_set(plugins.clone());

        let started = web_time::Instant::now();
        let result = extract_whole_pdf(&shifted_to_unicode_pdf_pages(WRONG_MAPPING_PROSE, 0, 4, true), &config).await;
        let took = started.elapsed();

        // A call that awaits the slow page cannot return before it sleeps out, so `SLOW_PAGE` is the
        // boundary itself; the size of the in-flight grace is pinned on a paused clock by the
        // pipeline's `next_page_task` tests.
        assert!(
            took < SLOW_PAGE,
            "the call took {took:?}: the page still recognizing was awaited"
        );
        assert_eq!(
            backend.calls.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "no page starts after the stop"
        );
        let unread: Vec<u32> = result
            .ocr_page_failures
            .iter()
            .filter(|failure| failure.error == ocr::TIME_LIMIT_UNREAD_PAGE_ERROR)
            .map(|failure| failure.page)
            .collect();
        let mut unread = unread;
        unread.sort_unstable();
        assert_eq!(
            unread.len(),
            2,
            "the slow page and the page after the batch: {unread:?}"
        );
        assert!(unread.contains(&4), "the page after the batch is unread: {unread:?}");
        assert!(
            unread.iter().any(|page| [2, 3].contains(page)),
            "one page of the batch is unread: {unread:?}"
        );
    }
}

#[cfg(all(feature = "pdf", feature = "liter-llm", feature = "ocr-pipeline"))]
mod inline_vlm_tables {
    use super::*;
    use crate::core::config::{OcrConfig, OutputFormat};
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};

    #[derive(Default)]
    struct CannedVlm {
        /// The `ocr.output_format` the backend last received.
        last_output_format: std::sync::Arc<std::sync::Mutex<Option<OutputFormat>>>,
    }

    impl Plugin for CannedVlm {
        fn name(&self) -> &str {
            "vlm"
        }
        fn version(&self) -> String {
            "1.0.0".into()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    #[async_trait::async_trait]
    impl OcrBackend for CannedVlm {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(
            &self,
            image: &[u8],
            config: &OcrConfig,
        ) -> crate::Result<crate::types::ExtractedDocument> {
            *self.last_output_format.lock().unwrap() = config.output_format.clone();
            crate::llm::vlm_ocr::build_vlm_result(
                "| H |\n|---|\n| v |".into(),
                None,
                image,
                vec!["eng".into()],
                matches!(config.output_format, Some(OutputFormat::Markdown)),
                None,
            )
        }
    }

    /// An embedded PDF image read by the VLM backend keeps the table of its parsed page in the
    /// public `ocr_result.tables` (#3474).
    #[tokio::test]
    async fn an_inline_image_lists_the_tables_of_a_parsed_vlm_page() {
        let plugins = crate::plugins::set::PluginSet::cached_for_test();
        plugins
            .replace_ocr_backend(std::sync::Arc::new(CannedVlm::default()))
            .unwrap();
        let plugins = std::sync::Arc::new(plugins);
        let config = ExtractionConfig {
            output_format: OutputFormat::Markdown,
            ocr: Some(OcrConfig {
                backend: "vlm".into(),
                ..Default::default()
            }),
            ..Default::default()
        }
        .with_plugin_set(plugins.clone());
        let mut images = [crate::types::ExtractedImage::default()];
        apply_inline_image_ocr(&mut images, &config)
            .await
            .expect("inline image OCR");
        let tables = &images[0].ocr_result.as_ref().expect("ocr result").tables;
        assert_eq!(tables.len(), 1);
        assert_eq!(tables[0].cells, [["H"], ["v"]]);
        assert_eq!(tables[0].page_number, 1);
    }

    /// A caller-set `ocr.output_format` reaches the VLM backend on the inline-image route as it
    /// does on the PDF page routes, so a plain answer is not parsed into a table (#3503).
    #[tokio::test]
    async fn an_inline_image_keeps_a_caller_set_plain_vlm_output_format() {
        let backend = CannedVlm::default();
        let last_output_format = backend.last_output_format.clone();
        let plugins = crate::plugins::set::PluginSet::cached_for_test();
        plugins.replace_ocr_backend(std::sync::Arc::new(backend)).unwrap();
        let plugins = std::sync::Arc::new(plugins);
        let config = ExtractionConfig {
            output_format: OutputFormat::Markdown,
            ocr: Some(OcrConfig {
                backend: "vlm".into(),
                output_format: Some(OutputFormat::Plain),
                ..Default::default()
            }),
            ..Default::default()
        }
        .with_plugin_set(plugins.clone());
        let mut images = [crate::types::ExtractedImage::default()];
        apply_inline_image_ocr(&mut images, &config)
            .await
            .expect("inline image OCR");
        assert_eq!(*last_output_format.lock().unwrap(), Some(OutputFormat::Plain));
        let ocr_result = images[0].ocr_result.as_ref().expect("ocr result");
        assert!(ocr_result.ocr_internal_document.is_none());
    }
}

/// The whole-document routes and the native route enter at the stage that reads the config, so a
/// site that reads the raw layout setting, or drops the failures of the formula pass, fails here.
#[cfg(all(
    paddle_ocr,
    feature = "ocr",
    feature = "formula-recognition",
    feature = "layout-detection"
))]
mod formula_provider_and_warnings {
    use super::*;
    use crate::core::config::acceleration::{AccelerationConfig, ExecutionProviderType as Provider};
    use crate::core::config::layout::{FormulaModel, LayoutDetectionConfig};
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use std::sync::{Arc, Mutex, PoisonError};

    const BACKEND: &str = "pdf-formula-provider-test-backend";
    const MARK: u8 = 31;
    /// The mark of the second page in `two_page_inputs`.
    const SECOND_MARK: u8 = MARK + 1;
    const LATEX: &str = "x^{2}";

    static CALLS: Mutex<Vec<Provider>> = Mutex::new(Vec::new());
    /// Each read with the mark of the page it read, in call order.
    static PAGE_CALLS: Mutex<Vec<(u8, Provider)>> = Mutex::new(Vec::new());

    /// Answers only the crops of this module's pages (marked by their first pixel): CPU reads, any
    /// other provider fails, so the provider each read asked for decides the outcome.
    fn stub(
        crop: &image::RgbImage,
        accel: Option<&AccelerationConfig>,
    ) -> Option<std::result::Result<Option<String>, String>> {
        let mark = crop.get_pixel(0, 0).0[0];
        if mark != MARK && mark != SECOND_MARK {
            return None;
        }
        let provider = accel.map_or(Provider::Auto, |a| a.provider.clone());
        CALLS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(provider.clone());
        PAGE_CALLS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((mark, provider.clone()));
        if provider == Provider::Cpu {
            return Some(Ok(Some(LATEX.to_string())));
        }
        Some(Err(format!(
            "stub {} load failed",
            crate::ort_discovery::provider_name(&provider)
        )))
    }

    fn begin() {
        CALLS.lock().unwrap_or_else(PoisonError::into_inner).clear();
        PAGE_CALLS.lock().unwrap_or_else(PoisonError::into_inner).clear();
        *crate::formula_recognition::STUB_ACCELERATED_RECOGNIZER
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(stub);
    }

    fn calls() -> Vec<Provider> {
        CALLS.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// The providers that the reads of the page with this mark asked for.
    fn calls_of_page(mark: u8) -> Vec<Provider> {
        PAGE_CALLS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(page_mark, _)| *page_mark == mark)
            .map(|(_, provider)| provider.clone())
            .collect()
    }

    struct Backend;

    impl Plugin for Backend {
        fn name(&self) -> &str {
            BACKEND
        }
        fn version(&self) -> String {
            "0.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    #[async_trait::async_trait]
    impl OcrBackend for Backend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(
            &self,
            _: &[u8],
            _: &crate::core::config::OcrConfig,
        ) -> crate::Result<crate::types::ExtractedDocument> {
            Ok(crate::types::ExtractedDocument {
                content: "The OCR read of this page holds a full sentence, long enough for the route to accept it."
                    .to_string(),
                mime_type: std::borrow::Cow::Borrowed("text/plain"),
                ..Default::default()
            })
        }
    }

    fn fixture() -> bytes::Bytes {
        bytes::Bytes::from(
            std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ocr/scanned_math.pdf"))
                .expect("scanned_math.pdf"),
        )
    }

    /// One page with two formula regions.
    fn inputs() -> (
        Vec<std::sync::Arc<image::RgbImage>>,
        Vec<crate::layout::DetectionResult>,
    ) {
        let region = |top: f32| {
            crate::layout::LayoutDetection::new(
                crate::layout::LayoutClass::Formula,
                0.98,
                crate::layout::BBox::new(100.0, top, 600.0, top + 100.0),
            )
        };
        let detection = crate::layout::DetectionResult {
            page_width: 1000,
            page_height: 1300,
            detections: vec![region(100.0), region(300.0)],
            deformation: None,
        };
        (
            vec![std::sync::Arc::new(image::RgbImage::from_pixel(
                1000,
                1300,
                image::Rgb([MARK, 255, 255]),
            ))],
            vec![detection],
        )
    }

    /// `inputs()` for two pages, each raster marked with its own page.
    fn two_page_inputs() -> (
        Vec<std::sync::Arc<image::RgbImage>>,
        Vec<crate::layout::DetectionResult>,
    ) {
        let (mut images, mut detections) = inputs();
        let (image, detection) = (images.remove(0), detections.remove(0));
        let mut second = (*image).clone();
        for pixel in second.pixels_mut() {
            *pixel = image::Rgb([SECOND_MARK, 255, 255]);
        }
        (
            vec![image, std::sync::Arc::new(second)],
            vec![detection.clone(), detection],
        )
    }

    fn config(layout: Option<Provider>, global: Option<Provider>) -> ExtractionConfig {
        let accel = |provider| AccelerationConfig {
            provider,
            ..Default::default()
        };
        ExtractionConfig {
            ocr_mode: crate::OcrMode::Force,
            ocr: Some(crate::core::config::OcrConfig::default()),
            layout: Some(LayoutDetectionConfig {
                formula_model: Some(FormulaModel::LatexOcr),
                acceleration: layout.map(accel),
                ..Default::default()
            }),
            acceleration: global.map(accel),
            ..Default::default()
        }
    }

    #[derive(Clone, Copy)]
    enum Route {
        DefaultPipeline,
        ExplicitPipeline,
        SingleBackend,
        Native,
    }

    /// The warnings the route returns, from its document and from its own warning list.
    async fn run(route: Route, config: ExtractionConfig) -> Vec<crate::types::ProcessingWarning> {
        run_overridden(route, config, None).await
    }

    /// `layout_override` is the provider the layout stage ended on after its own retry or override.
    async fn run_overridden(
        route: Route,
        config: ExtractionConfig,
        layout_override: Option<Provider>,
    ) -> Vec<crate::types::ProcessingWarning> {
        let (mut warnings, returned) = run_channels(route, config, layout_override).await;
        warnings.extend(returned);
        warnings
    }

    /// The warnings of the route's document, and apart from them the list the route returns beside it. A
    /// route that builds no document has only the list, so a warning that must survive that route is on it.
    async fn run_channels(
        route: Route,
        mut config: ExtractionConfig,
        layout_override: Option<Provider>,
    ) -> (
        Vec<crate::types::ProcessingWarning>,
        Vec<crate::types::ProcessingWarning>,
    ) {
        let layout_override = layout_override.map(|provider| AccelerationConfig {
            provider,
            ..Default::default()
        });
        begin();
        let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(Backend)]);
        config = config.with_plugin_set(plugins);
        let (images, detections) = inputs();
        if matches!(route, Route::Native) {
            let mut doc = crate::types::internal::InternalDocument::new("pdf");
            let mut none = None;
            native_finalize::recognize_native_formulas(
                &mut doc,
                &config,
                &fixture(),
                Some((images.as_slice(), detections.as_slice())),
                &mut none,
                layout_override,
            )
            .await
            .expect("recognition is not cancelled");
            return (doc.processing_warnings, Vec::new());
        }
        let ocr = config.ocr.as_mut().expect("the route needs OCR");
        match route {
            Route::ExplicitPipeline => {
                ocr.pipeline = Some(crate::core::config::OcrPipelineConfig {
                    stages: vec![crate::core::config::OcrPipelineStage {
                        backend: "tesseract".to_string(),
                        priority: 100,
                        language: None,
                        preprocessing: None,
                        tesseract_config: None,
                        paddle_ocr_settings: None,
                        vlm_config: None,
                        backend_options: None,
                    }],
                    quality_thresholds: Default::default(),
                });
            }
            Route::SingleBackend => ocr.backend = BACKEND.to_string(),
            Route::DefaultPipeline | Route::Native => {}
        }
        let out = run_ocr_with_layout(
            &fixture(),
            &config,
            None,
            None,
            Some(images),
            Some(detections),
            layout_override,
        )
        .await
        .expect("the whole-document route reads the page");
        (
            out.document.map(|doc| doc.processing_warnings).unwrap_or_default(),
            out.layout_render_warnings,
        )
    }

    fn formula_warnings(warnings: &[crate::types::ProcessingWarning]) -> Vec<String> {
        warnings
            .iter()
            .filter(|warning| warning.source == "formula_recognition")
            .map(|warning| warning.message.to_string())
            .collect()
    }

    /// One failing provider on two regions gives one warning that names it. A second region adds none.
    /// The OCR routes return the warning on their own list, so a route that builds no document keeps it. The
    /// native route has no list: it puts the warning on its document. Each is read from its own channel.
    async fn assert_failure_is_reported(route: Route) {
        let (document, returned) = run_channels(route, config(None, Some(Provider::CoreMl)), None).await;
        let warnings = if matches!(route, Route::Native) {
            document
        } else {
            returned
        };

        assert_eq!(calls(), [Provider::CoreMl, Provider::CoreMl]);
        let messages = formula_warnings(&warnings);
        assert_eq!(messages.len(), 1, "{warnings:?}");
        assert!(messages[0].contains("stub coreml load failed") && messages[0].contains("no CPU retry"));
    }

    /// The global provider decides the read, and a read that works adds no warning.
    async fn assert_global_provider_is_read(route: Route) {
        let warnings = run(route, config(None, Some(Provider::Cpu))).await;

        assert_eq!(calls(), [Provider::Cpu, Provider::Cpu]);
        assert!(formula_warnings(&warnings).is_empty(), "{warnings:?}");
    }

    /// The layout setting wins over the global one, and the global one is not read for it.
    async fn assert_layout_provider_wins(route: Route) {
        let warnings = run(route, config(Some(Provider::CoreMl), Some(Provider::Cpu))).await;

        assert_eq!(calls(), [Provider::CoreMl, Provider::CoreMl]);
        assert_eq!(formula_warnings(&warnings).len(), 1, "{warnings:?}");
    }

    #[cfg(paddle_ocr)]
    #[tokio::test]
    #[serial]
    async fn default_pipeline_route_reports_a_failure_and_reads_the_global_provider() {
        assert_failure_is_reported(Route::DefaultPipeline).await;
        assert_global_provider_is_read(Route::DefaultPipeline).await;
        assert_layout_provider_wins(Route::DefaultPipeline).await;
    }

    #[tokio::test]
    #[serial]
    async fn explicit_pipeline_route_reports_a_failure_and_reads_the_global_provider() {
        assert_failure_is_reported(Route::ExplicitPipeline).await;
        assert_global_provider_is_read(Route::ExplicitPipeline).await;
        assert_layout_provider_wins(Route::ExplicitPipeline).await;
    }

    #[tokio::test]
    #[serial]
    async fn single_backend_route_reports_a_failure_and_reads_the_global_provider() {
        assert_failure_is_reported(Route::SingleBackend).await;
        assert_global_provider_is_read(Route::SingleBackend).await;
        assert_layout_provider_wins(Route::SingleBackend).await;
    }

    #[tokio::test]
    #[serial]
    async fn native_route_reports_a_failure_and_reads_the_global_provider() {
        assert_failure_is_reported(Route::Native).await;
        assert_global_provider_is_read(Route::Native).await;
        assert_layout_provider_wins(Route::Native).await;
    }

    #[tokio::test]
    #[serial]
    async fn an_automatic_provider_failure_names_no_provider() {
        let warnings = run(Route::Native, config(None, None)).await;

        let messages = formula_warnings(&warnings);
        assert_eq!(messages.len(), 1, "{warnings:?}");
        assert!(messages[0].contains("stub auto load failed") && !messages[0].contains("execution provider"));
    }

    /// Under `auto` the layout stage can end on CPU after its own CPU retry. The formula stage reads that
    /// provider, and a read that works adds no warning.
    /// The override also replaces an explicit layout provider, because it is where the layout stage ended.
    async fn assert_layout_stage_provider_is_read(route: Route) {
        let warnings = run_overridden(route, config(None, None), Some(Provider::Cpu)).await;
        assert_eq!(calls(), [Provider::Cpu, Provider::Cpu]);
        assert!(formula_warnings(&warnings).is_empty(), "{warnings:?}");

        let warnings = run_overridden(route, config(Some(Provider::CoreMl), None), Some(Provider::Cpu)).await;
        assert_eq!(calls(), [Provider::Cpu, Provider::Cpu]);
        assert!(formula_warnings(&warnings).is_empty(), "{warnings:?}");

        let warnings = run_overridden(route, config(None, None), None).await;
        assert_eq!(calls(), [Provider::Auto, Provider::Auto]);
        assert_eq!(formula_warnings(&warnings).len(), 1, "{warnings:?}");
    }

    #[cfg(paddle_ocr)]
    #[tokio::test]
    #[serial]
    async fn default_pipeline_route_reads_the_provider_the_layout_stage_ended_on() {
        assert_layout_stage_provider_is_read(Route::DefaultPipeline).await;
    }

    #[tokio::test]
    #[serial]
    async fn explicit_pipeline_route_reads_the_provider_the_layout_stage_ended_on() {
        assert_layout_stage_provider_is_read(Route::ExplicitPipeline).await;
    }

    #[tokio::test]
    #[serial]
    async fn single_backend_route_reads_the_provider_the_layout_stage_ended_on() {
        assert_layout_stage_provider_is_read(Route::SingleBackend).await;
    }

    #[tokio::test]
    #[serial]
    async fn native_route_reads_the_provider_the_layout_stage_ended_on() {
        // The run handed in ended on CPU after a retry: a platform without RT-DETR's CPU choice for auto, which
        // the next test pins. ~keep
        layout_runner::STUB_RTDETR_CPU_FOR_AUTO
            .scope(false, assert_layout_stage_provider_is_read(Route::Native))
            .await;
    }

    /// One entry per layout attempt: the run it belongs to (0 for the first run that finished) and the provider
    /// the attempt asked for.
    type LayoutAttempts = Arc<Mutex<Vec<(usize, Provider)>>>;

    /// A layout model double for the layout runs of one extraction. A run that `fail_off_cpu` marks fails on
    /// every provider except CPU, as an inference failure of an automatic provider does, and so ends on CPU
    /// after its own retry. Any other run succeeds on its first attempt. A run is over when an attempt
    /// succeeds. Every run reads the pages of `two_page_inputs()`.
    fn layout_model(fail_off_cpu: Vec<bool>) -> (layout_runner::StubLayoutRun, LayoutAttempts) {
        let attempts = LayoutAttempts::default();
        let finished_runs = Mutex::new(0usize);
        let log = Arc::clone(&attempts);
        let model: layout_runner::StubLayoutRun = Arc::new(move |config| {
            let provider = config
                .acceleration
                .as_ref()
                .map_or(Provider::Auto, |a| a.provider.clone());
            let mut finished = finished_runs.lock().unwrap_or_else(PoisonError::into_inner);
            let run = *finished;
            log.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((run, provider.clone()));
            if provider != Provider::Cpu && fail_off_cpu.get(run).copied().unwrap_or(false) {
                return Err(layout_runner::stub_inference_run_error());
            }
            *finished += 1;
            let (images, detections) = two_page_inputs();
            Ok((
                layout_runner::stub_layout_output(
                    images
                        .into_iter()
                        .map(|image| (*image).clone())
                        .zip(detections)
                        .collect(),
                ),
                None,
            ))
        });
        (model, attempts)
    }

    fn attempts_of(attempts: &LayoutAttempts) -> Vec<(usize, Provider)> {
        attempts.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// The layout stage of the native route runs its real CPU retry, and the formula stage reads
    /// the provider it ended on. The call that hands the provider on sits in the extractor body, so
    /// this test enters at the extractor.
    #[tokio::test]
    #[serial]
    async fn native_extraction_reads_the_provider_its_layout_cpu_retry_ended_on() {
        begin();
        let mut config = config(None, None);
        config.ocr_mode = crate::OcrMode::Auto;
        config.ocr = None;
        config.use_layout_for_markdown = true;
        // A page of native text: its first line lies inside the first formula region of `inputs()`, so the
        // native formula pass (and no OCR route) reads it.
        let content = build_two_page_text_pdf();

        let (model, attempts) = layout_model(vec![true]);
        // A platform where the layout model starts on the configured provider, so that it can retry on CPU. On
        // macOS it starts on CPU for an automatic provider and has no retry. ~keep
        let result = layout_runner::STUB_RTDETR_CPU_FOR_AUTO
            .scope(
                false,
                layout_runner::STUB_LAYOUT_RUN.scope(
                    model,
                    PdfExtractor::new().extract_core_native(
                        PdfSource::Borrowed(&content),
                        "application/pdf",
                        &config,
                        None,
                    ),
                ),
            )
            .await;
        let doc = result.expect("the native route extracts the document");

        assert_eq!(
            attempts_of(&attempts),
            [(0, Provider::Auto), (0, Provider::Cpu)],
            "the layout stage retried on CPU"
        );
        let reads = calls();
        assert!(
            !reads.is_empty(),
            "the native formula pass read nothing: {:?}",
            doc.processing_warnings
        );
        assert!(
            reads.iter().all(|provider| *provider == Provider::Cpu),
            "{reads:?} {:?}",
            doc.processing_warnings
        );
        assert!(
            formula_warnings(&doc.processing_warnings).is_empty(),
            "{:?}",
            doc.processing_warnings
        );
    }

    /// With both acceleration settings unset, the formulas of a native PDF read on the provider the
    /// configuration names, on every platform. On macOS the RT-DETR model runs on CPU for an automatic
    /// provider; that choice is for the layout model alone and does not move the formulas. The test stands in
    /// for macOS with `STUB_RTDETR_CPU_FOR_AUTO`: its layout run ends on CPU with no retry.
    #[tokio::test]
    #[serial]
    async fn native_extraction_keeps_the_configured_provider_when_the_layout_model_runs_on_cpu_for_auto() {
        begin();
        let mut config = config(None, None);
        config.ocr_mode = crate::OcrMode::Auto;
        config.ocr = None;
        config.use_layout_for_markdown = true;
        let content = build_two_page_text_pdf();

        let (model, attempts) = layout_model(vec![false]);
        let result = layout_runner::STUB_RTDETR_CPU_FOR_AUTO
            .scope(
                true,
                layout_runner::STUB_LAYOUT_RUN.scope(
                    model,
                    PdfExtractor::new().extract_core_native(
                        PdfSource::Borrowed(&content),
                        "application/pdf",
                        &config,
                        None,
                    ),
                ),
            )
            .await;
        let doc = result.expect("the native route extracts the document");

        assert_eq!(
            attempts_of(&attempts),
            [(0, Provider::Cpu)],
            "the layout model ran on CPU at once, with no retry"
        );
        let reads = calls();
        assert!(
            !reads.is_empty(),
            "the native formula pass read nothing: {:?}",
            doc.processing_warnings
        );
        assert!(
            reads.iter().all(|provider| *provider == Provider::Auto),
            "{reads:?} {:?}",
            doc.processing_warnings
        );
    }

    /// The same two-page PDF with its second page turned, so the Markdown layout run cannot feed OCR.
    fn pdf_with_a_turned_second_page() -> Vec<u8> {
        let mut document = lopdf::Document::load_mem(&build_two_page_text_pdf()).expect("the fixture parses");
        let page_id = *document.get_pages().get(&2).expect("the fixture has a second page");
        document
            .get_object_mut(page_id)
            .and_then(lopdf::Object::as_dict_mut)
            .expect("the page is a dictionary")
            .set("Rotate", 90i64);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).expect("the fixture serializes");
        bytes
    }

    /// A mixed PDF: page 1 keeps its native text and page 2 is read by OCR. The Markdown layout run and the
    /// layout run of the OCR pass end on different providers, because `fail_off_cpu` fails the automatic
    /// provider in one of them. Each page's formulas must read on the provider that the layout run of its own
    /// input ended on: the Markdown run for page 1, the OCR run for page 2.
    async fn assert_each_page_reads_the_provider_of_its_own_layout_run(
        fail_off_cpu: [bool; 2],
        rtdetr_cpu_for_auto: bool,
        expected_attempts: &[(usize, Provider)],
        native_page: Provider,
        ocr_page: Provider,
    ) {
        begin();
        let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(Backend)]);
        let mut config = config(None, None).with_plugin_set(plugins);
        config.ocr_mode = crate::OcrMode::ForcePages { pages: vec![2] };
        config.use_cache = false;
        config.use_layout_for_markdown = true;
        config.ocr = Some(crate::core::config::OcrConfig {
            backend: BACKEND.to_string(),
            ..Default::default()
        });
        let content = pdf_with_a_turned_second_page();

        let (model, attempts) = layout_model(fail_off_cpu.to_vec());
        let result = layout_runner::STUB_RTDETR_CPU_FOR_AUTO
            .scope(
                rtdetr_cpu_for_auto,
                layout_runner::STUB_LAYOUT_RUN.scope(
                    model,
                    PdfExtractor::new().extract_core_native(
                        PdfSource::Borrowed(&content),
                        "application/pdf",
                        &config,
                        None,
                    ),
                ),
            )
            .await;
        let doc = result.expect("the mixed route extracts the document");

        assert_eq!(
            attempts_of(&attempts),
            expected_attempts,
            "two layout runs, one on each provider"
        );
        let warnings = &doc.processing_warnings;
        assert_eq!(
            calls_of_page(MARK),
            [native_page.clone(), native_page],
            "page 1, native: {warnings:?}"
        );
        assert_eq!(
            calls_of_page(SECOND_MARK),
            [ocr_page.clone(), ocr_page],
            "page 2, OCR: {warnings:?}"
        );
    }

    /// The Markdown run retries on CPU; the OCR run keeps the automatic provider.
    #[tokio::test]
    #[serial]
    async fn a_mixed_pdf_reads_native_pages_on_the_markdown_run_cpu_retry_and_ocr_pages_on_their_own_run() {
        assert_each_page_reads_the_provider_of_its_own_layout_run(
            [true, false],
            false,
            &[(0, Provider::Auto), (0, Provider::Cpu), (1, Provider::Auto)],
            Provider::Cpu,
            Provider::Auto,
        )
        .await;
    }

    /// The OCR run retries on CPU; the Markdown run keeps the automatic provider.
    #[tokio::test]
    #[serial]
    async fn a_mixed_pdf_reads_ocr_pages_on_the_ocr_run_cpu_retry_and_native_pages_on_the_markdown_run() {
        assert_each_page_reads_the_provider_of_its_own_layout_run(
            [false, true],
            false,
            &[(0, Provider::Auto), (1, Provider::Auto), (1, Provider::Cpu)],
            Provider::Auto,
            Provider::Cpu,
        )
        .await;
    }

    /// On macOS the RT-DETR model runs on CPU for an automatic provider, in the Markdown run and in the run
    /// of the OCR pages alike. That choice is for the layout model alone: the formulas of both pages keep the
    /// provider the configuration names. The test stands in for macOS with `STUB_RTDETR_CPU_FOR_AUTO`.
    #[tokio::test]
    #[serial]
    async fn a_mixed_pdf_keeps_ocr_page_formulas_on_the_configured_provider_when_rtdetr_runs_on_cpu_for_auto() {
        assert_each_page_reads_the_provider_of_its_own_layout_run(
            [false, false],
            true,
            &[(0, Provider::Cpu), (1, Provider::Cpu)],
            Provider::Auto,
            Provider::Auto,
        )
        .await;
    }

    /// The whole-document OCR route runs its own layout run. When that run ends on CPU after its own retry,
    /// the formulas of every page read on CPU, and a read that works adds no warning. The call that hands
    /// the provider on sits in the route's body, so the test enters at the route with no layout inputs.
    #[tokio::test]
    #[serial]
    async fn a_whole_document_route_reads_the_provider_its_own_layout_cpu_retry_ended_on() {
        begin();
        let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(Backend)]);
        let mut config = config(None, None).with_plugin_set(plugins);
        config.ocr.as_mut().expect("the route needs OCR").backend = BACKEND.to_string();

        let (model, attempts) = layout_model(vec![true]);
        // A platform where the layout model starts on the configured provider, so that it can retry on CPU. ~keep
        let out = layout_runner::STUB_RTDETR_CPU_FOR_AUTO
            .scope(
                false,
                layout_runner::STUB_LAYOUT_RUN.scope(
                    model,
                    run_ocr_with_layout(&fixture(), &config, None, None, None, None, None),
                ),
            )
            .await
            .expect("the whole-document route reads the page");

        assert_eq!(
            attempts_of(&attempts),
            [(0, Provider::Auto), (0, Provider::Cpu)],
            "the route's own layout run retried on CPU"
        );
        let mut warnings = out.document.map(|doc| doc.processing_warnings).unwrap_or_default();
        warnings.extend(out.layout_render_warnings);
        assert_eq!(calls(), vec![Provider::Cpu; 4], "{warnings:?}");
        assert!(formula_warnings(&warnings).is_empty(), "{warnings:?}");
    }
}

/// Hidden-layer recovery with layout detection uses the configured layout once and keeps the
/// layout structure on the recovered page, whether the native Markdown pass ran layout or not.
#[cfg(all(
    test,
    feature = "pdf",
    feature = "ocr",
    feature = "layout-detection",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]
mod hidden_layer_recovery_layout_tests {
    use super::super::PdfExtractor;
    use super::super::PdfSource;
    use super::super::layout_runner;
    use crate::core::config::layout::{LayoutDetectionConfig, TableModel};
    use crate::core::config::{ExtractionConfig, OcrConfig, OutputFormat};
    use crate::layout::{BBox, DetectionResult, LayoutClass, LayoutDetection};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, PoisonError};

    static LAYOUT_RUNS: AtomicUsize = AtomicUsize::new(0);
    static LOCK: Mutex<()> = Mutex::new(());

    const CCITT_PARTIAL: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/ocr/hidden_layer_ccitt_2425/ccitt-partial.pdf"
    ));
    const HEADING_TABLE: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/ocr/detached_heading_frame_2497/heading-table-0.pdf"
    ));
    const CELLS: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/ocr/detached_heading_frame_2497/cells.json"
    ));
    const HEADING: &str = "Cedar Company Ledger Summary For The March Quarter Report 2026";

    fn rendered_page_of(pdf: &[u8]) -> image::RgbImage {
        let doc = xberg_native_pdf::PdfDocument::from_bytes(pdf.to_vec()).expect("fixture opens");
        let page = xberg_native_pdf::rendering::render_page(
            &doc,
            0,
            &xberg_native_pdf::rendering::RenderOptions::with_dpi(150),
        )
        .expect("fixture renders");
        image::load_from_memory(&page.data)
            .expect("rendered PNG decodes")
            .into_rgb8()
    }

    fn rendered_page() -> image::RgbImage {
        rendered_page_of(CCITT_PARTIAL)
    }

    /// The pinned heading-and-table scan with a partial invisible text layer over it.
    fn partial_heading_table_pdf() -> Vec<u8> {
        use lopdf::{Document, dictionary};
        let mut pdf = Document::load_mem(HEADING_TABLE).expect("heading-table fixture parses");
        let font = pdf.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
            "Encoding" => "WinAnsiEncoding",
        });
        let page_id = *pdf.get_pages().get(&1).expect("one page");
        let resources = pdf
            .get_object_mut(page_id)
            .expect("page object")
            .as_dict_mut()
            .expect("page dictionary")
            .get_mut(b"Resources")
            .expect("page resources")
            .as_dict_mut()
            .expect("resources dictionary");
        resources.set("Font", dictionary! { "F1" => font });
        let [content_id] = <[_; 1]>::try_from(pdf.get_page_contents(page_id)).expect("one content stream");
        let hidden = format!(
            "BT /F1 10 Tf 3 Tr\n\
             1 0 0 1 30 742 Tm ({HEADING}) Tj\n\
             1 0 0 1 30 700 Tm (Supplies 100 41,190 87,678 81,333 Taxes 101 27,094 58,490 89,157) Tj\n\
             ET\n"
        );
        let stream = pdf
            .get_object_mut(content_id)
            .expect("content object")
            .as_stream_mut()
            .expect("content stream");
        let mut content = stream.content.clone();
        content.extend_from_slice(hidden.as_bytes());
        stream.set_content(content);
        let mut bytes = Vec::new();
        pdf.save_to(&mut bytes).expect("synthetic scan serializes");
        bytes
    }

    fn heading_detection() -> DetectionResult {
        DetectionResult::new(
            1275,
            1650,
            vec![LayoutDetection::new(
                LayoutClass::Title,
                0.99,
                BBox::new(110.0, 95.0, 900.0, 155.0),
            )],
        )
    }

    fn layout_model() -> layout_runner::StubLayoutRun {
        Arc::new(move |_| {
            LAYOUT_RUNS.fetch_add(1, Ordering::SeqCst);
            Ok((
                layout_runner::stub_layout_output(vec![(rendered_page(), heading_detection())]),
                None,
            ))
        })
    }

    fn heading_table_layout_model() -> layout_runner::StubLayoutRun {
        let rendered = rendered_page_of(&partial_heading_table_pdf());
        Arc::new(move |_| {
            LAYOUT_RUNS.fetch_add(1, Ordering::SeqCst);
            Ok((
                layout_runner::stub_layout_output(vec![(rendered.clone(), heading_detection())]),
                None,
            ))
        })
    }

    fn config(use_layout_for_markdown: bool) -> ExtractionConfig {
        ExtractionConfig {
            use_cache: false,
            ocr: Some(OcrConfig::default()),
            output_format: OutputFormat::Markdown,
            layout: Some(LayoutDetectionConfig {
                table_model: TableModel::Disabled,
                ..Default::default()
            }),
            use_layout_for_markdown,
            ..Default::default()
        }
    }

    async fn recover(use_layout_for_markdown: bool) -> (String, usize) {
        LAYOUT_RUNS.store(0, Ordering::SeqCst);
        let config = config(use_layout_for_markdown);
        let model = layout_model();
        let document = layout_runner::STUB_LAYOUT_RUN
            .scope(
                model,
                PdfExtractor::new().extract_core_native(
                    PdfSource::Borrowed(CCITT_PARTIAL),
                    "application/pdf",
                    &config,
                    None,
                ),
            )
            .await
            .expect("the hidden layer recovers");
        let content = crate::rendering::render_markdown(&document);
        let runs = LAYOUT_RUNS.load(Ordering::SeqCst);
        (content, runs)
    }

    fn on_test_stack(future: impl std::future::Future<Output = ()> + Send + 'static) {
        const STACK_BYTES: usize = 32 * 1024 * 1024;
        std::thread::Builder::new()
            .stack_size(STACK_BYTES)
            .spawn(move || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("test runtime builds")
                    .block_on(future);
            })
            .expect("test thread starts")
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
    }

    #[test]
    #[serial_test::serial]
    fn layout_runs_once_and_its_heading_reaches_a_probe_recovered_page() {
        let _guard = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        on_test_stack(async {
            let (content, runs) = recover(false).await;
            assert_eq!(runs, 1, "the probe runs the configured layout once");
            assert_eq!(
                content.split_whitespace().filter(|word| *word != "#").count(),
                81,
                "{content:?}"
            );
            assert!(
                content
                    .lines()
                    .any(|line| line.starts_with("# ") && line.contains("Heading")),
                "the recovered page keeps its layout heading: {content:?}"
            );
        });
    }

    #[test]
    #[serial_test::serial]
    fn native_layout_inputs_are_reused_without_a_second_layout_run() {
        let _guard = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        on_test_stack(async {
            let (content, runs) = recover(true).await;
            assert_eq!(runs, 1, "native layout inputs are reused by the probe");
            assert_eq!(
                content.split_whitespace().filter(|word| *word != "#").count(),
                81,
                "{content:?}"
            );
            assert!(
                content
                    .lines()
                    .any(|line| line.starts_with("# ") && line.contains("Heading")),
                "the recovered page keeps its layout heading: {content:?}"
            );
        });
    }

    #[test]
    #[serial_test::serial]
    fn heading_table_structured_keep_page_runs_layout_once() {
        let _guard = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        on_test_stack(async {
            LAYOUT_RUNS.store(0, Ordering::SeqCst);
            let mut config = config(false);
            config.pages = Some(crate::core::config::PageConfig {
                extract_pages: true,
                ..Default::default()
            });
            let pdf = partial_heading_table_pdf();
            let document = layout_runner::STUB_LAYOUT_RUN
                .scope(
                    heading_table_layout_model(),
                    PdfExtractor::new().extract_core_native(
                        PdfSource::Borrowed(&pdf),
                        "application/pdf",
                        &config,
                        None,
                    ),
                )
                .await
                .expect("the hidden layer recovers");
            let runs = LAYOUT_RUNS.load(Ordering::SeqCst);
            let content = crate::rendering::render_markdown(&document);
            assert_eq!(
                runs, 1,
                "the structured keep-page read reuses the probe's layout: {content:?}"
            );
            let expected: Vec<Vec<String>> = serde_json::from_str(CELLS).expect("cells oracle");
            let expected_words = HEADING
                .split_whitespace()
                .chain(expected.iter().flatten().flat_map(|cell| cell.split_whitespace()))
                .collect::<Vec<_>>();
            assert_eq!(expected_words.len(), 470);
            assert_eq!(
                content
                    .split_whitespace()
                    .filter(|word| !matches!(*word, "#" | "|" | "---"))
                    .collect::<Vec<_>>(),
                expected_words
            );
            assert!(content.contains(HEADING), "{content:?}");
            let [table] = document.tables.as_slice() else {
                panic!("one OCR table survives: {content:?}");
            };
            assert_eq!(table.cells, expected);
            assert!(
                content.contains("| Supplies 100 | 41,190 | 87,678 | 81,333 | Taxes 101 | 27,094 | 58,490 | 89,157 |"),
                "{content:?}"
            );
        });
    }

    #[test]
    fn layout_inputs_for_pages_keep_placeholders_outside_the_selected_pages() {
        let images = vec![
            Arc::new(image::RgbImage::new(4, 4)),
            Arc::new(image::RgbImage::new(8, 8)),
        ];
        let detections = vec![
            DetectionResult::new(4, 4, Vec::new()),
            DetectionResult::new(8, 8, Vec::new()),
        ];
        let (prepared_images, prepared_detections) =
            super::super::ocr::prepare_layout_inputs_for_pages(&images, &detections, &[2])
                .expect("the selected page prepares");
        assert_eq!(
            prepared_images.iter().map(|image| image.width()).collect::<Vec<_>>(),
            vec![0, 8]
        );
        assert_eq!(
            prepared_detections
                .iter()
                .map(|detection| detection.page_width)
                .collect::<Vec<_>>(),
            vec![0, 8]
        );
        assert!(super::super::ocr::prepare_layout_inputs_for_pages(&images, &detections, &[]).is_none());
    }
}

#[cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]
mod inline_image_alpha {
    use super::*;
    use crate::core::config::OcrConfig;
    use crate::extraction::image_ocr::test_support::{
        PIXELS_BACKEND_NAME, PixelsBackend, SHAPED_PIXELS_FLATTENED, shaped_png,
    };

    /// The inline-image route hands the backend a transparent image composited onto a
    /// background, not the raw RGBA a backend reads without its alpha.
    #[tokio::test]
    async fn an_inline_image_reaches_ocr_composited_onto_a_background() {
        let backend = std::sync::Arc::new(PixelsBackend::default());
        let plugins = crate::plugins::set::PluginSet::with_ocr_backends([backend.clone()]);
        let config = ExtractionConfig {
            ocr: Some(OcrConfig {
                backend: PIXELS_BACKEND_NAME.into(),
                ..Default::default()
            }),
            ..Default::default()
        }
        .with_plugin_set(plugins.clone());
        let mut images = [crate::types::ExtractedImage {
            data: bytes::Bytes::from(shaped_png()),
            format: std::borrow::Cow::Borrowed("png"),
            ..Default::default()
        }];

        let outcome = apply_inline_image_ocr(&mut images, &config).await;
        outcome.expect("inline image OCR");

        let read = images[0].ocr_result.as_ref().expect("ocr result");
        assert_eq!(read.content, SHAPED_PIXELS_FLATTENED);
    }

    /// Issue #4868: a content-bearing transparent image with dark labels whose hidden pixels are
    /// stored as black reaches OCR composited onto white, so the labels stay visible.
    #[tokio::test]
    async fn a_content_bearing_transparent_image_reaches_ocr_on_white() {
        let backend = std::sync::Arc::new(PixelsBackend::default());
        let plugins = crate::plugins::set::PluginSet::with_ocr_backends([backend]);
        let mut picture = image::RgbaImage::from_pixel(3, 1, image::Rgba([0, 0, 0, 0]));
        picture.put_pixel(0, 0, image::Rgba([10, 20, 30, 255]));
        picture.put_pixel(1, 0, image::Rgba([40, 50, 60, 128]));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(picture)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .expect("encode PNG");
        let config = ExtractionConfig {
            ocr: Some(OcrConfig {
                backend: PIXELS_BACKEND_NAME.into(),
                ..Default::default()
            }),
            ..Default::default()
        }
        .with_plugin_set(plugins.clone());
        let mut images = [crate::types::ExtractedImage {
            data: bytes::Bytes::from(png),
            format: std::borrow::Cow::Borrowed("png"),
            ..Default::default()
        }];

        let outcome = apply_inline_image_ocr(&mut images, &config).await;
        outcome.expect("inline image OCR");

        let read = images[0].ocr_result.as_ref().expect("ocr result");
        assert_eq!(read.content, "[10, 20, 30, 147, 152, 157, 255, 255, 255]");
    }
}

/// #3969: pages 3 5 6 under a root `/Count 4`, with page 13 outside the tree when `orphan`.
#[cfg(feature = "pdf")]
fn overstated_count_pdf(orphan: bool) -> Vec<u8> {
    let words = [
        (3, 4, "alpha bravo charlie delta"),
        (5, 7, "echo foxtrot golf hotel"),
        (6, 8, "india juliet kilo lima"),
        (13, 16, "uniform victor whiskey xray"),
    ];
    let mut objects = std::collections::BTreeMap::from([
        (1, "<< /Type /Catalog /Pages 2 0 R >>".to_string()),
        (2, "<< /Type /Pages /Kids [3 0 R 5 0 R 6 0 R] /Count 4 >>".to_string()),
        (9, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string()),
    ]);
    for (page, contents, text) in words.into_iter().take(if orphan { 4 } else { 3 }) {
        let stream = format!("BT /F1 18 Tf 72 700 Td ({text}) Tj ET");
        objects.insert(
            page,
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {contents} 0 R \
                 /Resources << /Font << /F1 9 0 R >> >> >>"
            ),
        );
        objects.insert(
            contents,
            format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()),
        );
    }
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = std::collections::HashMap::new();
    for (number, body) in &objects {
        offsets.insert(*number, pdf.len());
        pdf.extend_from_slice(format!("{number} 0 obj\n{body}\nendobj\n").as_bytes());
    }
    let xref_at = pdf.len();
    let size = objects.keys().max().unwrap() + 1;
    pdf.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for number in 1..size {
        match offsets.get(&number) {
            Some(offset) => pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes()),
            None => pdf.extend_from_slice(b"0000000000 65535 f \n"),
        }
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref_at}\n%%EOF\n").as_bytes());
    pdf
}

/// #3969: a root `/Count` larger than its `/Kids` hold no longer fails the extraction: the
/// listed pages extract, and a page object outside the tree follows them.
#[tokio::test]
#[cfg(feature = "pdf")]
async fn overstated_page_tree_count_extracts_the_listed_pages_then_the_orphan() {
    for (orphan, expected) in [(true, 4), (false, 3)] {
        let result = PdfExtractor::new()
            .extract_content(
                &overstated_count_pdf(orphan),
                "application/pdf",
                &ExtractionConfig::default(),
            )
            .await
            .unwrap_or_else(|error| panic!("orphan={orphan}: extraction must succeed: {error}"));
        let content = crate::extraction::derive::derive_extraction_result(
            result,
            false,
            crate::core::config::OutputFormat::Plain,
        )
        .content;
        let phrases = [
            "alpha bravo charlie delta",
            "echo foxtrot golf hotel",
            "india juliet kilo lima",
            "uniform victor whiskey xray",
        ];
        for (index, phrase) in phrases.iter().enumerate() {
            assert_eq!(
                content.contains(phrase),
                index < expected,
                "orphan={orphan}: {phrase:?} in {content:?}"
            );
        }
    }
}

/// `formula_model` is ignored without the `formula-recognition` feature, so it must not cut native
/// paragraphs at formula regions there either.
#[cfg(feature = "layout-detection")]
#[test]
fn formula_model_counts_only_where_formula_recognition_is_compiled_in() {
    let config = ExtractionConfig {
        layout: Some(crate::core::config::LayoutDetectionConfig {
            formula_model: Some(crate::core::config::layout::FormulaModel::LatexOcr),
            ..Default::default()
        }),
        ..Default::default()
    };

    assert_eq!(formula_model_configured(&config), cfg!(feature = "formula-recognition"));
    assert!(!formula_model_configured(&ExtractionConfig::default()));
}

const OBJECT_STREAM_PDF: &[u8] = include_bytes!("../../../tests/fixtures/pdf/encrypted_objstm_three_pages.pdf");

/// A three-page PDF whose page tree sits in encrypted object streams with an empty user
/// password, so counting it still requires authenticating with the empty password.
fn empty_user_object_stream_pdf() -> Vec<u8> {
    use base64::Engine as _;
    const BASE64: &str = concat!(
        "JVBERi0xLjcKJb/3ov4KMSAwIG9iago8PCAvRXh0ZW5zaW9ucyA8PCAvQURCRSA8PCAvQmFzZVZlcnNpb24gLzEuNyAvRXh0ZW5z",
        "aW9uTGV2ZWwgOCA+PiA+PiAvUGFnZXMgMyAwIFIgL1R5cGUgL0NhdGFsb2cgPj4KZW5kb2JqCjIgMCBvYmoKPDwgL1R5cGUgL09i",
        "alN0bSAvTGVuZ3RoIDE5MiAvRmlsdGVyIC9GbGF0ZURlY29kZSAvTiA0IC9GaXJzdCAyMSA+PgpzdHJlYW0Krztrxo5UIiFwwvhs",
        "qff+SfFumQjtfvg707U603f0H7ruRWmnffTeDEgnE7b75cEURqPwvIFd8VdbmX/DNpGXJYCxgKWi0MRz2OMVTbIUf8c+kog11Kgd",
        "gYBqlweWEIWqSV1mL5c9rJJU3+G6vPIejWM7kGrCLOVHjeIaoW7eoRn9xFkyQG5XmKpn2g5sTJNJFM5nRO4Ie9eh7bvwDA4qhr5D",
        "hAZR7UFyhWi88HK0kZVg2dyYdZpaVCLW3m94PtxMZW5kc3RyZWFtCmVuZG9iago3IDAgb2JqCjw8IC9GaWx0ZXIgL0ZsYXRlRGVj",
        "b2RlIC9MZW5ndGggODAgPj4Kc3RyZWFtCpku9MzrTq89qhlMg242Wt7ZGbHaDWFuYHwCB7yTthGQB/V3XwMgqRb2FHHH0NBFqwAV",
        "Us62SdfUsyae5DeYrIig+ziWZdO/ZswbKXFvCpiCZW5kc3RyZWFtCmVuZG9iago4IDAgb2JqCjw8IC9DRiA8PCAvU3RkQ0YgPDwg",
        "L0F1dGhFdmVudCAvRG9jT3BlbiAvQ0ZNIC9BRVNWMyAvTGVuZ3RoIDMyID4+ID4+IC9GaWx0ZXIgL1N0YW5kYXJkIC9MZW5ndGgg",
        "MjU2IC9PIDw3ZjhiYWQyMjA4ZTVjNWZhMTQ3NTUyNTUyZDc5N2IyMjdiNjA2YjlhMDUzNmE3ZDQxMTk1YjMzYjU4ZTkzNjQ2OTEw",
        "ZGVhNzA2YjY5YzZmYjZiNmZkMWVjMWUxOTVkNzA+IC9PRSA8YzgwYTE1NWE2ZDQ1ZjI3ZDhjNGIzODUyODdmNjEwMzNiNDA0OTdi",
        "MmNkZjFjY2I1ZDFlOWQ4YWU4MzVlMTE2Mj4gL1AgLTQgL1Blcm1zIDxjMmIzOWI1OGJjMmE2MTY1OWI3YzgwNWJmNTBmYjQxNz4g",
        "L1IgNiAvU3RtRiAvU3RkQ0YgL1N0ckYgL1N0ZENGIC9VIDwzZjFmM2Y0ZTY2M2JiNGZjNjM3ZjZkZjUzMmI3NmZmZjc4NWU2MTgy",
        "ZWY2NGUyNmMzZjRmOTIyNmJmNWY2NjJkMThmMDE1ZTE0MTBlYmJlMGIyM2MzOTU0YzM3YzY1YWY+IC9VRSA8Nzg3ZDE0MTNlZDA3",
        "ZTY5ZGIwYjFlMzBlOTQ3ODEwODk5NjY2YTg5N2IyNDJiYWQwZmQyN2Y3NTY0NDBmZmZlYz4gL1YgNSA+PgplbmRvYmoKOSAwIG9i",
        "ago8PCAvVHlwZSAvWFJlZiAvTGVuZ3RoIDQyIC9GaWx0ZXIgL0ZsYXRlRGVjb2RlIC9EZWNvZGVQYXJtcyA8PCAvQ29sdW1ucyA0",
        "IC9QcmVkaWN0b3IgMTIgPj4gL1cgWyAxIDIgMSBdIC9Sb290IDEgMCBSIC9TaXplIDEwIC9JRCBbPGYzZjIxZWFkNzEzZTg3YzFj",
        "MGJkYTM3OTE1N2FiZDQ1Pjw0MzJiMzA5MWUzMmM3MGUzNDBjZDRhNGI1MTVhN2JlYj5dIC9FbmNyeXB0IDggMCBSID4+CnN0cmVh",
        "bQp4nGNiAAImRgZ+BiYGhmIQqwHEYmBEIv4zLvnLxMA4DSjBpMwAAEr2BHkKZW5kc3RyZWFtCmVuZG9iagpzdGFydHhyZWYKMTEx",
        "OQolJUVPRgo=",
    );
    base64::engine::general_purpose::STANDARD
        .decode(BASE64)
        .expect("the empty-user-password object-stream fixture is valid base64")
}

fn page_limited_config(max_pages: usize, passwords: Option<Vec<String>>) -> ExtractionConfig {
    ExtractionConfig {
        security_limits: Some(crate::extractors::security::SecurityLimits {
            max_pages: Some(max_pages),
            ..Default::default()
        }),
        pdf_options: Some(crate::core::config::pdf::PdfConfig {
            passwords,
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// A three-page PDF whose page tree sits in encrypted object streams (user password `secret`)
/// has no readable page count until it is authenticated.
#[test]
#[cfg(feature = "pdf")]
fn max_pages_counts_a_page_tree_held_in_encrypted_object_streams() {
    let source = PdfSource::Borrowed(OBJECT_STREAM_PDF);
    let with_password = page_limited_config(2, Some(vec!["wrong".to_string(), "secret".to_string()]));
    assert_eq!(native_page_count(&source, &with_password), Some(3));
    let error = enforce_page_limit(&source, &with_password).expect_err("3 pages exceed max_pages 2");
    assert!(error.to_string().contains("too many pages"), "{error}");
    assert!(
        enforce_page_limit(
            &source,
            &page_limited_config(3, with_password.pdf_options.unwrap().passwords)
        )
        .is_ok()
    );
    let empty_password = empty_user_object_stream_pdf();
    let empty_source = PdfSource::Borrowed(&empty_password);
    let no_passwords = page_limited_config(2, None);
    assert_eq!(native_page_count(&empty_source, &no_passwords), Some(3));
    let error = enforce_page_limit(&empty_source, &no_passwords).expect_err("3 pages exceed max_pages 2");
    assert!(error.to_string().contains("too many pages"), "{error}");
}

#[cfg(all(
    feature = "pdf",
    any(feature = "ocr", feature = "ocr-pipeline", feature = "layout-detection")
))]
#[test]
fn the_reopen_helper_authenticates_an_empty_user_password_without_a_configured_password() {
    let content = bytes::Bytes::from(empty_user_object_stream_pdf());
    let document = crate::pdf::native::PdfReopen {
        passwords: Vec::new(),
        page_limit: None,
        limits: Default::default(),
        shared: None,
    }
    .open(content)
    .expect("the empty user password authenticates");
    assert_eq!(document.page_count().expect("the page tree reads"), 3);
}

/// Explicit layout-page selection counts the encrypted object-stream page tree with the
/// configured passwords before it extracts or enforces `max_pages`.
#[cfg(all(feature = "pdf", feature = "layout-detection"))]
#[tokio::test]
async fn layout_page_selection_counts_a_user_password_object_stream_pdf_with_configured_passwords() {
    use crate::core::layout_pages::{LayoutPageSelection, LayoutPagesExtractor};
    let selection = LayoutPageSelection::new(vec![3]);
    let extractor = PdfExtractor::new();
    let config = |passwords| ExtractionConfig {
        use_cache: false,
        ocr_mode: crate::OcrMode::Disabled,
        pdf_options: Some(crate::core::config::PdfConfig {
            passwords,
            ..Default::default()
        }),
        ..Default::default()
    };
    let document = extractor
        .extract_with_layout_pages(
            OBJECT_STREAM_PDF,
            "application/pdf",
            &config(Some(vec!["wrong".to_string(), "secret".to_string()])),
            &selection,
        )
        .await
        .expect("the configured password counts all three pages");
    assert!(
        !document
            .processing_warnings
            .iter()
            .any(|warning| warning.message.contains("outside the 1-based range")),
        "page 3 is inside the counted three-page range"
    );
    let error = extractor
        .extract_with_layout_pages(OBJECT_STREAM_PDF, "application/pdf", &config(None), &selection)
        .await
        .expect_err("without the password the encrypted page tree cannot be counted");
    assert!(error.to_string().contains("unable to count PDF pages"), "{error}");
}

/// A page count nothing can read fails the limit instead of skipping it.
#[test]
#[cfg(feature = "pdf")]
fn max_pages_rejects_a_document_whose_pages_cannot_be_counted() {
    let source = PdfSource::Borrowed(OBJECT_STREAM_PDF);
    let without_password = page_limited_config(2, None);
    assert_eq!(native_page_count(&source, &without_password), None);
    let error = enforce_page_limit(&source, &without_password).expect_err("an uncountable document must not pass");
    assert!(error.to_string().contains("cannot count the pages"), "{error}");
    let unlimited = ExtractionConfig::default();
    assert!(enforce_page_limit(&source, &unlimited).is_ok());
}

#[cfg(any(paddle_ocr, all(sceptre_ocr, not(target_arch = "wasm32"))))]
#[tokio::test]
async fn a_pdf_extraction_refuses_a_deskewing_ocr_backend_before_reading_the_file() {
    let config = |backend: &str, options: serde_json::Value| ExtractionConfig {
        ocr: Some(crate::core::config::OcrConfig {
            backend: backend.to_string(),
            backend_options: Some(options),
            ..Default::default()
        }),
        ..Default::default()
    };
    let extract = |config: ExtractionConfig| async move {
        PdfExtractor::new()
            .extract_content(b"not a pdf", "application/pdf", &config)
            .await
    };

    let refused = extract(config("sceptre", serde_json::json!({ "deskew": true }))).await;
    let refused_with_paddle = extract(config("paddle-ocr", serde_json::json!({ "deskew": true }))).await;
    let refused_with_alias = extract(config("paddleocr", serde_json::json!({ "deskew": true }))).await;
    let allowed = extract(config("sceptre", serde_json::json!({ "deskew": false }))).await;

    for error in [refused, refused_with_paddle, refused_with_alias] {
        let message = error.expect_err("deskew must be refused for PDF input").to_string();
        assert!(message.contains("deskew is not supported for PDF input"), "{message}");
    }
    let message = allowed.expect_err("not a pdf").to_string();
    assert!(!message.contains("deskew"), "{message}");
}

/// #4577: the deskew refusal depends on the OCR route that runs, not on a backend name
/// sitting in the configuration while OCR is off or another pipeline runs.
#[cfg(any(paddle_ocr, all(sceptre_ocr, not(target_arch = "wasm32"))))]
#[tokio::test]
async fn a_pdf_extraction_does_not_refuse_deskew_when_the_ocr_route_never_reads_it() {
    let on = serde_json::json!({ "deskew": true });
    let configs = [
        serde_json::json!({ "ocr": { "enabled": false, "backend": "paddle-ocr", "backend_options": on } }),
        serde_json::json!({ "disable_ocr": true, "ocr": { "enabled": true, "backend": "paddle-ocr", "backend_options": on } }),
        serde_json::json!({ "ocr_mode": { "mode": "disabled" }, "ocr": { "enabled": true, "backend": "sceptre", "backend_options": on } }),
        serde_json::json!({ "ocr": { "enabled": true, "backend": "paddle-ocr", "backend_options": on,
            "pipeline": { "stages": [ { "backend": "tesseract", "priority": 100 } ] } } }),
        serde_json::json!({ "ocr": { "enabled": true, "backend": "tesseract", "backend_options": on } }),
    ];
    for (index, value) in configs.into_iter().enumerate() {
        let config: ExtractionConfig = serde_json::from_value(value).unwrap();
        let error = PdfExtractor::new()
            .extract_content(b"not a pdf", "application/pdf", &config)
            .await
            .expect_err("non-PDF input must fail to parse");
        assert!(
            matches!(error, crate::XbergError::Parsing { .. }),
            "config {} must reach the parser: {error}",
            index + 1
        );
        assert!(
            !error.to_string().contains("deskew is not supported"),
            "config {} must not refuse deskew: {error}",
            index + 1
        );
    }
}

/// The colour and font of a text run are read only when the document structure is built. A flat
/// extraction output is the same either way, so the output cannot pin the gate: this does.
#[cfg(feature = "pdf")]
#[test]
fn extracts_text_style_follows_include_document_structure() {
    let flat = ExtractionConfig::default();
    assert!(!flat.include_document_structure);
    assert!(!extracts_text_style(&flat));
    let structured = ExtractionConfig {
        include_document_structure: true,
        ..ExtractionConfig::default()
    };
    assert!(extracts_text_style(&structured));
}

#[cfg(feature = "pdf")]
#[tokio::test]
async fn the_configured_content_size_limit_bounds_the_extracted_images() {
    use crate::core::config::PdfConfig;
    use crate::extractors::security::SecurityLimits;
    use crate::pdf::native::images::byte_budget_tests::image_pages_pdf;

    async fn extract(pdf: &[u8], max_content_size: usize) -> crate::types::ExtractedDocument {
        let config = ExtractionConfig {
            ocr_mode: crate::OcrMode::Disabled,
            pdf_options: Some(PdfConfig {
                extract_images: true,
                extract_tables: false,
                ..PdfConfig::default()
            }),
            security_limits: Some(SecurityLimits {
                max_content_size,
                ..SecurityLimits::default()
            }),
            ..ExtractionConfig::default()
        };
        let internal = PdfExtractor::new()
            .extract_content(pdf, "application/pdf", &config)
            .await
            .expect("the extraction must succeed");
        crate::extraction::derive::derive_extraction_result(internal, true, crate::core::config::OutputFormat::Plain)
    }
    fn image_warnings(document: &crate::types::ExtractedDocument) -> Vec<&str> {
        document
            .processing_warnings
            .iter()
            .filter(|warning| warning.source == "pdf_images")
            .map(|warning| warning.message.as_ref())
            .collect()
    }

    let pdf = image_pages_pdf(&[10, 20], &[&[0, 1]]);
    let control = extract(&pdf, SecurityLimits::default().max_content_size).await;
    let images = control.images.as_deref().unwrap_or_default();
    assert_eq!(images.len(), 2, "control: both images extract");
    assert!(image_warnings(&control).is_empty());
    let budget = images[0].data.len() * 3 / 2;

    let limited = extract(&pdf, budget).await;

    assert_eq!(limited.images.as_ref().map(Vec::len), Some(1));
    assert_eq!(
        image_warnings(&limited),
        vec![format!(
            "some images were not extracted: the document's images exceed the {budget}-byte budget"
        )]
    );
}

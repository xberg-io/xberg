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

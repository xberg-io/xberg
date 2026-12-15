//! The body an extractor writes into an admonition reaches DocTags and the document structure
//! as a paragraph child, with its inline formatting, and the internal marker that records it
//! never reaches the public attributes.

use xberg::ExtractionConfig;
use xberg::types::document_structure::{AnnotationKind, NodeContent};

mod helpers;
use helpers::extract_bytes_document;

fn structure_config() -> ExtractionConfig {
    ExtractionConfig {
        include_document_structure: true,
        ..ExtractionConfig::default()
    }
}

fn doctags_config() -> ExtractionConfig {
    ExtractionConfig {
        output_format: xberg::OutputFormat::DocTags,
        ..ExtractionConfig::default()
    }
}

#[tokio::test]
async fn should_move_asciidoc_admonition_formatting_to_its_body() {
    let adoc = b"Intro.\n\nNOTE: Use *bold* here.\n";
    let result = extract_bytes_document(adoc, "text/x-asciidoc", &structure_config())
        .await
        .expect("asciidoc should extract");
    let document = result.document.as_ref().expect("document structure");

    let admonition = document
        .nodes
        .iter()
        .find(|node| matches!(node.content, NodeContent::Admonition { .. }))
        .expect("admonition node");
    assert!(admonition.annotations.is_empty(), "{:?}", admonition.annotations);
    let attributes = admonition.attributes.as_ref().expect("admonition attributes");
    assert_eq!(attributes.len(), 1, "only the kind is public: {attributes:?}");
    assert_eq!(attributes.get("kind").map(String::as_str), Some("note"));

    assert_eq!(admonition.children.len(), 1);
    let body = &document.nodes[admonition.children[0].0 as usize];
    assert_eq!(body.content.text(), Some("Use bold here."));
    assert_eq!(body.attributes, None);
    let annotations: Vec<(u32, u32, bool)> = body
        .annotations
        .iter()
        .map(|a| (a.start, a.end, matches!(a.kind, AnnotationKind::Bold)))
        .collect();
    assert_eq!(annotations, [(4, 8, true)]);
}

/// A DocBook `<title>` is the admonition's title, not the start of its body.
#[cfg(feature = "xml")]
#[tokio::test]
async fn should_keep_a_docbook_admonition_title_out_of_its_body() {
    let docbook = br#"<?xml version="1.0"?><article xmlns="http://docbook.org/ns/docbook"><para>Intro.</para><note><title>Note</title><para>Note</para></note><warning><title>Heads up</title></warning><tip><title>Tip</title>Loose body text.</tip></article>"#;

    let doctags = extract_bytes_document(docbook, "application/docbook+xml", &doctags_config())
        .await
        .expect("docbook should extract");
    assert!(!doctags.content.contains("Note Note"), "{:?}", doctags.content);
    assert_eq!(
        doctags.content.matches("<text>Note</text>").count(),
        2,
        "{:?}",
        doctags.content
    );
    assert_eq!(
        doctags.content.matches("<text>Heads up</text>").count(),
        1,
        "{:?}",
        doctags.content
    );

    let result = extract_bytes_document(docbook, "application/docbook+xml", &structure_config())
        .await
        .expect("docbook should extract");
    let document = result.document.as_ref().expect("document structure");
    let admonitions: Vec<(String, Option<String>, Vec<String>)> = document
        .nodes
        .iter()
        .filter_map(|node| match &node.content {
            NodeContent::Admonition { kind, title } => Some((
                kind.clone(),
                title.clone(),
                node.children
                    .iter()
                    .filter_map(|child| document.nodes[child.0 as usize].content.text().map(str::to_string))
                    .collect(),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(
        admonitions,
        [
            ("note".to_string(), Some("Note".to_string()), vec!["Note".to_string()]),
            ("warning".to_string(), Some("Heads up".to_string()), vec![]),
            (
                "tip".to_string(),
                Some("Tip".to_string()),
                vec!["Loose body text.".to_string()]
            ),
        ]
    );
}

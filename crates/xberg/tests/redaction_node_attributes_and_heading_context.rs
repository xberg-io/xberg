//! Redaction left the number label of a list item in the structured tree's `attributes`, and a
//! Markdown chunker with plain output took its heading hierarchy from text rendered before
//! redaction.

#![cfg(all(feature = "office", feature = "redaction", feature = "chunking"))]

mod helpers;
use helpers::extract_bytes_document_blocking;

use std::io::Write;
use xberg::core::config::redaction::{RedactionConfig, RedactionTerm};
use xberg::core::config::{ChunkerType, ChunkingConfig, OutputFormat};
use xberg::types::document_structure::AnnotationKind;
use xberg::types::redaction::RedactionStrategy;
use xberg::{ExtractedDocument, ExtractionConfig};
use zip::write::{SimpleFileOptions, ZipWriter};

const WORD_MIME_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const PERSON: &str = "Jane Doe";

const NUMBERING_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:abstractNum w:abstractNumId="0">
    <w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="Jane Doe %1)"/></w:lvl>
  </w:abstractNum>
  <w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>
</w:numbering>"#;

fn build_docx(body_xml: &str) -> Vec<u8> {
    let document_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="{W_NS}"><w:body>{body_xml}</w:body></w:document>"#
    );
    let content_types = r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
    <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
    <Default Extension="xml" ContentType="application/xml"/>
    <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
    <Override PartName="/word/numbering.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml"/>
</Types>"#;
    let mut buffer = Vec::new();
    let mut zip = ZipWriter::new(std::io::Cursor::new(&mut buffer));
    let options = SimpleFileOptions::default();
    for (name, xml) in [
        ("[Content_Types].xml", content_types),
        ("word/document.xml", document_xml.as_str()),
        ("word/numbering.xml", NUMBERING_XML),
    ] {
        zip.start_file(name, options).unwrap();
        zip.write_all(xml.as_bytes()).unwrap();
    }
    let _ = zip.finish().unwrap();
    buffer
}

fn redaction() -> Option<RedactionConfig> {
    Some(RedactionConfig {
        strategy: RedactionStrategy::Mask,
        custom_terms: vec![RedactionTerm::labeled("person", PERSON)],
        ..Default::default()
    })
}

fn serialized(doc: &ExtractedDocument) -> String {
    serde_json::to_string(doc).expect("serialize the extraction result")
}

#[test]
fn a_redacted_list_items_number_label_does_not_survive_in_node_attributes() {
    let body = r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>Prices</w:t></w:r></w:p>"#;
    let config = ExtractionConfig {
        use_cache: false,
        include_document_structure: true,
        redaction: redaction(),
        ..Default::default()
    };
    let doc = extract_bytes_document_blocking(&build_docx(body), WORD_MIME_TYPE, &config).expect("extraction");

    let unredacted = ExtractionConfig {
        redaction: None,
        ..config.clone()
    };
    let baseline = extract_bytes_document_blocking(&build_docx(body), WORD_MIME_TYPE, &unredacted).expect("baseline");
    assert!(
        serialized(&baseline).contains(PERSON),
        "the control must carry the term in the tree: {}",
        serialized(&baseline)
    );

    let marker = baseline
        .document
        .as_ref()
        .and_then(|structure| {
            structure
                .nodes
                .iter()
                .find_map(|node| node.attributes.as_ref()?.get("list_marker"))
        })
        .expect("the control has a list_marker attribute");
    assert_eq!(marker, "Jane Doe 1)");

    let redacted_marker = doc
        .document
        .as_ref()
        .and_then(|structure| {
            structure
                .nodes
                .iter()
                .find_map(|node| node.attributes.as_ref()?.get("list_marker"))
        })
        .expect("the redacted tree keeps the list_marker attribute");
    assert!(
        !redacted_marker.contains("Jane") && !redacted_marker.contains("Doe"),
        "{redacted_marker}"
    );

    let json = serialized(&doc);
    assert!(!json.contains("Jane"), "{json}");
    assert!(!json.contains("Doe"), "{json}");
}

fn assert_chunk_metadata_omits(doc: &ExtractedDocument, needles: &[&str]) {
    for chunk in doc.chunks.as_ref().expect("chunks were requested") {
        for text in chunk.metadata.heading_path.iter().chain(
            chunk
                .metadata
                .heading_context
                .iter()
                .flat_map(|context| context.headings.iter().map(|heading| &heading.text)),
        ) {
            for needle in needles {
                assert!(!text.contains(needle), "chunk heading metadata: {text}");
            }
        }
    }
}

#[test]
fn a_markdown_chunker_with_plain_output_does_not_take_heading_context_from_unredacted_text() {
    let markdown = format!("# Contact {PERSON}\n\nThe body of the section.\n");
    for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let config = ExtractionConfig {
            use_cache: false,
            output_format: output_format.clone(),
            redaction: redaction(),
            chunking: Some(ChunkingConfig {
                chunker_type: ChunkerType::Markdown,
                ..Default::default()
            }),
            ..Default::default()
        };
        let doc = extract_bytes_document_blocking(markdown.as_bytes(), "text/markdown", &config).expect("extraction");

        let chunks = doc.chunks.as_ref().expect("chunks were requested");
        assert!(!chunks.is_empty(), "{output_format}: no chunks");
        assert_chunk_metadata_omits(&doc, &["Jane", "Doe"]);
        if output_format == OutputFormat::Plain {
            assert!(
                chunks.iter().all(|chunk| {
                    chunk.metadata.heading_context.is_none() && chunk.metadata.heading_path.is_empty()
                }),
                "{output_format}: {:?}",
                chunks
                    .iter()
                    .map(|chunk| (&chunk.metadata.heading_context, &chunk.metadata.heading_path))
                    .collect::<Vec<_>>()
            );
        }
        let json = serialized(&doc);
        assert!(!json.contains("Jane"), "{output_format}: {json}");
        assert!(!json.contains("Doe"), "{output_format}: {json}");
    }
}

#[test]
fn a_link_annotation_url_and_title_are_redacted_in_the_structured_tree() {
    let markdown = "See [the link](https://example.com/SecretName \"SecretName\").\n";
    let config = ExtractionConfig {
        use_cache: false,
        include_document_structure: true,
        redaction: Some(RedactionConfig {
            strategy: RedactionStrategy::Mask,
            custom_terms: vec![RedactionTerm::labeled("id", "SecretName")],
            ..Default::default()
        }),
        ..Default::default()
    };
    let baseline = extract_bytes_document_blocking(
        markdown.as_bytes(),
        "text/markdown",
        &ExtractionConfig {
            redaction: None,
            ..config.clone()
        },
    )
    .expect("baseline");
    let baseline_link = baseline
        .document
        .as_ref()
        .and_then(|structure| {
            structure
                .nodes
                .iter()
                .flat_map(|node| &node.annotations)
                .find_map(|annotation| match &annotation.kind {
                    AnnotationKind::Link { url, title } => Some((url.clone(), title.clone())),
                    _ => None,
                })
        })
        .expect("the control has a link annotation");
    assert!(baseline_link.0.contains("SecretName"), "{baseline_link:?}");
    assert_eq!(baseline_link.1.as_deref(), Some("SecretName"));

    let doc = extract_bytes_document_blocking(markdown.as_bytes(), "text/markdown", &config).expect("extraction");
    let link = doc
        .document
        .as_ref()
        .and_then(|structure| {
            structure
                .nodes
                .iter()
                .flat_map(|node| &node.annotations)
                .find_map(|annotation| match &annotation.kind {
                    AnnotationKind::Link { url, title } => Some((url.clone(), title.clone())),
                    _ => None,
                })
        })
        .expect("the redacted tree keeps the link annotation");
    assert!(!link.0.contains("SecretName"), "{link:?}");
    assert!(
        !link.1.as_deref().is_some_and(|title| title.contains("SecretName")),
        "{link:?}"
    );
    let json = serialized(&doc);
    assert!(!json.contains("SecretName"), "{json}");
}

#[test]
fn an_annotation_only_redaction_drops_pre_redaction_chunk_headings() {
    let markdown = "# Safe heading\n\nSee [the link](https://example.com/SecretName \"SecretName\").\n";
    let mut config = plain_markdown_chunking(Some(RedactionConfig {
        strategy: RedactionStrategy::Mask,
        custom_terms: vec![RedactionTerm::labeled("id", "SecretName")],
        ..Default::default()
    }));
    config.include_document_structure = true;
    let doc = extract_bytes_document_blocking(markdown.as_bytes(), "text/markdown", &config).expect("extraction");

    assert!(
        doc.redaction_report
            .as_ref()
            .is_some_and(|report| report.total_redacted > 0),
        "the control must mask the annotation: {:?}",
        serialized(&doc)
    );
    assert!(
        !doc.content.contains("SecretName"),
        "content was not part of the hit: {}",
        doc.content
    );
    let json = serialized(&doc);
    assert!(!json.contains("SecretName"), "{json}");
    let chunks = doc.chunks.as_ref().expect("chunks were requested");
    assert!(
        chunks
            .iter()
            .all(|chunk| { chunk.metadata.heading_context.is_none() && chunk.metadata.heading_path.is_empty() }),
        "{:?}",
        chunks
            .iter()
            .map(|chunk| (&chunk.metadata.heading_context, &chunk.metadata.heading_path))
            .collect::<Vec<_>>()
    );
}

#[test]
fn a_redacted_heading_leaves_no_term_in_any_output_format_with_chunking_and_structure() {
    let body = r#"<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Contact Jane Doe</w:t></w:r></w:p><w:p><w:r><w:t>The body of the section.</w:t></w:r></w:p>"#;
    for output_format in [
        OutputFormat::Plain,
        OutputFormat::Markdown,
        OutputFormat::Djot,
        OutputFormat::Html,
    ] {
        for chunker_type in [ChunkerType::Text, ChunkerType::Markdown] {
            let config = ExtractionConfig {
                use_cache: false,
                include_document_structure: true,
                output_format: output_format.clone(),
                redaction: redaction(),
                chunking: Some(ChunkingConfig {
                    chunker_type,
                    ..Default::default()
                }),
                ..Default::default()
            };
            let doc = extract_bytes_document_blocking(&build_docx(body), WORD_MIME_TYPE, &config).expect("extraction");

            assert!(doc.chunks.as_ref().is_some_and(|chunks| !chunks.is_empty()));
            assert_chunk_metadata_omits(&doc, &["Jane", "Doe"]);
            if output_format == OutputFormat::Plain {
                assert!(
                    doc.chunks.as_ref().is_some_and(|chunks| chunks.iter().all(|chunk| {
                        chunk.metadata.heading_context.is_none() && chunk.metadata.heading_path.is_empty()
                    })),
                    "{output_format}/{chunker_type:?} kept headings: {:?}",
                    doc.chunks
                );
            }
            let json = serialized(&doc);
            assert!(!json.contains("Jane"), "{output_format}/{chunker_type:?}: {json}");
            assert!(!json.contains("Doe"), "{output_format}/{chunker_type:?}: {json}");
        }
    }
}

fn plain_markdown_chunking(redaction: Option<RedactionConfig>) -> ExtractionConfig {
    ExtractionConfig {
        use_cache: false,
        output_format: OutputFormat::Plain,
        redaction,
        chunking: Some(ChunkingConfig {
            chunker_type: ChunkerType::Markdown,
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn heading_paths(doc: &ExtractedDocument) -> Vec<Vec<String>> {
    doc.chunks
        .as_ref()
        .expect("chunks were requested")
        .iter()
        .map(|chunk| chunk.metadata.heading_path.clone())
        .collect()
}

/// A term the matcher finds in the content may be escaped in the heading source (`jane\_doe`), so
/// the source is not redacted: once anything was masked, chunk headings are dropped.
#[test]
fn an_escaped_term_in_a_heading_does_not_reach_the_chunk_headings() {
    let markdown = "# Contact jane_doe@example.com\n\nThe body of the section.\n";
    let config = plain_markdown_chunking(Some(RedactionConfig {
        strategy: RedactionStrategy::Mask,
        ..Default::default()
    }));
    let doc = extract_bytes_document_blocking(markdown.as_bytes(), "text/markdown", &config).expect("extraction");

    assert!(
        doc.redaction_report
            .as_ref()
            .is_some_and(|report| report.total_redacted > 0),
        "the control must mask the address: {:?}",
        doc.content
    );
    let json = serialized(&doc);
    assert!(!json.contains("jane"), "{json}");
    assert!(!json.contains("example.com"), "{json}");
    assert!(
        heading_paths(&doc).iter().all(Vec::is_empty),
        "{:?}",
        heading_paths(&doc)
    );
    assert!(
        doc.chunks
            .as_ref()
            .is_some_and(|chunks| chunks.iter().all(|chunk| chunk.metadata.heading_context.is_none())),
        "{:?}",
        doc.chunks
    );
}

/// Nothing masked, nothing to hide: the chunks keep their headings.
#[test]
fn a_redaction_that_masks_nothing_keeps_the_chunk_headings() {
    let markdown = "# Safe heading\n\nThe body of the section.\n";
    let config = plain_markdown_chunking(redaction());
    let doc = extract_bytes_document_blocking(markdown.as_bytes(), "text/markdown", &config).expect("extraction");

    assert_eq!(heading_paths(&doc), vec![vec!["Safe heading".to_string()]]);
    let contexts = doc.chunks.as_ref().expect("chunks").iter().map(|chunk| {
        chunk.metadata.heading_context.as_ref().map(|context| {
            context
                .headings
                .iter()
                .map(|heading| heading.text.clone())
                .collect::<Vec<_>>()
        })
    });
    assert_eq!(
        contexts.collect::<Vec<_>>(),
        vec![Some(vec!["Safe heading".to_string()])]
    );
}

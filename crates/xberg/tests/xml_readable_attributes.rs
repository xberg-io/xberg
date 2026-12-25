//! Markdown and the other structured text renderers surface readable XML/SVG attribute values
//! (labels, titles, descriptions) while leaving plain output and the document structure alone.

#![cfg(feature = "xml")]

mod helpers;

use helpers::extract_bytes_document;
use xberg::{ExtractionConfig, OutputFormat};

const ATTRS_XML: &[u8] = br#"<?xml version="1.0" encoding="UTF-8"?>
<menu version="1.2">
  <item label="Export quarterly revenue report" icon="icon104.png" shortcut="Ctrl+E1"/>
  <item label="Review pending customer invoices" icon="icon377.png" shortcut="Ctrl+R2"/>
</menu>"#;

const ATTRS_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="300" height="100" viewBox="0 0 300 100">
  <rect x="10" y="10" width="80" height="40" fill="#ff0000" aria-label="Quarterly revenue by region"/>
  <path d="M10,60 C20,70 30,80 40,90" id="p1042"/>
</svg>"##;

const READABLE_XML: [&str; 2] = ["Export quarterly revenue report", "Review pending customer invoices"];

const READABLE_SVG: [&str; 1] = ["Quarterly revenue by region"];

const STRUCTURAL: [&str; 8] = [
    "icon104.png",
    "Ctrl+E1",
    "#ff0000",
    "M10,60 C20,70 30,80 40,90",
    "p1042",
    "viewBox",
    "aria-label",
    "width=\"80\"",
];

async fn extract(content: &[u8], mime_type: &str, output_format: OutputFormat) -> String {
    let config = ExtractionConfig {
        output_format,
        use_cache: false,
        ..ExtractionConfig::default()
    };
    extract_bytes_document(content, mime_type, &config)
        .await
        .expect("XML/SVG extraction must succeed")
        .content
}

#[tokio::test]
async fn structured_formats_render_readable_xml_and_svg_attribute_values() {
    for (content, mime_type, readable) in [
        (ATTRS_XML, "application/xml", &READABLE_XML[..]),
        (ATTRS_SVG, "image/svg+xml", &READABLE_SVG[..]),
    ] {
        for format in [
            OutputFormat::Markdown,
            OutputFormat::Djot,
            OutputFormat::Html,
            OutputFormat::Json,
            OutputFormat::DocTags,
        ] {
            let rendered = extract(content, mime_type, format.clone()).await;
            for expected in readable.iter().copied() {
                assert_eq!(
                    rendered.matches(expected).count(),
                    1,
                    "{mime_type} {format}: expected {expected:?} once in:\n{rendered}"
                );
            }
            for structural in STRUCTURAL {
                assert!(
                    !rendered.contains(structural),
                    "{mime_type} {format}: structural value {structural:?} leaked into:\n{rendered}"
                );
            }
        }
    }
}

#[tokio::test]
async fn plain_output_keeps_every_xml_and_svg_attribute_value() {
    let xml = extract(ATTRS_XML, "application/xml", OutputFormat::Plain).await;
    for value in [
        "version: 1.2",
        "icon: icon104.png",
        "label: Export quarterly revenue report",
        "shortcut: Ctrl+E1",
        "label: Review pending customer invoices",
    ] {
        assert!(xml.contains(value), "plain XML output lost {value:?}:\n{xml}");
    }
    let svg = extract(ATTRS_SVG, "image/svg+xml", OutputFormat::Plain).await;
    for value in [
        "aria-label: Quarterly revenue by region",
        "fill: #ff0000",
        "d: M10,60 C20,70 30,80 40,90",
        "id: p1042",
        "viewBox: 0 0 300 100",
    ] {
        assert!(svg.contains(value), "plain SVG output lost {value:?}:\n{svg}");
    }
}

#[tokio::test]
async fn document_structure_keeps_raw_xml_attributes() {
    let config = ExtractionConfig {
        include_document_structure: true,
        output_format: OutputFormat::Markdown,
        use_cache: false,
        ..ExtractionConfig::default()
    };
    let result = extract_bytes_document(ATTRS_XML, "application/xml", &config)
        .await
        .expect("XML extraction with structure must succeed");
    let structure = result.document.as_ref().expect("document structure");
    let attrs = structure
        .nodes
        .iter()
        .filter_map(|node| node.attributes.as_ref())
        .any(|attributes| {
            attributes.get("icon").map(String::as_str) == Some("icon104.png")
                && attributes.get("label").map(String::as_str) == Some("Export quarterly revenue report")
                && attributes.get("shortcut").map(String::as_str) == Some("Ctrl+E1")
        });
    assert!(attrs, "raw XML attributes must remain on the document structure");
    for expected in READABLE_XML {
        assert!(
            result.content.contains(expected),
            "Markdown missing {expected:?}:\n{}",
            result.content
        );
    }
}

#[tokio::test]
async fn structured_formats_render_a_punctuated_note_of_an_xml_attribute() {
    let xml = br#"<?xml version="1.0"?>
<tasks>
  <task note="Ask for the new price list." place="Main office building">Call the supplier</task>
</tasks>"#;
    let heading = "task Ask for the new price list. Main office building";

    assert_eq!(
        extract(xml, "application/xml", OutputFormat::Markdown).await,
        format!("# tasks\n\n## {heading}\n\nCall the supplier\n")
    );
    for format in [
        OutputFormat::Djot,
        OutputFormat::Html,
        OutputFormat::Json,
        OutputFormat::DocTags,
    ] {
        let rendered = extract(xml, "application/xml", format.clone()).await;
        assert_eq!(rendered.matches(heading).count(), 1, "{format}:\n{rendered}");
    }
}

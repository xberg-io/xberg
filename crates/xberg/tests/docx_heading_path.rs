//! Chunk `heading_path` of a DOCX follows the document's headings, whatever page a chunk is on
//! (xberg-io/xberg#4357, xberg-io/xberg#4359).

#![cfg(all(feature = "office", feature = "chunking"))]

mod helpers;
use helpers::extract_bytes_document_blocking;

use std::io::{Cursor, Write as _};
use std::sync::Arc;

use xberg::core::config::{ChunkerType, ChunkingConfig, ExtractionConfig, OutputFormat};
use xberg::plugins::{Plugin, Renderer, register_renderer, unregister_renderer};
use xberg::types::ExtractedDocument;

const DOCX_MIME: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PR: &str = r#"xmlns="http://schemas.openxmlformats.org/package/2006/relationships""#;

fn paragraph(text: &str, style: Option<&str>, page_break: &str) -> String {
    let properties = style.map_or_else(String::new, |s| format!(r#"<w:pPr><w:pStyle w:val="{s}"/></w:pPr>"#));
    format!("<w:p>{properties}<w:r>{page_break}<w:t>{text}</w:t></w:r></w:p>")
}

fn point(index: usize) -> String {
    let sentence = "The supplier sends a weekly report on the work done with the service teams. ";
    format!("Point {index}. {}", sentence.repeat(3).trim_end())
}

/// Headings 1, 2 and 3 over four paragraphs; `page_break` opens the run of the third one.
fn docx(page_break: &str) -> Vec<u8> {
    let mut body = paragraph("General part", Some("Heading1"), "")
        + &paragraph("Organisation", Some("Heading2"), "")
        + &paragraph("Meetings", Some("Heading3"), "");
    for index in 0..4 {
        body += &paragraph(&point(index), None, if index == 2 { page_break } else { "" });
    }
    let styles: String = (1..=3)
        .map(|n| {
            format!(
                r#"<w:style w:type="paragraph" w:styleId="Heading{n}"><w:name w:val="heading {n}"/><w:pPr><w:outlineLvl w:val="{}"/></w:pPr></w:style>"#,
                n - 1
            )
        })
        .collect();
    let parts = [
        (
            "word/document.xml",
            format!("<w:document {W}><w:body>{body}</w:body></w:document>"),
        ),
        ("word/styles.xml", format!("<w:styles {W}>{styles}</w:styles>")),
        (
            "_rels/.rels",
            format!(
                r#"<Relationships {PR}><Relationship Id="r0" Type="{R}/officeDocument" Target="word/document.xml"/></Relationships>"#
            ),
        ),
        (
            "word/_rels/document.xml.rels",
            format!(
                r#"<Relationships {PR}><Relationship Id="r1" Type="{R}/styles" Target="styles.xml"/></Relationships>"#
            ),
        ),
        (
            "[Content_Types].xml",
            r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#
                .to_string(),
        ),
    ];
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, xml) in parts {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .expect("zip entry");
        zip.write_all(xml.as_bytes()).expect("zip write");
    }
    zip.finish().expect("zip finish").into_inner()
}

fn extract(bytes: &[u8], output_format: OutputFormat, chunker_type: ChunkerType) -> ExtractedDocument {
    let config = ExtractionConfig {
        output_format,
        use_cache: false,
        chunking: Some(ChunkingConfig {
            max_characters: 500,
            overlap: 0,
            chunker_type,
            ..Default::default()
        }),
        ..Default::default()
    };
    extract_bytes_document_blocking(bytes, DOCX_MIME, &config).expect("extraction must succeed")
}

/// The last chunk, which holds the paragraphs after the page break.
fn assert_full_path_to_the_end(document: &ExtractedDocument, expected_pages: u32) {
    let chunks = document.chunks.as_ref().expect("chunks");
    let last = chunks.last().expect("at least one chunk");
    assert!(last.content.contains("Point 3."), "{last:?}");
    assert_eq!(last.metadata.last_page, Some(expected_pages), "{last:?}");
    assert_eq!(
        last.metadata.heading_path,
        ["General part", "Organisation", "Meetings"],
        "{chunks:#?}"
    );
}

#[test]
fn heading_path_survives_a_rendered_page_break() {
    for page_break in ["<w:lastRenderedPageBreak/>", r#"<w:br w:type="page"/>"#] {
        for (output_format, chunker_type) in [
            (OutputFormat::Markdown, ChunkerType::Markdown),
            (OutputFormat::Markdown, ChunkerType::Semantic),
            (OutputFormat::Plain, ChunkerType::Markdown),
        ] {
            let document = extract(&docx(page_break), output_format, chunker_type);
            assert_full_path_to_the_end(&document, 2);
        }
    }
}

struct SameMarkdown(String);

impl Plugin for SameMarkdown {
    fn name(&self) -> &str {
        "same-markdown-4359"
    }
}

impl Renderer for SameMarkdown {
    fn render_result(&self, _result: &ExtractedDocument) -> xberg::Result<String> {
        Ok(self.0.clone())
    }
}

#[test]
fn registered_renderer_keeps_the_heading_paths_of_markdown_output() {
    let bytes = docx("");
    let markdown = extract(&bytes, OutputFormat::Markdown, ChunkerType::Markdown);
    register_renderer(Arc::new(SameMarkdown(markdown.content.clone()))).expect("register");
    let custom = extract(
        &bytes,
        OutputFormat::Custom("same-markdown-4359".to_string()),
        ChunkerType::Markdown,
    );
    unregister_renderer("same-markdown-4359").expect("unregister");

    assert_eq!(custom.content, markdown.content);
    let paths = |document: &ExtractedDocument| -> Vec<Vec<String>> {
        let chunks = document.chunks.as_ref().expect("chunks");
        chunks.iter().map(|c| c.metadata.heading_path.clone()).collect()
    };
    assert!(paths(&markdown).len() > 1);
    assert_eq!(paths(&custom), paths(&markdown));
}

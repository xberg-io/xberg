//! A legacy text box (`w:pict`) that only `mc:Fallback` provides, in the document body:
//! its text is extracted, and a text box the `mc:Choice` already gave is not repeated.

#![cfg(feature = "office")]

mod helpers;
use helpers::extract_bytes_document_blocking;

use std::io::Write;
use xberg::core::config::{ExtractionConfig, OutputFormat};
use zip::write::{SimpleFileOptions, ZipWriter};

const WORD_MIME_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
const NAMESPACES: &str = concat!(
    r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" "#,
    r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" "#,
    r#"xmlns:v="urn:schemas-microsoft-com:vml" "#,
    r#"xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape" "#,
    r#"xmlns:x1="urn:example:not-supported""#,
);

/// Build a minimal `.docx` around the content of its `<w:body>`.
fn build_docx(body_xml: &str) -> Vec<u8> {
    let parts = [
        (
            "[Content_Types].xml",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
    <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
    <Default Extension="xml" ContentType="application/xml"/>
    <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#
                .to_string(),
        ),
        (
            "word/document.xml",
            format!("<w:document {NAMESPACES}><w:body>{body_xml}</w:body></w:document>"),
        ),
    ];

    let mut buffer = Vec::new();
    let mut zip = ZipWriter::new(std::io::Cursor::new(&mut buffer));
    for (name, content) in parts {
        zip.start_file(name, SimpleFileOptions::default()).unwrap();
        zip.write_all(content.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
    buffer
}

/// The plain text of a body with one `mc:AlternateContent` between two paragraphs.
fn extracted(choice: &str, fallback: &str) -> String {
    let body = format!(
        r#"<w:p><w:r><w:t>before</w:t></w:r></w:p><w:p><w:r><mc:AlternateContent><mc:Choice Requires="x1">{choice}</mc:Choice><mc:Fallback>{fallback}</mc:Fallback></mc:AlternateContent></w:r></w:p><w:p><w:r><w:t>after</w:t></w:r></w:p>"#
    );
    let config = ExtractionConfig {
        use_cache: false,
        output_format: OutputFormat::Plain,
        ..Default::default()
    };
    extract_bytes_document_blocking(&build_docx(&body), WORD_MIME_TYPE, &config)
        .expect("extraction must succeed")
        .content
}

const TEXT_BOX_CONTENT: &str = "<w:txbxContent><w:p><w:r><w:t>FALLBACKBOX</w:t></w:r></w:p></w:txbxContent>";

fn legacy_text_box() -> String {
    format!(
        r##"<w:pict><v:shape id="box" type="#_x0000_t202"><v:textbox>{TEXT_BOX_CONTENT}</v:textbox></v:shape></w:pict>"##
    )
}

#[test]
fn a_text_box_only_the_fallback_provides_appears_once() {
    let content = extracted("<x1:shape/>", &legacy_text_box());
    assert_eq!(content.matches("FALLBACKBOX").count(), 1, "{content:?}");
    assert!(content.contains("before") && content.contains("after"), "{content:?}");
}

#[test]
fn a_text_box_the_choice_also_provides_appears_once() {
    let choice = format!("<w:drawing><wps:txbx>{TEXT_BOX_CONTENT}</wps:txbx></w:drawing>");
    let content = extracted(&choice, &legacy_text_box());
    assert_eq!(content.matches("FALLBACKBOX").count(), 1, "{content:?}");
}

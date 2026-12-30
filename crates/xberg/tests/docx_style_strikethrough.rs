//! Strikethrough a run takes from its paragraph style or its character style, which a
//! `w:strike` on the run itself can turn off again.

#![cfg(feature = "office")]

mod helpers;
use helpers::extract_bytes_document_blocking;

use std::io::Write;
use xberg::core::config::{ExtractionConfig, OutputFormat};
use zip::write::{SimpleFileOptions, ZipWriter};

const WORD_MIME_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
const WORD_NAMESPACE: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";

/// Build a minimal `.docx` from the content of its `<w:body>` and of its `<w:styles>`.
fn build_docx(body_xml: &str, styles_xml: &str) -> Vec<u8> {
    let parts = [
        (
            "[Content_Types].xml",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
    <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
    <Default Extension="xml" ContentType="application/xml"/>
    <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
    <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>"#
                .to_string(),
        ),
        (
            "word/document.xml",
            format!(r#"<w:document xmlns:w="{WORD_NAMESPACE}"><w:body>{body_xml}</w:body></w:document>"#),
        ),
        (
            "word/styles.xml",
            format!(r#"<w:styles xmlns:w="{WORD_NAMESPACE}">{styles_xml}</w:styles>"#),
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

fn markdown(body_xml: &str, styles_xml: &str) -> String {
    let config = ExtractionConfig {
        use_cache: false,
        output_format: OutputFormat::Markdown,
        ..Default::default()
    };
    extract_bytes_document_blocking(&build_docx(body_xml, styles_xml), WORD_MIME_TYPE, &config)
        .expect("extraction must succeed")
        .content
}

const STYLES: &str = r#"
    <w:style w:type="paragraph" w:default="1" w:styleId="Normal"/>
    <w:style w:type="paragraph" w:styleId="Withdrawn"><w:rPr><w:strike/></w:rPr></w:style>
    <w:style w:type="paragraph" w:styleId="WithdrawnNote"><w:basedOn w:val="Withdrawn"/></w:style>
    <w:style w:type="character" w:styleId="Superseded"><w:rPr><w:strike/></w:rPr></w:style>
    <w:style w:type="character" w:styleId="DoublyStruck"><w:rPr><w:dstrike/></w:rPr></w:style>
    <w:style w:type="character" w:styleId="Reinstated">
        <w:basedOn val="Superseded"/><w:rPr><w:strike val="0"/></w:rPr>
    </w:style>
    <w:style w:type="character" w:styleId="StillSuperseded"><w:basedOn val="Superseded"/></w:style>
"#;

#[test]
fn a_run_is_struck_through_by_its_paragraph_style_unless_it_turns_that_off() {
    let content = markdown(
        r#"<w:p><w:pPr><w:pStyle w:val="WithdrawnNote"/></w:pPr><w:r><w:t xml:space="preserve">clause one </w:t></w:r><w:r><w:rPr><w:strike w:val="0"/></w:rPr><w:t>clause two</w:t></w:r></w:p>"#,
        STYLES,
    );
    assert!(
        content.contains("~~clause one~~"),
        "inherited strikethrough: {content:?}"
    );
    assert!(content.contains("clause two"), "{content:?}");
    assert!(!content.contains("clause two~~"), "direct override: {content:?}");
}

#[test]
fn a_run_is_struck_through_by_its_character_style() {
    let content = markdown(
        r#"<w:p><w:r><w:t xml:space="preserve">kept </w:t></w:r><w:r><w:rPr><w:rStyle w:val="Superseded"/></w:rPr><w:t>single</w:t></w:r><w:r><w:t xml:space="preserve"> and </w:t></w:r><w:r><w:rPr><w:rStyle w:val="DoublyStruck"/></w:rPr><w:t>double</w:t></w:r></w:p>"#,
        STYLES,
    );
    assert!(content.contains("kept ~~single~~ and ~~double~~"), "{content:?}");
}

/// `styles.xml` written with unqualified `val` attributes, which the style catalog accepts.
#[test]
fn a_style_with_unqualified_attributes_is_inherited_and_turned_off() {
    let content = markdown(
        r#"<w:p><w:r><w:rPr><w:rStyle w:val="StillSuperseded"/></w:rPr><w:t>inherited</w:t></w:r><w:r><w:t xml:space="preserve"> then </w:t></w:r><w:r><w:rPr><w:rStyle w:val="Reinstated"/></w:rPr><w:t>reinstated</w:t></w:r></w:p>"#,
        STYLES,
    );
    assert!(content.contains("~~inherited~~ then reinstated"), "{content:?}");
    assert!(!content.contains("reinstated~~"), "{content:?}");
}

#[test]
fn a_style_named_with_a_character_reference_is_found() {
    let content = markdown(
        r#"<w:p><w:pPr><w:pStyle w:val="With&#100;rawn"/></w:pPr><w:r><w:t>paragraph</w:t></w:r></w:p><w:p><w:r><w:t>between</w:t></w:r></w:p><w:p><w:r><w:rPr><w:rStyle w:val="Super&#115;eded"/></w:rPr><w:t>run</w:t></w:r></w:p>"#,
        STYLES,
    );
    assert!(content.contains("~~paragraph~~"), "{content:?}");
    assert!(content.contains("~~run~~"), "{content:?}");
}

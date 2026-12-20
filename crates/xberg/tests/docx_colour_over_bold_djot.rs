//! A Word run that is both bold and coloured overlaps the bold run next to it. The Djot writer used to
//! let the colour annotation swallow the bold text it overlaps, so the first bold run lost its markup.
//! A colour, a font size or a custom annotation writes no markup, so the bold run keeps its own.

#![cfg(feature = "office")]

mod helpers;
use helpers::extract_bytes_document_blocking;

use std::io::Write;
use xberg::ExtractionConfig;
use zip::write::{SimpleFileOptions, ZipWriter};

const WORD_MIME_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";

fn run(text: &str, properties: &str) -> String {
    format!(r#"<w:r><w:rPr>{properties}</w:rPr><w:t xml:space="preserve">{text}</w:t></w:r>"#)
}

fn build_docx(body_xml: &str) -> Vec<u8> {
    let document_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="{W_NS}"><w:body>{body_xml}</w:body></w:document>"#
    );
    let mut buffer = Vec::new();
    {
        let mut zip = ZipWriter::new(std::io::Cursor::new(&mut buffer));
        let options = SimpleFileOptions::default();
        zip.start_file("[Content_Types].xml", options).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
    <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
    <Default Extension="xml" ContentType="application/xml"/>
    <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#,
        )
        .unwrap();
        zip.start_file("_rels/.rels", options).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
    <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#,
        )
        .unwrap();
        zip.start_file("word/document.xml", options).unwrap();
        zip.write_all(document_xml.as_bytes()).unwrap();
        zip.finish().unwrap();
    }
    buffer
}

fn extract(output_format: &str) -> String {
    let body = format!(
        "<w:p>{}{}{}{}{}{}</w:p>",
        run("plain ", ""),
        run("boldred ", r#"<w:b/><w:color w:val="B41E1E"/>"#),
        run("bold ", "<w:b/>"),
        run("red ", r#"<w:color w:val="B41E1E"/>"#),
        run("bolditalicblue ", r#"<w:b/><w:i/><w:color w:val="1F4E79"/>"#),
        run("end", ""),
    );
    let config: ExtractionConfig = serde_json::from_str(&format!(
        r#"{{"use_cache": false, "output_format": "{output_format}"}}"#
    ))
    .expect("the extraction config parses");
    extract_bytes_document_blocking(&build_docx(&body), WORD_MIME_TYPE, &config)
        .expect("DOCX extraction")
        .content
}

#[test]
fn docx_djot_keeps_the_bold_run_that_a_colour_run_overlaps() {
    assert_eq!(
        extract("djot").trim_end(),
        "plain *boldred bold *red *bolditalicblue *end",
        "the first bold run keeps its markup"
    );
}

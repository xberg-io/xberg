//! A numbered Word heading came out without the number Word paints on it (#4351), so a reference
//! such as "see 1.1" could not be resolved from any output. Word heading levels 7 to 9 are all
//! reported as level 6, and the level the style declares was lost (#4355).

#![allow(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)] // ~keep: test binaries print by design; org logging policy exempts tests
#![cfg(feature = "office")]

mod helpers;
use helpers::extract_bytes_document_blocking;

use std::io::Write;
use xberg::ExtractionConfig;
use xberg::core::config::OutputFormat;
use xberg::types::{ExtractedDocument, NodeContent};
use zip::write::{SimpleFileOptions, ZipWriter};

const WORD_MIME_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";

const NUMBERING_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:abstractNum w:abstractNumId="0">
    <w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/></w:lvl>
    <w:lvl w:ilvl="1"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1.%2"/></w:lvl>
  </w:abstractNum>
  <w:abstractNum w:abstractNumId="1">
    <w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="_%1_"/></w:lvl>
  </w:abstractNum>
  <w:abstractNum w:abstractNumId="2">
    <w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="*%1*"/></w:lvl>
  </w:abstractNum>
  <w:abstractNum w:abstractNumId="3">
    <w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1..."/></w:lvl>
  </w:abstractNum>
  <w:abstractNum w:abstractNumId="4">
    <w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="[%1](s)"/></w:lvl>
  </w:abstractNum>
  <w:abstractNum w:abstractNumId="5">
    <w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="A&#10;B%1"/></w:lvl>
  </w:abstractNum>
  <w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>
  <w:num w:numId="2"><w:abstractNumId w:val="1"/></w:num>
  <w:num w:numId="3"><w:abstractNumId w:val="2"/></w:num>
  <w:num w:numId="4"><w:abstractNumId w:val="3"/></w:num>
  <w:num w:numId="5"><w:abstractNumId w:val="4"/></w:num>
  <w:num w:numId="6"><w:abstractNumId w:val="5"/></w:num>
</w:numbering>"#;

/// `Sec1` and `Sec2` are heading styles numbered through their own `w:numPr`; `Level6` to `Level9`
/// are unnumbered heading styles at Word levels 6 to 9. `Under` and `Star` number with punctuation
/// that is markup in Markdown or Djot, and `DeepTitle` is a `Title` based on `Level7`.
fn styles_xml() -> String {
    let numbered: String = (0..2)
        .map(|level| {
            format!(
                r#"<w:style w:type="paragraph" w:styleId="Sec{n}"><w:name w:val="heading {n}"/><w:pPr><w:numPr><w:ilvl w:val="{level}"/><w:numId w:val="1"/></w:numPr><w:outlineLvl w:val="{level}"/></w:pPr></w:style>"#,
                n = level + 1
            )
        })
        .collect();
    let deep: String = (6..=9)
        .map(|n| {
            format!(
                r#"<w:style w:type="paragraph" w:styleId="Level{n}"><w:name w:val="heading {n}"/><w:pPr><w:outlineLvl w:val="{}"/></w:pPr></w:style>"#,
                n - 1
            )
        })
        .collect();
    let marked: String = [("Under", 2), ("Star", 3), ("Dots", 4), ("Brackets", 5), ("Lines", 6)]
        .map(|(id, num)| {
            format!(
                r#"<w:style w:type="paragraph" w:styleId="{id}"><w:name w:val="{id}"/><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="{num}"/></w:numPr><w:outlineLvl w:val="0"/></w:pPr></w:style>"#
            )
        })
        .concat();
    let title = r#"<w:style w:type="paragraph" w:styleId="DeepTitle"><w:name w:val="Title"/><w:basedOn w:val="Level7"/></w:style>"#;
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles xmlns:w="{W_NS}">{numbered}{deep}{marked}{title}</w:styles>"#
    )
}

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
    <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
    <Override PartName="/word/numbering.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml"/>
</Types>"#;

    let mut buffer = Vec::new();
    let mut zip = ZipWriter::new(std::io::Cursor::new(&mut buffer));
    let options = SimpleFileOptions::default();
    for (name, xml) in [
        ("[Content_Types].xml", content_types),
        ("word/document.xml", document_xml.as_str()),
        ("word/styles.xml", styles_xml().as_str()),
        ("word/numbering.xml", NUMBERING_XML),
    ] {
        zip.start_file(name, options).unwrap();
        zip.write_all(xml.as_bytes()).unwrap();
    }
    let _ = zip.finish().unwrap();
    buffer
}

fn paragraph(style: &str, text: &str) -> String {
    format!(r#"<w:p><w:pPr><w:pStyle w:val="{style}"/></w:pPr><w:r><w:t>{text}</w:t></w:r></w:p>"#)
}

fn extract(body: &str, output_format: OutputFormat) -> ExtractedDocument {
    let config = ExtractionConfig {
        use_cache: false,
        include_document_structure: true,
        output_format,
        ..Default::default()
    };
    extract_bytes_document_blocking(&build_docx(body), WORD_MIME_TYPE, &config).expect("extraction must succeed")
}

fn numbered_body() -> String {
    [
        paragraph("Sec1", "Scope"),
        paragraph("Sec2", "Prices"),
        paragraph("Sec2", "Deadlines"),
        paragraph("Sec1", "Annexes"),
    ]
    .concat()
}

/// The level, text and `attribute` of every heading node, in order.
fn headings(doc: &ExtractedDocument, attribute: &str) -> Vec<(u8, String, Option<String>)> {
    let structure = doc.document.as_ref().expect("document structure was requested");
    structure
        .nodes
        .iter()
        .filter_map(|node| match &node.content {
            NodeContent::Heading { level, text } => Some((
                *level,
                text.clone(),
                node.attributes.as_ref().and_then(|a| a.get(attribute).cloned()),
            )),
            _ => None,
        })
        .collect()
}

/// The label sits beside the text, as on a list item, so the heading text stays what was typed.
#[test]
fn a_numbered_heading_carries_the_label_word_paints() {
    let doc = extract(&numbered_body(), OutputFormat::Markdown);

    let expected = [
        (1, "Scope", "1."),
        (2, "Prices", "1.1"),
        (2, "Deadlines", "1.2"),
        (1, "Annexes", "2."),
    ]
    .map(|(level, text, label)| (level, text.to_string(), Some(label.to_string())));
    assert_eq!(
        headings(&doc, "list_marker"),
        expected.to_vec(),
        "content:\n{}",
        doc.content
    );
}

#[test]
fn every_output_format_writes_the_number_before_the_heading_text() {
    for (format, expected) in [
        (
            OutputFormat::Markdown,
            ["# 1. Scope", "## 1.1 Prices", "## 1.2 Deadlines", "# 2. Annexes"],
        ),
        (
            OutputFormat::Djot,
            ["# 1. Scope", "## 1.1 Prices", "## 1.2 Deadlines", "# 2. Annexes"],
        ),
        (
            OutputFormat::Plain,
            ["1. Scope", "1.1 Prices", "1.2 Deadlines", "2. Annexes"],
        ),
        (
            OutputFormat::Html,
            [
                "1. Scope</h1>",
                "1.1 Prices</h2>",
                "1.2 Deadlines</h2>",
                "2. Annexes</h1>",
            ],
        ),
        (
            OutputFormat::Json,
            ["\"1. Scope\"", "\"1.1 Prices\"", "\"1.2 Deadlines\"", "\"2. Annexes\""],
        ),
        (
            OutputFormat::DocTags,
            [">1. Scope</", ">1.1 Prices</", ">1.2 Deadlines</", ">2. Annexes</"],
        ),
    ] {
        let doc = extract(&numbered_body(), format.clone());
        for piece in expected {
            assert!(
                doc.content.contains(piece),
                "{format}: missing {piece:?} in:\n{}",
                doc.content
            );
        }
        assert!(!doc.content.contains("list_marker"), "{format}:\n{}", doc.content);
    }
}

/// `level` stops at 6, so the attribute is what tells a level-8 heading from the level-7 one above it.
#[test]
fn a_heading_below_level_six_keeps_the_level_its_style_declares() {
    let body: String = (6..=9)
        .map(|n| paragraph(&format!("Level{n}"), &format!("Title {n}")))
        .collect();

    let doc = extract(&body, OutputFormat::Plain);

    let expected = [(6, None), (7, Some("7")), (8, Some("8")), (9, Some("9"))]
        .map(|(n, source)| (6, format!("Title {n}"), source.map(str::to_string)));
    assert_eq!(headings(&doc, "source_heading_level"), expected.to_vec());
    assert!(
        !doc.content.contains("source_heading_level"),
        "content:\n{}",
        doc.content
    );
}

#[test]
fn a_label_with_markup_punctuation_is_written_as_text() {
    for (style, format, expected) in [
        ("Under", OutputFormat::Markdown, "# &#95;1_ Prices"),
        ("Under", OutputFormat::Djot, r"# \_1\_ Prices"),
        ("Star", OutputFormat::Djot, r"# \*1\* Prices"),
        ("Star", OutputFormat::Markdown, "# &#42;1&#42; Prices"),
        ("Dots", OutputFormat::Djot, r"# 1..\. Prices"),
        ("Brackets", OutputFormat::Markdown, "# &#91;1&#93;(s) Prices"),
        ("Brackets", OutputFormat::Djot, r"# \[1\](s) Prices"),
        ("Lines", OutputFormat::Djot, "# A B1 Prices"),
        ("Lines", OutputFormat::Markdown, "# A B1 Prices"),
    ] {
        let doc = extract(&paragraph(style, "Prices"), format.clone());

        assert!(doc.content.contains(expected), "{format}: {}", doc.content);
    }
}

/// The `Title` name wins over the inherited outline level, so nothing was capped.
#[test]
fn a_title_that_inherits_a_deep_outline_level_reports_no_source_level() {
    let doc = extract(&paragraph("DeepTitle", "Report"), OutputFormat::Plain);

    assert_eq!(
        headings(&doc, "source_heading_level"),
        vec![(1, "Report".to_string(), None)]
    );
}

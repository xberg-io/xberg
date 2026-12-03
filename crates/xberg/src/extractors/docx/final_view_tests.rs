//! Final-view extraction (#3440): `content_filter.include_hidden_text` and
//! `content_filter.include_comments` leave out hidden text and comment bodies.

use super::DocxExtractor;
use crate::core::config::{ContentFilterConfig, ExtractionConfig, OutputFormat};
use crate::plugins::InternalDocumentExtractor;
use std::io::{Cursor, Write};
use zip::write::{SimpleFileOptions, ZipWriter};

const MIME: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// The body of the issue's `final-print.docx`.
const ISSUE_BODY: &str = r#"<w:p><w:r><w:t xml:space="preserve">VISIBLE_BEFORE </w:t></w:r><w:r><w:rPr><w:vanish/></w:rPr><w:t xml:space="preserve">HIDDEN_DIRECT </w:t></w:r><w:r><w:rPr><w:rStyle w:val="HiddenStyle"/></w:rPr><w:t xml:space="preserve">HIDDEN_STYLE </w:t></w:r><w:r><w:t xml:space="preserve">VISIBLE_AFTER</w:t></w:r></w:p><w:p><w:commentRangeStart w:id="0"/><w:r><w:t xml:space="preserve">COMMENT_ANCHOR_VISIBLE</w:t></w:r><w:commentRangeEnd w:id="0"/><w:r><w:commentReference w:id="0"/></w:r></w:p>"#;

const ISSUE_STYLES: &str = r#"<w:style w:type="character" w:styleId="HiddenStyle"><w:name w:val="Hidden style"/><w:rPr><w:vanish/></w:rPr></w:style>"#;

const ISSUE_COMMENT: &str = r#"<w:p><w:r><w:t xml:space="preserve">COMMENT_ONLY_NOT_PRINTED</w:t></w:r></w:p>"#;

/// A package from body content, style definitions, comment content and extra parts.
fn package(body: &str, styles: &str, comments: Option<&str>, extra: &[(&str, String)]) -> Vec<u8> {
    let mut files: Vec<(String, String)> = vec![
        (
            "[Content_Types].xml".to_string(),
            r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/></Types>"#.to_string(),
        ),
        (
            "word/document.xml".to_string(),
            format!(r#"<w:document xmlns:w="{W}" xmlns:r="{R}"><w:body>{body}</w:body></w:document>"#),
        ),
        (
            "word/styles.xml".to_string(),
            format!(r#"<w:styles xmlns:w="{W}">{styles}</w:styles>"#),
        ),
    ];
    if let Some(comments) = comments {
        files.push((
            "word/comments.xml".to_string(),
            format!(
                r#"<w:comments xmlns:w="{W}"><w:comment w:id="0" w:author="Fixture">{comments}</w:comment></w:comments>"#
            ),
        ));
    }
    files.extend(extra.iter().map(|(name, xml)| (name.to_string(), xml.clone())));
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, content) in files {
        zip.start_file(name, SimpleFileOptions::default()).unwrap();
        zip.write_all(content.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn issue_package() -> Vec<u8> {
    package(ISSUE_BODY, ISSUE_STYLES, Some(ISSUE_COMMENT), &[])
}

fn final_view() -> ContentFilterConfig {
    ContentFilterConfig {
        include_hidden_text: false,
        include_comments: false,
        ..Default::default()
    }
}

async fn extract(bytes: &[u8], filter: Option<ContentFilterConfig>, format: OutputFormat) -> String {
    let config = ExtractionConfig {
        content_filter: filter,
        ..Default::default()
    };
    let internal = DocxExtractor::new()
        .extract_content(bytes, MIME, &config)
        .await
        .expect("synthetic DOCX extracts");
    crate::extraction::derive::derive_extraction_result(internal, false, format).content
}

const FORMATS: [OutputFormat; 2] = [OutputFormat::Markdown, OutputFormat::Plain];

#[tokio::test]
async fn final_view_drops_hidden_text_and_comment_bodies_from_the_issue_fixture() {
    for format in FORMATS {
        let content = extract(&issue_package(), Some(final_view()), format.clone()).await;
        assert!(
            content.contains("VISIBLE_BEFORE VISIBLE_AFTER"),
            "{format:?}: {content}"
        );
        assert!(content.contains("COMMENT_ANCHOR_VISIBLE"), "{format:?}: {content}");
        for absent in ["HIDDEN_DIRECT", "HIDDEN_STYLE", "COMMENT_ONLY_NOT_PRINTED", "cmt"] {
            assert!(!content.contains(absent), "{format:?} kept {absent}: {content}");
        }
    }
}

#[tokio::test]
async fn hidden_text_and_comment_bodies_stay_by_default() {
    for format in FORMATS {
        for filter in [None, Some(ContentFilterConfig::default())] {
            let content = extract(&issue_package(), filter.clone(), format.clone()).await;
            for kept in [
                "VISIBLE_BEFORE",
                "HIDDEN_DIRECT",
                "HIDDEN_STYLE",
                "VISIBLE_AFTER",
                "COMMENT_ANCHOR_VISIBLE",
                "COMMENT_ONLY_NOT_PRINTED",
            ] {
                assert!(
                    content.contains(kept),
                    "{format:?} {filter:?} dropped {kept}: {content}"
                );
            }
        }
    }
}

#[tokio::test]
async fn hidden_text_and_comments_are_filtered_independently() {
    let without_hidden = ContentFilterConfig {
        include_hidden_text: false,
        ..Default::default()
    };
    let content = extract(&issue_package(), Some(without_hidden), OutputFormat::Markdown).await;
    assert!(
        !content.contains("HIDDEN_DIRECT") && !content.contains("HIDDEN_STYLE"),
        "{content}"
    );
    assert!(content.contains("COMMENT_ONLY_NOT_PRINTED"), "{content}");

    let without_comments = ContentFilterConfig {
        include_comments: false,
        ..Default::default()
    };
    let content = extract(&issue_package(), Some(without_comments), OutputFormat::Markdown).await;
    assert!(
        content.contains("HIDDEN_DIRECT") && content.contains("HIDDEN_STYLE"),
        "{content}"
    );
    assert!(!content.contains("COMMENT_ONLY_NOT_PRINTED"), "{content}");
    assert!(content.contains("COMMENT_ANCHOR_VISIBLE"), "{content}");
}

#[tokio::test]
async fn hidden_text_is_dropped_from_every_story() {
    let hidden = |text: &str| format!(r#"<w:r><w:rPr><w:vanish/></w:rPr><w:t>{text}</w:t></w:r>"#);
    let shown = |text: &str| format!(r#"<w:r><w:t xml:space="preserve">{text}</w:t></w:r>"#);
    let text_box = format!(
        r#"<w:p><w:r><w:drawing><wp:inline xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"><a:graphic xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:graphicData><wps:wsp xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><wps:txbx><w:txbxContent><w:p>{}{}</w:p></w:txbxContent></wps:txbx></wps:wsp></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#,
        shown("BOX_VISIBLE "),
        hidden("BOX_HIDDEN"),
    );
    let body = format!(
        r#"<w:p>{}{}<w:r><w:rPr><w:vanish/></w:rPr><w:footnoteReference w:id="1"/></w:r></w:p><w:p><w:pPr><w:pStyle w:val="HiddenPara"/></w:pPr>{}</w:p><w:p>{}<w:r><w:commentReference w:id="0"/></w:r></w:p><w:tbl><w:tr><w:tc><w:p>{}{}</w:p></w:tc></w:tr></w:tbl>{text_box}<w:sectPr><w:headerReference w:type="default" r:id="rIdHeader"/></w:sectPr>"#,
        shown("BODY_VISIBLE "),
        hidden("BODY_HIDDEN"),
        shown("PARAGRAPH_STYLE_HIDDEN"),
        shown("AFTER_HIDDEN_PARAGRAPH"),
        shown("CELL_VISIBLE "),
        hidden("CELL_HIDDEN"),
    );
    let styles = r#"<w:style w:type="paragraph" w:styleId="HiddenPara"><w:rPr><w:vanish/></w:rPr></w:style>"#;
    let comment = format!("<w:p>{}{}</w:p>", shown("COMMENT_VISIBLE "), hidden("COMMENT_HIDDEN"));
    let extra = [
        (
            "word/_rels/document.xml.rels",
            format!(
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rIdHeader" Type="{R}/header" Target="header1.xml"/></Relationships>"#
            ),
        ),
        (
            "word/header1.xml",
            format!(
                r#"<w:hdr xmlns:w="{W}"><w:p>{}{}</w:p></w:hdr>"#,
                shown("HEADER_VISIBLE "),
                hidden("HEADER_HIDDEN")
            ),
        ),
        (
            "word/footnotes.xml",
            format!(
                r#"<w:footnotes xmlns:w="{W}"><w:footnote w:id="1"><w:p>{}{}</w:p></w:footnote></w:footnotes>"#,
                shown("NOTE_VISIBLE "),
                hidden("NOTE_HIDDEN")
            ),
        ),
    ];
    let bytes = package(&body, styles, Some(&comment), &extra);
    let filter = ContentFilterConfig {
        include_headers: true,
        include_footnotes: true,
        include_hidden_text: false,
        ..Default::default()
    };
    for format in FORMATS {
        let content = extract(&bytes, Some(filter.clone()), format.clone()).await;
        for kept in [
            "BODY_VISIBLE",
            "AFTER_HIDDEN_PARAGRAPH",
            "CELL_VISIBLE",
            "BOX_VISIBLE",
            "HEADER_VISIBLE",
            "NOTE_VISIBLE",
            "COMMENT_VISIBLE",
        ] {
            assert!(content.contains(kept), "{format:?} dropped {kept}: {content}");
        }
        for dropped in [
            "BODY_HIDDEN",
            "PARAGRAPH_STYLE_HIDDEN",
            "CELL_HIDDEN",
            "BOX_HIDDEN",
            "HEADER_HIDDEN",
            "NOTE_HIDDEN",
            "COMMENT_HIDDEN",
            "[^1]",
        ] {
            assert!(!content.contains(dropped), "{format:?} kept {dropped}: {content}");
        }

        let everything = extract(
            &bytes,
            Some(ContentFilterConfig {
                include_hidden_text: true,
                ..filter.clone()
            }),
            format.clone(),
        )
        .await;
        for hidden in [
            "BODY_HIDDEN",
            "PARAGRAPH_STYLE_HIDDEN",
            "CELL_HIDDEN",
            "BOX_HIDDEN",
            "HEADER_HIDDEN",
        ] {
            assert!(
                everything.contains(hidden),
                "{format:?} dropped {hidden} by default: {everything}"
            );
        }
    }
}

#[tokio::test]
async fn a_paragraph_with_only_hidden_text_leaves_no_blank_paragraph() {
    let body = r#"<w:p><w:r><w:t>FIRST</w:t></w:r></w:p><w:p><w:r><w:rPr><w:vanish/></w:rPr><w:t>GONE</w:t></w:r></w:p><w:p><w:r><w:t>SECOND</w:t></w:r></w:p>"#;
    let reference = package(
        r#"<w:p><w:r><w:t>FIRST</w:t></w:r></w:p><w:p><w:r><w:t>SECOND</w:t></w:r></w:p>"#,
        "",
        None,
        &[],
    );
    let bytes = package(body, "", None, &[]);
    for format in FORMATS {
        let filtered = extract(&bytes, Some(final_view()), format.clone()).await;
        let expected = extract(&reference, Some(final_view()), format.clone()).await;
        assert_eq!(filtered, expected, "{format:?}");
    }
}

#[tokio::test]
async fn a_hidden_list_item_leaves_no_empty_item_and_no_gap_in_the_numbering() {
    let item = |text: &str, hidden: bool| {
        let vanish = if hidden { "<w:rPr><w:vanish/></w:rPr>" } else { "" };
        format!(
            r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr>{vanish}</w:pPr><w:r>{vanish}<w:t>{text}</w:t></w:r></w:p>"#
        )
    };
    let numbering = (
        "word/numbering.xml",
        format!(
            r#"<w:numbering xmlns:w="{W}"><w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
        ),
    );
    // The hidden item also holds an empty run, which is no visible content either.
    let hidden_item = item("GONE", true).replace("</w:p>", "<w:r></w:r></w:p>");
    let hidden = package(
        &[item("ONE", false), hidden_item, item("TWO", false)].concat(),
        "",
        None,
        std::slice::from_ref(&numbering),
    );
    let reference = package(
        &[item("ONE", false), item("TWO", false)].concat(),
        "",
        None,
        std::slice::from_ref(&numbering),
    );
    for format in FORMATS {
        let filtered = extract(&hidden, Some(final_view()), format.clone()).await;
        let expected = extract(&reference, Some(final_view()), format.clone()).await;
        assert_eq!(filtered, expected, "{format:?}");
    }
}

/// The page breaks a parse of `bytes` records, with hidden text left out.
fn page_breaks_without_hidden_text(bytes: &[u8]) -> usize {
    use crate::extraction::docx::parser::{DocumentElement, ParseOptions, parse_document_with_options};
    let limits = crate::extractors::security::SecurityLimits::default();
    let mut budget = crate::extractors::security::SecurityBudget::from_limits(&limits);
    let options = ParseOptions {
        include_hidden_text: false,
        include_comments: true,
    };
    let (document, _) = parse_document_with_options(bytes, &mut budget, &limits, options).expect("DOCX parses");
    document
        .elements
        .iter()
        .filter(|element| matches!(element, DocumentElement::PageBreak))
        .count()
}

#[test]
fn a_hidden_run_adds_no_page_break_and_does_not_count_as_text_before_one() {
    let notes = (
        "word/footnotes.xml",
        format!(
            r#"<w:footnotes xmlns:w="{W}"><w:footnote w:id="1"><w:p><w:r><w:t>NOTE</w:t></w:r></w:p></w:footnote></w:footnotes>"#
        ),
    );
    let cases = [
        // A rendered-page-break hint inside a hidden run.
        (
            r#"<w:p><w:r><w:t>A</w:t></w:r><w:r><w:rPr><w:vanish/></w:rPr><w:lastRenderedPageBreak/><w:t>H</w:t></w:r></w:p><w:p><w:r><w:t>B</w:t></w:r></w:p>"#,
            r#"<w:p><w:r><w:t>A</w:t></w:r></w:p><w:p><w:r><w:t>B</w:t></w:r></w:p>"#,
        ),
        // A hidden note reference between an authored break and the hint Word left for it.
        (
            r#"<w:p><w:r><w:t>A</w:t><w:br w:type="page"/></w:r><w:r><w:rPr><w:vanish/></w:rPr><w:footnoteReference w:id="1"/></w:r><w:r><w:lastRenderedPageBreak/><w:t>B</w:t></w:r></w:p>"#,
            r#"<w:p><w:r><w:t>A</w:t><w:br w:type="page"/></w:r><w:r><w:lastRenderedPageBreak/><w:t>B</w:t></w:r></w:p>"#,
        ),
    ];
    for (body, reference) in cases {
        let extra = std::slice::from_ref(&notes);
        assert_eq!(
            page_breaks_without_hidden_text(&package(body, "", None, extra)),
            page_breaks_without_hidden_text(&package(reference, "", None, extra)),
            "{body}"
        );
    }
}

#[tokio::test]
async fn a_text_box_keeps_its_current_paragraph_style_over_a_tracked_older_one() {
    let body = r#"<w:p><w:r><w:drawing><wp:inline xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"><a:graphic xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:graphicData><wps:wsp xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><wps:txbx><w:txbxContent><w:p><w:r><w:t>BOX_VISIBLE</w:t></w:r></w:p><w:p><w:pPr><w:pStyle w:val="HiddenPara"/><w:pPrChange w:id="9" w:author="A"><w:pPr><w:pStyle w:val="Normal"/></w:pPr></w:pPrChange></w:pPr><w:r><w:t>BOX_STYLE_HIDDEN</w:t></w:r></w:p></w:txbxContent></wps:txbx></wps:wsp></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#;
    let styles = r#"<w:style w:type="paragraph" w:styleId="Normal"/><w:style w:type="paragraph" w:styleId="HiddenPara"><w:rPr><w:vanish/></w:rPr></w:style>"#;
    let content = extract(
        &package(body, styles, None, &[]),
        Some(final_view()),
        OutputFormat::Plain,
    )
    .await;
    assert!(content.contains("BOX_VISIBLE"), "{content}");
    assert!(!content.contains("BOX_STYLE_HIDDEN"), "{content}");
}

/// A paragraph whose current `w:pPr` is `current` and whose tracked older `w:pPr` is `older`.
fn paragraph_with_tracked_older_properties(current: &str, older: &str, text: &str) -> String {
    format!(
        r#"<w:p><w:pPr>{current}<w:pPrChange w:id="9" w:author="A"><w:pPr>{older}</w:pPr></w:pPrChange></w:pPr><w:r><w:t>{text}</w:t></w:r></w:p>"#
    )
}

const HIDDEN_PARAGRAPH_STYLES: &str = r#"<w:style w:type="paragraph" w:styleId="Normal"/><w:style w:type="paragraph" w:styleId="HiddenPara"><w:rPr><w:vanish/></w:rPr></w:style>"#;

#[tokio::test]
async fn a_paragraph_is_hidden_by_its_current_style_not_a_tracked_older_one() {
    let hidden_now = paragraph_with_tracked_older_properties(
        r#"<w:pStyle w:val="HiddenPara"/>"#,
        r#"<w:pStyle w:val="Normal"/>"#,
        "STYLE_HIDDEN_NOW",
    );
    let visible_now = paragraph_with_tracked_older_properties(
        r#"<w:pStyle w:val="Normal"/>"#,
        r#"<w:pStyle w:val="HiddenPara"/>"#,
        "STYLE_VISIBLE_NOW",
    );
    let body = format!(
        "<w:p><w:r><w:t>BODY_VISIBLE</w:t></w:r></w:p>{hidden_now}{visible_now}<w:tbl><w:tr><w:tc>{hidden_now}{visible_now}</w:tc></w:tr></w:tbl>"
    );
    for format in FORMATS {
        let content = extract(
            &package(&body, HIDDEN_PARAGRAPH_STYLES, None, &[]),
            Some(final_view()),
            format.clone(),
        )
        .await;
        assert!(content.contains("BODY_VISIBLE"), "{format:?}: {content}");
        assert!(!content.contains("STYLE_HIDDEN_NOW"), "{format:?}: {content}");
        assert_eq!(content.matches("STYLE_VISIBLE_NOW").count(), 2, "{format:?}: {content}");
    }
}

//! HTML renders Markdown from the element tree, which spells some values differently from the
//! source: a redacted value must be absent from every output format (#5078).

#![cfg(all(feature = "html", feature = "redaction", feature = "tokio-runtime"))]

use xberg::core::config::redaction::{RedactionConfig, RedactionTerm};
use xberg::types::redaction::RedactionStrategy;
use xberg::{ExtractInput, ExtractedDocument, ExtractionConfig, OutputFormat, extract};

const FORMATS: [OutputFormat; 5] = [
    OutputFormat::Plain,
    OutputFormat::Markdown,
    OutputFormat::Djot,
    OutputFormat::Html,
    OutputFormat::Json,
];

/// `None` when the extraction is refused, which gives the caller no output at all.
async fn run(html: &str, format: OutputFormat, term: Option<&str>) -> Option<ExtractedDocument> {
    let config = ExtractionConfig {
        output_format: format,
        use_cache: false,
        include_document_structure: true,
        redaction: term.map(|term| RedactionConfig {
            strategy: RedactionStrategy::Mask,
            custom_terms: vec![RedactionTerm::labeled("private", term)],
            ..Default::default()
        }),
        ..Default::default()
    };
    let input = ExtractInput::from_bytes(html.as_bytes().to_vec(), "text/html", None);
    let mut batch = extract(input, &config).await.ok()?;
    batch.results.pop()
}

fn serialized(document: &ExtractedDocument) -> String {
    serde_json::to_string(document).expect("serialize the full extraction result")
}

#[tokio::test]
async fn a_link_target_with_a_space_is_absent_from_every_output_format() {
    let html = r#"<p>See <a href="Zarnak Quill.pdf">report</a> now.</p>"#;
    let baseline = run(html, OutputFormat::Markdown, None).await.expect("baseline");
    assert!(baseline.content.contains("Zarnak%20Quill.pdf"), "{}", baseline.content);

    for format in FORMATS {
        let redacted = run(html, format.clone(), Some("Zarnak Quill"))
            .await
            .unwrap_or_else(|| panic!("{format:?} returned no result"));
        let output = serialized(&redacted);
        assert!(!output.contains("Zarnak"), "{format:?}: {output}");
        assert!(output.contains("[REDACTED]"), "{format:?}: {output}");
    }
}

#[tokio::test]
async fn a_link_title_with_quotes_is_absent_from_every_output_format() {
    let html = r#"<p>See <a href="a.pdf" title='Zarnak "Q" file'>report</a> now.</p>"#;
    let baseline = run(html, OutputFormat::Markdown, None).await.expect("baseline");
    assert!(
        baseline.content.contains(r#"Zarnak \"Q\" file"#),
        "{}",
        baseline.content
    );

    for format in FORMATS {
        let redacted = run(html, format.clone(), Some(r#"Zarnak "Q""#))
            .await
            .unwrap_or_else(|| panic!("{format:?} returned no result"));
        let output = serialized(&redacted);
        assert!(!output.contains("Zarnak"), "{format:?}: {output}");
    }
}

#[tokio::test]
async fn a_picture_title_in_a_table_cell_is_absent_from_every_output_format() {
    let html = concat!(
        "<table><tr><th>Mark</th></tr>",
        r#"<tr><td><img src="a.png" alt="logo" title='Zarnak "Q" mark'></td></tr></table>"#,
    );
    let baseline = run(html, OutputFormat::Markdown, None).await.expect("baseline");
    assert!(baseline.content.contains("Zarnak"), "{}", baseline.content);
    assert!(
        baseline.tables.iter().all(|table| table.cell_annotations.is_empty()),
        "{:?}",
        baseline.tables
    );

    let mut returned = Vec::new();
    for format in FORMATS {
        // A table has no verified plain rebuild in some formats, which are then refused.
        let Some(redacted) = run(html, format.clone(), Some(r#"Zarnak "Q""#)).await else {
            continue;
        };
        let output = serialized(&redacted);
        assert!(!output.contains("Zarnak"), "{format:?}: {output}");
        returned.push(format);
    }
    assert!(returned.contains(&OutputFormat::Plain), "{returned:?}");
    assert!(returned.contains(&OutputFormat::Json), "{returned:?}");
}

#[tokio::test]
async fn a_picture_title_in_a_paragraph_is_absent_from_every_output_format() {
    let html = r#"<p><img src="a.png" alt="logo" title='Zarnak "Q" mark'></p>"#;
    let baseline = run(html, OutputFormat::Markdown, None).await.expect("baseline");
    assert!(baseline.content.contains("Zarnak"), "{}", baseline.content);

    let mut returned = Vec::new();
    for format in FORMATS {
        let Some(redacted) = run(html, format.clone(), Some(r#"Zarnak "Q""#)).await else {
            continue;
        };
        let output = serialized(&redacted);
        assert!(!output.contains("Zarnak"), "{format:?}: {output}");
        returned.push(format);
    }
    assert!(returned.contains(&OutputFormat::Plain), "{returned:?}");
}

/// An EPUB of one chapter that holds `body`.
#[cfg(feature = "office")]
fn epub(body: &str) -> Vec<u8> {
    use std::io::Write as _;

    let container = r#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#;
    let package = r#"<?xml version="1.0"?><package version="3.0" unique-identifier="id" xmlns="http://www.idpf.org/2007/opf"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Book</dc:title></metadata><manifest><item id="c" href="c.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c"/></spine></package>"#;
    let chapter = format!(r#"<html xmlns="http://www.w3.org/1999/xhtml"><body>{body}</body></html>"#);

    let mut cursor = std::io::Cursor::new(Vec::new());
    let mut writer = zip::ZipWriter::new(&mut cursor);
    let options = zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Stored);
    for (name, content) in [
        ("mimetype", "application/epub+zip"),
        ("META-INF/container.xml", container),
        ("content.opf", package),
        ("c.xhtml", chapter.as_str()),
    ] {
        writer.start_file(name, options).expect("start a zip entry");
        writer.write_all(content.as_bytes()).expect("write a zip entry");
    }
    writer.finish().expect("finish the zip");
    cursor.into_inner()
}

#[cfg(feature = "office")]
#[tokio::test]
async fn an_epub_heading_split_by_a_custom_superscript_mark_is_refused() {
    let config = |redaction| ExtractionConfig {
        output_format: OutputFormat::Markdown,
        use_cache: false,
        html_options: Some(xberg::ConversionOptions {
            sup_symbol: "!".to_string(),
            ..Default::default()
        }),
        redaction,
        ..Default::default()
    };
    let input = || ExtractInput::from_bytes(epub("<h1>Zarnak<sup>Quill</sup></h1>"), "application/epub+zip", None);

    let baseline = extract(input(), &config(None)).await.expect("baseline");
    let content = &baseline.results[0].content;
    assert!(content.contains("Zarnak!Quill!"), "{content}");

    let redaction = RedactionConfig {
        strategy: RedactionStrategy::Mask,
        custom_terms: vec![RedactionTerm::labeled("private", "ZarnakQuill")],
        ..Default::default()
    };
    let error = extract(input(), &config(Some(redaction)))
        .await
        .expect_err("a heading that cannot be proved must be refused");
    assert!(error.to_string().contains("styled HTML heading redaction"), "{error}");
}

#[tokio::test]
async fn a_term_split_by_a_custom_mark_is_absent_from_markdown() {
    let config = |redact: bool| ExtractionConfig {
        output_format: OutputFormat::Markdown,
        use_cache: false,
        include_document_structure: true,
        html_options: Some(xberg::ConversionOptions {
            sup_symbol: "!".to_string(),
            sub_symbol: "!".to_string(),
            underline_symbol: "!!".to_string(),
            ..Default::default()
        }),
        redaction: redact.then(|| RedactionConfig {
            strategy: RedactionStrategy::Mask,
            custom_terms: vec![RedactionTerm::labeled("private", "ZarnakQuill")],
            ..Default::default()
        }),
        ..Default::default()
    };

    for (html, written) in [
        ("<p>Zarnak<sup>Quill</sup></p>", "Zarnak!Quill!"),
        ("<p>Zarnak<sub>Quill</sub></p>", "Zarnak!Quill!"),
        ("<ul><li>Zarnak<u>Quill</u></li></ul>", "Zarnak!!Quill!!"),
    ] {
        let input = || ExtractInput::from_bytes(html.as_bytes().to_vec(), "text/html", None);
        let baseline = extract(input(), &config(false)).await.expect("baseline");
        let content = &baseline.results[0].content;
        assert!(content.contains(written), "{content}");

        let redacted = extract(input(), &config(true)).await.expect("redaction");
        let output = serialized(&redacted.results[0]);
        assert!(!output.contains("Quill"), "{html}: {output}");
        assert!(output.contains("[REDACTED]"), "{html}: {output}");
    }

    let cell = "<table><tr><th>Mark</th></tr><tr><td>Zarnak<sup>Quill</sup></td></tr></table>";
    let input = ExtractInput::from_bytes(cell.as_bytes().to_vec(), "text/html", None);
    let baseline = extract(input, &config(false)).await.expect("baseline");
    let content = &baseline.results[0].content;
    assert!(content.contains("Zarnak!Quill!"), "{content}");

    let input = ExtractInput::from_bytes(cell.as_bytes().to_vec(), "text/html", None);
    let redacted = extract(input, &config(true)).await.expect("redaction");
    let output = serialized(&redacted.results[0]);
    assert!(!output.contains("Quill"), "{output}");
    assert!(output.contains("[REDACTED]"), "{output}");
}

#[tokio::test]
async fn markdown_with_a_term_split_by_a_kept_tag_is_refused() {
    let config = |term: Option<&str>| ExtractionConfig {
        output_format: OutputFormat::Markdown,
        use_cache: false,
        html_options: Some(xberg::ConversionOptions {
            preserve_tags: vec!["kbd".to_string()],
            ..Default::default()
        }),
        redaction: term.map(|term| RedactionConfig {
            strategy: RedactionStrategy::Mask,
            custom_terms: vec![RedactionTerm::labeled("private", term)],
            ..Default::default()
        }),
        ..Default::default()
    };
    let input = |html: &str| ExtractInput::from_bytes(html.as_bytes().to_vec(), "text/html", None);

    for (html, written) in [
        ("<p>Zarnak<kbd>Quill</kbd></p>", "Zarnak<kbd>Quill</kbd>"),
        (
            "<table><tr><th>Mark</th></tr><tr><td>Zarnak<kbd>Quill</kbd></td></tr></table>",
            "Zarnak<kbd>Quill</kbd>",
        ),
    ] {
        let baseline = extract(input(html), &config(None)).await.expect("baseline");
        let content = &baseline.results[0].content;
        assert!(content.contains(written), "{content}");

        extract(input(html), &config(Some("ZarnakQuill")))
            .await
            .expect_err("a term that only the kept tags split must be refused");
    }

    let html = r#"<p><kbd title="key">K</kbd> then ZarnakQuill.</p>"#;
    let redacted = extract(input(html), &config(Some("ZarnakQuill")))
        .await
        .expect("redaction");
    let content = &redacted.results[0].content;
    assert!(content.contains(r#"<kbd title="key">K</kbd>"#), "{content}");
    assert!(!content.contains("ZarnakQuill"), "{content}");
}

#[tokio::test]
async fn a_metadata_name_is_absent_from_every_output_format() {
    let html = concat!(
        r#"<html><head><meta name="Zarnak Quill" content="x"></head>"#,
        "<body><p>Text.</p></body></html>",
    );
    let baseline = run(html, OutputFormat::Markdown, None).await.expect("baseline");
    assert!(serialized(&baseline).contains("Zarnak Quill"), "{}", baseline.content);

    let mut returned = Vec::new();
    for format in FORMATS {
        let Some(redacted) = run(html, format.clone(), Some("Zarnak Quill")).await else {
            continue;
        };
        let output = serialized(&redacted);
        assert!(!output.contains("Zarnak"), "{format:?}: {output}");
        returned.push(format);
    }
    assert!(returned.contains(&OutputFormat::Plain), "{returned:?}");
    assert!(returned.contains(&OutputFormat::Json), "{returned:?}");
}

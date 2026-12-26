//! Markdown and Djot of HTML are written from the element tree (#5078).

#![cfg(feature = "html")]

mod helpers;

use helpers::extract_bytes_document_blocking;
use xberg::core::config::{ExtractionConfig, OutputFormat};
use xberg::types::document_structure::NodeContent;
use xberg::{ConversionOptions, ExtractedDocument};

fn extract_with(html: &str, output_format: OutputFormat, html_options: Option<ConversionOptions>) -> ExtractedDocument {
    let config = ExtractionConfig {
        output_format,
        html_options,
        use_cache: false,
        ..Default::default()
    };
    extract_bytes_document_blocking(html.as_bytes(), "text/html", &config).expect("HTML extraction must succeed")
}

fn content(html: &str, output_format: OutputFormat) -> String {
    extract_with(html, output_format, None).content
}

#[test]
fn should_write_a_block_quote() {
    let html = "<blockquote><p>Quoted <strong>words</strong>.</p></blockquote><p>After.</p>";

    assert_eq!(content(html, OutputFormat::Markdown), "> Quoted **words**.\n\nAfter.\n");
    assert_eq!(content(html, OutputFormat::Djot), "> Quoted *words*.\n> \nAfter.\n");
}

#[test]
fn should_nest_a_list_and_a_code_block_under_their_item() {
    let html = "<ul><li>outer<ul><li>inner</li></ul><pre><code>run</code></pre></li></ul>";

    let markdown = content(html, OutputFormat::Markdown);
    let lines: Vec<&str> = markdown
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.is_empty())
        .collect();

    assert_eq!(lines, ["- outer", "  * inner", "  ```", "  run", "  ```"]);
}

#[test]
fn should_keep_an_image_in_its_sentence() {
    let html = r#"<p>See <img src="a.png" alt="cat"> here.</p>"#;

    assert_eq!(content(html, OutputFormat::Markdown), "See ![cat](a.png) here.\n");
    assert_eq!(content(html, OutputFormat::Djot), "See ![cat](a.png) here.\n");
}

#[test]
fn should_keep_an_image_in_its_table_cell() {
    let html = r#"<table><tr><th>Pic</th></tr><tr><td><img src="a.png" alt="cat"></td></tr></table>"#;

    assert_eq!(
        content(html, OutputFormat::Markdown),
        "| Pic |\n| --- |\n| ![cat](a.png) |\n"
    );
}

#[test]
fn should_keep_an_image_in_a_heading_named_by_keep_inline_images_in() {
    let html = r#"<h1>Title <img src="a.png" alt="logo"></h1>"#;
    let options = ConversionOptions {
        keep_inline_images_in: vec!["h1".to_string()],
        ..Default::default()
    };

    for format in [OutputFormat::Markdown, OutputFormat::Djot] {
        let document = extract_with(html, format, Some(options.clone()));
        assert_eq!(document.content, "# Title ![logo](a.png)\n");
    }
}

#[test]
fn should_write_the_alt_text_of_a_heading_image_by_default() {
    let html = r#"<h1>Title <img src="a.png" alt="logo"></h1>"#;

    assert_eq!(content(html, OutputFormat::Markdown), "# Title logo\n");
}

#[test]
fn should_keep_the_formatting_characters_of_alt_text() {
    let html = r#"<p><img src="a.png" alt="a *b* `c` _d_ ~~e~~ [f]"></p>"#;

    let document = extract_with(html, OutputFormat::Markdown, None);
    let labels: Vec<Option<&str>> = document.uris.iter().map(|uri| uri.label.as_deref()).collect();

    assert_eq!(labels, [Some("a *b* `c` _d_ ~~e~~ [f]")]);
}

#[test]
fn should_match_a_cell_with_a_pipe_in_code_to_its_table() {
    let html = "<table><tr><th>Command</th></tr><tr><td><code>a|b</code></td></tr></table>";

    let document = extract_with(html, OutputFormat::Markdown, None);
    let cells: Vec<&Vec<Vec<String>>> = document.tables.iter().map(|table| &table.cells).collect();

    assert_eq!(cells, [&vec![vec!["Command".to_string()], vec!["a|b".to_string()]]]);
}

#[test]
fn should_give_a_table_nested_in_a_data_table_an_element() {
    let html = "<table><tr><td>Label</td><td><table><tr><td>A</td><td>B</td></tr></table></td></tr></table>";
    let config = ExtractionConfig {
        output_format: OutputFormat::Markdown,
        include_document_structure: true,
        use_cache: false,
        ..Default::default()
    };

    let document =
        extract_bytes_document_blocking(html.as_bytes(), "text/html", &config).expect("HTML extraction must succeed");
    let structure = document.document.expect("the document structure was asked for");
    let table_nodes = structure
        .nodes
        .iter()
        .filter(|node| matches!(node.content, NodeContent::Table { .. }))
        .count();

    assert_eq!(document.tables.len(), 2);
    assert_eq!(table_nodes, 2);
}

const LAYOUT_TABLE: &str =
    r#"<table><tr><td><a href="/a">One</a> <a href="/b">Two</a> <a href="/c">Six</a></td></tr></table>"#;

#[test]
fn should_write_a_layout_table_as_the_converter_does_in_markdown() {
    let document = extract_with(LAYOUT_TABLE, OutputFormat::Markdown, None);

    assert_eq!(document.content, "- [One](/a) [Two](/b) [Six](/c)\n");
    assert_eq!(document.tables.len(), 1);
}

#[test]
fn should_place_a_layout_table_once_in_other_outputs() {
    let document = extract_with(LAYOUT_TABLE, OutputFormat::Html, None);

    assert_eq!(document.content.matches("<table").count(), 1);
    assert_eq!(document.content.matches("One").count(), 1);
    assert_eq!(document.content.matches("<li>").count(), 0);
}

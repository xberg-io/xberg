//! Markdown and Djot of HTML are written from the element tree (#5078).

#![cfg(feature = "html")]

mod helpers;

use helpers::extract_bytes_document_blocking;
use html_to_markdown_rs::options::LinkStyle;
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
fn should_keep_ordered_link_and_image_metadata_under_preserved_emphasis() {
    let html = r#"<html><body>
<p><a href="https://example.test/one" title="First">First label</a>
<img src="outside.png" alt="Outside image" width="12" height="10"></p>
<p><strong><em><a href="https://example.test/one" title="Second">Second label</a>
<img src="inside.png" alt="Inside image" width="14" height="11"></em></strong></p>
<p><a href="https://example.test/one" title="Third">Third label</a></p>
<p>Keep <strong>visible emphasis</strong>.</p>
</body></html>"#;

    for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let doc = extract_with(html, output_format.clone(), None);
        let metadata = doc
            .metadata
            .format
            .as_ref()
            .and_then(xberg::types::FormatMetadata::html)
            .expect("HTML metadata");
        let links: Vec<_> = metadata
            .links
            .iter()
            .map(|link| (link.href.as_str(), link.text.as_str(), link.title.as_deref()))
            .collect();
        assert_eq!(
            links,
            [
                ("https://example.test/one", "First label", Some("First")),
                ("https://example.test/one", "Second label", Some("Second")),
                ("https://example.test/one", "Third label", Some("Third")),
            ]
        );
        let images: Vec<_> = metadata
            .images
            .iter()
            .map(|image| {
                (
                    image.src.as_str(),
                    image.alt.as_deref(),
                    image.dimensions.as_ref().map(|d| (d.width, d.height)),
                )
            })
            .collect();
        assert_eq!(
            images,
            [
                ("outside.png", Some("Outside image"), Some((12, 10))),
                ("inside.png", Some("Inside image"), Some((14, 11))),
            ]
        );
        if output_format == OutputFormat::Markdown {
            assert!(doc.content.contains("Keep **visible emphasis**."));
        }
    }
}

#[test]
fn should_honor_caller_preserve_tags_for_html_metadata() {
    let html = r#"<html><body><p><a href="https://example.test/one">Outside</a>
<strong><a href="https://example.test/two">Inside</a></strong></p></body></html>"#;
    let options = ConversionOptions {
        preserve_tags: vec!["strong".to_string()],
        ..Default::default()
    };
    let doc = extract_with(html, OutputFormat::Markdown, Some(options));
    let metadata = doc
        .metadata
        .format
        .as_ref()
        .and_then(xberg::types::FormatMetadata::html)
        .expect("HTML metadata");
    let links: Vec<_> = metadata.links.iter().map(|link| link.text.as_str()).collect();
    assert_eq!(links, ["Outside"]);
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
        "| Pic           |\n| ------------- |\n| ![cat](a.png) |\n"
    );
}

#[test]
fn should_pad_table_cells_unless_compact_tables_is_set() {
    let html = "<table><tr><th>Name</th><th>N</th></tr><tr><td>A</td><td>12345</td></tr></table>";
    let compact = ConversionOptions {
        compact_tables: true,
        ..Default::default()
    };

    for format in [OutputFormat::Markdown, OutputFormat::Djot] {
        assert_eq!(
            content(html, format.clone()),
            "| Name | N     |\n| ---- | ----- |\n| A    | 12345 |\n"
        );
        assert_eq!(
            extract_with(html, format, Some(compact.clone())).content,
            "| Name | N |\n| --- | --- |\n| A | 12345 |\n"
        );
    }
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

    let plain = extract_with(html, OutputFormat::Plain, Some(options.clone()));
    assert!(!plain.content.contains("!["), "{}", plain.content);
    assert!(plain.content.contains("Title"), "{}", plain.content);
    assert!(plain.content.contains("logo"), "{}", plain.content);
}

#[test]
fn should_leave_heading_picture_markup_out_of_the_document_structure() {
    let html = r#"<h1>Title <img src="a.png" alt="logo"></h1>"#;
    let mut config = ExtractionConfig {
        html_options: Some(ConversionOptions {
            keep_inline_images_in: vec!["h1".to_string()],
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    };
    config.include_document_structure = true;

    let document = extract_bytes_document_blocking(html.as_bytes(), "text/html", &config).expect("extraction");
    let structure = serde_json::to_string(&document.document).expect("serialize the structure");

    assert!(structure.contains("Title"), "{structure}");
    assert!(!structure.contains("![logo]"), "{structure}");
}

#[test]
fn should_write_a_kept_tag_as_markup_in_markdown_and_djot() {
    let html = r#"<p>Press <kbd>K</kbd> now.</p><table><tr><th>Key</th></tr><tr><td><kbd>Q</kbd></td></tr></table>"#;
    let options = ConversionOptions {
        preserve_tags: vec!["kbd".to_string()],
        ..Default::default()
    };

    for format in [OutputFormat::Markdown, OutputFormat::Djot] {
        let content = extract_with(html, format, Some(options.clone())).content;
        assert!(content.contains("Press <kbd>K</kbd> now."), "{content}");
        assert!(content.contains("<kbd>Q</kbd>"), "{content}");
    }

    let content = extract_with(html, OutputFormat::Html, Some(options.clone())).content;
    assert!(content.contains("&lt;kbd&gt;K&lt;/kbd&gt;"), "{content}");

    let attributed = r#"<p><kbd title="key">K</kbd></p>"#;
    let content = extract_with(attributed, OutputFormat::Html, Some(options)).content;
    assert!(content.contains("&lt;kbd title="), "{content}");
    assert!(!content.contains("<kbd"), "{content}");
}

#[test]
fn should_write_the_alternative_text_of_a_picture_whose_address_is_not_allowed() {
    let options = ConversionOptions {
        keep_inline_images_in: vec!["h1".to_string()],
        ..Default::default()
    };
    let html = concat!(
        r#"<h1>Title <img src="file:///a.png" alt="logo"></h1>"#,
        r#"<p>See <img src="file:///b.png" alt="cat"> here.</p>"#,
    );

    let content = extract_with(html, OutputFormat::Markdown, Some(options)).content;

    assert!(content.contains("# Title logo\n"), "{content}");
    assert!(content.contains("See cat here."), "{content}");
    assert!(!content.contains("file:"), "{content}");
}

#[test]
fn should_number_reference_links_after_the_numbers_of_the_text() {
    let html = r#"<p>As [1] says, see <a href="https://example.com/a">this</a>.</p>"#;
    let options = ConversionOptions {
        link_style: LinkStyle::Reference,
        ..Default::default()
    };

    for format in [OutputFormat::Markdown, OutputFormat::Djot] {
        let content = extract_with(html, format, Some(options.clone())).content;
        assert!(content.contains("[this][2]"), "{content}");
        assert!(content.contains("[2]: https://example.com/a"), "{content}");
    }
}

#[test]
fn should_write_a_task_list_checkbox_as_an_input_in_html() {
    let html = r#"<ul><li><input type="checkbox" checked> done</li><li><input type="checkbox"> open</li></ul>"#;

    let output = content(html, OutputFormat::Html);

    assert!(
        output.contains(r#"<input type="checkbox" checked="" disabled="" /> done"#),
        "{output}"
    );
    assert!(
        output.contains(r#"<input type="checkbox" disabled="" /> open"#),
        "{output}"
    );
    assert!(!output.contains("[x]"), "{output}");
    assert!(content(html, OutputFormat::Markdown).contains("[x] done"));
}

#[test]
fn should_mark_inserted_text_in_djot() {
    let html = "<p>Now <ins>added</ins> and <u>lined</u>.</p>";

    assert_eq!(content(html, OutputFormat::Djot), "Now {+added+} and lined.\n");
    assert!(!content(html, OutputFormat::Plain).contains('\u{e013}'));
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

#[cfg(feature = "chunking")]
#[test]
fn should_read_chunk_headings_from_the_body_of_a_plain_extraction() {
    let html = "<html><head><title>Cover</title></head><body><h1>Report</h1><p>Body text.</p></body></html>";
    let config = ExtractionConfig {
        output_format: OutputFormat::Plain,
        // The semantic chunker with overlap looks its headings up in the Markdown rendering.
        chunking: Some(xberg::ChunkingConfig {
            chunker_type: xberg::ChunkerType::Semantic,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    };

    let document = extract_bytes_document_blocking(html.as_bytes(), "text/html", &config).expect("extraction");
    let headings: Vec<String> = document
        .chunks
        .iter()
        .filter_map(|chunk| chunk.metadata.heading_context.as_ref())
        .flat_map(|context| context.headings.iter().map(|heading| heading.text.clone()))
        .collect();

    assert!(!headings.is_empty());
    assert!(headings.iter().all(|heading| heading == "Report"), "{headings:?}");
}

#[test]
fn should_keep_a_line_break_at_the_end_of_an_address_link() {
    let html = r#"<p><a href="mailto:a@example.com">a@example.com<br /></a><em>Web link: </em>beta</p>"#;

    assert_eq!(content(html, OutputFormat::Plain), "a@example.com\nWeb link: beta");
    let markdown = content(html, OutputFormat::Markdown);
    assert!(markdown.contains("a@example.com"), "{markdown:?}");
    assert!(!markdown.contains("a@example.comWeb"), "{markdown:?}");
    assert!(markdown.contains("Web link"), "{markdown:?}");
}

#[test]
fn should_read_elements_inside_emphasized_text() {
    let span = r#"<p><b><span class="x">Total</span></b> due</p>"#;
    assert_eq!(content(span, OutputFormat::Plain), "Total due");
    assert_eq!(content(span, OutputFormat::Markdown), "**Total** due\n");
    let link = r#"<p>see <b><a href="https://example.com/">the report</a></b> now</p>"#;
    assert_eq!(content(link, OutputFormat::Plain), "see the report now");
    assert_eq!(
        content(link, OutputFormat::Markdown),
        "see [**the report**](https://example.com/) now\n"
    );
    let table = r#"<table><tr><td><b><a href="https://example.com/">cell link</a></b></td></tr></table>"#;
    assert_eq!(content(table, OutputFormat::Plain), "cell link");
    let markdown = content(table, OutputFormat::Markdown);
    assert!(
        markdown.contains("| [**cell link**](https://example.com/) |"),
        "{markdown}"
    );
    assert!(!markdown.contains('<'), "{markdown}");
    let list = r#"<ul><li><i><span class="x">first item</span></i></li><li>second item</li></ul>"#;
    assert_eq!(content(list, OutputFormat::Plain), "first item\nsecond item");
    assert_eq!(content(list, OutputFormat::Markdown), "- *first item*\n- second item\n");
    let picture = r#"<p><b><img alt="dot" src="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=="> paid</b></p>"#;
    let plain = content(picture, OutputFormat::Plain);
    assert_eq!(plain.chars().count(), 132, "{plain}");
    assert!(plain.starts_with("paid"), "{plain}");
    assert!(plain.contains("![dot](data:image/png;base64,"), "{plain}");
    let markdown = content(picture, OutputFormat::Markdown);
    assert_eq!(markdown.chars().count(), 135, "{markdown}");
    assert!(markdown.contains("**paid**"), "{markdown}");
    assert!(markdown.contains("![dot](data:image/png;base64,"), "{markdown}");
}

#[test]
fn should_not_print_emphasis_markers_that_markdown_cannot_place_in_plain_text() {
    for (html, plain) in [
        (
            "<p>Figure 1<b>. T</b>he river in spring</p>",
            "Figure 1. The river in spring",
        ),
        ("<p>one <i>(two)</i>three</p>", "one (two)three"),
        ("<p>one <strong class=\"x\">two</strong>three</p>", "one twothree"),
        ("<p>one <del>. T</del>he</p>", "one . The"),
    ] {
        assert_eq!(content(html, OutputFormat::Plain), plain, "{html}");
    }
}

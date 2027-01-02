use super::*;

fn with_options(output_format: OutputFormat, options: html_to_markdown_rs::ConversionOptions) -> ExtractionConfig {
    ExtractionConfig {
        html_options: Some(options),
        ..uncached(output_format)
    }
}

pub(super) async fn extract_epub(epub: &[u8], config: &ExtractionConfig) -> InternalDocument {
    EpubExtractor::new()
        .extract_content(epub, "application/epub+zip", config)
        .await
        .expect("EPUB extraction must succeed")
}

#[tokio::test]
async fn should_keep_the_hidden_text_that_hidden_content_asks_for() {
    use html_to_markdown_rs::options::HiddenContent;

    let body = concat!(
        r#"<p>a</p><p hidden="hidden">b</p><p style="display: none">c</p>"#,
        "<template><p>d</p></template><noscript><p>e</p></noscript>",
    );

    for (hidden_content, expected) in [
        (HiddenContent::Drop, vec!["a"]),
        (HiddenContent::Reachable, vec!["a", "b", "c"]),
        (HiddenContent::All, vec!["a", "b", "c", "d", "e"]),
    ] {
        let options = html_to_markdown_rs::ConversionOptions {
            hidden_content,
            ..Default::default()
        };

        let document = extract_chapter(body, &with_options(OutputFormat::Markdown, options)).await;

        assert_eq!(element_texts(&document), expected, "{hidden_content:?}");
    }
}

#[tokio::test]
async fn should_keep_only_text_past_max_depth_and_warn() {
    let options = html_to_markdown_rs::ConversionOptions {
        max_depth: Some(3),
        ..Default::default()
    };

    let document = extract_chapter(
        "<div><p>a <em>b</em></p><p>c</p></div>",
        &with_options(OutputFormat::Plain, options),
    )
    .await;

    assert_eq!(element_texts(&document), ["a b", "c"]);
    assert!(document.elements.iter().all(|element| element.annotations.is_empty()));
    let warnings: Vec<&str> = document
        .processing_warnings
        .iter()
        .map(|warning| warning.message.as_ref())
        .collect();
    assert_eq!(
        warnings,
        ["Spine item 'OEBPS/one.xhtml' nests past the depth limit of 3; only the text below it was kept"]
    );
}

#[tokio::test]
async fn should_read_an_element_as_the_one_its_data_as_attribute_names() {
    let body = r#"<span data-as="p">one</span><span data-as="p">two</span><div data-as="h2">T</div>"#;

    for (data_as_elements, expected) in [(None, vec!["one", "two", "T"]), (Some(Vec::new()), vec!["onetwo", "T"])] {
        let options = html_to_markdown_rs::ConversionOptions {
            data_as_elements,
            ..Default::default()
        };

        let document = extract_chapter(body, &with_options(OutputFormat::Markdown, options)).await;

        assert_eq!(element_texts(&document), expected);
    }
}

#[tokio::test]
async fn should_resolve_links_and_pictures_against_base_url() {
    let chapter = concat!(
        r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><base href="sub/"/></head><body>"#,
        r#"<p><a href="two.xhtml#x">next</a></p><p><img src="pic.png" alt="p"/></p></body></html>"#,
    );
    let epub = epub_with_members(
        r#"<item id="c1" href="one.xhtml" media-type="application/xhtml+xml"/><item id="p1" href="pic.png" media-type="image/png"/>"#,
        r#"<itemref idref="c1"/>"#,
        &[("OEBPS/one.xhtml", chapter), ("OEBPS/pic.png", "pic")],
    );
    let options = html_to_markdown_rs::ConversionOptions {
        base_url: Some("https://example.org/book/".to_string()),
        ..Default::default()
    };

    let document = extract_epub(&epub, &with_options(OutputFormat::Markdown, options)).await;

    let uris: Vec<&str> = document.uris.iter().map(|uri| uri.url.as_str()).collect();
    assert_eq!(
        uris,
        [
            "https://example.org/book/sub/two.xhtml#x",
            "https://example.org/book/sub/pic.png",
        ]
    );
    // The picture is still read from the archive by the address as written.
    assert_eq!(document.images.len(), 1);
    assert_eq!(
        document.images[0].source_path.as_deref(),
        Some("https://example.org/book/sub/pic.png")
    );
}

#[tokio::test]
async fn should_keep_preserved_elements_as_html_in_code_list_items_and_cells() {
    let options = html_to_markdown_rs::ConversionOptions {
        preserve_tags: vec!["kbd".to_string()],
        ..Default::default()
    };

    let document = extract_chapter(
        "<pre><code>a <kbd>K</kbd></code></pre><p><code><kbd>X</kbd></code></p><ul><li><kbd>L</kbd></li></ul><table><tr><th>H</th></tr><tr><td><kbd>C</kbd></td></tr></table>",
        &with_options(OutputFormat::Markdown, options),
    )
    .await;

    let texts: Vec<&str> = element_texts(&document)
        .into_iter()
        .filter(|text| !text.is_empty())
        .collect();
    assert_eq!(texts, ["a <kbd>K</kbd>", "<kbd>X</kbd>", "<kbd>L</kbd>"]);
    let markdown = crate::rendering::render_markdown(&document);
    assert!(markdown.contains("- <kbd>L</kbd>\n"), "{markdown}");
    assert!(markdown.contains("| <kbd>C</kbd> |"), "{markdown}");
}

pub(super) fn epub_with_label_chapter(body: &str) -> Vec<u8> {
    let chapter = format!(r#"<html xmlns="http://www.w3.org/1999/xhtml"><body>{body}</body></html>"#);
    epub_with_members(
        r#"<item id="c1" href="one.xhtml" media-type="application/xhtml+xml"/><item id="p1" href="label.png" media-type="image/png"/>"#,
        r#"<itemref idref="c1"/>"#,
        &[("OEBPS/one.xhtml", chapter.as_str()), ("OEBPS/label.png", "label")],
    )
}

#[tokio::test]
async fn should_keep_an_inline_image_in_its_line() {
    for (body, markdown) in [
        (
            r#"<p>See <img src="label.png" alt="label"/> here.</p>"#,
            "See ![label](label.png) here.",
        ),
        (
            r#"<ul><li><a href="https://example.org/"><img src="label.png" alt="label"/></a></li></ul>"#,
            "- [![label](label.png)](https://example.org/)",
        ),
    ] {
        let document = extract_epub(&epub_with_label_chapter(body), &uncached(OutputFormat::Markdown)).await;

        assert_eq!(crate::rendering::render_markdown(&document).trim_end(), markdown);
        assert_eq!(document.images.len(), 1);
    }
}

#[tokio::test]
async fn should_not_split_a_heading_at_its_picture() {
    let document = extract_epub(
        &epub_with_label_chapter(r#"<h1>A <img src="label.png" alt="label"/> title</h1>"#),
        &uncached(OutputFormat::Markdown),
    )
    .await;

    assert_eq!(element_texts(&document), ["A title", "label"]);
}

#[tokio::test]
async fn should_decode_entity_names_in_text_and_alternative_text() {
    let document = extract_chapter(
        r#"<p>&alpha; &le; 1</p><p><img src="none.png" alt="A &amp; B"/></p>"#,
        &uncached(OutputFormat::Markdown),
    )
    .await;

    assert_eq!(element_texts(&document), ["\u{3b1} \u{2264} 1", "A & B"]);
}

const MATHML: &str = r#"xmlns="http://www.w3.org/1998/Math/MathML""#;

#[tokio::test]
async fn should_not_let_a_backtick_in_an_equation_end_a_code_span() {
    let body = format!(
        r#"<p>See <math {MATHML}><semantics><mi>x</mi><annotation encoding="application/x-tex">a`b</annotation></semantics></math> then <code>c</code></p>"#
    );

    let document = extract_chapter(&body, &uncached(OutputFormat::Markdown)).await;
    let markdown = crate::rendering::render_markdown(&document);

    assert_eq!(markdown.trim_end(), "See $a&#96;b$ then `c`");
    assert!(
        pulldown_cmark::Parser::new(&markdown).any(|event| event == pulldown_cmark::Event::Code("c".into())),
        "{markdown}"
    );
}

#[tokio::test]
async fn should_convert_an_equation_that_uses_named_entities() {
    let body = |symbols: &str| format!("<p>Let <math {MATHML}>{symbols}<mn>1</mn></math> hold.</p>");
    let config = uncached(OutputFormat::Markdown);

    let named = extract_chapter(&body("<mi>&alpha;</mi><mo>&le;</mo>"), &config).await;
    let literal = extract_chapter(&body("<mi>\u{3b1}</mi><mo>\u{2264}</mo>"), &config).await;

    assert_eq!(named.recorded_formulas.len(), 1);
    let latex = &named.recorded_formulas[0].latex;
    assert_eq!(latex, &literal.recorded_formulas[0].latex);
    assert_eq!(element_texts(&named), [format!("Let ${latex}$ hold.")]);
}

#[tokio::test]
async fn should_read_display_math_from_the_attributes_of_the_start_tag_only() {
    let body = format!(
        concat!(
            r#"<p>a <math {m} alttext=" display=block" display="inline"><mi>x</mi></math> "#,
            r#"b <math {m} title="mode=display"><mi>y</mi></math> "#,
            r#"c <math {m} DISPLAY = 'Block'><mi>z</mi></math> "#,
            r#"d <math {m} mode="display"><mi>w</mi></math> "#,
            r#"e <math {m} alttext="v>0" display="block"><mi>v</mi></math> f</p>"#,
        ),
        m = MATHML
    );

    let document = extract_chapter(&body, &uncached(OutputFormat::Markdown)).await;

    assert_eq!(element_texts(&document), ["a $x$ b $y$ c $$z$$ d $$w$$ e $$v$$ f"]);
}

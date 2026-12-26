#![cfg(feature = "html")]

mod helpers;

use helpers::extract_bytes_document_blocking;
use xberg::core::config::{ExtractionConfig, OutputFormat};

const BR_HTML: &[u8] = b"<p>line one<br>line two</p>";

fn extract(bytes: &[u8], mime_type: &str, output_format: OutputFormat) -> String {
    let config = ExtractionConfig {
        output_format,
        use_cache: false,
        ..Default::default()
    };
    extract_bytes_document_blocking(bytes, mime_type, &config)
        .expect("input extracts through the public bytes API")
        .content
}

#[test]
fn should_keep_br_as_hard_line_break_in_markdown_output() {
    assert_eq!(
        extract(BR_HTML, "text/html", OutputFormat::Markdown),
        "line one\\\nline two\n"
    );
}

#[test]
fn should_render_br_markdown_as_two_lines_when_reread_by_comrak() {
    let markdown = extract(BR_HTML, "text/html", OutputFormat::Markdown);

    assert_eq!(
        comrak::markdown_to_html(&markdown, &comrak::Options::default()),
        "<p>line one<br />\nline two</p>\n"
    );
}

#[test]
fn should_keep_br_as_two_lines_when_markdown_output_is_reextracted() {
    let markdown = extract(BR_HTML, "text/html", OutputFormat::Markdown);
    let rerendered = comrak::markdown_to_html(&markdown, &comrak::Options::default());

    assert_eq!(
        extract(rerendered.as_bytes(), "text/html", OutputFormat::Markdown),
        "line one\\\nline two\n"
    );
}

#[test]
fn should_keep_br_variants_as_the_same_hard_line_break() {
    for html in [
        b"<p>line one<br>line two</p>".as_slice(),
        b"<p>line one<br/>line two</p>".as_slice(),
        b"<p>line one<br />line two</p>".as_slice(),
    ] {
        assert_eq!(
            extract(html, "text/html", OutputFormat::Markdown),
            "line one\\\nline two\n",
            "HTML: {}",
            std::str::from_utf8(html).unwrap()
        );
    }
}

#[test]
fn should_keep_every_br_in_a_run_as_a_hard_line_break() {
    assert_eq!(
        extract(b"<p>a<br>b<br>c</p>", "text/html", OutputFormat::Markdown),
        "a\\\nb\\\nc\n"
    );
}

#[test]
fn should_drop_a_br_that_ends_a_block() {
    assert_eq!(
        extract(b"<p>line one<br></p>", "text/html", OutputFormat::Markdown),
        "line one\n"
    );
}

#[test]
fn should_not_put_a_hard_break_inside_a_table_cell() {
    let html = b"<table><tr><th>Header</th></tr><tr><td>line one<br>line two</td></tr></table>";

    assert_eq!(
        extract(html, "text/html", OutputFormat::Markdown),
        "| Header            |\n| ----------------- |\n| line one line two |\n"
    );
}

#[test]
fn should_drop_trailing_spaces_that_end_a_paragraph() {
    assert_eq!(
        extract(
            b"<p>line one<br></p><p>line two</p>",
            "text/html",
            OutputFormat::Markdown
        ),
        "line one\n\nline two\n"
    );
}

//! The `<caption>` of a table.

use super::*;
use crate::types::builder::{bold, italic};

const ROW: &str = "<tr><td>Bolt</td><td>12</td></tr>";

async fn rendered(body: &str, output_format: OutputFormat) -> String {
    crate::core::extractor::extract_bytes(&epub_with_body(body), "application/epub+zip", &uncached(output_format))
        .await
        .expect("EPUB extraction must succeed")
        .content
}

#[tokio::test]
async fn should_write_a_table_caption_before_its_table_in_every_output() {
    let body = format!("<body><p>Before</p><table><caption>Stock in May</caption>{ROW}</table><p>After</p></body>");

    for (output_format, caption, cell) in [
        (OutputFormat::Markdown, "*Stock in May*", "| Bolt"),
        (OutputFormat::Djot, "_Stock in May_", "| Bolt"),
        (OutputFormat::Html, "<em>Stock in May</em>", "<td>Bolt"),
        (OutputFormat::Plain, "Stock in May", "Bolt"),
    ] {
        let content = rendered(&body, output_format.clone()).await;

        let places = ["Before", caption, cell, "After"].map(|text| content.find(text));
        assert!(places.iter().all(Option::is_some), "{output_format:?}: {content}");
        assert!(places.is_sorted(), "{output_format:?}: {content}");
    }
}

#[tokio::test]
async fn should_write_a_caption_as_the_html_conversion_does() {
    let body = format!("<body><table><caption>Stock in <b>May</b></caption>{ROW}</table></body>");

    let (converted, _, _) =
        crate::extraction::html::convert_html_to_text_checking_images(&body, None, Some(OutputFormat::Markdown))
            .expect("conversion must succeed");

    let content = rendered(&body, OutputFormat::Markdown).await;
    assert_eq!(content.lines().next(), converted.lines().next());
}

#[tokio::test]
async fn should_keep_the_formatting_and_the_blocks_of_a_caption() {
    let body = format!("<table><caption><p>Table <b>IV</b></p><p>Stock <i>in May</i></p></caption>{ROW}</table>");

    let document = extract_chapter(&body, &uncached(OutputFormat::Markdown)).await;

    assert_eq!(element_texts(&document)[0], "Table IV Stock in May");
    assert_eq!(document.elements[0].annotations, [bold(6, 8), italic(0, 21)]);
}

#[tokio::test]
async fn should_end_a_caption_without_an_end_tag_at_the_first_row() {
    for rest in [
        ROW.to_string(),
        format!("<tbody>{ROW}</tbody>"),
        format!("<thead>{ROW}</thead>"),
    ] {
        let body = format!("<table><caption>Stock{rest}</table>");

        let document = extract_chapter(&body, &uncached(OutputFormat::Markdown)).await;

        assert_eq!(element_texts(&document)[0], "Stock", "{body}");
        assert_eq!(document.tables[0].cells, [["Bolt", "12"]], "{body}");
    }
}

#[tokio::test]
async fn should_keep_the_caption_of_a_nested_table_in_its_cell() {
    let body = "<table><caption>Outer</caption><tr><td>Bolt<table><caption>Sizes</caption><tr><td>M4</td></tr></table></td><td>12</td></tr></table>";

    let document = extract_chapter(body, &uncached(OutputFormat::Markdown)).await;

    assert_eq!(element_texts(&document)[0], "Outer");
    assert_eq!(document.tables[0].cells, [["Bolt Sizes M4", "12"]]);
}

#[tokio::test]
async fn should_keep_a_caption_apart_from_the_list_item_around_its_table() {
    let body = format!("<ul><li>Parts<table><caption>Stock</caption>{ROW}</table></li></ul>");

    let content = rendered(&body, OutputFormat::Markdown).await;

    let places = ["Parts", "*Stock*", "| Bolt"].map(|text| content.find(text));
    assert!(places.iter().all(Option::is_some), "{content}");
    assert!(places.is_sorted(), "{content}");
}

#[tokio::test]
async fn should_keep_the_caption_of_a_table_without_rows() {
    let document = extract_chapter(
        "<table><caption>Stock</caption></table><p>After</p>",
        &uncached(OutputFormat::Markdown),
    )
    .await;

    assert_eq!(element_texts(&document), ["Stock", "After"]);
}

#[tokio::test]
async fn should_write_nothing_for_an_empty_caption() {
    for caption in ["<caption></caption>", "<caption/>", "<caption> </caption>"] {
        let body = format!("<p>Before</p><table>{caption}{ROW}</table>");

        let document = extract_chapter(&body, &uncached(OutputFormat::Markdown)).await;

        assert_eq!(
            element_texts(&document).iter().filter(|text| !text.is_empty()).count(),
            1,
            "{body}"
        );
        assert_eq!(document.tables[0].cells, [["Bolt", "12"]], "{body}");
    }
}

// Text after a table inside an `<li>` stays in that item: one marker, in source order.
#[tokio::test]
async fn should_keep_text_after_a_table_in_the_same_list_item() {
    let body = format!("<ul><li>Parts<table><caption>Stock</caption>{ROW}</table>after</li><li>Next</li></ul>");

    let content = rendered(&body, OutputFormat::Markdown).await;

    let places = ["Parts", "*Stock*", "| Bolt", "after", "Next"].map(|text| content.find(text));
    assert!(places.iter().all(Option::is_some), "{content}");
    assert!(places.is_sorted(), "{content}");
    // Two items, so two markers: the text after the table starts none of its own.
    assert_eq!(
        content
            .lines()
            .filter(|line| line.trim_start().starts_with("- "))
            .count(),
        2,
        "{content}"
    );
    assert!(!content.contains("- after"), "{content}");
}

#[tokio::test]
async fn should_not_number_the_text_after_a_table_in_an_ordered_list_item() {
    let body = format!("<ol><li>Parts<table>{ROW}</table>after</li><li>Next</li></ol>");

    let content = rendered(&body, OutputFormat::Markdown).await;

    assert!(content.contains("1. Parts") && content.contains("2. Next"), "{content}");
    assert!(
        !content.contains("2. after") && !content.contains("1. after"),
        "{content}"
    );
}

//! The `<caption>` of a table.

use super::options::{epub_with_label_chapter, extract_epub};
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

// Cells with no `<tr>` (invalid XHTML, but read): the caption must not hide them from the plain-text
// fallback that used to recover them.
#[tokio::test]
async fn should_keep_the_cells_of_a_captioned_table_without_rows() {
    let content = rendered(
        "<table><caption>Stock</caption><td>Bolt</td></table>",
        OutputFormat::Markdown,
    )
    .await;

    let places = ["*Stock*", "Bolt"].map(|text| content.find(text));
    assert!(places.iter().all(Option::is_some) && places.is_sorted(), "{content}");
}

// A stray cell after an explicit row is not a row of its own.
#[tokio::test]
async fn should_not_make_a_row_of_a_stray_cell_after_a_row() {
    let content = rendered(
        &format!("<table><caption>Stock</caption>{ROW}<td>Stray</td></table>"),
        OutputFormat::Markdown,
    )
    .await;

    assert!(content.contains("| Bolt"), "{content}");
    assert!(!content.contains("Stray"), "{content}");
}

// The item opens with its table: the text after it is the item's first text and takes the marker
// the item would have had, not the marker of a later item.
#[tokio::test]
async fn should_give_the_text_after_a_leading_table_the_marker_of_its_item() {
    let body = format!("<ol><li><table>{ROW}</table>First</li><li>Second</li></ol>");

    let content = rendered(&body, OutputFormat::Markdown).await;

    // One marker for the item that holds the table and its text, and the next item is second.
    let places = ["1. ", "| Bolt", "First", "2. Second"].map(|text| content.find(text));
    assert!(places.iter().all(Option::is_some) && places.is_sorted(), "{content}");
    assert!(!content.contains("2. First") && !content.contains("3. "), "{content}");
}

// The checkbox stands before the table, which writes no item: the item written after the table
// keeps the state.
#[tokio::test]
async fn should_keep_the_checked_state_of_an_item_that_opens_with_a_table() {
    let body = format!(
        "<ul><li><input type=\"checkbox\" checked=\"checked\"/><table>{ROW}</table>Parts</li>\
         <li><input type=\"checkbox\"/>Next</li></ul>"
    );

    let content = rendered(&body, OutputFormat::Markdown).await;

    let places = ["[x]", "| Bolt", "Parts", "[ ] Next"].map(|text| content.find(text));
    assert!(places.iter().all(Option::is_some) && places.is_sorted(), "{content}");
    assert!(!content.contains("[ ] Parts"), "{content}");
}

// The checkbox stands before the text of an item that a table then continues.
#[tokio::test]
async fn should_keep_the_checked_state_of_an_item_with_a_table_after_its_text() {
    let body = format!(
        "<ul><li><input type=\"checkbox\" checked=\"checked\"/>Parts<table>{ROW}</table>after</li><li>Next</li></ul>"
    );

    let content = rendered(&body, OutputFormat::Markdown).await;

    assert!(content.contains("[x] Parts"), "{content}");
    assert!(
        !content.contains("- after") && !content.contains("[ ] after"),
        "{content}"
    );
}

// A table in a sublist continues the sublist item only: text that resumes in the outer item after
// the sublist starts the item it belongs to, as it did before tables continued items.
#[tokio::test]
async fn should_not_let_a_table_in_a_sublist_continue_the_outer_item() {
    let body = format!("<ul><li>Outer<ul><li>Inner<table>{ROW}</table>tail</li></ul>Resumed</li><li>Next</li></ul>");

    let content = rendered(&body, OutputFormat::Markdown).await;

    let places = ["Outer", "Inner", "| Bolt", "tail", "Resumed", "Next"].map(|text| content.find(text));
    assert!(places.iter().all(Option::is_some) && places.is_sorted(), "{content}");
    assert!(content.contains("- Resumed"), "{content}");
    assert!(!content.contains("- tail"), "{content}");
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

// A picture in a caption (`<caption>Stock <img> in May</caption>`) stands between the two halves
// of the caption, inside the item, and not at the document root before the caption is written.
#[tokio::test]
async fn should_keep_a_picture_in_a_caption_between_the_caption_and_the_table_in_an_item() {
    let body = format!(
        r#"<ul><li>Parts<table><caption>Stock <img src="label.png" alt="pic"/> in May</caption>{ROW}</table>after</li><li>Next</li></ul>"#
    );

    let document = extract_epub(&epub_with_label_chapter(&body), &uncached(OutputFormat::Markdown)).await;
    let content = crate::rendering::render_markdown(&document);

    let places = ["Parts", "*Stock*", "pic", "*in May*", "| Bolt", "after", "Next"].map(|text| content.find(text));
    assert!(places.iter().all(Option::is_some) && places.is_sorted(), "{content}");
}

// `<a href><img></a>` after a table in an item has no text to carry the link, and no paragraph
// to own the picture.
#[tokio::test]
async fn should_keep_the_link_and_the_item_of_a_picture_alone_after_a_table() {
    let body = format!(
        r#"<ul><li>Parts<table>{ROW}</table><a href="https://example.org/u"><img src="label.png" alt="pic"/></a></li><li>Next</li></ul>"#
    );

    let document = extract_epub(&epub_with_label_chapter(&body), &uncached(OutputFormat::Markdown)).await;
    let content = crate::rendering::render_markdown(&document);

    assert!(
        content.contains("[![pic](label.png)](https://example.org/u)"),
        "{content}"
    );
    let places = ["Parts", "| Bolt", "![pic]", "Next"].map(|text| content.find(text));
    assert!(places.iter().all(Option::is_some) && places.is_sorted(), "{content}");
    assert!(
        document.uris.iter().any(|uri| uri.url == "https://example.org/u"),
        "{:?}",
        document.uris
    );
}

// A captioned table with no `</table>` (the reader keeps such malformed chapters): its rows and
// the text after them are dropped by the walk, so the plain-text fallback recovers the chapter.
#[tokio::test]
async fn should_recover_the_text_after_an_unclosed_captioned_table() {
    let body = "<body><table><caption>Stock</caption><tr><td>Bolt</td></tr><p>More text</p></body>";

    let content = rendered(body, OutputFormat::Markdown).await;

    for text in ["Stock", "Bolt", "More text"] {
        assert!(content.contains(text), "{text}: {content}");
    }
    assert_eq!(content.matches("Stock").count(), 1, "{content}");
}

// The checkbox stands after the table: the item written for the table takes its state.
#[tokio::test]
async fn should_apply_a_checkbox_after_a_leading_table_to_the_item_of_the_table() {
    let body = format!(
        "<ul><li><table>{ROW}</table><input type=\"checkbox\" checked=\"checked\"/>After</li>\
         <li><input type=\"checkbox\"/>Next</li></ul>"
    );

    let content = rendered(&body, OutputFormat::Markdown).await;

    let places = ["[x]", "| Bolt", "After", "[ ] Next"].map(|text| content.find(text));
    assert!(places.iter().all(Option::is_some) && places.is_sorted(), "{content}");
    assert!(
        !content.contains("[ ] After") && !content.contains("[x] After"),
        "{content}"
    );
}

// `<a href>Stock <img> in May</a>` in a caption: the picture splits the caption, and the link
// goes on over both halves.
#[tokio::test]
async fn should_keep_a_link_around_a_picture_in_a_caption_on_both_halves() {
    let body = format!(
        r#"<table><caption><a href="https://example.org/u">Stock <img src="label.png" alt="pic"/> in May</a></caption>{ROW}</table>"#
    );

    let document = extract_epub(&epub_with_label_chapter(&body), &uncached(OutputFormat::Markdown)).await;
    let content = crate::rendering::render_markdown(&document);

    assert!(content.contains("](https://example.org/u)"), "{content}");
    assert_eq!(content.matches("](https://example.org/u)").count(), 2, "{content}");
    let places = ["Stock", "pic", "in May", "| Bolt"].map(|text| content.find(text));
    assert!(places.iter().all(Option::is_some) && places.is_sorted(), "{content}");
}

// A caption, a table and the text after it belong to the item that holds them. Djot ends an item
// at a block that is not indented to its content column, and then `Next` would start a second list.
#[tokio::test]
async fn should_keep_the_caption_the_table_and_the_text_after_it_inside_their_item_in_djot() {
    let body = format!("<ul><li>Parts<table><caption>Stock</caption>{ROW}</table>after</li><li>Next</li></ul>");

    let content = rendered(&body, OutputFormat::Djot).await;

    let expected = "- Parts\n\n  _Stock_\n\n  | Bolt | 12 |\n  | --- | --- |\n\n  after\n\n- Next\n";
    assert_eq!(content, expected);

    // The marker `1. ` is three columns wide, so the blocks of an ordered item stand under its text.
    let body = format!("<ol><li>Parts<table>{ROW}</table>after</li><li>Next</li></ol>");
    let content = rendered(&body, OutputFormat::Djot).await;
    assert_eq!(
        content,
        "1. Parts\n\n   | Bolt | 12 |\n   | --- | --- |\n\n   after\n\n2. Next\n"
    );
}

// An outer item's caption, table and text after a sublist take the outer item's column, not the
// column of the last nested item (here `- ` at depth 2 against `1. ` at depth 1).
#[tokio::test]
async fn should_indent_a_caption_and_table_after_a_sublist_to_the_outer_item_in_djot() {
    let body = format!(
        "<ol><li>Parts<ul><li>Small</li></ul><table><caption>Stock</caption>{ROW}</table>after</li>\
         <li>Next</li></ol>"
    );

    let content = rendered(&body, OutputFormat::Djot).await;

    let expected = "1. Parts\n\n  * Small\n\n   _Stock_\n\n   | Bolt | 12 |\n   | --- | --- |\n\n   after\n\n2. Next\n";
    assert_eq!(content, expected);
}

// The chapter keeps a paragraph before a captioned table that is never closed: the cell and the
// text after it come back once, next to the paragraph and the caption already in the structure.
#[tokio::test]
async fn should_recover_the_tail_of_an_unclosed_captioned_table_after_a_paragraph() {
    let body = "<body><p>Intro text</p><table><caption>Stock</caption><tr><td>Bolt</td></tr><p>More text</p></body>";

    for output_format in [OutputFormat::Markdown, OutputFormat::Plain] {
        let content = rendered(body, output_format).await;

        for text in ["Intro text", "Stock", "Bolt", "More text"] {
            assert_eq!(content.matches(text).count(), 1, "{text}: {content}");
        }
        let places = ["Intro text", "Stock", "Bolt", "More text"].map(|text| content.find(text));
        assert!(places.is_sorted(), "{content}");
    }
}

// A picture in the caption stays where the structure put it; only the text after the caption is
// read again from the source.
#[tokio::test]
async fn should_keep_a_caption_picture_and_recover_the_tail_of_an_unclosed_table() {
    let body = "<body><p>Intro text</p><table><caption>Stock <img src=\"label.png\" alt=\"pic\"/></caption>\
                <tr><td>Bolt</td></tr><p>More text</p></body>";

    let content = rendered(body, OutputFormat::Markdown).await;

    for text in ["Intro text", "Stock", "![pic]", "Bolt", "More text"] {
        assert_eq!(content.matches(text).count(), 1, "{text}: {content}");
    }
}

const MATH_ZQ: &str = r#"<math xmlns="http://www.w3.org/1998/Math/MathML"><mi>Zq</mi></math>"#;

// An equation inside a caption of an ordered item: the text before it is written before it, and
// the caption halves and the equation nest in the item, in order.
#[tokio::test]
async fn should_keep_the_text_around_an_equation_in_a_caption_in_order_inside_its_ordered_item() {
    let body = format!(
        "<ol><li>Parts<table><caption>Stock before {MATH_ZQ} stock after</caption>{ROW}</table>tail</li><li>Next</li></ol>"
    );

    for (output_format, indent) in [(OutputFormat::Markdown, "   "), (OutputFormat::Djot, "   ")] {
        let content = rendered(&body, output_format.clone()).await;

        let places =
            ["Parts", "Stock before", "Zq", "stock after", "| Bolt", "tail", "Next"].map(|text| content.find(text));
        assert!(
            places.iter().all(Option::is_some) && places.is_sorted(),
            "{output_format:?}: {content}"
        );
        for text in ["Stock before", "Zq", "stock after", "| Bolt", "tail"] {
            let line = content.lines().find(|line| line.contains(text)).unwrap();
            assert!(line.starts_with(indent), "{output_format:?} {text}: {content}");
            assert_eq!(content.matches(text).count(), 1, "{text}: {content}");
        }
        assert_eq!(content.matches("2. Next").count(), 1, "{output_format:?}: {content}");
    }
}

// A closed table and an unclosed one in one chapter, with the same sentence in both: recovery
// reads only the tail after the unclosed caption, so the sentence appears once per place it is
// written. Without Markdown inline math an equation in a cell is a node of its own, and the
// recovery must not write it a second time.
#[tokio::test]
async fn should_recover_repeated_prose_once_per_place_and_not_an_equation_the_structure_holds() {
    let body = format!(
        "<body><p>Same sentence.</p><table><caption>Closed</caption>{ROW}</table><p>Same sentence.</p>\
         <table><caption>Open</caption><tr><td>Bolt {MATH_ZQ}</td></tr><p>Same sentence.</p></body>"
    );

    for output_format in [OutputFormat::Djot, OutputFormat::Html] {
        let content = rendered(&body, output_format.clone()).await;

        assert_eq!(
            content.matches("Same sentence.").count(),
            3,
            "{output_format:?}: {content}"
        );
        assert_eq!(content.matches("Zq").count(), 1, "{output_format:?}: {content}");
        assert_eq!(content.matches("Open").count(), 1, "{output_format:?}: {content}");
    }
}

// Math in a cell of the unclosed table is text of the cell, not a node: the cell is lost with the
// table, so recovery must bring the equation back, once.
#[tokio::test]
async fn should_recover_the_inline_math_of_a_cell_of_an_unclosed_table_once() {
    let body = format!("<body><table><caption>Rates</caption><tr><td>Rate {MATH_ZQ}</td></tr><p>More text</p></body>");

    let content = rendered(&body, OutputFormat::Markdown).await;

    assert_eq!(content.matches("Zq").count(), 1, "{content}");
    assert_eq!(content.matches("More text").count(), 1, "{content}");
    assert_eq!(content.matches("Rates").count(), 1, "{content}");
}

// A cell of an unclosed table with an equation between two words (HTML/Djot keep it as a node):
// cutting its source range out of the recovered tail must leave a word boundary, so `Before` and
// `after` do not fuse; a cell that starts or ends with the equation and two adjacent equations
// are the controls.
#[tokio::test]
async fn should_keep_a_word_boundary_where_an_equation_is_cut_from_the_tail_of_an_unclosed_table() {
    let other = r#"<math xmlns="http://www.w3.org/1998/Math/MathML"><mi>Wk</mi></math>"#;
    let body = format!(
        "<body><table><caption>Rates</caption><tr><td>Before{MATH_ZQ}after</td><td>{MATH_ZQ}Lead</td>\
         <td>Trail{MATH_ZQ}</td><td>Pair{MATH_ZQ}{other}end</td></tr><p>More text</p></body>"
    );

    for output_format in [OutputFormat::Html, OutputFormat::Djot] {
        let content = rendered(&body, output_format.clone()).await;

        for fused in ["Beforeafter", "Pairend", "ZqLead", "TrailZq"] {
            assert!(!content.contains(fused), "{output_format:?} {fused}: {content}");
        }
        for word in ["Before", "after", "Lead", "Trail", "Pair", "end", "More text"] {
            assert_eq!(content.matches(word).count(), 1, "{output_format:?} {word}: {content}");
        }
        assert_eq!(content.matches("Zq").count(), 4, "{output_format:?}: {content}");
        assert_eq!(content.matches("Wk").count(), 1, "{output_format:?}: {content}");
    }
}

// `Before<math/>, after` in a cell of an unclosed table (review of #6094): the cut must not put a
// space before the comma; an opening bracket before the cut gets none after it either. Words
// around an equation stay apart (the test above).
#[tokio::test]
async fn should_keep_the_punctuation_spacing_where_an_equation_is_cut_from_the_tail_of_an_unclosed_table() {
    let body = format!(
        "<body><table><caption>Rates</caption><tr><td>Before{MATH_ZQ}, after</td><td>({MATH_ZQ}x)</td>\
         <td>Word {MATH_ZQ}; end{MATH_ZQ}.</td></tr><p>More text</p></body>"
    );

    for output_format in [OutputFormat::Html, OutputFormat::Djot] {
        let content = rendered(&body, output_format.clone()).await;

        for spaced in ["Before ,", "( x", "end ."] {
            assert!(!content.contains(spaced), "{output_format:?} {spaced:?}: {content}");
        }
        assert!(content.contains("Before, after"), "{output_format:?}: {content}");
        assert!(content.contains("(x)"), "{output_format:?}: {content}");
        assert!(content.contains("end."), "{output_format:?}: {content}");
        // the space the source already had before the cut stays
        assert!(content.contains("Word ; end"), "{output_format:?}: {content}");
        assert_eq!(content.matches("Zq").count(), 4, "{output_format:?}: {content}");
    }
}

// `<td>left<math/></td><td>right</td>` in an unclosed table (review of #6094): the unclosed table
// makes the tail malformed XML, so the tag stripper reads it and dropped `</td><td>` with no gap.
// `left` and `right` must stay two words, the equation is written once, and a cell that opens
// with punctuation gets no space before it.
#[tokio::test]
async fn should_keep_a_word_boundary_between_the_cells_of_an_unclosed_table_read_by_the_tag_stripper() {
    let body = format!(
        "<body><table><caption>Rates</caption><tr><td>left{MATH_ZQ}</td><td>right</td>\
         <td>Mid{MATH_ZQ}</td><td>, after</td></tr><p>More text</p></body>"
    );

    for output_format in [OutputFormat::Html, OutputFormat::Djot] {
        let content = rendered(&body, output_format.clone()).await;

        assert!(!content.contains("leftright"), "{output_format:?}: {content}");
        assert!(!content.contains("Mid ,"), "{output_format:?}: {content}");
        assert!(content.contains("Mid, after"), "{output_format:?}: {content}");
        for word in ["left", "right", "More text"] {
            assert_eq!(content.matches(word).count(), 1, "{output_format:?} {word}: {content}");
        }
        assert_eq!(content.matches("Zq").count(), 2, "{output_format:?}: {content}");
    }
}

// A chapter of thousands of separate equations in the tail of an unclosed table: the cuts are
// made in one pass over the ordered spans, and every equation and word survives once.
#[tokio::test]
async fn should_cut_thousands_of_separate_equations_from_the_tail_of_an_unclosed_table() {
    let cells: String = (0..3000).map(|i| format!("<td>w{i}x{MATH_ZQ}y{i}z</td>")).collect();
    let body = format!("<body><table><caption>Rates</caption><tr>{cells}</tr><p>More text</p></body>");

    let content = rendered(&body, OutputFormat::Html).await;

    assert_eq!(content.matches("Zq").count(), 3000);
    assert!(content.contains("w2999x"), "{content}");
    assert!(content.contains("y2999z"), "{content}");
    assert_eq!(content.matches("More text").count(), 1);
}

// Thousands of cuts with only inline tags and no visible text between them (review of #6094): the
// left side of a cut is carried forward, so the run of tags is read once, not once per cut. This
// is a size guard: the former backward walk through the kept text made it quadratic (tens of
// seconds at this size); correctness of the boundary is checked on the result.
#[tokio::test]
async fn should_cut_many_equations_separated_only_by_inline_tags_from_the_tail_of_an_unclosed_table() {
    const CUTS: usize = 30_000;
    let run = format!("{MATH_ZQ}<b></b><i></i>").repeat(CUTS);
    let body = format!("<body><table><caption>Rates</caption><tr><td>Start{run}end</td></tr><p>More text</p></body>");

    let content = rendered(&body, OutputFormat::Html).await;

    assert_eq!(content.matches("Zq").count(), CUTS);
    assert!(
        !content.contains("Startend") && !content.contains("Start<"),
        "word fused"
    );
    assert!(content.contains("Start") && content.contains("end"));
    assert_eq!(content.matches("More text").count(), 1);
}

// Two equations separated only by inline tags before a comma (review of #6094): the lookahead of
// the first cut must treat the second equation as absent, or the `b` inside it decides the
// spacing and the comma gets a space. Controls: a separating gap is kept where a word follows,
// and none is added before the final full stop.
#[tokio::test]
async fn should_not_let_the_next_removed_equation_decide_the_spacing_before_punctuation() {
    let body = format!(
        "<body><table><caption>Rates</caption><tr><td>Before{MATH_ZQ}<b></b>{MATH_ZQ}, after</td>\
         <td>Gap{MATH_ZQ}<i/>{MATH_ZQ} word</td><td>Stop{MATH_ZQ}<b/>{MATH_ZQ}.</td></tr><p>More text</p></body>"
    );

    for output_format in [OutputFormat::Html, OutputFormat::Djot] {
        let content = rendered(&body, output_format.clone()).await;

        for spaced in ["Before ,", "Stop ."] {
            assert!(!content.contains(spaced), "{output_format:?} {spaced:?}: {content}");
        }
        assert!(content.contains("Before, after"), "{output_format:?}: {content}");
        assert!(content.contains("Stop."), "{output_format:?}: {content}");
        assert!(!content.contains("Gapword"), "{output_format:?}: {content}");
        assert_eq!(content.matches("Zq").count(), 6, "{output_format:?}: {content}");
    }
}

// The same through thousands of tag-separated equations that end on punctuation: the long case
// above ends with a word and cannot see this spacing. Also a size guard for the skipping scan.
#[tokio::test]
async fn should_keep_no_space_before_punctuation_after_many_tag_separated_equations() {
    const CUTS: usize = 30_000;
    let run = format!("{MATH_ZQ}<b></b><i></i>").repeat(CUTS);
    let body = format!("<body><table><caption>Rates</caption><tr><td>Start{run}, end</td></tr><p>More text</p></body>");

    let content = rendered(&body, OutputFormat::Html).await;

    assert_eq!(content.matches("Zq").count(), CUTS);
    assert!(!content.contains("Start ,"), "space before the comma");
    assert!(content.contains("Start, end"), "comma detached");
}

// The right side skips the equations still to be cut, and the cached scan stays right across them.
#[test]
fn should_skip_later_cut_spans_when_looking_right() {
    let src = "<math>a</math><b></b><math>b</math>, x";
    let first_end = "<math>a</math>".len();
    let second = "<math>a</math><b></b>".len().."<math>a</math><b></b><math>b</math>".len();
    let later = [second.clone()];
    let mut scan = None;
    assert_eq!(next_visible(src, first_end, &later, &mut scan), Some(','));
    // the next cut starts where the first scan already crossed the span
    assert_eq!(next_visible(src, second.end, &[], &mut scan), Some(','));
    // without the skip the text inside the second equation is what the lookahead finds
    assert_eq!(next_visible(src, first_end, &[], &mut None), Some('b'));
}

// The carried left side: the last visible character, reset by a block tag, unchanged by inline
// tags and by a segment with no text.
#[test]
fn should_carry_the_last_visible_character_through_inline_tags() {
    assert_eq!(advance_prev(None, "word<b></b><i>"), Some('d'));
    assert_eq!(advance_prev(Some('d'), "<b></b><span/>"), Some('d'));
    assert_eq!(advance_prev(Some('d'), "text</p>"), None);
    assert_eq!(advance_prev(Some('d'), "<td>"), None);
    assert_eq!(advance_prev(None, ""), None);
    assert_eq!(advance_prev(Some('x'), "é"), Some('é'));
}

// The right side reuses a scan that already crossed the tags a later cut starts in, and agrees
// with a fresh scan everywhere.
#[test]
fn should_reuse_the_scan_over_a_run_of_tags_for_a_later_cut() {
    let src = "<b></b><i></i>text<b></b>";
    let mut scan = None;
    assert_eq!(next_visible(src, 0, &[], &mut scan), Some('t'));
    for at in [3, 7, 14] {
        assert_eq!(next_visible(src, at, &[], &mut scan), Some('t'), "at {at}");
        assert_eq!(next_visible(src, at, &[], &mut None), Some('t'), "fresh at {at}");
    }
    // past the cached stop, a new scan runs and reaches the end of the source
    assert_eq!(next_visible(src, 18, &[], &mut scan), None);
    assert_eq!(next_visible("a</p>b", 1, &[], &mut None), None);
}

// Spans recorded out of order, touching or overlapping merge into ordered disjoint ranges, and
// those before the resume point are dropped.
#[test]
fn should_coalesce_touching_spans_in_source_order() {
    let merged = coalesce_spans_from(vec![40..50, 5..9, 10..20, 20..25, 22..30, 0..3], 5);

    assert_eq!(merged, vec![5..9, 10..30, 40..50]);
}

// Review of #6094: a reference reads as the character it stands for, so `&#44;`, `&comma;`,
// `&period;` and `&rpar;` get the spacing of `,` `.` `)`, and `&lpar;` that of `(`, at an equation
// cut and at a `</td><td>` boundary. The literal cells are the controls.
#[tokio::test]
async fn should_space_an_entity_encoded_punctuation_like_the_literal_one_at_a_cut() {
    let body = format!(
        "<body><table><caption>Rates</caption><tr><td>A{MATH_ZQ}&#44; after</td><td>B{MATH_ZQ}&comma; after</td>\
         <td>C{MATH_ZQ}&period;</td><td>D{MATH_ZQ}&rpar;</td><td>&lpar;{MATH_ZQ}x</td>\
         <td>left</td><td>&#44; tail</td><td>Lit{MATH_ZQ}, lit</td></tr><p>More text</p></body>"
    );

    for output_format in [OutputFormat::Html, OutputFormat::Djot, OutputFormat::Plain] {
        let content = rendered(&body, output_format.clone()).await;

        for spaced in ["A ,", "B ,", "C .", "D )", "( x", "left ,", "Lit ,"] {
            assert!(!content.contains(spaced), "{output_format:?} {spaced:?}: {content}");
        }
        for joined in ["A, after", "B, after", "C.", "D)", "(x", "left, tail", "Lit, lit"] {
            assert!(content.contains(joined), "{output_format:?} {joined:?}: {content}");
        }
    }
}

// Review of #6094: rows stand before a caption that comes late in a table that never closes. The
// rows are not nodes, so the caption waits for its table; left unwritten, it is read from the
// tail between the rows it stood between, once each and in source order.
async fn assert_in_source_order(body: &str, texts: &[&str]) {
    for output_format in [OutputFormat::Markdown, OutputFormat::Html, OutputFormat::Plain] {
        let content = rendered(body, output_format.clone()).await;

        for text in texts {
            assert_eq!(content.matches(text).count(), 1, "{output_format:?} {text}: {content}");
        }
        let places: Vec<_> = texts.iter().map(|text| content.find(text)).collect();
        assert!(places.is_sorted(), "{output_format:?} {places:?}: {content}");
    }
}

#[tokio::test]
async fn should_keep_the_rows_before_a_late_caption_of_an_unclosed_table() {
    let body = "<body><p>Intro text</p><table><tr><td>First</td></tr><caption>Stock</caption>\
                <tr><td>Last</td></tr><p>More text</p></body>";

    assert_in_source_order(body, &["Intro text", "First", "Stock", "Last", "More text"]).await;
}

#[tokio::test]
async fn should_keep_a_late_caption_without_an_end_tag_before_a_row_in_source_order() {
    let body = "<body><p>Intro text</p><table><tr><td>First</td></tr><caption>Stock<tr><td>Last</td></tr>\
                <p>More text</p></body>";

    assert_in_source_order(body, &["Intro text", "First", "Stock", "Last", "More text"]).await;
}

#[tokio::test]
async fn should_keep_a_late_caption_without_an_end_tag_before_a_cell_in_source_order() {
    let body = "<body><p>Intro text</p><table><tr><td>First</td></tr><caption>Stock<td>Last</td>\
                <p>More text</p></body>";

    assert_in_source_order(body, &["Intro text", "First", "Stock", "Last", "More text"]).await;
}

// The caption of a table that does close still comes before it, as the HTML conversion writes it.
#[tokio::test]
async fn should_write_a_late_caption_of_a_closed_table_before_the_table() {
    let body = "<body><table><tr><td>First</td></tr><caption>Stock<tr><td>Last</td></tr></table>\
                <p>After</p></body>";

    let content = rendered(body, OutputFormat::Plain).await;

    let places = ["Stock", "First", "After"].map(|text| content.find(text));
    assert!(places.iter().all(Option::is_some) && places.is_sorted(), "{content}");
}

// Review of #6094: a script or style body is dropped by the recovery, so it decides nothing at a
// cut, to the left or the right: `Before<math/><script>x</script>, after` stays detached, a
// space inside a hidden body does not stand for a gap, and a hidden comma is not the next text.
#[tokio::test]
async fn should_skip_script_and_style_bodies_when_deciding_the_spacing_at_a_cut() {
    let body = format!(
        "<body><table><caption>Rates</caption><tr><td>Before{MATH_ZQ}<script>x</script>, after</td>\
         <td>Mid<style>p{{}}</style>{MATH_ZQ}word</td><td>Hide<script> </script>{MATH_ZQ}seen</td>\
         <td>Gap{MATH_ZQ}<style>,</style>next</td></tr><p>More text</p></body>"
    );

    for output_format in [OutputFormat::Html, OutputFormat::Djot] {
        let content = rendered(&body, output_format.clone()).await;

        assert!(content.contains("Before, after"), "{output_format:?}: {content}");
        assert!(!content.contains("Before ,"), "{output_format:?}: {content}");
        for fused in ["Midword", "Hideseen", "Gapnext"] {
            assert!(!content.contains(fused), "{output_format:?} {fused}: {content}");
        }
        assert!(content.contains("Mid word"), "{output_format:?}: {content}");
        assert!(content.contains("Hide seen"), "{output_format:?}: {content}");
        assert!(content.contains("Gap next"), "{output_format:?}: {content}");
    }
}

// The helpers behind the three cases above, read directly.
#[test]
fn should_read_references_and_hidden_bodies_in_the_cut_scanners() {
    assert_eq!(next_visible("&#44; x", 0, &[], &mut None), Some(','));
    assert_eq!(next_visible("<b></b>&period;", 0, &[], &mut None), Some('.'));
    assert_eq!(next_visible("<script>x</script>, x", 0, &[], &mut None), Some(','));
    assert_eq!(next_visible("<style>p{}</style><b/>q", 0, &[], &mut None), Some('q'));
    assert_eq!(next_visible("<script>never ends", 0, &[], &mut None), None);
    assert_eq!(advance_prev(None, "a&lpar;"), Some('('));
    assert_eq!(advance_prev(None, "a<script> </script>"), Some('a'));
    assert_eq!(advance_prev(None, "a<STYLE>b</STYLE>"), Some('a'));
}

// Review of #6094: the cut scanners and `strip_html_tags` read one rule for where a script or
// style element ends: the tag name is matched without case, `<script/>` opens a body that
// nothing closes, `<scripts>` is not one, a `<` in a body is text, and either end tag (with
// or without spaces before its `>`) closes either element. Each element is put between two
// letters, so the extent, the stripped text and both scanners are read on the same input.
#[test]
fn should_read_the_same_hidden_body_extents_in_the_scanners_and_the_tag_stripper() {
    use super::super::content::{hidden_extent_at, strip_html_tags};

    // (element, whether it ends, text left by the stripper in `a{element}b`)
    let cases = [
        ("<script>x</script>", true, "ab"),
        ("<SCRIPT>x</SCRIPT>", true, "ab"),
        ("<Script type=\"t\">x</sCript >", true, "ab"),
        ("<style>a < b { }</style>", true, "ab"),
        ("<style>,</script>", true, "ab"),
        ("<script>a<b>c</script>", true, "ab"),
        ("<script src=x/>", false, "a"),
        ("<script>never ends", false, "a"),
        ("<style>", false, "a"),
    ];
    for (element, ends, stripped) in cases {
        let page = format!("{element}b");
        let extent = if ends { element.len() } else { page.len() };
        assert_eq!(hidden_extent_at(&page), Some(extent), "{element}");
        assert_eq!(strip_html_tags(&format!("a{element}b")), stripped, "{element}");
        assert_eq!(advance_prev(None, &format!("a{element}")), Some('a'), "{element}");
        let expected = if ends { Some('b') } else { None };
        assert_eq!(next_visible(&page, 0, &[], &mut None), expected, "{element}");
    }

    for tag in [
        "<scripts>x</scripts>",
        "<styled>x</styled>",
        "< script>x</ script>",
        "</script>",
        "<b>x</b>",
    ] {
        assert_eq!(hidden_extent_at(tag), None, "{tag}");
    }
    assert_eq!(strip_html_tags("a<scripts>x</scripts>b"), "axb");
}

// A long suffix of tags that are not scripts, and of `<script` starts that never end in `>`, is
// read in one forward pass by each path: the guard fails by timing out, not by a number.
#[test]
fn should_scan_a_long_suffix_of_tags_in_linear_time_for_hidden_bodies() {
    use super::super::content::{hidden_extent_at, strip_html_tags};

    let many_tags = "<b>x</b>".repeat(30_000);
    let many_starts = "<script".repeat(30_000);
    let unclosed = format!("<script>{many_tags}{many_starts}");

    let started = std::time::Instant::now();
    assert_eq!(hidden_extent_at(&unclosed), Some(unclosed.len()));
    assert_eq!(strip_html_tags(&format!("a{unclosed}")), "a");
    assert_eq!(advance_prev(None, &format!("{many_tags}{many_starts}")), Some('t'));
    assert_eq!(next_visible(&many_starts, 0, &[], &mut None), None);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
}

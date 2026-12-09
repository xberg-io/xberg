//! Issue #3802: with `escape_markdown = false`, `<`, `>`, `!`, `` ` `` and `\` come through as written only where the
//! output still parses back to the same text.

use super::{comrak_options, render_markdown};
use crate::types::builder::{bold, code, link};
use crate::types::document_structure::TextAnnotation;
use crate::types::internal_builder::InternalDocumentBuilder;
use comrak::nodes::{AstNode, NodeValue};
use comrak::{Arena, parse_document};

fn render(source: &str, annotations: Vec<TextAnnotation>, escape: bool) -> String {
    let mut builder = InternalDocumentBuilder::new("test");
    builder.push_paragraph(source, annotations, None, None);
    let mut doc = builder.build();
    doc.escape_markdown = escape;
    render_markdown(&doc)
}

/// The text of a document that must hold one paragraph of plain text and nothing else.
fn paragraph_text(markdown: &str) -> Result<String, String> {
    let arena = Arena::new();
    let root = parse_document(&arena, markdown, &comrak_options());
    let blocks: Vec<&AstNode<'_>> = root.children().collect();
    let [paragraph] = blocks[..] else {
        return Err(format!("{} blocks", blocks.len()));
    };
    if !matches!(paragraph.data.borrow().value, NodeValue::Paragraph) {
        return Err(format!("{:?}", paragraph.data.borrow().value));
    }
    let mut text = String::new();
    for inline in paragraph.children() {
        match &inline.data.borrow().value {
            NodeValue::Text(t) => text.push_str(t),
            other => return Err(format!("{other:?}")),
        }
    }
    Ok(text)
}

/// The cases from the review of #3805: each parses back to the source text as one paragraph. (`[`, `]`, `(` and `)`
/// are written bare since #1292, so a whole `[a](b)` reads back as a link either way and is left out here.)
#[test]
fn prose_punctuation_reads_back_as_written() {
    for source in [
        "Price < 5 EUR, quantity > 10 units",
        "Build 6.1 !beta, path C:\\reports",
        "> quote",
        "a > b",
        "```x",
        "``` x ```",
        "x ``` y",
        "`x`",
        "it`s",
        "a `` b",
        "<!-- c -->",
        "<!a",
        "<u>x</u>",
        "</p>",
        "<?x",
        "<http://x>",
        "<7@example.com>",
        "a\\\\<b>",
        "\\\\!x",
        "\\\\a<b>",
        "\\a<b>",
        "\\\\\\<u",
        "x ![a",
        "x !",
        "x ! [a",
        "!",
        "<",
        "a\\",
        "\\",
        "\\é and \\한",
        "a\\*b\\_c",
        // A run of underscores after a backslash keeps every reference, so none of it opens emphasis.
        "end\\__bold__ now",
        "end\\___bold___ now",
        "x <= 5 and y >= 3",
        "1 << 2",
        // Review round 2 of #3805.
        "` ```",
        "x <",
        "x >",
        "a > b > c",
        "``x",
        // Review round 3 of #3805: the `/`, `?` and `!` clauses of the `<` check, and a `<` at the end of its text
        // before a `~` that is written as its own node.
        "</p> x",
        "<?x y",
        "<!a b",
        "<~x@example.com>",
        "10 > 5",
    ] {
        let markdown = render(source, vec![], false);
        assert_eq!(
            paragraph_text(&markdown).as_deref(),
            Ok(source),
            "{source:?} -> {markdown:?}"
        );
    }
}

#[test]
fn prose_punctuation_is_bare_where_it_reads_back_as_itself() {
    for (source, expected) in [
        ("a < 5 > 3", "a < 5 > 3\n"),
        ("Build !beta", "Build !beta\n"),
        ("C:\\reports \\é", "C:\\reports \\é\n"),
        ("it`s", "it`s\n"),
        ("<u> > x", "\\<u> > x\n"),
        ("> x", "\\> x\n"),
        ("`x`", "\\`x\\`\n"),
        ("x ![a]", "x \\![a]\n"),
        ("a\\<b", "a\\\\\\<b\n"),
        ("x < 5", "x < 5\n"),
        ("x > 5", "x > 5\n"),
        ("x ``", "x ``\n"),
        ("x ```", "x \\`\\`\\`\n"),
        ("it`s `", "it\\`s \\`\n"),
        ("- > x", "- \\> x\n"),
        ("</p> x", "\\</p> x\n"),
        ("<?x y", "\\<?x y\n"),
    ] {
        assert_eq!(render(source, vec![], false), expected, "{source:?}");
    }
}

/// Code spans keep their literal text, whatever their content.
#[test]
fn code_spans_are_untouched() {
    let source = "see \\> and C:\\\\dir or `x` here";
    let start = source.find('\\').unwrap() as u32;
    let end = source.find(" here").unwrap() as u32;
    for escape in [false, true] {
        let markdown = render(source, vec![code(start, end)], escape);
        let arena = Arena::new();
        let root = parse_document(&arena, &markdown, &comrak_options());
        let literals: Vec<String> = root
            .descendants()
            .filter_map(|node| match &node.data.borrow().value {
                NodeValue::Code(code) => Some(code.literal.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            literals,
            [&source[start as usize..end as usize]],
            "escape={escape}: {markdown}"
        );
    }
}

/// Fenced code keeps its literal text.
#[test]
fn fenced_code_is_untouched() {
    let fenced = "\\> quote\nC:\\\\dir <b> !x `y`";
    for escape in [false, true] {
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_code(fenced, Some("text"), None, None);
        let mut doc = builder.build();
        doc.escape_markdown = escape;
        let markdown = render_markdown(&doc);
        let arena = Arena::new();
        let root = parse_document(&arena, &markdown, &comrak_options());
        let literals: Vec<String> = root
            .descendants()
            .filter_map(|node| match &node.data.borrow().value {
                NodeValue::CodeBlock(code) => Some(code.literal.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(literals, [format!("{fenced}\n")], "escape={escape}: {markdown}");
    }
}

/// Link destinations are not text, so their escapes stay.
#[test]
fn link_destinations_are_untouched() {
    for url in [
        "https://example.com/a\\!b",
        "https://example.com/<x>",
        "https://example.com/a\\<b",
    ] {
        let markdown = render("see here", vec![link(4, 8, url, None)], false);
        let arena = Arena::new();
        let root = parse_document(&arena, &markdown, &comrak_options());
        let urls: Vec<String> = root
            .descendants()
            .filter_map(|node| match &node.data.borrow().value {
                NodeValue::Link(link) => Some(link.url.to_string()),
                _ => None,
            })
            .collect();
        assert_eq!(urls, [url], "{markdown}");
    }
}

/// A backslash before a table cell's pipe stays escaped, so the pipe does not split the cell.
#[test]
fn table_cells_keep_their_columns() {
    let cells = ["a\\|b", "x < 5 \\ y", "!z"];
    let mut builder = InternalDocumentBuilder::new("test");
    builder.push_table_from_cells(
        &[
            vec!["H1".into(), "H2".into(), "H3".into()],
            cells.iter().map(|c| c.to_string()).collect(),
        ],
        None,
        None,
    );
    let mut doc = builder.build();
    doc.escape_markdown = false;
    let markdown = render_markdown(&doc);
    let arena = Arena::new();
    let root = parse_document(&arena, &markdown, &comrak_options());
    let rows: Vec<Vec<String>> = root
        .descendants()
        .filter(|node| matches!(node.data.borrow().value, NodeValue::TableRow(_)))
        .map(|row| {
            row.children()
                .map(|cell| {
                    cell.descendants()
                        .filter_map(|n| match &n.data.borrow().value {
                            NodeValue::Text(t) => Some(t.to_string()),
                            _ => None,
                        })
                        .collect()
                })
                .collect()
        })
        .collect();
    assert_eq!(rows[1], cells, "{markdown}");
}

/// `escape_markdown = true` output is unchanged.
#[test]
fn escape_markdown_true_keeps_every_escape() {
    assert_eq!(
        render("a < 5 !b C:\\x it`s", vec![], true),
        "a \\< 5 \\!b C:\\\\x it\\`s\n"
    );
}

/// A lone backtick is not written bare where a backtick in a link destination or in code could close it.
#[test]
fn backticks_pair_with_link_destinations_and_code() {
    let source = "it`s see here";
    let markdown = render(source, vec![link(9, 13, "https://x.example/a`b", None)], false);
    assert!(markdown.starts_with("it\\`s"), "{markdown}");
    let markdown = render("it`s and code", vec![code(9, 13)], false);
    assert!(markdown.starts_with("it\\`s"), "{markdown}");
    // A backtick in a link title pairs the same way.
    let markdown = render(source, vec![link(9, 13, "https://x.example/", Some("a`b"))], false);
    assert!(markdown.starts_with("it\\`s"), "{markdown}");
}

/// The backtick in an image's alt text would pair with one in its destination and swallow the `](`.
#[test]
fn backticks_pair_with_an_image_destination() {
    let url = "https://x.example/a`b.png";
    let mut builder = InternalDocumentBuilder::new("test");
    let image = crate::types::ExtractedImage {
        description: Some("it`s".into()),
        source_path: Some(url.into()),
        ..Default::default()
    };
    builder.push_image(Some("it`s"), image, None, None);
    let mut doc = builder.build();
    doc.escape_markdown = false;
    let markdown = render_markdown(&doc);
    let arena = Arena::new();
    let root = parse_document(&arena, &markdown, &comrak_options());
    let urls: Vec<String> = root
        .descendants()
        .filter_map(|node| match &node.data.borrow().value {
            NodeValue::Image(image) => Some(image.url.to_string()),
            _ => None,
        })
        .collect();
    assert_eq!(urls, [url], "{markdown}");
}

/// Backticks are counted per block: a lone backtick in one paragraph is bare though the next paragraph has one too.
#[test]
fn backticks_are_counted_per_block() {
    let mut builder = InternalDocumentBuilder::new("test");
    builder.push_paragraph("it`s", vec![], None, None);
    builder.push_paragraph("that`s", vec![], None, None);
    let mut doc = builder.build();
    doc.escape_markdown = false;
    assert_eq!(render_markdown(&doc), "it`s\n\nthat`s\n");
}

/// A `!` at the end of a text before a link would turn the link into an image.
#[test]
fn bang_before_a_link_stays_escaped() {
    let markdown = render("see !here", vec![link(5, 9, "https://x.example", None)], false);
    let arena = Arena::new();
    let root = parse_document(&arena, &markdown, &comrak_options());
    assert!(
        !root
            .descendants()
            .any(|node| matches!(node.data.borrow().value, NodeValue::Image(_))),
        "{markdown}"
    );
}

/// Long runs of the characters stay fast: every check is linear in the text.
#[test]
fn the_pass_is_linear() {
    let started = std::time::Instant::now();
    let underscores_after_backslash = format!("a\\{}b", "_".repeat(100_000));
    for source in [
        "a>".repeat(100_000),
        "<".repeat(100_000),
        "a`".repeat(50_000),
        underscores_after_backslash,
    ] {
        render(&source, vec![], false);
    }
    assert!(
        started.elapsed() < std::time::Duration::from_secs(60),
        "{:?}",
        started.elapsed()
    );

    // 32,000 bold words split the paragraph into 64,000 text nodes that each hold a backtick: the block's backticks
    // are counted once, not once per node. Linear, the input takes well under a second in a debug build; counted per
    // node it takes minutes, so the generous bound only fails on that regression, not on a loaded machine.
    let source = "a` b ".repeat(32_000);
    let annotations = (0..32_000u32).map(|i| bold(i * 5 + 3, i * 5 + 4)).collect();
    let started = std::time::Instant::now();
    let markdown = render(&source, annotations, false);
    assert!(markdown.contains("a\\` **b**"), "{}", &markdown[..60]);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(30),
        "{:?}",
        started.elapsed()
    );
}

/// A list marker is written bare since #1292; a `>` after it stays escaped, so no block quote or heading appears.
#[test]
fn a_gt_after_a_list_marker_opens_no_block_quote() {
    for source in ["- > x", "* >#", "+ > x", "1. > x", "1) > x", "- >"] {
        let markdown = render(source, vec![], false);
        let arena = Arena::new();
        let root = parse_document(&arena, &markdown, &comrak_options());
        assert!(
            !root
                .descendants()
                .any(|node| matches!(node.data.borrow().value, NodeValue::BlockQuote | NodeValue::Heading(_))),
            "{source:?} -> {markdown:?}"
        );
    }
}

/// A `<` whose word runs to the end of its text node stays escaped: the `@` of an email autolink can sit in the next
/// node, as after a `~` that is written as its own raw node.
#[test]
fn lt_before_a_split_email_autolink_stays_escaped() {
    let markdown = render("<7~x@example.com>", vec![], false);
    let arena = Arena::new();
    let root = parse_document(&arena, &markdown, &comrak_options());
    assert!(
        !root
            .descendants()
            .any(|node| matches!(node.data.borrow().value, NodeValue::Link(_))),
        "{markdown}"
    );
}

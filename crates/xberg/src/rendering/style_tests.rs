//! Each render setting and construct, through the Markdown and Djot renderers.

use super::{render_djot, render_markdown, render_plain};
use crate::core::config::OutputFormat;
use crate::types::document_structure::{AnnotationKind, TextAnnotation};
use crate::types::extraction::ExtractedImage;
use crate::types::internal::{InternalDocument, MARKDOWN_INLINE_IMAGES_ATTRIBUTE};
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::render_settings::{
    RenderCodeBlockStyle, RenderHeadingStyle, RenderHighlightStyle, RenderLinkStyle, RenderListIndent,
    RenderNewlineStyle, RenderSettings, RenderUrlEscapeStyle,
};

fn built(build: impl FnOnce(&mut InternalDocumentBuilder)) -> InternalDocument {
    let mut builder = InternalDocumentBuilder::new("test");
    build(&mut builder);
    builder.build()
}

fn annotation(start: u32, end: u32, kind: AnnotationKind) -> TextAnnotation {
    TextAnnotation { start, end, kind }
}

fn link(start: u32, end: u32, url: &str, title: Option<&str>) -> TextAnnotation {
    annotation(
        start,
        end,
        AnnotationKind::Link {
            url: url.to_string(),
            title: title.map(str::to_string),
        },
    )
}

fn paragraph(text: &str, annotations: Vec<TextAnnotation>) -> InternalDocument {
    built(|b| {
        b.push_paragraph(text, annotations, None, None);
    })
}

fn markdown(mut doc: InternalDocument, set: impl FnOnce(&mut RenderSettings)) -> String {
    set(&mut doc.render_settings);
    render_markdown(&doc)
}

fn djot(mut doc: InternalDocument, set: impl FnOnce(&mut RenderSettings)) -> String {
    set(&mut doc.render_settings);
    render_djot(&doc)
}

fn nested_list() -> InternalDocument {
    built(|b| {
        b.push_list(false);
        b.push_list_item("a", false, vec![], None, None);
        b.push_list(false);
        b.push_list_item("b", false, vec![], None, None);
        b.end_list();
        b.end_list();
    })
}

#[test]
fn should_close_atx_headings_and_underline_the_first_two_levels() {
    let heading = |level| {
        built(|b| {
            b.push_heading(level, "Title", None, None);
        })
    };
    let closed = markdown(heading(2), |s| s.heading_style = RenderHeadingStyle::AtxClosed);
    assert_eq!(closed, "## Title ##\n");
    let underlined = |level| markdown(heading(level), |s| s.heading_style = RenderHeadingStyle::Underlined);
    assert_eq!(underlined(1), "Title\n=====\n");
    assert_eq!(underlined(2), "Title\n-----\n");
    assert_eq!(underlined(3), "### Title\n");
}

#[test]
fn should_write_emphasis_with_underscores() {
    let doc = paragraph(
        "a b c",
        vec![
            annotation(2, 3, AnnotationKind::Italic),
            annotation(4, 5, AnnotationKind::Bold),
        ],
    );
    assert_eq!(markdown(doc, |s| s.strong_em_symbol = '_'), "a _b_ __c__\n");
}

#[test]
fn should_write_highlights_in_the_chosen_style() {
    let doc = || paragraph("a b", vec![annotation(2, 3, AnnotationKind::Highlight)]);
    let written = |style| markdown(doc(), |s| s.highlight_style = style);
    assert_eq!(written(RenderHighlightStyle::DoubleEqual), "a ==b==\n");
    assert_eq!(written(RenderHighlightStyle::Html), "a <mark>b</mark>\n");
    assert_eq!(written(RenderHighlightStyle::Bold), "a **b**\n");
    assert_eq!(written(RenderHighlightStyle::Plain), "a b\n");
}

#[test]
fn should_mark_subscript_superscript_and_underline_with_the_symbols() {
    let doc = || {
        paragraph(
            "a b c",
            vec![
                annotation(0, 1, AnnotationKind::Subscript),
                annotation(2, 3, AnnotationKind::Superscript),
                annotation(4, 5, AnnotationKind::Underline),
            ],
        )
    };
    assert_eq!(markdown(doc(), |_| {}), "<sub>a</sub> <sup>b</sup> <u>c</u>\n");
    let custom = markdown(doc(), |s| {
        s.sub_symbol = "~".to_string();
        s.sup_symbol = "^".to_string();
        s.underline_symbol = String::new();
    });
    assert_eq!(custom, "~a~ ^b^ c\n");
}

#[test]
fn should_keep_the_backslashes_the_escape_settings_ask_for() {
    let text = |text: &str| paragraph(text, vec![]);
    assert_eq!(markdown(text("a * b"), |_| {}), "a * b\n");
    assert_eq!(markdown(text("a * b"), |s| s.escape_asterisks = true), "a \\* b\n");
    assert_eq!(markdown(text("a_b"), |s| s.escape_underscores = true), "a\\_b\n");
    assert_eq!(markdown(text("[x] y"), |s| s.escape_misc = true), "\\[x\\] y\n");
    assert_eq!(markdown(text("a.b"), |s| s.escape_ascii = true), "a\\.b\n");
}

#[test]
fn should_fence_or_indent_code_blocks_and_default_their_language() {
    let code = |language| {
        built(|b| {
            b.push_code("x = 1", language, None, None);
        })
    };
    let tildes = |s: &mut RenderSettings| s.code_block_style = RenderCodeBlockStyle::Tildes;
    assert_eq!(markdown(code(Some("py")), tildes), "~~~py\nx = 1\n~~~\n");
    assert_eq!(djot(code(Some("py")), tildes), "~~~py\nx = 1\n~~~\n");
    let defaulted = |s: &mut RenderSettings| {
        tildes(s);
        s.code_language = "text".to_string();
    };
    assert_eq!(markdown(code(None), defaulted), "~~~text\nx = 1\n~~~\n");
    assert_eq!(djot(code(None), defaulted), "~~~text\nx = 1\n~~~\n");
    let indented = markdown(code(None), |s| s.code_block_style = RenderCodeBlockStyle::Indented);
    assert_eq!(indented, "    x = 1\n");
}

#[test]
fn should_write_link_addresses_as_the_link_settings_ask() {
    let address = || paragraph("http://e.x", vec![link(0, 10, "http://e.x", None)]);
    assert_eq!(markdown(address(), |_| {}), "<http://e.x>\n");
    assert_eq!(
        markdown(address(), |s| s.autolinks = false),
        "[http://e.x](http://e.x)\n"
    );

    let titled = paragraph("go here", vec![link(3, 7, "http://e.x/", Some("T"))]);
    let reference = markdown(titled, |s| s.link_style = RenderLinkStyle::Reference);
    assert_eq!(reference, "go [here][1]\n\n[1]: http://e.x/ \"T\"\n");

    let spaced = || paragraph("f", vec![link(0, 1, "/file (1).pdf", None)]);
    let percent = |s: &mut RenderSettings| s.url_escape_style = RenderUrlEscapeStyle::Percent;
    assert_eq!(markdown(spaced(), percent), "[f](/file%20%281%29.pdf)\n");
    assert_eq!(djot(spaced(), percent), "[f](/file%20%281%29.pdf)\n");
}

#[test]
fn should_wrap_prose_at_the_width() {
    let doc = || paragraph("aaaa bbbb cccc", vec![]);
    let wrap = |s: &mut RenderSettings| {
        s.wrap = true;
        s.wrap_width = 10;
    };
    assert_eq!(markdown(doc(), wrap), "aaaa bbbb\ncccc\n");
    assert_eq!(djot(doc(), wrap), "aaaa bbbb\ncccc\n");
}

#[test]
fn should_write_hard_line_breaks_in_the_newline_style() {
    let doc = || {
        let mut doc = paragraph("a\nb", vec![]);
        doc.elements[0].set_hard_line_breaks();
        doc
    };
    assert_eq!(markdown(doc(), |_| {}), "a\\\nb\n");
    assert_eq!(
        markdown(doc(), |s| s.newline_style = RenderNewlineStyle::Spaces),
        "a  \nb\n"
    );
    assert_eq!(djot(doc(), |_| {}), "a b\n");
    assert_eq!(djot(doc(), |s| s.djot_hard_breaks = true), "a\\\nb\n");
}

#[test]
fn should_break_table_cell_lines_only_when_asked() {
    let table = || {
        built(|b| {
            b.push_table_from_cells(&[vec!["h".to_string()], vec!["a\nb".to_string()]], None, None);
        })
    };
    assert!(!markdown(table(), |_| {}).contains("<br>"));
    let broken = markdown(table(), |s| s.br_in_tables = true);
    assert!(broken.contains("| a<br>b |"), "{broken}");
}

#[test]
fn should_cycle_bullets_and_indent_nested_lists() {
    assert_eq!(markdown(nested_list(), |_| {}), "- a\n  - b\n");
    let bullets = |s: &mut RenderSettings| s.bullets = "*+".to_string();
    assert_eq!(markdown(nested_list(), bullets), "* a\n  + b\n");
    let four = |s: &mut RenderSettings| s.list_indent = Some(RenderListIndent { tabs: false, width: 4 });
    assert_eq!(markdown(nested_list(), four), "- a\n    - b\n");
    let tabs = |s: &mut RenderSettings| s.list_indent = Some(RenderListIndent { tabs: true, width: 1 });
    assert_eq!(markdown(nested_list(), tabs), "- a\n\t- b\n");
    let djot_nested = djot(nested_list(), |s| {
        bullets(s);
        four(s);
    });
    assert!(djot_nested.contains("* a\n"), "{djot_nested}");
    assert!(djot_nested.contains("\n    + b\n"), "{djot_nested}");
}

#[test]
fn should_lead_with_front_matter_when_asked() {
    let doc = || {
        let mut doc = paragraph("body", vec![]);
        doc.metadata.title = Some("T".to_string());
        doc
    };
    let front = |s: &mut RenderSettings| s.front_matter = true;
    assert_eq!(markdown(doc(), |_| {}), "body\n");
    assert_eq!(markdown(doc(), front), "---\ntitle: T\n---\n\nbody\n");
    assert_eq!(djot(doc(), front), "---\ntitle: T\n---\n\nbody\n");

    let mut empty = InternalDocument::new("test");
    empty.metadata.title = Some("T".to_string());
    assert_eq!(markdown(empty, front), "---\ntitle: T\n---\n");
}

#[test]
fn should_write_a_thematic_break_and_give_it_no_structure_node() {
    let doc = || {
        built(|b| {
            b.push_paragraph("a", vec![], None, None);
            b.push_thematic_break(None);
            b.push_paragraph("b", vec![], None, None);
        })
    };
    assert_eq!(render_markdown(&doc()), "a\n\n-----\n\nb\n");
    assert_eq!(render_djot(&doc()), "a\n\n---\n\nb\n");
    assert_eq!(render_plain(&doc()), "a\n\nb\n");
    let result = crate::extraction::derive::derive_extraction_result(doc(), true, OutputFormat::Plain);
    assert_eq!(result.document.map(|structure| structure.nodes.len()), Some(2));
}

#[test]
fn should_write_task_checkboxes() {
    let mut doc = built(|b| {
        b.push_list(false);
        b.push_list_item("done", false, vec![], None, None);
        b.push_list_item("todo", false, vec![], None, None);
        b.end_list();
    });
    doc.elements[1].set_task_state(true);
    doc.elements[2].set_task_state(false);
    assert_eq!(render_markdown(&doc), "- [x] done\n- [ ] todo\n");
    assert_eq!(render_djot(&doc), "- [x] done\n- [ ] todo\n");
}

#[test]
fn should_write_an_image_title() {
    let mut doc = built(|b| {
        let image = ExtractedImage {
            source_path: Some("p.png".to_string()),
            description: Some("alt".to_string()),
            format: std::borrow::Cow::Borrowed("png"),
            ..Default::default()
        };
        b.push_image(Some("alt"), image, None, None);
    });
    doc.elements[0].set_image_title("T");
    assert_eq!(render_markdown(&doc), "![alt](p.png \"T\")\n");
    assert_eq!(render_djot(&doc), "![alt](p.png \"T\")\n");
}

#[test]
fn should_keep_the_annotations_of_a_definition_description() {
    let mut doc = built(|b| {
        b.push_definition_term("t", None);
        b.push_definition_description("b", None);
    });
    doc.elements[1].annotations = vec![annotation(0, 1, AnnotationKind::Bold)];
    assert_eq!(render_markdown(&doc), "t\n\n: **b**\n");
}

#[test]
fn should_write_the_picture_of_a_table_cell_with_its_title() {
    let text = "![cat](a.png)";
    let mut doc = built(|b| {
        b.push_table_from_cells(&[vec![text.to_string()]], None, None);
    });
    let picture = serde_json::json!({"alt": "cat", "url": "a.png", "picture": null, "title": "T"});
    let kind = AnnotationKind::Custom {
        name: "xberg.picture".to_string(),
        value: Some(picture.to_string()),
    };
    doc.tables[0].cell_annotations = vec![crate::types::TableCellAnnotation {
        row: 0,
        col: 0,
        annotation: annotation(0, text.len() as u32, kind),
    }];
    assert_eq!(render_markdown(&doc), "| ![cat](a.png \"T\") |\n| --- |\n");
}

#[test]
fn should_write_djot_reference_links_and_images() {
    let reference = |s: &mut RenderSettings| s.link_style = RenderLinkStyle::Reference;
    let linked = paragraph(
        "a b c",
        vec![
            link(0, 1, "http://e.x/1", Some("T \"q\"")),
            link(2, 3, "http://e.x/2", None),
            link(4, 5, "http://e.x/1", Some("T \"q\"")),
        ],
    );
    assert_eq!(
        djot(linked, reference),
        "[a][1] [b][2] [c][1]\n\n{title=\"T \\\"q\\\"\"}\n[1]: http://e.x/1\n[2]: http://e.x/2\n"
    );
}

fn sentence_with_an_image() -> InternalDocument {
    let mut doc = paragraph("see", vec![]);
    let inline = serde_json::json!({
        "text": "see \u{fdd8}",
        "images": [{"alt": "cat", "url": "a b.png", "picture": null, "title": null}],
    });
    doc.elements[0]
        .attributes
        .get_or_insert_default()
        .insert(MARKDOWN_INLINE_IMAGES_ATTRIBUTE.to_string(), inline.to_string());
    doc
}

#[test]
fn should_percent_encode_the_address_of_a_djot_image_inside_a_sentence() {
    let percent = |s: &mut RenderSettings| s.url_escape_style = RenderUrlEscapeStyle::Percent;
    assert_eq!(djot(sentence_with_an_image(), percent), "see ![cat](a%20b.png)\n");
    let reference = |s: &mut RenderSettings| s.link_style = RenderLinkStyle::Reference;
    assert_eq!(
        djot(sentence_with_an_image(), reference),
        "see ![cat][1]\n\n[1]: a%20b.png\n"
    );
}

#[test]
fn should_write_djot_autolinks_only_when_asked() {
    let address = || paragraph("http://e.x", vec![link(0, 10, "http://e.x", None)]);
    assert_eq!(djot(address(), |_| {}), "[http://e.x](http://e.x)\n");
    assert_eq!(djot(address(), |s| s.djot_autolinks = true), "<http://e.x>\n");
    let mail = paragraph("a@e.x", vec![link(0, 5, "mailto:a@e.x", None)]);
    assert_eq!(djot(mail, |s| s.djot_autolinks = true), "<a@e.x>\n");
}

#[test]
fn should_not_write_a_djot_autolink_that_reads_back_as_another_address() {
    let user = paragraph("http://e.x/@u", vec![link(0, 13, "http://e.x/@u", None)]);
    assert_eq!(
        djot(user, |s| s.djot_autolinks = true),
        "[http://e.x/@u](http://e.x/@u)\n"
    );
    let mail = paragraph("mailto:a@e.x", vec![link(0, 12, "mailto:a@e.x", None)]);
    assert_eq!(
        djot(mail, |s| s.djot_autolinks = true),
        "[mailto:a@e.x](mailto:a@e.x)\n"
    );
}

#[test]
fn should_keep_the_words_of_an_escaped_djot_cell_apart() {
    let table = built(|b| {
        b.push_table_from_cells(&[vec!["a.\rb".to_string()]], None, None);
    });
    assert_eq!(djot(table, |s| s.escape_ascii = true), "| a\\. b |\n| --- |\n");
}

#[test]
fn should_keep_the_djot_backslashes_the_escape_settings_ask_for() {
    let text = |text: &str| paragraph(text, vec![]);
    assert_eq!(djot(text("a * b"), |_| {}), "a * b\n");
    assert_eq!(djot(text("a * b"), |s| s.escape_asterisks = true), "a \\* b\n");
    assert_eq!(djot(text("a_b"), |s| s.escape_underscores = true), "a\\_b\n");
    assert_eq!(djot(text("a #b"), |s| s.escape_misc = true), "a \\#b\n");
    assert_eq!(djot(text("a.b"), |s| s.escape_ascii = true), "a\\.b\n");
    assert_eq!(djot(text("a\\*b"), |s| s.escape_asterisks = true), "a\\\\\\*b\n");
    let table = built(|b| {
        b.push_table_from_cells(&[vec!["a*|b".to_string()]], None, None);
    });
    assert_eq!(djot(table, |s| s.escape_ascii = true), "| a\\*\\|b |\n| --- |\n");
}

#[test]
fn should_write_djot_highlights_in_the_styles_djot_has() {
    let doc = || paragraph("a b", vec![annotation(2, 3, AnnotationKind::Highlight)]);
    let written = |style| djot(doc(), |s| s.highlight_style = style);
    assert_eq!(written(RenderHighlightStyle::DoubleEqual), "a {=b=}\n");
    assert_eq!(written(RenderHighlightStyle::Html), "a {=b=}\n");
    assert_eq!(written(RenderHighlightStyle::Bold), "a *b*\n");
    assert_eq!(written(RenderHighlightStyle::Plain), "a b\n");
}

#[test]
fn should_leave_djot_underline_unmarked_when_the_symbol_is_empty() {
    let doc = || paragraph("a b", vec![annotation(2, 3, AnnotationKind::Underline)]);
    assert_eq!(djot(doc(), |_| {}), "a [b]{.underline}\n");
    assert_eq!(djot(doc(), |s| s.underline_symbol = String::new()), "a b\n");
}

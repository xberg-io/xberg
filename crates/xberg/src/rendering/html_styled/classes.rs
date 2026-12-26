//! The comrak HTML body with the `class_prefix` classes of the styling contract.

use std::cell::Cell;
use std::fmt;
use std::ops::Range;
use std::rc::Rc;

use comrak::Arena;
use comrak::html::{ChildRendering, Context, format_document_with_formatter};
use comrak::nodes::{AstNode, NodeValue};
use comrak::options::Plugins;

use crate::rendering::comrak_bridge::build_html_comrak_ast;
use crate::rendering::html::{CountingWriter, finish_body, format_html_node, html_options};
use crate::types::internal::{ElementKind, InternalDocument, InternalElement};

/// Render the body and say whether its visible text is `plain`.
pub(super) fn render_body(doc: &InternalDocument, prefix: &str, plain: Option<&str>) -> (String, bool) {
    let arena = Arena::new();
    let root = build_html_comrak_ast(doc, &arena);
    #[cfg(debug_assertions)]
    root.validate().expect("comrak HTML AST should be valid");

    let len = Rc::new(Cell::new(0usize));
    let recorder = Recorder {
        len: Rc::clone(&len),
        doc,
        verbatim: Vec::new(),
        blocks: Vec::new(),
    };
    let mut writer = CountingWriter {
        out: String::new(),
        len,
    };
    let recorder = format_document_with_formatter(
        root,
        &html_options(),
        &mut writer,
        &Plugins::default(),
        record_node,
        recorder,
    )
    .expect("comrak HTML formatting should not fail");
    let (body, verified) = finish_body(doc, root, writer.out, plain);
    (
        add_classes(&body, prefix, &recorder.verbatim, &recorder.blocks),
        verified,
    )
}

struct Recorder<'d> {
    len: Rc<Cell<usize>>,
    doc: &'d InternalDocument,
    /// Output of the raw nodes, whose markup is not the renderer's own.
    verbatim: Vec<Range<usize>>,
    blocks: Vec<BlockClasses>,
}

/// Classes that depend on the element a block comes from, which its tag does not tell.
struct BlockClasses {
    at: usize,
    /// The tag that takes the classes. `None` is the tag written at `at`.
    tag: Option<&'static str>,
    suffixes: Vec<String>,
}

fn record_node<'a>(
    context: &mut Context<'_, '_, Recorder<'_>>,
    node: &'a AstNode<'a>,
    entering: bool,
) -> Result<ChildRendering, fmt::Error> {
    if !entering {
        return format_html_node(context, node, entering);
    }
    let start = context.user.len.get();
    let (raw, block, line) = {
        let data = node.data();
        (
            matches!(data.value, NodeValue::Raw(_)),
            data.value.block(),
            data.sourcepos.start.line,
        )
    };
    // The AST builder writes `element index + 1` as the line; the outermost block of an element takes
    // its classes.
    if block
        && line > 0
        && node
            .parent()
            .is_none_or(|parent| parent.data().sourcepos.start.line != line)
    {
        let doc = context.user.doc;
        if let Some((tag, suffixes)) = doc
            .elements
            .get(line - 1)
            .and_then(|element| classes_of(doc, element, node))
        {
            context.user.blocks.push(BlockClasses {
                at: start,
                tag,
                suffixes,
            });
        }
    }
    let rendering = format_html_node(context, node, entering)?;
    if raw {
        let end = context.user.len.get();
        context.user.verbatim.push(start..end);
    }
    Ok(rendering)
}

fn classes_of<'a>(
    doc: &InternalDocument,
    element: &InternalElement,
    node: &'a AstNode<'a>,
) -> Option<(Option<&'static str>, Vec<String>)> {
    let (tag, suffix) = match element.kind {
        ElementKind::Title => (None, "doc-title"),
        ElementKind::Slide { .. } if matches!(node.data().value, NodeValue::ThematicBreak(_)) => (None, "slide"),
        ElementKind::FootnoteDefinition => (Some("li"), "footnote"),
        ElementKind::CommentDefinition => (Some("li"), "comment"),
        ElementKind::Citation => (Some("li"), "citation"),
        ElementKind::DefinitionTerm => (None, "dt"),
        ElementKind::DefinitionDescription => (None, "dd"),
        ElementKind::MetadataBlock => (None, "metadata"),
        ElementKind::OcrText { .. } => (None, "ocr-text"),
        ElementKind::RawBlock => (Some("pre"), "raw"),
        ElementKind::Image { .. } => {
            let picture = node
                .children()
                .any(|child| matches!(child.data().value, NodeValue::Image(_)));
            let suffix = match (picture, doc.ocr_text_only) {
                (true, _) => "figure",
                (false, true) => "ocr-text",
                (false, false) => "figcaption",
            };
            (None, suffix)
        }
        ElementKind::Admonition => {
            let kind: String = element
                .attributes
                .as_ref()
                .and_then(|attributes| attributes.get("kind"))
                .map_or("note", String::as_str)
                .chars()
                .filter(|c| c.is_alphanumeric() || *c == '-' || *c == '_')
                .collect();
            return Some((None, vec!["admonition".to_string(), format!("admonition-{kind}")]));
        }
        _ => return None,
    };
    Some((tag, vec![suffix.to_string()]))
}

struct Tag<'a> {
    name: &'a str,
    /// Everything between the name and the closing `>`.
    attributes: &'a str,
    len: usize,
}

/// The opening tag at the start of `html`.
fn parse_tag(html: &str) -> Option<Tag<'_>> {
    let rest = html.strip_prefix('<')?;
    if !rest.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return None;
    }
    let name_len = rest.find(|c: char| !c.is_ascii_alphanumeric())?;
    let mut quoted = false;
    let close = rest[name_len..].bytes().position(|byte| {
        quoted ^= byte == b'"';
        byte == b'>' && !quoted
    })?;
    Some(Tag {
        name: &rest[..name_len],
        attributes: &rest[name_len..name_len + close],
        len: name_len + close + 2,
    })
}

/// The value of `name` and its byte offset in `attributes`.
fn attribute<'a>(attributes: &'a str, name: &str) -> Option<(usize, &'a str)> {
    let key = format!(" {name}=\"");
    let start = attributes.find(&key)? + key.len();
    let len = attributes[start..].find('"')?;
    Some((start, &attributes[start..start + len]))
}

/// The classes a tag takes from its name and attributes. `language` carries the `lang` of a `<pre>`
/// to its `<code>`.
fn tag_suffixes<'a>(tag: &Tag<'a>, language: &mut Option<&'a str>) -> Vec<String> {
    let existing = attribute(tag.attributes, "class").map(|(_, class)| class);
    let mut suffixes: Vec<String> = Vec::new();
    let mut add = |suffix: &str| suffixes.push(suffix.to_string());
    match tag.name {
        name @ ("h1" | "h2" | "h3" | "h4" | "h5" | "h6") => {
            add("h");
            add(name);
        }
        "p" => {
            add("p");
            if existing == Some("markdown-alert-title") {
                add("admonition-title");
            }
        }
        name @ ("ul" | "ol") => {
            add("list");
            add(name);
        }
        name @ ("li" | "blockquote" | "table" | "thead" | "tbody" | "tr" | "th" | "td" | "img") => add(name),
        "pre" => {
            add("pre");
            *language = attribute(tag.attributes, "lang").map(|(_, value)| value);
        }
        "code" => {
            add("code");
            if let Some(language) = language.take().filter(|language| !language.is_empty()) {
                add(&format!("lang-{language}"));
            }
        }
        "a" if !tag.attributes.contains(" data-footnote") => add("link"),
        "sup" if existing == Some("footnote-ref") => add("footnote-ref"),
        _ => {}
    }
    if let Some((_, style)) = attribute(tag.attributes, "data-math-style") {
        if style == "display" {
            add("formula");
        }
        add("math");
    }
    suffixes
}

/// Add the classes of the styling contract to the tags of `html` outside the `verbatim` ranges. Text
/// and attribute values are escaped there, so every `<` starts markup the renderer wrote.
fn add_classes(html: &str, prefix: &str, verbatim: &[Range<usize>], blocks: &[BlockClasses]) -> String {
    let mut out = String::with_capacity(html.len() + html.len() / 2);
    let mut written = 0;
    let mut from = 0;
    let mut verbatim = verbatim.iter().peekable();
    let mut blocks = blocks.iter().peekable();
    let mut pending: Vec<&BlockClasses> = Vec::new();
    // The `lang` of the last `<pre>`, for its `<code>`.
    let mut language: Option<&str> = None;
    while let Some(found) = html[from..].find('<') {
        let start = from + found;
        while verbatim.next_if(|range| range.end <= start).is_some() {}
        if let Some(range) = verbatim.peek().filter(|range| range.start <= start) {
            from = range.end;
            continue;
        }
        let Some(tag) = parse_tag(&html[start..]) else {
            from = start + 1;
            continue;
        };
        from = start + tag.len;

        let existing = attribute(tag.attributes, "class");
        let mut suffixes = tag_suffixes(&tag, &mut language);
        while let Some(block) = blocks.next_if(|block| block.at <= start) {
            pending.push(block);
        }
        pending.retain(|block| match block.tag {
            Some(name) if name != tag.name => true,
            Some(_) => {
                suffixes.extend_from_slice(&block.suffixes);
                false
            }
            None => {
                if html[block.at..start].trim().is_empty() {
                    suffixes.extend_from_slice(&block.suffixes);
                }
                false
            }
        });
        if suffixes.is_empty() {
            continue;
        }

        let classes = suffixes
            .iter()
            .map(|suffix| format!("{prefix}{suffix}"))
            .collect::<Vec<_>>()
            .join(" ");
        let after_name = start + 1 + tag.name.len();
        if let Some((offset, value)) = existing {
            let end = after_name + offset + value.len();
            out.push_str(&html[written..end]);
            out.push(' ');
            out.push_str(&classes);
            written = end;
        } else {
            out.push_str(&html[written..after_name]);
            out.push_str(" class=\"");
            out.push_str(&classes);
            out.push('"');
            written = after_name;
        }
    }
    out.push_str(&html[written..]);
    out
}

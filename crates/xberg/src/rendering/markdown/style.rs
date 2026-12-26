//! The Markdown spellings [`RenderSettings`] choose, where comrak's writer has no option for them.
//! Every function leaves the output of the default settings alone.

use std::borrow::Cow;

use comrak::Arena;
use comrak::nodes::{AstNode, NodeHtmlBlock, NodeValue};

use crate::types::render_settings::{
    RenderCodeBlockStyle, RenderHeadingStyle, RenderHighlightStyle, RenderLinkStyle, RenderNewlineStyle,
    RenderSettings, RenderUrlEscapeStyle,
};

use super::super::style::{bullet, indent_step, percent_encode_url};
use super::literal_span;
use super::table_item_marker::next_fence_state;

fn raw<'a>(arena: &'a Arena<'a>, text: impl Into<String>) -> &'a AstNode<'a> {
    arena.alloc(AstNode::from(NodeValue::Raw(text.into())))
}

/// Replace `node` by its children between `open` and `close`.
fn unwrap_between<'a>(node: &'a AstNode<'a>, arena: &'a Arena<'a>, open: &str, close: &str) {
    if !open.is_empty() {
        node.insert_before(raw(arena, open));
    }
    while let Some(child) = node.first_child() {
        child.detach();
        node.insert_before(child);
    }
    if !close.is_empty() {
        node.insert_before(raw(arena, close));
    }
    node.detach();
}

/// The text of the inline content below `node`, without literal span marks.
fn inline_text<'a>(node: &'a AstNode<'a>) -> String {
    let mut text = String::new();
    for child in node.descendants() {
        match &child.data.borrow().value {
            NodeValue::Text(part) => text.push_str(part),
            NodeValue::Code(code) => text.push_str(&code.literal),
            _ => {}
        }
    }
    text
}

/// The AST rewrites of the settings. Runs after code is marked literal.
pub(super) fn apply<'a>(root: &'a AstNode<'a>, arena: &'a Arena<'a>, settings: &RenderSettings) {
    if *settings == RenderSettings::default() {
        return;
    }
    for node in root.descendants().collect::<Vec<_>>() {
        let value = node.data.borrow().value.clone();
        match value {
            NodeValue::Heading(heading) => restyle_heading(node, arena, heading.level, settings.heading_style),
            NodeValue::Emph(..) if settings.strong_em_symbol == '_' => unwrap_between(node, arena, "_", "_"),
            NodeValue::Strong(..) if settings.strong_em_symbol == '_' => unwrap_between(node, arena, "__", "__"),
            NodeValue::Highlight => match settings.highlight_style {
                RenderHighlightStyle::DoubleEqual => {}
                RenderHighlightStyle::Html => unwrap_between(node, arena, "<mark>", "</mark>"),
                RenderHighlightStyle::Bold => {
                    let mark = settings.strong_em_symbol.to_string().repeat(2);
                    unwrap_between(node, arena, &mark, &mark);
                }
                RenderHighlightStyle::Plain => unwrap_between(node, arena, "", ""),
            },
            NodeValue::LineBreak if settings.newline_style == RenderNewlineStyle::Spaces => {
                node.data.borrow_mut().value = NodeValue::Raw("  \n".to_string());
            }
            NodeValue::CodeBlock(block) if settings.code_block_style != RenderCodeBlockStyle::Backticks => {
                let literal = block.literal.replace([literal_span::OPEN, literal_span::CLOSE], "");
                let written = code_block(&literal, &block.info, settings.code_block_style);
                node.data.borrow_mut().value = NodeValue::HtmlBlock(NodeHtmlBlock::new(literal_span::mark(&written)));
            }
            NodeValue::Link(mut link) | NodeValue::Image(mut link) => {
                let is_link = matches!(node.data.borrow().value, NodeValue::Link(..));
                let autolink = is_link && link.title.is_empty() && inline_text(node) == link.url;
                if settings.url_escape_style == RenderUrlEscapeStyle::Percent {
                    link.url = percent_encode_url(&link.url).into_owned();
                    node.data.borrow_mut().value = if is_link {
                        NodeValue::Link(link.clone())
                    } else {
                        NodeValue::Image(link.clone())
                    };
                }
                if autolink && !settings.autolinks && settings.link_style == RenderLinkStyle::Inline {
                    node.insert_before(raw(arena, literal_span::mark(&format!("[{0}]({0})", link.url))));
                    node.detach();
                }
            }
            NodeValue::Text(text) if settings.escape_ascii && !text.is_empty() => {
                let mut escaped = String::with_capacity(text.len() * 2);
                for c in text.chars() {
                    if c.is_ascii_punctuation() {
                        escaped.push('\\');
                    }
                    escaped.push(c);
                }
                node.data.borrow_mut().value = NodeValue::Raw(literal_span::mark(&escaped));
            }
            _ => {}
        }
    }
}

fn restyle_heading<'a>(node: &'a AstNode<'a>, arena: &'a Arena<'a>, level: u8, style: RenderHeadingStyle) {
    match style {
        RenderHeadingStyle::Atx => {}
        RenderHeadingStyle::AtxClosed => {
            node.append(raw(arena, format!(" {}", "#".repeat(usize::from(level)))));
        }
        RenderHeadingStyle::Underlined if level <= 2 => {
            let width = inline_text(node).chars().count().max(1);
            let underline = if level == 1 { "=" } else { "-" };
            node.data.borrow_mut().value = NodeValue::Paragraph;
            node.append(raw(arena, format!("\n{}", underline.repeat(width))));
        }
        RenderHeadingStyle::Underlined => {}
    }
}

/// A tilde-fenced or indented code block.
fn code_block(literal: &str, info: &str, style: RenderCodeBlockStyle) -> String {
    let mut body = literal.to_string();
    if !body.is_empty() && !body.ends_with('\n') {
        body.push('\n');
    }
    if style == RenderCodeBlockStyle::Indented {
        return body
            .split_inclusive('\n')
            .map(|line| {
                if line.trim().is_empty() {
                    line.to_string()
                } else {
                    format!("    {line}")
                }
            })
            .collect();
    }
    let longest = body
        .lines()
        .map(|line| line.trim_start().chars().take_while(|&c| c == '~').count())
        .max()
        .unwrap_or(0);
    let fence = "~".repeat((longest + 1).max(3));
    format!("{fence}{info}\n{body}{fence}\n")
}

/// Turn every link and image into a numbered reference and append the definitions to the body.
pub(super) fn write_reference_links<'a>(root: &'a AstNode<'a>, arena: &'a Arena<'a>, settings: &RenderSettings) {
    if settings.link_style != RenderLinkStyle::Reference {
        return;
    }
    let mut references: Vec<(String, String)> = Vec::new();
    for node in root.descendants().collect::<Vec<_>>() {
        let (link, open) = match &node.data.borrow().value {
            NodeValue::Link(link) => (link.clone(), "["),
            NodeValue::Image(link) => (link.clone(), "!["),
            _ => continue,
        };
        let target = (link.url.clone(), link.title.clone());
        let number = references.iter().position(|known| *known == target).unwrap_or_else(|| {
            references.push(target);
            references.len() - 1
        }) + 1;
        unwrap_between(node, arena, open, &format!("][{number}]"));
    }
    if references.is_empty() {
        return;
    }
    let definitions: Vec<String> = references
        .iter()
        .enumerate()
        .map(|(index, (url, title))| {
            let url = if url.is_empty() || url.contains([' ', '\n']) {
                Cow::Owned(format!("<{}>", url.replace('\n', "%0A")))
            } else {
                Cow::Borrowed(url.as_str())
            };
            if title.is_empty() {
                format!("[{}]: {url}", index + 1)
            } else {
                let title = title.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', " ");
                format!("[{}]: {url} \"{title}\"", index + 1)
            }
        })
        .collect();
    let block = arena.alloc(AstNode::from(NodeValue::Paragraph));
    block.append(raw(arena, literal_span::mark(&definitions.join("\n"))));
    root.append(block);
}

struct ListLevel {
    marker_column: usize,
    marker_width: usize,
    is_bullet: bool,
    indent: String,
}

/// The width of the list marker and its spaces that open `rest`, and whether it is a bullet.
fn list_marker(rest: &str) -> Option<(usize, bool)> {
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let (marker, is_bullet) = if rest.starts_with(['-', '*', '+']) {
        (1, true)
    } else if (1..=9).contains(&digits) && rest[digits..].starts_with(['.', ')']) {
        (digits + 1, false)
    } else {
        return None;
    };
    let spaces = rest[marker..].bytes().take_while(|&b| b == b' ').count();
    (spaces > 0 || rest.len() == marker).then_some((marker + spaces.max(1), is_bullet))
}

/// Rewrite the bullets and the nesting indentation of the written lists. Fenced code keeps its text
/// and moves with its item.
pub(super) fn restyle_lists(output: String, settings: &RenderSettings) -> String {
    let plain_indent = settings
        .list_indent
        .is_none_or(|indent| !indent.tabs && indent.width <= 2);
    if settings.bullets == "-" && plain_indent {
        return output;
    }
    let mut levels: Vec<ListLevel> = Vec::new();
    let mut quote = String::new();
    let mut fence = None;
    let mut after_blank = false;
    let lines: Vec<String> = output
        .split('\n')
        .map(|line| {
            let mut quoted = 0;
            while line[quoted..].starts_with('>') {
                quoted += 1 + usize::from(line[quoted + 1..].starts_with(' '));
            }
            let (prefix, body) = line.split_at(quoted);
            if prefix.trim_end() != quote {
                levels.clear();
                quote = prefix.trim_end().to_string();
            }
            let rest = body.trim_start_matches(' ');
            let column = body.len() - rest.len();
            let was_fenced = fence.is_some();
            fence = next_fence_state(fence, line);
            if rest.is_empty() {
                after_blank = true;
                return line.to_string();
            }
            let marker = list_marker(rest).filter(|_| !was_fenced);
            let written = if let Some((width, is_bullet)) = marker {
                while levels.last().is_some_and(|level| level.marker_column >= column) {
                    levels.pop();
                }
                let indent = levels.last().map_or_else(String::new, |parent| {
                    let step = indent_step(settings.list_indent, parent.marker_width);
                    format!("{}{step}", parent.indent)
                });
                let written = if is_bullet {
                    let depth = levels.iter().filter(|level| level.is_bullet).count();
                    format!("{prefix}{indent}{}{}", bullet(settings, depth), &rest[1..])
                } else {
                    format!("{prefix}{indent}{rest}")
                };
                levels.push(ListLevel {
                    marker_column: column,
                    marker_width: width,
                    is_bullet,
                    indent,
                });
                written
            } else {
                if after_blank && !was_fenced {
                    while levels
                        .last()
                        .is_some_and(|level| level.marker_column + level.marker_width > column)
                    {
                        levels.pop();
                    }
                }
                match levels
                    .iter()
                    .rev()
                    .find(|level| level.marker_column + level.marker_width <= column)
                {
                    Some(level) => {
                        let extra = column - level.marker_column - level.marker_width;
                        let pad = " ".repeat(level.marker_width + extra);
                        format!("{prefix}{}{pad}{rest}", level.indent)
                    }
                    None => line.to_string(),
                }
            };
            after_blank = false;
            written
        })
        .collect();
    lines.join("\n")
}

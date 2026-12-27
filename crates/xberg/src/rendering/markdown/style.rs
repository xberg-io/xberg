//! The Markdown spellings [`RenderSettings`] choose, where comrak's writer has no option for them.
//! Every function leaves the output of the default settings alone.

use std::borrow::Cow;

use comrak::Arena;
use comrak::nodes::{AstNode, NodeHtmlBlock, NodeValue};

use crate::types::internal::InternalDocument;
use crate::types::render_settings::{
    RenderCodeBlockStyle, RenderHeadingStyle, RenderHighlightStyle, RenderLinkStyle, RenderNewlineStyle,
    RenderSettings, RenderUrlEscapeStyle,
};

use super::super::style::{bullet, indent_step, largest_bracketed_number, percent_encode_url};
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
pub(super) fn write_reference_links<'a>(root: &'a AstNode<'a>, arena: &'a Arena<'a>, doc: &InternalDocument) {
    let settings = &doc.render_settings;
    if settings.link_style != RenderLinkStyle::Reference {
        return;
    }
    let mut references: Vec<(String, String)> = Vec::new();
    let taken = largest_bracketed_number(doc);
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
        }) + taken
            + 1;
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
                format!("[{}]: {url}", taken + index + 1)
            } else {
                let title = title.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', " ");
                format!("[{}]: {url} \"{title}\"", taken + index + 1)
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

/// Quotes nested deeper than this keep the lists as written.
const MAX_QUOTE_DEPTH: usize = 64;

/// Rewrite the bullets and the nesting indentation of the written lists. Fenced code keeps its text
/// and moves with its item.
pub(super) fn restyle_lists(output: String, settings: &RenderSettings) -> String {
    let plain_indent = settings
        .list_indent
        .is_none_or(|indent| !indent.tabs && indent.width <= 2);
    if settings.bullets == "-" && plain_indent {
        return output;
    }
    let lines: Vec<&str> = output.split('\n').collect();
    restyle_block(&lines, settings, 0, 0).join("\n")
}

/// Where a line of `column` blanks goes, moved with the item it continues.
fn continuation_lead(levels: &[ListLevel], column: usize) -> String {
    match levels
        .iter()
        .rev()
        .find(|level| level.marker_column + level.marker_width <= column)
    {
        Some(level) => {
            let pad = " ".repeat(column - level.marker_column);
            format!("{}{pad}", level.indent)
        }
        None => " ".repeat(column),
    }
}

/// What follows `column` blanks and a `>` on `line`, split after the quote marker.
fn quoted(line: &str, column: usize) -> Option<(&str, &str)> {
    let blank = line.get(..column)?.bytes().all(|byte| byte == b' ');
    let rest = line.get(column..).filter(|rest| blank && rest.starts_with('>'))?;
    Some(rest.split_at(1 + usize::from(rest[1..].starts_with(' '))))
}

/// The quote whose first line is `first` and which goes on in `following` at `column`: its
/// markers, and its lines restyled as a block of their own. `depth` counts the bullet lists around
/// the quote, which the bullets inside it go on from.
fn restyle_quote<'a>(
    first: (&'a str, &'a str),
    following: &[&'a str],
    column: usize,
    settings: &RenderSettings,
    depth: usize,
    quote_depth: usize,
) -> (Vec<&'a str>, Vec<String>) {
    let (markers, inner): (Vec<&str>, Vec<&str>) = std::iter::once(first)
        .chain(following.iter().map_while(|&line| quoted(line, column)))
        .unzip();
    let restyled = restyle_block(&inner, settings, depth, quote_depth + 1);
    (markers, restyled)
}

/// Restyle the lists of one block: the document, or what a quote holds.
fn restyle_block(lines: &[&str], settings: &RenderSettings, depth: usize, quote_depth: usize) -> Vec<String> {
    if quote_depth > MAX_QUOTE_DEPTH {
        return lines.iter().map(|line| (*line).to_string()).collect();
    }
    let mut levels: Vec<ListLevel> = Vec::new();
    let mut fence = None;
    let mut after_blank = false;
    let mut written = Vec::with_capacity(lines.len());
    let bullets_around = |levels: &[ListLevel]| depth + levels.iter().filter(|level| level.is_bullet).count();
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        let rest = line.trim_start_matches(' ');
        let column = line.len() - rest.len();

        let content_column = levels
            .iter()
            .rev()
            .map(|level| level.marker_column + level.marker_width)
            .find(|&content| content <= column)
            .unwrap_or(0);
        // Four columns past the item's text make a `>` indented code.
        if fence.is_none()
            && column - content_column < 4
            && let Some(first) = quoted(line, column)
        {
            while levels
                .last()
                .is_some_and(|level| level.marker_column + level.marker_width > column)
            {
                levels.pop();
            }
            let (markers, inner) = restyle_quote(
                first,
                &lines[index + 1..],
                column,
                settings,
                bullets_around(&levels),
                quote_depth,
            );
            let lead = continuation_lead(&levels, column);
            index += markers.len();
            written.extend(
                markers
                    .into_iter()
                    .zip(inner)
                    .map(|(marker, inner)| format!("{lead}{marker}{inner}")),
            );
            after_blank = false;
            continue;
        }

        let was_fenced = fence.is_some();
        fence = next_fence_state(fence, line);
        index += 1;
        if rest.is_empty() {
            after_blank = true;
            written.push(line.to_string());
            continue;
        }
        let Some((width, is_bullet)) = list_marker(rest).filter(|_| !was_fenced) else {
            if after_blank && !was_fenced {
                while levels
                    .last()
                    .is_some_and(|level| level.marker_column + level.marker_width > column)
                {
                    levels.pop();
                }
            }
            written.push(format!("{}{rest}", continuation_lead(&levels, column)));
            after_blank = false;
            continue;
        };

        while levels.last().is_some_and(|level| level.marker_column >= column) {
            levels.pop();
        }
        let indent = levels.last().map_or_else(String::new, |parent| {
            let step = indent_step(settings.list_indent, parent.marker_width);
            format!("{}{step}", parent.indent)
        });
        let mut marked = if is_bullet {
            format!("{indent}{}{}", bullet(settings, bullets_around(&levels)), &rest[1..])
        } else {
            format!("{indent}{rest}")
        };
        levels.push(ListLevel {
            marker_column: column,
            marker_width: width,
            is_bullet,
            indent,
        });
        after_blank = false;

        // A quote that opens the item starts on the marker line.
        let content = rest.get(width..).unwrap_or_default();
        let content_column = column + width;
        if let Some(quoted) = content.strip_prefix('>') {
            // The quote's first line opens its own fence, if any.
            fence = None;
            let first = content.split_at(1 + usize::from(quoted.starts_with(' ')));
            let (markers, inner) = restyle_quote(
                first,
                &lines[index..],
                content_column,
                settings,
                bullets_around(&levels),
                quote_depth,
            );
            marked.truncate(marked.len() - content.len());
            let lead = continuation_lead(&levels, content_column);
            index += markers.len() - 1;
            for (position, (marker, inner)) in markers.into_iter().zip(inner).enumerate() {
                let head = if position == 0 { &marked } else { &lead };
                written.push(format!("{head}{marker}{inner}"));
            }
            continue;
        }
        written.push(marked);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::render_settings::RenderListIndent;

    fn restyled(markdown: &str) -> String {
        let settings = RenderSettings {
            bullets: "*+".to_string(),
            list_indent: Some(RenderListIndent { tabs: false, width: 4 }),
            ..Default::default()
        };
        restyle_lists(markdown.to_string(), &settings)
    }

    #[test]
    fn should_restyle_a_list_inside_a_quote_inside_a_list_item() {
        assert_eq!(
            restyled("- a\n\n  > - b\n  >   - c\n\n  d"),
            "* a\n\n  > + b\n  >     * c\n\n  d"
        );
    }

    #[test]
    fn should_restyle_a_list_inside_a_quote_that_opens_a_list_item() {
        assert_eq!(restyled("- > - b\n  >   - c\n- d"), "* > + b\n  >     * c\n* d");
    }

    #[test]
    fn should_restyle_a_list_inside_nested_quotes() {
        assert_eq!(restyled("> > - a\n> >   - b"), "> > * a\n> >     + b");
    }

    #[test]
    fn should_keep_a_quote_marker_inside_fenced_code() {
        assert_eq!(restyled("- a\n\n  ```\n  > - b\n  ```"), "* a\n\n  ```\n  > - b\n  ```");
    }
}

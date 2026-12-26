//! Keeps document text from forming active Djot constructs.
//!
//! Literal inline syntax in document text keeps its meaning, except for a raw span, a link or image
//! to a destination the renderers refuse, and a key/value attribute. The parser says where those
//! are, and only the character that opens or closes each one is escaped.

use std::borrow::Cow;

use jotdown::{AttributeKind, Attributes, Container, Event, LinkType, Parser, SpanLinkType};

use crate::rendering::common::{safe_image_url, safe_link_url};

/// Parses before every remaining bracket, brace, `<` and backtick is escaped.
const MAX_PASSES: usize = 4;

/// Parse context for text that is written on one line: a heading holds inline content only.
pub(super) const INLINE: &str = "# ";

/// Parse context for text that is written as blocks of its own.
pub(super) const BLOCKS: &str = "";

/// `text` with the active constructs it would form, read after `context`, escaped.
pub(super) fn keep_inert<'a>(text: &'a str, context: &str) -> Cow<'a, str> {
    if !may_be_active(text) {
        return Cow::Borrowed(text);
    }
    let mut source = format!("{context}{text}");
    for pass in 0..=MAX_PASSES {
        let mut offsets = active_offsets(&source, context.len());
        if offsets.is_empty() {
            return if pass == 0 {
                Cow::Borrowed(text)
            } else {
                Cow::Owned(source.split_off(context.len()))
            };
        }
        if pass == MAX_PASSES {
            break;
        }
        offsets.sort_unstable();
        offsets.dedup();
        source = escape_at(&source, &offsets);
    }
    let every: Vec<usize> = source
        .match_indices(['{', '[', ']', '<', '`'])
        .map(|(offset, _)| offset)
        .filter(|&offset| offset >= context.len() && !is_escaped(&source, offset))
        .collect();
    Cow::Owned(escape_at(&source, &every).split_off(context.len()))
}

/// Whether `text` would form an active construct where it is written after `context`.
pub(super) fn is_active(text: &str, context: &str) -> bool {
    may_be_active(text) && !active_offsets(&format!("{context}{text}"), context.len()).is_empty()
}

/// Every construct this module escapes needs one of these.
fn may_be_active(text: &str) -> bool {
    text.contains(['{', '<']) || text.contains("](") || text.contains("][")
}

fn is_escaped(source: &str, offset: usize) -> bool {
    source[..offset].bytes().rev().take_while(|&byte| byte == b'\\').count() % 2 == 1
}

/// `source` with a backslash before each of the ascending `offsets`.
fn escape_at(source: &str, offsets: &[usize]) -> String {
    let mut out = String::with_capacity(source.len() + offsets.len());
    let mut copied = 0;
    for &offset in offsets {
        out.push_str(&source[copied..offset]);
        out.push('\\');
        copied = offset;
    }
    out.push_str(&source[copied..]);
    out
}

/// Byte offsets, from `start` on, of the characters to escape.
fn active_offsets(source: &str, start: usize) -> Vec<usize> {
    let mut offsets = Vec::new();
    let mut key_value = false;
    for (event, range) in Parser::new(source).into_offset_iter() {
        let found = |wanted: &[char]| {
            source
                .get(range.clone())
                .and_then(|spanned| spanned.find(wanted))
                .map(|at| range.start + at)
        };
        match event {
            Event::Start(container, attributes) => {
                key_value |= holds_key_value(&attributes);
                match container {
                    Container::Link(destination, LinkType::AutoLink) if safe_link_url(&destination).is_none() => {
                        offsets.extend(found(&['<']));
                    }
                    Container::RawBlock { .. } => offsets.extend(found(&['`', '~'])),
                    _ => {}
                }
            }
            Event::End(Container::Link(destination, LinkType::Span(kind)))
                if kind != SpanLinkType::Unresolved && safe_link_url(&destination).is_none() =>
            {
                offsets.extend(found(&[']']));
            }
            Event::End(Container::Image(destination, kind))
                if kind != SpanLinkType::Unresolved && safe_image_url(&destination).is_none() =>
            {
                offsets.extend(found(&[']']));
            }
            Event::End(Container::RawInline { .. }) => offsets.extend(found(&['{'])),
            Event::Attributes(attributes) => key_value |= holds_key_value(&attributes),
            _ => {}
        }
    }
    if key_value {
        let (marks, others): (Vec<usize>, Vec<usize>) = source
            .match_indices('{')
            .map(|(offset, _)| offset)
            .filter(|&offset| offset >= start && !is_escaped(source, offset))
            .partition(|&offset| is_renderer_brace(&source[offset..]));
        // An attribute key can start like a mark (`{-`, `{_`), so the marks go too once
        // nothing else can be holding the attribute.
        offsets.extend(if others.is_empty() { marks } else { others });
    }
    offsets.retain(|&offset| offset >= start);
    offsets
}

fn holds_key_value(attributes: &Attributes<'_>) -> bool {
    attributes
        .iter()
        .any(|(kind, _)| matches!(kind, AttributeKind::Pair { .. }))
}

/// A brace that opens a mark, or the one attribute the renderer writes.
fn is_renderer_brace(rest: &str) -> bool {
    rest.starts_with("{.underline}") || rest[1..].starts_with(['-', '=', '+', '_', '*', '^', '~'])
}

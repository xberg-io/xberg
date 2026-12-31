//! Convert an `InternalDocument` into a comrak AST.
//!
//! This module builds a comrak `AstNode` tree from our internal flat element
//! representation.  The resulting tree can be serialized to CommonMark, HTML,
//! or any other format comrak supports via `comrak::format_commonmark` etc.

mod source_lists;

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;

use ahash::AHashMap;
use comrak::nodes::{
    Ast, AstNode, LineColumn, NodeAlert, NodeCode, NodeCodeBlock, NodeFootnoteDefinition, NodeFootnoteReference,
    NodeHeading, NodeLink, NodeList, NodeMath, NodeTable, NodeTableRow, NodeValue, TableAlignment,
};

use crate::types::document_structure::{AnnotationKind, ContentLayer, TextAnnotation};
use crate::types::internal::{
    ADMONITION_BLOCKS_ATTRIBUTE, ADMONITION_BODY_ATTRIBUTE, ElementKind, HARD_LINE_BREAKS_ATTRIBUTE, INLINE_IMAGE_MARK,
    InternalDocument, InternalElement, MARKDOWN_IMAGE_IN_SENTENCE_ATTRIBUTE, MARKDOWN_INLINE_IMAGES_ATTRIBUTE,
    MARKDOWN_LINE_BREAKS_ATTRIBUTE, MarkdownInlineImage, MarkdownInlineImages, PICTURE_PLACEHOLDER_ATTRIBUTE,
    VERBATIM_HTML_ATTRIBUTE, is_record_group, list_item_source_label_from_attributes, task_state_from_attributes,
};
use crate::types::render_settings::RenderLinkStyle;

use super::common::{
    FootnoteCollector, MAX_INLINE_ANNOTATION_DEPTH, NestingKind, RenderState, annotated_math, handle_container_end,
    has_tex_comment, is_body_element, is_container_end, is_transparent_annotation, join_tex_lines,
    parse_metadata_entries, safe_image_url, safe_link_url, sorted_inline_annotations, valid_math_annotation,
};
use super::markdown::literal_span;

pub(super) fn admonition_alert_type(kind: &str) -> Option<comrak::nodes::AlertType> {
    match kind.to_lowercase().as_str() {
        "note" => Some(comrak::nodes::AlertType::Note),
        "tip" | "hint" => Some(comrak::nodes::AlertType::Tip),
        "important" => Some(comrak::nodes::AlertType::Important),
        "warning" | "warn" => Some(comrak::nodes::AlertType::Warning),
        "caution" | "danger" | "error" => Some(comrak::nodes::AlertType::Caution),
        _ => None,
    }
}

/// Minimum valid ATX heading depth (CommonMark `#`).
const MIN_HEADING_LEVEL: u8 = 1;

/// Maximum valid ATX heading depth (CommonMark `######`). A level beyond this
/// is not a valid ATX heading — more than six leading `#` characters are not
/// recognized as a heading on re-parse and silently degrade to a paragraph —
/// so a level reported by upstream structure detection is clamped rather than
/// forwarded verbatim.
const MAX_HEADING_LEVEL: u8 = 6;

thread_local! {
    /// `element index + 1` while the AST builder works on one element's nodes, 0 outside.
    static CURRENT_ELEMENT: Cell<usize> = const { Cell::new(0) };
    static MERGED_PARAGRAPHS: Cell<bool> = const { Cell::new(false) };
}

fn set_current_element(index: Option<usize>) {
    CURRENT_ELEMENT.with(|current| current.set(index.map_or(0, |index| index + 1)));
}

fn current_element() -> Option<usize> {
    let current = CURRENT_ELEMENT.with(Cell::get);
    (current != 0).then(|| current - 1)
}

/// Whether the last build consolidated paragraphs, which merges several elements into one node.
pub(super) fn had_merged_paragraphs() -> bool {
    MERGED_PARAGRAPHS.with(Cell::get)
}

/// Allocate a comrak AST node in the arena with the given `NodeValue`.
fn mk<'a>(arena: &'a comrak::Arena<'a>, value: NodeValue) -> &'a AstNode<'a> {
    let mut ast = Ast::new(value, LineColumn { line: 0, column: 0 });
    if let Some(index) = current_element() {
        ast.sourcepos.start.line = index + 1;
    }
    arena.alloc(AstNode::new(RefCell::new(ast)))
}

/// Create an inline `Text` node with normalized whitespace.
///
/// Collapses multiple consecutive spaces into one (fixes MD064) and trims
/// leading/trailing whitespace from emphasis spans (fixes MD037).
fn mk_text<'a>(arena: &'a comrak::Arena<'a>, text: &str) -> &'a AstNode<'a> {
    let normalized = normalize_text(text);
    mk(arena, NodeValue::Text(Cow::Owned(normalized)))
}

/// Append `text` as one or more inline nodes, writing a `_` that would open emphasis as the
/// numeric character reference `&#95;`. A reader decodes the reference after the inline rules, so
/// the source's underscore survives; comrak's own writer escapes the `&` of an entity written in a
/// text node, and `finish_markdown` strips a `\_`, so the reference is a `Raw` node, as the math
/// escaper writes its own. NACA report 1135 p. 8's `uau2--_a,2=P2--P_` is one such run: read as
/// prose its underscores vanished. A run of underscores opens emphasis only when no alphanumeric
/// precedes it and a non-space follows it, so an underscore inside a word (`full_join`) and a
/// fill-in blank (`Name: ______ `) are left alone.
fn append_text<'a>(arena: &'a comrak::Arena<'a>, parent: &'a AstNode<'a>, text: &str) {
    let normalized = normalize_text(text);
    let mut start = 0usize;
    let mut before = None;
    let mut run_opens = false;
    for (index, ch) in normalized.char_indices() {
        if ch == '_' {
            if before != Some('_') {
                let after = normalized[index..].trim_start_matches('_').chars().next();
                run_opens =
                    !before.is_some_and(char::is_alphanumeric) && after.is_some_and(|next| !next.is_whitespace());
            }
            if run_opens {
                if start < index {
                    parent.append(mk_text(arena, &normalized[start..index]));
                }
                parent.append(mk(arena, NodeValue::Raw("&#95;".to_string())));
                start = index + ch.len_utf8();
            }
        }
        before = Some(ch);
    }
    if start < normalized.len() {
        parent.append(mk_text(arena, &normalized[start..]));
    }
}

/// A heading's source label followed by a space. `finish_markdown` strips a backslash before `*`, `[`
/// and `]`, so those characters of a numbering format are written as character references to stay literal.
fn append_label<'a>(arena: &'a comrak::Arena<'a>, parent: &'a AstNode<'a>, label: &str) {
    // A line break would end the heading line.
    let label = label.replace(['\r', '\n'], " ");
    let label = label.as_str();
    // After the `#` marks `1.` is not a list marker, but comrak escapes a text node that is one.
    if is_ordinal_marker(label) {
        parent.append(mk(arena, NodeValue::Raw(label.to_string())));
        append_text(arena, parent, " ");
        return;
    }
    let mut start = 0usize;
    for (index, ch) in label.char_indices() {
        let reference = match ch {
            '*' => "&#42;",
            '[' => "&#91;",
            ']' => "&#93;",
            _ => continue,
        };
        append_text(arena, parent, &label[start..index]);
        parent.append(mk(arena, NodeValue::Raw(reference.to_string())));
        start = index + ch.len_utf8();
    }
    append_text(arena, parent, &label[start..]);
    append_text(arena, parent, " ");
}

fn is_ordinal_marker(label: &str) -> bool {
    label
        .strip_suffix(['.', ')'])
        .is_some_and(|digits| (1..=9).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit()))
}

/// Write the first underscore run of a paragraph line as `&#95;` when the line holds only underscores beside what a
/// list or block quote marker could take: CommonMark reads such a line back as a thematic break and drops its text.
/// A blank beside other text (`Name: ____`) stays literal. Run after the arXiv stamp is cut, which can leave such a line.
pub(crate) fn keep_underscore_lines_as_text<'a>(root: &'a AstNode<'a>, arena: &'a comrak::Arena<'a>) {
    let paragraphs: Vec<_> = root
        .descendants()
        .filter(|node| matches!(node.data.borrow().value, NodeValue::Paragraph))
        .collect();
    for paragraph in paragraphs {
        let children: Vec<_> = paragraph.children().collect();
        let lines =
            children.split(|node| matches!(node.data.borrow().value, NodeValue::LineBreak | NodeValue::SoftBreak));
        for line in lines {
            if reads_as_underscore_rule(line) {
                escape_first_underscore_run(arena, line);
            }
        }
    }
}

fn reads_as_underscore_rule(line: &[&AstNode<'_>]) -> bool {
    let mut text = String::new();
    for node in line {
        match &node.data.borrow().value {
            NodeValue::Text(part) => text.push_str(part),
            _ => return false,
        }
    }
    let rest = without_container_markers(&text);
    rest.chars().all(|ch| matches!(ch, '_' | ' ' | '\t')) && rest.matches('_').count() >= 3
}

/// `line` past the list item (`*`, `+`, `-`, `1.`, `1)`) and block quote markers it opens with, each followed by a
/// space or tab, as CommonMark would read them before a thematic break.
fn without_container_markers(mut line: &str) -> &str {
    loop {
        let trimmed = line.trim_start_matches([' ', '\t']);
        let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
        let marker = match trimmed.as_bytes().first() {
            Some(b'*' | b'+' | b'-' | b'>') => 1,
            _ if (1..=9).contains(&digits) && matches!(trimmed.as_bytes().get(digits), Some(b'.' | b')')) => digits + 1,
            _ => return line,
        };
        match trimmed[marker..].strip_prefix([' ', '\t']) {
            Some(after) => line = after,
            None => return line,
        }
    }
}

fn escape_first_underscore_run<'a>(arena: &'a comrak::Arena<'a>, line: &[&'a AstNode<'a>]) {
    for node in line {
        let text = match &node.data.borrow().value {
            NodeValue::Text(text) => text.to_string(),
            _ => continue,
        };
        let Some(start) = text.find('_') else {
            continue;
        };
        let end = text.len() - text[start..].trim_start_matches('_').len();
        if start > 0 {
            node.insert_before(mk(arena, NodeValue::Text(Cow::Owned(text[..start].to_string()))));
        }
        for _ in start..end {
            node.insert_before(mk(arena, NodeValue::Raw("&#95;".to_string())));
        }
        if end < text.len() {
            node.data.borrow_mut().value = NodeValue::Text(Cow::Owned(text[end..].to_string()));
        } else {
            node.detach();
        }
        return;
    }
}

/// Collapse multiple consecutive spaces into a single space.
fn normalize_text(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut prev_space = false;
    for ch in text.chars() {
        if ch == '\n' || ch == ' ' {
            if !prev_space {
                result.push(' ');
            }
            prev_space = true;
        } else if ch < '\u{20}' && ch != '\t' {
        } else {
            prev_space = false;
            result.push(ch);
        }
    }
    result
}

/// Rewrite the AST so text inside code spans, code blocks and math cannot turn into raw HTML in
/// Markdown output. Math becomes dollar math: `$$` lines for display math alone in a paragraph,
/// `$tex$` or `$$tex$$` otherwise, the form GitHub, Pandoc, Obsidian and MathJax read. Math whose
/// TeX holds a backtick, or that shares a block (widened to its outermost tight list item) with
/// code holding `$`, is written as code instead. The HTML writer escapes all of these itself.
/// Without `escape_markdown`, an underscore in math is written as `_`, as `write_underscores_literally` writes prose.
pub(crate) fn keep_code_literal<'a>(root: &'a AstNode<'a>, arena: &'a comrak::Arena<'a>, escape_markdown: bool) {
    for node in root.descendants().collect::<Vec<_>>() {
        // Before anything is marked: math is marked as it is written, below.
        clear_span_markers(node);
        let math = match &mut node.data.borrow_mut().value {
            NodeValue::CodeBlock(block) => {
                block.literal = unix_lines(&block.literal);
                block.info = one_line(&block.info);
                continue;
            }
            // comrak's writer indexes the first byte of a code span.
            NodeValue::Code(code) if code.literal.is_empty() => None,
            NodeValue::Math(math) => Some(std::mem::take(math)),
            _ => continue,
        };
        match math {
            Some(math) => write_math_as_code(node, math),
            None => node.detach(),
        }
    }
    for node in root.descendants().collect::<Vec<_>>() {
        trim_paragraph_start(node);
        // An empty paragraph writes nothing, but it opens a loose item with a blank line, and an
        // item may begin with only one, so the item's real content would fall out of it.
        if matches!(node.data.borrow().value, NodeValue::Paragraph) && node.first_child().is_none() {
            node.detach();
        }
    }
    for node in root.descendants() {
        set_tight(node);
    }
    // Readers pair "$" across code spans and across a tight item's paragraphs, which comrak writes one newline apart.
    let mut seen = HashSet::new();
    let blocks: Vec<_> = root
        .descendants()
        .filter(|node| match &node.data.borrow().value {
            NodeValue::Code(code) => code.literal.contains('$'),
            NodeValue::Math(_) => true,
            _ => false,
        })
        .filter_map(|node| node.ancestors().find(|ancestor| ancestor.data.borrow().value.block()))
        .map(|block| {
            block
                .ancestors()
                .filter(|node| in_tight_item(node))
                .last()
                .unwrap_or(block)
        })
        .filter(|block| seen.insert(std::ptr::from_ref(*block)))
        .collect();
    // A block inside another in the set is covered by the outer block's walk.
    let outermost = blocks.into_iter().filter(|block| {
        !block
            .ancestors()
            .skip(1)
            .any(|ancestor| seen.contains(&std::ptr::from_ref(ancestor)))
    });
    for block in outermost {
        let code_dollar = block
            .descendants()
            .any(|node| matches!(&node.data.borrow().value, NodeValue::Code(code) if code.literal.contains('$')));
        for node in block.descendants().collect::<Vec<_>>() {
            escape_dollars(node, arena, code_dollar);
        }
    }
    for node in root.descendants().collect::<Vec<_>>() {
        sanitize_dollar_math(node, escape_markdown);
    }
    // comrak writes no "**" for a Strong inside a Strong, so code spans either side of one are
    // adjacent in the output. Flatten it, as the writer does, so the merge below sees them.
    for node in root.descendants().collect::<Vec<_>>() {
        flatten_nested_strong(node);
    }
    for node in root.descendants().collect::<Vec<_>>() {
        merge_following_code(node);
    }
    // After the merge: a marker between two code spans would keep them apart.
    for node in root.descendants().collect::<Vec<_>>() {
        mark_code(node, arena);
    }
}

/// Replace the literal span markers in every string `node` carries with U+FFFD.
fn clear_span_markers(node: &AstNode<'_>) {
    fn clear(text: &mut String) {
        if let Some(cleared) = literal_span::without_markers(text) {
            *text = cleared;
        }
    }
    match &mut node.data.borrow_mut().value {
        NodeValue::Text(text) => {
            if let Some(cleared) = literal_span::without_markers(text) {
                *text = Cow::Owned(cleared);
            }
        }
        NodeValue::Code(code) => clear(&mut code.literal),
        NodeValue::CodeBlock(block) => {
            clear(&mut block.literal);
            clear(&mut block.info);
        }
        NodeValue::Math(math) => clear(&mut math.literal),
        NodeValue::Raw(text) | NodeValue::HtmlInline(text) => clear(text),
        NodeValue::HtmlBlock(block) => clear(&mut block.literal),
        NodeValue::Link(link) | NodeValue::Image(link) => {
            clear(&mut link.url);
            clear(&mut link.title);
        }
        NodeValue::FootnoteReference(reference) => clear(&mut reference.name),
        NodeValue::FootnoteDefinition(definition) => clear(&mut definition.name),
        NodeValue::Alert(alert) => alert.title.iter_mut().for_each(clear),
        // A string-carrying variant the bridge starts constructing must be added to this match.
        _ => {}
    }
}

/// Mark code and raw blocks as literal spans, so `finish_markdown` keeps them as comrak writes them.
/// A code span is marked from outside: a marker inside it would change the backtick fence comrak
/// chooses for it.
fn mark_code<'a>(node: &'a AstNode<'a>, arena: &'a comrak::Arena<'a>) {
    // The bridge puts a `Raw` node directly in a block container only for a raw block.
    let in_block_container = node.parent().is_some_and(|parent| {
        matches!(
            parent.data.borrow().value,
            NodeValue::Document
                | NodeValue::BlockQuote
                | NodeValue::Item(..)
                | NodeValue::TaskItem(..)
                | NodeValue::Alert(..)
                | NodeValue::FootnoteDefinition(..)
        )
    });
    let mut data = node.data.borrow_mut();
    match &mut data.value {
        NodeValue::CodeBlock(block) => block.literal = literal_span::mark(&block.literal),
        NodeValue::Raw(raw) if in_block_container => *raw = mark_raw_lines(raw),
        NodeValue::Code(_) => {
            drop(data);
            node.insert_before(mk(arena, NodeValue::Raw(literal_span::OPEN.into())));
            node.insert_after(mk(arena, NodeValue::Raw(literal_span::CLOSE.into())));
        }
        _ => {}
    }
}

/// `raw` with each line a literal span of its own, except a comment line, which
/// `finish_markdown` drops, and a blank line, so that runs of them still collapse.
fn mark_raw_lines(raw: &str) -> String {
    raw.split_inclusive('\n')
        .map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() || (trimmed.starts_with("<!--") && trimmed.ends_with("-->")) {
                line.to_string()
            } else {
                literal_span::mark(line)
            }
        })
        .collect()
}

/// A reader strips a paragraph's leading whitespace, but after a list marker it moves the item's
/// content column, which comrak does not follow when it indents the item's other blocks.
fn trim_paragraph_start<'a>(node: &'a AstNode<'a>) {
    if !matches!(node.data.borrow().value, NodeValue::Paragraph) {
        return;
    }
    while let Some(child) = node.first_child() {
        let empty = match &mut child.data.borrow_mut().value {
            NodeValue::Text(text) => {
                let blank = text.len() - text.trim_start_matches([' ', '\t', '\r', '\n']).len();
                if blank > 0 {
                    text.to_mut().drain(..blank);
                }
                text.is_empty()
            }
            _ => false,
        };
        if !empty {
            return;
        }
        child.detach();
    }
}

fn trim_inline_ends<'a>(root: &'a AstNode<'a>) {
    for node in root.descendants().collect::<Vec<_>>() {
        trim_inline_end(node);
    }
}

/// comrak 1.4 writes whitespace at the end of an inline run as `&#32;` so it survives a round trip,
/// where 1.3 dropped it. Trailing blanks carry no content here, so they are trimmed first.
fn trim_inline_end<'a>(node: &'a AstNode<'a>) {
    if !matches!(
        node.data.borrow().value,
        NodeValue::Paragraph | NodeValue::Heading(_) | NodeValue::TableCell
    ) {
        return;
    }
    while let Some(child) = node.last_child() {
        let empty = match &mut child.data.borrow_mut().value {
            NodeValue::Text(text) => {
                let kept = text.trim_end_matches([' ', '\t', '\r', '\n']).len();
                text.to_mut().truncate(kept);
                text.is_empty()
            }
            _ => false,
        };
        if !empty {
            return;
        }
        child.detach();
    }
}

/// comrak writes a tight item's blocks one newline apart, which a reader reads back only if each
/// item is one paragraph, optionally followed by a list that can interrupt it: CommonMark 5.2 lets
/// a list interrupt a paragraph only if its first item is not empty and, when ordered, starts at 1.
fn set_tight<'a>(node: &'a AstNode<'a>) {
    if !matches!(node.data.borrow().value, NodeValue::List(_)) {
        return;
    }
    let interrupts_paragraph = |list: &'a AstNode<'a>| {
        matches!(&list.data.borrow().value, NodeValue::List(nested)
            if nested.list_type == comrak::nodes::ListType::Bullet || nested.start == 1)
            && list
                .first_child()
                .and_then(|item| item.first_child())
                .is_some_and(opens_with_text)
    };
    let tight = node.children().all(|item| {
        let mut blocks = item.children();
        let (first, second) = (blocks.next(), blocks.next());
        first.is_some_and(opens_with_text) && blocks.next().is_none() && second.is_none_or(interrupts_paragraph)
    });
    if let NodeValue::List(list) = &mut node.data.borrow_mut().value {
        list.tight = tight;
    }
}

fn opens_with_text<'a>(paragraph: &'a AstNode<'a>) -> bool {
    matches!(paragraph.data.borrow().value, NodeValue::Paragraph)
        && paragraph
            .first_child()
            .is_some_and(|child| match &child.data.borrow().value {
                NodeValue::Text(text) => !text.is_empty(),
                NodeValue::SoftBreak | NodeValue::LineBreak => false,
                _ => true,
            })
}

fn flatten_nested_strong<'a>(node: &'a AstNode<'a>) {
    let nested = matches!(node.data.borrow().value, NodeValue::Strong(..))
        && node
            .parent()
            .is_some_and(|parent| matches!(parent.data.borrow().value, NodeValue::Strong(..)));
    if !nested {
        return;
    }
    for child in node.children().collect::<Vec<_>>() {
        node.insert_before(child);
    }
    node.detach();
}

/// comrak sizes each code span's backtick fence alone, so a reader pairs a backtick of one span
/// with a lone backtick inside the next. Adjacent spans read as one, so they are written as one.
fn merge_following_code<'a>(node: &'a AstNode<'a>) {
    if !matches!(node.data.borrow().value, NodeValue::Code(_)) {
        return;
    }
    while let Some(next) = node.next_sibling() {
        let literal = match &mut next.data.borrow_mut().value {
            NodeValue::Text(text) if text.is_empty() => None,
            NodeValue::Code(code) => Some(std::mem::take(&mut code.literal)),
            _ => break,
        };
        next.detach();
        if let (Some(literal), NodeValue::Code(code)) = (literal, &mut node.data.borrow_mut().value) {
            code.literal.push_str(&literal);
        }
    }
}

fn in_tight_item(node: &AstNode<'_>) -> bool {
    matches!(node.data.borrow().value, NodeValue::Item(_) | NodeValue::TaskItem(_))
        && node
            .parent()
            .is_some_and(|list| matches!(&list.data.borrow().value, NodeValue::List(list) if list.tight))
}

/// Comrak marks its node payloads `#[non_exhaustive]`, so they are built from a constructor or default and then adjusted.
fn configured<T>(mut value: T, adjust: impl FnOnce(&mut T)) -> T {
    adjust(&mut value);
    value
}

fn code_span(literal: String) -> NodeCode {
    configured(NodeCode::new(literal), |code| code.num_backticks = 1)
}

fn footnote_definition(name: impl Into<String>) -> NodeFootnoteDefinition {
    configured(NodeFootnoteDefinition::new(name), |definition| {
        definition.total_references = 1
    })
}

fn write_math_as_code<'a>(node: &'a AstNode<'a>, math: NodeMath) {
    if math.literal.trim().is_empty() {
        node.detach();
        return;
    }
    // A backtick can pair with one in a neighbouring code span. Inline math writes it as a
    // character reference; a `$$` block, or TeX that could open markup, keeps the code forms. ~keep
    if math.literal.contains('`') && (math.display_math || math.literal.contains(['$', '<'])) {
        let alone = math.display_math && node.parent().is_some_and(|parent| holds_only(parent, node));
        write_backtick_math_as_code(node, math, alone);
        return;
    }
    node.data.borrow_mut().value = NodeValue::Math(configured(math, |math| math.dollar_math = true));
}

/// Make each remaining math node safe between its dollars, once prose dollars are settled.
///
/// A GitHub-style reader applies the CommonMark escapes and the inline rules to the TeX before it
/// looks for math, so inline and one-line math is written as escaped text between `$` delimiters.
/// Only math between `$$` lines is read as it is.
fn sanitize_dollar_math<'a>(node: &'a AstNode<'a>, escape_markdown: bool) {
    let paragraph = node.parent().filter(|parent| holds_only(parent, node));
    let block_ok = paragraph
        .and_then(|paragraph| paragraph.parent())
        .is_some_and(|parent| matches!(parent.data.borrow().value, NodeValue::Document));
    let mut data = node.data.borrow_mut();
    let NodeValue::Math(math) = &mut data.value else {
        return;
    };
    let delimiter = if math.display_math { "$$" } else { "$" };
    if !math.display_math || paragraph.is_none() {
        if closer_is_not_a_closer(node, math) {
            let math = std::mem::take(math);
            drop(data);
            write_backtick_math_as_code(node, math, false);
        } else {
            let tex = dollar_math_inline(&math.literal);
            drop(data);
            write_escaped_math(node, delimiter, &tex, escape_markdown);
        }
    } else {
        let tex = std::mem::take(&mut math.literal);
        match dollar_math_display(&tex, block_ok) {
            // comrak 1.3 stops writing a math node verbatim when the math extensions are off: it joins its lines
            // and escapes it as text, so the block is written as raw text like every other math form here. ~keep
            Some(DisplayTex::Block(literal)) => {
                data.value = NodeValue::Raw(literal_span::mark(&format!("$${literal}$$")));
            }
            Some(DisplayTex::Line(tex)) => {
                drop(data);
                write_escaped_math(node, "$$", &tex, escape_markdown);
            }
            None => {
                let math = configured(std::mem::take(math), |math| math.literal = tex);
                drop(data);
                write_backtick_math_as_code(node, math, true);
            }
        }
    }
}

/// Whether a reader would not close this math at its last `$`: a `$` run of another math span would
/// join with this one's, and single-dollar math closes only where `inline_math_closes` says.
fn closer_is_not_a_closer<'a>(node: &'a AstNode<'a>, math: &NodeMath) -> bool {
    let next = node.next_sibling();
    if next.is_some_and(|next| matches!(next.data.borrow().value, NodeValue::Math(_))) {
        return true;
    }
    let next_char = next.and_then(|next| match &next.data.borrow().value {
        NodeValue::Text(text) => text.chars().next(),
        _ => None,
    });
    !math.display_math && !inline_math_closes(&math.literal, next_char)
}

/// Whether a reader closes single-dollar math holding `tex` at its last `$`, with `next` the
/// character written after it. A closing `$` before a digit is not a closer, and neither is one
/// right after a backslash, for GitHub and for comrak, whatever the run of backslashes and whether
/// the backslash is escaped; a space before it is not allowed. `$$` has no such rule.
pub(crate) fn inline_math_closes(tex: &str, next: Option<char>) -> bool {
    !join_tex_lines(tex).ends_with('\\') && !next.is_some_and(|next| next.is_ascii_digit())
}

/// Replace a math node by `tex` between `delimiter`s, escaped as Markdown text.
///
/// `tex` must already have passed `escape_math_dollars`: the escaper writes every `$` as `\$`, so a
/// `\$` made there becomes `\\\$` (an odd run before the dollar), which keeps the dollar escaped for
/// a reader that unescapes before it looks for math.
fn write_escaped_math<'a>(node: &'a AstNode<'a>, delimiter: &str, tex: &str, escape_markdown: bool) {
    node.data.borrow_mut().value = NodeValue::Raw(delimited_math(delimiter, tex, escape_markdown));
}

fn delimited_math(delimiter: &str, tex: &str, escape_markdown: bool) -> String {
    let escaped = escape_tex_for_markdown(tex, escape_markdown);
    // Comrak scans for two consecutive dollars even when the first one is escaped. ~keep
    let separator = if delimiter == "$$" && tex.ends_with('$') {
        " "
    } else {
        ""
    };
    format!("{delimiter}{escaped}{separator}{delimiter}")
}

/// TeX as Markdown text that a reader applying the CommonMark escapes turns back into `tex`.
///
/// A backslash before ASCII punctuation is an escape, so it is doubled; one before a letter is
/// not, and stays. A dollar is written `\$`, after the doubled backslash of a `\$` in the TeX, so
/// that no bare dollar closes the math. Emphasis, link, strikethrough, tag and entity openers are
/// escaped. A pipe in a
/// table cell is escaped by comrak's table writer. `*`, `[`, `]`, `_` and a backslash before one of
/// `_[]()*=-#` are written as numeric character references, which a reader decodes after the inline rules:
/// this text is not a literal span, so these references are what keep `finish_markdown`'s unescape pass
/// from changing it. A backtick is one too: `\`` still closes a code span opened before the math. Without
/// `escape_markdown` an underscore is written as `_`: no backslash precedes it, since the escaper writes one as `&#92;`.
fn escape_tex_for_markdown(tex: &str, escape_markdown: bool) -> String {
    let chars: Vec<char> = tex.chars().collect();
    let mut out = String::with_capacity(tex.len() + 8);
    for (index, &ch) in chars.iter().enumerate() {
        let before = index.checked_sub(1).map(|before| chars[before]);
        let next = chars.get(index + 1).copied();
        match ch {
            '\\' if next.is_some_and(|next| next.is_ascii_punctuation()) => {
                let stripped = next.is_some_and(|next| "_[]()*=-#".contains(next));
                out.push_str(if stripped { "&#92;" } else { "\\\\" });
            }
            // A dollar must stay escaped for a reader that unescapes before it looks for math.
            '$' => out.push_str("\\$"),
            '*' | '[' | ']' | '`' => out.push_str(&format!("&#{};", ch as u32)),
            '_' if escape_markdown && !before.is_some_and(char::is_alphanumeric) => out.push_str("&#95;"),
            '~' => out.push_str("\\~"),
            '<' if next.is_some_and(|next| next.is_ascii_alphabetic() || matches!(next, '/' | '!' | '?')) => {
                out.push_str("\\<");
            }
            '&' if next.is_some_and(|next| next.is_ascii_alphanumeric() || next == '#') => out.push_str("\\&"),
            _ => out.push(ch),
        }
    }
    out
}

fn write_backtick_math_as_code<'a>(node: &'a AstNode<'a>, math: NodeMath, alone: bool) {
    if alone && let Some(paragraph) = node.parent() {
        for child in paragraph.children().collect::<Vec<_>>() {
            child.detach();
        }
        paragraph.data.borrow_mut().value =
            NodeValue::CodeBlock(Box::new(NodeCodeBlock::fenced("math", unix_lines(&math.literal))));
        return;
    }
    node.data.borrow_mut().value = NodeValue::Code(code_span(join_tex_lines(&math.literal)));
}

/// How display TeX alone in a paragraph is written.
enum DisplayTex {
    /// The literal between `$$` delimiter lines, which a reader takes as it is.
    Block(String),
    /// The TeX on one line, for `$$tex$$` written as escaped text.
    Line(String),
}

/// Display TeX for math alone in a paragraph, or `None` when no `$$` form holds it.
///
/// At the top level it is the literal between `$$` delimiter lines. Inside a quote, list item or
/// footnote a container prefix would indent each of those lines, and redaction cannot map a
/// payload broken by prefixes, so the TeX is written on one line, `$$tex$$`; so it is when a line
/// opens a Markdown block (a quote, list or heading marker), which would end the paragraph for a
/// reader without math. A `%` comment makes the line breaks significant, so TeX with one that
/// needs the one-line form has no `$$` form and keeps the fence. The TeX holds no blank line,
/// which would end the block, and no unescaped `$`.
fn dollar_math_display(tex: &str, block_ok: bool) -> Option<DisplayTex> {
    let comment = has_tex_comment(tex);
    let tex = escape_math_dollars(&unix_lines(tex));
    let one_line = !block_ok || tex.lines().any(opens_block);
    if one_line && comment {
        return None;
    }
    if one_line {
        let lines: Vec<&str> = tex.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
        return Some(DisplayTex::Line(guard_trailing_backslash(lines.join(" "))));
    }
    let tex = neutralize_markup(&tex);
    let lines: Vec<&str> = tex
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty())
        .collect();
    Some(DisplayTex::Block(format!("\n{}\n", lines.join("\n"))))
}

fn opens_block(line: &str) -> bool {
    let line = line.trim_start();
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    line.starts_with(['>', '#', '-', '+', '*', '=', '_', '~', '`', '|', ':', '['])
        || (digits > 0 && line[digits..].starts_with(['.', ')']))
}

/// Inline TeX on one line, without the edge whitespace that stops `$` from opening or closing math.
fn dollar_math_inline(tex: &str) -> String {
    guard_trailing_backslash(escape_math_dollars(&join_tex_lines(tex)))
}

/// A reader does not close `$$` right after a backslash, whether the run is odd or even, so a
/// space goes between them. Single-dollar math with that tail is written as code instead.
fn guard_trailing_backslash(mut tex: String) -> String {
    if tex.ends_with('\\') {
        tex.push(' ');
    }
    tex
}

fn escape_math_dollars(tex: &str) -> String {
    let mut out = String::with_capacity(tex.len());
    let mut backslashes = 0;
    for ch in tex.chars() {
        if ch == '$' && backslashes % 2 == 0 {
            out.push('\\');
        }
        backslashes = if ch == '\\' { backslashes + 1 } else { 0 };
        out.push(ch);
    }
    out
}

/// A space after `<` changes nothing in TeX, and keeps `<img ...>` or `<https://x>` from reading as
/// a tag or autolink to a CommonMark reader. Only a `<` before a letter, `/`, `!` or `?` can open
/// one. Display TeX fills its paragraph, so a tag needs its `>` inside the TeX, and a line that
/// starts with `<` also gets the space: seven CommonMark HTML block start conditions begin so, and
/// six of them need no `>`. The space is visible inside `\text{}` and `\mathrm{}`. Inline math is
/// written as escaped text, where comrak writes `\<` and nothing is lost.
fn neutralize_markup(tex: &str) -> String {
    let mut out = String::with_capacity(tex.len());
    let mut line_start = true;
    for (index, ch) in tex.char_indices() {
        out.push(ch);
        if ch != '<' {
            line_start = ch == '\n' || (line_start && ch.is_whitespace());
            continue;
        }
        // "<" is one byte, so the rest starts on a character boundary. ~keep
        let rest = &tex[index + 1..];
        if (rest.contains('>') || line_start)
            && rest
                .chars()
                .next()
                .is_some_and(|next| next.is_ascii_alphabetic() || matches!(next, '/' | '!' | '?'))
        {
            out.push(' ');
        }
        line_start = false;
    }
    out
}

/// Write each `$` in Text as `\$`, since a reader pairs it with one in the block's math or code
/// span, and dollar math as a code span when the block holds code with `$`. comrak escapes a
/// backslash in Text.
fn escape_dollars<'a>(node: &'a AstNode<'a>, arena: &'a comrak::Arena<'a>, math_as_code: bool) {
    let mut data = node.data.borrow_mut();
    match &mut data.value {
        NodeValue::Math(math) if math_as_code => {
            let literal = join_tex_lines(&std::mem::take(&mut math.literal));
            data.value = NodeValue::Code(code_span(literal));
        }
        NodeValue::Text(text) if text.contains('$') => {
            let prose = std::mem::take(text).into_owned();
            let (head, last) = prose.rsplit_once('$').expect("text holds a dollar");
            for piece in head.split('$') {
                if !piece.is_empty() {
                    node.insert_before(mk(arena, NodeValue::Text(Cow::Owned(piece.to_string()))));
                }
                node.insert_before(mk(arena, NodeValue::Raw(r"\$".to_string())));
            }
            *text = Cow::Owned(last.to_string());
        }
        _ => {}
    }
}

/// A CommonMark line ends at a lone "\r" too, and comrak re-adds a quote or list prefix only after "\n".
fn unix_lines(text: &str) -> String {
    text.split("\r\n")
        .map(|line| line.replace('\r', "\n"))
        .collect::<Vec<_>>()
        .join("\r\n")
}

/// A line inside a code span can open an HTML block, which interrupts the paragraph.
fn one_line(text: &str) -> String {
    text.replace("\r\n", " ").replace(['\r', '\n'], " ")
}

fn append_image_ocr<'a>(
    arena: &'a comrak::Arena<'a>,
    parent: &'a AstNode<'a>,
    text: &str,
    attributes: Option<&ahash::AHashMap<String, String>>,
) {
    if let Some(lines) = crate::rendering::common::marked_row_lines(text, &[], attributes) {
        for line in lines {
            let paragraph = mk(arena, NodeValue::Paragraph);
            append_text(arena, paragraph, line);
            parent.append(paragraph);
        }
    } else {
        let paragraph = mk(arena, NodeValue::Paragraph);
        append_text(arena, paragraph, text);
        parent.append(paragraph);
    }
}

fn holds_only<'a>(paragraph: &'a AstNode<'a>, node: &'a AstNode<'a>) -> bool {
    matches!(paragraph.data.borrow().value, NodeValue::Paragraph)
        && paragraph.children().all(|child| {
            child.same_node(node)
                || match &child.data.borrow().value {
                    NodeValue::Text(text) => text.trim().is_empty(),
                    NodeValue::SoftBreak | NodeValue::LineBreak => true,
                    _ => false,
                }
        })
}

/// Check whether ALL annotations on an element cover the full text with the
/// same annotation kind.  Returns the kind if so.
fn uniform_annotation_kind(elem: &InternalElement) -> Option<&AnnotationKind> {
    let mut formatting_ann: Option<&AnnotationKind> = None;
    for ann in &elem.annotations {
        if valid_math_annotation(&elem.text, ann) {
            return None;
        }
        match &ann.kind {
            AnnotationKind::Bold | AnnotationKind::Italic | AnnotationKind::Strikethrough => {
                if ann.start == 0 && ann.end as usize >= elem.text.len() {
                    if formatting_ann.is_some() {
                        return None;
                    }
                    formatting_ann = Some(&ann.kind);
                } else {
                    return None;
                }
            }
            _ => {}
        }
    }
    formatting_ann
}

/// Check if text ends at a sentence boundary (period, exclamation, question mark, colon).
fn ends_at_sentence_boundary(text: &str) -> bool {
    let trimmed = text.trim_end();
    trimmed.ends_with('.') || trimmed.ends_with('!') || trimmed.ends_with('?') || trimmed.ends_with(':')
}

/// Returns true if two annotation kinds are "merge-compatible" (same variant).
fn same_annotation_variant(a: &AnnotationKind, b: &AnnotationKind) -> bool {
    std::mem::discriminant(a) == std::mem::discriminant(b)
}

/// Whether the sentence of a later element writes the image `elem` stands for.
pub(super) fn stands_in_sentence(elem: &InternalElement) -> bool {
    elem.attributes
        .as_ref()
        .is_some_and(|attributes| attributes.contains_key(MARKDOWN_IMAGE_IN_SENTENCE_ATTRIBUTE))
}

/// The OCR text of the picture `elem` stands for, when it may be rendered.
pub(super) fn image_ocr_content<'a>(doc: &'a InternalDocument, elem: &InternalElement) -> Option<&'a str> {
    let ElementKind::Image { image_index } = elem.kind else {
        return None;
    };
    super::common::image_ocr_text(doc, elem, image_index)
}

/// `text` with a mark where each of the element's in-sentence images stands, the annotations
/// moved onto it, and the images.
pub(super) fn marked_sentence(
    text: &str,
    annotations: &[TextAnnotation],
    attributes: Option<&AHashMap<String, String>>,
) -> Option<(MarkdownInlineImages, Vec<TextAnnotation>)> {
    let mut inline = inline_images(attributes)?;
    // A later step that rewrote the text leaves the marks stale; the images then follow it. ~keep
    if inline.text.replace(INLINE_IMAGE_MARK, "").trim() != text {
        let marks: String = inline.images.iter().map(|_| INLINE_IMAGE_MARK).collect();
        inline.text = format!("{text} {marks}");
    }
    let annotations = annotations_around_marks(&inline.text, text, annotations);
    Some((inline, annotations))
}

/// Replace each mark in `rendered` with what `write` makes of its image, in order.
pub(super) fn fill_inline_images(
    rendered: &str,
    images: &[MarkdownInlineImage],
    write: impl Fn(&MarkdownInlineImage) -> String,
) -> String {
    let mut images = images.iter();
    let mut filled = String::with_capacity(rendered.len());
    for (position, piece) in rendered.split(INLINE_IMAGE_MARK).enumerate() {
        if position > 0
            && let Some(image) = images.next()
        {
            filled.push_str(&write(image));
        }
        filled.push_str(piece);
    }
    filled
}

fn inline_images(attributes: Option<&AHashMap<String, String>>) -> Option<MarkdownInlineImages> {
    serde_json::from_str(attributes?.get(MARKDOWN_INLINE_IMAGES_ATTRIBUTE)?).ok()
}

/// The picture that a paragraph's whole text stands for.
fn placeholder_picture(attributes: Option<&AHashMap<String, String>>) -> Option<MarkdownInlineImage> {
    serde_json::from_str(attributes?.get(PICTURE_PLACEHOLDER_ATTRIBUTE)?).ok()
}

/// Write the picture of a placeholder paragraph into `parent`, inside its link when it has one.
/// Returns `false` when the picture's address is refused, so that the text is written instead.
fn append_placeholder_picture<'a>(
    arena: &'a comrak::Arena<'a>,
    parent: &'a AstNode<'a>,
    picture: &MarkdownInlineImage,
    annotations: &[TextAnnotation],
) -> bool {
    let Some(address) = safe_image_url(&picture.url) else {
        return false;
    };
    let link = annotations.iter().find_map(|annotation| match &annotation.kind {
        AnnotationKind::Link { url, title } => safe_link_url(url).map(|url| (url, title.as_deref().unwrap_or(""))),
        _ => None,
    });
    let holder = link.map_or(parent, |(url, title)| {
        let link = mk(arena, NodeValue::Link(Box::new(NodeLink::new(url.to_owned(), title))));
        parent.append(link);
        link
    });
    let picture_title = picture.title.as_deref().unwrap_or("");
    let image = mk(
        arena,
        NodeValue::Image(Box::new(NodeLink::new(address.to_owned(), picture_title))),
    );
    if !picture.alt.is_empty() {
        image.append(mk_text(arena, &picture.alt));
    }
    holder.append(image);
    true
}

/// Move `annotations`, which index `text`, onto `marked`: the same text with a mark for each
/// image and possibly blanks at its ends. A mark at either end of an annotation stays outside it.
fn annotations_around_marks(marked: &str, text: &str, annotations: &[TextAnnotation]) -> Vec<TextAnnotation> {
    let mut marks = Vec::new();
    let mut unmarked = String::with_capacity(marked.len());
    for character in marked.chars() {
        if character == INLINE_IMAGE_MARK {
            marks.push(unmarked.len());
        } else {
            unmarked.push(character);
        }
    }
    let lead = unmarked.find(text).unwrap_or(0);
    let width = INLINE_IMAGE_MARK.len_utf8();
    annotations
        .iter()
        .map(|annotation| {
            let start = annotation.start as usize + lead;
            let end = annotation.end as usize + lead;
            // `marks` is in order. ~keep
            let before_start = marks.partition_point(|&mark| mark <= start);
            let before_end = marks.partition_point(|&mark| mark < end);
            TextAnnotation {
                start: (start + width * before_start) as u32,
                end: (end + width * before_end) as u32,
                kind: annotation.kind.clone(),
            }
        })
        .collect()
}

/// Turn each mark in the inline nodes of `parent` into its image, in order.
fn place_inline_images<'a>(arena: &'a comrak::Arena<'a>, parent: &'a AstNode<'a>, images: &[MarkdownInlineImage]) {
    if images.is_empty() {
        return;
    }
    let mut images = images.iter();
    for node in parent.descendants().collect::<Vec<_>>() {
        let text = match &node.data.borrow().value {
            NodeValue::Text(text) if text.contains(INLINE_IMAGE_MARK) => text.to_string(),
            _ => continue,
        };
        for (position, piece) in text.split(INLINE_IMAGE_MARK).enumerate() {
            if position > 0
                && let Some(MarkdownInlineImage {
                    alt, url, title, link, ..
                }) = images.next()
            {
                let title = title.as_deref().unwrap_or("");
                // A refused address leaves the alternative text in the picture's place. ~keep
                let image = match safe_image_url(url) {
                    Some(url) => {
                        let image = mk(arena, NodeValue::Image(Box::new(NodeLink::new(url.to_owned(), title))));
                        if !alt.is_empty() {
                            image.append(mk_text(arena, alt));
                        }
                        image
                    }
                    None => mk_text(arena, alt),
                };
                // A picture already inside a link keeps that one: links do not nest. ~keep
                let in_link = node
                    .ancestors()
                    .any(|ancestor| matches!(ancestor.data.borrow().value, NodeValue::Link(_)));
                let link = link
                    .as_ref()
                    .filter(|_| !in_link)
                    .and_then(|(url, title)| safe_link_url(url).map(|url| (url, title.as_deref().unwrap_or(""))));
                match link {
                    Some((url, title)) => {
                        let holder = mk(arena, NodeValue::Link(Box::new(NodeLink::new(url.to_owned(), title))));
                        holder.append(image);
                        node.insert_before(holder);
                    }
                    None => node.insert_before(image),
                }
            }
            if !piece.is_empty() {
                node.insert_before(mk_text(arena, piece));
            }
        }
        node.detach();
    }
}

/// Pre-process elements: merge consecutive fully-annotated paragraphs of the
/// same kind into a single paragraph.  Returns a new element list with the
/// consolidated paragraphs.
fn consolidate_paragraphs(elements: &[InternalElement]) -> Vec<ConsolidatedElement> {
    let mut result: Vec<ConsolidatedElement> = Vec::with_capacity(elements.len());
    let mut i = 0;

    while i < elements.len() {
        let elem = &elements[i];

        if elem.kind == ElementKind::Paragraph && elem.layer == ContentLayer::Body && !elem.text.is_empty() {
            let uniform = uniform_annotation_kind(elem);
            tracing::trace!(
                idx = i,
                text_len = elem.text.len(),
                annotation_count = elem.annotations.len(),
                uniform_kind = ?uniform,
                text_preview = elem.text.chars().take(60).collect::<String>(),
                "paragraph consolidation candidate"
            );
        }
        // A merged paragraph carries no attributes, so a paragraph whose line breaks must be kept is
        // never merged. ~keep
        if elem.kind == ElementKind::Paragraph
            && elem.layer == ContentLayer::Body
            && !elem.text.is_empty()
            && !has_hard_line_breaks(elem.attributes.as_ref())
            && elem.admonition_depth() == 0
            && inline_images(elem.attributes.as_ref()).is_none()
            && placeholder_picture(elem.attributes.as_ref()).is_none()
            && let Some(kind) = uniform_annotation_kind(elem)
        {
            let mut merged_text = elem.text.clone();
            let mut j = i + 1;
            while j < elements.len() {
                if ends_at_sentence_boundary(&merged_text) {
                    break;
                }
                let next = &elements[j];
                if next.kind != ElementKind::Paragraph
                    || next.layer != ContentLayer::Body
                    || next.text.is_empty()
                    || has_hard_line_breaks(next.attributes.as_ref())
                    || next.admonition_depth() != 0
                    || inline_images(next.attributes.as_ref()).is_some()
                    || placeholder_picture(next.attributes.as_ref()).is_some()
                {
                    break;
                }
                if let Some(next_kind) = uniform_annotation_kind(next)
                    && same_annotation_variant(kind, next_kind)
                {
                    merged_text.push(' ');
                    merged_text.push_str(&next.text);
                    j += 1;
                    continue;
                }
                break;
            }

            if j > i + 1 {
                tracing::debug!(
                    start_idx = i,
                    end_idx = j,
                    merged_count = j - i,
                    kind = ?kind,
                    merged_text_len = merged_text.len(),
                    "consolidated paragraphs"
                );
                let annotations = merged_annotations(kind, &elements[i..j], merged_text.len());
                result.push(ConsolidatedElement::Merged {
                    text: merged_text,
                    annotations,
                });
                i = j;
                continue;
            }
        }

        result.push(ConsolidatedElement::Original(i));
        i += 1;
    }

    result
}

/// The annotations of `paragraphs` joined with one space into `merged_len` bytes: their shared
/// formatting once, over all of it, and every annotation that is not bold, italic or strikethrough
/// at its new offset.
fn merged_annotations(kind: &AnnotationKind, paragraphs: &[InternalElement], merged_len: usize) -> Vec<TextAnnotation> {
    let mut annotations = vec![TextAnnotation {
        start: 0,
        end: merged_len as u32,
        kind: kind.clone(),
    }];
    let mut offset = 0u32;
    for paragraph in paragraphs {
        let len = paragraph.text.len() as u32;
        annotations.extend(
            paragraph
                .annotations
                .iter()
                .filter(|annotation| {
                    !matches!(
                        annotation.kind,
                        AnnotationKind::Bold | AnnotationKind::Italic | AnnotationKind::Strikethrough
                    )
                })
                .map(|annotation| TextAnnotation {
                    start: annotation.start.min(len) + offset,
                    end: annotation.end.min(len) + offset,
                    kind: annotation.kind.clone(),
                }),
        );
        offset += len + 1;
    }
    annotations
}

/// Either a reference to an original element (by index) or a merged paragraph.
enum ConsolidatedElement {
    Original(usize),
    Merged {
        text: String,
        annotations: Vec<TextAnnotation>,
    },
}

impl ConsolidatedElement {
    fn resolve<'b>(&'b self, elements: &'b [InternalElement]) -> ElementView<'b> {
        match self {
            ConsolidatedElement::Original(idx) => ElementView::Ref(&elements[*idx]),
            ConsolidatedElement::Merged { text, annotations, .. } => ElementView::Merged { text, annotations },
        }
    }

    fn original_index(&self) -> Option<usize> {
        match self {
            ConsolidatedElement::Original(idx) => Some(*idx),
            ConsolidatedElement::Merged { .. } => None,
        }
    }
}

enum ElementView<'a> {
    Ref(&'a InternalElement),
    Merged {
        text: &'a str,
        annotations: &'a [TextAnnotation],
    },
}

/// The annotations of `text` that this writer renders, in render order.
///
/// A colour, font or font size adds no markup, so its boundary must not split the text: the escape of an
/// underscore depends on the characters beside it. An annotation that starts inside such a run goes with it,
/// unless the run holds math, whose formatting inside the run is kept. ~keep
fn rendered_annotations<'t>(text: &str, annotations: &'t [TextAnnotation]) -> Vec<&'t TextAnnotation> {
    let start_of = |annotation: &TextAnnotation| text.ceil_char_boundary((annotation.start as usize).min(text.len()));
    let end_of = |annotation: &TextAnnotation| text.floor_char_boundary((annotation.end as usize).min(text.len()));
    let mut sorted = sorted_inline_annotations(text, annotations);
    // A repeated formatting of one range adds nothing, and each copy would be one more level of nesting. ~keep
    let mut seen = HashSet::new();
    sorted.retain(|annotation| {
        !matches!(
            annotation.kind,
            AnnotationKind::Bold
                | AnnotationKind::Italic
                | AnnotationKind::Strikethrough
                | AnnotationKind::Underline
                | AnnotationKind::Subscript
                | AnnotationKind::Superscript
                | AnnotationKind::Highlight
                | AnnotationKind::Code
        ) || seen.insert((
            start_of(annotation),
            end_of(annotation),
            std::mem::discriminant(&annotation.kind),
        ))
    });
    let mut rendered = Vec::with_capacity(sorted.len());
    let mut rest = sorted.as_slice();
    while let Some((&outer, following)) = rest.split_first() {
        let end = end_of(outer);
        let covered = following
            .iter()
            .take_while(|annotation| start_of(annotation) < end)
            .count();
        let (inside, after) = following.split_at(covered);
        if !is_transparent_annotation(&outer.kind) {
            rendered.push(outer);
            rendered.extend_from_slice(inside);
        } else if inside
            .iter()
            .any(|annotation| annotation.kind.math_display().is_some() && end_of(annotation) <= end)
        {
            rendered.extend(
                inside
                    .iter()
                    .filter(|annotation| !is_transparent_annotation(&annotation.kind) && end_of(annotation) <= end),
            );
        }
        rest = after;
    }
    rendered
}

/// Build inline comrak nodes from text with byte-range annotations.
///
/// Sorts annotations by start position, preferring wider spans first and `Link`
/// before formatting annotations when ranges coincide.  Annotations fully
/// contained within an outer annotation are nested recursively rather than
/// skipped, so `Bold[0,5] + Link[0,5]` produces `[**text**](url)` instead of
/// dropping the link.
fn build_inlines<'a>(
    arena: &'a comrak::Arena<'a>,
    parent: &'a AstNode<'a>,
    text: &str,
    annotations: &[TextAnnotation],
) {
    build_nested_inlines(arena, parent, text, annotations, 0);
}

/// [`build_inlines`] at `depth` levels of annotation nesting.
fn build_nested_inlines<'a>(
    arena: &'a comrak::Arena<'a>,
    parent: &'a AstNode<'a>,
    text: &str,
    annotations: &[TextAnnotation],
    depth: usize,
) {
    // Same-range annotations consume no text as they nest; bound their recursion. ~keep
    let limit_reached = depth >= MAX_INLINE_ANNOTATION_DEPTH;
    if limit_reached && !annotations.is_empty() {
        tracing::warn!(
            depth_limit = MAX_INLINE_ANNOTATION_DEPTH,
            "inline annotation nesting limit reached"
        );
    }
    if annotations.is_empty() || limit_reached {
        if !text.is_empty() {
            append_text(arena, parent, text);
        }
        return;
    }

    let sorted = rendered_annotations(text, annotations);

    let len = text.len() as u32;
    let mut pos: u32 = 0;
    let mut i = 0;

    while i < sorted.len() {
        let ann = sorted[i];
        let start = text.ceil_char_boundary(ann.start.min(len) as usize) as u32;
        let end = text.floor_char_boundary(ann.end.min(len) as usize) as u32;

        if start < pos {
            tracing::trace!(
                ann_start = start,
                ann_end = end,
                current_pos = pos,
                "skipping annotation already consumed as inner"
            );
            i += 1;
            continue;
        }

        if start >= end {
            i += 1;
            continue;
        }

        if start > pos {
            let gap = &text[pos as usize..start as usize];
            if !gap.is_empty() {
                append_text(arena, parent, gap);
            }
        }

        let span = &text[start as usize..end as usize];

        // `sorted` is ordered by start, so the first annotation starting at or after `end` ends
        // the scan. Without the cut every annotation rescans the whole tail, which is quadratic
        // for a block with many annotations (GH#2099). ~keep
        let inner: Vec<TextAnnotation> = sorted[i + 1..]
            .iter()
            .map_while(|ia| {
                let is = text.ceil_char_boundary(ia.start.min(len) as usize) as u32;
                (is < end).then_some((ia, is))
            })
            .filter_map(|(ia, is)| {
                let ie = text.floor_char_boundary(ia.end.min(len) as usize) as u32;
                if is >= start && ie <= end && is < ie {
                    Some(TextAnnotation {
                        start: is - start,
                        end: ie - start,
                        kind: ia.kind.clone(),
                    })
                } else {
                    None
                }
            })
            .collect();

        append_annotated_span(arena, parent, span, &ann.kind, &inner, depth + 1);
        pos = end;

        i += 1;
        while i < sorted.len() {
            let ns = text.ceil_char_boundary(sorted[i].start.min(len) as usize) as u32;
            if ns < end {
                i += 1;
            } else {
                break;
            }
        }
    }

    if (pos as usize) < text.len() {
        let tail = &text[pos as usize..];
        if !tail.is_empty() {
            append_text(arena, parent, tail);
        }
    }
}

/// Whether an element's `\n` are hard line breaks the source asked for ([`HARD_LINE_BREAKS_ATTRIBUTE`]).
fn has_hard_line_breaks(attributes: Option<&ahash::AHashMap<String, String>>) -> bool {
    attributes.is_some_and(|attributes| attributes.contains_key(HARD_LINE_BREAKS_ATTRIBUTE))
}

/// Build the inlines of `text` with each `\n` a `line_break` node: every line is built on its own with
/// the annotations clipped to it, since a text node folds a newline into a space. ~keep
fn build_inlines_with_breaks<'a>(
    arena: &'a comrak::Arena<'a>,
    parent: &'a AstNode<'a>,
    text: &str,
    annotations: &[TextAnnotation],
    preserve_blank_lines: bool,
    line_break: impl Fn() -> NodeValue,
) {
    let mut first = true;
    let mut offset = 0;
    for line in text.split('\n') {
        let line_start = offset;
        offset += line.len() + 1;
        let trimmed = line.trim();
        if trimmed.is_empty() && !preserve_blank_lines {
            continue;
        }
        let start = (line_start + line.len() - line.trim_start().len()) as u32;
        let end = start + trimmed.len() as u32;
        let clipped: Vec<TextAnnotation> = annotations
            .iter()
            .filter_map(|annotation| {
                let (from, to) = (annotation.start.max(start), annotation.end.min(end));
                (from < to).then(|| TextAnnotation {
                    start: from - start,
                    end: to - start,
                    kind: annotation.kind.clone(),
                })
            })
            .collect();
        if !first {
            parent.append(mk(arena, line_break()));
        }
        first = false;
        build_inlines(arena, parent, trimmed, &clipped);
    }
}

/// Create a comrak inline wrapper node for the given annotation kind and
/// append it to `parent`.
///
/// `inner` contains annotations (with offsets relative to `span`) that are
/// fully contained within this span and should be rendered as nested nodes
/// rather than plain text.
///
/// Trims leading/trailing whitespace from emphasis/strong spans to avoid
/// MD037 (spaces inside emphasis markers). Whitespace outside the markers
/// is emitted as separate Text nodes.
fn append_annotated_span<'a>(
    arena: &'a comrak::Arena<'a>,
    parent: &'a AstNode<'a>,
    span: &str,
    kind: &AnnotationKind,
    inner: &[TextAnnotation],
    depth: usize,
) {
    if let Some((literal, display_math)) = annotated_math(span, kind) {
        parent.append(mk(arena, NodeValue::Math(NodeMath::new(literal, display_math))));
        return;
    }
    if let Some(picture) = crate::types::internal::annotated_picture(kind)
        && let Some(address) = safe_image_url(&picture.url)
    {
        let title = picture.title.as_deref().unwrap_or("");
        let image = mk(
            arena,
            NodeValue::Image(Box::new(NodeLink::new(address.to_owned(), title))),
        );
        if !picture.alt.is_empty() {
            image.append(mk_text(arena, &picture.alt));
        }
        parent.append(image);
        return;
    }
    if let Some(html) = crate::types::internal::raw_inline(span, kind) {
        let html = crate::types::internal::raw_inline_markdown(html);
        parent.append(mk(arena, NodeValue::HtmlInline(html)));
        return;
    }

    let (leading_ws, trimmed, trailing_ws) = if matches!(
        kind,
        AnnotationKind::Bold | AnnotationKind::Italic | AnnotationKind::Strikethrough
    ) {
        let trimmed = span.trim();
        if trimmed.is_empty() {
            if !span.is_empty() {
                parent.append(mk_text(arena, span));
            }
            return;
        }
        let leading = &span[..span.len() - span.trim_start().len()];
        let trailing = &span[span.trim_end().len()..];
        (leading, trimmed, trailing)
    } else {
        ("", span, "")
    };

    let leading_len = leading_ws.len() as u32;
    let trimmed_len = trimmed.len() as u32;
    let adjusted_inner: Vec<TextAnnotation>;
    let inner_for_node: &[TextAnnotation] = if leading_len == 0 {
        inner
    } else {
        adjusted_inner = inner
            .iter()
            .filter_map(|ia| {
                let is = ia.start.saturating_sub(leading_len);
                let ie = ia.end.saturating_sub(leading_len).min(trimmed_len);
                if is < ie {
                    Some(TextAnnotation {
                        start: is,
                        end: ie,
                        kind: ia.kind.clone(),
                    })
                } else {
                    None
                }
            })
            .collect();
        &adjusted_inner
    };

    if !leading_ws.is_empty() {
        parent.append(mk_text(arena, leading_ws));
    }

    match kind {
        AnnotationKind::Bold => {
            let strong = mk(arena, NodeValue::Strong(Default::default()));
            build_nested_inlines(arena, strong, trimmed, inner_for_node, depth);
            parent.append(strong);
        }
        AnnotationKind::Italic => {
            let emph = mk(arena, NodeValue::Emph(Default::default()));
            build_nested_inlines(arena, emph, trimmed, inner_for_node, depth);
            parent.append(emph);
        }
        AnnotationKind::Code => {
            if !trimmed.is_empty() {
                let code = mk(arena, NodeValue::Code(code_span(normalize_text(trimmed))));
                parent.append(code);
            }
        }
        AnnotationKind::Strikethrough => {
            let strike = mk(arena, NodeValue::Strikethrough(Default::default()));
            build_nested_inlines(arena, strike, trimmed, inner_for_node, depth);
            parent.append(strike);
        }
        AnnotationKind::Underline => {
            let underline = mk(arena, NodeValue::Underline);
            build_nested_inlines(arena, underline, trimmed, inner_for_node, depth);
            parent.append(underline);
        }
        AnnotationKind::Subscript => {
            let sub = mk(arena, NodeValue::Subscript);
            build_nested_inlines(arena, sub, trimmed, inner_for_node, depth);
            parent.append(sub);
        }
        AnnotationKind::Superscript => {
            let sup = mk(arena, NodeValue::Superscript);
            build_nested_inlines(arena, sup, trimmed, inner_for_node, depth);
            parent.append(sup);
        }
        AnnotationKind::Highlight => {
            let hl = mk(arena, NodeValue::Highlight);
            build_nested_inlines(arena, hl, trimmed, inner_for_node, depth);
            parent.append(hl);
        }
        AnnotationKind::Link { url, title } => match safe_link_url(url) {
            Some(url) => {
                let link = mk(
                    arena,
                    NodeValue::Link(Box::new(NodeLink::new(url.to_owned(), title.as_deref().unwrap_or("")))),
                );
                build_nested_inlines(arena, link, trimmed, inner, depth);
                parent.append(link);
            }
            None => build_nested_inlines(arena, parent, trimmed, inner, depth),
        },
        AnnotationKind::Custom { .. } if crate::types::internal::is_inserted_annotation(kind) => {
            build_nested_inlines(arena, parent, trimmed, inner_for_node, depth);
        }
        // `rendered_annotations` leaves these out, so they never open a span. ~keep
        AnnotationKind::Color { .. } | AnnotationKind::FontSize { .. } | AnnotationKind::Custom { .. } => {
            append_text(arena, parent, trimmed);
        }
    }

    if !trailing_ws.is_empty() {
        parent.append(mk_text(arena, trailing_ws));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TableRenderMode {
    Markdown,
    Html,
}

/// Tables with fewer cells than this are always built as nodes.
const STREAM_TABLE_MIN_CELLS: usize = 4096;
/// Cells per chunk of a streamed table: bounds the nodes alive at once to a few megabytes.
const STREAM_TABLE_CHUNK_CELLS: usize = 8192;

/// Writes a large table's GFM Markdown in row chunks, each built, rewritten and written from its own
/// arena, so the document holds the table's text once and not a node per cell: a comrak node costs
/// ~230 bytes, ~450 for a cell, which made a rendered spreadsheet the largest allocation of the extraction.
///
/// The text is what the writer gives for the whole table: a later chunk is written under an empty
/// header row whose two lines are cut, and rows write independently of each other. Returns `None`,
/// leaving the table to the node path, where a cell's neighbours matter to its text: an annotated
/// table, one with rows the chunk-local passes would treat differently (an arXiv stamp, backticks
/// with escaping off) or fewer cells than [`STREAM_TABLE_MIN_CELLS`].
fn streamed_table_markdown(
    doc: &InternalDocument,
    cells: &[Vec<String>],
    has_header: bool,
    attributes: Option<&ahash::AHashMap<String, String>>,
) -> Option<String> {
    let num_cols = cells.iter().map(|row| row.len()).max()?;
    if num_cols == 0 || cells.len().checked_mul(num_cols)? < STREAM_TABLE_MIN_CELLS {
        return None;
    }
    // `strip_arxiv_watermark_noise` counts the text it has searched from the document's start, and
    // the backtick pass counts per block, so both read a chunk differently from the whole table.
    let cell_blocks_chunking = |cell: &String| {
        (!doc.include_watermarks && mentions_arxiv(cell)) || (!doc.escape_markdown && cell.contains('`'))
    };
    if cells.iter().any(|row| row.iter().any(cell_blocks_chunking)) {
        return None;
    }

    let rows_per_chunk = (STREAM_TABLE_CHUNK_CELLS / num_cols).max(1);
    // Every cell is written at least as long as it is, with its ` | ` separator.
    let text_len: usize = cells.iter().flatten().map(|cell| cell.len() + 3).sum();
    let mut written = String::with_capacity(text_len + text_len / 16);
    for (chunk_index, rows) in cells.chunks(rows_per_chunk).enumerate() {
        let arena = comrak::Arena::new();
        let first = chunk_index == 0;
        let table_node = if first {
            build_table(
                &arena,
                &TableInput {
                    cells: rows,
                    cell_annotations: &[],
                    has_header,
                    attributes,
                    mode: TableRenderMode::Markdown,
                    columns: Some(num_cols),
                    br_in_tables: doc.render_settings.br_in_tables,
                },
            )?
        } else {
            let mut under_header: Vec<Vec<String>> = Vec::with_capacity(rows.len() + 1);
            under_header.push(Vec::new());
            under_header.extend(rows.iter().cloned());
            build_table(
                &arena,
                &TableInput {
                    cells: &under_header,
                    cell_annotations: &[],
                    has_header: true,
                    attributes,
                    mode: TableRenderMode::Markdown,
                    columns: Some(num_cols),
                    br_in_tables: doc.render_settings.br_in_tables,
                },
            )?
        };
        let root = mk(&arena, NodeValue::Document);
        root.append(table_node);
        trim_inline_ends(root);
        let chunk = super::markdown::write_fragment(doc, &arena, root);
        if first {
            written.push_str(&chunk);
        } else {
            // The header row and its delimiter row are one line each: a cell holds no line break.
            let mut lines = chunk.splitn(3, '\n');
            lines.next()?;
            lines.next()?;
            written.push_str(lines.next()?);
        }
    }
    written.truncate(written.trim_end_matches('\n').len());
    Some(written)
}

/// Whether any text the AST builder emits, a table cell included, could hold an arXiv stamp: element
/// text and attribute values (titles, entries, labels), table cells, anchors, and each
/// image's description and OCR text.
fn document_mentions_arxiv(doc: &InternalDocument) -> bool {
    let mentions = mentions_arxiv;
    doc.elements.iter().any(|element| {
        mentions(&element.text)
            || element
                .attributes
                .as_ref()
                .is_some_and(|attributes| attributes.values().any(|value| mentions(value)))
    }) || doc.tables.iter().any(|table| {
        table.cells.iter().flatten().any(|cell| mentions(cell)) || table.table_id.as_deref().is_some_and(mentions)
    }) || doc.images.iter().any(|image| {
        image.description.as_deref().is_some_and(mentions)
            || image.ocr_result.as_ref().is_some_and(|ocr| mentions(&ocr.content))
    })
}

/// Whether `text` reads as holding "arxiv" once `normalize_text` has dropped the control characters
/// that `mk_text` and `append_text` drop (`ar\u{1}Xiv` is written as `arXiv`).
fn mentions_arxiv(text: &str) -> bool {
    if text.chars().any(|ch| ch < '\u{20}' && !matches!(ch, '\t' | '\n')) {
        contains_ignore_ascii_case(&normalize_text(text), "arxiv")
    } else {
        contains_ignore_ascii_case(text, "arxiv")
    }
}

fn contains_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    haystack
        .as_bytes()
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
}

/// Build a comrak `Table` subtree from a 2-D cell grid.
///
/// Returns `None` when the grid has no columns at all (every row is empty).
/// Comrak's CommonMark writer only emits the required `|---|` delimiter row
/// as a side effect of writing the last header *cell*; with zero cells that
/// write never happens, so a zero-column table would render as a single bare
/// `|` line — not a valid GFM table, and not parseable as one on re-read.
/// Callers should fall back to something else (e.g. the table's flat
/// `markdown` field) rather than emit that.
#[derive(Clone, Copy)]
struct TableInput<'a> {
    cells: &'a [Vec<String>],
    cell_annotations: &'a [crate::types::TableCellAnnotation],
    has_header: bool,
    attributes: Option<&'a ahash::AHashMap<String, String>>,
    mode: TableRenderMode,
    columns: Option<usize>,
    br_in_tables: bool,
}

fn build_table<'a>(arena: &'a comrak::Arena<'a>, input: &TableInput<'_>) -> Option<&'a AstNode<'a>> {
    let TableInput {
        cells,
        cell_annotations,
        has_header,
        attributes,
        mode,
        columns,
        br_in_tables,
    } = *input;
    let num_cols = columns.unwrap_or_else(|| cells.iter().map(|r| r.len()).max().unwrap_or(0));
    if num_cols == 0 {
        return None;
    }
    let synthetic_header_rows = usize::from(!has_header && mode == TableRenderMode::Markdown);
    let line_breaks = has_hard_line_breaks(attributes);
    let annotations = super::table_math::annotations_from_records(cells, cell_annotations);

    let table_node = mk(
        arena,
        NodeValue::Table(Box::new(configured(
            NodeTable::new(vec![TableAlignment::None; num_cols]),
            |table| {
                table.num_columns = num_cols;
                table.num_rows = cells.len() + synthetic_header_rows;
                table.num_nonempty_cells = cells.iter().flat_map(|r| r.iter()).filter(|c| !c.is_empty()).count();
            },
        ))),
    );

    if synthetic_header_rows > 0 {
        let header_row = mk(arena, NodeValue::TableRow(NodeTableRow::new(true)));
        for _ in 0..num_cols {
            header_row.append(mk(arena, NodeValue::TableCell));
        }
        table_node.append(header_row);
    }

    for (row_idx, row) in cells.iter().enumerate() {
        let is_header = has_header && row_idx == 0;
        let row_node = mk(arena, NodeValue::TableRow(NodeTableRow::new(is_header)));

        for col in 0..num_cols {
            let cell_node = mk(arena, NodeValue::TableCell);
            let content = row.get(col).map(|s| s.as_str()).unwrap_or("");
            if !content.is_empty() {
                let cell_annotations = annotations.get(&(row_idx, col)).map(Vec::as_slice).unwrap_or(&[]);
                // HTML writes a cell's newline as a break with or without the attribute, as the plain
                // Markdown table writer does. ~keep
                if line_breaks || ((br_in_tables || mode == TableRenderMode::Html) && content.contains('\n')) {
                    // A GFM cell cannot hold a newline and comrak allows no line break node in a cell, so
                    // both Markdown and HTML write a cell's line break as `<br>`. ~keep
                    build_inlines_with_breaks(arena, cell_node, content, cell_annotations, false, || {
                        NodeValue::HtmlInline("<br>".into())
                    });
                } else {
                    build_inlines(arena, cell_node, content, cell_annotations);
                }
            }
            row_node.append(cell_node);
        }

        table_node.append(row_node);
    }

    Some(table_node)
}

/// A table with cell annotations as the Markdown writer writes it in a document.
pub(super) fn annotated_table_markdown(
    cells: &[Vec<String>],
    cell_annotations: &[crate::types::TableCellAnnotation],
    has_header: bool,
) -> String {
    let writer_defaults = InternalDocument::new("docx");
    // The plain table writer keeps a cell's line break as `<br>`; the AST writer only with this. ~keep
    let attributes: Option<ahash::AHashMap<String, String>> =
        cells.iter().flatten().any(|cell| cell.contains('\n')).then(|| {
            [(HARD_LINE_BREAKS_ATTRIBUTE.to_string(), String::new())]
                .into_iter()
                .collect()
        });
    let arena = comrak::Arena::new();
    let root = mk(&arena, NodeValue::Document);
    let input = TableInput {
        cells,
        cell_annotations,
        has_header,
        attributes: attributes.as_ref(),
        mode: TableRenderMode::Markdown,
        columns: None,
        br_in_tables: false,
    };
    let Some(table_node) = build_table(&arena, &input) else {
        return String::new();
    };
    root.append(table_node);
    trim_inline_ends(root);
    super::markdown::write_document(&writer_defaults, &arena, root)
}

fn build_retained_grid_html<'a>(
    arena: &'a comrak::Arena<'a>,
    table: &crate::types::Table,
    attributes: Option<&ahash::AHashMap<String, String>>,
) -> Option<&'a AstNode<'a>> {
    let grid = crate::types::document_structure::decode_retained_grid(attributes)?;
    let occupied = crate::types::tables::validated_table_grid_occupancy(table, &grid)?;
    let anchors: ahash::AHashMap<_, _> = grid.cells.iter().map(|cell| ((cell.row, cell.col), cell)).collect();
    let annotations = super::table_math::table_annotations(table);
    let options = super::markdown::comrak_options();
    let header_rows = closed_header_rows(&grid);
    let row_html = GridHtmlRows {
        anchors: &anchors,
        occupied: &occupied,
        annotations: &annotations,
        options: &options,
        line_breaks: has_hard_line_breaks(attributes),
    };
    let mut html = String::from("<table>\n");
    if header_rows > 0 {
        html.push_str("<thead>\n");
        row_html.append(arena, &mut html, 0..header_rows);
        html.push_str("</thead>\n");
    }
    html.push_str("<tbody>\n");
    row_html.append(arena, &mut html, header_rows..grid.rows);
    html.push_str("</tbody>\n</table>\n");
    Some(mk(arena, NodeValue::HtmlBlock(comrak::nodes::NodeHtmlBlock::new(html))))
}

/// Number of leading rows that may close a `<thead>`.
///
/// The leading run of rows whose *covering* cells are all header roles is a header group. A merge
/// inside that run stays inside the group, so an upper tier may span down over the tier below it.
/// The run stops at the first row that also carries a data cell, and a header merge that reaches
/// into that row cannot be expressed by a row group: the group then stops before the merge's anchor
/// row, and those cells keep their `<th>` role inside `<tbody>` rather than being guessed into one.
/// A source can declare header cells anywhere (a row header in a body row, several header tiers
/// under a title), and a row group cannot express that shape.
fn closed_header_rows(grid: &crate::types::TableGrid) -> u32 {
    let rows = grid.rows as usize;
    // Difference arrays over the rows: the cells covering each row, the data cells among them, and
    // the header boundaries a header cell's span crosses. One pass over the cells, not one per row.
    let mut covering = vec![0i64; rows + 1];
    let mut data = vec![0i64; rows + 1];
    let mut crossed = vec![0i64; rows + 2];
    for cell in &grid.cells {
        let start = cell.row as usize;
        if start >= rows {
            continue;
        }
        let end = start.saturating_add(cell.row_span as usize);
        covering[start] += 1;
        covering[end.min(rows)] -= 1;
        if cell.is_header {
            if start + 1 < end {
                crossed[start + 1] += 1;
                crossed[end.min(rows + 1)] -= 1;
            }
        } else {
            data[start] += 1;
            data[end.min(rows)] -= 1;
        }
    }
    let mut header_rows = 0;
    let (mut covered, mut data_cells) = (0i64, 0i64);
    for row in 0..rows {
        covered += covering[row];
        data_cells += data[row];
        if covered == 0 || data_cells != 0 {
            break;
        }
        header_rows = row + 1;
    }
    let mut crossing = vec![false; rows + 1];
    let mut running = 0i64;
    for (boundary, flag) in crossing.iter_mut().enumerate() {
        running += crossed[boundary];
        *flag = running > 0;
    }
    while header_rows > 0 && crossing[header_rows] {
        header_rows -= 1;
    }
    header_rows as u32
}

/// The retained-grid context a run of HTML table rows is written from.
struct GridHtmlRows<'a, 'o> {
    anchors: &'a ahash::AHashMap<(u32, u32), &'a crate::types::GridCell>,
    occupied: &'a [Vec<bool>],
    annotations: &'a ahash::AHashMap<(usize, usize), Vec<TextAnnotation>>,
    options: &'a comrak::Options<'o>,
    line_breaks: bool,
}

impl GridHtmlRows<'_, '_> {
    fn append<'a>(&self, arena: &'a comrak::Arena<'a>, html: &mut String, rows: std::ops::Range<u32>) {
        for row in rows {
            html.push_str("<tr>");
            for (col, covered) in self.occupied[row as usize].iter().enumerate() {
                if let Some(cell) = self.anchors.get(&(row, col as u32)) {
                    let inline = self
                        .annotations
                        .get(&(row as usize, col))
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    append_grid_html_cell(arena, cell, inline, self.options, self.line_breaks, html);
                } else if !covered {
                    html.push_str("<td></td>");
                }
            }
            html.push_str("</tr>\n");
        }
    }
}

fn append_grid_html_cell<'a>(
    arena: &'a comrak::Arena<'a>,
    cell: &crate::types::GridCell,
    annotations: &[TextAnnotation],
    options: &comrak::Options<'_>,
    line_breaks: bool,
    html: &mut String,
) {
    use std::fmt::Write as _;

    let tag = if cell.is_header { "th" } else { "td" };
    write!(html, "<{tag}").expect("String writes are infallible");
    if cell.row_span > 1 {
        write!(html, " rowspan=\"{}\"", cell.row_span).expect("String writes are infallible");
    }
    if cell.col_span > 1 {
        write!(html, " colspan=\"{}\"", cell.col_span).expect("String writes are infallible");
    }
    html.push('>');
    let inline_parent = mk(arena, NodeValue::Paragraph);
    if line_breaks || cell.content.contains('\n') {
        build_inlines_with_breaks(arena, inline_parent, &cell.content, annotations, false, || {
            NodeValue::LineBreak
        });
    } else {
        build_inlines(arena, inline_parent, &cell.content, annotations);
    }
    // The formatter escapes source text and URLs while retaining the existing math/script annotations. ~keep
    for child in inline_parent.children() {
        comrak::format_html(child, options, html).expect("String HTML formatting is infallible");
    }
    write!(html, "</{tag}>").expect("String writes are infallible");
}

/// Bullet glyphs that OCR/plain-text extraction commonly reads as unordered
/// list markers.
const BULLET_MARKER_CHARS: &[char] = &['-', '*', '•', '‣', '◦'];

/// Byte length of a leading list marker in `text` — a bullet glyph, or a
/// digit run followed by `.`/`)` — when followed by at least one space.
///
/// A `ListItem` element is expected to carry only its label in
/// [`InternalElement::text`]; the marker itself (`1.`, `-`, …) is emitted by
/// the comrak list/item writer. A source that leaves its own marker in the
/// label text (OCR reads the marker as part of the line) would otherwise
/// produce a doubled marker such as `1. 1. Label`, so callers stripping list
/// content use this to detect and remove it first. Returns 0 when no such
/// marker is present, leaving genuine content untouched.
///
/// A numeral counts as a marker only on an `ordered` item. A bullet item gets
/// "-" from the writer, so a leading number there is content, such as the day
/// in "14. März".
fn redundant_list_marker_len(text: &str, ordered: bool) -> usize {
    let mut chars = text.chars();
    if let Some(first) = chars.next()
        && BULLET_MARKER_CHARS.contains(&first)
    {
        let bullet_len = first.len_utf8();
        let rest = &text[bullet_len..];
        let space_len = rest.len() - rest.trim_start_matches(' ').len();
        return if space_len > 0 { bullet_len + space_len } else { 0 };
    }

    if !ordered {
        return 0;
    }

    let digits_len = text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
    if digits_len == 0 {
        return 0;
    }
    let after_digits = &text[digits_len..];
    let Some(delimiter) = after_digits.chars().next().filter(|&c| c == '.' || c == ')') else {
        return 0;
    };
    let after_delimiter = &after_digits[delimiter.len_utf8()..];
    let space_len = after_delimiter.len() - after_delimiter.trim_start_matches(' ').len();
    if space_len == 0 {
        return 0;
    }
    digits_len + delimiter.len_utf8() + space_len
}

/// Strip a redundant leading list marker (see [`redundant_list_marker_len`])
/// from `text`, shifting `annotations` to match.
///
/// Returns the possibly-shortened text together with adjusted annotations.
/// Annotations that fall entirely within the stripped marker are dropped;
/// annotations that overlap it are clipped to start at the new text origin.
/// Allocates only when a marker is actually found, so the common case (no
/// embedded marker) is zero-cost.
fn strip_redundant_list_marker<'a>(
    text: &'a str,
    annotations: &'a [TextAnnotation],
    ordered: bool,
) -> (&'a str, Cow<'a, [TextAnnotation]>) {
    let marker_len = redundant_list_marker_len(text, ordered);
    if marker_len == 0 {
        return (text, Cow::Borrowed(annotations));
    }

    let offset = marker_len as u32;
    let adjusted: Vec<TextAnnotation> = annotations
        .iter()
        .filter(|ann| ann.end > offset)
        .map(|ann| TextAnnotation {
            start: ann.start.saturating_sub(offset),
            end: ann.end - offset,
            kind: ann.kind.clone(),
        })
        .collect();
    (&text[marker_len..], Cow::Owned(adjusted))
}

/// An entry on the container stack, tracking what comrak node to append
/// children into.
struct ContainerEntry<'a> {
    node: &'a AstNode<'a>,
    kind: ContainerKind,
    empty_list_cursor: bool,
}

#[derive(Clone, Copy)]
enum ContainerKind {
    List,
    BlockQuote,
    Group,
    Admonition,
}

/// Build a comrak AST from an `InternalDocument`.
///
/// The returned node is a `Document` root whose children mirror the document
/// body content.  Footnotes are appended after body elements.  Non-body
/// elements (headers, footers) are excluded.
pub(crate) fn build_comrak_ast<'a>(doc: &InternalDocument, arena: &'a comrak::Arena<'a>) -> &'a AstNode<'a> {
    let root = build_comrak_ast_with_table_mode(doc, arena, TableRenderMode::Markdown, false);
    trim_inline_ends(root);
    root
}

/// HTML output shows a tag kept from the source as text, as it shows a kept block: only the
/// `<br>` that the renderer writes itself is markup.
fn escape_kept_tags<'a>(root: &'a AstNode<'a>) {
    for node in root.descendants() {
        let mut data = node.data.borrow_mut();
        if let NodeValue::HtmlInline(html) = &mut data.value
            && html != "<br>"
        {
            // HTML has no table syntax for the `|` to end, so it is shown as written. ~keep
            let text = std::mem::take(html).replace("&#124;", "|");
            data.value = NodeValue::Text(text.into());
        }
    }
}

/// [`build_comrak_ast`] for output that is only written: a large top-level table is not built as
/// nodes but written in row chunks (see [`streamed_table_markdown`]) and held as one raw node.
pub(crate) fn build_comrak_ast_streaming<'a>(doc: &InternalDocument, arena: &'a comrak::Arena<'a>) -> &'a AstNode<'a> {
    let root = build_comrak_ast_with_table_mode(doc, arena, TableRenderMode::Markdown, true);
    trim_inline_ends(root);
    root
}

/// Build HTML tables without the header rows required by GFM syntax.
pub(crate) fn build_html_comrak_ast<'a>(doc: &InternalDocument, arena: &'a comrak::Arena<'a>) -> &'a AstNode<'a> {
    let root = build_comrak_ast_with_table_mode(doc, arena, TableRenderMode::Html, false);
    trim_inline_ends(root);
    escape_kept_tags(root);
    root
}

fn build_comrak_ast_with_table_mode<'a>(
    doc: &InternalDocument,
    arena: &'a comrak::Arena<'a>,
    table_mode: TableRenderMode,
    stream_tables: bool,
) -> &'a AstNode<'a> {
    let root = mk(arena, NodeValue::Document);
    // The watermark pass spends one document-wide byte budget on text nodes, and a streamed table
    // has none, so it would leave budget for a stamp the node path never reaches. Where any text
    // could be a stamp, tables are built as nodes and spend it as before.
    let stream_tables = stream_tables && (doc.include_watermarks || !document_mentions_arxiv(doc));
    // Reference links are numbered across the whole document, so no table is written on its own.
    let stream_tables = stream_tables && doc.render_settings.link_style == RenderLinkStyle::Inline;
    // The paragraph holding the last streamed table: a footnote reference after it opens its own
    // paragraph, as it does after a table node, instead of joining the final table row.
    let mut streamed_table_paragraph: Option<&'a AstNode<'a>> = None;
    let footnotes = FootnoteCollector::new(doc);
    let mut state = RenderState::default();
    let consolidated = consolidate_paragraphs(&doc.elements);
    MERGED_PARAGRAPHS.with(|merged| merged.set(false));
    let paragraph_items = if table_mode == TableRenderMode::Markdown {
        source_lists::paragraph_items(&doc.elements)
    } else {
        HashSet::new()
    };

    tracing::debug!(
        total_elements = doc.elements.len(),
        consolidated_elements = consolidated.len(),
        tables = doc.tables.len(),
        images = doc.images.len(),
        "building comrak AST"
    );

    let mut container_stack: Vec<ContainerEntry<'a>> = Vec::new();
    // The code block holding the last escaped raw blocks, which a directly following one joins.
    let mut escaped_raw_run: Option<&'a AstNode<'a>> = None;
    // Counted apart so that no element has to walk a deeply nested stack. ~keep
    let mut open_admonitions = 0usize;

    /// Return the current parent node (top of container stack, or root).
    fn current_parent<'b, 'a>(root: &'b &'a AstNode<'a>, stack: &'b [ContainerEntry<'a>]) -> &'a AstNode<'a> {
        stack.last().map(|e| e.node).unwrap_or(*root)
    }

    // The bullet list closed last and whether only page breaks have followed it: a list the
    // pages split is one list, and a second sibling would make the writer emit a
    // `<!-- end list -->` comment between the halves. Only PDF assembly closes its lists at
    // every page end; elsewhere two lists around a page break are two authored lists.
    let mut paged_list: Option<(&'a AstNode<'a>, bool)> = None;
    let lists_close_at_page_ends = doc.source_format == "pdf";
    // For each open group, `Some(last child of its container when it opened)` when it is a
    // record, and where the last record that appended a node closed: its parent and that
    // parent's last child then. A record opening right there follows it directly and is set
    // apart by a thematic break; an empty record sets nothing apart.
    let mut open_records: Vec<Option<Option<&'a AstNode<'a>>>> = Vec::new();
    let mut closed_record: Option<(&'a AstNode<'a>, &'a AstNode<'a>)> = None;

    for consolidated_elem in &consolidated {
        let orig_idx = consolidated_elem.original_index();
        set_current_element(orig_idx);
        if orig_idx.is_none() {
            MERGED_PARAGRAPHS.with(|merged| merged.set(true));
        }
        let view = consolidated_elem.resolve(&doc.elements);

        // An admonition's blocks end at the first element that is not part of its body. A merged
        // paragraph is never part of one.
        let admonition_depth = match &view {
            ElementView::Ref(elem) if is_body_element(elem) => Some(elem.admonition_depth()),
            ElementView::Ref(_) => None,
            ElementView::Merged { .. } => Some(0),
        };
        if let Some(depth) = admonition_depth {
            for _ in depth..open_admonitions {
                pop_container(&mut container_stack, ContainerKind::Admonition);
            }
            open_admonitions = open_admonitions.min(depth);
        }

        let (elem_kind, elem_text, elem_annotations, elem_depth, _elem_anchor, elem_attributes, render_image_ocr) =
            match &view {
                ElementView::Ref(elem) => {
                    if !is_body_element(elem) {
                        continue;
                    }
                    if is_container_end(elem) {
                        handle_container_end(&elem.kind, &mut state);
                        paged_list = None;
                        match elem.kind {
                            ElementKind::ListEnd => {
                                paged_list = container_stack
                                    .iter()
                                    .rev()
                                    .find(|entry| matches!(entry.kind, ContainerKind::List))
                                    .filter(|_| lists_close_at_page_ends)
                                    .map(|entry| (entry.node, false));
                                pop_container(&mut container_stack, ContainerKind::List);
                            }
                            ElementKind::QuoteEnd => pop_container(&mut container_stack, ContainerKind::BlockQuote),
                            ElementKind::GroupEnd => {
                                pop_container(&mut container_stack, ContainerKind::Group);
                                closed_record = None;
                                if let Some(Some(last_at_open)) = open_records.pop() {
                                    let parent = current_parent(&root, &container_stack);
                                    closed_record = parent
                                        .last_child()
                                        .filter(|last| !last_at_open.is_some_and(|open| std::ptr::eq(open, *last)))
                                        .map(|last| (parent, last));
                                }
                            }
                            _ => {}
                        }
                        continue;
                    }
                    state.pop_to_depth(elem.depth);
                    (
                        elem.kind,
                        elem.text.as_str(),
                        elem.annotations.as_slice(),
                        elem.depth,
                        elem.anchor.as_deref(),
                        elem.attributes.as_ref(),
                        elem.should_render_image_ocr(),
                    )
                }
                ElementView::Merged { text, annotations, .. } => {
                    (ElementKind::Paragraph, *text, *annotations, 0u16, None, None, true)
                }
            };

        let in_sentence =
            elem_attributes.is_some_and(|attributes| attributes.contains_key(MARKDOWN_IMAGE_IN_SENTENCE_ATTRIBUTE));
        // A picture in its sentence still has its OCR text written here. ~keep
        if in_sentence && orig_idx.is_none_or(|index| image_ocr_content(doc, &doc.elements[index]).is_none()) {
            continue;
        }
        let in_place = marked_sentence(elem_text, elem_annotations, elem_attributes);
        let (elem_text, elem_annotations) = match &in_place {
            Some((inline, annotations)) => (inline.text.as_str(), annotations.as_slice()),
            None => (elem_text, elem_annotations),
        };
        let images = in_place.as_ref().map_or(&[][..], |(inline, _)| &inline.images);

        match elem_kind {
            ElementKind::PageBreak => {
                if let Some((_, crossed_page_break)) = &mut paged_list {
                    *crossed_page_break = true;
                }
            }
            ElementKind::ListStart { ordered: false } => {}
            _ => paged_list = None,
        }

        let parent = current_parent(&root, &container_stack);

        let parent = if matches!(parent.data.borrow().value, NodeValue::List(..))
            && !matches!(elem_kind, ElementKind::ListItem { .. } | ElementKind::ListEnd)
        {
            let last_item = parent
                .children()
                .filter(|c| matches!(c.data.borrow().value, NodeValue::Item(..) | NodeValue::TaskItem(..)))
                .last();
            match last_item {
                Some(item) => {
                    // An item without text holds only the blocks under it, the first of which
                    // then stands beside the marker. ~keep
                    if let Some(first) = item.first_child()
                        && matches!(first.data.borrow().value, NodeValue::Paragraph)
                        && first.first_child().is_none()
                    {
                        first.detach();
                    }
                    item
                }
                None => {
                    let list_meta = match parent.data.borrow().value {
                        NodeValue::List(ref m) => m.clone(),
                        // The outer `matches!(parent.data.borrow().value, NodeValue::List(..))`
                        // check above already confirmed `parent` holds `NodeValue::List`, and
                        // `parent` is not reassigned and its `data` is never mutated between
                        // that check and this match, so this arm cannot be reached. ~keep
                        _ => unreachable!("parent was already confirmed to be NodeValue::List above"),
                    };
                    let implicit_item = mk(arena, NodeValue::Item(list_meta));
                    parent.append(implicit_item);
                    implicit_item
                }
            }
        } else {
            parent
        };

        match elem_kind {
            ElementKind::Title => {
                let heading = mk(arena, NodeValue::Heading(NodeHeading::new(1)));
                build_inlines(arena, heading, elem_text, elem_annotations);
                parent.append(heading);
            }

            ElementKind::Heading { level } => {
                let heading = mk(
                    arena,
                    NodeValue::Heading(NodeHeading::new(level.clamp(MIN_HEADING_LEVEL, MAX_HEADING_LEVEL))),
                );
                if let Some(label) =
                    list_item_source_label_from_attributes(elem_attributes).filter(|label| !label.is_empty())
                {
                    append_label(arena, heading, label);
                }
                if doc.source_format == "pptx" && elem_text.contains('\n') {
                    // Inline breaks preserve one Markdown heading node.
                    build_inlines_with_breaks(arena, heading, elem_text, elem_annotations, true, || {
                        NodeValue::HtmlInline("<br>".into())
                    });
                } else {
                    build_inlines(arena, heading, elem_text, elem_annotations);
                }
                place_inline_images(arena, heading, images);
                let attributes = crate::rendering::common::heading_attribute_text(&doc.source_format, elem_attributes);
                if !attributes.is_empty() {
                    append_text(arena, heading, &attributes);
                }
                parent.append(heading);
            }

            ElementKind::Paragraph => {
                if orig_idx.is_some_and(|index| doc.elements[index].is_thematic_break()) {
                    parent.append(mk(arena, NodeValue::ThematicBreak(Default::default())));
                    continue;
                }
                if elem_text.is_empty() && elem_annotations.is_empty() {
                    tracing::trace!(index = orig_idx, "skipping empty paragraph");
                    continue;
                }
                if let Some(lines) =
                    crate::rendering::common::marked_row_lines(elem_text, elem_annotations, elem_attributes)
                {
                    for line in lines {
                        let para = mk(arena, NodeValue::Paragraph);
                        build_inlines(arena, para, line, &[]);
                        parent.append(para);
                    }
                    continue;
                }
                // A table's rows must stay on their own lines and a blank line ends a paragraph. Trim after the
                // clean-up: a dropped control character can uncover whitespace that would indent a row out of its
                // table. Each line is still escaped as text. ~keep
                if table_mode == TableRenderMode::Markdown
                    && elem_annotations.is_empty()
                    && elem_attributes.is_some_and(|attrs| attrs.contains_key(MARKDOWN_LINE_BREAKS_ATTRIBUTE))
                {
                    let mut para = None;
                    for line in unix_lines(elem_text).lines() {
                        let text = normalize_text(line).trim().to_owned();
                        if text.is_empty() {
                            para = None;
                            continue;
                        }
                        // Under another line, a line of `=` is read as that line's heading underline. ~keep
                        if text.bytes().all(|byte| byte == b'=') {
                            para = None;
                        }
                        let open = *para.get_or_insert_with(|| mk(arena, NodeValue::Paragraph));
                        if open.first_child().is_some() {
                            open.append(mk(arena, NodeValue::SoftBreak));
                        } else {
                            parent.append(open);
                        }
                        open.append(mk(arena, NodeValue::Text(Cow::Owned(text))));
                    }
                    continue;
                }
                let para = mk(arena, NodeValue::Paragraph);
                if let Some(picture) = placeholder_picture(elem_attributes)
                    && append_placeholder_picture(arena, para, &picture, elem_annotations)
                {
                    parent.append(para);
                    continue;
                }
                if has_hard_line_breaks(elem_attributes) {
                    build_inlines_with_breaks(arena, para, elem_text, elem_annotations, false, || NodeValue::LineBreak);
                } else {
                    build_inlines(arena, para, elem_text, elem_annotations);
                }
                place_inline_images(arena, para, images);
                parent.append(para);
            }

            ElementKind::ListItem { ordered } => {
                let source_label =
                    list_item_source_label_from_attributes(elem_attributes).filter(|label| !label.is_empty());
                let ordinal = source_label.filter(|_| ordered).and_then(source_lists::decimal_ordinal);
                let numbered = ordered && (source_label.is_none() || ordinal.is_some());
                let item_list = configured(NodeList::default(), |list| {
                    list.list_type = if numbered {
                        comrak::nodes::ListType::Ordered
                    } else {
                        comrak::nodes::ListType::Bullet
                    };
                    list.bullet_char = b'-';
                    list.start = ordinal.unwrap_or(1);
                    list.tight = true;
                });
                let (item, item_para, list_parent) = if orig_idx.is_some_and(|index| paragraph_items.contains(&index)) {
                    (None, source_lists::paragraph(arena, parent, &mut container_stack), None)
                } else {
                    let (list_parent, item_list) =
                        source_lists::item_parent(arena, parent, &mut container_stack, item_list, ordinal);
                    (
                        Some(mk(arena, NodeValue::Item(item_list))),
                        mk(arena, NodeValue::Paragraph),
                        Some(list_parent),
                    )
                };
                if let Some(checked) = task_state_from_attributes(elem_attributes) {
                    // HTML has a checkbox of its own, in the form comrak writes for a task item. ~keep
                    let checkbox = match (table_mode, checked) {
                        (TableRenderMode::Markdown, true) => "[x] ",
                        (TableRenderMode::Markdown, false) => "[ ] ",
                        (TableRenderMode::Html, true) => "<input type=\"checkbox\" checked=\"\" disabled=\"\" /> ",
                        (TableRenderMode::Html, false) => "<input type=\"checkbox\" disabled=\"\" /> ",
                    };
                    item_para.append(mk(arena, NodeValue::Raw(checkbox.to_string())));
                }
                if let Some(label) = source_label.filter(|_| ordinal.is_none()) {
                    item_para.append(mk_text(arena, &format!("{label} ")));
                }
                let (item_text, item_annotations) = strip_redundant_list_marker(elem_text, elem_annotations, ordered);
                if has_hard_line_breaks(elem_attributes) {
                    build_inlines_with_breaks(arena, item_para, item_text, item_annotations.as_ref(), false, || {
                        NodeValue::LineBreak
                    });
                } else {
                    build_inlines(arena, item_para, item_text, item_annotations.as_ref());
                }
                place_inline_images(arena, item_para, images);
                if let (Some(item), Some(list_parent)) = (item, list_parent) {
                    item.append(item_para);
                    list_parent.append(item);
                }
            }

            ElementKind::Code => {
                let lang = elem_attributes
                    .and_then(|attrs| attrs.get("language").map(|s| s.as_str()))
                    .filter(|language| !language.is_empty())
                    .unwrap_or(&doc.render_settings.code_language);
                let code_block = mk(
                    arena,
                    NodeValue::CodeBlock(Box::new(NodeCodeBlock::fenced(lang, elem_text))),
                );
                parent.append(code_block);
            }

            ElementKind::Formula => {
                let math = mk(arena, NodeValue::Math(NodeMath::new(elem_text, true)));
                let para = mk(arena, NodeValue::Paragraph);
                para.append(math);
                parent.append(para);
            }

            ElementKind::Table { table_index } => {
                if let Some(table) = doc.tables.get(table_index as usize) {
                    if doc.table_anchors
                        && let Some(table_id) = table.table_id.as_deref()
                    {
                        let anchor = mk(arena, NodeValue::Paragraph);
                        anchor.append(mk_text(arena, &format!("[TABLE:{table_id}]")));
                        parent.append(anchor);
                    }
                    if table_mode == TableRenderMode::Html
                        && let Some(table_node) = build_retained_grid_html(arena, table, elem_attributes)
                    {
                        parent.append(table_node);
                        continue;
                    }
                    // A retained grid records the source's per-cell role, so where it exists and
                    // still describes this table it decides the header row; `columns` is only the
                    // dense projection of the same fact, and a producer may fill it without marking
                    // any header role. A DOCX grid is retained for its merges: the source declares no
                    // table headerless, so its first row stays the Markdown header. ~keep
                    let retained_header_row = (table_mode == TableRenderMode::Markdown && doc.source_format != "docx")
                        .then(|| crate::types::document_structure::decode_retained_grid(elem_attributes))
                        .flatten()
                        .filter(|grid| {
                            crate::types::tables::validated_table_grid_occupancy(table, grid).is_some()
                                && grid.cells.iter().any(|cell| cell.row == 0)
                        })
                        .map(|grid| grid.cells.iter().any(|cell| cell.row == 0 && cell.is_header));
                    // GFM needs a header row, so a table whose source proved there is none gets an
                    // empty synthetic one. Promoting the first data row instead would claim a header
                    // the source does not have.
                    let has_header = match retained_header_row {
                        Some(header) => header,
                        None => table.has_header_row() || (table_mode == TableRenderMode::Markdown && table.has_header),
                    };
                    if stream_tables
                        && table_mode == TableRenderMode::Markdown
                        && table.cell_annotations.is_empty()
                        && matches!(parent.data.borrow().value, NodeValue::Document)
                        && let Some(written) = streamed_table_markdown(doc, &table.cells, has_header, elem_attributes)
                    {
                        let para = mk(arena, NodeValue::Paragraph);
                        para.append(mk(arena, NodeValue::Raw(written)));
                        parent.append(para);
                        streamed_table_paragraph = Some(para);
                        continue;
                    }
                    match build_table(
                        arena,
                        &TableInput {
                            cells: &table.cells,
                            cell_annotations: &table.cell_annotations,
                            has_header,
                            attributes: elem_attributes,
                            mode: table_mode,
                            columns: None,
                            br_in_tables: table_mode == TableRenderMode::Markdown && doc.render_settings.br_in_tables,
                        },
                    ) {
                        Some(table_node) => {
                            tracing::trace!(table_index, rows = table.cells.len(), "rendering table");
                            parent.append(table_node);
                        }
                        None => {
                            let fallback = crate::table_to_markdown(table);
                            if !fallback.trim().is_empty() {
                                let para = mk(arena, NodeValue::Paragraph);
                                para.append(mk_text(arena, &fallback));
                                parent.append(para);
                            }
                        }
                    }
                }
            }

            ElementKind::Image { image_index } => {
                let image = doc.images.get(image_index as usize);
                // A picture that could not be read keeps the words of its element. ~keep
                let desc = match image {
                    Some(img) => img.description.as_deref().unwrap_or(""),
                    None => elem_text,
                };
                let url = match image {
                    None => {
                        if desc.is_empty() {
                            continue;
                        }
                        String::new()
                    }
                    Some(img) => {
                        if !img.data.is_empty() {
                            format!("image_{}.{}", image_index, img.format)
                        } else if let Some(path) = img.source_path.as_deref().and_then(safe_image_url) {
                            path.to_owned()
                        } else {
                            format!("image_{}.bin", image_index)
                        }
                    }
                };

                let has_ocr = render_image_ocr
                    && image
                        .and_then(|img| img.ocr_result.as_ref())
                        .is_some_and(|result| !result.content.is_empty());

                if doc.ocr_text_only && has_ocr {
                    let ocr_result = image.and_then(|img| img.ocr_result.as_ref()).unwrap();
                    append_image_ocr(arena, parent, &ocr_result.content, elem_attributes);
                } else {
                    if !in_sentence {
                        let para = mk(arena, NodeValue::Paragraph);
                        let title = orig_idx
                            .and_then(|index| doc.elements[index].image_title())
                            .unwrap_or("");
                        let img_node = mk(arena, NodeValue::Image(Box::new(NodeLink::new(url, title))));
                        img_node.append(mk_text(arena, desc));
                        para.append(img_node);
                        parent.append(para);
                    }

                    if render_image_ocr
                        && doc.append_ocr_text
                        && let Some(ocr_result) = image.and_then(|img| img.ocr_result.as_ref())
                        && !ocr_result.content.is_empty()
                    {
                        append_image_ocr(arena, parent, &ocr_result.content, elem_attributes);
                    }
                }
            }

            ElementKind::FootnoteRef => {
                if let Some(n) = orig_idx.and_then(|idx| footnotes.ref_number(idx as u32)) {
                    let label = n.to_string();
                    let fnref = mk(
                        arena,
                        NodeValue::FootnoteReference(Box::new(configured(
                            NodeFootnoteReference::new(label.clone()),
                            |reference| {
                                reference.ref_num = n;
                                reference.ix = n;
                            },
                        ))),
                    );
                    // A reference follows the block that cites it, so it joins that block when
                    // the block holds inline text.
                    let inline_parent = if let Some(last) = parent.last_child() {
                        if matches!(last.data.borrow().value, NodeValue::Paragraph | NodeValue::Heading(_))
                            && !streamed_table_paragraph.is_some_and(|table| std::ptr::eq(table, last))
                        {
                            last
                        } else {
                            let p = mk(arena, NodeValue::Paragraph);
                            parent.append(p);
                            p
                        }
                    } else {
                        let p = mk(arena, NodeValue::Paragraph);
                        parent.append(p);
                        p
                    };
                    inline_parent.append(fnref);
                }
            }

            ElementKind::FootnoteDefinition => {}

            ElementKind::CommentRef => {}

            ElementKind::CommentDefinition => {}

            ElementKind::Citation => {}

            ElementKind::PageBreak => {}

            ElementKind::Slide { .. } => {
                parent.append(mk(arena, NodeValue::ThematicBreak(Default::default())));
                if !elem_text.is_empty() {
                    let heading = mk(arena, NodeValue::Heading(NodeHeading::new(2)));
                    build_inlines(arena, heading, elem_text, elem_annotations);
                    parent.append(heading);
                }
            }

            ElementKind::DefinitionTerm => {
                let dt = mk(arena, NodeValue::Paragraph);
                build_inlines(arena, dt, elem_text, elem_annotations);
                parent.append(dt);
            }

            ElementKind::DefinitionDescription => {
                let dd = mk(arena, NodeValue::Paragraph);
                let prefix = format!(": {}", elem_text);
                let shifted: Vec<TextAnnotation> = elem_annotations
                    .iter()
                    .map(|annotation| TextAnnotation {
                        start: annotation.start.saturating_add(2),
                        end: annotation.end.saturating_add(2),
                        kind: annotation.kind.clone(),
                    })
                    .collect();
                build_inlines(arena, dd, &prefix, &shifted);
                parent.append(dd);
            }

            ElementKind::Admonition => {
                let kind_str = elem_attributes
                    .and_then(|attrs| attrs.get("kind").map(|s| s.as_str()))
                    .unwrap_or("note");
                let title = elem_attributes.and_then(|attrs| attrs.get("title").map(|s| s.as_str()));

                let alert_type = admonition_alert_type(kind_str);
                // Without a body the element text is the label, which the HTML title already shows. ~keep
                let repeats_title = table_mode == TableRenderMode::Html
                    && title == Some(elem_text)
                    && !elem_attributes.is_some_and(|attrs| attrs.contains_key(ADMONITION_BODY_ATTRIBUTE));
                let body = if repeats_title { "" } else { elem_text };
                let holds_blocks = elem_attributes.is_some_and(|attrs| attrs.contains_key(ADMONITION_BLOCKS_ATTRIBUTE));

                if let Some(at) = alert_type {
                    let alert = mk(
                        arena,
                        NodeValue::Alert(Box::new(NodeAlert::new(at, title.map(|s| s.to_string())))),
                    );
                    if !body.is_empty() {
                        let para = mk(arena, NodeValue::Paragraph);
                        build_inlines(arena, para, body, elem_annotations);
                        alert.append(para);
                    }
                    parent.append(alert);
                    if holds_blocks {
                        open_admonitions += 1;
                        container_stack.push(ContainerEntry {
                            node: alert,
                            kind: ContainerKind::Admonition,
                            empty_list_cursor: false,
                        });
                    }
                } else {
                    let bq = mk(arena, NodeValue::BlockQuote);
                    let title_display = title.unwrap_or(kind_str);
                    let title_para = mk(arena, NodeValue::Paragraph);
                    let strong = mk(arena, NodeValue::Strong(Default::default()));
                    strong.append(mk_text(arena, title_display));
                    title_para.append(strong);
                    bq.append(title_para);

                    if !body.is_empty() {
                        let body_para = mk(arena, NodeValue::Paragraph);
                        build_inlines(arena, body_para, body, elem_annotations);
                        bq.append(body_para);
                    }
                    parent.append(bq);
                    if holds_blocks {
                        open_admonitions += 1;
                        container_stack.push(ContainerEntry {
                            node: bq,
                            kind: ContainerKind::Admonition,
                            empty_list_cursor: false,
                        });
                    }
                }
            }

            ElementKind::RawBlock => {
                // A raw block is written as it is. Consecutive ones form one run, one per line
                // (pulldown-cmark reports an HTML block line by line), and a blank line ends the
                // run, so the next block starts a line of its own instead of being glued onto
                // the raw text (`</div># Heading`). ~keep
                let verbatim = table_mode == TableRenderMode::Markdown
                    || elem_attributes.is_some_and(|attributes| attributes.contains_key(VERBATIM_HTML_ATTRIBUTE));
                if !verbatim {
                    let run =
                        escaped_raw_run.filter(|run| parent.last_child().is_some_and(|last| std::ptr::eq(last, *run)));
                    if let Some(run) = run {
                        if let NodeValue::CodeBlock(block) = &mut run.data.borrow_mut().value {
                            block.literal.push_str(elem_text);
                            block.literal.push('\n');
                        }
                    } else {
                        let code_block = mk(
                            arena,
                            NodeValue::CodeBlock(Box::new(NodeCodeBlock::fenced("", format!("{elem_text}\n")))),
                        );
                        parent.append(code_block);
                        escaped_raw_run = Some(code_block);
                    }
                    continue;
                }
                const SEPARATOR: &str = "\n\n";
                let merged = parent.last_child().is_some_and(|last| {
                    if let NodeValue::Raw(previous) = &mut last.data.borrow_mut().value {
                        // Remove only our separator; trailing newlines in the source are content. ~keep
                        previous.truncate(previous.len() - SEPARATOR.len());
                        if !previous.ends_with('\n') {
                            previous.push('\n');
                        }
                        previous.push_str(elem_text);
                        previous.push_str(SEPARATOR);
                        true
                    } else {
                        false
                    }
                });
                if !merged {
                    parent.append(mk(arena, NodeValue::Raw(format!("{elem_text}{SEPARATOR}"))));
                }
            }

            ElementKind::MetadataBlock => {
                let entries = parse_metadata_entries(elem_text);
                if !entries.is_empty() {
                    for (key, value) in &entries {
                        let para = mk(arena, NodeValue::Paragraph);
                        let strong = mk(arena, NodeValue::Strong(Default::default()));
                        strong.append(mk_text(arena, key));
                        para.append(strong);
                        para.append(mk_text(arena, &format!(": {}", value)));
                        parent.append(para);
                    }
                } else if !elem_text.is_empty() {
                    let para = mk(arena, NodeValue::Paragraph);
                    para.append(mk_text(arena, elem_text));
                    parent.append(para);
                }
            }

            ElementKind::OcrText { .. } => {
                if !elem_text.is_empty() {
                    let para = mk(arena, NodeValue::Paragraph);
                    build_inlines(arena, para, elem_text, elem_annotations);
                    parent.append(para);
                }
            }

            ElementKind::ListStart { ordered } => {
                state.push_container(NestingKind::List { ordered, item_count: 0 }, elem_depth);

                if let Some((list_node, true)) = paged_list.take()
                    && resumes_list_across_page_break(list_node, parent)
                {
                    container_stack.push(ContainerEntry {
                        node: list_node,
                        kind: ContainerKind::List,
                        empty_list_cursor: false,
                    });
                    continue;
                }

                let list_meta = configured(NodeList::default(), |list| {
                    list.list_type = if ordered {
                        comrak::nodes::ListType::Ordered
                    } else {
                        comrak::nodes::ListType::Bullet
                    };
                    list.bullet_char = b'-';
                    list.start = 1;
                    list.tight = true;
                });
                let list_node = mk(arena, NodeValue::List(list_meta.clone()));

                let target = if matches!(parent.data.borrow().value, NodeValue::List(..)) {
                    let last_item = parent
                        .children()
                        .filter(|c| matches!(c.data.borrow().value, NodeValue::Item(..) | NodeValue::TaskItem(..)))
                        .last();
                    match last_item {
                        Some(item) => item,
                        None => {
                            let item = mk(arena, NodeValue::Item(list_meta));
                            parent.append(item);
                            item
                        }
                    }
                } else {
                    parent
                };
                target.append(list_node);

                container_stack.push(ContainerEntry {
                    node: list_node,
                    kind: ContainerKind::List,
                    empty_list_cursor: false,
                });
            }

            ElementKind::ListEnd => {}

            ElementKind::QuoteStart => {
                state.push_container(NestingKind::BlockQuote, elem_depth);
                let bq = mk(arena, NodeValue::BlockQuote);
                parent.append(bq);
                container_stack.push(ContainerEntry {
                    node: bq,
                    kind: ContainerKind::BlockQuote,
                    empty_list_cursor: false,
                });
            }

            ElementKind::QuoteEnd => {}

            ElementKind::GroupStart => {
                let is_record = is_record_group(elem_attributes);
                let container = current_parent(&root, &container_stack);
                let follows_record = closed_record.is_some_and(|(closed_parent, closed_last)| {
                    std::ptr::eq(closed_parent, container)
                        && container
                            .last_child()
                            .is_some_and(|last| std::ptr::eq(last, closed_last))
                });
                if is_record && follows_record {
                    parent.append(mk(arena, NodeValue::ThematicBreak(Default::default())));
                }
                open_records.push(is_record.then(|| container.last_child()));
                state.push_container(NestingKind::Group, elem_depth);
                container_stack.push(ContainerEntry {
                    node: parent,
                    kind: ContainerKind::Group,
                    empty_list_cursor: false,
                });
            }

            ElementKind::GroupEnd => {}
        }
    }

    set_current_element(None);
    let defs = footnotes.definitions();
    for entry in defs {
        set_current_element(entry.element_index);
        let label = entry.number.to_string();
        let fndef = mk(arena, NodeValue::FootnoteDefinition(footnote_definition(label)));
        let para = mk(arena, NodeValue::Paragraph);
        build_inlines(arena, para, &entry.text, &entry.annotations);
        fndef.append(para);
        root.append(fndef);
    }

    for (index, elem) in doc.elements.iter().enumerate() {
        if elem.kind == ElementKind::Citation {
            set_current_element(Some(index));
            let key = elem.anchor.as_deref().unwrap_or("?");
            let fndef = mk(arena, NodeValue::FootnoteDefinition(footnote_definition(key)));
            let para = mk(arena, NodeValue::Paragraph);
            if elem.annotations.is_empty() {
                para.append(mk_text(arena, &elem.text));
            } else {
                build_inlines(arena, para, &elem.text, &elem.annotations);
            }
            fndef.append(para);
            root.append(fndef);
        }
    }

    // Comment definitions (#300) aren't tracked by `FootnoteCollector`, so surface
    // them the same way `Citation` is above — keyed by anchor — instead of
    // silently dropping the comment body now that it has its own `ElementKind`.
    for (index, elem) in doc.elements.iter().enumerate() {
        if elem.kind == ElementKind::CommentDefinition {
            set_current_element(Some(index));
            let key = elem.anchor.as_deref().unwrap_or("?");
            let fndef = mk(arena, NodeValue::FootnoteDefinition(footnote_definition(key)));
            let para = mk(arena, NodeValue::Paragraph);
            build_inlines(arena, para, &elem.text, &elem.annotations);
            fndef.append(para);
            root.append(fndef);
        }
    }
    set_current_element(None);

    #[cfg(debug_assertions)]
    if let Err(e) = root.validate() {
        tracing::warn!(?e, "comrak AST validation failed — output may be malformed");
    }

    root
}

/// Whether a bullet list opening after a page break continues `list_node`: that list is still
/// the last block of the same parent, so nothing but the page break separates the two.
fn resumes_list_across_page_break<'a>(list_node: &'a AstNode<'a>, parent: &'a AstNode<'a>) -> bool {
    list_node
        .parent()
        .is_some_and(|list_parent| std::ptr::eq(list_parent, parent))
        && parent.last_child().is_some_and(|last| std::ptr::eq(last, list_node))
        && matches!(
            &list_node.data.borrow().value,
            NodeValue::List(list) if list.list_type == comrak::nodes::ListType::Bullet
        )
}

/// Pop the innermost container matching the given kind from the stack.
fn pop_container(stack: &mut Vec<ContainerEntry<'_>>, target: ContainerKind) {
    for i in (0..stack.len()).rev() {
        if matches!(
            (&stack[i].kind, &target),
            (ContainerKind::List, ContainerKind::List)
                | (ContainerKind::BlockQuote, ContainerKind::BlockQuote)
                | (ContainerKind::Group, ContainerKind::Group)
                | (ContainerKind::Admonition, ContainerKind::Admonition)
        ) {
            let entry = stack.remove(i);
            if entry.empty_list_cursor && entry.node.first_child().is_none() {
                entry.node.detach();
            }
            return;
        }
    }
}

/// Insert an invisible marker after the last node of each run of consecutive elements on
/// one page, in rendered document order. Returns the page of each inserted run marker (in
/// marker order), or `None` when the document has a shape whose node boundaries cannot map
/// back to elements without changing output. The caller falls back to per-page rendering.
pub(super) fn insert_page_markers<'a>(
    arena: &'a comrak::Arena<'a>,
    root: &'a AstNode<'a>,
    doc: &InternalDocument,
    page_of_element: &[Option<u32>],
) -> Option<Vec<Option<u32>>> {
    if had_merged_paragraphs()
        || doc.elements.iter().any(|e| matches!(e.kind, ElementKind::RawBlock))
        || document_holds_marker_delimiters(doc)
    {
        return None;
    }
    if doc.elements.len() != page_of_element.len() {
        return None;
    }
    let mut chosen: ahash::AHashMap<usize, &'a AstNode<'a>> = ahash::AHashMap::new();
    for node in root.descendants() {
        let line = node.data().sourcepos.start.line;
        if line == 0 {
            continue;
        }
        let index = line - 1;
        let Some(element) = doc.elements.get(index) else {
            continue;
        };
        let is_target = match &node.data().value {
            NodeValue::Paragraph | NodeValue::Heading(_) | NodeValue::TableCell => true,
            NodeValue::CodeBlock(_) => matches!(element.kind, ElementKind::Code),
            NodeValue::Raw(_) => matches!(element.kind, ElementKind::RawBlock),
            NodeValue::FootnoteReference(_) => matches!(element.kind, ElementKind::FootnoteRef),
            _ => false,
        };
        if is_target {
            chosen.insert(index, node);
        }
    }
    let mut ordered: Vec<(usize, &'a AstNode<'a>)> = Vec::new();
    for node in root.descendants() {
        let line = node.data().sourcepos.start.line;
        if line == 0 {
            continue;
        }
        let index = line - 1;
        if chosen.get(&index).is_some_and(|target| std::ptr::eq(node, *target)) {
            ordered.push((index, node));
        }
    }
    let mut markers: Vec<(usize, &'a AstNode<'a>, Option<u32>)> = Vec::new();
    for position in 0..ordered.len() {
        let (index, node) = ordered[position];
        let page = page_of_element.get(index).copied().flatten();
        let next_page = ordered
            .get(position + 1)
            .map(|&(next, _)| page_of_element.get(next).copied().flatten());
        let ends_run = position + 1 == ordered.len() || next_page != Some(page);
        if !ends_run {
            continue;
        }
        if !marker_target_safe(node, doc, index) {
            return None;
        }
        markers.push((index, node, page));
    }
    let mut runs = Vec::with_capacity(markers.len());
    for (run_id, (_index, node, page)) in markers.into_iter().enumerate() {
        let kind = match &node.data().value {
            NodeValue::TableCell => 'T',
            NodeValue::CodeBlock(_) => 'C',
            // A streamed table ends in its last row's `|`; like a table cell's marker, its token
            // owns the row's line end so the page range equals the node path's.
            NodeValue::Paragraph if is_streamed_table_paragraph(node) => 'S',
            _ => 'N',
        };
        let token = super::paged::marker_token(kind, run_id);
        let marker = mk(arena, NodeValue::Raw(token.clone()));
        match &mut node.data.borrow_mut().value {
            NodeValue::Paragraph | NodeValue::Heading(_) | NodeValue::TableCell => node.append(marker),
            NodeValue::CodeBlock(block) => {
                let at = if block.literal.ends_with('\n') {
                    block.literal.len() - 1
                } else {
                    block.literal.len()
                };
                block.literal.insert_str(at, &token);
            }
            NodeValue::Raw(literal) => {
                let at = literal.len().saturating_sub(2);
                literal.insert_str(at, &token);
            }
            NodeValue::FootnoteReference(_) => node.insert_after(marker),
            _ => return None,
        }
        runs.push(page);
    }
    Some(runs)
}

fn document_holds_marker_delimiters(doc: &InternalDocument) -> bool {
    let holds = |text: &str| super::paged::holds_marker_delimiters(text);
    doc.elements
        .iter()
        .any(|element| holds(&element.text) || element.anchor.as_deref().is_some_and(holds))
        || doc
            .tables
            .iter()
            .any(|table| table.cells.iter().flatten().any(|cell| holds(cell)))
        || doc.images.iter().any(|image| {
            image.description.as_deref().is_some_and(holds) || image.source_path.as_deref().is_some_and(holds)
        })
}

/// A paragraph holding only the written rows of a streamed table.
fn is_streamed_table_paragraph(node: &AstNode<'_>) -> bool {
    let (Some(first), Some(last)) = (node.first_child(), node.last_child()) else {
        return false;
    };
    std::ptr::eq(first, last) && matches!(&first.data().value, NodeValue::Raw(rows) if rows.starts_with('|'))
}

fn marker_target_safe(node: &AstNode<'_>, doc: &InternalDocument, index: usize) -> bool {
    match &node.data().value {
        NodeValue::Paragraph | NodeValue::Heading(_) => {
            let Some(last) = node.last_child() else {
                return false;
            };
            match &last.data().value {
                NodeValue::Text(text) => {
                    let ends_bad = text.is_empty()
                        || text.chars().last().is_some_and(char::is_whitespace)
                        || text == "|"
                        || text.starts_with('|')
                        || super::paged::holds_marker_delimiters(text);
                    !ends_bad && !super::paged::holds_marker_delimiters(&doc.elements[index].text)
                }
                // A streamed table is one Paragraph holding its written rows as a single Raw node; the
                // token follows the last row, which is where a table's final row ends.
                NodeValue::Raw(rows) => {
                    is_streamed_table_paragraph(node)
                        && !rows.is_empty()
                        && !rows.chars().last().is_some_and(char::is_whitespace)
                        && !super::paged::holds_marker_delimiters(rows)
                }
                _ => false,
            }
        }
        NodeValue::TableCell => {
            let Some(last) = node.last_child() else {
                return false;
            };
            match &last.data().value {
                NodeValue::Text(text) => {
                    !text.is_empty()
                        && !text.chars().last().is_some_and(char::is_whitespace)
                        && !text.starts_with('|')
                        && !super::paged::holds_marker_delimiters(text)
                }
                _ => false,
            }
        }
        NodeValue::CodeBlock(_) | NodeValue::FootnoteReference(_) => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::document_structure::{AnnotationKind, ContentLayer, TextAnnotation};
    use crate::types::internal_builder::InternalDocumentBuilder;
    use comrak::{Options, format_commonmark};

    /// An underscore that can open emphasis is written as `&#95;`; one inside a word is literal.
    #[test]
    fn an_underscore_that_can_open_emphasis_is_escaped() {
        let arena = comrak::Arena::new();
        let paragraph = mk(&arena, NodeValue::Paragraph);
        append_text(&arena, paragraph, "uau2--_a,2=P2--P_ and full_join and _x_");
        let mut output = String::new();
        format_commonmark(paragraph, &Options::default(), &mut output).unwrap();
        // comrak escapes a `_` it leaves in a text node (`P\_`); `finish_markdown` unescapes it,
        // while the opening underscore we wrote as a reference stays one.
        assert_eq!(output.trim(), "uau2--&#95;a,2=P2--P\\_ and full\\_join and &#95;x\\_");
    }

    fn annotated(range: std::ops::Range<usize>, kind: AnnotationKind) -> TextAnnotation {
        TextAnnotation {
            start: range.start as u32,
            end: range.end as u32,
            kind,
        }
    }

    fn unrendered_kinds() -> [AnnotationKind; 3] {
        [
            AnnotationKind::Color {
                value: "#ff0000".to_string(),
            },
            AnnotationKind::FontSize {
                value: "12pt".to_string(),
            },
            AnnotationKind::Custom {
                name: "xberg.font".to_string(),
                value: Some("Symbol".to_string()),
            },
        ]
    }

    /// The Markdown and HTML of one paragraph.
    fn written(text: &str, annotations: Vec<TextAnnotation>) -> (String, String) {
        let mut builder = InternalDocumentBuilder::new("pdf");
        builder.push_paragraph(text, annotations, None, None);
        let document = builder.build();
        let markdown = crate::rendering::render_markdown(&document);
        (
            markdown.trim_end().to_string(),
            crate::rendering::render_html(&document),
        )
    }

    /// A colour, font or font size writes no markup, so wherever it starts and ends the text is escaped as it is
    /// without it.
    #[test]
    fn a_boundary_that_writes_no_markup_does_not_change_the_escape_of_an_underscore() {
        assert_eq!(written("YMMi_H", Vec::new()).0, "YMMi_H");
        assert_eq!(written("(_)", Vec::new()).0, "(&#95;)");
        for text in ["(_)", "(5\"_1)", "YMMi_H", "_<suffix>", "a__b _c_ d", "one  two"] {
            let plain = written(text, Vec::new());
            for kind in unrendered_kinds() {
                for start in 0..text.len() {
                    for end in start + 1..=text.len() {
                        let run = annotated(start..end, kind.clone());
                        assert_eq!(
                            written(text, vec![run.clone()]),
                            plain,
                            "{text:?} {kind:?} {start}..{end}"
                        );
                        if end < text.len() {
                            let next = annotated(end..text.len(), kind.clone());
                            assert_eq!(
                                written(text, vec![run, next]),
                                plain,
                                "{text:?} {kind:?} {start}..{end}.."
                            );
                        }
                    }
                }
            }
        }
    }

    /// A bold run writes markup, so the text beside it is still a text of its own.
    #[test]
    fn a_boundary_that_writes_markup_still_starts_a_text() {
        let bold = annotated(0..4, AnnotationKind::Bold);
        assert_eq!(written("YMMi_H", vec![bold.clone()]).0, "**YMMi**&#95;H");
        for kind in unrendered_kinds() {
            let (markdown, _) = written("YMMi_H", vec![bold.clone(), annotated(4..5, kind)]);
            assert_eq!(markdown, "**YMMi**&#95;H");
        }
    }

    /// Math inside a colour run stays math and the formatting beside it in the run stays too. With no math the
    /// formatting that starts inside the run is left out.
    #[test]
    fn a_run_that_writes_no_markup_keeps_its_formatting_only_beside_math() {
        let text = "x_y bold $a$ z";
        for kind in unrendered_kinds() {
            let formatting = vec![
                annotated(4..8, AnnotationKind::Bold),
                annotated(9..12, AnnotationKind::math(false)),
            ];
            assert_eq!(written(text, formatting.clone()).0, "x_y **bold** $a$ z");
            let mut coloured = formatting.clone();
            coloured.push(annotated(1..13, kind.clone()));
            coloured.push(annotated(9..14, AnnotationKind::Italic));
            coloured.push(annotated(2..3, kind.clone()));
            assert_eq!(written(text, coloured), written(text, formatting.clone()), "{kind:?}");

            let mut cut_math = formatting;
            cut_math.push(annotated(1..10, kind.clone()));
            assert_eq!(written(text, cut_math), written(text, Vec::new()), "{kind:?}");

            for bold in [4..8, 4..14] {
                let covered = vec![annotated(0..9, kind.clone()), annotated(bold, AnnotationKind::Bold)];
                assert_eq!(written("x_y bold and z", covered).0, "x_y bold and z", "{kind:?}");
            }
        }
    }

    /// A line of only underscores, alone, after list markers, after a hard line break or once the arXiv stamp
    /// after it is cut, keeps its text instead of reading back as a thematic break; a blank beside words stays literal.
    #[test]
    fn a_line_of_only_underscores_is_not_written_as_a_thematic_break() {
        for (text, hard_line_breaks, expected) in [
            ("___", false, "&#95;&#95;&#95;"),
            (" _ _ _ ", false, "&#95; _ _"),
            ("* ___", false, "* &#95;&#95;&#95;"),
            (
                "* ___ arXiv:2312.13591v2 [hep-ph] 6 Dec 2023",
                false,
                "* &#95;&#95;&#95;",
            ),
            ("Signature\n____", true, "Signature\\\n&#95;&#95;&#95;&#95;"),
            ("Name: ____", false, "Name: ____"),
            ("____ EUR", false, "____ EUR"),
            ("___ 10", false, "___ 10"),
            ("_\u{a0}_\u{a0}_", false, "_\u{a0}_\u{a0}_"),
            // Escaped by `append_text`, where a run can open emphasis; never read as a thematic break.
            ("___-__-____", false, "&#95;&#95;&#95;-&#95;&#95;-____"),
            ("_1_2_3_", false, "&#95;1_2_3_"),
        ] {
            let mut builder = InternalDocumentBuilder::new("pdf");
            let index = builder.push_paragraph(text, vec![], None, None);
            if hard_line_breaks {
                let attributes = [(HARD_LINE_BREAKS_ATTRIBUTE.to_string(), String::new())];
                builder.set_attributes(index, attributes.into_iter().collect());
            }
            let markdown = crate::rendering::render_markdown(&builder.build());
            assert_eq!(markdown.trim_end(), expected, "{text:?}");
        }
        let mut builder = InternalDocumentBuilder::new("pdf");
        builder.push_list(false);
        builder.push_list_item("___", false, vec![], None, None);
        let index = builder.push_list_item("foo\n___", false, vec![], None, None);
        let attributes = [(HARD_LINE_BREAKS_ATTRIBUTE.to_string(), String::new())];
        builder.set_attributes(index, attributes.into_iter().collect());
        builder.end_list();
        assert_eq!(
            crate::rendering::render_markdown(&builder.build()),
            "- &#95;&#95;&#95;\n- foo\\\n  &#95;&#95;&#95;\n"
        );
    }

    /// Helper: build AST from doc and render to CommonMark string.
    fn render(doc: &InternalDocument) -> String {
        let arena = comrak::Arena::new();
        let root = build_comrak_ast(doc, &arena);
        let mut output = String::new();
        // comrak 1.3 writes a footnote reference as escaped text when the footnotes extension is off; production
        // turns it on in `comrak_options`.
        let mut options = Options::default();
        options.extension.footnotes = true;
        format_commonmark(root, &options, &mut output).unwrap();
        output
    }

    fn grid_cell(row: u32, col: u32, row_span: u32, col_span: u32, is_header: bool) -> crate::types::GridCell {
        crate::types::GridCell {
            content: format!("r{row}c{col}"),
            row,
            col,
            row_span,
            col_span,
            is_header,
            bbox: None,
            heading_level: None,
            style_name: None,
        }
    }

    fn two_groups(first: Option<&str>, second: Option<&str>) -> String {
        let mut b = InternalDocumentBuilder::new("json");
        b.push_group_start(first, None);
        b.push_paragraph("one", vec![], None, None);
        b.push_group_end();
        b.push_group_start(second, None);
        b.push_paragraph("two", vec![], None, None);
        b.push_group_end();
        render(&b.build())
    }

    #[test]
    fn consecutive_records_are_split_by_a_thematic_break() {
        let record = Some(crate::types::internal::RECORD_GROUP_LABEL);
        assert_eq!(two_groups(record, record), "one\n\n-----\n\ntwo\n");
    }

    /// `{"a": [{}, {"x": "1"}]}`: the empty first record leaves nothing to set apart, so no
    /// break follows the "a" heading.
    #[test]
    fn an_empty_record_sets_nothing_apart() {
        let record = Some(crate::types::internal::RECORD_GROUP_LABEL);
        let mut b = InternalDocumentBuilder::new("json");
        b.push_heading(1, "a", None, None);
        b.push_group_start(record, None);
        b.push_group_end();
        b.push_group_start(record, None);
        b.push_paragraph("x: 1", vec![], None, None);
        b.push_group_end();
        assert_eq!(render(&b.build()), "# a\n\nx: 1\n");
    }

    #[test]
    fn other_groups_and_a_first_record_get_no_thematic_break() {
        let record = Some(crate::types::internal::RECORD_GROUP_LABEL);
        assert_eq!(two_groups(None, None), "one\n\ntwo\n");
        assert_eq!(two_groups(Some("record"), Some("record")), "one\n\ntwo\n");
        assert_eq!(two_groups(None, record), "one\n\ntwo\n");
    }

    /// The header group as a scan of every cell for each row, which `closed_header_rows` replaces.
    fn closed_header_rows_by_scanning(grid: &crate::types::TableGrid) -> u32 {
        let mut header_rows = 0;
        for row in 0..grid.rows {
            let mut saw_cell = false;
            let mut all_header = true;
            for cell in grid
                .cells
                .iter()
                .filter(|cell| cell.row <= row && row < cell.row + cell.row_span)
            {
                saw_cell = true;
                all_header &= cell.is_header;
            }
            if !saw_cell || !all_header {
                break;
            }
            header_rows = row + 1;
        }
        while header_rows > 0
            && grid
                .cells
                .iter()
                .any(|cell| cell.is_header && cell.row < header_rows && cell.row + cell.row_span > header_rows)
        {
            header_rows -= 1;
        }
        header_rows
    }

    #[test]
    fn header_group_agrees_with_a_scan_of_every_cell_for_each_row() {
        let mut seed = 0x2545_f491_u64;
        let mut next = move |bound: u32| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((seed >> 33) as u32) % bound
        };
        for _ in 0..2000 {
            let rows = 1 + next(6);
            let cells = (0..next(9))
                .map(|_| grid_cell(next(rows + 1), next(3), next(4), 1, next(3) != 0))
                .collect();
            let grid = crate::types::TableGrid { rows, cols: 3, cells };

            assert_eq!(
                closed_header_rows(&grid),
                closed_header_rows_by_scanning(&grid),
                "{grid:?}"
            );
        }
    }

    #[test]
    fn header_group_closes_only_where_no_header_span_crosses() {
        let leading_header = crate::types::TableGrid {
            rows: 2,
            cols: 2,
            cells: vec![
                grid_cell(0, 0, 1, 1, true),
                grid_cell(0, 1, 1, 1, true),
                grid_cell(1, 0, 1, 1, false),
                grid_cell(1, 1, 1, 1, false),
            ],
        };
        assert_eq!(closed_header_rows(&leading_header), 1);

        let data_first = crate::types::TableGrid {
            rows: 2,
            cols: 2,
            cells: vec![
                grid_cell(0, 0, 1, 1, false),
                grid_cell(0, 1, 1, 1, true),
                grid_cell(1, 0, 1, 1, false),
                grid_cell(1, 1, 1, 1, false),
            ],
        };
        assert_eq!(closed_header_rows(&data_first), 0, "a data cell ends the group");

        let crossing = crate::types::TableGrid {
            rows: 2,
            cols: 2,
            cells: vec![
                grid_cell(0, 0, 2, 1, true),
                grid_cell(0, 1, 1, 1, true),
                grid_cell(1, 1, 1, 1, false),
            ],
        };
        assert_eq!(
            closed_header_rows(&crossing),
            0,
            "a header span crossing into the next row cannot be closed by a group boundary"
        );

        let two_tiers = crate::types::TableGrid {
            rows: 3,
            cols: 1,
            cells: vec![
                grid_cell(0, 0, 1, 1, true),
                grid_cell(1, 0, 1, 1, true),
                grid_cell(2, 0, 1, 1, false),
            ],
        };
        assert_eq!(closed_header_rows(&two_tiers), 2);

        let two_tiers_with_an_upper_span = crate::types::TableGrid {
            rows: 3,
            cols: 2,
            cells: vec![
                grid_cell(0, 0, 2, 1, true),
                grid_cell(0, 1, 1, 1, true),
                grid_cell(1, 1, 1, 1, true),
                grid_cell(2, 0, 1, 1, false),
                grid_cell(2, 1, 1, 1, false),
            ],
        };
        assert_eq!(
            closed_header_rows(&two_tiers_with_an_upper_span),
            2,
            "an upper header tier may span over the header tier below it"
        );
    }

    #[test]
    fn marked_image_ocr_keeps_rows_in_both_markdown_image_modes() {
        use crate::types::internal::MARKDOWN_ROW_LINES_ATTRIBUTE;
        use crate::types::{ExtractedDocument, ExtractedImage};

        for ocr_text_only in [true, false] {
            let mut doc = InternalDocument::new("pdf");
            doc.ocr_text_only = ocr_text_only;
            doc.append_ocr_text = !ocr_text_only;
            doc.images.push(ExtractedImage {
                ocr_result: Some(Box::new(ExtractedDocument {
                    content: "Item Count\nSnow 12\nField 34".into(),
                    ..Default::default()
                })),
                ..Default::default()
            });
            let mut image = InternalElement::text(ElementKind::Image { image_index: 0 }, "", 0);
            image
                .attributes
                .get_or_insert_with(Default::default)
                .insert(MARKDOWN_ROW_LINES_ATTRIBUTE.into(), String::new());
            doc.push_element(image);
            let expected = if ocr_text_only {
                "Item Count\n\nSnow 12\n\nField 34\n"
            } else {
                "![](image_0.bin)\n\nItem Count\n\nSnow 12\n\nField 34\n"
            };
            assert_eq!(render(&doc), expected);
        }
    }

    #[test]
    fn marked_paragraph_rows_escape_html_text_in_each_row() {
        use crate::types::internal::MARKDOWN_ROW_LINES_ATTRIBUTE;

        let mut paragraph = InternalElement::text(ElementKind::Paragraph, "Fees <net> 12\nA & B 7", 0);
        paragraph
            .attributes
            .get_or_insert_with(Default::default)
            .insert(MARKDOWN_ROW_LINES_ATTRIBUTE.into(), String::new());
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(paragraph);
        assert_eq!(
            crate::rendering::render_html(&doc),
            "<p>Fees &lt;net&gt; 12</p>\n<p>A &amp; B 7</p>\n"
        );
    }

    fn line_breaks_paragraph(text: &str, depth: u16, marked: bool) -> InternalElement {
        let mut para = InternalElement::text(ElementKind::Paragraph, text, depth);
        if marked {
            para.attributes
                .get_or_insert_with(Default::default)
                .insert(MARKDOWN_LINE_BREAKS_ATTRIBUTE.into(), String::new());
        }
        para
    }

    #[test]
    fn line_breaks_paragraph_keeps_a_line_of_equals_signs_from_underlining_the_line_above() {
        let mut doc = InternalDocument::new("zip");
        doc.escape_markdown = true;
        doc.push_element(line_breaks_paragraph("Title\n=====\nbody", 0, true));

        assert_eq!(crate::rendering::render_markdown(&doc), "Title\n\n=====\nbody\n");
    }

    #[test]
    fn line_breaks_paragraph_keeps_its_lines_in_markdown_and_leaves_html_unchanged() {
        let document = |marked: bool| {
            let text = "\n first row\n\n\n  second row  \r   third\r\nfourth\n\u{1}\nfifth\n\
                \u{1}\t\t\t\tsixth\n\u{1} \u{1}\nseventh\n \n";
            let mut doc = InternalDocument::new("pdf");
            doc.escape_markdown = true;
            doc.push_element(line_breaks_paragraph(text, 0, marked));
            doc
        };
        assert_eq!(
            crate::rendering::render_markdown(&document(true)),
            "first row\n\nsecond row\nthird\nfourth\n\nfifth\nsixth\n\nseventh\n"
        );
        assert_eq!(
            crate::rendering::render_html(&document(true)),
            crate::rendering::render_html(&document(false))
        );
        let mut bold = line_breaks_paragraph("Fees\nnet", 0, true);
        bold.annotations = vec![TextAnnotation {
            start: 0,
            end: 4,
            kind: AnnotationKind::Bold,
        }];
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(bold);
        assert_eq!(crate::rendering::render_markdown(&doc), "**Fees** net\n");
    }

    #[test]
    fn line_breaks_paragraph_of_control_characters_adds_nothing_to_a_list_item() {
        let document = |marked: bool| {
            let mut b = InternalDocumentBuilder::new("pdf");
            b.push_list(false);
            b.push_list_item("one", false, vec![], None, None);
            b.push_element(line_breaks_paragraph("\u{1}\n\u{2}", 1, marked));
            b.push_list_item("two", false, vec![], None, None);
            b.end_list();
            let mut doc = b.build();
            doc.escape_markdown = true;
            doc
        };
        assert_eq!(crate::rendering::render_markdown(&document(false)), "- one\n- two\n");
        assert_eq!(crate::rendering::render_markdown(&document(true)), "- one\n- two\n");
    }

    #[test]
    fn test_title() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_title("My Document", None, None);
        let doc = b.build();
        let out = render(&doc);
        assert!(out.contains("# My Document"), "got: {}", out);
    }

    #[test]
    fn test_heading_levels() {
        for level in 1u8..=6 {
            let mut b = InternalDocumentBuilder::new("test");
            b.push_heading(level, "Heading", None, None);
            let doc = b.build();
            let out = render(&doc);
            let hashes = "#".repeat(level as usize);
            assert!(
                out.contains(&format!("{} Heading", hashes)),
                "level {}: got {}",
                level,
                out
            );
        }
    }

    #[test]
    fn test_paragraph() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_paragraph("Hello world.", vec![], None, None);
        let doc = b.build();
        let out = render(&doc);
        assert!(out.contains("Hello world."), "got: {}", out);
    }

    #[test]
    fn test_empty_paragraph_skipped() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_paragraph("", vec![], None, None);
        let doc = b.build();
        let out = render(&doc);
        assert!(out.trim().is_empty(), "expected empty, got: {}", out);
    }

    #[test]
    fn test_bold_annotation() {
        let mut b = InternalDocumentBuilder::new("test");
        let ann = vec![TextAnnotation {
            start: 0,
            end: 5,
            kind: AnnotationKind::Bold,
        }];
        b.push_paragraph("Hello world", ann, None, None);
        let doc = b.build();
        let out = render(&doc);
        assert!(out.contains("**Hello**"), "got: {}", out);
        assert!(out.contains("world"), "got: {}", out);
    }

    #[test]
    fn test_italic_annotation() {
        let mut b = InternalDocumentBuilder::new("test");
        let ann = vec![TextAnnotation {
            start: 0,
            end: 5,
            kind: AnnotationKind::Italic,
        }];
        b.push_paragraph("Hello world", ann, None, None);
        let doc = b.build();
        let out = render(&doc);
        assert!(out.contains("*Hello*"), "got: {}", out);
    }

    #[test]
    fn test_code_block() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_code("fn main() {}", Some("rust"), None, None);
        let doc = b.build();
        let out = render(&doc);
        assert!(out.contains("```rust"), "got: {}", out);
        assert!(out.contains("fn main() {}"), "got: {}", out);
    }

    #[test]
    fn test_table() {
        let mut b = InternalDocumentBuilder::new("test");
        let cells = vec![
            vec!["Name".to_string(), "Age".to_string()],
            vec!["Alice".to_string(), "30".to_string()],
        ];
        b.push_table_from_cells(&cells, None, None);
        let doc = b.build();
        let out = render(&doc);
        assert!(out.contains("Name"), "got: {}", out);
        assert!(out.contains("Alice"), "got: {}", out);
    }

    fn table_header_document(source_format: &str, has_header: bool) -> InternalDocument {
        let cells = vec![
            vec!["A1".to_owned(), "B1".to_owned()],
            vec!["A2".to_owned(), "B2".to_owned()],
        ];
        let columns = has_header.then(|| cells[0].clone());
        let mut builder = InternalDocumentBuilder::new(source_format);
        builder.push_table(
            crate::types::Table {
                cells,
                columns,
                ..Default::default()
            },
            None,
            None,
        );
        builder.build()
    }

    fn assert_headerless_table_html(source_format: &str) {
        let document = table_header_document(source_format, false);
        assert_eq!(document.tables[0].columns, None);
        assert_eq!(
            crate::rendering::render_html(&document),
            concat!(
                "<table>\n<tbody>\n<tr>\n<td>A1</td>\n<td>B1</td>\n</tr>\n",
                "<tr>\n<td>A2</td>\n<td>B2</td>\n</tr>\n</tbody>\n</table>\n"
            ),
            "HTML must retain both data rows without inventing a header for {source_format}"
        );
    }

    #[test]
    fn should_not_promote_headerless_pdf_table_data_to_html_headers() {
        assert_headerless_table_html("pdf");
    }

    #[test]
    fn should_not_add_an_empty_html_header_to_a_headerless_csv_table() {
        assert_headerless_table_html("csv");
    }

    #[test]
    fn should_balance_the_body_of_a_single_row_headerless_html_table() {
        let mut document = table_header_document("csv", false);
        document.tables[0].cells.truncate(1);
        assert_eq!(
            crate::rendering::render_html(&document),
            "<table>\n<tbody>\n<tr>\n<td>A1</td>\n<td>B1</td>\n</tr>\n</tbody>\n</table>\n"
        );
    }

    #[test]
    fn should_retain_a_declared_table_header_in_html() {
        let document = table_header_document("pdf", true);
        assert_eq!(
            crate::rendering::render_html(&document),
            concat!(
                "<table>\n<thead>\n<tr>\n<th>A1</th>\n<th>B1</th>\n</tr>\n</thead>\n",
                "<tbody>\n<tr>\n<td>A2</td>\n<td>B2</td>\n</tr>\n</tbody>\n</table>\n"
            )
        );
    }

    #[test]
    fn should_not_add_an_empty_body_to_a_header_only_html_table() {
        let mut document = table_header_document("pdf", true);
        document.tables[0].cells.truncate(1);
        assert_eq!(
            crate::rendering::render_html(&document),
            "<table>\n<thead>\n<tr>\n<th>A1</th>\n<th>B1</th>\n</tr>\n</thead>\n</table>\n"
        );
    }

    #[test]
    fn should_keep_existing_markdown_table_header_conventions() {
        for (has_header, expected) in [
            (true, "| A1 | B1 |\n| --- | --- |\n| A2 | B2 |\n"),
            (false, "|  |  |\n| --- | --- |\n| A1 | B1 |\n| A2 | B2 |\n"),
        ] {
            let mut document = table_header_document("pdf", false);
            document.tables[0].has_header = has_header;
            assert_eq!(crate::rendering::render_markdown(&document), expected);
        }
    }

    #[test]
    fn should_escape_declared_table_headers_and_body_cells_in_html() {
        let mut document = table_header_document("pdf", true);
        document.tables[0].cells[0][0] = "<Name & role>".to_owned();
        document.tables[0].columns = Some(document.tables[0].cells[0].clone());
        document.tables[0].cells[1][0] = "<script>alert(1)</script>".to_owned();
        assert_eq!(
            crate::rendering::render_html(&document),
            concat!(
                "<table>\n<thead>\n<tr>\n<th>&lt;Name &amp; role&gt;</th>\n<th>B1</th>\n",
                "</tr>\n</thead>\n<tbody>\n<tr>\n",
                "<td>&lt;script&gt;alert(1)&lt;/script&gt;</td>\n<td>B2</td>\n",
                "</tr>\n</tbody>\n</table>\n"
            )
        );
    }

    #[test]
    fn test_list_items() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_list(false);
        b.push_list_item("Alpha", false, vec![], None, None);
        b.push_list_item("Beta", false, vec![], None, None);
        b.end_list();
        let doc = b.build();
        let out = render(&doc);
        assert!(out.contains("Alpha"), "got: {}", out);
        assert!(out.contains("Beta"), "got: {}", out);
    }

    /// A PDF closes its list at every page end; a bullet list running over the break came out as
    /// two sibling lists, which the writer separates with a literal `<!-- end list -->` line.
    #[test]
    fn a_bullet_list_split_only_by_a_page_break_renders_as_one_list() {
        let mut b = InternalDocumentBuilder::new("pdf");
        b.push_list(false);
        b.push_list_item("Docker Forensics", false, vec![], Some(1), None);
        b.end_list();
        b.push_page_break();
        b.push_list(false);
        b.push_list_item("Browser Artifacts", false, vec![], Some(2), None);
        b.end_list();
        let out = render(&b.build());
        assert_eq!(out.matches("<!-- end list -->").count(), 0, "got: {out}");
        assert!(out.contains("- Docker Forensics\n- Browser Artifacts"), "got: {out}");
    }

    /// EPUB and DocTags close a list where the author did; a page break between two bullet
    /// lists there does not make them one.
    #[test]
    fn a_page_break_joins_bullet_lists_only_in_pdf_output() {
        for source_format in ["epub", "doctags"] {
            let mut b = InternalDocumentBuilder::new(source_format);
            b.push_list(false);
            b.push_list_item("Docker Forensics", false, vec![], Some(1), None);
            b.end_list();
            b.push_page_break();
            b.push_list(false);
            b.push_list_item("Browser Artifacts", false, vec![], Some(2), None);
            b.end_list();
            let out = render(&b.build());
            assert_eq!(out.matches("<!-- end list -->").count(), 1, "{source_format}: {out}");
        }
    }

    /// Without a page break between them, or for numbered lists, two lists stay two lists.
    #[test]
    fn lists_not_split_by_a_page_break_stay_separate() {
        let mut b = InternalDocumentBuilder::new("pdf");
        b.push_list(false);
        b.push_list_item("First", false, vec![], Some(1), None);
        b.end_list();
        b.push_list(false);
        b.push_list_item("Second", false, vec![], Some(1), None);
        b.end_list();
        b.push_list(true);
        b.push_list_item("Third", true, vec![], Some(1), None);
        b.end_list();
        b.push_page_break();
        b.push_list(true);
        b.push_list_item("Fourth", true, vec![], Some(2), None);
        b.end_list();
        let out = render(&b.build());
        // First|Second (no page break), Second|Third (bullet then numbered), Third|Fourth (numbered).
        assert_eq!(out.matches("<!-- end list -->").count(), 3, "got: {out}");
    }

    /// One list holding one item, inside a layout region of its own, as PDF assembly emits an
    /// OCR'd numbered line whose neighbours sit in other regions.
    fn one_item_list_in_region(b: &mut InternalDocumentBuilder, region: &str, ordered: bool, label: &str, text: &str) {
        b.push_group_start(Some(region), Some(1));
        b.push_list(ordered);
        let item = b.push_list_item(text, ordered, vec![], Some(1), None);
        if !label.is_empty() {
            b.set_list_item_source_label(item, label);
        }
        b.end_list();
        b.push_group_end();
    }

    /// nougat_002_scanned: "1. Agenda", "2. Minutes", "3. Business Arising" each closed their own
    /// list, and the writer put `<!-- end list -->` between the numbered items.
    #[test]
    fn numbered_lists_whose_numbering_continues_render_as_one_list() {
        let mut b = InternalDocumentBuilder::new("pdf");
        one_item_list_in_region(&mut b, "pdf-layout:p1:r1:text", true, "1.", "Agenda");
        one_item_list_in_region(&mut b, "pdf-layout:p1:r2:text", true, "2.", "Minutes");
        b.push_page_break();
        one_item_list_in_region(&mut b, "pdf-layout:p2:r1:text", true, "3.", "Business Arising");
        let doc = b.build();
        assert_eq!(
            crate::rendering::render_markdown(&doc),
            "1. Agenda\n2. Minutes\n3. Business Arising\n"
        );
        assert_eq!(crate::rendering::render_html(&doc).matches("<ol").count(), 1);
    }

    #[test]
    fn numbered_lists_whose_numbering_restarts_stay_separate() {
        let mut b = InternalDocumentBuilder::new("pdf");
        one_item_list_in_region(&mut b, "pdf-layout:p1:r1:text", true, "1.", "Agenda");
        one_item_list_in_region(&mut b, "pdf-layout:p1:r2:text", true, "1.", "Restart");
        assert_eq!(
            crate::rendering::render_markdown(&b.build()),
            "1. Agenda\n\n<!-- end list -->\n\n1. Restart\n"
        );
    }

    #[test]
    fn bullet_lists_in_separate_regions_stay_separate() {
        let mut b = InternalDocumentBuilder::new("pdf");
        one_item_list_in_region(&mut b, "pdf-layout:p1:r1:text", false, "", "First");
        one_item_list_in_region(&mut b, "pdf-layout:p1:r2:text", false, "", "Second");
        assert_eq!(
            crate::rendering::render_markdown(&b.build()),
            "- First\n\n<!-- end list -->\n\n- Second\n"
        );
    }

    #[test]
    fn numbered_lists_with_a_paragraph_between_stay_separate() {
        let mut b = InternalDocumentBuilder::new("pdf");
        one_item_list_in_region(&mut b, "pdf-layout:p1:r1:text", true, "1.", "Agenda");
        b.push_paragraph("Motion carried.", vec![], Some(1), None);
        one_item_list_in_region(&mut b, "pdf-layout:p1:r2:text", true, "2.", "Minutes");
        assert_eq!(
            crate::rendering::render_markdown(&b.build()),
            "1. Agenda\n\nMotion carried.\n\n2. Minutes\n"
        );
    }

    #[test]
    fn test_blockquote() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_quote_start();
        b.push_paragraph("Quoted text.", vec![], None, None);
        b.push_quote_end();
        let doc = b.build();
        let out = render(&doc);
        assert!(out.contains("> Quoted text."), "got: {}", out);
    }

    #[test]
    fn test_paragraph_consolidation() {
        let mut b = InternalDocumentBuilder::new("test");
        let ann1 = vec![TextAnnotation {
            start: 0,
            end: 5,
            kind: AnnotationKind::Italic,
        }];
        let ann2 = vec![TextAnnotation {
            start: 0,
            end: 5,
            kind: AnnotationKind::Italic,
        }];
        b.push_paragraph("Hello", ann1, None, None);
        b.push_paragraph("World", ann2, None, None);
        let doc = b.build();
        let out = render(&doc);
        assert!(out.contains("*Hello World*"), "got: {}", out);
    }

    #[test]
    fn test_annotation_on_multibyte_char_boundary() {
        let mut b = InternalDocumentBuilder::new("test");
        let ann = vec![TextAnnotation {
            start: 1,
            end: 11,
            kind: AnnotationKind::Bold,
        }];
        b.push_paragraph("«ярко»", ann, None, None);
        let doc = b.build();
        let out = render(&doc);
        assert!(out.contains("ярко"), "Cyrillic content should be present, got: {}", out);
    }

    #[test]
    fn test_annotation_on_valid_multibyte_boundaries() {
        let mut b = InternalDocumentBuilder::new("test");
        let ann = vec![TextAnnotation {
            start: 0,
            end: 12,
            kind: AnnotationKind::Bold,
        }];
        b.push_paragraph("Привет мир", ann, None, None);
        let doc = b.build();
        let out = render(&doc);
        assert!(out.contains("**Привет**"), "got: {}", out);
        assert!(out.contains("мир"), "got: {}", out);
    }

    #[test]
    fn test_footnote() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_paragraph("See note", vec![], None, None);
        let _ref_idx = b.push_footnote_ref("1", "fn1", None);
        let def_idx = b.push_footnote_definition("This is the footnote text.", "fn1", None);
        b.set_layer(def_idx, ContentLayer::Footnote);
        let doc = b.build();
        let out = render(&doc);
        assert!(out.contains("footnote"), "should contain footnote marker, got: {}", out);
    }

    #[test]
    fn test_footnote_ref_joins_the_heading_it_follows() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_heading(1, "Title", None, None);
        b.push_footnote_ref("1", "fn1", None);
        b.push_paragraph("Body", vec![], None, None);
        let def_idx = b.push_footnote_definition("A note.", "fn1", None);
        b.set_layer(def_idx, ContentLayer::Footnote);
        let out = render(&b.build());
        assert!(out.starts_with("# Title[^1]\n\nBody\n"), "got: {}", out);
    }

    /// Regression test for issue #762: image links must appear in markdown when image
    /// data is available via xberg_native_pdf extraction (non-empty `data` field).
    #[test]
    fn test_image_with_data_renders_link() {
        use crate::types::ExtractedImage;
        use crate::types::internal::ElementKind;

        let mut b = InternalDocumentBuilder::new("test");
        b.push_paragraph("Before image.", vec![], None, None);
        b.push_element(crate::types::internal::InternalElement::text(
            ElementKind::Image { image_index: 0 },
            "",
            0,
        ));
        let mut doc = b.build();
        doc.images.push(ExtractedImage {
            data: bytes::Bytes::from_static(b"\x89PNG"),
            format: std::borrow::Cow::Borrowed("png"),
            image_index: 0,
            page_number: Some(1),
            width: Some(100),
            height: Some(100),
            colorspace: None,
            bits_per_component: None,
            is_mask: false,
            description: None,
            ocr_result: None,
            bounding_box: None,
            source_path: None,
            image_kind: None,
            kind_confidence: None,
            cluster_id: None,
            caption: None,
            qr_codes: Vec::new(),
        });
        let out = render(&doc);
        assert!(out.contains("image_0.png"), "image link must appear; got: {}", out);
        assert!(out.contains("!["), "must use image markdown syntax; got: {}", out);
    }

    /// Regression test for issue #762: image with no data but known to exist (placeholder)
    /// must still emit a link with a `.bin` fallback URL rather than being silently dropped.
    #[test]
    fn test_image_placeholder_with_empty_data_renders_fallback_link() {
        use crate::types::ExtractedImage;
        use crate::types::internal::ElementKind;

        let mut b = InternalDocumentBuilder::new("test");
        b.push_element(crate::types::internal::InternalElement::text(
            ElementKind::Image { image_index: 0 },
            "",
            0,
        ));
        let mut doc = b.build();
        doc.images.push(ExtractedImage {
            data: bytes::Bytes::new(),
            format: std::borrow::Cow::Borrowed("unknown"),
            image_index: 0,
            page_number: Some(1),
            width: None,
            height: None,
            colorspace: None,
            bits_per_component: None,
            is_mask: false,
            description: None,
            ocr_result: None,
            bounding_box: None,
            source_path: None,
            image_kind: None,
            kind_confidence: None,
            cluster_id: None,
            caption: None,
            qr_codes: Vec::new(),
        });
        let out = render(&doc);
        assert!(
            out.contains("image_0.bin"),
            "empty-data image must emit placeholder link; got: {:?}",
            out
        );
    }

    /// Image element with out-of-bounds index and no description must be silently dropped.
    #[test]
    fn test_image_out_of_bounds_index_dropped() {
        use crate::types::internal::ElementKind;

        let mut b = InternalDocumentBuilder::new("test");
        b.push_paragraph("Only text.", vec![], None, None);
        b.push_element(crate::types::internal::InternalElement::text(
            ElementKind::Image { image_index: 99 },
            "",
            0,
        ));
        let doc = b.build();
        let out = render(&doc);
        assert!(
            !out.contains("image_99"),
            "out-of-bounds image must be dropped; got: {}",
            out
        );
        assert!(out.contains("Only text."), "paragraph must still render; got: {}", out);
    }

    #[test]
    fn should_write_the_words_of_a_picture_that_could_not_be_read() {
        use crate::types::internal::ElementKind;

        let mut b = InternalDocumentBuilder::new("test");
        b.push_element(crate::types::internal::InternalElement::text(
            ElementKind::Image { image_index: u32::MAX },
            "A lost plate",
            0,
        ));
        assert_eq!(render(&b.build()), "![A lost plate]()\n");
    }

    #[test]
    fn test_heading_directly_under_list_does_not_panic() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_list(false);
        b.push_heading(3, "1 (7)", None, None);
        b.end_list();
        let doc = b.build();
        let out = render(&doc);
        assert!(out.contains("1 (7)"), "heading text must appear in output; got: {out}");
    }

    #[test]
    fn test_paragraph_directly_under_list_does_not_panic() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_list(false);
        b.push_paragraph("Orphan paragraph.", vec![], None, None);
        b.end_list();
        let doc = b.build();
        let out = render(&doc);
        assert!(
            out.contains("Orphan paragraph."),
            "paragraph text must appear in output; got: {out}"
        );
    }

    #[test]
    fn test_heading_before_first_list_item_then_real_item() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_list(false);
        b.push_heading(3, "Stray label", None, None);
        b.push_list_item("Real item", false, vec![], None, None);
        b.end_list();
        let doc = b.build();
        let out = render(&doc);
        assert!(out.contains("Stray label"), "stray heading must appear; got: {out}");
        assert!(out.contains("Real item"), "real list item must appear; got: {out}");
    }

    #[test]
    fn test_ordered_list_with_stray_heading_does_not_panic() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_list(true);
        b.push_heading(3, "Stray ordered label", None, None);
        b.push_list_item("First ordered item", true, vec![], None, None);
        b.end_list();
        let doc = b.build();
        let out = render(&doc);
        assert!(
            out.contains("Stray ordered label"),
            "stray heading must appear; got: {out}"
        );
        assert!(
            out.contains("First ordered item"),
            "ordered item must appear; got: {out}"
        );
    }

    #[test]
    fn test_link_annotation() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_paragraph(
            "click here",
            vec![TextAnnotation {
                start: 0,
                end: 10,
                kind: AnnotationKind::Link {
                    url: "https://example.com".to_string(),
                    title: None,
                },
            }],
            None,
            None,
        );
        let doc = b.build();
        let out = render(&doc);
        assert!(
            out.contains("[click here](https://example.com)"),
            "plain link must render; got: {out}"
        );
    }

    /// Regression for #1086: bold+hyperlink on the same byte range must produce
    /// `[**text**](url)`, not `**text**` with the link silently dropped.
    #[test]
    fn test_bold_link_same_range() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_paragraph(
            "click",
            vec![
                TextAnnotation {
                    start: 0,
                    end: 5,
                    kind: AnnotationKind::Bold,
                },
                TextAnnotation {
                    start: 0,
                    end: 5,
                    kind: AnnotationKind::Link {
                        url: "https://example.com".to_string(),
                        title: None,
                    },
                },
            ],
            None,
            None,
        );
        let doc = b.build();
        let out = render(&doc);
        assert!(
            out.contains("[**click**](https://example.com)"),
            "bold link must render as [**text**](url); got: {out}"
        );
    }

    /// Italic + hyperlink same range → `[*text*](url)`.
    #[test]
    fn test_italic_link_same_range() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_paragraph(
            "click",
            vec![
                TextAnnotation {
                    start: 0,
                    end: 5,
                    kind: AnnotationKind::Italic,
                },
                TextAnnotation {
                    start: 0,
                    end: 5,
                    kind: AnnotationKind::Link {
                        url: "https://example.com".to_string(),
                        title: None,
                    },
                },
            ],
            None,
            None,
        );
        let doc = b.build();
        let out = render(&doc);
        assert!(
            out.contains("[*click*](https://example.com)"),
            "italic link must render as [*text*](url); got: {out}"
        );
    }

    /// Bold + italic + hyperlink same range → `[***text***](url)`.
    #[test]
    fn test_bold_italic_link_same_range() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_paragraph(
            "click",
            vec![
                TextAnnotation {
                    start: 0,
                    end: 5,
                    kind: AnnotationKind::Bold,
                },
                TextAnnotation {
                    start: 0,
                    end: 5,
                    kind: AnnotationKind::Italic,
                },
                TextAnnotation {
                    start: 0,
                    end: 5,
                    kind: AnnotationKind::Link {
                        url: "https://example.com".to_string(),
                        title: None,
                    },
                },
            ],
            None,
            None,
        );
        let doc = b.build();
        let out = render(&doc);
        assert!(
            out.contains("[**_click_**](https://example.com)"),
            "bold italic link must render as [**_text_**](url); got: {out}"
        );
    }

    /// Formatting annotation contained within (but shorter than) the link span.
    /// "Visit **docs** here" where the link covers the whole phrase.
    #[test]
    fn test_bold_contained_within_link_span() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_paragraph(
            "Visit docs here",
            vec![
                TextAnnotation {
                    start: 6,
                    end: 10,
                    kind: AnnotationKind::Bold,
                },
                TextAnnotation {
                    start: 0,
                    end: 15,
                    kind: AnnotationKind::Link {
                        url: "https://example.com/docs".to_string(),
                        title: None,
                    },
                },
            ],
            None,
            None,
        );
        let doc = b.build();
        let out = render(&doc);
        assert!(
            out.contains("[Visit **docs** here](https://example.com/docs)"),
            "bold contained within link must nest; got: {out}"
        );
    }

    /// Partial overlap: Link[0,7] + Bold[5,10] on "Hello world".
    ///
    /// The Bold annotation starts inside the Link span but ends outside it.
    /// There is no unambiguous nesting semantics for this case, so the Bold is
    /// intentionally dropped. This test documents that behavior so a future
    /// refactor does not accidentally recurse infinitely trying to nest them.
    #[test]
    fn test_partial_overlap_annotation_is_dropped() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_paragraph(
            "Hello world",
            vec![
                TextAnnotation {
                    start: 0,
                    end: 7,
                    kind: AnnotationKind::Link {
                        url: "https://example.com".to_string(),
                        title: None,
                    },
                },
                TextAnnotation {
                    start: 6,
                    end: 11,
                    kind: AnnotationKind::Bold,
                },
            ],
            None,
            None,
        );
        let doc = b.build();
        let out = render(&doc);
        assert!(
            out.contains("[Hello w](https://example.com)"),
            "partial-overlap Bold must be dropped; got: {out}"
        );
        assert!(
            out.contains("orld"),
            "text after partial overlap must still render; got: {out}"
        );
        assert!(
            !out.contains("**"),
            "no bold markers expected for partial overlap; got: {out}"
        );
    }

    /// Inline code contained within a link span: `[\`code\`](url)`.
    ///
    /// Code spans are CommonMark literals — formatting cannot nest inside them —
    /// so inner_for_node is ignored for `AnnotationKind::Code`. This test verifies
    /// that code-within-link still renders correctly despite that exception.
    #[test]
    fn test_code_within_link() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_paragraph(
            "code",
            vec![
                TextAnnotation {
                    start: 0,
                    end: 4,
                    kind: AnnotationKind::Link {
                        url: "https://example.com".to_string(),
                        title: None,
                    },
                },
                TextAnnotation {
                    start: 0,
                    end: 4,
                    kind: AnnotationKind::Code,
                },
            ],
            None,
            None,
        );
        let doc = b.build();
        let out = render(&doc);
        assert!(
            out.contains("[`code`](https://example.com)"),
            "code within link must render as [`code`](url); got: {out}"
        );
    }

    /// Strikethrough contained within a link span.
    ///
    /// `append_annotated_span` now recurses via `build_inlines` for Strikethrough.
    /// Verify this produces `[~~text~~](url)` rather than dropping the strikethrough.
    #[test]
    fn test_strikethrough_within_link() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_paragraph(
            "dead",
            vec![
                TextAnnotation {
                    start: 0,
                    end: 4,
                    kind: AnnotationKind::Link {
                        url: "https://example.com".to_string(),
                        title: None,
                    },
                },
                TextAnnotation {
                    start: 0,
                    end: 4,
                    kind: AnnotationKind::Strikethrough,
                },
            ],
            None,
            None,
        );
        let doc = b.build();
        let out = render(&doc);
        assert!(
            out.contains("[~~dead~~](https://example.com)"),
            "strikethrough within link must render as [~~text~~](url); got: {out}"
        );
    }

    #[test]
    fn test_non_overlapping_link_and_bold_unaffected() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_paragraph(
            "Hello world",
            vec![
                TextAnnotation {
                    start: 0,
                    end: 5,
                    kind: AnnotationKind::Bold,
                },
                TextAnnotation {
                    start: 6,
                    end: 11,
                    kind: AnnotationKind::Link {
                        url: "https://example.com".to_string(),
                        title: None,
                    },
                },
            ],
            None,
            None,
        );
        let doc = b.build();
        let out = render(&doc);
        assert!(out.contains("**Hello**"), "bold must still render; got: {out}");
        assert!(
            out.contains("[world](https://example.com)"),
            "link must still render; got: {out}"
        );
    }

    fn link_doc(text: &str, url: &str) -> InternalDocument {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_paragraph(
            text,
            vec![TextAnnotation {
                start: 0,
                end: text.len() as u32,
                kind: AnnotationKind::Link {
                    url: url.to_string(),
                    title: None,
                },
            }],
            None,
            None,
        );
        b.build()
    }

    #[test]
    fn should_drop_script_link_href_and_keep_text_in_html() {
        let doc = link_doc("click me", "javascript:alert(1)");
        let html = crate::rendering::render_html(&doc);
        assert!(!html.contains("javascript"), "script URL must not reach HTML: {html}");
        assert!(!html.contains("<a "), "unsafe link must be dropped: {html}");
        assert!(html.contains("<p>click me</p>"), "link text must survive: {html}");
    }

    #[test]
    fn should_drop_script_link_destinations_in_markdown() {
        for url in [
            "javascript:alert(1)",
            " JaVaScRiPt:alert(1)",
            "java\tscript:alert(1)",
            "\u{1}javascript:alert(1)",
            "vbscript:msgbox(1)",
            "data:text/html,<script>alert(1)</script>",
            "&#106;avascript:alert(1)",
            "javascript&#58;alert(1)",
            "javascript\\:alert(1)",
        ] {
            let doc = link_doc("click me", url);
            let markdown = render(&doc);
            assert_eq!(markdown, "click me\n", "{url:?} must lose its link");
            let html = crate::rendering::render_html(&doc);
            assert_eq!(html, "<p>click me</p>\n", "{url:?} must lose its link");
        }
    }

    #[test]
    fn should_keep_allowed_link_destinations() {
        for url in [
            "https://example.com",
            "HTTP://example.com",
            "mailto:a@example.com",
            "tel:+15551234",
            "ftp://example.com/f",
            "//example.com/x",
            "docs/page.html?a=1&b=2",
            "#section",
            "../up:colon",
        ] {
            let html = crate::rendering::render_html(&link_doc("go", url));
            assert!(html.contains("<a href="), "{url:?} must stay a link: {html}");
        }
    }

    fn image_doc(source_path: &str) -> InternalDocument {
        let mut doc = InternalDocument::new("html");
        doc.images.push(crate::types::ExtractedImage {
            source_path: Some(source_path.to_string()),
            description: Some("pic".into()),
            ..Default::default()
        });
        doc.push_element(crate::types::internal::InternalElement::text(
            ElementKind::Image { image_index: 0 },
            "",
            0,
        ));
        doc
    }

    #[test]
    fn should_not_emit_script_image_sources() {
        let html = crate::rendering::render_html(&image_doc("javascript:alert(1)"));
        assert!(!html.contains("javascript"), "script URL must not reach HTML: {html}");
        assert!(html.contains("image_0.bin"), "fallback reference expected: {html}");
        let html = crate::rendering::render_html(&image_doc("data:image/png;base64,AAAA"));
        assert!(html.contains(r#"src="data:image/png;base64,AAAA""#), "{html}");
        let html = crate::rendering::render_html(&image_doc("media/a.png"));
        assert!(html.contains(r#"src="media/a.png""#), "{html}");
    }

    /// OCR-derived structure detection reads a numbered list marker as part of
    /// the line's own text, so `ListItem.text` still carries "1. " even though
    /// the element is correctly flagged `ElementKind::ListItem { ordered: true }`.
    /// Without stripping that redundant marker, comrak emits its own "1. "
    /// marker followed by the untouched label — which itself starts with
    /// "1." — and comrak's CommonMark writer backslash-escapes that second
    /// period (to keep it from being misread as a second list start on
    /// re-parse), producing "1. 1\. Land Use…" instead of a single clean
    /// "1. Land Use…" line. Fails without the fix in
    /// `strip_redundant_list_marker`: the line would contain the doubled
    /// "1. 1" marker and a stray "\." rather than the clean text.
    #[test]
    fn test_ordered_list_item_strips_embedded_numeral_marker() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_list(true);
        b.push_list_item("1. Land Use: Live/Work Townhomes", true, vec![], None, None);
        b.end_list();
        let doc = b.build();
        let out = render(&doc);
        assert!(
            out.lines().any(|l| l.trim() == "1. Land Use: Live/Work Townhomes"),
            "expected a single clean marker with no doubling or escaping; got: {out:?}"
        );
        assert!(!out.contains("1. 1"), "marker must not be doubled; got: {out:?}");
        assert!(
            !out.contains("1\\."),
            "period after the label's own leading digit must not be escaped; got: {out:?}"
        );
    }

    /// Mirrors [`test_ordered_list_item_strips_embedded_numeral_marker`] for
    /// unordered lists, where OCR reads the bullet glyph as literal text.
    /// Without the fix, comrak's own "- " marker precedes the untouched
    /// "- Bullet content" label, and the label's own leading "-" is itself
    /// backslash-escaped (line-leading dash), producing "- \- Bullet content".
    #[test]
    fn test_bullet_list_item_strips_embedded_dash_marker() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_list(false);
        b.push_list_item("- Bullet content", false, vec![], None, None);
        b.end_list();
        let doc = b.build();
        let out = render(&doc);
        assert!(
            out.lines().any(|l| l.trim() == "- Bullet content"),
            "expected a single clean bullet marker; got: {out:?}"
        );
        assert!(!out.contains("- -"), "marker must not be doubled; got: {out:?}");
        assert!(
            !out.contains("\\-"),
            "label's own leading dash must not be escaped; got: {out:?}"
        );
    }

    /// A bullet item that starts with a day-period date ("14. März") carries no
    /// redundant marker: comrak writes "-", so the number is content.
    #[test]
    fn test_bullet_list_item_keeps_leading_date_number() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_list(false);
        b.push_list_item("14. März: Tag der offenen Tür", false, vec![], None, None);
        b.end_list();
        let doc = b.build();
        let out = render(&doc);
        assert!(
            out.lines().any(|l| l.trim() == "- 14\\. März: Tag der offenen Tür"),
            "expected the day number to survive in the bullet item; got: {out:?}"
        );
    }

    /// Verifies `strip_redundant_list_marker` shifts annotation byte offsets
    /// to match the shortened text rather than leaving them pointed at the
    /// now-removed marker prefix. "Land Use" is bold in the *original*
    /// (marker-inclusive) offsets; after the 3-byte "1. " marker is stripped,
    /// the same span must still land on "Land Use", not on "d Use:" (an
    /// unshifted span) or nothing (a dropped annotation).
    #[test]
    fn test_ordered_list_item_marker_strip_shifts_annotation_offsets() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_list(true);
        b.push_list_item(
            "1. Land Use: Live/Work Townhomes",
            true,
            vec![TextAnnotation {
                start: 3,
                end: 11,
                kind: AnnotationKind::Bold,
            }],
            None,
            None,
        );
        b.end_list();
        let doc = b.build();
        let out = render(&doc);
        assert!(
            out.lines().any(|l| l.trim() == "1. **Land Use**: Live/Work Townhomes"),
            "bold span must follow the stripped marker onto \"Land Use\"; got: {out:?}"
        );
    }

    /// Heading levels beyond ATX's 1-6 range are not valid CommonMark: more
    /// than six leading `#` characters are not recognized as a heading on
    /// re-parse. A structure-detection bug that ever emits a level like 9
    /// must not be passed straight through to comrak. Fails without the
    /// `.clamp(MIN_HEADING_LEVEL, MAX_HEADING_LEVEL)` fix: the line would
    /// read "######### Out of range" (9 hashes) instead of the clamped
    /// "###### Out of range" (6 hashes).
    #[test]
    fn test_heading_level_above_max_is_clamped() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_element(InternalElement::text(
            ElementKind::Heading { level: 9 },
            "Out of range",
            0,
        ));
        let doc = b.build();
        let out = render(&doc);
        assert!(
            out.lines().any(|l| l == "###### Out of range"),
            "level must be clamped to 6 hashes; got: {out:?}"
        );
        assert!(
            !out.contains("####### "),
            "no more than 6 hashes may appear; got: {out:?}"
        );
    }

    /// A level of 0 is likewise out of range — comrak still writes the
    /// marker's trailing space even for zero hashes, so unclamped it renders
    /// as a bare " Out of range" line: no `#` at all, and thus not a heading
    /// on re-parse. Fails without the clamp: no line equals "# Out of range".
    #[test]
    fn test_heading_level_zero_is_clamped() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_element(InternalElement::text(
            ElementKind::Heading { level: 0 },
            "Out of range",
            0,
        ));
        let doc = b.build();
        let out = render(&doc);
        assert!(
            out.lines().any(|l| l == "# Out of range"),
            "level must be clamped up to 1 hash; got: {out:?}"
        );
    }

    /// A table whose every row is entirely empty (`num_cols == 0`, e.g. a
    /// garbage table-region detection on an OCR page) must not reach comrak's
    /// table writer: with zero cells, `format_table_cell` — which is what
    /// emits the mandatory `|---|` delimiter row — never runs, so the "table"
    /// serializes to a single bare "|" line. That is not valid GFM (no
    /// delimiter row) and does not round-trip as a table. Fails without the
    /// `num_cols == 0` guard in `build_table`: output would contain "|".
    #[test]
    fn test_table_with_all_empty_rows_emits_no_malformed_pipe() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_paragraph("Before degenerate table.", vec![], None, None);
        b.push_table_from_cells(&[vec![]], None, None);
        let doc = b.build();
        let out = render(&doc);
        assert!(
            !out.contains('|'),
            "a columnless table must not leak a bare, unmatched pipe; got: {out:?}"
        );
        assert!(
            out.contains("Before degenerate table."),
            "surrounding content must still render; got: {out:?}"
        );
    }

    fn bold_word_doc(words: usize) -> InternalDocument {
        let text = "word ".repeat(words);
        let annotations = (0..words as u32)
            .map(|i| TextAnnotation {
                start: i * 5,
                end: i * 5 + 4,
                kind: AnnotationKind::Bold,
            })
            .collect();
        let mut b = InternalDocumentBuilder::new("test");
        b.push_paragraph(&text, annotations, None, None);
        b.build()
    }

    #[test]
    fn test_many_disjoint_annotations_render_each_span() {
        let out = render(&bold_word_doc(50));
        assert_eq!(out.trim_end(), vec!["**word**"; 50].join(" "));
    }

    /// CPU time of the calling thread, so time the scheduler gives other processes is not counted (GH#3958). ~keep
    #[cfg(unix)]
    #[allow(unsafe_code)]
    fn render_clock() -> std::time::Duration {
        let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: `now` is a live, writable timespec for the whole call. ~keep
        let status = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut now) };
        assert_eq!(status, 0, "the thread CPU clock must be readable");
        std::time::Duration::new(now.tv_sec as u64, now.tv_nsec as u32)
    }

    #[cfg(not(unix))]
    fn render_clock() -> std::time::Duration {
        static ORIGIN: std::sync::OnceLock<web_time::Instant> = std::sync::OnceLock::new();
        ORIGIN.get_or_init(web_time::Instant::now).elapsed()
    }

    /// Annotations of one block are scanned once, not once per annotation (GH#2099). Quadratic
    /// growth makes the large input about 64x slower than the small one; linear growth about 8x.
    /// The floor keeps a fast small run from turning timer noise into a failure. ~keep
    #[test]
    fn test_render_time_scales_linearly_with_annotations_in_one_block() {
        const SMALL: usize = 4_000;
        const LARGE: usize = 32_000;
        let time = |words: usize| {
            let doc = bold_word_doc(words);
            let start = render_clock();
            let out = render(&doc);
            assert!(out.starts_with("**word** **word**"));
            render_clock() - start
        };
        let small = time(SMALL).max(std::time::Duration::from_millis(20));
        let large = time(LARGE);
        assert!(
            large < small * 24,
            "{LARGE} annotations took {large:?} against {small:?} for {SMALL}: growth is superlinear"
        );
    }
    #[test]
    fn should_keep_issue_2123_annotated_math_latex_unescaped() {
        let text = r"From $5 to $10; $\alpha^{2}$ holds.";
        let start = text.find(r"$\alpha").unwrap() as u32;
        let end = start + r"$\alpha^{2}$".len() as u32;
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_paragraph(
            text,
            vec![TextAnnotation {
                start,
                end,
                kind: AnnotationKind::Custom {
                    name: "xberg.math".into(),
                    value: Some("inline".into()),
                },
            }],
            None,
            None,
        );
        let doc = builder.build();
        let arena = comrak::Arena::new();
        let ast = build_comrak_ast(&doc, &arena);
        let math: Vec<_> = ast
            .descendants()
            .filter_map(|node| {
                let data = node.data.borrow();
                if let NodeValue::Math(math) = &data.value {
                    Some((math.literal.clone(), math.display_math))
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(math, vec![(r"\alpha^{2}".into(), false)]);
        assert_eq!(
            crate::rendering::render_markdown(&doc).trim(),
            r"From \$5 to \$10; $\alpha^{2}$ holds."
        );
    }

    #[test]
    fn should_preserve_issue_2123_math_under_bold_and_links_without_consolidation_loss() {
        let text = r"$\alpha$";
        let mut builder = InternalDocumentBuilder::new("test");
        for _ in 0..2 {
            builder.push_paragraph(
                text,
                vec![
                    TextAnnotation {
                        start: 0,
                        end: text.len() as u32,
                        kind: AnnotationKind::math(false),
                    },
                    TextAnnotation {
                        start: 0,
                        end: text.len() as u32,
                        kind: AnnotationKind::Bold,
                    },
                    TextAnnotation {
                        start: 0,
                        end: text.len() as u32,
                        kind: AnnotationKind::Link {
                            url: "https://example.com".into(),
                            title: None,
                        },
                    },
                ],
                None,
                None,
            );
        }
        let doc = builder.build();
        let arena = comrak::Arena::new();
        let ast = build_comrak_ast(&doc, &arena);
        let math: Vec<_> = ast
            .descendants()
            .filter(|node| matches!(node.data.borrow().value, NodeValue::Math(_)))
            .collect();
        assert_eq!(math.len(), 2);
        assert!(
            math.iter()
                .all(|node| matches!(node.parent().unwrap().data.borrow().value, NodeValue::Strong(..)))
        );
        assert_eq!(crate::rendering::render_markdown(&doc).matches(r"\alpha").count(), 2);
        let html = crate::rendering::render_html(&doc);
        assert_eq!(html.matches("data-math-style=\"inline\"").count(), 2);
        assert_eq!(html.matches("<strong>").count(), 2);
        assert_eq!(html.matches("<a href=\"https://example.com\">").count(), 2);
    }

    #[test]
    fn should_keep_issue_2123_adjacent_equations_and_literal_whitespace() {
        let text = "$a  + b$$c\n+d$";
        let first = "$a  + b$".len() as u32;
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_paragraph(
            text,
            vec![
                TextAnnotation {
                    start: 0,
                    end: first,
                    kind: AnnotationKind::math(false),
                },
                TextAnnotation {
                    start: first,
                    end: text.len() as u32,
                    kind: AnnotationKind::math(false),
                },
            ],
            None,
            None,
        );
        let doc = builder.build();
        let arena = comrak::Arena::new();
        let ast = build_comrak_ast(&doc, &arena);
        let literals: Vec<_> = ast
            .descendants()
            .filter_map(|node| match &node.data.borrow().value {
                NodeValue::Math(math) => Some(math.literal.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(literals, ["a  + b", "c\n+d"]);
        assert_eq!(crate::rendering::render_plain(&doc).trim(), text);
    }

    #[test]
    fn should_reject_issue_2123_invalid_math_byte_ranges() {
        for (text, start, end) in [("$x$", 0, 99), ("$x$", 99, 100), ("$x$", 2, 1), ("$α$", 1, 2)] {
            let mut builder = InternalDocumentBuilder::new("test");
            builder.push_paragraph(
                text,
                vec![TextAnnotation {
                    start,
                    end,
                    kind: AnnotationKind::math(false),
                }],
                None,
                None,
            );
            let doc = builder.build();
            let arena = comrak::Arena::new();
            let ast = build_comrak_ast(&doc, &arena);
            assert_eq!(
                ast.descendants()
                    .filter(|node| matches!(node.data.borrow().value, NodeValue::Math(_)))
                    .count(),
                0,
                "invalid byte range {start}..{end} in {text}"
            );
        }
    }

    #[test]
    fn should_leave_issue_2123_unmarked_dollars_and_code_as_prose() {
        let text = r"From $5 to $10 and $x$; $HOME; 5$; $\alpha$";
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_paragraph(text, vec![], None, None);
        builder.push_paragraph(
            "$x$",
            vec![TextAnnotation {
                start: 0,
                end: 3,
                kind: AnnotationKind::Custom {
                    name: "other.math".into(),
                    value: Some("inline".into()),
                },
            }],
            None,
            None,
        );
        builder.push_paragraph(
            "$x$",
            vec![
                TextAnnotation {
                    start: 0,
                    end: 3,
                    kind: AnnotationKind::math(false),
                },
                TextAnnotation {
                    start: 0,
                    end: 3,
                    kind: AnnotationKind::Code,
                },
            ],
            None,
            None,
        );
        builder.push_table_from_cells(&[vec!["From $5 to $10 and $x$".into()]], None, None);
        let doc = builder.build();
        let arena = comrak::Arena::new();
        let ast = build_comrak_ast(&doc, &arena);
        assert_eq!(
            ast.descendants()
                .filter(|node| matches!(node.data.borrow().value, NodeValue::Math(_)))
                .count(),
            0
        );
        let html = crate::rendering::render_html(&doc);
        assert!(!html.contains("data-math-style"));
        assert!(html.contains("From $5 to $10 and $x$"));
        assert!(html.contains(r"$\alpha$"));
    }
    #[test]
    fn should_preserve_issue_2123_math_inside_transparent_annotations() {
        let mut cases = 0;
        for kind in [
            AnnotationKind::Color { value: "red".into() },
            AnnotationKind::FontSize { value: "12pt".into() },
            AnnotationKind::Custom {
                name: "other.annotation".into(),
                value: None,
            },
        ] {
            for (prefix, suffix) in [("", ""), ("π before ", " after")] {
                let math = r"$\alpha  + x$";
                let text = format!("{prefix}{math}{suffix}");
                let start = prefix.len() as u32;
                let end = start + math.len() as u32;
                let mut builder = InternalDocumentBuilder::new("test");
                builder.push_paragraph(
                    &text,
                    vec![
                        TextAnnotation {
                            start,
                            end,
                            kind: AnnotationKind::math(false),
                        },
                        TextAnnotation {
                            start: 0,
                            end: text.len() as u32,
                            kind: kind.clone(),
                        },
                        TextAnnotation {
                            start,
                            end,
                            kind: AnnotationKind::Bold,
                        },
                    ],
                    None,
                    None,
                );
                let doc = builder.build();
                let arena = comrak::Arena::new();
                let ast = build_comrak_ast(&doc, &arena);
                let nodes: Vec<_> = ast
                    .descendants()
                    .filter(|node| matches!(node.data.borrow().value, NodeValue::Math(_)))
                    .collect();
                assert_eq!(nodes.len(), 1, "transparent annotation {kind:?}: {text}");
                if let NodeValue::Math(value) = &nodes[0].data.borrow().value {
                    assert_eq!(value.literal, r"\alpha  + x");
                }
                assert!(matches!(
                    nodes[0].parent().unwrap().data.borrow().value,
                    NodeValue::Strong(..)
                ));
                assert_eq!(
                    crate::rendering::render_markdown(&doc).trim(),
                    format!(r"{prefix}**$\alpha  + x$**{suffix}")
                );
                let html = crate::rendering::render_html(&doc);
                assert_eq!(html.matches("data-math-style=\"inline\"").count(), 1);
                assert_eq!(html.matches("<strong>").count(), 1);
                cases += 1;
            }
        }
        assert_eq!(cases, 6);
    }

    #[test]
    fn should_keep_issue_2123_math_free_transparent_annotation_behavior() {
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_paragraph(
            "plain",
            vec![
                TextAnnotation {
                    start: 0,
                    end: 5,
                    kind: AnnotationKind::Color { value: "red".into() },
                },
                TextAnnotation {
                    start: 0,
                    end: 5,
                    kind: AnnotationKind::Bold,
                },
            ],
            None,
            None,
        );
        assert_eq!(crate::rendering::render_markdown(&builder.build()).trim(), "plain");
    }
    #[test]
    fn should_flatten_issue_2123_transparent_annotation_chains() {
        let text = r"$\alpha  + x$";
        let mut annotations = vec![
            TextAnnotation {
                start: 0,
                end: text.len() as u32,
                kind: AnnotationKind::Color { value: "red".into() }
            };
            5000
        ];
        annotations.push(TextAnnotation {
            start: 0,
            end: text.len() as u32,
            kind: AnnotationKind::math(false),
        });
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_paragraph(text, annotations, None, None);
        let doc = builder.build();
        assert_eq!(crate::rendering::render_markdown(&doc).trim(), r"$\alpha  + x$");
        assert_eq!(
            crate::rendering::render_html(&doc)
                .matches("data-math-style=\"inline\"")
                .count(),
            1
        );
    }

    fn math_span(text: &str, span: &str) -> TextAnnotation {
        let start = text.find(span).unwrap() as u32;
        TextAnnotation {
            start,
            end: start + span.len() as u32,
            kind: AnnotationKind::math(span.starts_with("$$")),
        }
    }

    fn push_math_paragraph(builder: &mut InternalDocumentBuilder, text: &str, spans: &[&str]) {
        let annotations = spans.iter().map(|span| math_span(text, span)).collect();
        builder.push_paragraph(text, annotations, None, None);
    }

    /// The literal of every code span, code block and math node in `markdown`, failing on any
    /// raw HTML, link or image a reader would see. The TeX of escaped dollar math is unescaped.
    fn literals(markdown: &str, options: &Options) -> Vec<String> {
        let arena = comrak::Arena::new();
        comrak::parse_document(&arena, markdown, options)
            .descendants()
            .filter_map(|node| match &node.data.borrow().value {
                NodeValue::Code(code) => Some(code.literal.clone()),
                NodeValue::CodeBlock(block) => Some(block.literal.trim_end().to_string()),
                NodeValue::Math(math)
                    if math.dollar_math && !crate::rendering::common::markdown_math_is_unescaped(math) =>
                {
                    Some(crate::rendering::common::unescape_markdown_text(&math.literal))
                }
                NodeValue::Math(math) => Some(math.literal.clone()),
                value @ (NodeValue::HtmlInline(_)
                | NodeValue::HtmlBlock(_)
                | NodeValue::Link(_)
                | NodeValue::Image(_)) => panic!("{value:?} in: {markdown}"),
                _ => None,
            })
            .collect()
    }

    /// Re-parse `markdown` as plain CommonMark, which must show no HTML, as xberg's own options
    /// read it, and with dollar math only, the way remark-math reads it.
    fn assert_literals(markdown: &str, expected: &[&str]) {
        // Comrak 1.0 reads CRLF in block content as LF, so a re-read literal never holds a CR before an LF.
        let expected: Vec<String> = expected.iter().map(|literal| literal.replace("\r\n", "\n")).collect();
        assert_no_html(markdown, &Options::default());
        assert_eq!(
            literals(markdown, &crate::rendering::markdown::comrak_options()),
            expected,
            "{markdown}"
        );
        let mut dollars = Options::default();
        dollars.extension.math_dollars = true;
        assert_eq!(literals(markdown, &dollars), expected, "{markdown}");
    }

    fn assert_no_html(markdown: &str, options: &Options) {
        literals(markdown, options);
    }

    fn code_annotation(text: &str, span: &str) -> TextAnnotation {
        let start = text.find(span).unwrap() as u32;
        TextAnnotation {
            start,
            end: start + span.len() as u32,
            kind: AnnotationKind::Code,
        }
    }

    /// The TeX of the one math node in `markdown`, read with each reader, failing on any raw HTML.
    fn only_math_literal(markdown: &str) -> String {
        let mut dollars = Options::default();
        dollars.extension.math_dollars = true;
        let mut read = Vec::new();
        for options in [crate::rendering::markdown::comrak_options(), dollars] {
            let maths: Vec<_> = literals(markdown, &options);
            assert_eq!(maths.len(), 1, "{markdown}");
            read.push(maths[0].clone());
        }
        assert_eq!(read[0], read[1], "{markdown}");
        read.remove(0)
    }

    fn without_whitespace(text: &str) -> String {
        text.split_whitespace().collect()
    }

    #[test]
    fn should_write_non_ascii_math_in_inline_and_display_form() {
        let mut builder = InternalDocumentBuilder::new("test");
        push_math_paragraph(&mut builder, "Let $α+β$ hold ∑.", &["$α+β$"]);
        push_math_paragraph(&mut builder, "Then $$∑ α<β$$ holds.", &["$$∑ α<β$$"]);
        push_math_paragraph(&mut builder, "And $x<αy$ too.", &["$x<αy$"]);
        builder.push_formula("α+β\nγ", None, None);
        let markdown = crate::rendering::render_markdown(&builder.build());
        assert_eq!(
            markdown,
            "Let $α+β$ hold ∑.\n\nThen $$∑ α<β$$ holds.\n\nAnd $x<αy$ too.\n\n$$\nα+β\nγ\n$$\n"
        );
    }

    #[test]
    fn should_not_let_display_math_open_an_html_block() {
        let openers = [
            "<script",
            "<pre",
            "<style",
            "<textarea",
            "<!--",
            "</div",
            "<div",
            "<?php",
            "<![CDATA[",
            "<!DOCTYPE",
            "<p",
            "<table",
            "<ul",
            "<section",
            "<h1",
        ];
        for tex in openers
            .iter()
            .flat_map(|opener| [format!("a\n{opener}\nb"), format!("{opener}\nb")])
        {
            let mut builder = InternalDocumentBuilder::new("test");
            builder.push_formula(&tex, None, None);
            let markdown = crate::rendering::render_markdown(&builder.build());
            assert_no_html(&markdown, &Options::default());
            assert_eq!(
                without_whitespace(&only_math_literal(&markdown)),
                without_whitespace(&tex),
                "{markdown}"
            );
        }
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_formula("a\n<script\nb", None, None);
        assert_eq!(
            crate::rendering::render_markdown(&builder.build()),
            "$$\na\n< script\nb\n$$\n"
        );
    }

    #[test]
    fn should_not_let_display_math_open_an_html_block_inside_a_container() {
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_quote_start();
        builder.push_formula("α\n<div\nβ", None, None);
        builder.push_quote_end();
        builder.push_list(false);
        builder.push_list_item("item", false, vec![], None, None);
        builder.push_formula("α\n<script\nβ", None, None);
        builder.end_list();
        let markdown = crate::rendering::render_markdown(&builder.build());
        assert_no_html(&markdown, &Options::default());
        assert!(markdown.contains("> $$α \\<div β$$"), "{markdown}");
        assert!(markdown.contains("  $$α \\<script β$$"), "{markdown}");
    }

    #[test]
    fn should_write_math_as_dollar_math() {
        let mut builder = InternalDocumentBuilder::new("test");
        push_math_paragraph(&mut builder, r"Let $a<b$ and $$x^2$$ hold.", &["$a<b$", "$$x^2$$"]);
        push_math_paragraph(&mut builder, r"$$\sum_i x_i$$", &[r"$$\sum_i x_i$$"]);
        builder.push_formula("y = x", None, None);
        let markdown = crate::rendering::render_markdown(&builder.build());
        assert_eq!(
            markdown,
            "Let $a\\<b$ and $$x^2$$ hold.\n\n$$\n\\sum_i x_i\n$$\n\n$$\ny = x\n$$\n"
        );
        assert!(!markdown.contains("```math"), "{markdown}");
    }

    #[test]
    fn should_write_display_math_inside_prose_as_one_line_dollars() {
        let mut builder = InternalDocumentBuilder::new("test");
        push_math_paragraph(&mut builder, r"Then $$x^2$$ holds.", &["$$x^2$$"]);
        let markdown = crate::rendering::render_markdown(&builder.build());
        assert_eq!(markdown, "Then $$x^2$$ holds.\n");
    }

    #[test]
    fn should_keep_dollars_and_blank_lines_in_tex_inside_one_math_block() {
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_formula("a \\$5 + $b$\n\nc \\", None, None);
        let markdown = crate::rendering::render_markdown(&builder.build());
        assert_eq!(markdown, "$$\na \\$5 + \\$b\\$\nc \\\n$$\n");
        let arena = comrak::Arena::new();
        let root = comrak::parse_document(&arena, &markdown, &crate::rendering::markdown::comrak_options());
        let math: Vec<_> = root
            .descendants()
            .filter_map(|node| match &node.data.borrow().value {
                NodeValue::Math(math) => Some(math.display_math),
                _ => None,
            })
            .collect();
        assert_eq!(math, vec![true], "{markdown}");
    }

    #[test]
    fn should_write_tex_with_a_block_marker_line_on_one_line() {
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_formula("a\n- b\n> c", None, None);
        builder.push_formula("a % note\n- b", None, None);
        builder.push_formula("a % note\nb", None, None);
        let markdown = crate::rendering::render_markdown(&builder.build());
        assert_eq!(
            markdown,
            "$$a - b > c$$\n\n```math\na % note\n- b\n```\n\n$$\na % note\nb\n$$\n"
        );
    }

    /// `finish_markdown` drops the backslash of `\_` and its like across the whole output, so a `$$`
    /// block must come through it with its TeX unchanged.
    #[test]
    fn should_keep_backslash_escapes_in_block_tex_in_both_escape_modes() {
        let tex = "\\text{a\\_b} \\[ x \\] \\* \\=\n\\( y \\) \\- \\#";
        for escape_markdown in [true, false] {
            let mut builder = InternalDocumentBuilder::new("test");
            builder.push_formula(tex, None, None);
            let mut doc = builder.build();
            doc.escape_markdown = escape_markdown;
            let markdown = crate::rendering::render_markdown(&doc);
            assert_eq!(
                markdown,
                format!("$$\n{tex}\n$$\n"),
                "escape_markdown={escape_markdown}"
            );
            assert_eq!(
                block_tex(&markdown),
                Some(tex.to_string()),
                "escape_markdown={escape_markdown}"
            );
        }
    }

    /// A TeX line that the unescape pass would turn into a setext underline, list item or heading.
    #[test]
    fn should_not_let_the_unescape_pass_turn_a_block_tex_line_into_a_block_marker() {
        for (escape_markdown, tex) in [
            (true, "a\n\\=\\=\\="),
            (true, "a\n\\* b"),
            (true, "a\n\\#. b"),
            (true, "a\n\\#\\. b"),
            (false, "a\n\\- b\n\\# c"),
            (true, "a % note\n\\#. b"),
            (false, "a % note\n\\#. b"),
        ] {
            let mut builder = InternalDocumentBuilder::new("test");
            builder.push_formula(tex, None, None);
            let markdown = render_escaped(builder, escape_markdown);
            assert_eq!(markdown, format!("$$\n{tex}\n$$\n"), "{tex:?}");
            assert_eq!(block_tex(&markdown), Some(tex.to_string()), "{tex:?}");
        }
    }

    /// The TeX a reader recovers from a `$$` block: its one math literal, less the delimiter lines' newlines.
    fn block_tex(markdown: &str) -> Option<String> {
        let literal = only_math_literal(markdown);
        literal.strip_prefix('\n')?.strip_suffix('\n').map(str::to_string)
    }

    fn render_escaped(builder: InternalDocumentBuilder, escape_markdown: bool) -> String {
        let mut doc = builder.build();
        doc.escape_markdown = escape_markdown;
        crate::rendering::render_markdown(&doc)
    }

    /// TeX with a backtick, or a `%` comment in a list item, is written in a `math` fence, which the
    /// unescape pass must leave alone too, also where a list item's prefix indents the fence's lines.
    #[test]
    fn should_keep_backslash_escapes_and_line_starts_in_a_math_fence() {
        let tex = "a`b \\_c\n\\#. d \\[e\\]";
        for escape_markdown in [true, false] {
            let mut builder = InternalDocumentBuilder::new("test");
            builder.push_formula(tex, None, None);
            builder.push_list(false);
            builder.push_list_item("item", false, vec![], None, None);
            builder.push_formula(tex, None, None);
            builder.push_formula("a % note\n\\#. b", None, None);
            builder.end_list();
            let markdown = render_escaped(builder, escape_markdown);
            assert!(
                markdown.starts_with("```math\na`b \\_c\n\\#. d \\[e\\]\n```\n"),
                "escape_markdown={escape_markdown}: {markdown}"
            );
            assert!(
                markdown.contains("\n  ```math\n  a`b \\_c\n  \\#. d \\[e\\]\n  ```"),
                "escape_markdown={escape_markdown}: {markdown}"
            );
            assert!(
                markdown.contains("\n  ```math\n  a % note\n  \\#. b\n  ```"),
                "escape_markdown={escape_markdown}: {markdown}"
            );
        }
    }

    /// `finish_markdown` also drops whole `<!-- ... -->` lines, which a code block must keep.
    #[test]
    fn should_keep_backslash_escapes_and_comment_lines_in_code_spans_and_code_blocks() {
        let text = "see a\\_b\\*c\\-d here";
        for escape_markdown in [true, false] {
            let mut builder = InternalDocumentBuilder::new("test");
            builder.push_paragraph(text, vec![code_annotation(text, "a\\_b\\*c\\-d")], None, None);
            // The literal ends in a newline, as a parsed code block's does.
            builder.push_code("x = a\\_b\n<!-- y -->\n\\* y\n\\#. z\n", None, None, None);
            let markdown = render_escaped(builder, escape_markdown);
            assert_eq!(
                markdown, "see `a\\_b\\*c\\-d` here\n\n```\nx = a\\_b\n<!-- y -->\n\\* y\n\\#. z\n```\n",
                "escape_markdown={escape_markdown}"
            );
        }
    }

    /// The markers sit around a code span at a line start, and comrak still leaves the `-` and the
    /// digit's `.` after it unescaped, as it does with no marker there.
    #[test]
    fn should_mark_a_code_span_at_a_line_start_without_changing_the_text_after_it() {
        let text = "a-b +c 1. d";
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_paragraph(text, vec![code_annotation(text, "a")], None, None);
        builder.push_list(false);
        builder.push_list_item(text, false, vec![code_annotation(text, "a")], None, None);
        builder.end_list();
        let doc = builder.build();
        let arena = comrak::Arena::new();
        let root = build_comrak_ast(&doc, &arena);
        keep_code_literal(root, &arena, true);
        let mut raw = String::new();
        format_commonmark(root, &Options::default(), &mut raw).unwrap();
        assert_eq!(
            raw,
            "\u{FDD0}`a`\u{FDD1}-b +c 1. d\n\n- \u{FDD0}`a`\u{FDD1}-b +c 1. d\n"
        );
    }

    /// Document text holding the characters that mark a literal span has them written as U+FFFD, so the
    /// spans around them keep their ends.
    #[test]
    fn should_write_span_markers_in_document_text_as_the_replacement_character() {
        const R: char = char::REPLACEMENT_CHARACTER;
        let text = "p\u{FDD1} c\u{FDD0}\\_d link\u{FDD1} end";
        let link = TextAnnotation {
            start: text.find("link").unwrap() as u32,
            end: text.find(" end").unwrap() as u32,
            kind: AnnotationKind::Link {
                url: "https://e.x/\u{FDD0}".to_string(),
                title: Some("t\u{FDD1}".to_string()),
            },
        };
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_heading(1, "H\u{FDD0}x\u{FDD1}", None, None);
        builder.push_paragraph(text, vec![code_annotation(text, "c\u{FDD0}\\_d"), link], None, None);
        builder.push_raw_block("html", "<div>r\u{FDD0}</div>", None);
        let image = crate::types::ExtractedImage {
            source_path: Some("pic\u{FDD0}.png".to_string()),
            description: Some("alt\u{FDD1}".to_string()),
            ..Default::default()
        };
        builder.push_image(None, image, None, None);
        builder.push_code("a\u{FDD1}\\_b\n<!-- c -->\n", Some("py\u{FDD0}"), None, None);
        builder.push_formula("a\u{FDD1}\\_b\nc \\[d\\]", None, None);
        builder.push_admonition("note", Some("T\u{FDD1}"), None);
        builder.push_citation("cite\u{FDD0}", "k\u{FDD1}", None);
        let markdown = render_escaped(builder, true);
        assert!(!markdown.contains(['\u{FDD0}', '\u{FDD1}']), "{markdown}");
        for expected in [
            format!("# H{R}x{R}\n"),
            format!("p{R} `c{R}\\_d` [link{R}](https://e.x/{R} \"t{R}\") end"),
            format!("<div>r{R}</div>"),
            format!("![alt{R}](pic{R}.png)"),
            format!("```py{R}\na{R}\\_b\n<!-- c -->\n```"),
            format!("$$\na{R}\\_b\nc \\[d\\]\n$$"),
            format!("T{R}"),
            format!("[^k{R}]:\n    cite{R}"),
        ] {
            assert!(markdown.contains(&expected), "{expected:?} in {markdown}");
        }
    }

    /// comrak skips a `\r` only before `\n`, so a closer between them would add a line.
    #[test]
    fn should_add_no_line_to_a_crlf_code_block() {
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_code("crlf\r\nline\r\n", None, None, None);
        builder.push_quote_start();
        builder.push_code("crlf\r\nline\r\n", None, None, None);
        builder.push_quote_end();
        builder.push_list(false);
        builder.push_list_item("item", false, vec![], None, None);
        builder.push_code("crlf\r\nline\r\n", None, None, None);
        builder.end_list();
        builder.push_formula("a`b\r\nc\r\n", None, None);
        let markdown = render_escaped(builder, true);
        for expected in [
            "```\ncrlf\nline\n```\n",
            "> ```\n> crlf\n> line\n> ```\n",
            "  ```\n  crlf\n  line\n  ```\n",
            "```math\na`b\nc\n```\n",
        ] {
            assert!(markdown.contains(expected), "{expected:?} in {markdown:?}");
        }
    }

    #[test]
    fn should_keep_the_blank_line_runs_of_a_code_block() {
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_code("a\n\n\n\nb\n", None, None, None);
        assert_eq!(render_escaped(builder, true), "```\na\n\n\n\nb\n```\n");
    }

    /// comrak pads a code span that starts or ends with a backtick, which a marker inside the span would hide.
    #[test]
    fn should_pad_a_marked_code_span_that_starts_with_a_backtick() {
        let text = "x `a y";
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_paragraph(text, vec![code_annotation(text, "`a")], None, None);
        assert_eq!(render_escaped(builder, true), "x `` `a `` y\n");
    }

    #[test]
    fn should_write_container_display_math_on_one_line_unless_a_comment_needs_the_breaks() {
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_quote_start();
        builder.push_formula("a\nb", None, None);
        builder.push_formula("a % note\nb", None, None);
        builder.push_formula("a \\% 5\nb", None, None);
        builder.push_formula("x \\", None, None);
        builder.push_quote_end();
        builder.push_list(false);
        builder.push_list_item("item", false, vec![], None, None);
        builder.push_formula("x \\", None, None);
        builder.push_formula("p % q\nr", None, None);
        builder.end_list();
        let markdown = crate::rendering::render_markdown(&builder.build());
        assert!(markdown.contains("> $$a b$$"), "{markdown}");
        assert!(markdown.contains("> ```math\n> a % note\n> b\n> ```"), "{markdown}");
        assert!(markdown.contains("> $$a \\\\% 5 b$$"), "{markdown}");
        assert!(markdown.contains("> $$x \\ $$"), "{markdown}");
        assert!(markdown.contains("  $$x \\ $$"), "{markdown}");
        assert!(markdown.contains("  ```math\n  p % q\n  r\n  ```"), "{markdown}");
    }

    #[test]
    fn should_not_let_inline_math_open_a_tag_closed_by_the_prose() {
        let mut builder = InternalDocumentBuilder::new("test");
        let span = "$<img src=x$";
        push_math_paragraph(&mut builder, &format!("{span} onerror=alert(1) >"), &[span]);
        let markdown = crate::rendering::render_markdown(&builder.build());
        assert_eq!(markdown, "$\\<img src=x$ onerror=alert(1) \\>\n");
        assert_no_html(&markdown, &Options::default());
    }

    #[test]
    fn should_handle_comments_on_block_marker_lines_and_cr_separated_lines_in_a_quote() {
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_formula("a\n- b % c", None, None);
        builder.push_formula("> a % c\nb", None, None);
        builder.push_formula("# a % c\nb", None, None);
        builder.push_quote_start();
        builder.push_formula("a\r% c\rb", None, None);
        builder.push_quote_end();
        let markdown = crate::rendering::render_markdown(&builder.build());
        assert!(
            markdown
                .starts_with("```math\na\n- b % c\n```\n\n```math\n> a % c\nb\n```\n\n```math\n# a % c\nb\n```\n\n"),
            "{markdown}"
        );
        assert!(markdown.ends_with("> ```math\n> a\n> % c\n> b\n> ```\n"), "{markdown}");
    }

    #[test]
    fn should_drop_a_tex_comment_instead_of_joining_a_line_into_it() {
        let mut builder = InternalDocumentBuilder::new("test");
        push_math_paragraph(&mut builder, "Let $a % c\nb \\% d$ hold.", &["$a % c\nb \\% d$"]);
        let markdown = crate::rendering::render_markdown(&builder.build());
        assert_eq!(markdown, "Let $a b \\\\% d$ hold.\n");
    }

    #[test]
    fn should_escape_currency_beside_math_and_escape_an_inline_angle_bracket() {
        let mut builder = InternalDocumentBuilder::new("test");
        push_math_paragraph(&mut builder, "Cost $5 or $7 and $a<b$.", &["$a<b$"]);
        let markdown = crate::rendering::render_markdown(&builder.build());
        assert_eq!(markdown, "Cost \\$5 or \\$7 and $a\\<b$.\n");
    }

    #[test]
    fn should_keep_hostile_math_inside_code_spans_and_fences() {
        let mut builder = InternalDocumentBuilder::new("test");
        for tex in [
            "<img src=x onerror=alert(1)>",
            "<https://x>",
            "x\n\n<img src=x>",
            "a`$<img src=x>",
        ] {
            let span = format!("${tex}$");
            push_math_paragraph(&mut builder, &format!("See {span} here"), &[span.as_str()]);
        }
        builder.push_formula("<script>\nalert(1)\n</script>", None, None);
        builder.push_formula("a\n```\n<b>", None, None);
        let doc = builder.build();

        let markdown = crate::rendering::render_markdown(&doc);
        assert_literals(
            &markdown,
            &[
                "<img src=x onerror=alert(1)>",
                "<https://x>",
                "x <img src=x>",
                "a`$<img src=x>",
                "\n< script>\nalert(1)\n< /script>\n",
                "a\n```\n<b>",
            ],
        );
        assert!(markdown.contains("See ``a`$<img src=x>`` here"), "{markdown}");
        assert!(markdown.contains("````math\na\n```\n<b>\n````"), "{markdown}");

        let html = crate::rendering::render_html(&doc);
        assert!(
            html.contains(r#"<span data-math-style="inline">&lt;img src=x onerror=alert(1)&gt;</span>"#),
            "{html}"
        );
        assert!(
            html.contains(r#"<span data-math-style="display">&lt;script&gt;"#),
            "{html}"
        );
    }

    #[test]
    fn should_end_a_run_of_raw_blocks_before_the_next_block() {
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_paragraph("Intro.", vec![], None, None);
        builder.push_raw_block("html", "<div class=\"note\">", None);
        builder.push_raw_block("html", "Raw HTML block", None);
        builder.push_raw_block("html", "</div>", None);
        builder.push_heading(1, "Heading", None, None);
        builder.push_raw_block("jsx", "<Badge />", None);
        builder.push_list(false);
        builder.push_list_item("item", false, vec![], None, None);
        builder.end_list();

        let markdown = crate::rendering::render_markdown(&builder.build());
        assert_eq!(
            markdown,
            "Intro.\n\n<div class=\"note\">\nRaw HTML block\n</div>\n\n# Heading\n\n<Badge />\n\n- item\n"
        );
    }

    #[test]
    fn should_render_a_long_run_of_raw_blocks_in_linear_time() {
        // A long HTML block reaches the renderer one raw block per line
        let mut builder = InternalDocumentBuilder::new("test");
        for _ in 0..20_000 {
            builder.push_raw_block("html", "<td>cell</td>", None);
        }
        let markdown = crate::rendering::render_markdown(&builder.build());
        assert_eq!(markdown.matches("<td>cell</td>\n").count(), 20_000);
    }

    #[test]
    fn should_keep_line_breaks_from_ending_code() {
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_quote_start();
        builder.push_formula("x\r<img src=x onerror=alert(1)>", None, None);
        builder.push_code("a\r\n```\r<img src=x>", None, None, None);
        builder.push_quote_end();
        builder.push_code("b", Some("x`\r~~~\r<img src=x>"), None, None);
        builder.push_list(false);
        builder.push_list_item("item", false, vec![], None, None);
        builder.push_formula("y\r<img src=x>", None, None);
        builder.end_list();

        let markdown = crate::rendering::render_markdown(&builder.build());
        assert_literals(
            &markdown,
            &[
                "x <img src=x onerror=alert(1)>",
                "a\r\n```\n<img src=x>",
                "b",
                "y <img src=x>",
            ],
        );
    }

    #[test]
    fn should_write_prose_tabs_as_spaces_and_leave_code_alone() {
        let mut builder = InternalDocumentBuilder::new("test");
        let text = "Tab\there and `&#2;`<img src=x>";
        let annotation = code_annotation(text, "`&#2;`<img src=x>");
        builder.push_paragraph(text, vec![annotation], None, None);
        builder.push_code("``&#2;`\n<img src=x>", None, None, None);

        let markdown = crate::rendering::render_markdown(&builder.build());
        assert_literals(&markdown, &["`&#2;`<img src=x>", "``&#2;`\n<img src=x>"]);
        assert!(markdown.starts_with("Tab here and "), "{markdown}");
    }

    #[test]
    fn should_not_strip_an_arxiv_watermark_from_a_line_holding_code() {
        let mut builder = InternalDocumentBuilder::new("pdf");
        builder.push_paragraph("Notes.", vec![], None, None);
        builder.push_code("arXiv:2301.00001v1\n<img src=x>", None, None, None);
        let markdown = crate::rendering::render_markdown(&builder.build());
        assert_literals(&markdown, &["arXiv:2301.00001v1\n<img src=x>"]);

        let mut builder = InternalDocumentBuilder::new("pdf");
        builder.push_quote_start();
        builder.push_code("w1. w2 w3 w4 w5 w6 w7 w8 w9\narXiv:2301.00001v1", None, None, None);
        builder.push_code("<img src=x>", None, None, None);
        builder.push_quote_end();
        let markdown = crate::rendering::render_markdown(&builder.build());
        assert_literals(
            &markdown,
            &["w1. w2 w3 w4 w5 w6 w7 w8 w9\narXiv:2301.00001v1", "<img src=x>"],
        );
    }

    #[test]
    fn should_strip_an_arxiv_watermark_without_joining_the_next_block() {
        let watermark = "$5. arXiv:2301.00001v1 [cs.CL] 9 Jan 2024";
        let mut builder = InternalDocumentBuilder::new("pdf");
        builder.push_paragraph(watermark, vec![], None, None);
        push_math_paragraph(&mut builder, "Let $x^2$ hold.", &["$x^2$"]);
        let markdown = crate::rendering::render_markdown(&builder.build());
        assert_eq!(markdown, "$5.\n\nLet $x^2$ hold.\n");

        let mut builder = InternalDocumentBuilder::new("pdf");
        builder.push_paragraph(watermark, vec![], None, None);
        builder.push_list(false);
        builder.push_list_item("item", false, vec![], None, None);
        let text = "b c$<img src=x onerror=alert(1)>";
        let annotation = code_annotation(text, "c$<img src=x onerror=alert(1)>");
        builder.push_paragraph(text, vec![annotation], None, None);
        builder.end_list();
        let markdown = crate::rendering::render_markdown(&builder.build());
        assert_literals(&markdown, &["c$<img src=x onerror=alert(1)>"]);
        assert!(markdown.starts_with("$5.\n\n- item"), "{markdown}");
    }

    #[test]
    fn should_escape_prose_dollars_beside_code_holding_a_dollar() {
        let mut builder = InternalDocumentBuilder::new("test");
        for (text, span) in [
            (
                "p $b$x`y$<img src=x onerror=alert(1)>$",
                "$x`y$<img src=x onerror=alert(1)>$",
            ),
            (
                "see $$q $a$$<img src=x onerror=alert(1)>$",
                "$a$$<img src=x onerror=alert(1)>$",
            ),
            (
                r"p $b\$x$<img src=x onerror=alert(1)>$",
                "$x$<img src=x onerror=alert(1)>$",
            ),
            ("Costs $5 and $x^2$.", "$x^2$"),
        ] {
            push_math_paragraph(&mut builder, text, &[span]);
        }
        let text = "$x$5 then a$<img src=x>";
        let annotations = vec![
            TextAnnotation {
                start: 0,
                end: 3,
                kind: AnnotationKind::math(false),
            },
            code_annotation(text, "a$<img src=x>"),
        ];
        builder.push_paragraph(text, annotations, None, None);
        builder.push_list(false);
        builder.push_list_item("Pay $a", false, vec![], None, None);
        let text = "b c$<img src=x onerror=alert(1)>";
        let annotation = code_annotation(text, "c$<img src=x onerror=alert(1)>");
        builder.push_paragraph(text, vec![annotation], None, None);
        builder.end_list();

        let markdown = crate::rendering::render_markdown(&builder.build());
        assert_literals(
            &markdown,
            &[
                "x`y$<img src=x onerror=alert(1)>",
                "a\\$\\$<img src=x onerror=alert(1)>",
                "x\\$<img src=x onerror=alert(1)>",
                "x^2",
                "x",
                "a$<img src=x>",
                "c$<img src=x onerror=alert(1)>",
            ],
        );
        assert!(markdown.contains(r"Costs \$5 and $x^2$."), "{markdown}");
    }

    #[test]
    fn should_escape_each_prose_dollar_once_beside_many_code_spans() {
        let mut builder = InternalDocumentBuilder::new("test");
        let text = "a $1 x$ b $2 y$ c $3";
        let annotations = vec![code_annotation(text, "x$"), code_annotation(text, "y$")];
        builder.push_paragraph(text, annotations, None, None);
        let markdown = crate::rendering::render_markdown(&builder.build());
        assert_literals(&markdown, &["x$", "y$"]);
        assert!(markdown.contains(r"a \$1 `x$` b \$2 `y$` c \$3"), "{markdown}");
    }

    #[test]
    fn should_merge_adjacent_code_spans() {
        let mut builder = InternalDocumentBuilder::new("test");
        let text = "ac`<img src=x>";
        let annotations = vec![
            TextAnnotation {
                start: 0,
                end: 1,
                kind: AnnotationKind::Code,
            },
            code_annotation(text, "c`<img src=x>"),
        ];
        builder.push_paragraph(text, annotations, None, None);
        let text = "a$c`<img src=x>$";
        let mut annotations = vec![code_annotation(text, "a")];
        annotations.push(TextAnnotation {
            start: 1,
            end: text.len() as u32,
            kind: AnnotationKind::math(false),
        });
        builder.push_paragraph(text, annotations, None, None);
        // comrak writes a Strong nested in a Strong with no delimiter, in either nesting order.
        let text = "ac`<img src=x>";
        let span = |start: u32, end: usize, kind: AnnotationKind| TextAnnotation {
            start,
            end: end as u32,
            kind,
        };
        let annotations = vec![
            span(0, text.len(), AnnotationKind::Bold),
            span(0, 1, AnnotationKind::Code),
            span(1, text.len(), AnnotationKind::Bold),
            span(1, text.len(), AnnotationKind::Code),
        ];
        builder.push_paragraph(text, annotations, None, None);
        let annotations = vec![
            span(0, text.len(), AnnotationKind::Bold),
            span(0, 1, AnnotationKind::Bold),
            span(0, 1, AnnotationKind::Code),
            span(1, text.len(), AnnotationKind::Code),
        ];
        builder.push_paragraph(text, annotations, None, None);

        let markdown = crate::rendering::render_markdown(&builder.build());
        assert_literals(
            &markdown,
            &["ac`<img src=x>", "ac`<img src=x>", "ac`<img src=x>", "ac`<img src=x>"],
        );
    }

    #[test]
    fn should_drop_empty_math_and_code() {
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_paragraph("text", vec![], None, None);
        builder.push_formula(" ", None, None);
        push_math_paragraph(&mut builder, "a $ $ b", &["$ $"]);
        let text = "c \u{1} d";
        builder.push_paragraph(text, vec![code_annotation(text, "\u{1}")], None, None);
        assert_eq!(
            crate::rendering::render_markdown(&builder.build()),
            "text\n\na  b\n\nc  d\n"
        );
    }

    #[test]
    fn should_not_write_a_list_tight_when_an_empty_item_follows_a_paragraph() {
        // The empty item cannot interrupt the paragraph, so the lines would merge into it.
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_list(false);
        builder.push_list_item("$", false, vec![], None, None);
        builder.push_list(true);
        builder.push_list_item("", true, vec![], None, None);
        let text = "$$a<!-->$$";
        builder.push_list_item(text, true, vec![math_span(text, text)], None, None);
        builder.end_list();
        builder.end_list();
        assert_literals(&crate::rendering::render_markdown(&builder.build()), &["a<!-->"]);
    }

    #[test]
    fn should_not_write_a_paragraph_after_a_table_in_a_tight_item() {
        // It would be read as a row of the table.
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_list(false);
        builder.push_list_item("", false, vec![], None, None);
        builder.push_table_from_cells(&[vec![String::new(), String::new()]], None, None);
        let text = "$|$<x r=)>";
        let annotations = vec![math_span(text, "$|$"), code_annotation(text, "<x r=)>")];
        builder.push_paragraph(text, annotations, None, None);
        builder.end_list();
        assert_literals(&crate::rendering::render_markdown(&builder.build()), &["|", "<x r=)>"]);
    }

    #[test]
    fn should_keep_an_item_blank_led_text_from_moving_its_content_column() {
        // A reader puts the content column after the marker's spaces, comrak indents by the marker.
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_list(true);
        builder.push_list_item(" $", true, vec![], None, None);
        builder.push_formula(">", None, None);
        builder.push_paragraph("1", vec![], None, None);
        builder.push_list_item("", true, vec![], None, None);
        builder.push_paragraph("$-", vec![], None, None);
        builder.push_list_item("", true, vec![], None, None);
        push_math_paragraph(&mut builder, "$$>$<t>$$$", &["$$>$<t>$$"]);
        builder.end_list();
        assert_literals(&crate::rendering::render_markdown(&builder.build()), &[">", ">\\$<t>"]);

        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_list(false);
        builder.push_list_item(" $", false, vec![], None, None);
        builder.push_list(true);
        builder.push_list_item("\n$", true, vec![], None, None);
        builder.push_code("", Some("`<x>"), None, None);
        builder.end_list();
        builder.end_list();
        let markdown = crate::rendering::render_markdown(&builder.build());
        assert_literals(&markdown, &[""]);
        assert!(markdown.starts_with("- $\n  1. $\n"), "{markdown}");
    }

    #[test]
    fn should_keep_an_empty_texted_item_s_blocks_inside_it() {
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_list(true);
        builder.push_list_item("", true, vec![], None, None);
        builder.push_paragraph("x", vec![], None, None);
        builder.push_code("y", None, None, None);
        builder.push_list_item("z", true, vec![], None, None);
        builder.end_list();
        let markdown = crate::rendering::render_markdown(&builder.build());
        assert_literals(&markdown, &["y"]);
        assert_eq!(markdown, "1. x\n   \n   ```\n   y\n   ```\n\n2. z\n");
        let arena = comrak::Arena::new();
        let root = comrak::parse_document(&arena, &markdown, &crate::rendering::markdown::comrak_options());
        let item = root.first_child().and_then(|list| list.first_child()).unwrap();
        assert_eq!(item.children().count(), 2, "{markdown}");
    }

    #[test]
    fn should_write_an_ordinary_list_tight() {
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_list(false);
        builder.push_list_item("Alpha", false, vec![], None, None);
        builder.push_list_item("Beta", false, vec![], None, None);
        builder.end_list();
        builder.push_paragraph("Then", vec![], None, None);
        builder.push_list(true);
        builder.push_list_item("One", true, vec![], None, None);
        builder.push_list(false);
        builder.push_list_item("Nested", false, vec![], None, None);
        builder.end_list();
        builder.push_list_item("Two", true, vec![], None, None);
        builder.end_list();
        assert_eq!(
            crate::rendering::render_markdown(&builder.build()),
            "- Alpha\n- Beta\n\nThen\n\n1. One\n   - Nested\n2. Two\n"
        );
    }
    #[test]
    fn should_preserve_literal_blank_lines_between_raw_fragments() {
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_raw_block("html", "<pre>first\n\n", None);
        builder.push_raw_block("html", "second</pre>", None);
        let markdown = crate::rendering::render_markdown(&builder.build());
        assert!(markdown.contains("<pre>first\n\nsecond</pre>"), "got: {markdown:?}");
    }

    #[test]
    fn should_preserve_raw_unicode_and_source_newlines_before_the_next_block() {
        for first_newlines in 0..=3 {
            for last_newlines in 0..=3 {
                let first = format!("<pre>α{}", "\n".repeat(first_newlines));
                let last = format!("β</pre>{}", "\n".repeat(last_newlines));
                let mut builder = InternalDocumentBuilder::new("test");
                builder.push_raw_block("html", &first, None);
                builder.push_raw_block("html", &last, None);
                builder.push_heading(1, "After", None, None);
                let doc = builder.build();
                let arena = comrak::Arena::new();
                let root = build_comrak_ast(&doc, &arena);
                let raw = root.first_child().expect("raw block");
                let separator = if first_newlines == 0 { "\n" } else { "" };
                assert!(
                    matches!(
                        &raw.data.borrow().value,
                        NodeValue::Raw(text) if text == &format!("{first}{separator}{last}\n\n")
                    ),
                    "source newlines: first={first_newlines}, last={last_newlines}"
                );
                let markdown = crate::rendering::render_markdown(&doc);
                let normalized_newlines = "\n".repeat(first_newlines.clamp(1, 2));
                assert_eq!(markdown, format!("<pre>α{normalized_newlines}β</pre>\n\n# After\n"));
            }
        }
    }

    #[test]
    fn should_keep_separate_raw_runs_after_inline_dollar_escapes() {
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_paragraph("price $5 and $10", vec![crate::types::builder::code(0, 8)], None, None);
        builder.push_raw_block("html", "<pre>α\n\n", None);
        builder.push_raw_block("html", "β</pre>", None);
        builder.push_list(false);
        builder.push_list_item("item", false, vec![], None, None);
        builder.end_list();
        let markdown = crate::rendering::render_markdown(&builder.build());
        assert!(
            markdown.contains("\\$10"),
            "inline dollar escape did not run: {markdown:?}"
        );
        assert!(markdown.contains("<pre>α\n\nβ</pre>\n\n- item\n"), "got: {markdown:?}");
    }

    fn nested_on_a_small_stack(annotations: Vec<TextAnnotation>) -> (usize, String) {
        std::thread::Builder::new()
            .stack_size(1024 * 1024)
            .spawn(move || {
                let mut builder = InternalDocumentBuilder::new("test");
                builder.push_paragraph("a", annotations, None, None);
                let doc = builder.build();
                let arena = comrak::Arena::new();
                let root = build_comrak_ast(&doc, &arena);
                let links = root
                    .descendants()
                    .filter(|node| matches!(node.data.borrow().value, NodeValue::Link(..)))
                    .count();
                (links, crate::rendering::render_markdown(&doc))
            })
            .expect("the thread should start")
            .join()
            .expect("the rendering should finish")
    }

    #[test]
    fn should_bound_the_nesting_of_annotations_that_cover_one_range() {
        let links = (0..5_000)
            .map(|index| {
                annotated(
                    0..1,
                    AnnotationKind::Link {
                        url: format!("https://example.com/{index}"),
                        title: None,
                    },
                )
            })
            .collect();
        assert_eq!(nested_on_a_small_stack(links).0, MAX_INLINE_ANNOTATION_DEPTH);
    }

    #[test]
    fn should_write_a_repeated_formatting_of_one_range_once() {
        let formats = (0..5_000)
            .flat_map(|_| {
                [
                    annotated(0..1, AnnotationKind::Bold),
                    annotated(0..1, AnnotationKind::Italic),
                ]
            })
            .collect();
        assert_eq!(nested_on_a_small_stack(formats).1, "**_a_**\n");
    }

    #[test]
    fn should_keep_the_links_of_merged_uniformly_formatted_paragraphs() {
        let mut b = InternalDocumentBuilder::new("test");
        let link = AnnotationKind::Link {
            url: "https://example.com/r.pdf".to_string(),
            title: None,
        };
        b.push_paragraph(
            "Download the report",
            vec![annotated(0..19, AnnotationKind::Bold), annotated(0..19, link.clone())],
            None,
            None,
        );
        b.push_paragraph(
            "Annual edition",
            vec![annotated(0..14, AnnotationKind::Bold), annotated(7..14, link)],
            None,
            None,
        );
        assert_eq!(
            crate::rendering::render_markdown(&b.build()),
            "**[Download the report](https://example.com/r.pdf) Annual [edition](https://example.com/r.pdf)**\n"
        );
    }

    #[test]
    fn should_keep_the_backslashes_of_a_raw_block() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_raw_block("latex", r"\[ E = mc^2 \]", None);
        b.push_raw_block("jsx", r"const re = /\[a\]\*/;", None);
        assert_eq!(
            crate::rendering::render_markdown(&b.build()),
            "\\[ E = mc^2 \\]\nconst re = /\\[a\\]\\*/;\n"
        );
    }

    #[test]
    fn should_leave_one_blank_line_after_a_raw_block() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_raw_block("html", "<hr>", None);
        b.push_paragraph("after", vec![], None, None);
        assert_eq!(crate::rendering::render_markdown(&b.build()), "<hr>\n\nafter\n");
    }
}

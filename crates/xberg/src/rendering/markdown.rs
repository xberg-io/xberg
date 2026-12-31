//! Render an `InternalDocument` to GFM-compliant Markdown via comrak.

use comrak::nodes::{AstNode, NodeValue};
use comrak::{Arena, Options, format_commonmark};
use std::borrow::Cow;
use std::ops::Range;

use crate::types::annotations::PdfAnnotation;
use crate::types::internal::InternalDocument;
use crate::types::render_settings::RenderSettings;

use super::arxiv_stamp::trailing_stamp_start;
use super::common::{annotation_display_text, annotation_type_label, safe_link_url};
use super::comrak_bridge::{
    build_comrak_ast, build_comrak_ast_streaming, keep_code_literal, keep_underscore_lines_as_text,
};
use super::style::{front_matter, with_front_matter};

/// Single-pass replacement of multiple two-char escape sequences of the form `\X`
/// where X is one of `_`, `[`, `]`, `(`, `)`.
///
/// Returns [`Cow::Borrowed`] when no replacement occurs (zero allocation).
/// Returns [`Cow::Owned`] with one pre-sized allocation when any hit is found.
fn unescape_backslash_sequences<'a>(input: &'a str, targets: &[char]) -> Cow<'a, str> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    let first_hit = loop {
        if i + 1 >= len {
            return Cow::Borrowed(input);
        }
        if bytes[i] == b'\\' {
            let next = bytes[i + 1] as char;
            if targets.contains(&next) {
                break i;
            }
        }
        i += 1;
    };

    let mut out = String::with_capacity(input.len());
    out.push_str(&input[..first_hit]);
    i = first_hit;

    while i < len {
        if i + 1 < len && bytes[i] == b'\\' {
            let next = bytes[i + 1] as char;
            if targets.contains(&next) {
                out.push(next);
                i += 2;
                continue;
            }
        }
        let c = input[i..].chars().next().expect("valid UTF-8");
        out.push(c);
        i += c.len_utf8();
    }

    Cow::Owned(out)
}

/// ~keep Write tabs in Text as spaces, not comrak's `&#9;`; `normalize_text` drops other controls.
fn replace_text_tabs<'a>(root: &'a AstNode<'a>) {
    for node in root.descendants() {
        if let NodeValue::Text(text) = &mut node.data.borrow_mut().value
            && text.contains('\t')
        {
            *text = Cow::Owned(text.replace('\t', " "));
        }
    }
}

/// Collapse runs of three or more consecutive newlines down to exactly two
/// using a single pass over the string.
///
/// Returns [`Cow::Borrowed`] when no triple-newline sequence is found.
fn collapse_excess_newlines(input: &str) -> Cow<'_, str> {
    if !input.contains("\n\n\n") {
        return Cow::Borrowed(input);
    }

    let mut out = String::with_capacity(input.len());
    let mut newline_run = 0usize;

    for c in input.chars() {
        if c == '\n' {
            newline_run += 1;
            if newline_run <= 2 {
                out.push('\n');
            }
        } else {
            newline_run = 0;
            out.push(c);
        }
    }

    Cow::Owned(out)
}

pub(crate) fn markdown_tag_exemptions_are_owned(doc: &InternalDocument) -> bool {
    // Raw blocks and annotation values bypass Text escaping; parsing their tags cannot establish ownership. ~keep
    // Nor can text read from markup: its rendering stays untrusted however it was written. ~keep
    !matches!(doc.source_format.as_str(), "html" | "epub" | "fictionbook")
        && !doc
            .elements
            .iter()
            .any(|element| matches!(element.kind, crate::types::internal::ElementKind::RawBlock))
        && doc.annotations.as_deref().is_none_or(|annotations| {
            annotations.iter().all(|annotation| {
                annotation.author.as_deref().is_none_or(str::is_empty) && annotation_display_text(annotation).is_none()
            })
        })
}

/// Render an `InternalDocument` to GFM Markdown.
///
/// Whether the output backslash-escapes CommonMark-significant leading characters
/// (`-`, `#`, plus the always-unescaped `_[]()*=`) is controlled by
/// `doc.escape_markdown`, which the pipeline sets from
/// [`ExtractionConfig::escape_markdown`](crate::core::config::ExtractionConfig::escape_markdown).
/// Defaults to `true` (escaped), preserving prior behavior.
pub(crate) fn render_markdown(doc: &InternalDocument) -> String {
    render_markdown_observed(doc, None).0
}

/// Render Markdown once and split it into per-page byte ranges, for documents whose
/// elements carry page numbers.
pub(crate) fn render_markdown_paged(
    doc: &InternalDocument,
    page_of_element: &[Option<u32>],
) -> (String, Option<super::paged::PageSegments>) {
    let (output, _, pages) = render_markdown_inner(doc, None, Some(page_of_element));
    (output, pages)
}

/// A second emission changes only tag nodes created from semantic annotations.
pub(crate) fn render_markdown_observed(
    doc: &InternalDocument,
    tag_budget: Option<&mut usize>,
) -> (String, Option<Vec<Range<usize>>>) {
    let (output, ranges, _) = render_markdown_inner(doc, tag_budget, None);
    (output, ranges)
}

fn render_markdown_inner(
    doc: &InternalDocument,
    tag_budget: Option<&mut usize>,
    page_of_element: Option<&[Option<u32>]>,
) -> (String, Option<Vec<Range<usize>>>, Option<super::paged::PageSegments>) {
    let mut tag_budget = tag_budget;
    let marked = page_of_element.is_some();
    if std::env::var_os("XBERG_PROOF_HARDY_6067").is_some() {
        let formulas = doc
            .elements
            .iter()
            .filter(|element| matches!(element.kind, crate::types::internal::ElementKind::Formula))
            .count();
        #[allow(clippy::print_stderr)]
        eprintln!("hardy_6067 markdown_input elements={formulas}");
    }
    tracing::debug!(element_count = doc.elements.len(), "markdown rendering starting");
    let arena = Arena::new();
    // Without tag tracking a large table is written in row chunks, each from its own short-lived AST,
    // instead of holding a node per cell for the whole document.
    let tracking = tag_budget.as_deref().is_some_and(|budget| *budget > 0);
    let root = if tracking {
        build_comrak_ast(doc, &arena)
    } else {
        build_comrak_ast_streaming(doc, &arena)
    };
    let mut nodes = tracking.then(Vec::new);
    prepare_ast(root, &arena, doc, &mut nodes, tag_budget.as_deref_mut());

    if root.first_child().is_none() {
        tracing::debug!("markdown rendering: empty AST, returning empty string");
        let appendix = finalize_annotations_appendix(doc.annotations.as_deref());
        let front = front_matter(&doc.render_settings, &doc.metadata);
        return (with_front_matter(front, appendix), None, None);
    }

    let runs =
        page_of_element.and_then(|map| crate::rendering::comrak_bridge::insert_page_markers(&arena, root, doc, map));

    style::write_reference_links(root, &arena, doc);

    let options = write_options_for(&doc.render_settings);
    let raw = write_ast(root, &options);
    let raw_len = raw.len();
    let marked_output = finish_markdown(raw, doc);
    let (output, pages) = match runs.as_deref() {
        Some(runs) => {
            let (clean, segments) = super::paged::strip_markers(&marked_output, runs);
            (clean, segments)
        }
        None => (marked_output, None),
    };
    let owned = if marked {
        None
    } else {
        nodes
            .zip(tag_budget)
            .and_then(|(nodes, budget)| tag_ownership::verify(root, &options, doc, (&output, raw_len), &nodes, budget))
    };
    tracing::debug!(output_length = output.len(), "markdown rendering complete");
    (output, owned, pages)
}

/// The AST rewrites every Markdown rendering applies before the writer runs.
fn prepare_ast<'a>(
    root: &'a AstNode<'a>,
    arena: &'a Arena<'a>,
    doc: &InternalDocument,
    nodes: &mut Option<Vec<&'a AstNode<'a>>>,
    tag_budget: Option<&mut usize>,
) {
    replace_text_tabs(root);
    if !doc.include_watermarks {
        strip_arxiv_watermark_noise(root);
    }
    keep_underscore_lines_as_text(root, arena);
    keep_code_literal(root, arena, doc.escape_markdown);
    lower_standard_inline_html(root, arena, &doc.render_settings, nodes, tag_budget);
    if !doc.escape_markdown {
        keep_text_script_markers_unescaped(root, arena);
        keep_prose_punctuation_unescaped(root, arena);
        if !doc.render_settings.escape_underscores {
            write_underscores_literally(root);
        }
    }
    keep_emphasis_asterisks(root, arena);
    style::apply(root, arena, &doc.render_settings);
    if doc.source_format == "html" {
        keep_html_list_and_fence_adjacent(root, arena);
    }
}

/// Comrak inserts a list terminator before any code block. A fence already
/// closes the preceding nested list, so put a zero-width raw sibling between
/// them to avoid emitting the formatter's comment. ~keep
fn keep_html_list_and_fence_adjacent<'a>(root: &'a AstNode<'a>, arena: &'a Arena<'a>) {
    let fences: Vec<_> = root
        .descendants()
        .filter(|node| {
            matches!(&node.data.borrow().value, NodeValue::CodeBlock(code) if code.fenced)
                && node
                    .previous_sibling()
                    .is_some_and(|previous| matches!(previous.data.borrow().value, NodeValue::List(_)))
                && node.parent().is_some_and(|parent| {
                    matches!(parent.data.borrow().value, NodeValue::Item(_) | NodeValue::TaskItem(_))
                })
        })
        .collect();
    for fence in fences {
        fence.insert_before(arena.alloc(AstNode::from(NodeValue::Raw(String::new()))));
    }
}

fn write_options<'a>() -> Options<'a> {
    let mut options = comrak_options();
    options.render.width = 0;
    // ~keep comrak 1.0's writer escapes every `$` in Text when a math extension is on, and a line-leading `:` when
    // description lists are. `escape_dollars` already writes the dollars a math reader could pair as raw `\$`, and
    // since `keep_code_literal` leaves no math node for the writer, these options change nothing else in what it
    // writes, so formatting without them keeps prose `$` and `:` as earlier releases wrote them.
    options.extension.math_dollars = false;
    options.extension.math_code = false;
    options.extension.description_lists = false;
    options
}

/// [`write_options`] with the line width the settings ask for.
fn write_options_for<'a>(settings: &RenderSettings) -> Options<'a> {
    let mut options = write_options();
    if settings.wrap {
        options.render.width = settings.wrap_width;
    }
    options
}

fn write_ast<'a>(root: &'a AstNode<'a>, options: &Options<'_>) -> String {
    // A table written in chunks is one raw node: the output is at least as long, so the buffer is
    // sized once and not doubled through it.
    let raw_text: usize = root
        .children()
        .filter_map(|block| block.first_child())
        .map(|inline| match &inline.data.borrow().value {
            NodeValue::Raw(raw) => raw.len(),
            _ => 0,
        })
        .sum();
    let mut raw = String::with_capacity(raw_text + raw_text / 16);
    format_commonmark(root, options, &mut raw).expect("comrak formatting should not fail");
    raw
}

/// The writer's output for a detached subtree (a slice of a large table), before `finish_markdown`.
pub(super) fn write_fragment<'a>(doc: &InternalDocument, arena: &'a Arena<'a>, root: &'a AstNode<'a>) -> String {
    prepare_ast(root, arena, doc, &mut None, None);
    write_ast(root, &write_options_for(&doc.render_settings))
}

/// An AST built by hand, written exactly as a rendering of `doc` writes its own.
pub(super) fn write_document<'a>(doc: &InternalDocument, arena: &'a Arena<'a>, root: &'a AstNode<'a>) -> String {
    let written = write_fragment(doc, arena, root);
    finish_markdown(written, doc)
}

/// comrak writes `&` before a letter in a link address as `&amp;`, where a bare `&` reads the
/// same unless it would then start a character reference.
fn bare_destination_ampersands(input: &str) -> Cow<'_, str> {
    if !input.contains("&amp;") {
        return Cow::Borrowed(input);
    }
    let mut out = String::with_capacity(input.len());
    let mut copied = 0;
    for (open, _) in input.match_indices("](") {
        let backslashes = input[..open].bytes().rev().take_while(|&byte| byte == b'\\').count();
        if open < copied || backslashes % 2 == 1 {
            continue;
        }
        let mut escaped = false;
        for (offset, character) in input[open + 2..].char_indices() {
            if !escaped && matches!(character, ')' | ' ' | '\n') {
                break;
            }
            escaped = !escaped && character == '\\';
            let at = open + 2 + offset;
            let Some(after) = input[at..].strip_prefix("&amp;") else {
                continue;
            };
            let name_end = after.find(|c: char| !(c.is_ascii_alphanumeric() || c == '#'));
            if name_end.is_some_and(|end| end > 0 && after[end..].starts_with(';')) {
                continue;
            }
            out.push_str(&input[copied..=at]);
            copied = at + "&amp;".len();
        }
    }
    out.push_str(&input[copied..]);
    Cow::Owned(out)
}

/// comrak writes two empty quote lines ahead of a table that starts a quote. Such a table goes on
/// the line that opens the quote.
fn open_quotes_on_their_table(input: &str) -> Cow<'_, str> {
    if !input.contains('>') || !input.contains('|') {
        return Cow::Borrowed(input);
    }
    let opens_quote = |line: &str| {
        line.trim_end().ends_with('>')
            && line
                .chars()
                .all(|c| c.is_ascii_digit() || matches!(c, ' ' | '>' | '.' | ')' | '-' | '*' | '+'))
    };
    let lines: Vec<&str> = input.split('\n').collect();
    let mut out: Vec<Cow<'_, str>> = Vec::with_capacity(lines.len());
    let mut at = 0;
    while at < lines.len() {
        let open = lines[at];
        if opens_quote(open)
            && let Some(&[blank, row]) = lines.get(at + 1..at + 3)
            && opens_quote(blank)
            && blank.trim_end().len() == open.trim_end().len()
            && let Some(cells) = row.strip_prefix(blank).filter(|rest| rest.starts_with('|'))
        {
            out.push(Cow::Owned(format!("{open}{cells}")));
            at += 3;
        } else {
            out.push(Cow::Borrowed(open));
            at += 1;
        }
    }
    if out.len() == lines.len() {
        return Cow::Borrowed(input);
    }
    Cow::Owned(out.join("\n"))
}

/// The passes below rewrite the output as text, so block math and code are masked while they run.
fn finish_markdown(output: String, doc: &InternalDocument) -> String {
    let (output, spans) = literal_span::mask(output);
    let mut output = filter_page_marker_comments(output, doc.page_marker_format.as_deref());
    // Before the bracket unescaping, while every `](` still opens a destination. ~keep
    if matches!(doc.source_format.as_str(), "html" | "epub" | "email")
        && let Cow::Owned(s) = bare_destination_ampersands(&output)
    {
        output = s;
    }
    if matches!(doc.source_format.as_str(), "html" | "epub")
        && let Cow::Owned(s) = open_quotes_on_their_table(&output)
    {
        output = s;
    }
    let mut output = unescape_keeping(output, doc.escape_markdown, &doc.render_settings);
    if let Cow::Owned(s) = collapse_excess_newlines(&output) {
        output = s;
    }
    if let Cow::Owned(s) = table_item_marker::join_table_to_item_marker(&output) {
        output = s;
    }
    output = literal_span::restore(output, &spans);
    output = style::restyle_lists(output, &doc.render_settings);
    output = super::style::pad_tables(output, &doc.render_settings);
    output = with_front_matter(front_matter(&doc.render_settings, &doc.metadata), output);
    output = append_annotations_section(output, doc.annotations.as_deref());
    output.truncate(output.trim_end().len());
    if !output.is_empty() {
        output.push('\n');
    }
    output
}

pub(super) mod literal_span;
mod style;
mod table_item_marker;
mod tag_ownership;

/// Retain canonical list boundaries and configured page markers while dropping other HTML comment lines.
fn filter_page_marker_comments(output: String, page_marker_format: Option<&str>) -> String {
    if !output.contains("<!--") {
        return output;
    }

    let marker_re = page_marker_format.map(crate::core::config::page::marker_line_regex);
    output
        .lines()
        .filter(|line| {
            let trimmed = line.trim();
            !trimmed.starts_with("<!--")
                || !trimmed.ends_with("-->")
                || trimmed == "<!-- end list -->"
                || marker_re.as_ref().is_some_and(|re| re.is_match(trimmed))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn is_emphasis(node: &AstNode<'_>) -> bool {
    matches!(node.data.borrow().value, NodeValue::Emph(..) | NodeValue::Strong(..))
}

/// ~keep Puts an empty text node beside nested or adjacent emphasis. comrak 1.0 then stayed on `*`; comrak 1.4 does not:
/// its writer skips empty text when it picks a delimiter, so nested bold italic is written `**_x_**` with or without the
/// node, and no other effect of the node is known. comrak 1.4 itself writes `*` where a `_` could not close before a
/// letter, as in `**lo***wor*ld`.
fn keep_emphasis_asterisks<'a>(root: &'a AstNode<'a>, arena: &'a Arena<'a>) {
    let empty = || arena.alloc(AstNode::from(NodeValue::Text(String::new().into())));
    for node in root.descendants().collect::<Vec<_>>() {
        if !is_emphasis(node) {
            continue;
        }
        if node.previous_sibling().is_some_and(is_emphasis) {
            node.insert_before(empty());
        } else if node.previous_sibling().is_none()
            && node.next_sibling().is_none()
            && node.parent().is_some_and(is_emphasis)
        {
            node.insert_after(empty());
        }
    }
}

/// ~keep Only the constant `~` and `^` script markers bypass escaping; code literals and every other text byte stay
/// on their own AST paths. comrak 1.2 escapes `^` in Text while its superscript extension is on.
fn keep_text_script_markers_unescaped<'a>(root: &'a AstNode<'a>, arena: &'a Arena<'a>) {
    const MARKERS: [char; 2] = ['~', '^'];
    for node in root.descendants().collect::<Vec<_>>() {
        let text = match &node.data.borrow().value {
            NodeValue::Text(text) if text.contains(MARKERS) => text.clone(),
            _ => continue,
        };
        let mut rest = &*text;
        while !rest.is_empty() {
            let end = rest.find(MARKERS).map_or(rest.len(), |i| i + 1);
            let (chunk, tail) = rest.split_at(end);
            let (plain, marker) = chunk.split_at(chunk.len() - usize::from(chunk.ends_with(MARKERS)));
            if !plain.is_empty() {
                node.insert_before(arena.alloc(AstNode::from(NodeValue::Text(plain.to_string().into()))));
            }
            if !marker.is_empty() {
                node.insert_before(arena.alloc(AstNode::from(NodeValue::Raw(marker.into()))));
            }
            rest = tail;
        }
        node.detach();
    }
}

/// ~keep With escaping off the caller has given up CommonMark round-tripping, so an underscore written as `&#95;` to keep
/// it from opening emphasis or a thematic break is written as `_`, like the other prose escapes this mode drops. Only
/// that `Raw` node changes: a `&#95;` in the source is Text, which this mode writes as `&#95;` too, so a pass over the
/// finished string could not tell them apart. Math is written by `keep_code_literal`, which leaves its underscores bare
/// in this mode. A run of underscores after a backslash keeps its references: comrak doubles that backslash, and
/// `unescape_markdown_output` would read its second half and a bare `_` as `\_`. The whole run keeps them, since a bare
/// `_` after the entity's `;` could open emphasis.
fn write_underscores_literally<'a>(root: &'a AstNode<'a>) {
    for node in root.descendants() {
        if is_underscore_reference(node) && !run_follows_backslash(node) {
            node.data.borrow_mut().value = NodeValue::Raw("_".to_string());
        }
    }
}

fn is_underscore_reference(node: &AstNode<'_>) -> bool {
    matches!(&node.data.borrow().value, NodeValue::Raw(raw) if raw == "&#95;")
}

/// Whether the run of `&#95;` nodes holding `node` follows Text that ends in a backslash. The pass runs forward and
/// writes a run it does not keep as `_`, so a `&#95;` just before `node` is the kept part of its run.
fn run_follows_backslash(node: &AstNode<'_>) -> bool {
    node.previous_sibling().is_some_and(|previous| {
        is_underscore_reference(previous)
            || matches!(&previous.data.borrow().value, NodeValue::Text(text) if text.ends_with('\\'))
    })
}

/// ~keep #3802: with `escape_markdown = false`, a `<`, `>`, `!`, `` ` `` or `\` of Text is written as a raw node where
/// the bare character reads back as itself, so prose keeps them as written. Where it could start HTML, an autolink, a
/// block quote, an image, a code span or a fence, or escape the next character, comrak's escape stays. Only Text is
/// rewritten, so code, link destinations and table cell pipes keep their own escaping. Each text is scanned once and
/// each block's backticks are counted once, so the pass stays linear.
fn keep_prose_punctuation_unescaped<'a>(root: &'a AstNode<'a>, arena: &'a Arena<'a>) {
    const PUNCTUATION: [char; 5] = ['<', '>', '!', '`', '\\'];
    let mut block_backticks = std::collections::HashMap::<*const AstNode<'a>, usize>::new();
    for node in root.descendants().collect::<Vec<_>>() {
        let text = match &node.data.borrow().value {
            NodeValue::Text(text) if text.contains(PUNCTUATION) => text.to_string(),
            _ => continue,
        };
        let backticks_in_block = node
            .ancestors()
            .find(|n| n.data.borrow().value.block())
            .map_or(usize::MAX, |block| {
                *block_backticks
                    .entry(block as *const _)
                    .or_insert_with(|| backticks_in(block))
            });
        let at_before_space = at_before_next_space(&text);
        let mut after_letter = false;
        let mut plain = String::new();
        let mut i = 0;
        while i < text.len() {
            let c = text[i..].chars().next().expect("valid UTF-8");
            let len = if c == '`' {
                text[i..].bytes().take_while(|&b| b == b'`').count()
            } else {
                c.len_utf8()
            };
            let bare = match c {
                '<' => opens_nothing(&text[i + 1..], at_before_space[i]),
                // After a letter of the same text a `>` cannot open a block quote, also not after a list marker
                // (`- ` and `1)` are written bare, so a digit does not count). Text holds no line break here.
                '>' => after_letter,
                '!' => text[i + 1..].chars().next().is_some_and(|next| next != '['),
                // A run of one or two backticks that is the only backtick in its block has nothing to pair with.
                '`' => len < 3 && backticks_in_block == len,
                '\\' => text[i + 1..]
                    .chars()
                    .next()
                    .is_some_and(|next| !next.is_ascii_punctuation()),
                _ => false,
            };
            if c.is_alphabetic() {
                after_letter = true;
            }
            if bare {
                if !plain.is_empty() {
                    node.insert_before(arena.alloc(AstNode::from(NodeValue::Text(std::mem::take(&mut plain).into()))));
                }
                node.insert_before(arena.alloc(AstNode::from(NodeValue::Raw(text[i..i + len].to_string()))));
            } else {
                plain.push_str(&text[i..i + len]);
            }
            i += len;
        }
        if !plain.is_empty() {
            node.insert_before(arena.alloc(AstNode::from(NodeValue::Text(plain.into()))));
        }
        node.detach();
    }
}

/// For each byte of `text`, whether an `@` may follow it before the next whitespace, computed in one backward pass.
/// The end of the text counts as one: the next node (after a script marker split, for example) is not seen here.
fn at_before_next_space(text: &str) -> Vec<bool> {
    let mut result = vec![false; text.len() + 1];
    let mut seen_at = true;
    for (i, byte) in text.bytes().enumerate().rev() {
        result[i] = seen_at;
        if byte.is_ascii_whitespace() {
            seen_at = false;
        } else if byte == b'@' {
            seen_at = true;
        }
    }
    result
}

/// A bare `<` before `rest` reads back as itself unless it could open HTML (a letter, `/`, `!` or `?` next) or an
/// autolink (`<scheme:...>` starts with a letter, `<user@host>` has an `@` before the next space, or the text ends
/// before a space).
fn opens_nothing(rest: &str, at_before_space: bool) -> bool {
    let Some(next) = rest.chars().next() else {
        return false;
    };
    !(next.is_ascii_alphabetic() || matches!(next, '/' | '!' | '?') || at_before_space)
}

/// Every backtick the block will hold in the output: in its text (escaped or not, each pairs alike), in code, and in
/// link and image destinations and titles. Raw and inline HTML nodes at this point (script markers, `<sup>`-style tags,
/// `<br>`) never hold one.
fn backticks_in<'a>(block: &'a AstNode<'a>) -> usize {
    let count = |s: &str| s.bytes().filter(|&b| b == b'`').count();
    block
        .descendants()
        .map(|inline| match &inline.data.borrow().value {
            NodeValue::Text(text) => count(text),
            NodeValue::Code(code) => count(&code.literal) + 2,
            NodeValue::Link(link) | NodeValue::Image(link) => count(&link.url) + count(&link.title),
            _ => 0,
        })
        .sum()
}

/// ~keep Only semantic annotations create HTML; their text children retain normal CommonMark escaping.
fn lower_standard_inline_html<'a>(
    root: &'a AstNode<'a>,
    arena: &'a Arena<'a>,
    settings: &RenderSettings,
    tracked: &mut Option<Vec<&'a AstNode<'a>>>,
    mut budget: Option<&mut usize>,
) {
    for node in root.descendants().collect::<Vec<_>>() {
        let (opening, standard) = match node.data.borrow().value {
            NodeValue::Superscript => (settings.sup_symbol.as_str(), "<sup>"),
            NodeValue::Subscript => (settings.sub_symbol.as_str(), "<sub>"),
            NodeValue::Underline => (settings.underline_symbol.as_str(), "<u>"),
            _ => continue,
        };
        let closing = match opening.strip_prefix('<') {
            Some(tag) => Cow::Owned(format!("</{tag}")),
            None => Cow::Borrowed(opening),
        };
        let mark = |text: &str| match text {
            "" => NodeValue::Text(Cow::Borrowed("")),
            tag if tag.starts_with('<') => NodeValue::HtmlInline(tag.to_string()),
            other => NodeValue::Raw(other.to_string()),
        };
        let open = arena.alloc(AstNode::from(mark(opening)));
        let close = arena.alloc(AstNode::from(mark(&closing)));
        node.insert_before(open);
        while let Some(child) = node.first_child() {
            child.detach();
            node.insert_before(child);
        }
        node.insert_before(close);
        node.detach();
        // Only the standard tags are known to be the renderer's own.
        if opening == standard {
            tag_ownership::track(tracked, budget.as_deref_mut(), open, close);
        }
    }
}

/// comrak 1.4 writes a `-` that starts a Text node as `\-`, also inside a table cell where it cannot open a list,
/// a thematic break or a setext underline. A table row starts with `|`, so a `\-` on such a line is unescaped; an
/// escaped backslash before the dash (`\\-`) is kept as written.
fn unescape_table_row_dashes(output: &str) -> String {
    let mut out = String::with_capacity(output.len());
    for (index, line) in output.split('\n').enumerate() {
        if index > 0 {
            out.push('\n');
        }
        if !line.trim_start().starts_with('|') {
            out.push_str(line);
            continue;
        }
        let mut chars = line.chars().peekable();
        while let Some(c) = chars.next() {
            match (c, chars.peek()) {
                ('\\', Some('\\')) => {
                    out.push_str("\\\\");
                    chars.next();
                }
                ('\\', Some('-')) => {}
                _ => out.push(c),
            }
        }
    }
    out
}

/// Apply the `escape_markdown`-dependent unescape pass to rendered output.
#[cfg(test)]
fn unescape_markdown_output(output: String, escape_markdown: bool) -> String {
    unescape_keeping(output, escape_markdown, &RenderSettings::default())
}

/// The unescape pass, leaving the backslashes the settings ask to keep.
fn unescape_keeping(mut output: String, escape_markdown: bool, settings: &RenderSettings) -> String {
    let unescaped = |c: &char| match c {
        '*' => !settings.escape_asterisks,
        '_' => !settings.escape_underscores,
        _ => !settings.escape_misc,
    };
    if escape_markdown {
        let targets: Vec<char> = ['_', '[', '*', '='].into_iter().filter(unescaped).collect();
        let cow = unescape_backslash_sequences(&output, &targets);
        if let Cow::Owned(s) = cow {
            output = s;
        }

        if !settings.escape_misc && output.contains("\\-") {
            output = unescape_table_row_dashes(&output);
        }

        if !settings.escape_misc && !settings.escape_asterisks && (output.contains("\\*") || output.contains("\\#")) {
            output = output
                .lines()
                .map(|line| {
                    let trimmed = line.trim_start();
                    if trimmed.starts_with("\\* ") || trimmed.starts_with("\\#.") || trimmed.starts_with("\\#\\.") {
                        line.replacen("\\*", "*", 1).replacen("\\#", "#", 1)
                    } else {
                        line.to_string()
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
        }
        if !settings.escape_misc
            && let Cow::Owned(s) = unescape_closing_brackets(&output)
        {
            output = s;
        }
    } else {
        let targets: Vec<char> = ['_', '[', '(', ')', '*', '=', '-', '#']
            .into_iter()
            .filter(unescaped)
            .collect();
        let cow = unescape_backslash_sequences(&output, &targets);
        if let Cow::Owned(s) = cow {
            output = s;
        }
        if !settings.escape_misc
            && let Cow::Owned(s) = unescape_closing_brackets(&output)
        {
            output = s;
        }
    }
    output
}

/// Unescape `\]`, except where the bare bracket would close a link or a reference definition whose
/// destination [`safe_link_url`] refuses. Only literal text holds an escaped bracket: the brackets
/// of a link this writer renders are bare and their destinations are already filtered.
fn unescape_closing_brackets(input: &str) -> Cow<'_, str> {
    if !input.contains("\\]") {
        return Cow::Borrowed(input);
    }
    let mut out = String::with_capacity(input.len());
    let mut copied = 0;
    let mut at = 0;
    while let Some(found) = input[at..].find('\\') {
        let backslash = at + found;
        // A backslash and the character it escapes are read as one. ~keep
        at = backslash + 1 + input[backslash + 1..].chars().next().map_or(0, char::len_utf8);
        if input[backslash + 1..].starts_with(']') && !closes_unsafe_link(&input[..backslash], &input[at..]) {
            out.push_str(&input[copied..backslash]);
            copied = backslash + 1;
        }
    }
    out.push_str(&input[copied..]);
    Cow::Owned(out)
}

/// Whether a `]` between `before` and `after` would end the text of a link, or the label of a
/// reference definition, that points at a destination [`safe_link_url`] refuses.
fn closes_unsafe_link(before: &str, after: &str) -> bool {
    if let Some(rest) = after.strip_prefix('(') {
        let (destination, rest) = split_link_destination(rest);
        let tail = skip_link_space(rest);
        let spaced = tail.len() < rest.len();
        let is_link = tail.starts_with(')') || (spaced && tail.starts_with(['"', '\'', '(']));
        return is_link && safe_link_url(destination).is_none();
    }
    let Some(rest) = after.strip_prefix(':') else {
        return false;
    };
    // A label can run over line breaks, so it is the line of its `[` that has to open the block. ~keep
    let Some(open) = before.rfind('[') else {
        return false;
    };
    let line_start = before[..open].rfind('\n').map_or(0, |newline| newline + 1);
    let opens_definition = before[line_start..open]
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, ' ' | '\t' | '>' | '-' | '*' | '+' | '.' | ')'));
    if !opens_definition {
        return false;
    }
    let (destination, rest) = split_link_destination(rest);
    let tail = rest.trim_start_matches([' ', '\t']);
    let spaced = tail.len() < rest.len();
    let is_definition =
        tail.is_empty() || tail.starts_with(['\r', '\n']) || (spaced && tail.starts_with(['"', '\'', '(']));
    is_definition && safe_link_url(destination).is_none()
}

/// `text` past blanks, line breaks and the quote markers that open a continued line.
fn skip_link_space(text: &str) -> &str {
    let mut rest = text.trim_start_matches([' ', '\t']);
    while let Some(next) = rest.strip_prefix(['\r', '\n']) {
        rest = next.trim_start_matches([' ', '\t', '>']);
    }
    rest
}

/// Split the link destination that starts `text` from what follows it.
fn split_link_destination(text: &str) -> (&str, &str) {
    let text = skip_link_space(text);
    if let Some(angled) = text.strip_prefix('<')
        && let Some(end) = angled.find(['>', '\n'])
        && angled[end..].starts_with('>')
    {
        return (&angled[..end], &angled[end + 1..]);
    }
    let mut depth = 0usize;
    let mut escaped = false;
    for (index, c) in text.char_indices() {
        if std::mem::take(&mut escaped) && c.is_ascii_punctuation() {
            continue;
        }
        match c {
            '\\' => escaped = true,
            '(' => depth += 1,
            ')' if depth > 0 => depth -= 1,
            ')' => return text.split_at(index),
            c if c.is_whitespace() => return text.split_at(index),
            _ => {}
        }
    }
    (text, "")
}

/// Append the `## Annotations` section to rendered output, when present.
fn append_annotations_section(mut output: String, annotations: Option<&[PdfAnnotation]>) -> String {
    if let Some(annotations) = annotations {
        let block = render_annotations_markdown(annotations);
        if !block.is_empty() {
            if !output.trim_end().is_empty() {
                output.push_str("\n\n");
            }
            output.push_str(&block);
        }
    }
    output
}

/// Render the document-level PDF annotations (issue #63) as a Markdown
/// section: a `## Annotations` heading followed by one bullet per annotation.
///
/// Returns an empty string when `annotations` is empty, so callers can append
/// unconditionally without introducing spurious blank sections.
fn render_annotations_markdown(annotations: &[PdfAnnotation]) -> String {
    if annotations.is_empty() {
        return String::new();
    }

    let mut out = String::from("## Annotations\n\n");
    for annotation in annotations {
        out.push_str("- **");
        out.push_str(annotation_type_label(annotation.annotation_type));
        out.push_str("** (page ");
        out.push_str(&annotation.page_number.to_string());
        out.push(')');

        if let Some(author) = annotation.author.as_deref().filter(|s| !s.is_empty()) {
            out.push_str(" by ");
            out.push_str(&annotation_field(author));
        }

        if let Some(text) = annotation_display_text(annotation) {
            out.push_str(": ");
            out.push_str(&annotation_field(text));
        }

        out.push('\n');
    }
    out
}

/// An annotation's author or text as literal inline text on the bullet's own line.
fn annotation_field(value: &str) -> Cow<'_, str> {
    const MARKUP: [char; 5] = ['\\', '`', '<', '[', ']'];
    if !value.contains(MARKUP) && !value.contains(['\r', '\n']) {
        return Cow::Borrowed(value);
    }
    let mut out = String::with_capacity(value.len() + 8);
    for (index, line) in value.split(['\r', '\n']).filter(|line| !line.is_empty()).enumerate() {
        if index > 0 {
            out.push(' ');
        }
        for c in line.chars() {
            if MARKUP.contains(&c) {
                out.push('\\');
            }
            out.push(c);
        }
    }
    Cow::Owned(out)
}

/// Build the final annotations-only output when the document body itself
/// renders empty (e.g. a scanned page whose only content is a highlight).
fn finalize_annotations_appendix(annotations: Option<&[PdfAnnotation]>) -> String {
    let mut block = annotations.map(render_annotations_markdown).unwrap_or_default();
    let trimmed_len = block.trim_end().len();
    if trimmed_len == 0 {
        return String::new();
    }
    block.truncate(trimmed_len);
    block.push('\n');
    block
}

/// Strip the arXiv margin stamp from the document's prose.
///
/// A stamp is the identifier with its version, the category and the date; see
/// `arxiv_stamp::trailing_stamp_start`. It is removed only when it ends its block, so a citation that
/// names an identifier stays whole. Only `Text` nodes are searched, so a removal can neither reach
/// into code nor join two blocks. The search covers the first 6000 bytes of text.
fn strip_arxiv_watermark_noise<'a>(root: &'a AstNode<'a>) {
    let mut searched = 0;
    for node in root.descendants() {
        if searched >= 6000 {
            return;
        }
        let mut data = node.data.borrow_mut();
        let NodeValue::Text(text) = &mut data.value else {
            continue;
        };
        searched += text.len();
        if !ends_its_block(node) {
            continue;
        }
        let Some(start) = trailing_stamp_start(text) else {
            continue;
        };
        tracing::trace!(
            stripped = %text[start..].chars().take(80).collect::<String>(),
            "stripping arXiv stamp from markdown output"
        );
        let kept = text[..start].trim_end().len();
        text.to_mut().truncate(kept);
        return;
    }
}

fn ends_its_block<'a>(node: &'a AstNode<'a>) -> bool {
    node.next_sibling().is_none()
        && node
            .parent()
            .is_none_or(|parent| parent.data.borrow().value.block() || ends_its_block(parent))
}

/// Shared comrak options with all GFM extensions enabled.
pub(crate) fn comrak_options<'a>() -> Options<'a> {
    let mut options = Options::default();
    options.extension.table = true;
    options.extension.strikethrough = true;
    options.extension.footnotes = true;
    options.extension.description_lists = true;
    options.extension.math_dollars = true;
    // Parse-only: the DOCX and PDF writers then read `$`-adjacent code as math, as `render_markdown` writes it.
    options.extension.math_code = true;
    options.extension.underline = true;
    options.extension.subscript = true;
    options.extension.superscript = true;
    options.extension.highlight = true;
    options.extension.alerts = true;
    options.render.prefer_fenced = true;
    options
}

#[cfg(test)]
mod flat_alpha_clause_tests;

#[cfg(test)]
mod parenthesis_roundtrip_tests;

#[cfg(test)]
mod prose_punctuation_tests;

#[cfg(test)]
mod source_ordinal_limits_tests;

#[cfg(test)]
mod source_ordinal_tests;

#[cfg(test)]
mod standard_inline_html_tests;

#[cfg(test)]
mod tests {

    /// What `render_markdown_observed` writes, with the large-table chunking on or off.
    fn render_with_streaming(doc: &InternalDocument, stream: bool) -> String {
        let arena = Arena::new();
        let root = if stream {
            build_comrak_ast_streaming(doc, &arena)
        } else {
            build_comrak_ast(doc, &arena)
        };
        prepare_ast(root, &arena, doc, &mut None, None);
        finish_markdown(write_ast(root, &write_options()), doc)
    }

    fn has_table_nodes(doc: &InternalDocument, stream: bool) -> bool {
        let arena = Arena::new();
        let root = if stream {
            build_comrak_ast_streaming(doc, &arena)
        } else {
            build_comrak_ast(doc, &arena)
        };
        root.descendants()
            .any(|node| matches!(node.data.borrow().value, NodeValue::Table(..)))
    }

    /// Cells drawn from text the writer treats specially, so the chunked output is held to the
    /// whole-table output byte for byte.
    fn hostile_cells(seed: u64, rows: usize, cols: usize, ragged: bool) -> Vec<Vec<String>> {
        const PIECES: &[&str] = &[
            "plain",
            "x",
            " ",
            "  ",
            "|",
            "\\",
            "*",
            "**",
            "_",
            "__",
            "`",
            "~",
            "~~",
            "^",
            "$",
            "$$",
            "<b>",
            "<",
            ">",
            "&",
            "&amp;",
            "[",
            "]",
            "(",
            ")",
            "!",
            "#",
            "=",
            "-",
            "+",
            ".",
            ":",
            "1.",
            "- ",
            "> ",
            "\t",
            "\n",
            "\r",
            "\u{e9}",
            "\u{4e2d}",
            "<br>",
            "http://a.b/c",
            "[l](u)",
            "---",
            "___",
            "10^9^",
            "H~2~O",
        ];
        let mut state = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let mut next = move || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as usize
        };
        (0..rows)
            .map(|_| {
                let width = if ragged { 1 + next() % cols } else { cols };
                (0..width)
                    .map(|_| {
                        (0..next() % 4)
                            .map(|_| PIECES[next() % PIECES.len()])
                            .collect::<String>()
                    })
                    .collect()
            })
            .collect()
    }

    fn table_document(cells: &[Vec<String>], has_header: bool) -> InternalDocument {
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_paragraph("Before the table.", vec![], None, None);
        builder.push_table(
            crate::types::Table {
                cells: cells.to_vec(),
                columns: has_header.then(|| cells[0].clone()),
                has_header,
                ..Default::default()
            },
            None,
            None,
        );
        builder.push_paragraph("After the table.", vec![], None, None);
        builder.build()
    }

    #[test]
    fn should_write_a_large_table_in_chunks_exactly_as_the_whole_table() {
        for (seed, rows, cols, ragged, has_header, escape) in [
            (1, 2500, 7, false, true, true),
            (2, 2600, 5, true, true, true),
            (3, 1500, 9, false, false, true),
            (4, 4000, 3, true, false, true),
            (5, 1500, 8, false, true, false),
            (6, 9000, 1, false, true, true),
        ] {
            let mut cells = hostile_cells(seed, rows, cols, ragged);
            if !escape {
                // The backtick pass counts per block, so a backtick keeps the table on the node path.
                for cell in cells.iter_mut().flatten() {
                    *cell = cell.replace('`', "");
                }
            }
            let mut doc = table_document(&cells, has_header);
            doc.escape_markdown = escape;
            assert!(
                !has_table_nodes(&doc, true),
                "seed {seed}: the table must be written in chunks"
            );
            assert!(
                has_table_nodes(&doc, false),
                "seed {seed}: the node path is the reference"
            );
            let whole = render_with_streaming(&doc, false);
            let chunked = render_with_streaming(&doc, true);
            assert!(
                whole == chunked,
                "seed {seed}: chunked table output differs from the whole table's\nwhole:   {:?}\nchunked: {:?}",
                whole.lines().zip(chunked.lines()).find(|(a, b)| a != b),
                (whole.len(), chunked.len()),
            );
            assert!(chunked.starts_with("Before the table.\n\n|") && chunked.ends_with("|\n\nAfter the table.\n"));
        }
    }

    #[test]
    fn should_keep_a_footnote_reference_after_a_chunked_table_in_its_own_paragraph() {
        let cells = hostile_cells(11, 2500, 7, false);
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_table(
            crate::types::Table {
                cells: cells.clone(),
                columns: Some(cells[0].clone()),
                has_header: true,
                ..Default::default()
            },
            None,
            None,
        );
        builder.push_footnote_ref("1", "n1", None);
        builder.push_footnote_definition("The note.", "n1", None);
        let doc = builder.build();
        assert!(!has_table_nodes(&doc, true));
        let whole = render_with_streaming(&doc, false);
        let chunked = render_with_streaming(&doc, true);
        assert!(
            whole == chunked,
            "{:?}",
            whole.lines().zip(chunked.lines()).find(|(a, b)| a != b)
        );
        assert!(!chunked.lines().any(|line| line.starts_with('|') && line.contains("[^")));
    }

    #[test]
    fn should_spend_the_watermark_budget_on_a_table_a_stamp_follows() {
        let cells = vec![vec!["xx".to_string()]; 4096];
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_table(
            crate::types::Table {
                cells,
                has_header: false,
                ..Default::default()
            },
            None,
            None,
        );
        builder.push_paragraph("Body text. arXiv:2401.12345v2 [cs.CL] 9 Jan 2024", vec![], None, None);
        let doc = builder.build();
        let whole = render_with_streaming(&doc, false);
        let chunked = render_with_streaming(&doc, true);
        assert!(
            whole.contains("arXiv:2401.12345v2"),
            "the table spends the budget first"
        );
        assert!(whole == chunked, "{chunked:?}");
    }

    #[test]
    fn should_spend_the_watermark_budget_on_a_table_an_image_ocr_stamp_follows() {
        use crate::types::{ExtractedDocument, ExtractedImage};

        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_table(
            crate::types::Table {
                cells: vec![vec!["xx".to_string()]; 4096],
                has_header: false,
                ..Default::default()
            },
            None,
            None,
        );
        let mut doc = builder.build();
        doc.ocr_text_only = true;
        doc.images.push(ExtractedImage {
            ocr_result: Some(Box::new(ExtractedDocument {
                content: "Body text. arXiv:2401.12345v2 [cs.CL] 9 Jan 2024".into(),
                ..Default::default()
            })),
            ..Default::default()
        });
        doc.push_element(crate::types::internal::InternalElement::text(
            crate::types::internal::ElementKind::Image { image_index: 0 },
            "",
            0,
        ));
        let whole = render_with_streaming(&doc, false);
        let chunked = render_with_streaming(&doc, true);
        assert!(
            whole.contains("arXiv:2401.12345v2"),
            "the table spends the budget first"
        );
        assert!(whole == chunked, "{chunked:?}");
    }

    /// A streamed table is one Raw run in a paragraph; page markers must still be placed, so a
    /// document with a large table keeps its single-pass page segmentation.
    #[test]
    fn should_segment_pages_around_a_streamed_table_as_around_table_nodes() {
        let cells: Vec<Vec<String>> = (0..2500)
            .map(|row| (0..7).map(|col| format!("r{row}c{col}")).collect())
            .collect();
        let mut builder = InternalDocumentBuilder::new("pdf");
        builder.push_paragraph("Before the table.", vec![], Some(1), None);
        builder.push_table(
            crate::types::Table {
                cells,
                has_header: true,
                ..Default::default()
            },
            Some(1),
            None,
        );
        builder.push_paragraph("After the table.", vec![], Some(1), None);
        builder.push_paragraph("Second page.", vec![], Some(2), None);
        let doc = builder.build();
        let pages: Vec<Option<u32>> = doc.elements.iter().map(|element| element.page).collect();
        assert!(!has_table_nodes(&doc, true), "the table must be streamed");

        let (streamed, streamed_pages) = render_markdown_paged(&doc, &pages);
        let streamed_pages = streamed_pages.expect("a streamed table must not disable page segmentation");

        let arena = Arena::new();
        let root = build_comrak_ast(&doc, &arena);
        prepare_ast(root, &arena, &doc, &mut None, None);
        let runs = crate::rendering::comrak_bridge::insert_page_markers(&arena, root, &doc, &pages)
            .expect("table nodes accept page markers");
        let marked = finish_markdown(write_ast(root, &write_options()), &doc);
        let (whole, whole_pages) = crate::rendering::paged::strip_markers(&marked, &runs);
        let whole_pages = whole_pages.expect("table nodes segment");

        assert!(streamed == whole, "streamed output must equal the node output");
        assert_eq!(streamed_pages.ranges, whole_pages.ranges);
        assert_eq!(streamed_pages.ranges.len(), 2);
    }

    /// The streamed and node-path renderings of `doc`, each with its page ranges.
    fn paged_both_ways(
        doc: &InternalDocument,
    ) -> (
        (String, Option<crate::rendering::paged::PageSegments>),
        (String, Option<crate::rendering::paged::PageSegments>),
    ) {
        let pages: Vec<Option<u32>> = doc.elements.iter().map(|element| element.page).collect();
        let streamed = render_markdown_paged(doc, &pages);
        let arena = Arena::new();
        let root = build_comrak_ast(doc, &arena);
        prepare_ast(root, &arena, doc, &mut None, None);
        let runs = crate::rendering::comrak_bridge::insert_page_markers(&arena, root, doc, &pages)
            .expect("table nodes accept page markers");
        let marked = finish_markdown(write_ast(root, &write_options()), doc);
        (streamed, crate::rendering::paged::strip_markers(&marked, &runs))
    }

    fn big_table() -> crate::types::Table {
        crate::types::Table {
            cells: (0..1100)
                .map(|row| (0..4).map(|col| format!("r{row}c{col}")).collect())
                .collect(),
            has_header: true,
            ..Default::default()
        }
    }

    /// A streamed table that ends a page run owns its last row's line end, as the node path's does.
    #[test]
    fn should_give_a_streamed_table_the_page_ranges_of_the_node_path() {
        // 't' is the large table, 'p' a paragraph; each is (kind, page).
        let layouts: &[&[(char, Option<u32>)]] = &[
            &[('t', Some(1)), ('p', Some(2)), ('p', Some(1))],
            &[('t', Some(1)), ('p', Some(2)), ('t', Some(1))],
            &[('p', Some(1)), ('t', Some(2)), ('p', Some(1))],
            &[('t', Some(1)), ('p', None), ('p', Some(1))],
            &[('p', Some(1)), ('t', Some(1))],
            &[('t', Some(1))],
        ];
        for layout in layouts {
            let mut builder = InternalDocumentBuilder::new("pdf");
            for &(kind, page) in *layout {
                if kind == 't' {
                    builder.push_table(big_table(), page, None);
                } else {
                    builder.push_paragraph("Some text.", vec![], page, None);
                }
            }
            let doc = builder.build();
            assert!(!has_table_nodes(&doc, true), "the table must be streamed: {layout:?}");
            let ((streamed, streamed_pages), (whole, whole_pages)) = paged_both_ways(&doc);
            assert!(streamed == whole, "{layout:?}");
            assert_eq!(
                streamed_pages.expect("streamed segments").ranges,
                whole_pages.expect("node segments").ranges,
                "{layout:?}"
            );
        }
    }

    /// A control character the writer drops can sit inside "arXiv"; the stamp guard must see the
    /// word as written, so the streamed and node renderings still agree.
    #[test]
    fn should_see_an_arxiv_stamp_split_by_a_control_character() {
        let stamp = "ar\u{1}Xiv:2401.12345v2 [cs.CL] 9 Jan 2024";
        let cells: Vec<Vec<String>> = (0..2048).map(|_| vec!["xx".to_string(), "xx".to_string()]).collect();
        for variant in 0..3 {
            let mut builder = InternalDocumentBuilder::new("pdf");
            let mut cells = cells.clone();
            if variant == 2 {
                cells[100][1] = stamp.to_string();
            }
            builder.push_table(
                crate::types::Table {
                    cells,
                    has_header: true,
                    ..Default::default()
                },
                None,
                None,
            );
            match variant {
                0 => drop(builder.push_paragraph(&format!("Body text. {stamp}"), vec![], None, None)),
                1 => drop(builder.push_heading(2, &format!("Head {stamp}"), None, None)),
                _ => drop(builder.push_paragraph("Body text.", vec![], None, None)),
            }
            let doc = builder.build();
            assert_eq!(
                render_with_streaming(&doc, false),
                render_with_streaming(&doc, true),
                "variant {variant}"
            );
        }
    }

    #[test]
    fn should_keep_small_and_annotated_tables_on_the_node_path() {
        let cells = hostile_cells(7, 20, 4, false);
        assert!(
            has_table_nodes(&table_document(&cells, true), true),
            "a small table stays nodes"
        );
        let cells = hostile_cells(8, 900, 7, false);
        let mut with_stamp = cells.clone();
        with_stamp[500][2] = "arXiv:1234.56789v1 [cs.CL] 1 Jan 2020".into();
        assert!(
            has_table_nodes(&table_document(&with_stamp, true), true),
            "a cell the document-wide stamp pass may cut stays nodes"
        );
        let mut with_backtick = cells;
        with_backtick[10][1] = "a`b".into();
        let mut unescaped = table_document(&with_backtick, true);
        unescaped.escape_markdown = false;
        assert!(
            has_table_nodes(&unescaped, true),
            "backticks with escaping off stay nodes"
        );
        assert!(!has_table_nodes(&table_document(&with_backtick, true), true));
    }
    use super::*;

    #[test]
    fn should_keep_the_escape_of_a_definition_label_that_runs_over_lines() {
        let escaped = "[a\\\nb\\]: javascript:c";
        assert_eq!(unescape_closing_brackets(escaped), escaped);
    }

    #[test]
    fn should_keep_the_escape_that_would_otherwise_close_an_unsafe_link() {
        for escape_markdown in [true, false] {
            for (text, expected) in [
                ("[a](javascript:b)", "[a\\](javascript:b)"),
                ("![a](vbscript:b)", "\\![a\\](vbscript:b)"),
                ("[a]: javascript:b", "[a\\]: javascript:b"),
                ("[x] [a]: javascript:b", "[x] [a]: javascript:b"),
                ("[a](https://example.com)", "[a](https://example.com)"),
                ("[1](see page 4)", "[1](see page 4)"),
                ("[1]: Results: good", "[1]: Results: good"),
                ("array[0]", "array[0]"),
            ] {
                let mut builder = crate::types::internal_builder::InternalDocumentBuilder::new("test");
                builder.push_paragraph(text, vec![], None, None);
                let mut doc = builder.build();
                doc.escape_markdown = escape_markdown;
                assert_eq!(
                    render_markdown(&doc),
                    format!("{expected}\n"),
                    "{escape_markdown}: {text}"
                );
            }
        }
    }
    use crate::types::internal_builder::InternalDocumentBuilder;

    /// #### FAILS against unfixed code
    /// `InternalElement::set_list_item_source_label` does not exist on unfixed
    /// code, so this test does not compile without the fix -- the compatibility
    /// story an additive attribute (rather than a field on the `Copy`
    /// `ElementKind` enum) is built around. Once compiled, it proves the
    /// renderer half of the ordinal-discarding defect: a captured literal
    /// source marker ("B.", from Exhibit B of the ground-truth ordinance) must
    /// reach the rendered markdown verbatim, not get replaced by comrak's
    /// synthesized sequential "1.". This constructs the element directly and
    /// sets the label by hand because the PDF pipeline call site that would
    /// capture it (`pdf::structure::assembly::push_paragraph_element`) is
    /// outside this task's file scope -- see the task report for that half.
    #[cfg(feature = "pdf")]
    #[test]
    fn render_markdown_preserves_a_literal_list_item_source_label() {
        use crate::types::internal::{ElementKind, InternalElement};

        let mut doc = InternalDocument::new("pdf");
        doc.push_element(InternalElement::text(ElementKind::ListStart { ordered: true }, "", 0));
        let mut item = InternalElement::text(
            ElementKind::ListItem { ordered: true },
            "General Provisions, Definitions, and Exhibits.",
            1,
        );
        item.set_list_item_source_label("B.");
        doc.push_element(item);
        doc.push_element(InternalElement::text(ElementKind::ListEnd, "", 0));

        let rendered = render_markdown(&doc);

        // CommonMark's ordered marker is an auto-incrementing decimal and cannot express
        // a lettered label like "B.", so an item carrying a source label is rendered as a
        // bullet with the label as leading text. Two requirements, both non-negotiable:
        // the label survives (unfixed code drops it), and no synthesized ordinal appears
        // beside it (a "1." next to "B." renumbers a document cross-referenced by clause).
        assert!(
            rendered.contains("- B. General Provisions, Definitions, and Exhibits."),
            "expected the literal source label \"B.\" on a bullet, got: {rendered}"
        );
        assert!(
            !rendered.contains("1."),
            "a synthesized ordinal must not compete with the document's own label, got: {rendered}"
        );
    }

    #[test]
    fn should_keep_issue_2275_table_tildes_when_escaping_disabled() {
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_table_from_cells(&[vec!["Value".into()], vec!["H~2~O".into()]], None, None);
        let mut doc = builder.build();
        doc.escape_markdown = false;
        assert_eq!(render_markdown(&doc), "| Value |\n| --- |\n| H~2~O |\n");
    }

    #[test]
    fn should_keep_issue_2275_table_carets_when_escaping_disabled() {
        for cell in ["10^9^/l", "10^9^ H~2~O"] {
            let mut builder = InternalDocumentBuilder::new("test");
            builder.push_table_from_cells(&[vec!["Value".into()], vec![cell.into()]], None, None);
            let mut doc = builder.build();
            doc.escape_markdown = false;
            assert_eq!(render_markdown(&doc), format!("| Value |\n| --- |\n| {cell} |\n"));
        }
    }

    #[test]
    fn should_escape_issue_2275_literal_carets_by_default() {
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_table_from_cells(&[vec!["Value".into()], vec!["10^9^/l".into()]], None, None);
        let doc = builder.build();
        assert!(doc.escape_markdown);
        assert_eq!(render_markdown(&doc), "| Value |\n| --- |\n| 10\\^9\\^/l |\n");
    }

    #[test]
    fn should_keep_issue_2275_prose_tildes_when_escaping_disabled() {
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_paragraph("H~2~O and ~literal~", vec![], None, None);
        let mut doc = builder.build();
        doc.escape_markdown = false;
        assert_eq!(render_markdown(&doc), "H~2~O and ~literal~\n");
    }

    #[test]
    fn should_keep_issue_2275_html_like_text_escaped_beside_tildes() {
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_paragraph("<img src=x>~x~", vec![], None, None);
        let mut doc = builder.build();
        doc.escape_markdown = false;
        let arena = Arena::new();
        let root = build_comrak_ast(&doc, &arena);
        keep_text_script_markers_unescaped(root, &arena);
        let mut raw_tokens = 0;
        for node in root.descendants() {
            match &node.data.borrow().value {
                NodeValue::HtmlInline(_) | NodeValue::HtmlBlock(_) => panic!("source text became HTML"),
                NodeValue::Raw(payload) => {
                    assert_eq!(payload, "~");
                    raw_tokens += 1;
                }
                _ => {}
            }
        }
        assert_eq!(raw_tokens, 2);
        let markdown = render_markdown(&doc);
        // ~keep the escaped `<` is what keeps the text from being HTML; the bare `>` closes nothing (#3802)
        assert_eq!(markdown, "\\<img src=x>~x~\n");
        let parsed = comrak::parse_document(&arena, &markdown, &comrak_options());
        assert_eq!(
            parsed
                .descendants()
                .filter(|node| matches!(
                    node.data.borrow().value,
                    NodeValue::HtmlInline(_) | NodeValue::HtmlBlock(_)
                ))
                .count(),
            0
        );
    }

    #[test]
    fn should_escape_issue_2275_literal_tildes_by_default() {
        let mut builder = InternalDocumentBuilder::new("test");
        builder.push_paragraph("H~2~O", vec![], None, None);
        builder.push_table_from_cells(&[vec!["Value".into()], vec!["H~2~O".into()]], None, None);
        let doc = builder.build();
        assert!(doc.escape_markdown);
        assert_eq!(
            render_markdown(&doc),
            "H\\~2\\~O\n\n| Value |\n| --- |\n| H\\~2\\~O |\n"
        );
    }

    #[test]
    fn should_preserve_issue_2275_backslash_tildes_in_inline_and_fenced_code() {
        let inline = r"\~literal~";
        let fenced = "\\~literal~\n~~~\n`\\~`";
        for escape_markdown in [false, true] {
            let mut builder = InternalDocumentBuilder::new("test");
            builder.push_paragraph(
                inline,
                vec![crate::types::builder::code(0, inline.len() as u32)],
                None,
                None,
            );
            builder.push_code(fenced, Some("text"), None, None);
            builder.push_paragraph("H~2~O", vec![], None, None);
            let mut doc = builder.build();
            doc.escape_markdown = escape_markdown;
            let markdown = render_markdown(&doc);
            let arena = Arena::new();
            let root = comrak::parse_document(&arena, &markdown, &comrak_options());
            let literals: Vec<_> = root
                .descendants()
                .filter_map(|node| match &node.data.borrow().value {
                    NodeValue::Code(code) => Some(code.literal.clone()),
                    NodeValue::CodeBlock(code) => Some(code.literal.clone()),
                    _ => None,
                })
                .collect();
            assert_eq!(
                literals,
                [inline.to_string(), format!("{fenced}\n")],
                "escape_markdown={escape_markdown}: {markdown}"
            );
        }
    }

    #[test]
    fn annotation_author_and_text_stay_on_their_bullet() {
        let annotation = PdfAnnotation {
            annotation_type: crate::types::annotations::PdfAnnotationType::Text,
            content: Some("one\r\n\n- two <i> [x](y)".to_string()),
            page_number: 2,
            bounding_box: None,
            author: Some("A\n# B".to_string()),
            modified: None,
            marked_text: None,
            color: None,
            subject: None,
            quad_points: None,
            vertices: None,
            ink_list: None,
            measure: None,
        };
        assert_eq!(
            render_annotations_markdown(&[annotation]),
            "## Annotations\n\n- **Text** (page 2) by A # B: one - two \\<i> \\[x\\](y)\n"
        );
    }

    /// Issue #1292: by default, prose containing a leading `#06-18`-style token
    /// keeps its backslash escapes so the markdown round-trips safely through a
    /// CommonMark parser. This must remain the behavior when `escape_markdown`
    /// is left at its default (`true`).
    #[test]
    fn render_markdown_default_escapes_leading_hash_and_dash_in_prose() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_paragraph("#06-18 widget replacement", vec![], None, None);
        let doc = b.build();
        assert!(doc.escape_markdown, "escape_markdown must default to true");

        let rendered = render_markdown(&doc);
        assert!(
            rendered.contains("\\#06-18"),
            "expected default rendering to keep the backslash escape: {rendered}"
        );
    }

    /// Issue #1292: a bare "- clause" paragraph must still render with its
    /// leading dash escaped by default, otherwise a CommonMark parser would
    /// reinterpret it as a list item.
    #[test]
    fn render_markdown_default_escapes_leading_dash_in_prose() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_paragraph("- clause applies here", vec![], None, None);
        let doc = b.build();

        let rendered = render_markdown(&doc);
        assert!(
            rendered.contains("\\- clause"),
            "expected default rendering to escape a leading dash: {rendered}"
        );
    }

    /// Issue #1292: `escape_markdown = false` strips the `#`/`-` escapes so prose
    /// reads identically to the (always-clean) table cell text.
    #[test]
    fn render_markdown_escape_markdown_false_yields_clean_prose() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_paragraph("#06-18 widget replacement", vec![], None, None);
        b.push_paragraph("- clause applies here", vec![], None, None);
        let mut doc = b.build();
        doc.escape_markdown = false;

        let rendered = render_markdown(&doc);
        assert!(
            rendered.contains("#06-18 widget replacement"),
            "expected clean, unescaped hash: {rendered}"
        );
        assert!(!rendered.contains("\\#06-18"), "escape must be stripped: {rendered}");
        assert!(
            rendered.contains("- clause applies here"),
            "expected clean, unescaped dash: {rendered}"
        );
        assert!(!rendered.contains("\\- clause"), "escape must be stripped: {rendered}");
    }

    /// With escaping off, an underscore that could open emphasis or a thematic break is `_` in prose and table cells
    /// alike; by default it stays `&#95;`. In both modes a `&#95;` in the source stays one. Math in prose and display
    /// math on one line (a line opening with `=` would start a block) follow the same rule.
    #[test]
    fn escape_markdown_false_writes_underscores_literally() {
        use crate::types::document_structure::{AnnotationKind, TextAnnotation};
        let mut builder = InternalDocumentBuilder::new("pdf");
        builder.push_paragraph("uau2--_a,2=P2--P_ and _x_", vec![], None, None);
        builder.push_paragraph("1) ___", vec![], None, None);
        builder.push_paragraph("source &#95; stays", vec![], None, None);
        for (text, math, display) in [
            ("$x^{2}_{3}$", "$x^{2}_{3}$", false),
            ("ratio $\u{2327}_{p}$ here", "$\u{2327}_{p}$", false),
            ("$$=\\mathrm{R}_{e}$$", "$$=\\mathrm{R}_{e}$$", true),
        ] {
            let start = text.find(math).unwrap() as u32;
            let span = TextAnnotation {
                start,
                end: start + math.len() as u32,
                kind: AnnotationKind::math(display),
            };
            builder.push_paragraph(text, vec![span], None, None);
        }
        builder.push_table_from_cells(&[vec!["Value".into()], vec!["_x_".into()]], None, None);
        let mut doc = builder.build();
        let math = "$x^{2}_{3}$\n\nratio $\u{2327}_{p}$ here\n\n$$=\\mathrm{R}_{e}$$";
        let escaped_math = math.replace("}_", "}&#95;").replace("\u{2327}_", "\u{2327}&#95;");
        for (escape_markdown, expected) in [
            (
                false,
                format!(
                    "uau2--_a,2=P2--P_ and _x_\n\n1) ___\n\nsource &#95; stays\n\n{math}\n\n| Value |\n| --- |\n| _x_ |\n"
                ),
            ),
            (
                true,
                format!(
                    "uau2--&#95;a,2=P2--P_ and &#95;x_\n\n1\\) &#95;&#95;&#95;\n\nsource &\\#95; stays\n\n{escaped_math}\n\n| Value |\n| --- |\n| &#95;x_ |\n"
                ),
            ),
        ] {
            doc.escape_markdown = escape_markdown;
            assert_eq!(render_markdown(&doc), expected, "escape_markdown={escape_markdown}");
        }
        // A bare `_` after a raw backslash would be read back as `\_`, so the backslash is a reference.
        let math = "$a\\_b$";
        let span = TextAnnotation {
            start: 0,
            end: math.len() as u32,
            kind: AnnotationKind::math(false),
        };
        let mut builder = InternalDocumentBuilder::new("pdf");
        builder.push_paragraph(math, vec![span], None, None);
        let mut doc = builder.build();
        doc.escape_markdown = false;
        assert_eq!(render_markdown(&doc), "$a&#92;_b$\n");
    }

    /// Issue #3802: `escape_markdown = false` also strips the escapes of `<`, `>`, `!`,
    /// `` ` `` and `\\`, so prose comes through as written.
    #[test]
    fn render_markdown_escape_markdown_false_keeps_angle_brackets_bang_backtick_and_backslash() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_paragraph("Price < 5 EUR, quantity > 10 units", vec![], None, None);
        b.push_paragraph("Build 6.1 !beta, path C:\\reports, it`s", vec![], None, None);
        let mut doc = b.build();
        doc.escape_markdown = false;

        assert_eq!(
            render_markdown(&doc),
            "Price < 5 EUR, quantity > 10 units\n\nBuild 6.1 !beta, path C:\\reports, it`s\n"
        );
    }

    /// Issue #1292: with `escape_markdown = false`, the same literal text rendered
    /// in prose and inside a table cell must be byte-identical, since table cells
    /// are never escaped.
    #[test]
    fn render_markdown_escape_markdown_false_matches_table_cell_rendering() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_paragraph("#06-18 widget replacement", vec![], None, None);
        b.push_table_from_cells(
            &[
                vec!["Part".to_string(), "Description".to_string()],
                vec!["#06-18".to_string(), "Widget".to_string()],
            ],
            None,
            None,
        );
        let mut doc = b.build();
        doc.escape_markdown = false;

        let rendered = render_markdown(&doc);
        assert!(
            rendered.contains("#06-18 widget replacement"),
            "prose must be clean: {rendered}"
        );
        assert!(
            rendered.contains("| #06-18 "),
            "table cell must remain clean and unescaped: {rendered}"
        );
        assert!(
            !rendered.contains("\\#06-18"),
            "no escaped variant should appear anywhere: {rendered}"
        );
    }

    /// Issue #1297: by default (`table_anchors = false`), rendered markdown
    /// contains no `[TABLE:...]` marker, so existing output stays unchanged.
    #[test]
    fn render_markdown_default_has_no_table_anchor() {
        let mut b = InternalDocumentBuilder::new("test");
        let idx = b.push_table_from_cells(&[vec!["A".to_string(), "B".to_string()]], None, None);
        let mut doc = b.build();
        doc.tables[idx as usize].table_id = Some("table-1".to_string());
        assert!(!doc.table_anchors, "table_anchors must default to false");

        let rendered = render_markdown(&doc);
        assert!(
            !rendered.contains("[TABLE:"),
            "no anchor should appear when table_anchors is disabled: {rendered}"
        );
    }

    /// Issue #1297: with `table_anchors = true`, rendered markdown contains a
    /// `[TABLE:{table_id}]` marker immediately before the table's markdown.
    #[test]
    fn render_markdown_table_anchors_enabled_emits_marker() {
        let mut b = InternalDocumentBuilder::new("test");
        let idx = b.push_table_from_cells(
            &[
                vec!["Name".to_string(), "Age".to_string()],
                vec!["Alice".to_string(), "30".to_string()],
            ],
            None,
            None,
        );
        let mut doc = b.build();
        doc.tables[idx as usize].table_id = Some("table-1".to_string());
        doc.table_anchors = true;

        let rendered = render_markdown(&doc);
        assert!(
            rendered.contains("[TABLE:table-1]"),
            "expected the table anchor marker: {rendered}"
        );

        let anchor_pos = rendered.find("[TABLE:table-1]").unwrap();
        let table_pos = rendered.find("| Name").unwrap();
        assert!(
            anchor_pos < table_pos,
            "anchor must precede the table markdown: {rendered}"
        );
    }

    /// Issue #1297: when a table has no `table_id`, no anchor is emitted even
    /// with `table_anchors = true` (nothing to reference).
    #[test]
    fn render_markdown_table_anchors_enabled_without_table_id_emits_no_marker() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_table_from_cells(&[vec!["A".to_string(), "B".to_string()]], None, None);
        let mut doc = b.build();
        doc.table_anchors = true;

        let rendered = render_markdown(&doc);
        assert!(
            !rendered.contains("[TABLE:"),
            "no anchor should appear without a table_id: {rendered}"
        );
    }

    #[test]
    fn render_markdown_strips_arxiv_watermark_by_default() {
        let mut builder = InternalDocumentBuilder::new("pdf");
        builder.push_paragraph(
            "Research title 7 arXiv:2401.12345v2 [cs.CL] 9 Jan 2024",
            vec![],
            None,
            None,
        );
        let document = builder.build();

        let rendered = render_markdown(&document);

        assert!(!rendered.contains("arXiv:2401.12345v2"));
    }

    #[test]
    fn render_markdown_preserves_arxiv_watermark_when_enabled() {
        let mut builder = InternalDocumentBuilder::new("pdf");
        builder.push_paragraph(
            "Research title 7 arXiv:2401.12345v2 [cs.CL] 9 Jan 2024",
            vec![],
            None,
            None,
        );
        let mut document = builder.build();
        document.include_watermarks = true;

        let rendered = render_markdown(&document);

        assert!(rendered.contains("arXiv:2401.12345v2 [cs.CL] 9 Jan 2024"));
    }

    fn rendered_paragraphs(paragraphs: &[&str]) -> String {
        let mut builder = InternalDocumentBuilder::new("pdf");
        for text in paragraphs {
            builder.push_paragraph(text, vec![], None, None);
        }
        render_markdown(&builder.build())
    }

    #[test]
    fn render_markdown_strips_only_the_stamp_from_the_end_of_a_block() {
        let rendered = rendered_paragraphs(&["Research title 7 arXiv:2401.12345v2 [cs.CL] 9 Jan 2024"]);

        assert!(rendered.contains("Research title 7"), "{rendered}");
        assert!(!rendered.contains("arXiv"), "{rendered}");
    }

    #[test]
    fn render_markdown_keeps_a_short_versioned_citation() {
        let rendered = rendered_paragraphs(&["[12] A. Author, A title, arXiv:2107.09275v2 [hep-ph]."]);

        assert!(
            rendered.contains("A. Author, A title, arXiv:2107.09275v2"),
            "{rendered}"
        );
    }

    #[test]
    fn render_markdown_keeps_a_short_unversioned_citation() {
        let rendered = rendered_paragraphs(&["[11] J. Doe, A short title, arXiv:2107.09275 [hep-ph]."]);

        assert!(
            rendered.contains("J. Doe, A short title, arXiv:2107.09275"),
            "{rendered}"
        );
    }

    #[test]
    fn render_markdown_keeps_a_citation_that_ends_at_the_bare_identifier() {
        let citation = "The earlier study by Doe and Smith, Journal of Examples 12, 345 (2021), arXiv:2107.09275";
        let rendered = rendered_paragraphs(&[citation]);

        assert!(rendered.contains(citation), "{rendered}");
    }

    #[test]
    fn render_markdown_removes_a_stamp_block_without_touching_the_block_before_it() {
        let rendered = rendered_paragraphs(&["The first block ends here.", "arXiv:2206.01062v1 [cs.CV] 2 Jun 2022"]);

        assert!(rendered.contains("The first block ends here."), "{rendered}");
        assert!(!rendered.contains("arXiv"), "{rendered}");
    }

    #[test]
    fn render_markdown_keeps_a_stamp_that_is_followed_by_more_text_in_its_block() {
        use crate::types::document_structure::{AnnotationKind, TextAnnotation};

        let text = "Body arXiv:2401.12345v2 [cs.CL] 9 Jan 2024 after";
        let start = text.find("after").unwrap() as u32;
        let bold = TextAnnotation {
            start,
            end: start + 5,
            kind: AnnotationKind::Bold,
        };
        let mut builder = InternalDocumentBuilder::new("pdf");
        builder.push_paragraph(text, vec![bold], None, None);

        let rendered = render_markdown(&builder.build());

        assert!(rendered.contains("arXiv:2401.12345v2"), "{rendered}");
    }

    #[test]
    fn table_row_dash_escape_is_removed_and_prose_keeps_it() {
        let input = "- \\- item\n\n| a | \\- | \\\\-x | \\-1 |\n| --- | --- | --- | --- |\n\\- prose\n";
        let expected = "- \\- item\n\n| a | - | \\\\-x | -1 |\n| --- | --- | --- | --- |\n\\- prose\n";
        assert_eq!(unescape_markdown_output(input.to_string(), true), expected);
    }

    #[test]
    fn unescape_backslash_sequences_empty_input_returns_borrowed() {
        let result = unescape_backslash_sequences("", &['_']);
        assert!(matches!(result, Cow::Borrowed(_)));
        assert_eq!(result, "");
    }

    #[test]
    fn unescape_backslash_sequences_no_targets_returns_borrowed() {
        let input = "hello world no escapes here";
        let result = unescape_backslash_sequences(input, &['_', '[', ']', '(', ')']);
        assert!(
            matches!(result, Cow::Borrowed(_)),
            "expected Cow::Borrowed when no target sequence present"
        );
        assert_eq!(result, input);
    }

    #[test]
    fn unescape_backslash_sequences_single_hit_returns_owned_correct_content() {
        let result = unescape_backslash_sequences("hello\\_world", &['_']);
        assert!(matches!(result, Cow::Owned(_)));
        assert_eq!(result, "hello_world");
    }

    #[test]
    fn unescape_backslash_sequences_multiple_targets_all_replaced() {
        let input = "\\[link\\](url\\) and \\[another\\]";
        let result = unescape_backslash_sequences(input, &['[', ']', '(', ')']);
        assert!(matches!(result, Cow::Owned(_)));
        assert_eq!(result, "[link](url) and [another]");
    }

    #[test]
    fn unescape_backslash_sequences_backslash_not_followed_by_target_is_kept() {
        let input = "foo\\nbar";
        let result = unescape_backslash_sequences(input, &['_']);
        assert!(matches!(result, Cow::Borrowed(_)));
        assert_eq!(result, "foo\\nbar");
    }

    #[test]
    fn unescape_backslash_sequences_roundtrip_vs_chained_replace() {
        let input = "a\\_b\\[c\\]d\\(e\\)f";
        let expected = input
            .replace("\\_", "_")
            .replace("\\[", "[")
            .replace("\\]", "]")
            .replace("\\(", "(")
            .replace("\\)", ")");
        let result = unescape_backslash_sequences(input, &['_', '[', ']', '(', ')']);
        assert_eq!(result.as_ref(), expected.as_str());
    }

    #[test]
    fn collapse_excess_newlines_empty_returns_borrowed() {
        let result = collapse_excess_newlines("");
        assert!(matches!(result, Cow::Borrowed(_)));
    }

    #[test]
    fn collapse_excess_newlines_no_triple_newline_returns_borrowed() {
        let input = "line1\n\nline2\n";
        let result = collapse_excess_newlines(input);
        assert!(
            matches!(result, Cow::Borrowed(_)),
            "expected Cow::Borrowed when no \\n\\n\\n present"
        );
        assert_eq!(result, input);
    }

    #[test]
    fn collapse_excess_newlines_triple_newline_collapsed_to_double() {
        let result = collapse_excess_newlines("a\n\n\nb");
        assert!(matches!(result, Cow::Owned(_)));
        assert_eq!(result, "a\n\nb");
    }

    #[test]
    fn collapse_excess_newlines_many_newlines_collapsed() {
        let result = collapse_excess_newlines("a\n\n\n\n\n\nb");
        assert_eq!(result, "a\n\nb");
    }

    #[test]
    fn collapse_excess_newlines_equivalent_to_while_replace() {
        let input = "p1\n\n\n\np2\n\n\np3\n\n";
        let mut expected = input.to_string();
        while expected.contains("\n\n\n") {
            expected = expected.replace("\n\n\n", "\n\n");
        }
        let result = collapse_excess_newlines(input);
        assert_eq!(result.as_ref(), expected.as_str());
    }

    fn paragraph_doc(text: &str, marked: bool) -> InternalDocument {
        use crate::types::internal::{ElementKind, InternalElement, MARKDOWN_ROW_LINES_ATTRIBUTE};

        let mut doc = InternalDocument::new("image");
        let mut paragraph = InternalElement::text(ElementKind::Paragraph, text, 0);
        if marked {
            paragraph
                .attributes
                .get_or_insert_with(Default::default)
                .insert(MARKDOWN_ROW_LINES_ATTRIBUTE.to_string(), String::new());
        }
        doc.push_element(paragraph);
        doc
    }

    #[test]
    fn a_row_lines_paragraph_renders_each_line_as_its_own_paragraph() {
        let marked = paragraph_doc("Water .... 36\r\n\nStreet .... 17\nPool .... 16\n", true);
        assert_eq!(
            render_markdown(&marked).trim_end(),
            "Water .... 36\n\nStreet .... 17\n\nPool .... 16"
        );
    }

    #[test]
    fn a_paragraph_without_the_row_lines_marker_keeps_joining_its_lines() {
        let unmarked = paragraph_doc("Water .... 36\nStreet .... 17", false);
        assert_eq!(render_markdown(&unmarked).trim_end(), "Water .... 36 Street .... 17");
    }
}

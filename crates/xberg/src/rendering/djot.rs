//! Render an `InternalDocument` to Djot markup.

use std::borrow::Cow;
use std::cell::RefCell;

use crate::types::annotations::PdfAnnotation;
use crate::types::document_structure::AnnotationKind;
use crate::types::internal::{
    ElementKind, HARD_LINE_BREAKS_ATTRIBUTE, InternalDocument, InternalElement, LIST_ITEM_BLOCK_ATTRIBUTE,
    MarkdownInlineImage,
};
use crate::types::render_settings::{
    RenderCodeBlockStyle, RenderHighlightStyle, RenderLinkStyle, RenderSettings, RenderUrlEscapeStyle,
};

use super::common::{
    FootnoteCollector, NestingKind, RenderState, admonition_body_ends, annotated_math, annotation_display_text,
    annotation_type_label, apply_blockquote_prefix, decimal_ordinal, ensure_trailing_newline, finalize_output,
    get_admonition_kind, get_admonition_title, get_language, handle_container_end, holds_admonition_blocks,
    is_body_element, is_container_end, normalize_inline_text, parse_metadata_entries, push_with_bq,
    render_nested_annotated_text, render_table_djot, safe_image_url, safe_link_url,
};
use super::comrak_bridge::{fill_inline_images, image_ocr_content, marked_sentence, stands_in_sentence};
use super::style::{
    bullet, escape_djot_text, escapes_text, front_matter, indent_step, largest_bracketed_number, pad_tables,
    percent_encode_url, wrap_djot,
};

mod inert;

/// How one rendering writes inline markup, and the link destinations it has numbered.
struct Spelling<'a> {
    settings: &'a RenderSettings,
    /// The destination and title of each reference link, in the order of their numbers.
    references: RefCell<Vec<(String, Option<String>)>>,
    /// The reference numbers below this one are written in the text.
    taken: usize,
}

impl<'a> Spelling<'a> {
    fn new(settings: &'a RenderSettings) -> Self {
        Self {
            settings,
            references: RefCell::default(),
            taken: 0,
        }
    }

    /// What follows the `]` of a link or an image: the destination in parentheses, or the number
    /// of its reference definition.
    fn target(&self, url: &str, title: Option<&str>) -> String {
        let url = if self.settings.url_escape_style == RenderUrlEscapeStyle::Percent {
            percent_encode_url(url)
        } else {
            Cow::Borrowed(url)
        };
        if self.settings.link_style == RenderLinkStyle::Reference && !url.is_empty() {
            let reference = (url.into_owned(), title.map(str::to_string));
            let mut references = self.references.borrow_mut();
            let index = references
                .iter()
                .position(|known| *known == reference)
                .unwrap_or_else(|| {
                    references.push(reference);
                    references.len() - 1
                });
            return format!("[{}]", self.taken + index + 1);
        }
        let url = escape_djot_destination(&url);
        match title {
            Some(title) => format!("({url} \"{}\")", escape_djot_title(title)),
            None => format!("({url})"),
        }
    }

    /// The reference definitions. Djot gives a definition its title as an attribute on the line
    /// above, and reads no whitespace in the address.
    fn definitions(&self) -> String {
        let mut block = String::new();
        for (index, (url, title)) in self.references.borrow().iter().enumerate() {
            if let Some(title) = title {
                let title = title.replace(['\r', '\n'], " ");
                let title = title.replace('\\', "\\\\").replace('"', "\\\"");
                block.push_str(&format!("{{title=\"{title}\"}}\n"));
            }
            let url = url.replace(' ', "%20").replace('\r', "%0D").replace('\n', "%0A");
            block.push_str(&format!("[{}]: {url}\n", self.taken + index + 1));
        }
        block
    }
}

/// Whether a link with this text and destination is written as `<text>`. Djot reads `<text>` as an
/// email address when it holds an `@`, and as an address otherwise.
fn is_autolink(text: &str, url: &str) -> bool {
    let has_scheme = url.split_once(':').is_some_and(|(scheme, _)| {
        scheme.len() > 1
            && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    });
    has_scheme
        && !text.contains(|c: char| c.is_whitespace() || matches!(c, '<' | '>'))
        && if text.contains('@') {
            !text.contains(':') && url.strip_prefix("mailto:") == Some(text)
        } else {
            text == url
        }
}

/// Render an `InternalDocument` to Djot markup.
pub(crate) fn render_djot(doc: &InternalDocument) -> String {
    render_djot_inner(doc, None).0
}

/// Render Djot once and split it into per-page byte ranges for page-tagged documents.
pub(crate) fn render_djot_paged(
    doc: &InternalDocument,
    page_of_element: &[Option<u32>],
) -> (String, Option<super::paged::PageSegments>) {
    render_djot_inner(doc, Some(page_of_element))
}

fn render_djot_inner(
    doc: &InternalDocument,
    page_of_element: Option<&[Option<u32>]>,
) -> (String, Option<super::paged::PageSegments>) {
    let settings = &doc.render_settings;
    let mut spelling = Spelling::new(settings);
    if settings.link_style == RenderLinkStyle::Reference {
        spelling.taken = largest_bracketed_number(doc);
    }
    let footnotes = FootnoteCollector::new(doc);
    let mut state = RenderState::default();
    let mut out = String::with_capacity(doc.elements.len() * 80);
    if let Some(front) = front_matter(settings, &doc.metadata) {
        out.push_str(&front);
        out.push('\n');
    }
    // Where the text of the last block written ends, while that block can take an inline
    // footnote marker. A `FootnoteRef` follows the block that cites it.
    let mut inline_block_end: Option<usize> = None;
    // A list item is written as one line ending in a single newline. A block written right
    // after it would continue the item's paragraph lazily, so it gets a blank line first.
    let mut after_list_item = false;
    let mut last_item_depth = 0;
    // The column where the text of the open list item starts at each list depth: a block the item
    // holds after its own text is indented to it, or Djot ends the item at that block. One per
    // depth, so a block after a sublist uses the outer item's column, not the child's.
    let mut item_columns: Vec<usize> = Vec::new();
    let mut spans: Option<Vec<(usize, Option<u32>)>> = page_of_element.map(|_| Vec::new());
    let admonition_ends = admonition_body_ends(&doc.elements);
    // A fence closes every div opened with no more colons than it has, so an outer one is longer.
    let max_admonition_depth = doc
        .elements
        .iter()
        .filter(|elem| elem.kind == ElementKind::Admonition)
        .map(InternalElement::admonition_depth)
        .max()
        .unwrap_or(0);
    // The fence length and blockquote depth of each admonition whose body is being written.
    let mut open_admonitions: Vec<(usize, usize)> = Vec::new();

    for (i, elem) in doc.elements.iter().enumerate() {
        let is_footnote_ref = elem.kind == ElementKind::FootnoteRef;
        let page = page_of_element.and_then(|map| map.get(i).copied().flatten());
        (|| {
            if !is_body_element(elem) || (stands_in_sentence(elem) && image_ocr_content(doc, elem).is_none()) {
                return;
            }

            if is_container_end(elem) {
                handle_container_end(&elem.kind, &mut state);
                if after_list_item && elem.kind == ElementKind::ListEnd && state.list_depth() == 0 {
                    push_with_bq(&mut out, "\n", state.blockquote_depth());
                    after_list_item = false;
                }
                return;
            }

            state.pop_to_depth(elem.depth);

            let bq_depth = state.blockquote_depth();

            if after_list_item && starts_a_block(elem.kind) {
                push_with_bq(&mut out, "\n", bq_depth);
                after_list_item = false;
            }

            let block_start = out.len();
            match elem.kind {
                ElementKind::ListItem { ordered } => {
                    // A sublist cannot interrupt the item's paragraph. The parent's next
                    // item needs no blank line: its marker ends the sublist. ~keep
                    if after_list_item && state.list_depth() > last_item_depth {
                        push_with_bq(&mut out, "\n", bq_depth);
                    }
                    last_item_depth = state.list_depth();
                    let column = push_list_item(&mut out, elem, ordered, &mut state, bq_depth, &spelling);
                    item_columns.truncate(state.list_depth().saturating_sub(1));
                    item_columns.resize(state.list_depth(), 0);
                    if let Some(last) = item_columns.last_mut() {
                        *last = column;
                    }
                }
                ElementKind::Table { table_index } => push_table(&mut out, doc, table_index, bq_depth, &spelling),
                ElementKind::Image { image_index } => {
                    if !push_image(&mut out, doc, elem, image_index, bq_depth, &spelling) {
                        return;
                    }
                }
                ElementKind::FootnoteRef => {
                    if let Some(n) = footnotes.ref_number(i as u32) {
                        push_footnote_marker(&mut out, &mut inline_block_end, n, bq_depth);
                    }
                }
                ElementKind::ListStart { ordered } => {
                    state.push_container(NestingKind::List { ordered, item_count: 0 }, elem.depth);
                }
                ElementKind::QuoteStart => state.push_container(NestingKind::BlockQuote, elem.depth),
                ElementKind::GroupStart => state.push_container(NestingKind::Group, elem.depth),
                ElementKind::Admonition if holds_admonition_blocks(elem) => {
                    let fence = 3 + max_admonition_depth.saturating_sub(elem.admonition_depth());
                    push_with_bq(&mut out, &admonition_opening(elem, fence), bq_depth);
                    open_admonitions.push((fence, bq_depth));
                }
                _ => push_block(&mut out, elem, bq_depth, &doc.source_format, &spelling),
            }

            if matches!(elem.kind, ElementKind::ListItem { .. }) {
                after_list_item = true;
            } else if state.list_depth() > 0
                && elem
                    .attributes
                    .as_ref()
                    .is_some_and(|attributes| attributes.contains_key(LIST_ITEM_BLOCK_ATTRIBUTE))
            {
                item_columns.truncate(state.list_depth());
                let item_column = item_columns.last().copied().unwrap_or(0);
                indent_written(&mut out, block_start, item_column, bq_depth);
            }

            inline_block_end = inline_block_end_after(elem, &out, bq_depth, inline_block_end);
        })();
        for _ in 0..admonition_ends[i] {
            if let Some((fence, bq_depth)) = open_admonitions.pop() {
                close_admonition(&mut out, fence, bq_depth);
                after_list_item = false;
            }
        }
        if let Some(spans) = spans.as_mut() {
            let end = out.len();
            if is_footnote_ref && !spans.is_empty() {
                if let Some(last) = spans.last_mut()
                    && end > last.0
                {
                    last.0 = end;
                }
            } else if end > spans.last().map_or(0, |span| span.0) {
                spans.push((end, page));
            }
        }
    }

    {
        let mut record = |index: Option<usize>, end: usize| {
            if let Some(spans) = spans.as_mut() {
                let page = index.and_then(|i| page_of_element.and_then(|map| map.get(i).copied().flatten()));
                if end > spans.last().map_or(0, |span| span.0) {
                    spans.push((end, page));
                }
            }
        };
        push_definitions(&mut out, doc, &footnotes, &spelling, &mut record);
        let references = spelling.definitions();
        if !references.is_empty() {
            while !out.is_empty() && !out.ends_with("\n\n") {
                out.push('\n');
            }
            out.push_str(&references);
            record(None, out.len());
        }
    }

    if let Some(annotations) = doc.annotations.as_deref() {
        let block = render_annotations_djot(annotations);
        if !block.is_empty() {
            if !out.trim_end().is_empty() {
                out.push('\n');
            }
            out.push_str(&block);
        }
    }

    if let Some(spans) = spans {
        let trimmed_len = out.trim_end().len();
        let content = if trimmed_len == 0 {
            String::new()
        } else {
            let mut content = out[..trimmed_len].to_string();
            content.push('\n');
            content
        };
        let segments = super::paged::segments_from_ends(&spans, trimmed_len);
        (content, segments)
    } else {
        (finalize_output(out), None)
    }
}

/// Write an element whose markup depends on nothing but the element itself. Ends of containers,
/// definitions written after the body and page breaks write nothing.
///
/// A raw block is source markup and is written as it is, as in the Markdown renderer. HTML output
/// escapes it, except internal page markers and, when the extraction config allows raw HTML, blocks
/// in the html format. ~keep
fn push_block(out: &mut String, elem: &InternalElement, bq_depth: usize, source_format: &str, spelling: &Spelling) {
    let block = match elem.kind {
        ElementKind::Title => format!(
            "# {}\n\n",
            render_djot_heading_text(spelling, &elem.text, &elem.annotations)
        ),
        ElementKind::Heading { level } => {
            let hashes = "#".repeat(level as usize);
            let mut text = match marked_sentence(&elem.text, &elem.annotations, elem.attributes.as_ref()) {
                Some((inline, annotations)) => fill_inline_images(
                    &render_djot_heading_text(spelling, &inline.text, &annotations),
                    &inline.images,
                    |image| sentence_image(spelling, image),
                ),
                None => render_djot_heading_text(spelling, &elem.text, &elem.annotations),
            };
            if let Some(label) = elem.list_item_source_label().filter(|label| !label.is_empty()) {
                text = format!("{} {text}", escape_djot_label(label));
            }
            let attributes = crate::rendering::common::heading_attribute_text(source_format, elem.attributes.as_ref());
            text.push_str(&escape_djot_label(&attributes));
            format!("{} {}\n\n", hashes, text)
        }
        ElementKind::Paragraph if elem.is_thematic_break() => "---\n\n".to_string(),
        ElementKind::Paragraph => return push_paragraph(out, elem, bq_depth, spelling),
        ElementKind::Code => code_block(elem, spelling.settings),
        ElementKind::Formula => formula_block(&elem.text),
        ElementKind::Slide { number: _ } => slide_block(spelling, elem),
        ElementKind::DefinitionTerm => format!("{}\n", render_djot_annotated(spelling, &elem.text, &elem.annotations)),
        ElementKind::DefinitionDescription => {
            format!(
                ": {}\n\n",
                render_djot_annotated(spelling, &elem.text, &elem.annotations)
            )
        }
        ElementKind::Admonition => admonition_block(spelling, elem),
        ElementKind::RawBlock => {
            let mut block = elem.text.clone();
            ensure_trailing_newline(&mut block);
            block.push('\n');
            block
        }
        ElementKind::MetadataBlock => metadata_block(&elem.text),
        ElementKind::OcrText { .. } => {
            format!("{}\n\n", render_djot_annotated(spelling, &elem.text, &elem.annotations))
        }
        // Written by the caller, after the body, or not at all.
        ElementKind::ListItem { .. }
        | ElementKind::Table { .. }
        | ElementKind::Image { .. }
        | ElementKind::FootnoteRef
        | ElementKind::FootnoteDefinition
        | ElementKind::CommentRef
        | ElementKind::CommentDefinition
        | ElementKind::Citation
        | ElementKind::PageBreak
        | ElementKind::ListStart { .. }
        | ElementKind::ListEnd
        | ElementKind::QuoteStart
        | ElementKind::QuoteEnd
        | ElementKind::GroupStart
        | ElementKind::GroupEnd => return,
    };
    push_with_bq(out, &block, bq_depth);
}

fn push_paragraph(out: &mut String, elem: &InternalElement, bq_depth: usize, spelling: &Spelling) {
    if let Some(lines) =
        crate::rendering::common::marked_row_lines(&elem.text, &elem.annotations, elem.attributes.as_ref())
    {
        // A literal row is escaped as a whole, so the text escape settings add nothing to it.
        for line in lines {
            let block = format!("{}\n\n", escape_block_prefix(&normalize_inline_text(line), true));
            push_with_bq(out, &block, bq_depth);
        }
    } else {
        let text = render_djot_lines(elem, spelling, "");
        push_with_bq(out, &format!("{text}\n\n"), bq_depth);
    }
}

/// The text of a paragraph or list item: its hard line breaks when the settings keep them, else its
/// sentence, wrapped when the settings ask for that. `indent` leads each continuation line.
fn render_djot_lines(elem: &InternalElement, spelling: &Spelling, indent: &str) -> String {
    let settings = spelling.settings;
    let wrapped = |text: String| {
        if settings.wrap {
            wrap_djot(&text, settings.wrap_width, indent.len(), indent)
        } else {
            text
        }
    };
    let breaks = settings.djot_hard_breaks
        && elem.text.contains('\n')
        && elem
            .attributes
            .as_ref()
            .is_some_and(|attributes| attributes.contains_key(HARD_LINE_BREAKS_ATTRIBUTE))
        && marked_sentence(&elem.text, &elem.annotations, elem.attributes.as_ref()).is_none();
    if !breaks {
        return wrapped(render_djot_sentence(spelling, elem));
    }
    let mut start = 0;
    let lines: Vec<String> = elem
        .text
        .split('\n')
        .map(|line| {
            let end = start + line.len();
            // The part of each annotation that falls on this line.
            let annotations: Vec<_> = elem
                .annotations
                .iter()
                .filter_map(|annotation| {
                    let from = (annotation.start as usize).max(start);
                    let to = (annotation.end as usize).min(end);
                    (from < to).then(|| crate::types::document_structure::TextAnnotation {
                        start: (from - start) as u32,
                        end: (to - start) as u32,
                        kind: annotation.kind.clone(),
                    })
                })
                .collect();
            start = end + 1;
            wrapped(render_djot_annotated(spelling, line, &annotations))
        })
        .collect();
    lines.join(&format!("\\\n{indent}"))
}

/// A code block whose fence no run in the code can close.
fn code_block(elem: &InternalElement, settings: &RenderSettings) -> String {
    let delimiter = match settings.code_block_style {
        RenderCodeBlockStyle::Tildes => '~',
        RenderCodeBlockStyle::Backticks | RenderCodeBlockStyle::Indented => '`',
    };
    let fence = delimiter
        .to_string()
        .repeat((longest_run(&elem.text, delimiter) + 1).max(3));
    // Whitespace or a backtick in the language would end the opening fence line's info string,
    // and a leading `=` would make the fence a raw block of that format.
    let language: String = get_language(elem)
        .filter(|language| !language.is_empty())
        .unwrap_or(&settings.code_language)
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '`')
        .collect();
    let language = language.trim_start_matches('=');
    fenced_block(&format!("{fence}{language}"), &elem.text, &fence)
}

fn formula_block(text: &str) -> String {
    // The `$$` lines do not stop the TeX being read as Djot; a verbatim math span does, and keeps it whole.
    if inert::is_active(text, inert::BLOCKS) {
        return format!("{}\n\n", render_djot_math(text, true));
    }
    let run = longest_run(text, '$');
    let fence = "$".repeat(if run < 2 { 2 } else { run + 1 });
    fenced_block(&fence, text, &fence)
}

fn longest_run(text: &str, delimiter: char) -> usize {
    text.split(|c| c != delimiter).map(str::len).max().unwrap_or(0)
}

/// Document text as literal inline text on one line: nothing in it can open a link, a raw span or
/// an attribute, or end the line.
fn escape_djot_literal(text: &str) -> Cow<'_, str> {
    const MARKUP: [char; 8] = ['\\', '`', '[', ']', '{', '}', '<', '\r'];
    if !text.contains(MARKUP) && !text.contains('\n') {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 8);
    for (index, line) in text.split(['\r', '\n']).filter(|line| !line.is_empty()).enumerate() {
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

fn parens_balanced(text: &str) -> bool {
    let mut depth = 0usize;
    for c in text.chars() {
        match c {
            '(' => depth += 1,
            ')' => match depth.checked_sub(1) {
                Some(outer) => depth = outer,
                None => return false,
            },
            _ => {}
        }
    }
    depth == 0
}

/// A link or image destination that stays inside its parentheses.
fn escape_djot_destination(url: &str) -> Cow<'_, str> {
    let balanced = parens_balanced(url);
    if balanced && !url.contains(['\\', '`', '\r', '\n']) {
        return Cow::Borrowed(url);
    }
    let mut out = String::with_capacity(url.len() + 8);
    for c in url.chars() {
        match c {
            '\\' => out.push_str("%5C"),
            '`' => out.push_str("%60"),
            '\r' => out.push_str("%0D"),
            '\n' => out.push_str("%0A"),
            '(' if !balanced => out.push_str("%28"),
            ')' if !balanced => out.push_str("%29"),
            _ => out.push(c),
        }
    }
    Cow::Owned(out)
}

/// A link title as written between the quotes, which are part of the destination parentheses.
fn escape_djot_title(title: &str) -> String {
    let balanced = parens_balanced(title);
    let mut out = String::with_capacity(title.len());
    for c in title.chars() {
        if matches!(c, '\r' | '\n') {
            out.push(' ');
            continue;
        }
        if matches!(c, '\\' | '"' | '`') || (!balanced && matches!(c, '(' | ')')) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// An element's text with the images of its sentence written where they stand.
fn render_djot_sentence(spelling: &Spelling, elem: &InternalElement) -> String {
    match marked_sentence(&elem.text, &elem.annotations, elem.attributes.as_ref()) {
        Some((inline, annotations)) => fill_inline_images(
            &render_djot_annotated(spelling, &inline.text, &annotations),
            &inline.images,
            |image| sentence_image(spelling, image),
        ),
        None => render_djot_annotated(spelling, &elem.text, &elem.annotations),
    }
}

/// A picture that stands in a line of text.
fn sentence_image(spelling: &Spelling, image: &MarkdownInlineImage) -> String {
    let url = safe_image_url(&image.url).unwrap_or_default();
    let markup = image_markup(spelling, &image.alt, url, image.title.as_deref());
    match image.link.as_ref().and_then(|(link, _)| safe_link_url(link)) {
        Some(link) => format!("[{markup}]{}", spelling.target(link, None)),
        None => markup,
    }
}

/// `text` between an opening and a closing fence line.
fn fenced_block(opening: &str, text: &str, closing: &str) -> String {
    let mut block = format!("{opening}\n{text}");
    if !text.ends_with('\n') {
        block.push('\n');
    }
    block.push_str(closing);
    block.push_str("\n\n");
    block
}

/// A thematic break, followed by the slide's title as a heading when it has one.
fn slide_block(spelling: &Spelling, elem: &InternalElement) -> String {
    if elem.text.is_empty() {
        return "\n---\n\n".to_string();
    }
    let text = render_djot_heading_text(spelling, &elem.text, &elem.annotations);
    format!("\n---\n\n## {text}\n\n")
}

/// The fence, class and title that open an admonition.
fn admonition_opening(elem: &InternalElement, fence: usize) -> String {
    // The kind is a class name on the opening fence line.
    let kind = get_admonition_kind(elem).split_whitespace().next().unwrap_or("note");
    let mut block = format!("{} {kind}\n", ":".repeat(fence));
    if let Some(t) = get_admonition_title(elem) {
        block.push_str("**");
        block.push_str(&escape_djot_literal(t));
        block.push_str("**\n\n");
    }
    block
}

/// Close an admonition directly after the last block of its body.
fn close_admonition(out: &mut String, fence: usize, bq_depth: usize) {
    let blank = apply_blockquote_prefix("\n", bq_depth);
    while out.strip_suffix(&*blank).is_some_and(|rest| rest.ends_with('\n')) {
        out.truncate(out.len() - blank.len());
    }
    push_with_bq(out, &format!("{}\n\n", ":".repeat(fence)), bq_depth);
}

fn admonition_block(spelling: &Spelling, elem: &InternalElement) -> String {
    let text = render_djot_annotated(spelling, &elem.text, &elem.annotations);
    let mut block = admonition_opening(elem, 3);
    if !text.is_empty() {
        block.push_str(&text);
        block.push('\n');
    }
    block.push_str(":::\n\n");
    block
}

fn metadata_block(text: &str) -> String {
    let entries = parse_metadata_entries(text);
    let mut block = String::new();
    for (key, value) in &entries {
        block.push('*');
        block.push_str(&escape_djot_literal(key));
        block.push_str("*: ");
        block.push_str(&escape_djot_literal(value));
        block.push('\n');
    }
    if entries.is_empty() && !text.is_empty() {
        block.push_str(&escape_text_lines(text));
        ensure_trailing_newline(&mut block);
    }
    block.push('\n');
    block
}

fn push_list_item(
    out: &mut String,
    elem: &InternalElement,
    ordered: bool,
    state: &mut RenderState,
    bq_depth: usize,
    spelling: &Spelling,
) -> usize {
    let settings = spelling.settings;
    let depth = state.list_depth().saturating_sub(1);
    let indent = indent_step(settings.list_indent, 2).repeat(depth);
    let text = render_djot_lines(elem, spelling, &format!("{indent}  "));
    let bullet = bullet(settings, depth);
    let source_label = elem.list_item_source_label().filter(|label| !label.is_empty());
    let mut block = String::with_capacity(indent.len() + text.len() + 8);
    block.push_str(&indent);
    if ordered {
        block.push_str(&djot_ordered_marker(state.next_list_number(), source_label));
    } else if let Some(label) = source_label {
        block.push(bullet);
        block.push(' ');
        block.push_str(&escape_djot_label(label));
        block.push(' ');
    } else {
        block.push(bullet);
        block.push(' ');
    };
    let column = block.len();
    if let Some(checked) = elem.task_state() {
        block.push_str(if checked { "[x] " } else { "[ ] " });
    }
    block.push_str(&text);
    block.push('\n');
    push_with_bq(out, &block, bq_depth);
    column
}

/// Indent the lines written since `start` by `column`, after any blockquote marker.
fn indent_written(out: &mut String, start: usize, column: usize, bq_depth: usize) {
    let prefix_len = "> ".len() * bq_depth;
    let pad = " ".repeat(column);
    let written = out.split_off(start);
    for line in written.split_inclusive('\n') {
        let (prefix, rest) = line.split_at(prefix_len.min(line.len()));
        out.push_str(prefix);
        if !rest.trim().is_empty() {
            out.push_str(&pad);
        }
        out.push_str(rest);
    }
}

fn push_table(out: &mut String, doc: &InternalDocument, table_index: u32, bq_depth: usize, spelling: &Spelling) {
    let Some(table) = doc.tables.get(table_index as usize) else {
        return;
    };
    if doc.table_anchors
        && let Some(table_id) = table.table_id.as_deref()
    {
        let table_id = escape_djot_literal(table_id);
        push_with_bq(out, &format!("[TABLE:{table_id}]\n\n"), bq_depth);
    }
    let table_str = if !table.cells.is_empty() {
        render_cells_djot(spelling, &table.cells, &table.cell_annotations)
    } else {
        inert::keep_inert(&crate::table_to_markdown(table), inert::BLOCKS).into_owned()
    };
    let table_str = pad_tables(table_str, spelling.settings);
    if !table_str.trim().is_empty() {
        push_with_bq(out, &format!("{}\n", table_str), bq_depth);
    }
}

fn image_markup(spelling: &Spelling, description: &str, url: &str, title: Option<&str>) -> String {
    let title = title.filter(|title| !title.is_empty());
    format!("![{}]{}", escape_djot_literal(description), spelling.target(url, title))
}

/// Write an image and its OCR text. Returns `false` when there is neither an image nor a
/// description, so nothing was written.
fn push_image(
    out: &mut String,
    doc: &InternalDocument,
    elem: &InternalElement,
    image_index: u32,
    bq_depth: usize,
    spelling: &Spelling,
) -> bool {
    let image = doc.images.get(image_index as usize);
    let desc = image
        .and_then(|img| img.description.as_deref())
        .unwrap_or(elem.text.as_str());

    if image.is_none() && desc.is_empty() {
        return false;
    }

    let url = image
        .and_then(|img| {
            if !img.data.is_empty() {
                Some(format!("image_{}.{}", image_index, img.format))
            } else {
                img.source_path.as_deref().and_then(safe_image_url).map(str::to_owned)
            }
        })
        .unwrap_or_default();
    if !stands_in_sentence(elem) {
        let markup = image_markup(spelling, desc, &url, elem.image_title());
        push_with_bq(out, &format!("{markup}\n\n"), bq_depth);
    }

    if elem.should_render_image_ocr()
        && let Some(ocr_result) = image.and_then(|img| img.ocr_result.as_ref())
        && !ocr_result.content.is_empty()
    {
        let markup = match ocr_result.metadata.output_format.as_deref() {
            Some(format) => matches!(format, "markdown" | "djot"),
            None => matches!(
                ocr_result.mime_type.as_ref(),
                "text/markdown" | "text/djot" | "text/x-djot"
            ),
        };
        let content = if markup {
            inert::keep_inert(&ocr_result.content, inert::BLOCKS)
        } else {
            Cow::Owned(escape_text_lines(&ocr_result.content))
        };
        push_with_bq(out, &format!("{content}\n\n"), bq_depth);
    }
    true
}

fn push_footnote_marker(out: &mut String, inline_block_end: &mut Option<usize>, number: u32, bq_depth: usize) {
    let marker = format!("[^{number}]");
    // Appended to the end of `out`, the marker started the next block instead.
    match *inline_block_end {
        Some(end) => {
            out.insert_str(end, &marker);
            *inline_block_end = Some(end + marker.len());
        }
        None => {
            push_with_bq(out, &format!("{marker}\n\n"), bq_depth);
            *inline_block_end = Some(block_text_end(out, bq_depth));
        }
    }
}

/// Write the footnote, citation and comment definitions after the body.
fn push_definitions(
    out: &mut String,
    doc: &InternalDocument,
    footnotes: &FootnoteCollector,
    spelling: &Spelling,
    record: &mut dyn FnMut(Option<usize>, usize),
) {
    let defs = footnotes.definitions();
    if !defs.is_empty() {
        out.push('\n');
        for entry in defs {
            let text = render_djot_annotated(spelling, &entry.text, &entry.annotations);
            push_definition(out, &entry.number.to_string(), &text);
            record(entry.element_index, out.len());
        }
    }

    for (index, elem) in doc.elements.iter().enumerate() {
        if elem.kind == ElementKind::Citation {
            let key = elem.anchor.as_deref().unwrap_or("?");
            let text = if elem.annotations.is_empty() {
                escape_text_lines(&elem.text)
            } else {
                render_djot_annotated(spelling, &elem.text, &elem.annotations)
            };
            push_definition(out, key, &text);
            record(Some(index), out.len());
        }
    }

    // Comment definitions (#300) aren't tracked by `FootnoteCollector`, so surface
    // them the same way `Citation` is above — keyed by anchor rather than assigned
    // a sequential number — instead of silently dropping the comment body.
    for (index, elem) in doc.elements.iter().enumerate() {
        if elem.kind == ElementKind::CommentDefinition {
            let key = elem.anchor.as_deref().unwrap_or("?");
            push_definition(
                out,
                key,
                &render_djot_annotated(spelling, &elem.text, &elem.annotations),
            );
            record(Some(index), out.len());
        }
    }
}

fn push_definition(out: &mut String, key: &str, text: &str) {
    out.push_str("[^");
    out.push_str(&escape_djot_literal(key));
    out.push_str("]: ");
    out.push_str(text);
    out.push_str("\n\n");
}

/// Where a footnote marker following `elem` goes, given where one would have gone before it.
fn inline_block_end_after(
    elem: &InternalElement,
    out: &str,
    bq_depth: usize,
    previous: Option<usize>,
) -> Option<usize> {
    match elem.kind {
        ElementKind::Title
        | ElementKind::Heading { .. }
        | ElementKind::Paragraph
        | ElementKind::ListItem { .. }
        | ElementKind::DefinitionTerm
        | ElementKind::DefinitionDescription
        | ElementKind::OcrText { .. }
            if !elem.text.is_empty()
                || marked_sentence(&elem.text, &elem.annotations, elem.attributes.as_ref()).is_some() =>
        {
            Some(block_text_end(out, bq_depth))
        }
        // Nothing of these is written in the flow, so the last block stays the last one.
        ElementKind::FootnoteRef
        | ElementKind::FootnoteDefinition
        | ElementKind::CommentRef
        | ElementKind::CommentDefinition
        | ElementKind::Citation
        | ElementKind::PageBreak => previous,
        _ => None,
    }
}

/// Whether `kind` writes a block of its own, as opposed to a list item, a container start or
/// nothing in the flow.
fn starts_a_block(kind: ElementKind) -> bool {
    !matches!(
        kind,
        ElementKind::ListItem { .. }
            | ElementKind::ListStart { .. }
            | ElementKind::FootnoteRef
            | ElementKind::FootnoteDefinition
            | ElementKind::CommentRef
            | ElementKind::CommentDefinition
            | ElementKind::Citation
            | ElementKind::PageBreak
    )
}

/// Render the document-level PDF annotations (issue #63) as a Djot section:
/// a `## Annotations` heading followed by one bullet per annotation.
///
/// Returns an empty string when `annotations` is empty.
fn render_annotations_djot(annotations: &[PdfAnnotation]) -> String {
    if annotations.is_empty() {
        return String::new();
    }

    let mut out = String::from("## Annotations\n\n");
    for annotation in annotations {
        out.push_str("- _");
        out.push_str(annotation_type_label(annotation.annotation_type));
        out.push_str("_ (page ");
        out.push_str(&annotation.page_number.to_string());
        out.push(')');

        if let Some(author) = annotation.author.as_deref().filter(|s| !s.is_empty()) {
            out.push_str(" by ");
            out.push_str(&escape_djot_literal(author));
        }

        if let Some(text) = annotation_display_text(annotation) {
            out.push_str(": ");
            out.push_str(&escape_djot_literal(text));
        }

        out.push('\n');
    }
    out.push('\n');
    out
}

/// Escape the first block opener. Marked rows also protect leading inline punctuation because
/// the row text comes from a source that supplied no Djot markup.
fn escape_block_prefix(text: &str, literal_row: bool) -> Cow<'_, str> {
    let row_start = literal_row.then(|| literal_row_prefix(text)).flatten();
    let range = if literal_row {
        0..text.len()
    } else {
        match block_opener(text) {
            BlockOpener::Plain => return text.into(),
            BlockOpener::Rewritten(escaped) => return escaped.into(),
            BlockOpener::Escape(range) => range,
        }
    };

    let mut escaped = String::with_capacity(text.len() + range.len());
    escaped.push_str(&text[..range.start]);
    let mut already_escaped = false;
    let mut previous = None;
    // Literal dots so far in the run the reader is looking at.
    let mut dot_run = 0usize;
    let mut chars = text[range.clone()].char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let escape = if literal_row {
            row_start.as_ref().is_some_and(|run| run.contains(&at))
                || needs_literal_escape(c, previous, chars.peek().map(|&(_, next)| next), dot_run)
        } else {
            c.is_ascii_punctuation() && c != '\\' && !already_escaped
        };
        if escape {
            escaped.push('\\');
        }
        escaped.push(c);
        previous = Some(c);
        already_escaped = c == '\\' && !already_escaped;
        dot_run = if escape || c != '.' { 0 } else { dot_run + 1 };
    }
    escaped.push_str(&text[range.end..]);
    escaped.into()
}

/// Whether `c` of a literal row would be read as markup where it stands.
fn needs_literal_escape(c: char, previous: Option<char>, next: Option<char>, dot_run: usize) -> bool {
    let before_text = next.is_some_and(|next| !next.is_whitespace());
    matches!(c, '\\' | '`' | '*' | '_' | '{' | '}' | '[' | ']' | '^' | '~' | '<' | '"' | '\'')
        // Jotdown and djot.js turn three literal dots into an ellipsis event
        // (`…`) and keep one or two literal, so only every third dot of a run
        // needs its escape; the escape token itself restarts the run. ~keep
        || (c == '.' && dot_run == 2)
        || (c == '-' && (previous == Some('-') || next == Some('-')))
        || (c == ':' && before_text)
        // djot.js opens these forms even after an escaped brace. ~keep
        || (matches!(c, '+' | '=' | '-') && previous == Some('{'))
}

/// How the first line of a block of prose would be read.
enum BlockOpener {
    /// As a paragraph: nothing to escape.
    Plain,
    /// As another block; the whole text, escaped.
    Rewritten(String),
    /// As another block; the bytes whose punctuation has to be escaped.
    Escape(std::ops::Range<usize>),
}

fn block_opener(text: &str) -> BlockOpener {
    let first_line = text.split_once('\n').map_or(text, |(line, _)| line);
    let line = first_line.trim_start();
    let indent = first_line.len() - line.len();
    let prefix_end = line.find(char::is_whitespace).unwrap_or(line.len());
    let prefix = &line[..prefix_end];
    if !prefix.starts_with(|c: char| c.is_ascii_punctuation()) && !prefix.ends_with(['.', ')']) {
        return BlockOpener::Plain;
    }

    let mut events = jotdown::Parser::new(first_line).into_offset_iter();
    let block = events.nth(1);
    let paragraph = matches!(
        block,
        Some((jotdown::Event::Start(jotdown::Container::Paragraph, _), _))
    );
    let attributes_end = if line.starts_with('{') {
        leading_attributes_end(first_line, indent, block.as_ref(), events)
    } else {
        indent
    };
    if attributes_end > indent {
        BlockOpener::Escape(indent..attributes_end)
    } else if !paragraph
        && line.starts_with('[')
        && let Some(end) = line.find("]:")
    {
        // Escaping the opening bracket can activate underscores inside the label. ~keep
        let mut escaped = text.to_string();
        escaped.insert(indent + end + 1, '\\');
        if line.starts_with("[^") {
            escaped.insert(indent + 1, '\\');
        }
        BlockOpener::Rewritten(escaped)
    } else if paragraph && prefix != "^" {
        BlockOpener::Plain
    } else {
        let end = match line.chars().next() {
            Some('|') => 1,
            Some(first @ ('`' | '~' | ':')) => line.len() - line.trim_start_matches(first).len(),
            _ if matches!(block, Some((jotdown::Event::ThematicBreak(_), _))) => line.len(),
            _ => prefix_end,
        };
        BlockOpener::Escape(indent..indent + end)
    }
}

fn leading_attributes_end<'a>(
    line: &'a str,
    indent: usize,
    block: Option<&(jotdown::Event<'_>, std::ops::Range<usize>)>,
    events: impl Iterator<Item = (jotdown::Event<'a>, std::ops::Range<usize>)>,
) -> usize {
    use jotdown::{Container, Event};

    if let Some((Event::Attributes(_), range)) = block {
        return range.end;
    }

    let mut end = indent;
    for (event, range) in events {
        match event {
            Event::Attributes(_) | Event::End(Container::Span)
                if line
                    .get(end..range.start)
                    .is_some_and(|gap| gap.chars().all(char::is_whitespace)) =>
            {
                end = range.end;
            }
            Event::Str(space) if space.chars().all(char::is_whitespace) => {}
            // Jotdown attaches attributes after Unicode whitespace to a span containing that space.
            Event::Start(Container::Span, _) => {}
            _ => break,
        }
    }
    end
}

fn literal_row_prefix(line: &str) -> Option<std::ops::Range<usize>> {
    let first = line.chars().next()?;
    let at = if first.is_ascii_punctuation() {
        let hashtag = first == '#'
            && line
                .trim_start_matches('#')
                .chars()
                .next()
                .is_some_and(|c| !c.is_whitespace());
        (!hashtag).then_some(0)?
    } else {
        let end = line.find(['.', ')'])?;
        let followed_by_space = line[end + 1..].chars().next().is_none_or(char::is_whitespace);
        (is_list_label(&line[..end]) && followed_by_space).then_some(end)?
    };
    let first = line[at..].chars().next()?;
    Some(at..line.len() - line[at..].trim_start_matches(first).len())
}

fn escape_text_lines(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        escaped.push_str(&escape_block_prefix(line, false));
    }
    match inert::keep_inert(&escaped, inert::BLOCKS) {
        Cow::Borrowed(_) => escaped,
        Cow::Owned(checked) => checked,
    }
}

/// The marker a Djot ordered list item paints. A decimal source label ("1.", "5.") is
/// exactly the auto-incrementing decimal marker Djot opens an ordered list with, so it
/// is written as the marker, the same parse the markdown bridge applies
/// (`common::decimal_ordinal`); any other literal source marker (e.g. "B.", "(a)")
/// cannot be expressed by that marker syntax and falls back to a bullet with the label
/// written out as visible text. `n` is the positional counter the renderer advances
/// (`next_list_number` is still called for every ordered item, labeled or not), so a
/// sibling item without a label keeps counting from the position it would have held.
fn djot_ordered_marker(n: u32, source_label: Option<&str>) -> String {
    if let Some(ordinal) = source_label.and_then(decimal_ordinal) {
        return format!("{ordinal}. ");
    }
    match source_label {
        Some(label) => format!("- {} ", escape_djot_label(label)),
        None => format!("{n}. "),
    }
}

/// A decimal number, a single letter or a roman numeral run: the labels Djot opens a list with.
fn is_list_label(label: &str) -> bool {
    let all = |accepts: &dyn Fn(char) -> bool| !label.is_empty() && label.chars().all(accepts);
    all(&|c| c.is_ascii_digit())
        || (label.chars().count() == 1 && all(&|c| c.is_ascii_alphabetic()))
        || all(&|c| "ivxlcdm".contains(c))
        || all(&|c| "IVXLCDM".contains(c))
}

/// Byte offset just past the text of the last block in `out`: before the newlines that close
/// it and, inside a blockquote, before the quoted blank line (`> `) that follows it.
fn block_text_end(out: &str, bq_depth: usize) -> usize {
    let mut end = out.trim_end_matches('\n').len();
    if bq_depth == 0 {
        return end;
    }
    let prefix = "> ".repeat(bq_depth);
    loop {
        let line_start = out[..end].rfind('\n').map_or(0, |i| i + 1);
        if out[line_start..end] != prefix {
            return end;
        }
        end = out[..line_start].trim_end_matches('\n').len();
    }
}

/// Render text with djot inline annotations, normalizing inline text.
///
/// Plain text segments and annotated spans are normalized (whitespace collapsed,
/// newlines replaced, control characters stripped) to match the markdown renderer.
/// Code spans are left un-normalized to preserve literal content.
/// A table's cells as Djot, with the annotations its cell records name.
fn render_cells_djot(
    spelling: &Spelling,
    cells: &[Vec<String>],
    records: &[crate::types::TableCellAnnotation],
) -> String {
    let annotations = super::table_math::annotations_from_records(cells, records);
    let marked = if escapes_text(spelling.settings) {
        cells
            .iter()
            .enumerate()
            .map(|(row, cells)| {
                cells
                    .iter()
                    .enumerate()
                    .map(|(col, cell)| {
                        let in_cell = annotations.get(&(row, col)).map_or(&[][..], Vec::as_slice);
                        // A lone `\r` still parts two words; the offsets do not move.
                        render_djot_inline(spelling, &cell.replace('\r', "\n"), in_cell)
                    })
                    .collect()
            })
            .collect()
    } else if annotations.is_empty() {
        cells.to_vec()
    } else if annotations.values().flatten().all(|annotation| {
        matches!(
            annotation.kind,
            AnnotationKind::Superscript
                | AnnotationKind::Subscript
                | AnnotationKind::Underline
                | AnnotationKind::Strikethrough
        )
    }) {
        cells_with_djot_scripts(spelling.settings, cells, &annotations)
    } else {
        cells_with_djot_inline(spelling, cells, &annotations)
    };
    // Joined to one line first, as the table writes a cell. ~keep
    let inert_cells: Vec<Vec<String>> = marked
        .iter()
        .map(|row| {
            row.iter()
                .map(|cell| {
                    let line = cell.replace("\r\n", " ").replace(['\r', '\n'], " ");
                    inert::keep_inert(&line, inert::INLINE).into_owned()
                })
                .collect()
        })
        .collect();
    render_table_djot(&inert_cells)
}

/// Cells rendered with the same inline Djot markup as paragraphs.
fn cells_with_djot_inline(
    spelling: &Spelling,
    cells: &[Vec<String>],
    annotations: &ahash::AHashMap<(usize, usize), Vec<crate::types::document_structure::TextAnnotation>>,
) -> Vec<Vec<String>> {
    let mut marked = cells.to_vec();
    for (&(row, col), in_cell) in annotations {
        if let Some(cell) = marked.get_mut(row).and_then(|row| row.get_mut(col)) {
            *cell = render_djot_inline(spelling, cell, in_cell);
        }
    }
    marked
}

/// The cells with each script annotation written as Djot's `^x^` or `~x~` around its text, an
/// underline as `[x]{.underline}` and a strikethrough as `{-x-}`. A cell with scripts escapes its
/// own `^`, `~`, `\\`, the `-` of `-}` and the `{` of `{-` so they cannot pair with the markers,
/// outside its code spans, where a script is not written either; a backslash that already escapes
/// ASCII punctuation stays as it is unless a marker falls between the two. A cell without scripts
/// keeps its text as it is. At one offset a closing marker comes before an opening one; a wider span
/// opens first and closes last, and of two spans with equal bounds the one recorded last (the
/// outer, as the inner closes first) opens first and closes last. ~keep
fn cells_with_djot_scripts(
    settings: &RenderSettings,
    cells: &[Vec<String>],
    scripts: &ahash::AHashMap<(usize, usize), Vec<crate::types::document_structure::TextAnnotation>>,
) -> Vec<Vec<String>> {
    let mut marked = cells.to_vec();
    for (&(row, col), annotations) in scripts {
        let Some(cell) = marked.get_mut(row).and_then(|cells| cells.get_mut(col)) else {
            continue;
        };
        let code = code_span_ranges(cell);
        let mut markers: Vec<(usize, bool, u32, usize, &str)> = Vec::with_capacity(annotations.len() * 2);
        for (index, annotation) in annotations.iter().enumerate() {
            let (open, close) = match annotation.kind {
                AnnotationKind::Superscript => ("^", "^"),
                AnnotationKind::Subscript => ("~", "~"),
                AnnotationKind::Underline if !settings.underline_symbol.is_empty() => ("[", "]{.underline}"),
                AnnotationKind::Strikethrough => ("{-", "-}"),
                _ => continue,
            };
            let (start, end) = (annotation.start as usize, annotation.end as usize);
            if code.iter().any(|range| range.start < end && start < range.end) {
                continue;
            }
            markers.push((end, false, u32::MAX - annotation.start, index, close));
            markers.push((start, true, u32::MAX - annotation.end, usize::MAX - index, open));
        }
        if markers.is_empty() {
            continue;
        }
        markers.sort_unstable();
        *cell = write_djot_cell(cell, &markers, &code);
    }
    marked
}

/// One cell's text with `markers` inserted at their offsets and its own Djot markers escaped.
fn write_djot_cell(cell: &str, markers: &[(usize, bool, u32, usize, &str)], code: &[std::ops::Range<usize>]) -> String {
    let in_code = |offset: usize| code.iter().any(|range| range.start <= offset && offset < range.end);
    let mut text = String::with_capacity(cell.len() + markers.len() * 2);
    let mut pending = markers.iter().peekable();
    let mut chars = cell.char_indices().peekable();
    let mut escaped = false;
    while let Some((offset, ch)) = chars.next() {
        while let Some(&(.., marker)) = pending.next_if(|marker| marker.0 == offset) {
            text.push_str(marker);
        }
        if std::mem::take(&mut escaped) || in_code(offset) {
            text.push(ch);
            continue;
        }
        // A marker between the backslash and its character would end up escaped instead. ~keep
        if ch == '\\'
            && chars.peek().is_some_and(|&(next_offset, next)| {
                next.is_ascii_punctuation() && pending.peek().is_none_or(|marker| marker.0 != next_offset)
            })
        {
            escaped = true;
        } else if matches!(ch, '^' | '~' | '\\')
            // A literal `-}` or `{-` would close or open a strikethrough. ~keep
            || (ch == '-' && chars.peek().is_some_and(|&(_, next)| next == '}'))
            || (ch == '{' && chars.peek().is_some_and(|&(_, next)| next == '-'))
        {
            text.push('\\');
        }
        text.push(ch);
    }
    for &(.., marker) in pending {
        text.push_str(marker);
    }
    text
}

/// The byte ranges of the backtick code spans in `text`, delimiters included. An unclosed run of
/// backticks opens a code span to the end, as Djot reads it; a backslash-escaped backtick opens none.
fn code_span_ranges(text: &str) -> Vec<std::ops::Range<usize>> {
    let bytes = text.as_bytes();
    let run = |from: usize| bytes[from..].iter().take_while(|byte| **byte == b'`').count();
    let mut ranges = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\\' && bytes.get(index + 1).is_some_and(u8::is_ascii_punctuation) {
            index += 2;
            continue;
        }
        if bytes[index] != b'`' {
            index += 1;
            continue;
        }
        let width = run(index);
        let mut close = index + width;
        let mut matched = None;
        while close < bytes.len() {
            if bytes[close] == b'`' {
                let other = run(close);
                if other == width {
                    matched = Some(close + other);
                    break;
                }
                close += other;
            } else {
                close += 1;
            }
        }
        let end = matched.unwrap_or(bytes.len());
        ranges.push(index..end);
        index = end;
    }
    ranges
}

fn render_djot_annotated(
    spelling: &Spelling,
    text: &str,
    annotations: &[crate::types::document_structure::TextAnnotation],
) -> String {
    let inline = render_djot_inline(spelling, text, annotations);
    let block = match escape_block_prefix(&inline, false) {
        Cow::Borrowed(_) => inline,
        Cow::Owned(escaped) => escaped,
    };
    // After the block escape, which can turn a verbatim span back into plain text. ~keep
    match inert::keep_inert(&block, inert::INLINE) {
        Cow::Borrowed(_) => block,
        Cow::Owned(escaped) => escaped,
    }
}

/// A source label as literal text: a `*%1*` numbering format is not emphasis.
fn escape_djot_label(label: &str) -> String {
    let mut escaped = String::with_capacity(label.len());
    let mut dot_run = 0usize;
    for ch in label.chars() {
        // A line break would end the heading line.
        let ch = if matches!(ch, '\r' | '\n') { ' ' } else { ch };
        // Three literal dots read as an ellipsis, so every third dot of a run is escaped.
        let dot = ch == '.';
        dot_run = if dot { dot_run + 1 } else { 0 };
        if matches!(ch, '\\' | '`' | '*' | '_' | '~' | '^' | '[' | ']' | '{' | '}' | '<') || (dot && dot_run == 3) {
            escaped.push('\\');
            dot_run = 0;
        }
        escaped.push(ch);
    }
    escaped
}

/// Render the text of a title, heading or slide title. These sit after their `#` marks, so the
/// block-start escape does not apply, but a leading `{` still opens an attribute. A leading
/// `{-` or `{=` that the renderer wrote for a strikethrough or highlight is markup and stays. ~keep
fn render_djot_heading_text(
    spelling: &Spelling,
    text: &str,
    annotations: &[crate::types::document_structure::TextAnnotation],
) -> String {
    let heading = escape_heading_brace(spelling, text, annotations);
    inert::keep_inert(&heading, inert::INLINE).into_owned()
}

fn escape_heading_brace(
    spelling: &Spelling,
    text: &str,
    annotations: &[crate::types::document_structure::TextAnnotation],
) -> String {
    let inline = render_djot_inline(spelling, text, annotations);
    if !inline.trim_start().starts_with('{') || opens_with_mark(spelling, text, annotations) {
        return inline;
    }
    let escaped = escape_block_prefix(&inline, false).into_owned();
    // The block escape covers attribute runs. A brace that starts a mark still needs its own.
    match escaped.find(|c: char| !c.is_whitespace()) {
        Some(at) if escaped[at..].starts_with('{') => format!("{}\\{}", &escaped[..at], &escaped[at..]),
        _ => escaped,
    }
}

/// Whether the first non-blank output of the rendered line is a strikethrough or highlight mark.
/// Text outside a mark loses its control characters and code opens with a backtick, so the probe's leading NUL
/// can only be the one it writes before each mark. ~keep
fn opens_with_mark(
    spelling: &Spelling,
    text: &str,
    annotations: &[crate::types::document_structure::TextAnnotation],
) -> bool {
    const MARK: char = '\0';
    let probe = render_djot_inline_with(spelling, text, annotations, &|span, kind| {
        let rendered = render_djot_span(spelling, span, kind);
        // A highlight written as bold or as its text alone opens no brace.
        if matches!(kind, AnnotationKind::Strikethrough | AnnotationKind::Highlight) && rendered.starts_with('{') {
            format!("{MARK}{rendered}")
        } else {
            rendered
        }
    });
    probe.trim_start().starts_with(MARK)
}

fn render_djot_inline(
    spelling: &Spelling,
    text: &str,
    annotations: &[crate::types::document_structure::TextAnnotation],
) -> String {
    render_djot_inline_with(spelling, text, annotations, &|span, kind| {
        render_djot_span(spelling, span, kind)
    })
}

fn render_djot_inline_with(
    spelling: &Spelling,
    text: &str,
    annotations: &[crate::types::document_structure::TextAnnotation],
    span_markup: &dyn Fn(&str, &AnnotationKind) -> String,
) -> String {
    render_nested_annotated_text(
        text,
        annotations,
        &|span, kind| {
            if let Some((literal, display)) = annotated_math(span, kind) {
                Some(render_djot_math(literal, display))
            } else if let Some(picture) = crate::types::internal::annotated_picture(kind)
                && let Some(url) = safe_image_url(&picture.url)
            {
                Some(image_markup(spelling, &picture.alt, url, picture.title.as_deref()))
            } else if let AnnotationKind::Link { url, title: None } = kind
                && spelling.settings.djot_autolinks
                && safe_link_url(url).is_some()
                && is_autolink(span, url)
            {
                Some(format!("<{span}>"))
            } else if let Some(html) = crate::types::internal::raw_inline(span, kind) {
                Some(html.replace("\r\n", " ").replace(['\r', '\n'], " "))
            } else if matches!(kind, AnnotationKind::Code) {
                Some(span_markup(span, kind))
            } else {
                None
            }
        },
        &|span, kind| span_markup(span, kind),
        &|span| escape_djot_text(&normalize_inline_text(span), spelling.settings).into_owned(),
    )
}

fn render_djot_span(spelling: &Spelling, span: &str, kind: &AnnotationKind) -> String {
    match kind {
        AnnotationKind::Bold => format!("*{span}*"),
        AnnotationKind::Italic => format!("_{span}_"),
        AnnotationKind::Code if span.contains('`') => djot_verbatim(span),
        AnnotationKind::Code => format!("`{span}`"),
        AnnotationKind::Strikethrough => format!("{{-{span}-}}"),
        AnnotationKind::Underline if spelling.settings.underline_symbol.is_empty() => span.to_string(),
        AnnotationKind::Underline => format!("[{span}]{{.underline}}"),
        AnnotationKind::Subscript => format!("~{span}~"),
        AnnotationKind::Superscript => format!("^{span}^"),
        AnnotationKind::Highlight => match spelling.settings.highlight_style {
            // Djot shows a `<mark>` tag as text, so the HTML style keeps the Djot mark.
            RenderHighlightStyle::DoubleEqual | RenderHighlightStyle::Html => format!("{{={span}=}}"),
            RenderHighlightStyle::Bold => format!("*{span}*"),
            RenderHighlightStyle::Plain => span.to_string(),
        },
        AnnotationKind::Link { url, .. } if safe_link_url(url).is_none() => span.to_string(),
        AnnotationKind::Link { url, title } => format!("[{span}]{}", spelling.target(url, title.as_deref())),
        AnnotationKind::Custom { .. }
            if spelling.settings.underline_symbol.is_empty()
                && crate::types::internal::is_inserted_annotation(kind) =>
        {
            format!("{{+{span}+}}")
        }
        AnnotationKind::Color { .. } | AnnotationKind::FontSize { .. } | AnnotationKind::Custom { .. } => {
            span.to_string()
        }
    }
}

fn render_djot_math(literal: &str, display: bool) -> String {
    let dollar = if display { "$$" } else { "$" };
    format!("{dollar}{}", djot_verbatim(literal))
}

/// A verbatim span delimited by more backticks than `literal` holds in any one run.
fn djot_verbatim(literal: &str) -> String {
    let fence = "`".repeat(longest_run(literal, '`') + 1);
    let before = if literal.starts_with('`') { " " } else { "" };
    let after = if literal.ends_with('`') { " " } else { "" };
    format!("{fence}{before}{literal}{after}{fence}")
}

/// The same private body supplies the canonical plain text when we discard Djot rendering.
pub(crate) fn has_djot_plain_body(doc: &InternalDocument) -> bool {
    use crate::types::internal::MARKDOWN_PLAIN_TEXT_ATTRIBUTE;
    doc.annotations.as_ref().is_none_or(Vec::is_empty)
        && doc.elements.len() <= crate::security::SecurityLimits::default().max_iterations
        && doc.elements.iter().all(|element| {
            !is_body_element(element)
                || (matches!(
                    element.kind,
                    ElementKind::Title
                        | ElementKind::Heading { .. }
                        | ElementKind::Paragraph
                        | ElementKind::ListStart { .. }
                        | ElementKind::ListItem { .. }
                        | ElementKind::ListEnd
                        | ElementKind::QuoteStart
                        | ElementKind::QuoteEnd
                        | ElementKind::GroupStart
                        | ElementKind::GroupEnd
                        | ElementKind::PageBreak
                ) && element
                    .attributes
                    .as_ref()
                    .is_none_or(|attributes| !attributes.contains_key(MARKDOWN_PLAIN_TEXT_ATTRIBUTE)))
        })
}

#[cfg(test)]
mod tests;

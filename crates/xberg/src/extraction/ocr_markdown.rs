//! Document structure for OCR output that is already Markdown: the VLM backend's response and
//! the candle backends' (GLM-OCR, PaddleOCR-VL, DeepSeek-OCR) output.
//!
//! Modern OCR VLMs answer in Markdown, with HTML `<table>` for merged cells. Handing that text to
//! the renderers as plain paragraphs escapes it (`\#`, `\<table\>`) and joins its lines, so the
//! page is parsed here with the Markdown and HTML extractors into the elements the renderers
//! understand: headings, list items, tables and paragraphs. Only `<table>` blocks are structure;
//! any other block-level HTML stays escaped text, since a model's output is not trusted markup.
//! Inline, only `<br>` (a line break) and a balanced `<sup>`/`<sub>` pair without attributes (a
//! superscript or subscript annotation) become structure; every other inline tag stays escaped text.

use std::collections::HashMap;
use std::sync::LazyLock;

use pulldown_cmark::{Alignment, CowStr, Event, Tag, TagEnd};
use regex::Regex;

use crate::core::config::OutputFormat;
use crate::extractors::MarkdownExtractor;
use crate::extractors::security::{SecurityLimits, TableValidator};
use crate::types::document_structure::{AnnotationKind, TextAnnotation};
use crate::types::internal::{
    ElementKind, HARD_LINE_BREAKS_ATTRIBUTE, InternalDocument, Relationship, RelationshipTarget,
};
#[cfg(feature = "html")]
use crate::types::{document_structure::decode_retained_grid, internal::NATIVE_TABLE_GRID_ATTRIBUTE};

mod markers;
use markers::resolve_markers;

/// `<table ...>` and `</table>` tags, to pair a table's own tags across nested tables.
static TABLE_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<(/?)table(?:[\s>/]|$)").expect("table tag regex is valid"));

/// Stand-ins for the inline tags that become structure where the parsers would otherwise drop or
/// escape them: table cells are plain strings, and the HTML table parser flattens inline tags.
/// Private-use code points, removed from the raw response, from the text the Markdown parser decodes
/// (`&#xE000;`) and from numeric character references in an HTML table, so only a lifted tag can
/// make one. ~keep
const SUP_OPEN: char = '\u{E000}';
const SUP_CLOSE: char = '\u{E001}';
const SUB_OPEN: char = '\u{E002}';
const SUB_CLOSE: char = '\u{E003}';
const LINE_BREAK: char = '\u{E004}';
/// The one cell of the table that holds an HTML table's place inside a list item or blockquote until
/// [`splice_nested_tables`] puts the parsed table there. ~keep
const NESTED_TABLE: char = '\u{E005}';
const MARKERS: [char; 6] = [SUP_OPEN, SUP_CLOSE, SUB_OPEN, SUB_CLOSE, LINE_BREAK, NESTED_TABLE];

/// A numeric character reference to a marker (`&#xE000;`, `&#57344`), which the HTML parser would
/// decode into one. Without its `;` a reference ends at the first character that cannot continue it,
/// which the replacement keeps; that character can open the next reference, so the replacement runs
/// until nothing matches.
#[cfg(feature = "html")]
static MARKER_REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)&#x0*e00[0-5](?:;|([^0-9a-f;]|$))|&#0*5734[4-9](?:;|([^0-9;]|$))")
        .expect("marker reference regex is valid")
});

/// The inline tags lifted from an HTML table: any `<br>` spelling and `<sup>`/`<sub>` without attributes.
#[cfg(feature = "html")]
static LIFTED_HTML_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<(/?)(sup|sub)>|<br\s*/?>").expect("lifted tag regex is valid"));

/// Indentation, in columns, from which a line is an indented code block and opens no fence or table.
const CODE_INDENT: usize = 4;

#[derive(Debug)]
enum Segment<'a> {
    Markdown(&'a str),
    HtmlTable(&'a str),
    /// What follows a table's closing tag on its line: text, never a new Markdown block.
    Text(&'a str),
}

/// Whether OCR Markdown is parsed into the page document for `output_format`: the formats whose
/// renderers draw its headings, lists and tables. Any other output keeps the response text.
pub(crate) fn parses_ocr_markdown(output_format: Option<&OutputFormat>) -> bool {
    matches!(
        output_format,
        Some(OutputFormat::Markdown | OutputFormat::Djot | OutputFormat::Html)
    )
}

pub(crate) struct OcrMarkdownPage {
    pub(crate) document: Option<InternalDocument>,
    pub(crate) tables: Vec<crate::types::Table>,
}

impl OcrMarkdownPage {
    pub(crate) fn table_count(&self) -> u32 {
        self.document
            .as_ref()
            .map_or(self.tables.len(), |document| document.tables.len()) as u32
    }
}

/// Keep each table in the structured page when available, otherwise extract standalone GFM tables.
pub(crate) fn project_ocr_markdown_page(
    text: &str,
    structure: bool,
    limits: Option<&SecurityLimits>,
) -> crate::Result<OcrMarkdownPage> {
    let document = structure
        .then(|| markdown_ocr_document(text, limits))
        .transpose()?
        .flatten();
    let Some(mut document) = document else {
        return Ok(OcrMarkdownPage {
            document: None,
            tables: extract_gfm_tables(text),
        });
    };
    for table in &mut document.tables {
        table.page_number = 1;
    }
    Ok(OcrMarkdownPage {
        document: Some(document),
        tables: Vec::new(),
    })
}

/// Parse the Markdown a VLM returned into an OCR page document. `limits` are the caller's
/// security limits, applied to the HTML table parse.
///
/// Returns `None` when the text carries no structure beyond plain paragraphs, so a plain prose
/// page keeps the unstructured route it always took, and when a segment fails to parse. Fails
/// with a security error when a table, or the tables of the whole page together, exceed
/// `max_table_cells`.
pub(crate) fn markdown_ocr_document(
    text: &str,
    limits: Option<&SecurityLimits>,
) -> crate::Result<Option<InternalDocument>> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n").replace(MARKERS, "");
    let mut document = InternalDocument::new("markdown");
    let mut lifted = false;
    for segment in split_html_tables(&text) {
        let part = match segment {
            Segment::Markdown(markdown) => parse_markdown(markdown, &mut lifted, limits)?,
            Segment::HtmlTable(html) => match parse_html_table(html, limits)? {
                Some(table) => Some(table),
                None => parse_markdown(html, &mut lifted, limits)?,
            },
            Segment::Text(text) => Some(text_paragraph(text)),
        };
        let Some(mut part) = part else {
            return Ok(None);
        };
        lifted |= resolve_markers(&mut part);
        append(&mut document, part);
    }
    // Each table parse counts its own cells, so the page's total is checked here. ~keep
    let mut cells =
        TableValidator::new(limits.map_or_else(|| SecurityLimits::default().max_table_cells, |l| l.max_table_cells));
    for table in &document.tables {
        cells.add_cells(table.cells.iter().map(Vec::len).sum())?;
    }
    let structured = lifted
        || document
            .elements
            .iter()
            .any(|element| !matches!(element.kind, ElementKind::Paragraph));
    Ok(structured.then(|| {
        document.adopted_ocr_document = true;
        document
    }))
}

/// Raw HTML blocks become paragraphs, which the renderers escape, so model output is never
/// written into the page as markup.
fn demote_raw_html(document: &mut InternalDocument) {
    for element in &mut document.elements {
        if element.kind == ElementKind::RawBlock {
            element.kind = ElementKind::Paragraph;
            if let Some(attributes) = element.attributes.as_mut() {
                attributes.remove("format");
            }
        }
    }
}

/// The text after a table's closing tag as one paragraph, which the renderers escape. Its inline tags,
/// `<br>` included, are not lifted: the line is model text outside any Markdown block.
fn text_paragraph(text: &str) -> InternalDocument {
    let mut builder = crate::types::internal_builder::InternalDocumentBuilder::new("markdown");
    if !text.trim().is_empty() {
        builder.push_paragraph(text.trim(), Vec::new(), None, None);
    }
    builder.build()
}

/// `lifted` is set when an inline tag became structure. An HTML table that is a whole HTML block in
/// a list item or blockquote is parsed with `limits`, as a table at the start of a line is.
fn parse_markdown(
    markdown: &str,
    lifted: &mut bool,
    limits: Option<&SecurityLimits>,
) -> crate::Result<Option<InternalDocument>> {
    if markdown.trim().is_empty() {
        return Ok(Some(InternalDocument::new("markdown")));
    }
    let mut events: Vec<Event> = crate::extractors::markdown_utils::markdown_events(markdown);
    // The parser decodes `&#xE000;` into a marker; only a lifted tag may make one. ~keep
    for event in &mut events {
        if let Event::Text(text) | Event::Code(text) = event
            && text.contains(MARKERS)
        {
            *text = CowStr::from(text.replace(MARKERS, ""));
        }
    }
    *lifted |= lift_inline_html(&mut events);
    let (events, nested) = lift_nested_html_tables(events, limits)?;
    let mut document = MarkdownExtractor::build_internal_document(&events, &None);
    splice_nested_tables(&mut document, nested);
    demote_raw_html(&mut document);
    Ok(document.images.is_empty().then_some(document))
}

/// Replace each HTML block that is one whole `<table>` with a one-cell stand-in table, so the Markdown
/// builder places it where the block is, in a list item or blockquote, and return the parsed tables in
/// order. Table blocks at the start of a line are split off before the Markdown parse, so only nested
/// ones reach here; a block the HTML parser does not read as exactly one table stays text.
fn lift_nested_html_tables<'a>(
    events: Vec<Event<'a>>,
    limits: Option<&SecurityLimits>,
) -> crate::Result<(Vec<Event<'a>>, Vec<InternalDocument>)> {
    let mut lifted = Vec::with_capacity(events.len());
    let mut tables = Vec::new();
    let mut events = events.into_iter();
    while let Some(event) = events.next() {
        if !matches!(event, Event::Start(Tag::HtmlBlock)) {
            lifted.push(event);
            continue;
        }
        // A table that opens an item gets an empty item of its own, or it would join the item before. ~keep
        let opens_item = matches!(lifted.last(), Some(Event::Start(Tag::Item)));
        let mut block = vec![event];
        let mut html = String::new();
        for event in events.by_ref() {
            if let Event::Html(text) = &event {
                html.push_str(text);
            }
            let end = matches!(event, Event::End(TagEnd::HtmlBlock));
            block.push(event);
            if end {
                break;
            }
        }
        let html = html.trim();
        let whole_table = table_start(html) == Some(0) && table_spans(html).get(&0) == Some(&html.len());
        let parsed = if whole_table {
            parse_html_table(html, limits)?
                .filter(|document| document.tables.len() == 1 && document.elements.len() == 1)
        } else {
            None
        };
        match parsed {
            Some(document) => {
                tables.push(document);
                if opens_item {
                    lifted.push(Event::Text(marker_text(NESTED_TABLE)));
                }
                lifted.extend([
                    Event::Start(Tag::Table(vec![Alignment::None])),
                    Event::Start(Tag::TableHead),
                    Event::Start(Tag::TableCell),
                    Event::Text(marker_text(NESTED_TABLE)),
                    Event::End(TagEnd::TableCell),
                    Event::End(TagEnd::TableHead),
                    Event::End(TagEnd::Table),
                ]);
            }
            None => lifted.extend(block),
        }
    }
    Ok((lifted, tables))
}

/// Put each table [`lift_nested_html_tables`] parsed in place of its stand-in, with the attributes
/// (header roles, merged cells) and links the HTML parse gave it, and empty the stand-in text of the
/// item a table opens.
fn splice_nested_tables(document: &mut InternalDocument, nested: Vec<InternalDocument>) {
    let mut nested = nested.into_iter();
    for index in 0..document.elements.len() {
        let element = &mut document.elements[index];
        if matches!(element.kind, ElementKind::ListItem { .. }) && element.text.chars().eq([NESTED_TABLE]) {
            element.text.clear();
            continue;
        }
        let ElementKind::Table { table_index } = element.kind else {
            continue;
        };
        let Some(table) = document.tables.get_mut(table_index as usize) else {
            continue;
        };
        let stand_in = matches!(table.cells.as_slice(), [row] if row.len() == 1 && row[0].chars().eq([NESTED_TABLE]));
        if !stand_in {
            continue;
        }
        let Some(mut parsed) = nested.next() else {
            return;
        };
        *table = parsed.tables.remove(0);
        document.elements[index].attributes = parsed.elements.remove(0).attributes;
        for uri in parsed.uris {
            document.push_uri(uri);
        }
        document.uris_dropped += parsed.uris_dropped;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Script {
    Super,
    Sub,
}

enum LiftedTag {
    Open(Script),
    Close(Script),
    Break,
}

fn lifted_tag(html: &str) -> Option<LiftedTag> {
    let lower = html.to_ascii_lowercase();
    Some(match lower.as_str() {
        "<sup>" => LiftedTag::Open(Script::Super),
        "</sup>" => LiftedTag::Close(Script::Super),
        "<sub>" => LiftedTag::Open(Script::Sub),
        "</sub>" => LiftedTag::Close(Script::Sub),
        _ if is_break_tag(&lower) => LiftedTag::Break,
        _ => return None,
    })
}

/// `<br>`, `<br/>`, `<br />` and any other run of whitespace before the optional slash, in any case.
pub(crate) fn is_break_tag(tag: &str) -> bool {
    tag.get(..3)
        .filter(|open| open.eq_ignore_ascii_case("<br"))
        .and_then(|_| tag[3..].strip_suffix('>'))
        .map(|rest| rest.strip_suffix('/').unwrap_or(rest))
        .is_some_and(|rest| rest.chars().all(char::is_whitespace))
}

/// Parse every GFM table in an OCR model's Markdown answer into structured [`crate::types::Table`] entries
/// (issue #179), for the VLM and Candle OCR paths alike.
pub(crate) fn extract_gfm_tables(text: &str) -> Vec<crate::types::Table> {
    use pulldown_cmark::{Options, Parser};

    let mut tables = Vec::new();
    let mut in_table = false;
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut current_row: Vec<String> = Vec::new();
    let mut current_cell = String::new();
    let mut in_cell = false;

    for event in Parser::new_ext(text, Options::ENABLE_TABLES) {
        match event {
            Event::Start(Tag::Table(_)) => {
                in_table = true;
                rows.clear();
            }
            Event::End(TagEnd::Table) if in_table => {
                in_table = false;
                if !rows.is_empty() {
                    let cells = std::mem::take(&mut rows);
                    tables.push(crate::types::Table {
                        cells,
                        page_number: 1,
                        ..Default::default()
                    });
                }
            }
            Event::Start(Tag::TableHead | Tag::TableRow) if in_table => {
                current_row.clear();
            }
            Event::End(TagEnd::TableHead | TagEnd::TableRow) if in_table && !current_row.is_empty() => {
                rows.push(std::mem::take(&mut current_row));
            }
            Event::Start(Tag::TableCell) if in_table => {
                in_cell = true;
                current_cell.clear();
            }
            Event::End(TagEnd::TableCell) if in_table => {
                in_cell = false;
                current_row.push(current_cell.trim().to_string());
                current_cell.clear();
            }
            Event::Text(cell_text) | Event::Code(cell_text) if in_table && in_cell => {
                current_cell.push_str(&cell_text);
            }
            // A VLM breaks a cell's lines with `<br>`; dropped like other tags, it would join two words.
            Event::InlineHtml(html) if in_table && in_cell && is_break_tag(&html) => {
                current_cell.push(' ');
            }
            _ => {}
        }
    }

    tables
}

fn is_inline_tag(tag: &Tag<'_>) -> bool {
    matches!(
        tag,
        Tag::Emphasis
            | Tag::Strong
            | Tag::Strikethrough
            | Tag::Superscript
            | Tag::Subscript
            | Tag::Link { .. }
            | Tag::Image { .. }
    )
}

fn is_inline_tag_end(tag: &TagEnd) -> bool {
    matches!(
        tag,
        TagEnd::Emphasis
            | TagEnd::Strong
            | TagEnd::Strikethrough
            | TagEnd::Superscript
            | TagEnd::Subscript
            | TagEnd::Link
            | TagEnd::Image
    )
}

fn marker_text(marker: char) -> CowStr<'static> {
    CowStr::from(marker.to_string())
}

/// Lift the inline tags that are structure out of the raw inline HTML the Markdown parser reports.
/// A `<sup>`/`<sub>` pair must open and close inside the same block and inline span, so a stray tag
/// stays escaped text, and so does every tag of a crossed group (`<sup>a<sub>b</sup>c</sub>`); tags in
/// code spans and entity-escaped tags are text events and never reach here. Outside a table cell a
/// pair becomes the parser's own script tags; inside one, and for every `<br>` (a heading takes a
/// space instead), a marker [`resolve_markers`] turns into
/// annotations and line breaks. Returns whether anything was lifted.
fn lift_inline_html(events: &mut [Event<'_>]) -> bool {
    // A tag must close inside the inline span it opened in. ~keep
    let mut open: Vec<OpenTag> = Vec::new();
    let mut pairs = Vec::new();
    let (mut in_heading, mut in_cell, mut lifted) = (false, false, false);
    for (index, event) in events.iter_mut().enumerate() {
        match event {
            Event::Start(tag) if is_inline_tag(tag) => open.push(None),
            Event::End(tag) if is_inline_tag_end(tag) => while let Some(Some(_)) = open.pop() {},
            Event::Start(tag) => {
                open.clear();
                in_heading |= matches!(tag, Tag::Heading { .. });
                in_cell |= matches!(tag, Tag::TableCell);
            }
            Event::End(tag) => {
                open.clear();
                in_heading &= !matches!(tag, TagEnd::Heading(_));
                in_cell &= !matches!(tag, TagEnd::TableCell);
            }
            Event::InlineHtml(html) => match lifted_tag(html) {
                Some(LiftedTag::Break) => {
                    *event = Event::Text(if in_heading {
                        CowStr::Borrowed(" ")
                    } else {
                        marker_text(LINE_BREAK)
                    });
                    lifted = true;
                }
                Some(LiftedTag::Open(script)) => open.push(Some((index, script, in_cell))),
                Some(LiftedTag::Close(script)) => match open.last().copied() {
                    Some(Some((start, open_script, cell))) if open_script == script => {
                        open.pop();
                        pairs.push((start, index, script, cell));
                    }
                    _ => drop_crossed_group(&mut open, &mut pairs, script),
                },
                None => {}
            },
            _ => {}
        }
    }
    for (start, end, script, cell) in pairs {
        lifted = true;
        let (opening, closing) = match (script, cell) {
            (Script::Super, false) => (Event::Start(Tag::Superscript), Event::End(TagEnd::Superscript)),
            (Script::Sub, false) => (Event::Start(Tag::Subscript), Event::End(TagEnd::Subscript)),
            (Script::Super, true) => (Event::Text(marker_text(SUP_OPEN)), Event::Text(marker_text(SUP_CLOSE))),
            (Script::Sub, true) => (Event::Text(marker_text(SUB_OPEN)), Event::Text(marker_text(SUB_CLOSE))),
        };
        events[start] = opening;
        events[end] = closing;
    }
    lifted
}

/// An open tag, as [`lift_inline_html`] tracks it: its event index, its script and whether it sits in a
/// table cell; `None` marks the start of an inline span.
type OpenTag = Option<(usize, Script, bool)>;

/// A close that matches an open tag below the innermost one crosses it: every tag of the group from
/// that open tag on stays text, including pairs already made inside it.
fn drop_crossed_group(open: &mut Vec<OpenTag>, pairs: &mut Vec<(usize, usize, Script, bool)>, script: Script) {
    let span = open.iter().rposition(Option::is_none).map_or(0, |barrier| barrier + 1);
    let Some(at) = open[span..]
        .iter()
        .rposition(|entry| entry.is_some_and(|(_, open_script, _)| open_script == script))
    else {
        return;
    };
    if let Some(Some((from, _, _))) = open.get(span + at).copied() {
        open.truncate(span + at);
        pairs.retain(|(start, ..)| *start < from);
    }
}

#[cfg(feature = "html")]
fn parse_html_table(html: &str, limits: Option<&SecurityLimits>) -> crate::Result<Option<InternalDocument>> {
    use crate::extractors::{HtmlExtractor, SyncExtractor};

    let config = crate::core::config::ExtractionConfig {
        security_limits: limits.cloned(),
        ..Default::default()
    };
    let mut html = std::borrow::Cow::Borrowed(html);
    // Each pass removes at least one reference, so the loop ends. ~keep
    while MARKER_REFERENCE.is_match(&html) {
        html = std::borrow::Cow::Owned(MARKER_REFERENCE.replace_all(&html, "${1}${2}").into_owned());
    }
    let html = LIFTED_HTML_TAG.replace_all(&html, |caps: &regex::Captures<'_>| {
        let closing = caps.get(1).is_some_and(|slash| !slash.as_str().is_empty());
        match caps.get(2).map(|name| name.as_str().to_ascii_lowercase()).as_deref() {
            Some("sup") if closing => SUP_CLOSE,
            Some("sup") => SUP_OPEN,
            Some(_) if closing => SUB_CLOSE,
            Some(_) => SUB_OPEN,
            None => LINE_BREAK,
        }
        .to_string()
    });
    // A limit breach fails the page; any other parse error falls back to Markdown. ~keep
    let mut document = match HtmlExtractor::new().extract_sync(html.as_bytes(), "text/html", &config) {
        Ok(document) => document,
        Err(error @ crate::XbergError::Security { .. }) => return Err(error),
        Err(_) => return Ok(None),
    };
    demote_raw_html(&mut document);
    // Unlike a source document's markup, plain `<td>` rows from a model say nothing reliable about
    // headers, so the HTML extractor's verdict that there is none does not apply. ~keep
    for table in &mut document.tables {
        table.has_header = true;
    }
    mark_retained_grid_headers(&mut document);
    let has_table = document
        .elements
        .iter()
        .any(|element| matches!(element.kind, ElementKind::Table { .. }));
    Ok((has_table && document.images.is_empty()).then_some(document))
}

/// The grid retained for a merged table decides its header row over `Table::has_header`, so a grid
/// with no header cell in its first row gets that row marked. ~keep
#[cfg(feature = "html")]
fn mark_retained_grid_headers(document: &mut InternalDocument) {
    for element in &mut document.elements {
        let Some(mut grid) = decode_retained_grid(element.attributes.as_ref()) else {
            continue;
        };
        if grid.cells.iter().any(|cell| cell.row == 0 && cell.is_header) {
            continue;
        }
        for cell in grid.cells.iter_mut().filter(|cell| cell.row == 0) {
            cell.is_header = true;
        }
        let encoded = serde_json::to_string(&grid).expect("a table grid is always serialisable");
        if let Some(attributes) = element.attributes.as_mut() {
            attributes.insert(NATIVE_TABLE_GRID_ATTRIBUTE.to_string(), encoded);
        }
    }
}

#[cfg(not(feature = "html"))]
fn parse_html_table(_html: &str, _limits: Option<&SecurityLimits>) -> crate::Result<Option<InternalDocument>> {
    Ok(None)
}

/// Split the page into Markdown and whole HTML `<table>` blocks. A table is found only at the
/// start of a line outside a fenced code block, and runs to its own closing tag.
fn split_html_tables(text: &str) -> Vec<Segment<'_>> {
    let mut segments = Vec::new();
    let spans = table_spans(text);
    let mut markdown_start = 0;
    let mut offset = 0;
    let mut fence: Option<(char, usize)> = None;
    while offset < text.len() {
        let line_end = text[offset..].find('\n').map_or(text.len(), |at| offset + at + 1);
        let line = &text[offset..line_end];
        let indent = indent_columns(line);
        let trimmed = line.trim_start();
        if indent < CODE_INDENT
            && let Some((marker, length)) = fence_marker(trimmed)
        {
            fence = match fence {
                Some((open, open_length))
                    if open == marker && length >= open_length && trimmed[length..].trim().is_empty() =>
                {
                    None
                }
                Some(open) => Some(open),
                None => Some((marker, length)),
            };
        }
        if fence.is_none()
            && let Some(mut start) = table_start(line).map(|at| offset + at)
            && spans.contains_key(&start)
        {
            if markdown_start < start {
                segments.push(Segment::Markdown(&text[markdown_start..start]));
            }
            // Tables that follow each other on one line are each a table; whatever else is on the
            // closing tag's line is text, since parsed as Markdown it would start a block
            // (`</table> # x`) or open a fence of its own. ~keep
            let mut line_close = 0;
            let resume = loop {
                let end = spans[&start];
                segments.push(Segment::HtmlTable(&text[start..end]));
                if end >= line_close {
                    line_close = text[end..].find('\n').map_or(text.len(), |at| end + at + 1);
                }
                let next = end + (text[end..line_close].len() - text[end..line_close].trim_start().len());
                if spans.contains_key(&next) && next < line_close && TABLE_TAG.is_match(&text[next..line_close]) {
                    start = next;
                    continue;
                }
                if end < line_close {
                    segments.push(Segment::Text(&text[end..line_close]));
                }
                break line_close;
            };
            markdown_start = resume;
            offset = resume;
            continue;
        }
        offset = line_end;
    }
    if markdown_start < text.len() {
        segments.push(Segment::Markdown(&text[markdown_start..]));
    }
    segments
}

/// The columns of a line's leading whitespace, a tab advancing to the next multiple of four.
fn indent_columns(line: &str) -> usize {
    line.chars()
        .take_while(|c| matches!(c, ' ' | '\t'))
        .fold(0, |columns, c| {
            if c == '\t' {
                (columns / CODE_INDENT + 1) * CODE_INDENT
            } else {
                columns + 1
            }
        })
}

/// The marker and run length of a code fence line (three or more backticks or tildes).
fn fence_marker(trimmed: &str) -> Option<(char, usize)> {
    let marker = trimmed.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let length = trimmed.chars().take_while(|c| *c == marker).count();
    (length >= 3).then_some((marker, length))
}

fn table_start(line: &str) -> Option<usize> {
    if indent_columns(line) >= CODE_INDENT {
        return None;
    }
    let indent = line.len() - line.trim_start().len();
    let opens = TABLE_TAG.captures(&line[indent..]).filter(|caps| {
        caps.get(0).is_some_and(|tag| tag.start() == 0) && caps.get(1).is_some_and(|slash| slash.as_str().is_empty())
    });
    opens.map(|_| indent)
}

/// The longest tag, in bytes, the scanner reads to find its `>`. A longer run is text, which
/// bounds the work a page of unterminated tags can cost.
const MAX_TAG_LEN: usize = 2048;

/// Every `<table>` paired with its closing tag in one pass over the tags: the offset of each
/// opening tag that closes, mapped to the offset just past its matching `</table>`. Comments and
/// CDATA are skipped, and a `>` inside a quoted attribute value does not end a tag, so markup
/// inside either cannot open or close a table. An unterminated comment or CDATA opener is
/// skipped alone.
fn table_spans(text: &str) -> HashMap<usize, usize> {
    let bytes = text.as_bytes();
    let mut spans = HashMap::new();
    let mut open = Vec::new();
    let (mut no_comment_end, mut no_cdata_end) = (false, false);
    let mut at = 0;
    while let Some(found) = text[at..].find('<') {
        let start = at + found;
        let rest = &text[start..];
        if rest.starts_with("<!--") {
            // A failed search is final: no later opener has a terminator either. ~keep
            let end = (!no_comment_end).then(|| rest.find("-->")).flatten();
            no_comment_end |= end.is_none();
            at = end.map_or(start + "<!--".len(), |end| start + end + "-->".len());
            continue;
        }
        if rest.starts_with("<![CDATA[") {
            let end = (!no_cdata_end).then(|| rest.find("]]>")).flatten();
            no_cdata_end |= end.is_none();
            at = end.map_or(start + "<![CDATA[".len(), |end| start + end + "]]>".len());
            continue;
        }
        let closing = bytes.get(start + 1) == Some(&b'/');
        let name_start = start + 1 + usize::from(closing);
        if !bytes.get(name_start).is_some_and(u8::is_ascii_alphabetic) {
            at = start + 1;
            continue;
        }
        let Some(end) = tag_end(bytes, name_start) else {
            at = start + 1;
            continue;
        };
        let name_len = bytes[name_start..end]
            .iter()
            .take_while(|byte| !byte.is_ascii_whitespace() && !matches!(**byte, b'/' | b'>'))
            .count();
        if text[name_start..name_start + name_len].eq_ignore_ascii_case("table") {
            if !closing {
                open.push(start);
            } else if let Some(table_start) = open.pop() {
                spans.insert(table_start, end);
            }
        }
        at = end;
    }
    spans
}

/// The offset just past the `>` that ends the tag whose name starts at `name_start`. A quote
/// opens only right after `=`, so an apostrophe in prose is not one, and a `>` inside a quoted
/// value does not end the tag. `None` when an unquoted `<` comes first (the `<` was text) or no
/// `>` ends the tag within [`MAX_TAG_LEN`].
fn tag_end(bytes: &[u8], name_start: usize) -> Option<usize> {
    let limit = bytes.len().min(name_start + MAX_TAG_LEN);
    let mut quote: Option<u8> = None;
    let mut previous = 0u8;
    for (index, &byte) in bytes[name_start..limit].iter().enumerate() {
        match quote {
            Some(open) if byte == open => quote = None,
            Some(_) => {}
            None => match byte {
                b'"' | b'\'' if previous == b'=' => quote = Some(byte),
                b'>' => return Some(name_start + index + 1),
                b'<' => return None,
                _ => {}
            },
        }
        if !byte.is_ascii_whitespace() {
            previous = byte;
        }
    }
    None
}

/// Append `part` to `document`, moving its tables and relationships to their new indices.
fn append(document: &mut InternalDocument, part: InternalDocument) {
    let element_base = document.elements.len() as u32;
    let table_base = document.tables.len() as u32;
    document.tables.extend(part.tables);
    for uri in part.uris {
        document.push_uri(uri);
    }
    document.uris_dropped += part.uris_dropped;
    for mut element in part.elements {
        if let ElementKind::Table { table_index } = &mut element.kind {
            *table_index += table_base;
        }
        let index = document.elements.len() as u32;
        document.push_element(element.with_index(index));
    }
    for relationship in part.relationships {
        document.push_relationship(Relationship {
            source: relationship.source + element_base,
            target: match relationship.target {
                RelationshipTarget::Index(target) => RelationshipTarget::Index(target + element_base),
                key @ RelationshipTarget::Key(_) => key,
            },
            kind: relationship.kind,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_prose_has_no_structure() {
        assert!(
            markdown_ocr_document("One line.\n\nAnother paragraph, 5 EUR.", None)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn single_page_tables_count_once_in_either_projection() {
        let text = "| Name | Value |\n| --- | --- |\n| one | two |";

        let structured = project_ocr_markdown_page(text, true, None).unwrap();
        assert_eq!(structured.table_count(), 1);
        assert!(structured.tables.is_empty());
        let document = structured.document.unwrap();
        assert_eq!(document.tables.len(), 1);
        assert_eq!(document.tables[0].page_number, 1);

        let standalone = project_ocr_markdown_page(text, false, None).unwrap();
        assert_eq!(standalone.table_count(), 1);
        assert!(standalone.document.is_none());
        assert_eq!(standalone.tables.len(), 1);
        assert_eq!(standalone.tables[0].page_number, 1);
    }

    #[test]
    fn headings_lists_and_tables_make_a_structured_document() {
        let document = markdown_ocr_document("# Title\n\n- a\n- b\n\n| H |\n|---|\n| v |", None)
            .unwrap()
            .expect("structure");
        let kinds: Vec<_> = document.elements.iter().map(|element| element.kind).collect();
        assert_eq!(
            kinds,
            [
                ElementKind::Heading { level: 1 },
                ElementKind::ListStart { ordered: false },
                ElementKind::ListItem { ordered: false },
                ElementKind::ListItem { ordered: false },
                ElementKind::ListEnd,
                ElementKind::Table { table_index: 0 },
            ]
        );
        assert_eq!(document.tables.len(), 1);
    }

    #[test]
    fn crlf_line_endings_parse_like_lf() {
        let document = markdown_ocr_document("# T\r\n\r\n- a\r\n- b\r\n", None)
            .unwrap()
            .expect("structure");
        let texts: Vec<_> = document.elements.iter().map(|element| element.text.as_str()).collect();
        assert_eq!(texts, ["T", "", "a", "b", ""]);
    }

    #[test]
    fn a_response_of_only_raw_html_is_not_structure() {
        assert!(
            markdown_ocr_document("<script>alert(1)</script>", None)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn block_html_other_than_a_table_becomes_paragraph_text() {
        let document = markdown_ocr_document("# T\n\n<div onclick=\"x()\">hi</div>", None)
            .unwrap()
            .expect("structure");
        let kinds: Vec<_> = document.elements.iter().map(|element| element.kind).collect();
        assert_eq!(kinds, [ElementKind::Heading { level: 1 }, ElementKind::Paragraph]);
        assert_eq!(document.elements[1].text, "<div onclick=\"x()\">hi</div>");
    }

    #[cfg(feature = "html")]
    #[test]
    fn an_uppercase_table_tag_with_attributes_is_a_table() {
        let document = markdown_ocr_document("<TABLE border=\"1\"><TR><TD>a</TD><TD>b</TD></TR></TABLE>", None)
            .unwrap()
            .expect("structure");
        assert_eq!(document.tables.len(), 1);
        assert_eq!(document.tables[0].cells, [["a", "b"]]);
    }

    #[test]
    fn many_unterminated_closing_tags_are_not_tags() {
        let text = format!("<table>{}", "</table\n".repeat(50_000));
        assert!(table_spans(&text).is_empty());
    }

    #[test]
    fn a_stray_less_than_in_prose_does_not_swallow_the_next_table() {
        let text = "a<b holds\n\n<table><tr><td>x</td></tr></table>";
        let spans = table_spans(text);
        let start = text.find("<table>").unwrap();
        assert_eq!(spans.get(&start), Some(&text.len()));
    }

    #[test]
    fn an_apostrophe_in_prose_does_not_open_a_quote() {
        let text = "<p it's> a\n<table><tr><td>it's > 3</td></tr></table>";
        let spans = table_spans(text);
        let start = text.find("<table>").unwrap();
        assert_eq!(spans.get(&start), Some(&text.len()));
    }

    #[test]
    fn an_unterminated_comment_or_cdata_opener_does_not_end_pairing() {
        for opener in ["<!-- never closed", "<![CDATA[ never closed"] {
            let text = format!("{opener}\n<table><tr><td>x</td></tr></table>");
            let start = text.find("<table>").unwrap();
            assert_eq!(table_spans(&text).get(&start), Some(&text.len()), "{opener}");
        }
    }

    #[test]
    fn many_unterminated_comment_openers_do_not_hide_a_later_table() {
        for opener in ["<!--", "<![CDATA["] {
            let text = format!("{}<table><tr><td>x</td></tr></table>", opener.repeat(50_000));
            let start = text.find("<table>").unwrap();
            assert_eq!(table_spans(&text).get(&start), Some(&text.len()), "{opener}");
        }
    }

    #[test]
    fn many_tables_on_one_line_are_each_a_segment() {
        let text = format!("{}\n", "<table><tr><td>x</td></tr></table>".repeat(20_000));
        let segments = split_html_tables(&text);
        assert_eq!(
            segments.iter().filter(|s| matches!(s, Segment::HtmlTable(_))).count(),
            20_000
        );
    }

    #[test]
    fn names_that_only_start_with_table_are_not_tables() {
        assert!(table_spans("<table_x><table:y></table_x></table:y>").is_empty());
    }

    #[test]
    fn comments_and_cdata_hide_table_tags() {
        let text = "<!-- <table> -->\n<![CDATA[ </table> ]]>\n<table><tr><td>x</td></tr></table>";
        let spans = table_spans(text);
        assert_eq!(spans.len(), 1);
        let (&start, &end) = spans.iter().next().unwrap();
        assert_eq!(&text[start..end], "<table><tr><td>x</td></tr></table>");
    }

    #[test]
    fn a_closing_tag_inside_a_quoted_attribute_does_not_end_the_table() {
        let text = "<table><tr><td title=\"</table>\">x</td></tr></table>tail";
        let spans = table_spans(text);
        assert_eq!(spans.get(&0), Some(&(text.len() - "tail".len())));
    }

    #[test]
    fn text_after_the_closing_tag_is_text_not_a_new_block() {
        let text = "<table><tr><td>x</td></tr></table> # not a heading\n```\nafter\n";
        let segments = split_html_tables(text);
        assert!(matches!(
            segments.as_slice(),
            [
                Segment::HtmlTable("<table><tr><td>x</td></tr></table>"),
                Segment::Text(" # not a heading\n"),
                Segment::Markdown("```\nafter\n")
            ]
        ));
    }

    #[test]
    fn a_second_table_on_the_closing_tag_line_is_a_table() {
        let text = "<table><tr><td>a</td></tr></table><table>\n<tr><td>b</td></tr>\n</table>\n";
        let segments = split_html_tables(text);
        assert!(matches!(
            segments.as_slice(),
            [Segment::HtmlTable(first), Segment::HtmlTable(second), Segment::Text("\n")]
                if *first == "<table><tr><td>a</td></tr></table>" && second.starts_with("<table>\n<tr><td>b")
        ));
    }

    #[cfg(feature = "html")]
    #[test]
    fn trailing_html_after_a_table_is_escaped_text() {
        let document = markdown_ocr_document("<table><tr><td>x</td></tr></table><h1>Big</h1>\n", None)
            .unwrap()
            .unwrap();
        assert_eq!(document.tables.len(), 1);
        assert_eq!(
            crate::rendering::render_markdown(&document),
            "| x |\n| --- |\n\n\\<h1\\>Big\\</h1\\>\n"
        );
    }

    #[test]
    fn a_fence_on_the_closing_tag_line_does_not_open() {
        let text = "<table><tr><td>x</td></tr></table>```\n<table><tr><td>y</td></tr></table>";
        let segments = split_html_tables(text);
        assert_eq!(
            segments.iter().filter(|s| matches!(s, Segment::HtmlTable(_))).count(),
            2
        );
    }

    #[cfg(feature = "html")]
    #[test]
    fn one_html_table_over_the_cell_limit_is_a_security_error() {
        let limits = SecurityLimits {
            max_table_cells: 1,
            ..Default::default()
        };
        let error = markdown_ocr_document("<table><tr><td>a</td><td>b</td></tr></table>", Some(&limits))
            .expect_err("two cells exceed a limit of one");
        assert!(matches!(error, crate::XbergError::Security { .. }), "{error:?}");
    }

    #[cfg(feature = "html")]
    #[test]
    fn the_tables_of_a_page_share_one_cell_limit() {
        let limits = SecurityLimits {
            max_table_cells: 1,
            ..Default::default()
        };
        let page = "<table><tr><td>a</td></tr></table>\n\n<table><tr><td>b</td></tr></table>";
        assert!(matches!(
            markdown_ocr_document(page, Some(&limits)),
            Err(crate::XbergError::Security { .. })
        ));
        assert!(markdown_ocr_document("<table><tr><td>a</td></tr></table>", Some(&limits)).is_ok());
    }

    #[test]
    fn many_unclosed_table_tags_stay_markdown_in_one_pass() {
        let text = "<table>\n".repeat(50_000);
        assert!(matches!(split_html_tables(&text).as_slice(), [Segment::Markdown(_)]));
    }

    #[test]
    fn a_table_tag_inside_a_code_fence_stays_code() {
        let text = "```html\n<table><tr><td>x</td></tr></table>\n```";
        let segments = split_html_tables(text);
        assert!(matches!(segments.as_slice(), [Segment::Markdown(whole)] if *whole == text));
    }

    #[test]
    fn a_shorter_fence_inside_a_longer_one_does_not_end_it() {
        let text = "````\n```\n<table><tr><td>x</td></tr></table>\n````";
        assert!(matches!(split_html_tables(text).as_slice(), [Segment::Markdown(whole)] if *whole == text));
    }

    #[test]
    fn links_in_a_parsed_page_keep_their_uris() {
        let document = markdown_ocr_document("# T\n\nSee [site](https://example.com/a).", None)
            .unwrap()
            .expect("structure");
        assert!(
            document.uris.iter().any(|uri| uri.url == "https://example.com/a"),
            "{:?}",
            document.uris
        );
    }

    #[test]
    fn an_indented_marker_does_not_close_a_fence() {
        let text = "```\n    ```\n<table><tr><td>x</td></tr></table>\n```";
        assert!(matches!(split_html_tables(text).as_slice(), [Segment::Markdown(whole)] if *whole == text));
    }

    #[test]
    fn a_tab_indented_table_is_code() {
        let text = "\t<table><tr><td>x</td></tr></table>";
        assert!(matches!(split_html_tables(text).as_slice(), [Segment::Markdown(whole)] if *whole == text));
    }

    #[test]
    fn nested_tables_are_one_segment_to_the_outer_closing_tag() {
        let text = "<table><tr><td><table><tr><td>x</td></tr></table></td></tr></table>\nafter";
        let segments = split_html_tables(text);
        assert!(matches!(
            segments.as_slice(),
            [Segment::HtmlTable(table), Segment::Text("\n"), Segment::Markdown("after")]
                if table.ends_with("</table></td></tr></table>")
        ));
    }

    /// #3495: a table that opens a list item is a table in the list, not escaped item text.
    #[cfg(feature = "html")]
    #[test]
    fn an_html_table_in_a_list_item_is_a_table() {
        let document = markdown_ocr_document("- <table><tr><th>H</th></tr><tr><td>v</td></tr></table>\n- after", None)
            .unwrap()
            .expect("structure");
        let kinds: Vec<_> = document.elements.iter().map(|element| element.kind).collect();
        assert_eq!(
            kinds,
            [
                ElementKind::ListStart { ordered: false },
                ElementKind::ListItem { ordered: false },
                ElementKind::Table { table_index: 0 },
                ElementKind::ListItem { ordered: false },
                ElementKind::ListEnd,
            ]
        );
        assert_eq!(document.tables.len(), 1);
        assert_eq!(document.tables[0].cells, [["H"], ["v"]]);
        assert_eq!(document.elements[1].text, "");
        assert_eq!(document.elements[3].text, "after");
    }

    /// A table that opens a later list item stays its own item, not part of the item before it.
    #[cfg(feature = "html")]
    #[test]
    fn an_html_table_opening_a_later_list_item_is_its_own_item() {
        let document = markdown_ocr_document("- before\n- <table><tr><td>x</td></tr></table>", None)
            .unwrap()
            .expect("structure");
        let kinds: Vec<_> = document.elements.iter().map(|element| element.kind).collect();
        assert_eq!(
            kinds,
            [
                ElementKind::ListStart { ordered: false },
                ElementKind::ListItem { ordered: false },
                ElementKind::ListItem { ordered: false },
                ElementKind::Table { table_index: 0 },
                ElementKind::ListEnd,
            ]
        );
        assert_eq!(document.elements[2].text, "");
        assert_eq!(
            crate::rendering::render_markdown(&document),
            "- before\n\n- | x |\n  | --- |\n"
        );
    }

    /// A nested table keeps what the HTML parse records for it, merged cells included, as a table at
    /// the start of a line does.
    #[cfg(feature = "html")]
    #[test]
    fn a_nested_html_table_keeps_its_merged_cells_like_a_top_level_one() {
        let table = "<table><tr><th colspan=\"2\">H</th></tr><tr><td>a</td><td>b</td></tr></table>";
        let top = markdown_ocr_document(table, None).unwrap().expect("structure");
        let nested = markdown_ocr_document(&format!("> {table}"), None)
            .unwrap()
            .expect("structure");
        assert_eq!(nested.tables[0].cells, top.tables[0].cells);
        assert!(top.elements[0].attributes.is_some());
        assert_eq!(nested.elements[1].attributes, top.elements[0].attributes);
    }

    #[cfg(feature = "html")]
    #[test]
    fn a_merged_html_table_without_header_cells_keeps_its_first_row_as_the_header() {
        let table = "<table><tr><td colspan=\"2\">H</td></tr><tr><td>a</td><td>b</td></tr></table>";
        let document = markdown_ocr_document(table, None).unwrap().expect("structure");
        let grid = decode_retained_grid(document.elements[0].attributes.as_ref()).expect("retained grid");
        let headers: Vec<_> = grid.cells.iter().map(|cell| cell.is_header).collect();
        assert_eq!(headers, [true, false, false]);
        assert_eq!(
            crate::rendering::render_markdown(&document),
            "| H |  |\n| --- | --- |\n| a | b |\n"
        );
    }

    /// #3495: a table in a blockquote, every line quoted, is a table in the quote.
    #[cfg(feature = "html")]
    #[test]
    fn an_html_table_in_a_blockquote_is_a_table() {
        let document = markdown_ocr_document("> <table>\n> <tr><td>a</td><td>b<br>c</td></tr>\n> </table>", None)
            .unwrap()
            .expect("structure");
        let kinds: Vec<_> = document.elements.iter().map(|element| element.kind).collect();
        assert_eq!(
            kinds,
            [
                ElementKind::QuoteStart,
                ElementKind::Table { table_index: 0 },
                ElementKind::QuoteEnd,
            ]
        );
        assert_eq!(document.tables[0].cells, [["a", "b\nc"]]);
        assert_eq!(
            crate::rendering::render_markdown(&document),
            "> \n> \n> | a | b<br>c |\n> | --- | --- |\n"
        );
    }

    /// A nested HTML block that is more than one whole table stays escaped item text.
    #[test]
    fn an_html_block_in_a_list_item_with_text_after_the_table_stays_text() {
        let document = markdown_ocr_document("- <table><tr><td>x</td></tr></table> tail\n- b", None)
            .unwrap()
            .expect("structure");
        assert!(document.tables.is_empty());
        assert_eq!(document.elements[1].text, "<table><tr><td>x</td></tr></table> tail");
    }

    /// A table in a list item counts toward the page's cell limit.
    #[cfg(feature = "html")]
    #[test]
    fn an_html_table_in_a_list_item_over_the_cell_limit_is_a_security_error() {
        let limits = SecurityLimits {
            max_table_cells: 1,
            ..Default::default()
        };
        let result = markdown_ocr_document("- <table><tr><td>a</td><td>b</td></tr></table>", Some(&limits));
        assert!(matches!(result, Err(crate::XbergError::Security { .. })), "{result:?}");
    }

    #[test]
    fn an_unclosed_table_stays_markdown() {
        let segments = split_html_tables("<table><tr><td>x");
        assert!(matches!(segments.as_slice(), [Segment::Markdown(_)]));
    }
}

#[cfg(test)]
mod inline_html_tests;

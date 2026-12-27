//! The element tree of a page, read from the Markdown the conversion writes of it.
//!
//! The conversion's document structure has no node for a rule or a task item, does not nest a
//! list, code block or picture under the list item that holds it, and holds table cells as
//! Markdown. Its Markdown has all of these. So the page is converted with fixed options that
//! escape every literal, that Markdown is parsed into elements, and the caller's options apply
//! when the elements are rendered. The structure is still read for what Markdown loses: table
//! spans and header cells, and addresses as the source spells them. ~keep

use super::flattened::place_flattened_tables;
use super::{SourceTable, push_link_uris_from_annotations};
use crate::extraction::html::is_void_element;
use crate::extractors::security::SecurityBudget;
use crate::types::document_structure::{AnnotationKind, TextAnnotation};
use crate::types::internal::{
    HARD_LINE_BREAKS_ATTRIBUTE, INLINE_IMAGE_MARK, InternalDocument, MARKDOWN_IMAGE_IN_SENTENCE_ATTRIBUTE,
    MARKDOWN_INLINE_IMAGES_ATTRIBUTE, MARKDOWN_PLAIN_TEXT_ATTRIBUTE, MarkdownInlineImage, MarkdownInlineImages,
    PICTURE_PLACEHOLDER_ATTRIBUTE, TASK_STATE_ATTRIBUTE, inserted_annotation, is_inserted_annotation,
    picture_annotation, raw_inline_annotation,
};
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::uri::{ExtractedUri, classify_uri};
use html_to_markdown_rs::ConversionOptions;
use html_to_markdown_rs::options::{
    CodeBlockStyle, HeadingStyle, HighlightStyle, LinkStyle, ListIndentType, NewlineStyle, UrlEscapeStyle,
};
use html_to_markdown_rs::types::{DocumentStructure, NodeContent};
use pulldown_cmark::{CodeBlockKind, Event, LinkType, Options, Parser, Tag, TagEnd};
use std::borrow::Cow;
use std::collections::HashMap;

/// Written after the open tag of a `<dt>` and a `<dd>`. The conversion writes both as plain
/// paragraphs; these private-use characters, which no rule of the conversion rewrites, say which
/// is which.
const TERM_MARK: char = '\u{e010}';
const DESCRIPTION_MARK: char = '\u{e011}';
/// Written before the text of an `<ins>`, which the conversion writes like a `<u>`.
const INSERTED_MARK: char = '\u{e013}';

/// `options` with every choice that shapes the Markdown fixed, so that the parser reads one
/// dialect. The choices that decide which content is converted stay the caller's.
pub(super) fn tree_options(options: &ConversionOptions) -> ConversionOptions {
    let mut options = options.clone();
    options.heading_style = HeadingStyle::Atx;
    options.link_style = LinkStyle::Inline;
    options.code_block_style = CodeBlockStyle::Backticks;
    options.newline_style = NewlineStyle::Backslash;
    if matches!(options.highlight_style, HighlightStyle::DoubleEqual) {
        options.highlight_style = HighlightStyle::Html;
    }
    options.sup_symbol = "<sup>".to_string();
    options.sub_symbol = "<sub>".to_string();
    options.underline_symbol = "<u>".to_string();
    options.strong_em_symbol = '*';
    options.escape_asterisks = true;
    options.escape_underscores = true;
    options.escape_misc = true;
    options.escape_ascii = true;
    options.br_in_tables = true;
    options.wrap = false;
    // A link whose text is its address is written as an autolink, which has no room for a break
    // inside the link, so the conversion would drop it. ~keep
    options.autolinks = false;
    // Emphasis delimiters need flanking Markdown accepts; a run that touches a letter or
    // punctuation is written literally and the parse below cannot see it as a mark. Preserve the
    // tags verbatim so every run becomes an element. ~keep
    for tag in ["b", "strong", "i", "em", "del", "s", "strike"] {
        if !options.preserve_tags.iter().any(|kept| kept.eq_ignore_ascii_case(tag)) {
            options.preserve_tags.push(tag.to_string());
        }
    }
    options.bullets = "-".to_string();
    options.list_indent_type = ListIndentType::Spaces;
    options.list_indent_width = 4;
    options.code_language = String::new();
    options.url_escape_style = UrlEscapeStyle::Angle;
    options.extract_metadata = false;
    // The page passed the size limit under the caller's options; the marks must not push it over. ~keep
    options.max_input_size = None;
    options
}

/// `html` as the tree's conversion reads it: a mark after each `<dt>` and `<dd>` open tag, and
/// one before the text of each `<ins>`.
pub(super) fn prepare_html(html: &str) -> Cow<'_, str> {
    match mark_definitions(html) {
        Cow::Borrowed(html) => mark_insertions(html),
        Cow::Owned(html) => Cow::Owned(mark_insertions(&html).into_owned()),
    }
}

/// A mark before the text of each `<ins>`, which the conversion writes like a `<u>`.
fn mark_insertions(html: &str) -> Cow<'_, str> {
    static INSERTION_RE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r#"(?i)<ins(?:\s+(?:[^>"']|"[^"]*"|'[^']*')*)?>\s*"#).unwrap());
    INSERTION_RE.replace_all(html, |caps: &regex::Captures<'_>| {
        // A mark before a block, or in an empty element, would become a paragraph of its own. ~keep
        let rest = caps.get(0).map_or("", |tag| &html[tag.end()..]);
        let before_block = [
            "</ins",
            "<address",
            "<article",
            "<aside",
            "<blockquote",
            "<details",
            "<div",
            "<dl",
            "<figure",
            "<footer",
            "<h1",
            "<h2",
            "<h3",
            "<h4",
            "<h5",
            "<h6",
            "<header",
            "<hr",
            "<li",
            "<main",
            "<nav",
            "<ol",
            "<p>",
            "<p ",
            "<pre",
            "<section",
            "<table",
            "<ul",
        ]
        .iter()
        .any(|next| {
            rest.get(..next.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(next))
        });
        if before_block {
            caps[0].to_string()
        } else {
            format!("{}{INSERTED_MARK}", &caps[0])
        }
    })
}

fn mark_definitions(html: &str) -> Cow<'_, str> {
    static DEFINITION_TAG_RE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r#"(?i)<d([td])(?:\s+(?:[^>"']|"[^"]*"|'[^']*')*)?>"#).unwrap());
    DEFINITION_TAG_RE.replace_all(html, |caps: &regex::Captures<'_>| {
        // A mark in an empty element would pass to the block after it. ~keep
        let empty = caps.get(0).is_some_and(|tag| {
            let rest = html[tag.end()..].trim_start();
            ["</dt", "</dd", "</dl", "<dt", "<dd"].iter().any(|next| {
                rest.get(..next.len())
                    .is_some_and(|start| start.eq_ignore_ascii_case(next))
            })
        });
        if empty {
            return caps[0].to_string();
        }
        let mark = if caps[1].eq_ignore_ascii_case("t") {
            TERM_MARK
        } else {
            DESCRIPTION_MARK
        };
        format!("{}{mark} ", &caps[0])
    })
}

/// The math equations that placeholders in the Markdown stand for.
#[cfg_attr(not(feature = "office"), allow(dead_code))]
pub(super) struct Equations {
    pub(super) placeholder: regex::Regex,
    /// Each equation's LaTeX and whether the source set it as display math.
    pub(super) equations: Vec<(String, bool)>,
}

/// An `<img>` as the conversion's structure holds it.
pub(super) struct SourceImage {
    pub(super) src: Option<String>,
    pub(super) alt: Option<String>,
    pub(super) link: Option<(String, Option<String>)>,
    /// A table writes this picture in one of its cells.
    pub(super) in_table: bool,
}

/// What the tree takes from the conversion's structure rather than from its Markdown.
#[derive(Default)]
pub(super) struct Sources {
    /// The tags the caller asked to keep as HTML.
    preserve_tags: Vec<String>,
    /// The address and title of each link of the source, by [`address_key`].
    links: HashMap<String, (String, Option<String>)>,
    /// The tables of the source and whether the Markdown has written each one.
    tables: Vec<(SourceTable, bool)>,
    /// The images of the source and whether the Markdown has written each one.
    images: Vec<(SourceImage, bool)>,
}

impl Sources {
    /// No sources, for a conversion that returned no structure.
    pub(super) fn keeping(preserve_tags: &[String]) -> Self {
        Self {
            preserve_tags: preserve_tags.to_vec(),
            ..Self::default()
        }
    }

    /// `pictures` returns the link around each image node and whether a table writes it.
    pub(super) fn read(
        structure: &DocumentStructure,
        mut pictures: impl FnMut(usize) -> (Option<(String, Option<String>)>, bool),
        equations: Option<&Equations>,
        br_in_tables: bool,
        preserve_tags: &[String],
        budget: &mut SecurityBudget,
    ) -> crate::Result<Self> {
        let mut sources = Self::keeping(preserve_tags);
        for (index, node) in structure.nodes.iter().enumerate() {
            for annotation in &node.annotations {
                if let html_to_markdown_rs::types::AnnotationKind::Link { url, title } = &annotation.kind {
                    let url = crate::extraction::html::decode_attribute(url).into_owned();
                    let title = title
                        .as_deref()
                        .map(|title| crate::extraction::html::decode_attribute(title).into_owned());
                    sources.links.insert(address_key(&url), (url, title));
                }
            }
            match &node.content {
                NodeContent::Table { grid } => {
                    let table = SourceTable::from_grid(
                        grid,
                        |cell| parse_cell(cell, equations, br_in_tables, preserve_tags),
                        budget,
                    )?;
                    sources.tables.push((table, false));
                }
                NodeContent::Image { description, src, .. } => {
                    let (link, in_table) = pictures(index);
                    let image = SourceImage {
                        src: src.clone(),
                        alt: description.clone(),
                        link,
                        in_table,
                    };
                    sources.images.push((image, false));
                }
                _ => {}
            }
        }
        Ok(sources)
    }
}

/// An address as both the source and the Markdown spell it: percent sequences decoded.
fn address_key(address: &str) -> String {
    let bytes = address.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = |offset: usize| bytes.get(at + offset).and_then(|&byte| char::from(byte).to_digit(16));
        match (bytes[at], hex(1), hex(2)) {
            (b'%', Some(high), Some(low)) => {
                decoded.push((high * 16 + low) as u8);
                at += 3;
            }
            (byte, ..) => {
                decoded.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// The text of one block or table cell, with what stands in it.
#[derive(Default)]
struct Inline {
    text: String,
    annotations: Vec<TextAnnotation>,
    /// Marks that are open, with where each starts.
    open: Vec<(AnnotationKind, usize)>,
    images: Vec<Picture>,
    /// The picture whose alternative text is being read.
    image: Option<Picture>,
    /// That picture's alternative text as the page spells it, from [`image_label`].
    source_alt: Option<String>,
    hard_break: bool,
    /// Where the last equation written ends.
    equation_end: Option<usize>,
    /// The elements the caller asked to keep that are open.
    kept_open: usize,
    /// A table cell keeps each picture in its text, as `![alt](url)`.
    pictures_in_text: bool,
}

struct Picture {
    offset: usize,
    alt: String,
    url: String,
    title: Option<String>,
    link: Option<(String, Option<String>)>,
}

/// One start or end tag of the HTML left in Markdown when the conversion keeps a mark verbatim.
struct HtmlTag<'a> {
    name: &'a str,
    closing: bool,
    attributes: &'a str,
}

impl<'a> HtmlTag<'a> {
    fn parse(html: &'a str) -> Option<Self> {
        let inner = html.strip_prefix('<')?.strip_suffix('>')?.trim();
        if inner.is_empty() || inner.starts_with('!') || inner.starts_with('?') {
            return None;
        }
        let (closing, rest) = match inner.strip_prefix('/') {
            Some(rest) => (true, rest.trim_start()),
            None => (false, inner),
        };
        let end = rest
            .find(|character: char| character.is_ascii_whitespace() || character == '/')
            .unwrap_or(rest.len());
        let name = &rest[..end];
        if name.is_empty() {
            return None;
        }
        Some(Self {
            name,
            closing,
            attributes: &rest[end..],
        })
    }

    fn attribute(&self, wanted: &str) -> Option<String> {
        let mut rest = self.attributes;
        while let Some((name, value, remaining)) = Self::next_attribute(rest) {
            if name.eq_ignore_ascii_case(wanted) {
                return value.map(|value| crate::extraction::html::decode_attribute(value).into_owned());
            }
            rest = remaining;
        }
        None
    }

    fn next_attribute(input: &str) -> Option<(&str, Option<&str>, &str)> {
        let input = input.trim_start_matches(|character: char| character.is_ascii_whitespace() || character == '/');
        if input.is_empty() {
            return None;
        }
        let name_end = input
            .find(|character: char| character.is_ascii_whitespace() || matches!(character, '=' | '/'))
            .unwrap_or(input.len());
        let name = &input[..name_end];
        if name.is_empty() {
            return None;
        }
        let rest = input[name_end..].trim_start();
        let Some(rest) = rest.strip_prefix('=') else {
            return Some((name, None, rest));
        };
        let rest = rest.trim_start();
        let (value, rest) = match rest.chars().next().filter(|character| matches!(character, '"' | '\'')) {
            Some(quote) => {
                let body = &rest[1..];
                match body.find(quote) {
                    Some(end) => (&body[..end], &body[end + 1..]),
                    None => (body, ""),
                }
            }
            None => {
                let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
                (&rest[..end], &rest[end..])
            }
        };
        Some((name, Some(value), rest))
    }
}

impl Inline {
    fn is_empty(&self) -> bool {
        self.text.is_empty() && self.images.is_empty() && self.annotations.is_empty()
    }

    fn open(&mut self, kind: AnnotationKind) {
        self.open.push((kind, self.text.len()));
    }

    /// Close the innermost mark that `matches`.
    fn close(&mut self, matches: impl Fn(&AnnotationKind) -> bool) {
        let Some(at) = self.open.iter().rposition(|(kind, _)| matches(kind)) else {
            return;
        };
        let (kind, start) = self.open.remove(at);
        // A mark over nothing, such as a link around a picture alone, marks no text. ~keep
        if start < self.text.len() {
            self.annotations.push(TextAnnotation {
                start: start as u32,
                end: self.text.len() as u32,
                kind,
            });
        }
    }

    fn open_link(&self) -> Option<(String, Option<String>)> {
        self.open.iter().rev().find_map(|(kind, _)| match kind {
            AnnotationKind::Link { url, title } => Some((url.clone(), title.clone())),
            _ => None,
        })
    }

    fn push_literal(&mut self, literal: &str) {
        let mut pieces = literal.split(INSERTED_MARK);
        let mut piece = pieces.next().unwrap_or_default();
        loop {
            match self.image.as_mut() {
                Some(image) => image.alt.push_str(piece),
                None => self.text.push_str(piece),
            }
            let Some(next) = pieces.next() else { break };
            self.mark_inserted();
            piece = next;
        }
    }

    /// The innermost open underline is an `<ins>`: note that over the same text.
    fn mark_inserted(&mut self) {
        if let Some(at) = self
            .open
            .iter()
            .rposition(|(kind, _)| matches!(kind, AnnotationKind::Underline))
        {
            let start = self.open[at].1;
            self.open.insert(at + 1, (inserted_annotation(), start));
        }
    }

    /// Text of the Markdown, with each math placeholder replaced by its delimited LaTeX.
    fn push_text(&mut self, literal: &str, equations: Option<&Equations>) {
        let Some(equations) = equations.filter(|_| self.image.is_none()) else {
            self.push_literal(literal);
            return;
        };
        if literal.contains(INSERTED_MARK) {
            self.mark_inserted();
        }
        let unmarked = literal.replace(INSERTED_MARK, "");
        let literal = unmarked.as_str();
        let mut last = 0;
        for caps in equations.placeholder.captures_iter(literal) {
            let Some(found) = caps.get(0) else { continue };
            let Some((latex, display)) = caps[1]
                .parse::<usize>()
                .ok()
                .and_then(|index| equations.equations.get(index))
            else {
                continue;
            };
            self.text.push_str(&literal[last..found.start()]);
            if self.equation_end == Some(self.text.len()) {
                self.text.push(' ');
            }
            let next = literal[found.end()..].chars().next();
            // `$$` where single-dollar math cannot close before what follows. ~keep
            let display = *display || !crate::rendering::inline_math_closes(latex, next);
            let delimiter = if display { "$$" } else { "$" };
            let start = self.text.len();
            self.text.push_str(delimiter);
            self.text.push_str(latex);
            self.text.push_str(delimiter);
            self.annotations.push(TextAnnotation {
                start: start as u32,
                end: self.text.len() as u32,
                kind: AnnotationKind::math(display),
            });
            self.equation_end = Some(self.text.len());
            last = found.end();
        }
        self.text.push_str(&literal[last..]);
    }

    /// Take one inline event of the parser.
    fn read(&mut self, event: Event<'_>, links: &Sources, equations: Option<&Equations>, line_break: char) {
        match event {
            Event::Text(text) => self.push_text(&text, equations),
            Event::Code(code) => {
                let start = self.text.len();
                self.push_text(&code, equations);
                if self.image.is_none() && start < self.text.len() {
                    self.annotations.push(TextAnnotation {
                        start: start as u32,
                        end: self.text.len() as u32,
                        kind: AnnotationKind::Code,
                    });
                }
            }
            Event::InlineHtml(html) => self.inline_html(&html, &links.preserve_tags, line_break),
            Event::SoftBreak => self.push_literal(" "),
            Event::HardBreak => {
                self.hard_break = true;
                self.push_literal("\n");
            }
            Event::Start(Tag::Emphasis) => self.open(AnnotationKind::Italic),
            Event::Start(Tag::Strong) => self.open(AnnotationKind::Bold),
            Event::Start(Tag::Strikethrough) => self.open(AnnotationKind::Strikethrough),
            Event::End(TagEnd::Emphasis) => self.close(|kind| matches!(kind, AnnotationKind::Italic)),
            Event::End(TagEnd::Strong) => self.close(|kind| matches!(kind, AnnotationKind::Bold)),
            Event::End(TagEnd::Strikethrough) => self.close(|kind| matches!(kind, AnnotationKind::Strikethrough)),
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                title,
                ..
            }) => {
                let parsed = match link_type {
                    LinkType::Email => format!("mailto:{dest_url}"),
                    _ => dest_url.to_string(),
                };
                let source = links.links.get(&address_key(&parsed));
                let url = source.map_or(parsed, |(url, _)| url.clone());
                let title = source
                    .and_then(|(_, title)| title.clone())
                    .or_else(|| (!title.is_empty()).then(|| title.to_string()));
                self.open(AnnotationKind::Link { url, title });
            }
            Event::End(TagEnd::Link) => self.close(|kind| matches!(kind, AnnotationKind::Link { .. })),
            Event::Start(Tag::Image { dest_url, title, .. }) => {
                self.image = Some(Picture {
                    offset: self.text.len(),
                    alt: String::new(),
                    url: dest_url.to_string(),
                    title: (!title.is_empty()).then(|| title.to_string()),
                    link: self.open_link(),
                });
            }
            Event::End(TagEnd::Image) => {
                if let Some(mut picture) = self.image.take() {
                    if let Some(alt) = self.source_alt.take() {
                        picture.alt = alt;
                    }
                    if self.pictures_in_text {
                        self.write_picture(picture);
                    } else {
                        self.images.push(picture);
                    }
                }
            }
            _ => {}
        }
    }

    fn write_picture(&mut self, picture: Picture) {
        let start = self.text.len();
        self.text.push_str(&format!("![{}]({})", picture.alt, picture.url));
        let image = MarkdownInlineImage {
            alt: picture.alt,
            url: picture.url,
            picture: None,
            title: picture.title,
            link: None,
        };
        self.annotations.push(TextAnnotation {
            start: start as u32,
            end: self.text.len() as u32,
            kind: picture_annotation(&image),
        });
    }

    /// Keep `html` as it stands when the caller asked for its element, and read it otherwise.
    fn inline_html(&mut self, html: &str, preserve_tags: &[String], line_break: char) {
        if self.image.is_some() || !self.keeps(html, preserve_tags) {
            self.read_html(html, line_break);
            return;
        }
        let start = self.text.len();
        self.push_literal(html);
        self.annotations.push(TextAnnotation {
            start: start as u32,
            end: self.text.len() as u32,
            kind: raw_inline_annotation(),
        });
    }

    /// Whether `html` is a tag of, or inside, an element the caller asked to keep.
    fn keeps(&mut self, html: &str, preserve_tags: &[String]) -> bool {
        let tag = html.strip_prefix('<').unwrap_or_default();
        let closing = tag.starts_with('/');
        let name = tag
            .trim_start_matches('/')
            .split(|c: char| c.is_ascii_whitespace() || matches!(c, '/' | '>'))
            .next()
            .unwrap_or_default();
        if !preserve_tags.iter().any(|kept| kept.eq_ignore_ascii_case(name)) {
            return self.kept_open > 0;
        }
        if closing {
            self.kept_open = self.kept_open.saturating_sub(1);
        } else if !html.ends_with("/>") && !is_void_element(name) {
            self.kept_open += 1;
        }
        true
    }

    /// The tags the conversion writes for marks Markdown has no syntax for, and `<br>`.
    fn read_html(&mut self, html: &str, line_break: char) {
        if self.image.is_some() {
            self.push_literal(html);
            return;
        }
        if html.starts_with("<!--") || html.starts_with("<!") {
            return;
        }
        match html {
            "<br>" | "<br/>" | "<br />" => {
                self.hard_break |= line_break == '\n';
                self.text.push(line_break);
                return;
            }
            "<sup>" => {
                self.open(AnnotationKind::Superscript);
                return;
            }
            "<sub>" => {
                self.open(AnnotationKind::Subscript);
                return;
            }
            "<u>" | "<ins>" => {
                self.open(AnnotationKind::Underline);
                return;
            }
            "<mark>" => {
                self.open(AnnotationKind::Highlight);
                return;
            }
            "</sup>" => {
                self.close(|kind| matches!(kind, AnnotationKind::Superscript));
                return;
            }
            "</sub>" => {
                self.close(|kind| matches!(kind, AnnotationKind::Subscript));
                return;
            }
            "</u>" | "</ins>" => {
                let ends_insertion = self
                    .open
                    .iter()
                    .rev()
                    .find(|(kind, _)| matches!(kind, AnnotationKind::Underline) || is_inserted_annotation(kind))
                    .is_some_and(|(kind, _)| is_inserted_annotation(kind));
                if ends_insertion {
                    self.close(is_inserted_annotation);
                }
                self.close(|kind| matches!(kind, AnnotationKind::Underline));
                return;
            }
            "</mark>" => {
                self.close(|kind| matches!(kind, AnnotationKind::Highlight));
                return;
            }
            _ => {}
        }
        if self.read_mark_tag(html) {
            return;
        }
        if let Some(tag) = HtmlTag::parse(html) {
            self.read_html_tag(&tag, line_break);
            return;
        }
        self.text.push_str(html);
    }

    fn read_html_tag(&mut self, tag: &HtmlTag<'_>, line_break: char) {
        let name = tag.name.to_ascii_lowercase();
        match name.as_str() {
            "br" if !tag.closing => {
                self.hard_break |= line_break == '\n';
                self.text.push(line_break);
            }
            "a" if tag.closing => self.close(|kind| matches!(kind, AnnotationKind::Link { .. })),
            "a" => {
                if let Some(href) = tag.attribute("href").filter(|href| !href.is_empty()) {
                    let title = tag.attribute("title");
                    self.open(AnnotationKind::Link { url: href, title });
                }
            }
            "img" if !tag.closing => {
                let Some(url) = tag.attribute("src").filter(|url| !url.is_empty()) else {
                    return;
                };
                let alt = tag.attribute("alt").unwrap_or_default();
                let title = tag.attribute("title");
                let picture = Picture {
                    offset: self.text.len(),
                    alt,
                    url,
                    title,
                    link: self.open_link(),
                };
                if self.pictures_in_text {
                    self.write_picture(picture);
                } else {
                    self.images.push(picture);
                }
            }
            "code" if tag.closing => self.close(|kind| matches!(kind, AnnotationKind::Code)),
            "code" => self.open(AnnotationKind::Code),
            _ => {}
        }
    }

    /// Take a preserved bold, italic or strikethrough tag as its annotation.
    fn read_mark_tag(&mut self, html: &str) -> bool {
        let Some(inner) = html.strip_prefix('<').and_then(|tag| tag.strip_suffix('>')) else {
            return false;
        };
        let inner = inner.trim();
        if inner.ends_with('/') {
            return false;
        }
        let (closing, name) = match inner.strip_prefix('/') {
            Some(rest) => (true, rest),
            None => (false, inner),
        };
        let name = name
            .split(|c: char| c.is_ascii_whitespace() || c == '/')
            .next()
            .unwrap_or_default();
        let matched = match name.to_ascii_lowercase().as_str() {
            "b" | "strong" => Some(AnnotationKind::Bold),
            "i" | "em" => Some(AnnotationKind::Italic),
            "del" | "s" | "strike" => Some(AnnotationKind::Strikethrough),
            _ => None,
        };
        let Some(kind) = matched else {
            return false;
        };
        if closing {
            match kind {
                AnnotationKind::Bold => self.close(|kind| matches!(kind, AnnotationKind::Bold)),
                AnnotationKind::Italic => self.close(|kind| matches!(kind, AnnotationKind::Italic)),
                _ => self.close(|kind| matches!(kind, AnnotationKind::Strikethrough)),
            }
        } else {
            self.open(kind);
        }
        true
    }

    /// Drop the definition marks and the blanks at both ends, moving the annotations and the
    /// images with the text. Returns the first mark.
    fn finish(&mut self) -> Option<char> {
        let mut kind = None;
        while let Some(at) = self.text.find([TERM_MARK, DESCRIPTION_MARK]) {
            let mark = if self.text[at..].starts_with(TERM_MARK) {
                TERM_MARK
            } else {
                DESCRIPTION_MARK
            };
            kind.get_or_insert(mark);
            let after = at + mark.len_utf8();
            let end = after + usize::from(self.text[after..].starts_with(' '));
            self.cut(at, end);
        }
        let leading = self.text.len() - self.text.trim_start().len();
        self.cut(0, leading);
        let trailing = self.text.trim_end().len();
        self.cut(trailing, self.text.len());
        self.annotations.retain(|annotation| annotation.start < annotation.end);
        self.annotations
            .sort_by_key(|annotation| (annotation.start, std::cmp::Reverse(annotation.end)));
        kind
    }

    fn cut(&mut self, start: usize, end: usize) {
        if start >= end {
            return;
        }
        let moved = |at: usize| if at <= start { at } else { at.max(end) - (end - start) };
        for annotation in &mut self.annotations {
            annotation.start = moved(annotation.start as usize) as u32;
            annotation.end = moved(annotation.end as usize) as u32;
        }
        for image in &mut self.images {
            image.offset = moved(image.offset);
        }
        self.text.replace_range(start..end, "");
    }
}

fn parser(markdown: &str) -> Parser<'_> {
    Parser::new_ext(
        markdown,
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS,
    )
}

/// The alternative text of the picture that `source` writes. The conversion escapes only
/// backslashes and brackets there, so reading it as Markdown would drop `*`, `_`, `~` and
/// backticks. `None` when it spans lines, which can carry the markers of a quote.
fn image_label(source: &str) -> Option<String> {
    let label = source.strip_prefix("![")?;
    let mut depth = 0usize;
    let mut chars = label.char_indices();
    let end = loop {
        let (at, c) = chars.next()?;
        match c {
            '\\' => {
                chars.next();
            }
            '[' => depth += 1,
            ']' if depth == 0 => break at,
            ']' => depth -= 1,
            _ => {}
        }
    };
    let label = &label[..end];
    if label.contains(['\n', '\r']) {
        return None;
    }
    let decode = crate::extraction::html::decode_attribute;
    let mut alt = String::with_capacity(label.len());
    let mut copied = 0;
    let mut chars = label.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        if c != '\\' {
            continue;
        }
        if let Some((next, escaped)) = chars.next_if(|(_, next)| next.is_ascii_punctuation()) {
            alt.push_str(&decode(&label[copied..at]));
            alt.push(escaped);
            copied = next + escaped.len_utf8();
        }
    }
    alt.push_str(&decode(&label[copied..]));
    Some(alt.replace('\n', " "))
}

/// The text and annotations of one table cell of the conversion's structure, which holds it as
/// Markdown.
fn parse_cell(
    cell: &str,
    equations: Option<&Equations>,
    br_in_tables: bool,
    preserve_tags: &[String],
) -> (String, Vec<TextAnnotation>) {
    // A character in front keeps a cell that starts like a list or a heading in one paragraph. ~keep
    const LEAD: char = '\u{e012}';
    // A table row unescapes every `\|` before its cells are read, also inside code. ~keep
    let cell = cell.replace("\\|", "|");
    let markdown = format!("{LEAD}{}", cell.replace("\r\n", " ").replace(['\r', '\n'], " "));
    let line_break = if br_in_tables { '\n' } else { ' ' };
    let links = Sources::keeping(preserve_tags);
    let mut inline = Inline {
        pictures_in_text: true,
        ..Default::default()
    };
    for (event, range) in parser(&markdown).into_offset_iter() {
        if matches!(event, Event::Start(Tag::Image { .. })) {
            inline.source_alt = image_label(&markdown[range]);
        }
        inline.read(event, &links, equations, line_break);
    }
    if inline.text.starts_with(LEAD) {
        inline.cut(0, LEAD.len_utf8());
    }
    inline.finish();
    (inline.text, inline.annotations)
}

/// The settings the tree needs beside the Markdown.
pub(super) struct TreeSettings {
    pub(super) inject_placeholders: bool,
    /// Whether a `<br>` in a table cell stays a line break.
    pub(super) br_in_tables: bool,
    /// Whether a table that the conversion writes without pipes stays in the tree as that text
    /// too, which Markdown and Djot write in the place of its table element.
    pub(super) keep_flattened_tables: bool,
}

struct ListItem {
    emitted: bool,
    task: Option<bool>,
    /// The item's number, when its list does not start at one.
    number: Option<u64>,
}

struct List {
    ordered: bool,
    next: Option<u64>,
}

struct Tree<'a> {
    b: InternalDocumentBuilder,
    budget: &'a mut SecurityBudget,
    settings: TreeSettings,
    equations: Option<&'a Equations>,
    sources: Sources,
    inline: Inline,
    lists: Vec<List>,
    /// The open list items, innermost last.
    items: Vec<ListItem>,
    /// The levels of the open heading sections, one list per open quote and one for the page.
    sections: Vec<Vec<u8>>,
    /// The language and text of the open code block.
    code: Option<(String, String)>,
    html_block: Option<String>,
    /// The rows of the open table.
    rows: Option<Vec<Vec<Inline>>>,
    /// A definition mark that stood alone, for the block after it.
    definition: Option<char>,
}

/// The elements of `markdown`, which [`tree_options`] produced.
pub(super) fn build_tree(
    markdown: &str,
    sources: Sources,
    equations: Option<&Equations>,
    settings: TreeSettings,
    budget: &mut SecurityBudget,
) -> crate::Result<InternalDocument> {
    let mut tree = Tree {
        b: InternalDocumentBuilder::new("html"),
        budget,
        settings,
        equations,
        sources,
        inline: Inline::default(),
        lists: Vec::new(),
        items: Vec::new(),
        sections: vec![Vec::new()],
        code: None,
        html_block: None,
        rows: None,
        definition: None,
    };
    for (event, range) in parser(markdown).into_offset_iter() {
        tree.read(event, &markdown[range])?;
    }
    tree.finish()
}

impl Tree<'_> {
    /// Take one event of the parser, which read it from `source`.
    fn read(&mut self, event: Event<'_>, source: &str) -> crate::Result<()> {
        self.budget.step()?;
        if matches!(event, Event::Start(Tag::Image { .. })) {
            self.inline.source_alt = image_label(source);
        }
        match event {
            Event::Start(Tag::Paragraph) | Event::End(TagEnd::Paragraph) => self.flush()?,
            Event::Start(Tag::Heading { .. }) => {
                self.start_block()?;
            }
            Event::End(TagEnd::Heading(level)) => self.heading(level as u8)?,
            Event::Start(Tag::BlockQuote(_)) => {
                self.start_block()?;
                self.budget.enter()?;
                self.b.push_quote_start();
                self.sections.push(Vec::new());
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                self.flush()?;
                self.close_sections();
                self.sections.pop();
                self.b.push_quote_end();
                self.budget.leave();
            }
            Event::Start(Tag::List(start)) => {
                self.start_block()?;
                self.budget.enter()?;
                self.b.push_list(start.is_some());
                self.lists.push(List {
                    ordered: start.is_some(),
                    next: start.filter(|&start| start != 1),
                });
            }
            Event::End(TagEnd::List(_)) => {
                self.lists.pop();
                self.b.end_list();
                self.budget.leave();
            }
            Event::Start(Tag::Item) => {
                self.flush()?;
                self.budget.enter()?;
                let number = self.lists.last_mut().and_then(|list| {
                    let number = list.next;
                    list.next = number.map(|number| number + 1);
                    number
                });
                self.items.push(ListItem {
                    emitted: false,
                    task: None,
                    number,
                });
            }
            Event::End(TagEnd::Item) => {
                self.start_block()?;
                self.items.pop();
                self.budget.leave();
            }
            Event::TaskListMarker(checked) => {
                if let Some(item) = self.items.last_mut() {
                    item.task = Some(checked);
                }
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                self.start_block()?;
                let language = match kind {
                    CodeBlockKind::Fenced(language) => language.to_string(),
                    CodeBlockKind::Indented => String::new(),
                };
                self.code = Some((language, String::new()));
            }
            Event::End(TagEnd::CodeBlock) => {
                if let Some((language, mut text)) = self.code.take() {
                    if text.ends_with('\n') {
                        text.pop();
                    }
                    let text = text.replace(INSERTED_MARK, "");
                    self.budget.account_text(text.len())?;
                    let language = (!language.is_empty()).then_some(language.as_str());
                    self.b.push_code(&text, language, None, None);
                }
            }
            Event::Start(Tag::HtmlBlock) => {
                self.start_block()?;
                self.html_block = Some(String::new());
            }
            Event::End(TagEnd::HtmlBlock) => {
                if let Some(html) = self.html_block.take() {
                    self.budget.account_text(html.len())?;
                    self.b
                        .push_raw_block("html", &html.trim_end().replace(INSERTED_MARK, ""), None);
                }
            }
            Event::Html(html) => {
                if let Some(block) = self.html_block.as_mut() {
                    block.push_str(&html);
                }
            }
            Event::Rule => {
                self.start_block()?;
                self.b.push_thematic_break(None);
            }
            Event::Start(Tag::Table(_)) => {
                self.start_block()?;
                self.rows = Some(Vec::new());
            }
            Event::End(TagEnd::Table) => self.table()?,
            Event::Start(Tag::TableHead | Tag::TableRow) => {
                if let Some(rows) = self.rows.as_mut() {
                    rows.push(Vec::new());
                }
            }
            Event::Start(Tag::TableCell) => {
                self.inline = Inline {
                    pictures_in_text: true,
                    ..Default::default()
                };
            }
            Event::End(TagEnd::TableCell) => {
                let mut cell = std::mem::take(&mut self.inline);
                cell.finish();
                if let Some(row) = self.rows.as_mut().and_then(|rows| rows.last_mut()) {
                    row.push(cell);
                }
            }
            Event::Text(text) if self.code.is_some() => {
                let text = match self.equations {
                    Some(equations) => equations
                        .placeholder
                        .replace_all(&text, |caps: &regex::Captures<'_>| {
                            caps[1]
                                .parse::<usize>()
                                .ok()
                                .and_then(|index| equations.equations.get(index))
                                .map_or_else(|| caps[0].to_string(), |(latex, _)| format!("${latex}$"))
                        })
                        .into_owned(),
                    None => text.into_string(),
                };
                if let Some((_, code)) = self.code.as_mut() {
                    code.push_str(&text);
                }
            }
            event => {
                let line_break = if self.rows.is_some() && !self.settings.br_in_tables {
                    ' '
                } else {
                    '\n'
                };
                self.inline.read(event, &self.sources, self.equations, line_break);
            }
        }
        Ok(())
    }

    /// Write the pending text, and the item of an open list that another block is about to follow.
    fn start_block(&mut self) -> crate::Result<()> {
        self.flush()?;
        // A definition that opens with a list, quote or other block holds that block as it is. ~keep
        self.definition = None;
        if let Some(item) = self.items.last()
            && !item.emitted
        {
            self.list_item(String::new(), Vec::new(), false);
        }
        Ok(())
    }

    fn heading(&mut self, level: u8) -> crate::Result<()> {
        let mut inline = std::mem::take(&mut self.inline);
        // Marked before the blanks are trimmed, so that a picture after the words stays apart
        // from them. The conversion writes a picture in a heading only when
        // `keep_inline_images_in` names it. ~keep
        let marked = (!inline.images.is_empty() && self.settings.inject_placeholders)
            .then(|| marked_text(&inline).trim().to_string());
        inline.finish();
        self.budget.account_text(inline.text.len())?;
        // A heading inside a list item opens no section: the list could not close around it. ~keep
        if self.items.is_empty() {
            while self
                .sections
                .last()
                .and_then(|open| open.last())
                .is_some_and(|&open| open >= level)
            {
                if let Some(open) = self.sections.last_mut() {
                    open.pop();
                }
                self.b.push_group_end();
            }
            self.b.push_group_start(Some(&inline.text), None);
            if let Some(open) = self.sections.last_mut() {
                open.push(level);
            }
        }
        push_link_uris_from_annotations(&inline.annotations, &inline.text, &mut self.b);
        let element = self.b.push_heading(level, &inline.text, None, None);
        self.b.set_annotations(element, inline.annotations);
        if let Some(marked) = &marked {
            let plain = with_alternative_text(marked, &inline.images);
            self.b.merge_attribute(element, MARKDOWN_PLAIN_TEXT_ATTRIBUTE, plain);
        }
        self.attach(element, marked, &inline.images);
        // The heading itself holds each picture, so a block of its own would repeat it. ~keep
        for mut picture in inline.images {
            self.take_source(&mut picture);
            let description = (!picture.alt.is_empty()).then(|| picture.alt.clone());
            self.picture_uris(&picture, description);
        }
        Ok(())
    }

    /// Give `picture` the address and link of its `<img>`, and mark that one as written.
    fn take_source(&mut self, picture: &mut Picture) {
        let key = address_key(&picture.url);
        let same_address = |(image, written): &(SourceImage, bool)| {
            !written
                && !image.in_table
                && match &image.src {
                    Some(src) => address_key(&crate::extraction::html::decode_attribute(src)) == key,
                    None => image.alt.as_deref().unwrap_or("") == picture.alt,
                }
        };
        let images = &self.sources.images;
        let found = images
            .iter()
            .position(|entry| same_address(entry) && entry.0.alt.as_deref().unwrap_or("") == picture.alt)
            .or_else(|| images.iter().position(same_address));
        if let Some(at) = found {
            let (image, written) = &mut self.sources.images[at];
            *written = true;
            if let Some(src) = &image.src {
                picture.url.clone_from(src);
            }
            if image.link.is_some() {
                picture.link.clone_from(&image.link);
            }
        }
    }

    fn picture_uris(&mut self, picture: &Picture, description: Option<String>) {
        if !picture.url.is_empty() {
            self.b.push_uri(ExtractedUri::image(picture.url.as_str(), description));
        }
        if let Some(link) = &picture.link {
            self.b.push_uri(ExtractedUri {
                kind: classify_uri(&link.0),
                url: link.0.clone(),
                label: (!picture.alt.is_empty()).then(|| picture.alt.clone()),
                page: None,
            });
        }
    }

    fn close_sections(&mut self) {
        let open = self.sections.last_mut().map(std::mem::take).unwrap_or_default();
        for _ in open {
            self.b.push_group_end();
        }
    }

    /// Write the pending inline content as the element its place calls for.
    fn flush(&mut self) -> crate::Result<()> {
        if self.inline.is_empty() {
            return Ok(());
        }
        let mut inline = std::mem::take(&mut self.inline);
        let mark = inline.finish();
        if inline.text.is_empty() && inline.images.is_empty() {
            self.definition = mark.or(self.definition);
            return Ok(());
        }
        let definition = mark.or(self.definition.take());
        self.budget.account_text(inline.text.len())?;
        let pending_item = self.items.last().is_some_and(|item| !item.emitted);
        // A picture that stands alone is a block of its own; one beside words, or one that is all
        // a list item holds, stays in that block's line. ~keep
        let in_sentence =
            !inline.images.is_empty() && self.settings.inject_placeholders && (pending_item || !inline.text.is_empty());
        let marked = in_sentence.then(|| marked_text(&inline));
        push_link_uris_from_annotations(&inline.annotations, &inline.text, &mut self.b);
        let element = match definition {
            Some(mark) => {
                if pending_item {
                    self.list_item(String::new(), Vec::new(), false);
                }
                let element = if mark == TERM_MARK {
                    self.b.push_definition_term(&inline.text, None)
                } else {
                    self.b.push_definition_description(&inline.text, None)
                };
                self.b.set_annotations(element, inline.annotations);
                Some(element)
            }
            None if pending_item && (in_sentence || !inline.text.is_empty()) => {
                let element = self.list_item(inline.text, inline.annotations, inline.hard_break);
                self.attach(element, marked, &inline.images);
                return self.pictures(inline.images, in_sentence);
            }
            None if !inline.text.is_empty() => {
                let element = self.b.push_paragraph(&inline.text, inline.annotations, None, None);
                Some(element)
            }
            None => None,
        };
        if let Some(element) = element {
            if inline.hard_break {
                self.b.merge_attribute(element, HARD_LINE_BREAKS_ATTRIBUTE, "true");
            }
            self.attach(element, marked, &inline.images);
        }
        self.pictures(inline.images, in_sentence)
    }

    /// Record on `element` where the pictures of its line stand.
    fn attach(&mut self, element: u32, marked: Option<String>, images: &[Picture]) {
        let Some(text) = marked else {
            return;
        };
        let images = images
            .iter()
            .map(|image| MarkdownInlineImage {
                alt: image.alt.clone(),
                url: image.url.clone(),
                picture: None,
                title: image.title.clone(),
                link: image.link.clone(),
            })
            .collect();
        let value = serde_json::to_string(&MarkdownInlineImages { text, images })
            .expect("marked text and pictures are always serialisable");
        self.b.merge_attribute(element, MARKDOWN_INLINE_IMAGES_ATTRIBUTE, value);
    }

    fn list_item(&mut self, text: String, annotations: Vec<TextAnnotation>, hard_break: bool) -> u32 {
        let ordered = self.lists.last().is_some_and(|list| list.ordered);
        let element = self.b.push_list_item(&text, ordered, annotations, None, None);
        if let Some(item) = self.items.last_mut() {
            item.emitted = true;
            if let Some(checked) = item.task {
                let state = if checked { "checked" } else { "unchecked" };
                self.b.merge_attribute(element, TASK_STATE_ATTRIBUTE, state);
            }
            if ordered && let Some(number) = item.number {
                self.b.set_list_item_source_label(element, format!("{number}."));
            }
        }
        if hard_break {
            self.b.merge_attribute(element, HARD_LINE_BREAKS_ATTRIBUTE, "true");
        }
        element
    }

    /// Record each picture's addresses, and write its block. `in_sentence` pictures already
    /// stand in the line before them, so their blocks serve only the outputs that have no place
    /// for a picture in a line.
    fn pictures(&mut self, pictures: Vec<Picture>, in_sentence: bool) -> crate::Result<()> {
        for mut picture in pictures {
            self.take_source(&mut picture);
            let description = (!picture.alt.is_empty()).then(|| picture.alt.clone());
            self.picture(&picture, description, in_sentence)?;
        }
        Ok(())
    }

    fn picture(&mut self, picture: &Picture, description: Option<String>, in_sentence: bool) -> crate::Result<()> {
        // Each picture of a link holds its own copy of the address and title. ~keep
        if let Some(link) = &picture.link {
            self.budget
                .account_text(link.0.len() + link.1.as_ref().map_or(0, String::len))?;
        }
        let alt = picture.alt.as_str();
        if self.settings.inject_placeholders && (!alt.is_empty() || !picture.url.is_empty()) {
            let display = if picture.url.is_empty() {
                alt.to_string()
            } else {
                format!("![{alt}]({})", picture.url)
            };
            self.budget.account_text(display.len())?;
            let annotations = picture
                .link
                .iter()
                .map(|link| crate::types::builder::link(0, display.len() as u32, &link.0, link.1.as_deref()))
                .collect();
            let element = self.b.push_paragraph(&display, annotations, None, None);
            if !picture.url.is_empty() {
                let placeholder = MarkdownInlineImage {
                    alt: picture.alt.clone(),
                    url: picture.url.clone(),
                    picture: None,
                    title: picture.title.clone(),
                    link: None,
                };
                self.b.merge_attribute(
                    element,
                    PICTURE_PLACEHOLDER_ATTRIBUTE,
                    serde_json::to_string(&placeholder).expect("a picture is always serialisable"),
                );
            }
            if in_sentence {
                self.b
                    .merge_attribute(element, MARKDOWN_IMAGE_IN_SENTENCE_ATTRIBUTE, "true");
            }
        }
        self.picture_uris(picture, description);
        Ok(())
    }

    /// Write the open table. The source table with the same characters supplies the spans and
    /// header cells, which Markdown cannot say.
    fn table(&mut self) -> crate::Result<()> {
        let Some(rows) = self.rows.take() else {
            return Ok(());
        };
        let key = table_key(rows.iter().flatten().map(|cell| cell.text.as_str()));
        let found = self.sources.tables.iter().position(|(table, written)| {
            !written && table_key(table.cells.iter().flatten().map(String::as_str)) == key
        });
        if let Some(at) = found {
            let (table, written) = &mut self.sources.tables[at];
            *written = true;
            let table = table.clone();
            for cell in table.cells.iter().flatten() {
                self.budget.account_text(cell.len())?;
            }
            table.push(&mut self.b);
            return Ok(());
        }
        let mut cells = Vec::with_capacity(rows.len());
        let mut annotations = Vec::new();
        for (row, values) in rows.into_iter().enumerate() {
            let mut line = Vec::with_capacity(values.len());
            for (col, cell) in values.into_iter().enumerate() {
                self.budget.account_text(cell.text.len())?;
                annotations.extend(
                    cell.annotations
                        .into_iter()
                        .map(|annotation| crate::types::TableCellAnnotation {
                            row: row as u32,
                            col: col as u32,
                            annotation,
                        }),
                );
                line.push(cell.text);
            }
            self.budget.add_cells(line.len())?;
            cells.push(line);
        }
        let element = self.b.push_table_from_cells_with_header(&cells, true, None, None, None);
        self.b.set_cell_annotations(element, annotations);
        Ok(())
    }

    /// Close what is open and add what the structure holds that the Markdown did not write.
    fn finish(mut self) -> crate::Result<InternalDocument> {
        self.flush()?;
        self.close_sections();
        // A heading can hold only the alternative text of its picture, and a cell's pictures have
        // no block of their own. ~keep
        for (image, written) in std::mem::take(&mut self.sources.images) {
            if written {
                continue;
            }
            let alt = image.alt.clone().unwrap_or_default();
            let url = image.src.unwrap_or_default();
            if image.in_table {
                if let Some(link) = &image.link {
                    self.budget
                        .account_text(link.0.len() + link.1.as_ref().map_or(0, String::len))?;
                }
                if !url.is_empty() {
                    self.b.push_uri(ExtractedUri::image(url.as_str(), image.alt));
                }
                if let Some(link) = image.link {
                    self.b.push_uri(ExtractedUri {
                        kind: classify_uri(&link.0),
                        url: link.0,
                        label: (!alt.is_empty()).then_some(alt),
                        page: None,
                    });
                }
                continue;
            }
            let picture = Picture {
                offset: 0,
                alt,
                url,
                title: None,
                link: image.link,
            };
            // The line that names it is already written, so only outputs without markup add it. ~keep
            self.picture(&picture, image.alt, true)?;
        }
        let mut appended = None;
        for (table, written) in std::mem::take(&mut self.sources.tables) {
            if !written {
                let element = table.push(&mut self.b);
                appended.get_or_insert(element as usize);
            }
        }
        let mut document = self.b.build();
        if let Some(first) = appended {
            place_flattened_tables(&mut document, first, self.settings.keep_flattened_tables);
        }
        Ok(document)
    }
}

/// `inline.text` with a mark where each of its pictures stands.
fn marked_text(inline: &Inline) -> String {
    let mut marked = String::with_capacity(inline.text.len());
    let mut consumed = 0;
    for image in &inline.images {
        let at = image.offset.clamp(consumed, inline.text.len());
        marked.push_str(&inline.text[consumed..at]);
        marked.push(INLINE_IMAGE_MARK);
        consumed = at;
    }
    marked.push_str(&inline.text[consumed..]);
    marked
}

/// `marked` with the alternative text of each picture in place of its mark.
fn with_alternative_text(marked: &str, images: &[Picture]) -> String {
    let mut images = images.iter();
    let mut plain = String::with_capacity(marked.len());
    for (position, piece) in marked.split(INLINE_IMAGE_MARK).enumerate() {
        if position > 0
            && let Some(image) = images.next()
        {
            plain.push_str(&image.alt);
        }
        plain.push_str(piece);
    }
    plain.trim().to_string()
}

/// The characters of a table's cells, without blanks.
pub(super) fn table_key<'a>(cells: impl Iterator<Item = &'a str>) -> String {
    cells.flat_map(str::chars).filter(|c| !c.is_whitespace()).collect()
}

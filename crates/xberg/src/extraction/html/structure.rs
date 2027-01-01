//! HTML to `DocumentStructure` builder.
//!
//! Walks raw HTML and produces a hierarchical `DocumentStructure` using the
//! `DocumentStructureBuilder`. This is intentionally a lightweight, non-allocating
//! tag-level parser that handles the common structural elements without pulling
//! in a full DOM library.

use ahash::AHashMap;

use super::{decode_attribute, is_void_element, named_entity_char};
use crate::cancellation::CancellationToken;
use crate::security::SecurityLimits;
use crate::types::TableCellAnnotation;
use crate::types::builder::{self, DocumentStructureBuilder};
use crate::types::document_structure::{AnnotationKind, DocumentStructure, NodeIndex, TextAnnotation};
use crate::types::internal::INLINE_IMAGE_MARK;

/// Nesting depth, `data-as` and pictures that stand in a line.
mod lines;
/// What `ConversionOptions` change in the walk.
#[cfg_attr(not(feature = "office"), allow(dead_code))]
mod selection;
/// `<tag>` open/close dispatch, split out to keep this file under the line-count limit.
mod tag_handlers;

use selection::ContentSelection;

/// The `RawBlock` format that stands for a thematic break, which `DocumentStructure` has no node
/// for. Only [`build_document_structure_for_tree`] writes it.
#[cfg(feature = "office")]
pub(crate) const THEMATIC_BREAK_FORMAT: &str = "xberg.thematic-break";

#[cfg(not(feature = "office"))]
use lines::InlineLine;
#[cfg(feature = "office")]
pub(crate) use lines::{InlineLine, resolve_address};

/// What an element tree asks of the walk beyond the default.
#[cfg(feature = "office")]
pub(crate) struct TreeOptions<'a> {
    /// Leave out the elements that a conversion under these options would not write.
    pub selection: Option<&'a html_to_markdown_rs::ConversionOptions>,
    /// Keep what Markdown and Djot write: rules, task checkboxes, heading formatting and picture
    /// titles.
    pub markup: bool,
    /// Write equations in the text they stand in, as `$...$`.
    pub inline_math: bool,
}

/// The walk of a page for an element tree.
#[cfg(feature = "office")]
pub(crate) struct TreeWalk {
    pub structure: DocumentStructure,
    pub cell_marks: CellMarks,
    /// The LaTeX of each equation written into text, in document order.
    pub inline_formulas: Vec<String>,
    /// Whether `selection` left anything out.
    pub excluded: bool,
    /// The depth limit, when the page nests past it and only the text below it was kept.
    pub depth_limit: Option<usize>,
    /// The address that pictures are resolved against.
    pub base_url: Option<url::Url>,
    /// The paragraphs and list items that hold pictures in their line.
    pub inline_lines: Vec<InlineLine>,
    /// The walk ended inside a table that was never closed: its rows and the text after them
    /// were dropped. The offset in the source from which that text starts, past the caption
    /// (already written as nodes, with its pictures), so a caller with a plain-text fallback
    /// can recover the tail without repeating anything the structure holds.
    pub open_table_resume: Option<usize>,
    /// The source range of each caption of that table that stands after a row: the rows are
    /// not nodes, so the tail is read from before them and must leave out the caption a node
    /// already holds.
    pub open_table_skips: Vec<std::ops::Range<usize>>,
    /// The source range of each `<math>` element that was written as a formula node, in
    /// document order. A plain-text recovery of the tail skips these, since a node holds them;
    /// an equation written into text (a cell) is not here and is still recovered.
    pub formula_spans: Vec<std::ops::Range<usize>>,
}

/// The structure and cell formatting of `html`, walked under `options`.
#[cfg(feature = "office")]
pub(crate) fn build_document_structure_for_tree(
    html: &str,
    limits: &SecurityLimits,
    cancel: Option<&CancellationToken>,
    options: &TreeOptions<'_>,
) -> TreeWalk {
    let mut builder = DocumentStructureBuilder::new().source_format("html");
    let mut walker = HtmlWalker::new(html, &mut builder);
    walker.limits = limits.clone();
    walker.cancel = cancel.cloned();
    walker.selection = options.selection.map(ContentSelection::new);
    walker.markup = options.markup;
    walker.inline_math = options.inline_math;
    walker.inline_images = true;
    walker.base_url = walker
        .selection
        .as_ref()
        .and_then(|selection| selection.base_url().cloned());
    walker.walk();
    let cell_marks = std::mem::take(&mut walker.cell_marks);
    let inline_formulas = std::mem::take(&mut walker.inline_formulas);
    let excluded = walker.excluded;
    let depth_limit = walker.depth_limit;
    let base_url = walker.base_url.take();
    let inline_lines = std::mem::take(&mut walker.inline_lines);
    let open_table_resume = walker.open_table_resume;
    let open_table_skips = std::mem::take(&mut walker.open_table_skips);
    let formula_spans = std::mem::take(&mut walker.formula_spans);
    TreeWalk {
        structure: builder.build(),
        cell_marks,
        inline_formulas,
        excluded,
        depth_limit,
        base_url,
        inline_lines,
        open_table_resume,
        open_table_skips,
        formula_spans,
    }
}

/// The inline formatting of table cells, which a `GridCell` cannot hold: for each table node
/// that has any, one list per cell in the order of the grid's cells.
pub(crate) type CellMarks = AHashMap<u32, Vec<Vec<TextAnnotation>>>;

/// The records of one table's [`CellMarks`], with `positions` naming where each cell of the grid
/// was placed, in the order of the grid's cells.
pub(crate) fn cell_annotation_records(
    marks: &[Vec<TextAnnotation>],
    positions: &[(u32, u32)],
) -> Vec<TableCellAnnotation> {
    positions
        .iter()
        .zip(marks)
        .flat_map(|(&(row, col), annotations)| {
            annotations.iter().map(move |annotation| TableCellAnnotation {
                row,
                col,
                annotation: annotation.clone(),
            })
        })
        .collect()
}

/// Build a `DocumentStructure` from raw HTML under the default table cell limit.
#[cfg(test)]
pub(crate) fn build_document_structure(html: &str) -> DocumentStructure {
    build_document_structure_within(html, &SecurityLimits::default(), None)
}

/// [`build_document_structure_with_cells`] without the cell formatting.
#[cfg(test)]
pub(crate) fn build_document_structure_within(
    html: &str,
    limits: &SecurityLimits,
    cancel: Option<&CancellationToken>,
) -> DocumentStructure {
    build_document_structure_with_cells(html, limits, cancel).0
}

/// Build a `DocumentStructure` and the formatting of its table cells from raw HTML. A table whose
/// spans imply more than `limits.max_table_cells` cells keeps its text and drops the spans.
/// Equations are converted under `limits` and are left out once `cancel` is cancelled.
#[cfg(any(feature = "email", test))]
pub(crate) fn build_document_structure_with_cells(
    html: &str,
    limits: &SecurityLimits,
    cancel: Option<&CancellationToken>,
) -> (DocumentStructure, CellMarks) {
    let mut builder = DocumentStructureBuilder::new().source_format("html");
    let mut walker = HtmlWalker::new(html, &mut builder);
    walker.limits = limits.clone();
    walker.cancel = cancel.cloned();
    walker.walk();
    let cell_marks = std::mem::take(&mut walker.cell_marks);
    (builder.build(), cell_marks)
}

/// Tracks the kind of inline formatting active at a given byte offset.
#[derive(Debug, Clone)]
struct InlineSpan {
    kind: InlineKind,
    /// Byte offset in the accumulated text buffer where this span starts.
    text_start: u32,
}

#[derive(Debug, Clone)]
enum InlineKind {
    Bold,
    Italic,
    Code,
    Underline,
    Strikethrough,
    Link { href: String, title: Option<String> },
    Subscript,
    Superscript,
    Highlight,
}

/// The annotation an inline span makes once it ends at `end`.
fn inline_annotation(span: &InlineSpan, end: u32) -> TextAnnotation {
    use crate::types::document_structure::AnnotationKind;
    let start = span.text_start;
    match &span.kind {
        InlineKind::Bold => builder::bold(start, end),
        InlineKind::Italic => builder::italic(start, end),
        InlineKind::Code => builder::code(start, end),
        InlineKind::Underline => builder::underline(start, end),
        InlineKind::Strikethrough => builder::strikethrough(start, end),
        InlineKind::Subscript => TextAnnotation {
            start,
            end,
            kind: AnnotationKind::Subscript,
        },
        InlineKind::Superscript => TextAnnotation {
            start,
            end,
            kind: AnnotationKind::Superscript,
        },
        InlineKind::Highlight => TextAnnotation {
            start,
            end,
            kind: AnnotationKind::Highlight,
        },
        InlineKind::Link { href, title } => builder::link(start, end, href, title.as_deref()),
    }
}

/// Represents a `<pre><code>` block being accumulated.
#[derive(Debug)]
struct PreBlock {
    language: Option<String>,
    text: String,
}

/// Metadata about a single cell being accumulated.
#[derive(Debug)]
struct CellMeta {
    text: String,
    /// Byte ranges into `text`.
    annotations: Vec<TextAnnotation>,
    col_span: u32,
    row_span: u32,
    is_header: bool,
}

/// Represents a `<table>` being accumulated.
#[derive(Debug)]
struct TableAccumulator {
    rows: Vec<Vec<CellMeta>>,
    current_row: Vec<CellMeta>,
    current_cell: String,
    /// The open cell's inline spans, apart from the walker's so that none crosses a cell.
    inline_stack: Vec<InlineSpan>,
    annotations: Vec<TextAnnotation>,
    current_col_span: u32,
    current_row_span: u32,
    current_is_header: bool,
    in_row: bool,
    in_cell: bool,
    /// Whether the open cell is the table's `<caption>`.
    in_caption: bool,
    in_thead: bool,
}

impl TableAccumulator {
    fn new() -> Self {
        Self {
            rows: Vec::new(),
            current_row: Vec::new(),
            current_cell: String::new(),
            inline_stack: Vec::new(),
            annotations: Vec::new(),
            current_col_span: 1,
            current_row_span: 1,
            current_is_header: false,
            in_row: false,
            in_cell: false,
            in_caption: false,
            in_thead: false,
        }
    }

    fn open_row(&mut self) {
        self.current_row = Vec::new();
        self.in_row = true;
    }

    fn close_row(&mut self) {
        if self.in_row {
            self.rows.push(std::mem::take(&mut self.current_row));
            self.in_row = false;
        }
    }

    fn open_cell(&mut self, col_span: u32, row_span: u32, is_header: bool) {
        self.current_cell = String::new();
        self.inline_stack.clear();
        self.annotations.clear();
        self.current_col_span = col_span;
        self.current_row_span = row_span;
        self.current_is_header = is_header;
        self.in_cell = true;
    }

    fn close_cell(&mut self) {
        if self.in_cell {
            let (text, annotations) = self.take_cell_text();
            self.current_row.push(CellMeta {
                text,
                annotations,
                col_span: self.current_col_span,
                row_span: self.current_row_span,
                is_header: self.current_is_header,
            });
            self.in_cell = false;
            self.current_col_span = 1;
            self.current_row_span = 1;
            self.current_is_header = false;
        }
    }

    /// The text of the open cell and its annotations.
    fn take_cell_text(&mut self) -> (String, Vec<TextAnnotation>) {
        let mut annotations = std::mem::take(&mut self.annotations);
        let text = normalize_annotated_whitespace(&self.current_cell, &mut annotations)
            .replace('\x02', " ")
            .replace('\x03', "\t");
        // A renderer refuses the whole table's records over one empty range.
        annotations.retain(|annotation| annotation.start < annotation.end);
        self.current_cell.clear();
        self.inline_stack.clear();
        (text, annotations)
    }

    /// Whether a cell has been closed: the rows are written only when the table closes.
    fn has_cells(&self) -> bool {
        !self.rows.is_empty() || !self.current_row.is_empty()
    }

    /// Read the text that follows as the table's caption, unless a cell is open.
    fn open_caption(&mut self) {
        if !self.in_cell {
            self.open_cell(1, 1, false);
            self.in_caption = true;
        }
    }

    /// The text of the open caption and its annotations, if one is open. `close` ends the
    /// caption; without it the caption goes on after the text taken (a picture in its line).
    fn take_caption(&mut self, close: bool) -> Option<(String, Vec<TextAnnotation>)> {
        if !self.in_caption {
            return None;
        }
        if close {
            self.in_caption = false;
            self.in_cell = false;
            return Some(self.take_cell_text());
        }
        // A span still open when a picture splits the caption (`<a>Stock <img> in May</a>`)
        // annotates the text before it, and goes on over the text after it.
        let open = std::mem::take(&mut self.inline_stack);
        let end = self.current_cell.len() as u32;
        for span in open.iter().filter(|span| end > span.text_start) {
            self.annotations.push(inline_annotation(span, end));
        }
        let taken = self.take_cell_text();
        self.inline_stack = open
            .into_iter()
            .map(|span| InlineSpan { text_start: 0, ..span })
            .collect();
        Some(taken)
    }

    fn push_text(&mut self, text: &str) {
        if self.in_cell {
            self.current_cell.push_str(text);
        }
    }
}

/// List context pushed onto the list stack.
#[derive(Debug)]
struct ListContext {
    node_idx: NodeIndex,
    /// Whether an `<li>` at this nesting level is currently open.
    ///
    /// Distinct from `HtmlWalker::in_list_item`, which only says whether text is
    /// being buffered right now: descending into a sublist flushes and clears that
    /// flag while the enclosing item is still open. This one survives the descent,
    /// so closing the sublist can resume buffering into the enclosing item.
    item_open: bool,
    /// The `ListItem` node most recently emitted at this level, if the currently open
    /// `<li>` has already produced one.
    ///
    /// Reset when an `<li>` opens, so it never names a previous sibling's item. A sublist
    /// opening while `item_open` is set is parented under this node (task #728).
    last_item_idx: Option<NodeIndex>,
    /// A table closed inside the open `<li>` after the item was written. Text that resumes
    /// after it continues that item, so it is written as a paragraph and not as a second item
    /// with its own marker. Kept per level: a table in a sublist leaves the outer item alone.
    continued: bool,
}

/// Definition list context.
#[derive(Debug)]
struct DefListContext {
    list_idx: NodeIndex,
    current_term: Option<String>,
}

/// Figure context accumulating image + caption.
#[derive(Debug)]
struct FigureContext {
    img_alt: Option<String>,
    img_title: Option<String>,
    img_src: Option<String>,
    img_width: Option<String>,
    img_height: Option<String>,
    caption: Option<String>,
    in_caption: bool,
}

/// Main walker state.
struct HtmlWalker<'a, 'b> {
    src: &'a str,
    pos: usize,
    builder: &'b mut DocumentStructureBuilder,

    text_buf: String,
    inline_stack: Vec<InlineSpan>,
    annotations: Vec<TextAnnotation>,

    in_pre: bool,
    pre_block: Option<PreBlock>,
    table: Option<TableAccumulator>,
    cell_marks: CellMarks,
    /// Number of `<table>` elements open inside the accumulated table. A nested
    /// table is flattened into the enclosing cell instead of replacing the
    /// enclosing table.
    nested_table_depth: usize,
    list_stack: Vec<ListContext>,
    in_list_item: bool,
    list_item_text: String,
    /// The list stack that each open `<blockquote>` set aside, innermost last. A list inside a
    /// quote is the quote's own, not a sublist of the list around it.
    suspended_lists: Vec<Vec<ListContext>>,
    def_list: Option<DefListContext>,
    in_dt: bool,
    in_dd: bool,
    dt_text: String,
    dd_text: String,
    figure: Option<FigureContext>,
    in_head: bool,
    meta_entries: Vec<(String, String)>,
    /// One entry per tag name: how far its closing tag is known not to occur after the walker's
    /// position, up to the end of the document, or of the head for its `<title>`. The walker only
    /// moves forward, so a search up to that end or a nearer one is not made again.
    missing_close_tags: Vec<(String, usize)>,
    /// Where the current head ends: at its `</head>`, or at the `<body>` that ends it without one.
    head_end: Option<usize>,

    pending_classes: Option<String>,
    selection: Option<ContentSelection>,
    #[cfg_attr(not(feature = "office"), allow(dead_code))]
    excluded: bool,
    markup: bool,
    inline_math: bool,
    #[cfg_attr(not(feature = "office"), allow(dead_code))]
    inline_formulas: Vec<String>,
    /// Whether `<body>` is open, and how many `<article>`, `<section>` and `<main>` are: a
    /// `<header>` in the body and outside all three is the page's own.
    in_body: bool,
    sectioning_depth: usize,
    /// The checkbox of the open list item.
    task: Option<bool>,
    limits: SecurityLimits,
    /// Read by the equation conversion only.
    #[cfg_attr(not(feature = "office"), allow(dead_code))]
    cancel: Option<CancellationToken>,

    /// Each open element whose content is walked: its name as written and as handled.
    open_elements: Vec<(String, String)>,
    #[cfg_attr(not(feature = "office"), allow(dead_code))]
    depth_limit: Option<usize>,
    base_url: Option<url::Url>,
    /// Whether a `<base href>` has been read; only the first one counts.
    base_read: bool,
    /// Whether a picture keeps its place in the line it stands in.
    inline_images: bool,
    paragraph_images: Vec<lines::PendingImage>,
    item_images: Vec<lines::PendingImage>,
    /// Pictures of the open heading, written after it.
    heading_images: Vec<lines::PendingImage>,
    in_heading: bool,
    #[cfg_attr(not(feature = "office"), allow(dead_code))]
    inline_lines: Vec<InlineLine>,
    /// Set once a `<math>` start tag has no end outside its quoted values, so that the rest of the
    /// page is not searched again.
    unbalanced_quote: bool,
    /// The bytes read so far to find where hidden elements end.
    hidden_searched: usize,
    /// Where the text of the open outer table starts that no node holds yet: after its opening
    /// tag, moved past its caption once that is written.
    table_resume: usize,
    /// See [`TreeWalk::open_table_resume`].
    #[cfg_attr(not(feature = "office"), allow(dead_code))]
    open_table_resume: Option<usize>,
    /// See [`TreeWalk::open_table_skips`]; the captions of the open table so far.
    #[cfg_attr(not(feature = "office"), allow(dead_code))]
    open_table_skips: Vec<std::ops::Range<usize>>,
    /// Where the open caption's start tag begins.
    caption_start: usize,
    /// See [`TreeWalk::formula_spans`].
    #[cfg_attr(not(feature = "office"), allow(dead_code))]
    formula_spans: Vec<std::ops::Range<usize>>,
}

impl<'a, 'b> HtmlWalker<'a, 'b> {
    fn new(src: &'a str, builder: &'b mut DocumentStructureBuilder) -> Self {
        Self {
            src,
            pos: 0,
            builder,
            text_buf: String::new(),
            inline_stack: Vec::new(),
            annotations: Vec::new(),
            in_pre: false,
            pre_block: None,
            table: None,
            cell_marks: CellMarks::default(),
            nested_table_depth: 0,
            list_stack: Vec::new(),
            in_list_item: false,
            list_item_text: String::new(),
            suspended_lists: Vec::new(),
            def_list: None,
            in_dt: false,
            in_dd: false,
            dt_text: String::new(),
            dd_text: String::new(),
            figure: None,
            in_head: false,
            meta_entries: Vec::new(),
            missing_close_tags: Vec::new(),
            head_end: None,
            pending_classes: None,
            selection: None,
            excluded: false,
            markup: false,
            inline_math: false,
            inline_formulas: Vec::new(),
            in_body: false,
            sectioning_depth: 0,
            task: None,
            limits: SecurityLimits::default(),
            cancel: None,
            open_elements: Vec::new(),
            depth_limit: None,
            base_url: None,
            base_read: false,
            inline_images: false,
            paragraph_images: Vec::new(),
            item_images: Vec::new(),
            heading_images: Vec::new(),
            in_heading: false,
            inline_lines: Vec::new(),
            unbalanced_quote: false,
            hidden_searched: 0,
            table_resume: 0,
            open_table_resume: None,
            open_table_skips: Vec::new(),
            caption_start: 0,
            formula_spans: Vec::new(),
        }
    }

    fn walk(&mut self) {
        while self.pos < self.src.len() {
            if self.src[self.pos..].starts_with("<!--") {
                if let Some(end) = self.src[self.pos..].find("-->") {
                    self.pos += end + 3;
                } else {
                    self.pos = self.src.len();
                }
                continue;
            }

            if self.src.as_bytes()[self.pos] == b'<' {
                self.handle_tag();
            } else {
                self.handle_text();
            }
        }
        // A caption left open by a truncated page lives in the table accumulator, not in the
        // paragraph buffer; the walk only ends at the end of the source, so nothing halts it early.
        self.write_caption();
        self.flush_paragraph();
        self.flush_heading_images();
        // The table's rows are written when it closes, so an open one lost them and the text
        // after them.
        self.open_table_resume = self.table.is_some().then_some(self.table_resume);
        if self.table.is_none() {
            self.open_table_skips.clear();
        }
    }

    fn handle_text(&mut self) {
        let start = self.pos;
        while self.pos < self.src.len() && self.src.as_bytes()[self.pos] != b'<' {
            self.pos += 1;
        }
        let raw = &self.src[start..self.pos];
        let mut decoded = decode_entities(raw);
        // The page's own text cannot stand for a picture. ~keep
        if self.inline_images && decoded.contains(INLINE_IMAGE_MARK) {
            decoded = decoded.replace(INLINE_IMAGE_MARK, "");
        }
        self.push_decoded(&decoded);
    }

    /// Add `decoded` to whichever text is being read.
    fn push_decoded(&mut self, decoded: &str) {
        if let Some(ref mut table) = self.table {
            // A cell's whitespace is collapsed when it closes. These stand-ins keep the lines and
            // indentation of code, each one byte so that annotation offsets hold.
            if self.in_pre {
                table.push_text(&decoded.replace('\n', "\x01").replace(' ', "\x02").replace('\t', "\x03"));
            } else {
                table.push_text(decoded);
            }
            return;
        }

        if let Some(ref mut pre) = self.pre_block {
            pre.text.push_str(decoded);
            return;
        }

        if self.in_list_item {
            self.list_item_text.push_str(decoded);
            return;
        }

        if self.in_dt {
            self.dt_text.push_str(decoded);
            return;
        }

        if self.in_dd {
            self.dd_text.push_str(decoded);
            return;
        }

        if let Some(ref mut fig) = self.figure
            && fig.in_caption
        {
            let cap = fig.caption.get_or_insert_with(String::new);
            cap.push_str(decoded);
            return;
        }

        self.text_buf.push_str(decoded);
    }

    fn handle_tag(&mut self) {
        let tag_start = self.pos;
        let Some(end) = self.find_tag_end() else {
            self.pos = self.src.len();
            return;
        };
        let tag_content = &self.src[self.pos + 1..self.pos + end];
        self.pos += end + 1;

        if tag_content.starts_with('!') || tag_content.starts_with('?') {
            return;
        }

        let is_closing = tag_content.starts_with('/');
        let content = if is_closing { &tag_content[1..] } else { tag_content };

        let content = content.trim_end_matches('/').trim();

        let (tag_name, attrs_str) = split_tag_name(content);
        let written = tag_name.to_ascii_lowercase();
        let tag_lower = self.effective_name(&written, attrs_str, is_closing);

        let is_self_closing = tag_content.ends_with('/');
        if !is_closing && self.leaves_out(&tag_lower, &written, attrs_str, is_self_closing) {
            return;
        }
        if !is_closing && self.flattens(&tag_lower, &written, is_self_closing) {
            return;
        }
        match tag_lower.as_str() {
            "body" => self.in_body = !is_closing,
            "article" | "section" | "main" if is_closing => {
                self.sectioning_depth = self.sectioning_depth.saturating_sub(1);
            }
            "article" | "section" | "main" if !is_self_closing => self.sectioning_depth += 1,
            "base" if !is_closing => self.read_base(attrs_str),
            _ => {}
        }
        if !is_closing && self.preserve(&tag_lower, &written, is_self_closing, tag_start) {
            return;
        }
        let content_start = self.pos;
        self.dispatch(&tag_lower, attrs_str, is_closing, is_self_closing, tag_start);
        // A handler that read past the end tag leaves no element open. ~keep
        if !is_closing && !is_self_closing && self.pos == content_start {
            self.open_element(written, tag_lower);
        }
    }

    fn dispatch(&mut self, tag: &str, attrs: &str, is_closing: bool, is_self_closing: bool, tag_start: usize) {
        // The tags that only end a paragraph still do when they are stripped. ~keep
        if self.selection.as_ref().is_some_and(|selection| selection.strips(tag))
            && !matches!(
                tag,
                "div" | "section" | "article" | "main" | "aside" | "header" | "footer" | "nav" | "details" | "summary"
            )
        {
            return;
        }

        if is_closing {
            self.handle_close_tag(tag, tag_start);
        } else {
            self.handle_open_tag(tag, attrs, is_self_closing, tag_start);
        }
    }

    /// Skip the element whose start tag was just read when the selection leaves it out. `written`
    /// is its name in the source, which its end tag repeats.
    fn leaves_out(&mut self, tag: &str, written: &str, attrs: &str, is_self_closing: bool) -> bool {
        let page_header = self.in_body && self.sectioning_depth == 0;
        let Some(selection) = self.selection.as_ref() else {
            return false;
        };
        let has_content = !is_self_closing && !is_void_element(written);
        let rest = &self.src[self.pos..];
        let dropped =
            selection.drops(tag, attrs, page_header) || (self.in_head && matches!(tag, "template" | "noscript"));
        // A hidden element that never ends loses its start tag only, as in the conversion. Each
        // such element is searched to the end of the page, so the searches are bounded. ~keep
        let search_limit = self.src.len().saturating_mul(HIDDEN_SEARCH_PASSES);
        let searched = &mut self.hidden_searched;
        let mut found = None;
        let mut hidden_end = || {
            *found.get_or_insert_with(|| {
                if !has_content || *searched > search_limit {
                    return 0;
                }
                let end = closing_end(rest, written);
                *searched = searched.saturating_add(end.unwrap_or(rest.len()));
                end.unwrap_or(0)
            })
        };
        if !dropped && !selection.hides(tag, attrs, || &rest[..hidden_end()]) {
            return false;
        }
        let skipped = if dropped && has_content {
            element_end(rest, written)
        } else {
            hidden_end()
        };
        self.excluded = true;
        self.pos += skipped;
        true
    }

    /// Keep a preserved element as the HTML it is: in the text of a code block or code span, as raw
    /// inline HTML in a list item or table cell, or as a block of its own.
    fn preserve(&mut self, tag: &str, written: &str, is_self_closing: bool, tag_start: usize) -> bool {
        if !self.markup
            || !self
                .selection
                .as_ref()
                .is_some_and(|selection| selection.preserves(tag))
        {
            return false;
        }
        let code_block = self.pre_block.is_some() && self.table.is_none();
        let code_span = self
            .inline_target()
            .0
            .iter()
            .any(|span| matches!(span.kind, InlineKind::Code));
        // The `<code>` of a `<pre>` delimits the block and is not part of its text. ~keep
        if code_block && tag == "code" {
            return false;
        }
        let inline = !code_block && !code_span && self.table.as_ref().map_or(self.in_list_item, |table| table.in_cell);
        if !code_block && !code_span && !inline {
            if self.table.is_some() {
                return false;
            }
            self.flush_paragraph();
        }
        if !is_self_closing && !is_void_element(written) {
            self.pos += element_end(&self.src[self.pos..], written);
        }
        let src: &'a str = self.src;
        let html = &src[tag_start..self.pos];
        if code_block {
            if let Some(pre) = self.pre_block.as_mut() {
                pre.text.push_str(html);
            }
        } else if code_span {
            self.push_decoded(html);
        } else if inline {
            let start = self.inline_target().2;
            self.push_decoded(html);
            let (_, annotations, end) = self.inline_target();
            if end > start {
                annotations.push(TextAnnotation {
                    start,
                    end,
                    kind: crate::types::internal::raw_inline_annotation(),
                });
            }
        } else {
            self.builder.push_raw_block("html", html, None);
        }
        true
    }

    /// Build a `TableGrid` from accumulated rows with colspan/rowspan support.
    fn emit_table_with_spans(&mut self, rows: &[Vec<CellMeta>]) -> NodeIndex {
        use crate::types::document_structure::{GridCell, TableGrid};

        let num_rows = rows.len() as u32;

        let has_spans = rows.iter().any(|r| r.iter().any(|c| c.col_span > 1 || c.row_span > 1));

        if !has_spans {
            return self.emit_table_without_spans(rows);
        }

        let max_cols = self.limits.max_table_cells / rows.len().max(1);
        let mut grid_cells = Vec::new();
        let cols = crate::extraction::grid_flatten::resolve_span_grid_within(
            rows,
            |c| c.col_span,
            |c| c.row_span,
            max_cols,
            |row_idx, col, cell| {
                grid_cells.push(GridCell {
                    content: cell.text.clone(),
                    row: row_idx,
                    col,
                    row_span: cell.row_span,
                    col_span: cell.col_span,
                    is_header: cell.is_header,
                    bbox: None,
                    heading_level: None,
                    style_name: None,
                });
            },
        );

        // A grid wider than the cell limit keeps every cell's text and drops the spans. ~keep
        if cols as usize > max_cols {
            return self.emit_table_without_spans(rows);
        }

        let grid = TableGrid {
            rows: num_rows,
            cols,
            cells: grid_cells,
        };
        self.builder.push_table(grid, None, None)
    }

    /// Push the cells of `rows` as they are written, one per column.
    fn emit_table_without_spans(&mut self, rows: &[Vec<CellMeta>]) -> NodeIndex {
        let simple: Vec<Vec<String>> = rows
            .iter()
            .map(|r| r.iter().map(|c| c.text.clone()).collect())
            .collect();
        let has_header = rows.first().is_some_and(|row| row.iter().any(|cell| cell.is_header));
        self.builder.push_table_from_cells(&simple, None, has_header)
    }

    /// The inline spans, the finished annotations and the current offset of whichever text is
    /// being written: a table cell, a list item or a paragraph.
    fn inline_target(&mut self) -> (&mut Vec<InlineSpan>, &mut Vec<TextAnnotation>, u32) {
        if let Some(table) = self.table.as_mut() {
            let end = table.current_cell.len() as u32;
            return (&mut table.inline_stack, &mut table.annotations, end);
        }
        let end = if self.in_list_item {
            self.list_item_text.len()
        } else {
            self.text_buf.len()
        };
        (&mut self.inline_stack, &mut self.annotations, end as u32)
    }

    /// Keep the words of adjacent blocks in one table cell apart.
    fn separate_cell_blocks(&mut self, tag: &str) {
        if let Some(table) = self.table.as_mut()
            && matches!(
                tag,
                "p" | "div"
                    | "section"
                    | "blockquote"
                    | "pre"
                    | "ul"
                    | "ol"
                    | "li"
                    | "dt"
                    | "dd"
                    | "h1"
                    | "h2"
                    | "h3"
                    | "h4"
                    | "h5"
                    | "h6"
                    | "article"
                    | "main"
                    | "aside"
                    | "header"
                    | "footer"
                    | "nav"
                    | "details"
                    | "summary"
                    | "figure"
                    | "figcaption"
                    | "hr"
            )
        {
            table.push_text(" ");
        }
    }

    fn push_inline(&mut self, kind: InlineKind) {
        let (stack, _, offset) = self.inline_target();
        stack.push(InlineSpan {
            kind,
            text_start: offset,
        });
    }

    fn pop_inline(&mut self, expected: InlineKind) {
        let (stack, annotations, end) = self.inline_target();
        let idx = stack
            .iter()
            .rposition(|s| std::mem::discriminant(&s.kind) == std::mem::discriminant(&expected));
        if let Some(i) = idx {
            let span = stack.remove(i);
            if end > span.text_start {
                let annotation = inline_annotation(&span, end);
                annotations.push(annotation);
            }
        }
    }

    fn pop_inline_link(&mut self) {
        let (stack, annotations, end) = self.inline_target();
        let idx = stack.iter().rposition(|s| matches!(s.kind, InlineKind::Link { .. }));
        if let Some(i) = idx {
            let span = stack.remove(i);
            if end > span.text_start
                && let InlineKind::Link { href, title } = span.kind
            {
                let annotation = builder::link(span.text_start, end, &href, title.as_deref());
                annotations.push(annotation);
            }
        }
    }

    fn flush_paragraph(&mut self) {
        let mut annotations = std::mem::take(&mut self.annotations);
        let text = normalize_annotated_whitespace(&self.text_buf, &mut annotations);
        let images = std::mem::take(&mut self.paragraph_images);
        let line = lines::Line::read(text, annotations, images);
        let mut paragraph = None;
        if !line.text.is_empty() {
            let idx = self.builder.push_paragraph(&line.text, line.annotations, None, None);
            if let Some(classes) = self.pending_classes.take() {
                let mut attrs = AHashMap::new();
                attrs.insert("class".to_string(), classes);
                self.builder.set_attributes(idx, attrs);
            }
            paragraph = Some(idx);
        }
        self.push_line_images(paragraph, line.marked, line.images);
        self.text_buf.clear();
        self.inline_stack.clear();
    }

    /// The node of the innermost open list that a sublist or quote written here belongs to, or
    /// `None` outside a list.
    fn list_parent(&self) -> Option<NodeIndex> {
        self.list_stack.last().map(|ctx| {
            if ctx.item_open {
                ctx.last_item_idx.unwrap_or(ctx.node_idx)
            } else {
                ctx.node_idx
            }
        })
    }

    /// Create the `List` node for a `<ul>`/`<ol>` start tag, parented at the level the
    /// markup actually nests it at.
    ///
    /// A sublist is a child of the `<li>` it is written inside, so that a consumer walking
    /// the tree renders it before the item's trailing text rather than after the whole
    /// outer list. Going through `push_list` instead parents under the section/container
    /// stack, which makes every sublist a root-level sibling (task #728).
    ///
    /// Two shapes have no item node to hang the sublist on: `<li><ul>…` (the item has no
    /// text of its own, so no `ListItem` was emitted) and a `<ul>` sitting directly inside
    /// another `<ul>` with no `<li>` open. Both fall back to the enclosing `List` node,
    /// which keeps the sublist inside the list subtree without minting an empty item.
    fn push_list_node(&mut self, ordered: bool) -> NodeIndex {
        match self.list_parent() {
            Some(parent_idx) => self.builder.push_nested_list(parent_idx, ordered, None),
            None => self.builder.push_list(ordered, None),
        }
    }

    /// The `ListItem` node of the innermost open `<li>`, once it has been written.
    fn open_item_node(&self) -> Option<NodeIndex> {
        self.list_stack
            .last()
            .filter(|ctx| ctx.item_open)
            .and_then(|ctx| ctx.last_item_idx)
    }

    /// Move a block written inside an open `<li>` under that item, so a consumer that walks
    /// the tree reads it before the next item and not after the whole list.
    pub(super) fn keep_in_open_item(&mut self, block: NodeIndex) {
        if let Some(item) = self.open_item_node() {
            self.builder.reparent(block, item);
        }
    }

    /// [`Self::keep_in_open_item`] for several blocks, in one pass over the children they leave.
    pub(super) fn keep_all_in_open_item(&mut self, blocks: &[NodeIndex]) {
        if let Some(item) = self.open_item_node() {
            self.builder.reparent_all(blocks, item);
        }
    }

    /// Write a `ListItem` under `list_idx` and make it the item the open `<li>` has produced.
    ///
    /// The checkbox state belongs to the item that is written, so a flush that wrote none (a
    /// table opening right after the checkbox) leaves it for the item written next.
    fn write_list_item(&mut self, list_idx: NodeIndex, text: &str, annotations: Vec<TextAnnotation>) -> NodeIndex {
        let item_idx = self.builder.push_list_item(list_idx, text, annotations, None);
        if let Some(checked) = self.task.take() {
            self.set_task_state(item_idx, checked);
        }
        if let Some(ctx) = self.list_stack.last_mut() {
            ctx.last_item_idx = Some(item_idx);
        }
        item_idx
    }

    pub(super) fn set_task_state(&mut self, item: NodeIndex, checked: bool) {
        let state = if checked { "checked" } else { "unchecked" };
        let attributes = AHashMap::from_iter([(
            crate::types::internal::TASK_STATE_ATTRIBUTE.to_string(),
            state.to_string(),
        )]);
        self.builder.set_attributes(item, attributes);
    }

    /// Write the item whose first block is a table (`<li><table>…</table>after</li>`) with no
    /// text yet, so the table and the text after it stay inside it and the item keeps its
    /// marker and checkbox state.
    pub(super) fn write_leading_table_item(&mut self) {
        let Some(ctx) = self.list_stack.last() else {
            return;
        };
        if ctx.item_open && ctx.last_item_idx.is_none() {
            let list_idx = ctx.node_idx;
            self.write_list_item(list_idx, "", Vec::new());
        }
    }

    /// Emit the buffered `<li>` text as a `ListItem` and reset the inline state that
    /// belonged to it.
    ///
    /// The annotation buffer is taken (not just read) and the inline stack is cleared, for
    /// the same reason `flush_paragraph` does both: `pop_inline` measures spans against
    /// `list_item_text`, which this method empties. Anything still referring to it after
    /// the flush — a completed annotation left behind, or a span whose closing tag has not
    /// arrived yet — would resolve against whatever text is buffered next and annotate an
    /// unrelated node at meaningless offsets (task #727).
    fn flush_list_item(&mut self) {
        if !self.in_list_item {
            return;
        }
        self.in_list_item = false;
        let continued = self.list_stack.last().is_some_and(|ctx| ctx.continued);
        let mut annotations = std::mem::take(&mut self.annotations);
        let text = normalize_annotated_whitespace(&self.list_item_text, &mut annotations);
        let images = std::mem::take(&mut self.item_images);
        let line = lines::Line::read(text, annotations, images);
        // A picture alone after a table has no text to hold the link around it, so an empty
        // paragraph of the item stands for the line. ~keep
        let picture_only = continued && line.text.is_empty() && !line.images.is_empty();
        let mut element = None;
        if !continued
            && (!line.text.is_empty() || !line.images.is_empty())
            && let Some(list_idx) = self.list_stack.last().map(|ctx| ctx.node_idx)
        {
            let item_idx = self.write_list_item(list_idx, &line.text, line.annotations);
            element = Some(item_idx);
        } else if (self.inline_images || continued) && (!line.text.is_empty() || picture_only) {
            // An item outside a list, such as one `data-as` names, keeps its text. ~keep
            let paragraph = self.builder.push_paragraph(&line.text, line.annotations, None, None);
            self.keep_in_open_item(paragraph);
            element = Some(paragraph);
        }
        let pictures = self.push_line_images(element, line.marked, line.images);
        if continued {
            self.keep_all_in_open_item(&pictures);
        }
        self.list_item_text.clear();
        self.inline_stack.clear();
    }

    fn flush_definition_item(&mut self) {
        if self.in_dd {
            self.in_dd = false;
            if let Some(ref mut dl) = self.def_list {
                let definition = normalize_whitespace(&self.dd_text);
                if let Some(term) = dl.current_term.take() {
                    self.builder.push_definition_item(dl.list_idx, &term, &definition, None);
                }
            }
            self.dd_text.clear();
        }
        if self.in_dt {
            self.in_dt = false;
            if let Some(ref mut dl) = self.def_list {
                let term = normalize_whitespace(&self.dt_text);
                if !term.is_empty() {
                    dl.current_term = Some(term);
                }
            }
            self.dt_text.clear();
        }
    }
}

/// The offset in `html`, which follows a start tag of `tag`, just past the end tag that closes it,
/// or `html.len()` when none does.
fn element_end(html: &str, tag: &str) -> usize {
    closing_end(html, tag).unwrap_or(html.len())
}

/// How many times the length of a page may be read to find where its hidden elements end.
const HIDDEN_SEARCH_PASSES: usize = 8;

/// [`element_end`], or `None` when no end tag closes the element.
fn closing_end(html: &str, tag: &str) -> Option<usize> {
    let mut depth = 1usize;
    let mut from = 0;
    while let Some(offset) = html[from..].find('<') {
        let start = from + offset;
        if html[start..].starts_with("<!--") {
            let Some(end) = html[start..].find("-->") else {
                break;
            };
            from = start + end + 3;
            continue;
        }
        let Some(end) = html[start..].find('>') else {
            break;
        };
        let raw = &html[start + 1..start + end];
        from = start + end + 1;
        let closing = raw.starts_with('/');
        let content = raw.strip_prefix('/').unwrap_or(raw).trim_end_matches('/').trim();
        if !split_tag_name(content).0.eq_ignore_ascii_case(tag) {
            continue;
        }
        if closing {
            depth -= 1;
            if depth == 0 {
                return Some(from);
            }
        } else if !raw.ends_with('/') {
            depth += 1;
        }
    }
    None
}

/// Split a tag body into (name, rest-of-attributes).
/// Convert a raw `<math>...</math>` XHTML subtree to LaTeX via the shared
/// MathML converter (`crate::extraction::mathml`, gated by the `office`
/// feature). Returns `None` if the fragment fails to parse, converts to empty
/// output, or the security budget is exhausted on hostile input.
#[cfg(feature = "office")]
fn convert_math_subtree_to_latex(
    raw_xml: &str,
    limits: &SecurityLimits,
    cancel: Option<&CancellationToken>,
) -> Option<String> {
    let mut budget = crate::security::SecurityBudget::from_limits(limits).with_cancel(cancel);
    // XML knows none of the HTML entity names that XHTML equations use.
    let raw_xml = crate::extractors::epub::expand_named_entities(raw_xml);
    crate::extraction::mathml::convert_mathml_str_to_latex(&raw_xml, &mut budget)
        .ok()
        .filter(|latex| !latex.trim().is_empty())
}

/// The `mathml` converter lives behind the `office` feature; without it, `math`
/// elements are dropped rather than mangled into stray inline text.
#[cfg(not(feature = "office"))]
fn convert_math_subtree_to_latex(
    _raw_xml: &str,
    _limits: &SecurityLimits,
    _cancel: Option<&CancellationToken>,
) -> Option<String> {
    None
}

fn split_tag_name(content: &str) -> (&str, &str) {
    let content = content.trim();
    if let Some(space_pos) = content.find(|c: char| c.is_ascii_whitespace()) {
        (&content[..space_pos], &content[space_pos + 1..])
    } else {
        (content, "")
    }
}

/// Extract an attribute value from a raw attributes string.
///
/// Handles both `attr="value"` and `attr='value'` forms.
fn extract_attr<'a>(attrs: &'a str, name: &str) -> Option<&'a str> {
    let search = format!("{name}=");
    let mut search_from = 0;
    let idx = loop {
        let candidate = attrs[search_from..].find(&search)?;
        let abs = search_from + candidate;
        if abs == 0 || !attrs.as_bytes()[abs - 1].is_ascii_alphanumeric() {
            break abs;
        }
        search_from = abs + 1;
    };
    let after_eq = &attrs[idx + search.len()..];
    let after_eq = after_eq.trim_start();
    if after_eq.is_empty() {
        return None;
    }
    let quote = after_eq.as_bytes()[0];
    if quote == b'"' || quote == b'\'' {
        let rest = &after_eq[1..];
        let end = rest.find(quote as char)?;
        Some(&rest[..end])
    } else {
        let end = after_eq
            .find(|c: char| c.is_ascii_whitespace() || c == '>')
            .unwrap_or(after_eq.len());
        Some(&after_eq[..end])
    }
}

/// Extract a language identifier from a class attribute like `language-rust` or `lang-python`.
fn extract_language_from_class(class: &str) -> Option<&str> {
    for cls in class.split_ascii_whitespace() {
        if let Some(lang) = cls.strip_prefix("language-") {
            return Some(lang);
        }
        if let Some(lang) = cls.strip_prefix("lang-") {
            return Some(lang);
        }
    }
    None
}

/// Decode basic HTML entities.
fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '&' {
            out.push(c);
            continue;
        }
        if let Some(entity) = read_entity_name(&mut chars, &mut out) {
            push_decoded_entity(&entity, &mut out);
        }
    }
    out
}

/// Read one entity name/reference from just after an `&`, consuming characters from `chars` up
/// to and including the terminating `;`. If the name grows past 10 characters with no `;` found
/// (not a real entity), the literal `&<partial>` read so far is written straight to `out` and
/// `None` is returned, matching [`decode_entities`]'s original inline escape hatch.
fn read_entity_name(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, out: &mut String) -> Option<String> {
    let mut entity = String::new();
    for ec in chars.by_ref() {
        if ec == ';' {
            break;
        }
        entity.push(ec);
        if entity.len() > 10 {
            out.push('&');
            out.push_str(&entity);
            entity.clear();
            break;
        }
    }
    if entity.is_empty() { None } else { Some(entity) }
}

/// Resolve a decoded entity name to its character/replacement and append it to `out`: a known
/// named entity, a numeric character reference (`#NN`/`#xNN`), or (as a fallback) the entity
/// re-encoded literally.
fn push_decoded_entity(entity: &str, out: &mut String) {
    if let Some(ch) = named_entity_char(entity) {
        out.push(ch);
        return;
    }
    // XHTML may use any HTML entity name.
    #[cfg(feature = "office")]
    if !entity.starts_with('#') {
        let reference = format!("&{entity};");
        let decoded = html_escape::decode_html_entities(&reference);
        if decoded != reference {
            out.push_str(&decoded);
            return;
        }
    }
    push_numeric_entity_or_literal(entity, out);
}

/// A numeric character reference (`#NN` decimal or `#xNN`/`#XNN` hex) decodes to its code point;
/// anything else (including a numeric reference to an invalid code point) is written back out
/// literally as `&<entity>;`, since it wasn't actually decodable.
fn push_numeric_entity_or_literal(entity: &str, out: &mut String) {
    if let Some(num_str) = entity.strip_prefix('#') {
        let code_point = if num_str.starts_with('x') || num_str.starts_with('X') {
            u32::from_str_radix(&num_str[1..], 16).ok()
        } else {
            num_str.parse::<u32>().ok()
        };
        if let Some(cp) = code_point
            && let Some(ch) = char::from_u32(cp)
        {
            out.push(ch);
            return;
        }
    }
    out.push('&');
    out.push_str(entity);
    out.push(';');
}

/// Collapse runs of whitespace into single spaces and trim.
///
/// The sentinel character `\x01` marks intentional line breaks inserted by
/// `<br>` tag handling. These are converted to real newlines in the output
/// while all other whitespace (including source HTML newlines) is collapsed.
fn normalize_whitespace(s: &str) -> String {
    collapse_whitespace(s, |_, _| {})
}

/// [`normalize_whitespace`] for annotated text: moves the byte offsets of `annotations` from `s`
/// to the returned text. A span left empty is dropped, except a link, whose address is still read.
fn normalize_annotated_whitespace(s: &str, annotations: &mut Vec<TextAnnotation>) -> String {
    let mut offsets: Vec<u32> = annotations.iter().flat_map(|a| [a.start, a.end]).collect();
    offsets.sort_unstable();
    offsets.dedup();

    let mut moved: Vec<usize> = Vec::with_capacity(offsets.len());
    let text = collapse_whitespace(s, |read, written| {
        while offsets.get(moved.len()).is_some_and(|&offset| offset as usize <= read) {
            moved.push(written);
        }
    });

    let bytes = text.as_bytes();
    let new_offset = |offset: u32| {
        offsets
            .binary_search(&offset)
            .ok()
            .and_then(|index| moved.get(index))
            .map_or(bytes.len(), |&written| written.min(bytes.len()))
    };
    annotations.retain_mut(|annotation| {
        let mut start = new_offset(annotation.start);
        let mut end = new_offset(annotation.end);
        while start < end && matches!(bytes[start], b' ' | b'\n') {
            start += 1;
        }
        while start < end && matches!(bytes[end - 1], b' ' | b'\n') {
            end -= 1;
        }
        annotation.start = start as u32;
        annotation.end = end as u32;
        start < end || matches!(annotation.kind, AnnotationKind::Link { .. })
    });
    text
}

/// The body of [`normalize_whitespace`]. `observe` is given, before each character of `s`, its
/// byte offset and the length written so far.
fn collapse_whitespace(s: &str, mut observe: impl FnMut(usize, usize)) -> String {
    let mut out = String::with_capacity(s.len());
    let mut last_was_space = true;

    for (offset, c) in s.char_indices() {
        observe(offset, out.len());
        if c == '\x01' {
            while out.ends_with(' ') {
                out.pop();
            }
            out.push('\n');
            last_was_space = true;
        } else if c.is_ascii_whitespace() {
            if !last_was_space {
                out.push(' ');
                last_was_space = true;
            }
        } else {
            out.push(c);
            last_was_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

#[cfg(test)]
#[path = "structure/tests.rs"]
mod tests;

//! Core text chunking logic and public API.
//!
//! This module implements the main chunking algorithms and provides the primary
//! public API functions for splitting text into chunks.

use std::fmt::Write;

#[cfg(feature = "chunking-tokenizers")]
use crate::chunking::text_splitter::ChunkCapacity;
use crate::chunking::text_splitter::{ChunkConfig, ChunkSizer, MarkdownSplitter, TextSplitter};
use crate::error::{Result, XbergError};
use crate::plugins::set::{PluginSet, default_plugin_set};
use crate::types::{HeadingContext, PageBoundary};
use pulldown_cmark::{Event, Options, Parser, Tag};

use super::boundaries::PageIndex;
#[cfg(feature = "chunking-tokenizers")]
use super::builder::{TokenizerBackendSizer, load_sizing_tokenizer};
use super::builder::{
    build_chunk_config, build_chunks, number_chunks, resolve_token_counter, tokenizer_failure_mark,
    tokenizer_failure_since,
};
use super::classifier::classify_chunk;
use super::config::{ChunkerType, ChunkingConfig, ChunkingResult, TableChunkingMode};
use super::headings::{
    HeadingAlignment, HeadingMap, build_foreign_heading_map, build_heading_map, build_span_heading_map,
    resolve_heading_context,
};
use super::validation::validate_utf8_boundaries;

/// Split text into chunks with optional page boundary tracking.
///
/// This is the primary API function for chunking text. It supports both plain text
/// and Markdown with configurable chunk size, overlap, and page boundary mapping.
///
/// # Arguments
///
/// * `text` - The text to split into chunks
/// * `config` - Chunking configuration (max size, overlap, type)
/// * `page_boundaries` - Optional page boundary markers for mapping chunks to pages
///
/// # Returns
///
/// A ChunkingResult containing all chunks and their metadata.
///
/// # Errors
///
/// Fails if the configuration or page boundaries are invalid, and if a registered tokenizer
/// backend reports zero tokens for non-empty text. A direct caller has no `processing_warnings`
/// to carry that, so it gets an error instead of character counts passed off as token counts.
/// Extraction reports the same failure as a `chunking` warning and keeps the result.
///
/// # Examples
///
/// ```rust
/// use xberg::chunking::{chunk_text, ChunkingConfig, ChunkerType};
///
/// # fn example() -> xberg::Result<()> {
/// let config = ChunkingConfig {
///     max_size: 500,
///     overlap: 50,
///     trim: true,
///     chunker_type: ChunkerType::Text,
///     ..Default::default()
/// };
/// let result = chunk_text("Long text...", &config, None)?;
/// assert!(!result.chunks.is_empty());
/// # Ok(())
/// # }
/// ```
#[cfg_attr(alef, alef(skip))]
pub fn chunk_text(
    text: &str,
    config: &ChunkingConfig,
    page_boundaries: Option<&[PageBoundary]>,
) -> Result<ChunkingResult> {
    let mark = tokenizer_failure_mark();
    let result = chunk_text_lenient(default_plugin_set(), text, config, page_boundaries)?;
    match tokenizer_failure_since(mark) {
        Some(backend) => Err(XbergError::Plugin {
            message: "reported zero tokens for non-empty text while chunking; chunk sizes would be \
                      character counts, not tokens"
                .to_string(),
            plugin_name: backend,
        }),
        None => Ok(result),
    }
}

/// [`chunk_text`] that keeps a result built while a tokenizer backend failed; the caller reports
/// the failure with [`super::report_tokenizer_failure`].
pub(crate) fn chunk_text_lenient(
    plugins: &PluginSet,
    text: &str,
    config: &ChunkingConfig,
    page_boundaries: Option<&[PageBoundary]>,
) -> Result<ChunkingResult> {
    let resolved_config = config.resolve_preset();
    chunk_text_with_heading_source(
        plugins,
        text,
        &resolved_config,
        page_boundaries,
        None,
        None,
        HeadingScope::Page,
        &|| false,
        &Default::default(),
    )
}

/// How far a heading reaches in `heading_context`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HeadingScope {
    /// Up to the end of its page, so concatenated documents do not share headings (#1289).
    Page,
    /// Across pages, for formats whose page breaks record a layout rather than a document
    /// boundary, such as DOCX (#4357).
    Document,
}

/// Where the headings of a chunked text are read from.
#[derive(Debug, Clone, Copy)]
pub(crate) struct HeadingInput<'a> {
    pub(crate) scope: HeadingScope,
    /// A Markdown form of the text that still holds its headings; `None` reads them from the text.
    pub(crate) source: Option<&'a str>,
    /// The pages of `source`.
    pub(crate) source_boundaries: Option<&'a [PageBoundary]>,
}

impl From<HeadingScope> for HeadingInput<'_> {
    fn from(scope: HeadingScope) -> Self {
        Self {
            scope,
            source: None,
            source_boundaries: None,
        }
    }
}

/// The heading hierarchy at each chunk of one text. Chunks must be asked in text order.
pub(crate) struct Headings<'a> {
    map: HeadingMap,
    alignment: Option<HeadingAlignment<'a>>,
    page_index: Option<PageIndex<'a>>,
}

impl<'a> Headings<'a> {
    pub(crate) fn new(
        text: &str,
        page_boundaries: Option<&'a [PageBoundary]>,
        input: HeadingInput<'a>,
    ) -> Result<Self> {
        // A heading source apart from the chunked text has its own offsets; chunks are mapped into
        // it by page. Cut into other pages than the text, it cannot be mapped: its headings are then
        // resolved at the chunk's plain offsets, which is approximate but keeps the heading path.
        let alignment = input
            .source
            .and_then(|source| HeadingAlignment::new(text.len(), page_boundaries, source, input.source_boundaries));
        // Aligned offsets are the rendering's own, so its headings keep their line ends and are
        // scoped by the rendering's pages; only unaligned offsets need the offset-only map.
        let map = match input.source {
            Some(source) if alignment.is_none() => build_foreign_heading_map(source),
            Some(source) => build_heading_map(source),
            None => build_heading_map(text),
        };
        let scoping_boundaries = if alignment.is_some() {
            input.source_boundaries
        } else {
            page_boundaries
        };
        let page_index = scoping_boundaries
            .filter(|_| input.scope == HeadingScope::Page && !map.is_empty())
            .map(PageIndex::new)
            .transpose()?;
        Ok(Self {
            map,
            alignment,
            page_index,
        })
    }

    /// The headings above the chunk that holds `content` from `byte_start` of the chunked text.
    pub(crate) fn context(&mut self, byte_start: usize, content: &str) -> Option<HeadingContext> {
        let offset = match self.alignment.as_mut() {
            Some(alignment) => alignment.markdown_offset(byte_start, content),
            None => byte_start,
        };
        resolve_heading_context(offset, &self.map, self.page_index.as_ref())
    }
}

/// Chunk text with an optional separate markdown source for heading context resolution.
///
/// When `heading_source` is provided, it is used instead of `text` for building the
/// heading map. This is needed when `text` is plain text (no markdown headings) but
/// the original document had headings that were stripped during rendering.
///
/// `heading_source_boundaries` cut `heading_source` into the pages `page_boundaries` cut `text`
/// into; chunk offsets are mapped into it page by page (#4452).
///
/// When a tokenizer backend fails while chunking, the document is chunked again by characters, so
/// its boundaries are the character-sizing ones and no chunk carries a token count.
#[expect(
    clippy::too_many_arguments,
    reason = "the plugin set, text, config, page and heading sources, the stop check and the embedding memo are each one input of a single chunking pass; a parameter struct would touch every caller of this entry point"
)]
pub(crate) fn chunk_text_with_heading_source(
    plugins: &PluginSet,
    text: &str,
    config: &ChunkingConfig,
    page_boundaries: Option<&[PageBoundary]>,
    heading_source: Option<&str>,
    heading_source_boundaries: Option<&[PageBoundary]>,
    heading_scope: HeadingScope,
    stop: &dyn Fn() -> bool,
    memo: &super::vectors::EmbeddingMemo,
) -> Result<ChunkingResult> {
    let mark = tokenizer_failure_mark();
    let result = chunk_with_configured_sizing(
        plugins,
        text,
        config,
        page_boundaries,
        heading_source,
        heading_source_boundaries,
        heading_scope,
        stop,
        memo,
    )?;
    if tokenizer_failure_since(mark).is_none() {
        return Ok(result);
    }
    let by_characters = ChunkingConfig {
        sizing: crate::core::config::ChunkSizing::Characters,
        ..config.clone()
    };
    chunk_with_configured_sizing(
        plugins,
        text,
        &by_characters,
        page_boundaries,
        heading_source,
        heading_source_boundaries,
        heading_scope,
        stop,
        memo,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "the plugin set, text, config, page and heading sources, the stop check and the embedding memo are each one input of a single chunking pass; a parameter struct would touch every caller of this function"
)]
fn chunk_with_configured_sizing(
    plugins: &PluginSet,
    text: &str,
    config: &ChunkingConfig,
    page_boundaries: Option<&[PageBoundary]>,
    heading_source: Option<&str>,
    heading_source_boundaries: Option<&[PageBoundary]>,
    heading_scope: HeadingScope,
    stop: &dyn Fn() -> bool,
    memo: &super::vectors::EmbeddingMemo,
) -> Result<ChunkingResult> {
    if text.is_empty() {
        return Ok(ChunkingResult {
            chunks: vec![],
            chunk_count: 0,
        });
    }

    let heading = HeadingInput {
        scope: heading_scope,
        source: heading_source,
        source_boundaries: heading_source_boundaries,
    };

    if let Some(boundaries) = page_boundaries {
        validate_utf8_boundaries(text, boundaries)?;
    }

    if config.chunker_type == ChunkerType::Yaml {
        return super::yaml_section::chunk_yaml_by_sections(plugins, text, config, page_boundaries);
    }

    if config.chunker_type == ChunkerType::Semantic {
        return super::semantic::chunk_semantic_until(plugins, text, config, page_boundaries, heading, stop, memo);
    }

    let (text_chunks, mut measured_sizes) = split_text_by_sizing(plugins, text, config)?;

    let mut chunks = build_chunks(text, text_chunks, page_boundaries)?;

    if config.chunker_type == ChunkerType::Markdown {
        let mut headings = Headings::new(text, page_boundaries, heading)?;
        if !headings.map.is_empty() {
            for chunk in &mut chunks {
                chunk.metadata.heading_context = headings.context(chunk.metadata.byte_start, &chunk.content);
                // Reclassify now that heading context is known: heading-context-aware
                // rules (e.g. `is_schedule`) are dead at construction time, where
                // `build_chunks` always classifies with `heading_context = None` (#211).
                chunk.chunk_type = classify_chunk(&chunk.content, chunk.metadata.heading_context.as_ref());
            }

            // Chunk content must remain the exact source span. Retrieval consumers
            // choose whether to add heading context with `render_heading_breadcrumb`;
            // mutating content here would invalidate byte offsets and force one
            // representation on dense, lexical, and sparse indexes. ~keep
        }
    }

    let mut content_changed: Vec<bool> = if measured_sizes.is_some() {
        vec![false; chunks.len()]
    } else {
        Vec::new()
    };

    if config.chunker_type == ChunkerType::Markdown && config.table_chunking == TableChunkingMode::RepeatHeader {
        inject_table_headers(text, &mut chunks, measured_sizes.as_mut(), &mut content_changed);
    }

    // Populate `token_count` from the configured tokenizer sizer, if any (#255).
    // Computed last so it reflects each chunk's final `content` (after any
    // table-header repetition above, the only remaining step that legitimately
    // changes `content` past `build_chunks`). `token_count` must describe the
    // content it is stored next to, so it is never counted against a
    // heading-breadcrumb prefix that no longer exists in `content` (#1393).
    // The splitter already measured each chunk it returned with the tokenizer sizer; only a chunk
    // whose content changed afterwards (a repeated table header) is measured again.
    if let Some(sizes) = measured_sizes {
        let mut counter = None;
        for ((chunk, size), changed) in chunks.iter_mut().zip(sizes).zip(content_changed) {
            chunk.metadata.token_count = if !changed {
                Some(size)
            } else {
                counter
                    .get_or_insert_with(|| resolve_token_counter(plugins, &config.sizing))
                    .as_ref()
                    .and_then(|count| count(&chunk.content))
            };
        }
    } else if let Some(counter) = resolve_token_counter(plugins, &config.sizing) {
        for chunk in &mut chunks {
            chunk.metadata.token_count = counter(&chunk.content);
        }
    }

    let chunk_count = chunks.len();

    Ok(ChunkingResult { chunks, chunk_count })
}

/// Set each chunk's heading context from the heading ranges recorded in `text`, the text the
/// chunks were cut from.
pub(crate) fn assign_recorded_headings(
    chunks: &mut [crate::types::Chunk],
    source_map: &crate::types::source_map::SourceMap,
    text: &str,
    page_boundaries: Option<&[PageBoundary]>,
    heading_scope: HeadingScope,
) -> Result<()> {
    let headings = source_map
        .spans
        .iter()
        .filter_map(|span| Some((span.start, span.end, span.heading_level?)));
    let heading_map = build_span_heading_map(text, headings);
    let page_index = page_boundaries
        .filter(|_| heading_scope == HeadingScope::Page)
        .map(PageIndex::new)
        .transpose()?;
    for chunk in chunks {
        chunk.metadata.heading_context =
            resolve_heading_context(chunk.metadata.byte_start, &heading_map, page_index.as_ref());
        chunk.chunk_type = classify_chunk(&chunk.content, chunk.metadata.heading_context.as_ref());
    }
    Ok(())
}

/// Chunk texts, with the sizes the splitter measured for them when `config.sizing` is a tokenizer.
pub(crate) type SplitChunks<'a> = (Vec<&'a str>, Option<Vec<usize>>);

#[cfg_attr(not(feature = "chunking-tokenizers"), allow(unused_variables))]
pub(crate) fn split_text_by_sizing<'a>(
    plugins: &PluginSet,
    text: &'a str,
    config: &ChunkingConfig,
) -> Result<SplitChunks<'a>> {
    Ok(match &config.sizing {
        #[cfg(feature = "chunking-tokenizers")]
        crate::core::config::ChunkSizing::Tokenizer { model, .. } => {
            let registered = plugins.tokenizer().read().lookup(model);
            if let Some(backend) = registered {
                let chunk_config = ChunkConfig::new(ChunkCapacity::new(config.max_size))
                    .with_sizer(TokenizerBackendSizer(backend))
                    .with_overlap(config.overlap)
                    .map(|c| c.with_trim(config.trim))
                    .map_err(|e| crate::XbergError::validation(format!("Invalid chunking configuration: {}", e)))?;
                split_with_config_sized(text, &config.chunker_type, chunk_config)
            } else {
                let tokenizer = load_sizing_tokenizer(model)?;
                let chunk_config = ChunkConfig::new(ChunkCapacity::new(config.max_size))
                    .with_sizer(tokenizer)
                    .with_overlap(config.overlap)
                    .map(|c| c.with_trim(config.trim))
                    .map_err(|e| crate::XbergError::validation(format!("Invalid chunking configuration: {}", e)))?;
                split_with_config_sized(text, &config.chunker_type, chunk_config)
            }
        }
        _ => {
            let chunk_config = build_chunk_config(config.max_size, config.overlap, config.trim)?;
            (split_with_config(text, &config.chunker_type, chunk_config), None)
        }
    })
}

/// Render `content` with its Markdown heading breadcrumb prepended.
///
/// This is the explicit, consumer-applied rendering step described by the
/// revised #1393 design: [`chunk_text`] never mutates `chunk.content` with a
/// heading breadcrumb — `content` always stays exactly the source span
/// (`chunk.content == &source[byte_start..byte_end]`).
/// A caller that wants the breadcrumb inline — e.g. for the dense/embedding
/// retrieval arm, which benefits from a self-contained passage that carries
/// its own structural context — calls this function directly at index time
/// with the chunk's (clean) `content` and its
/// [`heading_context`](crate::types::ChunkMetadata::heading_context), and
/// keeps `content` itself untouched for BM25/SPLADE, which do not want the
/// breadcrumb at all. See the [`rag`](crate::chunking::rag) module docs for
/// the full retrieval-mode guidance.
///
/// Formats `context`'s heading hierarchy as a single breadcrumb line — each
/// heading rendered as ATX hashes followed by its text, joined by `" > "`
/// (e.g. `"# Guide > ## Setup"`) — then a blank line, then `content` with a
/// leading occurrence of the breadcrumb's deepest (last) heading stripped so
/// the heading is not duplicated when `content` itself already starts with
/// that heading line, as Markdown-chunked content commonly does (the
/// Markdown splitter keeps the heading that opens a section as the first
/// line of that section's first chunk).
///
/// # Examples
///
/// ```rust
/// use xberg::chunking::render_heading_breadcrumb;
/// use xberg::types::{HeadingContext, HeadingLevel};
///
/// let context = HeadingContext {
///     headings: vec![
///         HeadingLevel { level: 1, text: "Guide".to_string() },
///         HeadingLevel { level: 2, text: "Setup".to_string() },
///     ],
/// };
/// let rendered = render_heading_breadcrumb("## Setup\n\nInstall the dependencies.", &context);
/// assert_eq!(rendered, "# Guide > ## Setup\n\nInstall the dependencies.");
/// ```
#[cfg_attr(alef, alef(skip))]
pub fn render_heading_breadcrumb(content: &str, context: &HeadingContext) -> String {
    let mut new_content = String::with_capacity(content.len() + 64);
    for (i, h) in context.headings.iter().enumerate() {
        if i > 0 {
            new_content.push_str(" > ");
        }
        for _ in 0..h.level {
            new_content.push('#');
        }
        let _ = write!(new_content, " {}", h.text);
    }
    new_content.push_str("\n\n");

    let body = match context.headings.last() {
        Some(h) => strip_leading_heading(content, h.level, &h.text),
        None => content,
    };
    new_content.push_str(body);
    new_content
}

/// If `text` starts with a markdown ATX heading matching `level` and `title`,
/// return the remainder after that heading line with leading newlines trimmed.
/// Otherwise return the input unchanged.
///
/// Handles optional closing ATX hashes (e.g. `## Heading ##`).
fn strip_leading_heading<'a>(text: &'a str, level: u8, title: &str) -> &'a str {
    debug_assert!(level > 0, "heading level must be 1..=6");
    let n = level as usize;
    let bytes = text.as_bytes();
    if bytes.len() <= n || bytes[..n].iter().any(|&b| b != b'#') || bytes[n] != b' ' {
        return text;
    }
    let after_prefix = &text[n + 1..];
    if !after_prefix.starts_with(title) {
        return text;
    }
    let rest = &after_prefix[title.len()..];
    let line_end = rest.find('\n').unwrap_or(rest.len());
    rest[line_end..].trim_start_matches('\n')
}

/// Split text using the appropriate splitter type with a generic sizer.
fn split_with_config<'a, S: ChunkSizer>(
    text: &'a str,
    chunker_type: &ChunkerType,
    config: ChunkConfig<S>,
) -> Vec<&'a str> {
    match chunker_type {
        ChunkerType::Text | ChunkerType::Yaml | ChunkerType::Semantic => {
            TextSplitter::new(config).chunks(text).collect()
        }
        ChunkerType::Markdown => MarkdownSplitter::new(config).chunks(text).collect(),
    }
}

/// [`split_with_config`], also returning the size the sizer measured for each chunk.
#[cfg(feature = "chunking-tokenizers")]
fn split_with_config_sized<'a, S: ChunkSizer>(
    text: &'a str,
    chunker_type: &ChunkerType,
    config: ChunkConfig<S>,
) -> SplitChunks<'a> {
    let (chunks, sizes): (Vec<&str>, Vec<usize>) = match chunker_type {
        ChunkerType::Text | ChunkerType::Yaml | ChunkerType::Semantic => {
            TextSplitter::new(config).chunks_with_sizes(text).unzip()
        }
        ChunkerType::Markdown => MarkdownSplitter::new(config).chunks_with_sizes(text).unzip(),
    };
    (chunks, Some(sizes))
}

/// Prepend the table header to every chunk that is a continuation of a split table.
///
/// Table boundaries come from the Markdown parser, so a `|` outside a table (prose, code)
/// is not a row. A chunk is a continuation when its first non-whitespace byte lies in the
/// body of a table, whether at the start of a row or in the middle of one, and some chunk
/// holds that table's whole header and separator. A header the splitter had to cut is
/// never repeated. Only tables whose rows start with `|` are handled.
///
/// Only called when `table_chunking == RepeatHeader` and `chunker_type == Markdown`.
fn inject_table_headers(
    source_text: &str,
    chunks: &mut Vec<crate::types::Chunk>,
    mut measured_sizes: Option<&mut Vec<usize>>,
    content_changed: &mut Vec<bool>,
) {
    struct TableSpan {
        start: usize,
        header_end: usize,
        body_start: usize,
        rows_end: usize,
        header: String,
        /// Whether a chunk seen so far holds the whole header and separator.
        header_emitted: bool,
        /// Index and first page of a chunk that holds nothing but this header and separator.
        header_only_chunk: Option<(usize, Option<u32>)>,
    }

    fn strip_line_terminator(line: &str) -> &str {
        line.strip_suffix("\r\n")
            .or_else(|| line.strip_suffix('\n'))
            .unwrap_or(line)
    }

    fn table_spans(source_text: &str) -> Vec<TableSpan> {
        let mut spans = Vec::new();
        for (event, range) in Parser::new_ext(source_text, Options::ENABLE_TABLES).into_offset_iter() {
            if !matches!(event, Event::Start(Tag::Table(_))) {
                continue;
            }
            let line_start = source_text[..range.start].rfind('\n').map_or(0, |i| i + 1);
            let mut lines = source_text[line_start..range.end].split_inclusive('\n');
            let (Some(first), Some(second)) = (lines.next(), lines.next()) else {
                continue;
            };
            // A table may be indented by up to three spaces, and a trimmed chunk starts at the pipe.
            let indent = first.len() - first.trim_start_matches(' ').len();
            let start = line_start + indent;
            if !first[indent..].starts_with('|') {
                continue;
            }
            let line_ending = if first.ends_with("\r\n") { "\r\n" } else { "\n" };
            let separator = strip_line_terminator(second).trim_end();
            let body_start = line_start + first.len() + second.len();
            // GFM reads a line without pipes directly below a table as one more row.
            // It is prose for the purpose of header repetition.
            let rows: usize = lines
                .take_while(|line| line.trim_start().starts_with('|'))
                .map(str::len)
                .sum();
            spans.push(TableSpan {
                start,
                header_end: line_start + first.len() + separator.len(),
                body_start,
                rows_end: body_start + rows,
                header: format!(
                    "{}{line_ending}{separator}{line_ending}",
                    strip_line_terminator(&first[indent..])
                ),
                header_emitted: false,
                header_only_chunk: None,
            });
        }
        spans
    }

    let mut tables = table_spans(source_text);
    let mut current = 0;
    let mut drop_indices: Vec<usize> = Vec::new();

    for (idx, chunk) in chunks.iter_mut().enumerate() {
        let byte_start = chunk.metadata.byte_start;
        let byte_end = chunk.metadata.byte_end;
        let rest = source_text.get(byte_start..).unwrap_or_default();
        let content_start = byte_start + rest.len() - rest.trim_start().len();

        // Chunks are ordered by `byte_start`, so tables that ended before this one never return.
        while tables.get(current).is_some_and(|table| table.rows_end <= content_start) {
            current += 1;
        }

        if let Some(table) = tables.get_mut(current)
            && table.header_emitted
            && table.start < content_start
            && table.body_start < byte_end
        {
            // A chunk that begins on the separator line has no column names and no rows of its own there.
            let rows = if content_start < table.body_start {
                &source_text[table.body_start..byte_end]
            } else {
                chunk.content.as_str()
            };
            chunk.content = format!("{}{}", table.header, rows);
            if let Some(changed) = content_changed.get_mut(idx) {
                *changed = true;
            }
            if let Some((dropped, dropped_first_page)) = table.header_only_chunk.take() {
                drop_indices.push(dropped);
                // The continuation now carries the dropped chunk's header, so it starts on that page.
                chunk.metadata.first_page = [chunk.metadata.first_page, dropped_first_page]
                    .into_iter()
                    .flatten()
                    .min();
            }
        }

        for table in tables[current..].iter_mut().take_while(|table| table.start < byte_end) {
            if byte_start <= table.start && table.header_end <= byte_end {
                table.header_emitted = true;
                table.header_only_chunk = (content_start == table.start && byte_end <= table.body_start)
                    .then_some((idx, chunk.metadata.first_page));
            }
        }
    }

    if !drop_indices.is_empty() {
        for &idx in drop_indices.iter().rev() {
            chunks.remove(idx);
            if let Some(sizes) = measured_sizes.as_deref_mut()
                && idx < sizes.len()
            {
                sizes.remove(idx);
            }
            if idx < content_changed.len() {
                content_changed.remove(idx);
            }
        }
        number_chunks(chunks);
    }
}

/// Chunk text with explicit type specification.
///
/// This is a convenience function that constructs a ChunkingConfig from individual
/// parameters and calls `chunk_text`.
///
/// # Arguments
///
/// * `text` - The text to split into chunks
/// * `max_size` - Maximum characters per chunk
/// * `overlap` - Character overlap between consecutive chunks
/// * `trim` - Whether to trim whitespace from boundaries
/// * `chunker_type` - Type of chunker to use (Text or Markdown)
///
/// # Returns
///
/// A ChunkingResult containing all chunks and their metadata.
///
/// # Examples
///
/// This function is `#[cfg(test)]`, so it does not exist in a normal build and the example
/// cannot be compiled. The public route is [`chunk_text`], which takes a
/// [`ChunkingConfig`](crate::chunking::ChunkingConfig) carrying the same knobs.
///
/// ```ignore
/// use xberg::chunking::{chunk_text_with_type, ChunkerType};
///
/// # fn example() -> xberg::Result<()> {
/// let result = chunk_text_with_type("Some text", 500, 50, true, ChunkerType::Text)?;
/// assert!(!result.chunks.is_empty());
/// # Ok(())
/// # }
/// ```
#[cfg(test)]
pub(crate) fn chunk_text_with_type(
    text: &str,
    max_size: usize,
    overlap: usize,
    trim: bool,
    chunker_type: ChunkerType,
) -> Result<ChunkingResult> {
    let config = ChunkingConfig {
        max_size,
        overlap,
        trim,
        chunker_type,
        ..Default::default()
    };
    chunk_text(text, &config, None)
}

/// Batch process multiple texts with the same configuration.
///
/// This convenience function applies the same chunking configuration to multiple
/// texts in sequence.
///
/// # Arguments
///
/// * `texts` - Slice of text strings to chunk
/// * `config` - Chunking configuration to apply to all texts
///
/// # Returns
///
/// A vector of ChunkingResult objects, one per input text.
///
/// # Errors
///
/// Returns an error if chunking any individual text fails.
///
/// # Examples
///
/// This function is `#[cfg(test)]`, so it does not exist in a normal build and the example
/// cannot be compiled. The public route is [`chunk_text`], called once per input.
///
/// ```ignore
/// use xberg::chunking::{chunk_texts_batch, ChunkingConfig};
///
/// # fn example() -> xberg::Result<()> {
/// let config = ChunkingConfig::default();
/// let texts: Vec<String> = vec!["First text".to_string(), "Second text".to_string()];
/// let results = chunk_texts_batch(&texts, &config)?;
/// assert_eq!(results.len(), 2);
/// # Ok(())
/// # }
/// ```
#[cfg(test)]
pub(crate) fn chunk_texts_batch(texts: &[String], config: &ChunkingConfig) -> Result<Vec<ChunkingResult>> {
    texts.iter().map(|text| chunk_text(text, config, None)).collect()
}

#[cfg(test)]
mod tests;

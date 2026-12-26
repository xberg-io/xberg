//! Feature processing logic.
//!
//! This module handles feature-specific processing like chunking,
//! embedding generation, and language detection.

use crate::Result;
#[cfg(feature = "chunking")]
use crate::chunking::vectors::EmbeddingMemo;
use crate::core::config::ExtractionConfig;
#[cfg(feature = "quality")]
use crate::core::config::OutputFormat;
#[cfg(feature = "chunking")]
use crate::types::PageBoundary;
use crate::types::{ExtractedDocument, ProcessingWarning};
use std::borrow::Cow;

/// Recompute page boundaries against the rendered `content` string.
///
/// `PageBoundary` offsets produced during extraction are computed against raw
/// rendered/source text, but `result.content` is produced by `render_plain` which
/// trims trailing whitespace from each paragraph.  The raw page text therefore has
/// different byte lengths for pages that contain trailing-space artifacts from PDF
/// rendering.  This function re-derives the boundaries by locating each page's
/// **paragraph-normalised** content (each `"\n\n"`-separated segment trimmed, then
/// re-joined) inside the combined `content` string, so that the byte offsets passed
/// to the chunker are valid indices into `result.content`.
///
/// Pages whose content cannot be located exactly (e.g. dehyphenation, markdown
/// formatting, marker insertion, or OCR merges made the rendered text diverge from
/// `page.content`) still get a **best-effort, interpolated** boundary rather than
/// being dropped (#1294): every page is guaranteed an entry in the returned slice,
/// in page order, with non-overlapping, monotonically increasing byte ranges.
#[cfg(feature = "chunking")]
pub(crate) fn recompute_boundaries_from_pages(content: &str, pages: &[crate::types::PageContent]) -> Vec<PageBoundary> {
    if pages.is_empty() {
        return Vec::new();
    }

    let mut located = locate_page_boundaries(content, pages);
    normalize_located_boundaries(&mut located);
    fill_boundary_gaps(&mut located, pages, content);

    located.into_iter().flatten().collect()
}

/// Bytes past the expected end of a page that [`locate_page_boundaries`] still searches.
///
/// A page is looked for only within twice the length of the pages not yet placed ahead of the
/// search cursor, plus this much, so a page that did not render where the text suggests is
/// interpolated instead of anchored on a far-away repeat of its first line, which would also
/// push the cursor past every page after it (#3880). ~keep
#[cfg(feature = "chunking")]
const PAGE_SEARCH_SLACK: usize = 64 * 1024;

/// Whole-text exact-block retries [`locate_page_boundaries`] may spend, as a multiple of the
/// content length, on pages the window did not find. More than the slack of text that belongs to
/// no page can separate two pages, and a retry finds the page there; the budget bounds the
/// retries themselves, not the window searches each unplaced page still costs. ~keep
#[cfg(feature = "chunking")]
const PAGE_RETRY_SCANS: usize = 4;

/// Whole-text exact-block retries for pages whose first line the window does find, as a multiple
/// of the content length. Such pages drift in rendering rather than missing, are common, and must
/// not use up [`PAGE_RETRY_SCANS`] for a later page that matches exactly; their own budget still
/// bounds the total work. ~keep
#[cfg(feature = "chunking")]
const PAGE_ANCHORED_RETRY_SCANS: usize = 64;

/// Paragraph-normalise a page's raw content: trim each `"\n\n"`-separated segment
/// and drop empty segments, matching the rendering pipeline's paragraph trimming.
#[cfg(all(test, feature = "chunking"))]
fn normalize_page_content(raw: &str) -> Cow<'_, str> {
    if raw.split("\n\n").all(|s| !s.is_empty() && s.trim().len() == s.len()) {
        return Cow::Borrowed(raw);
    }
    Cow::Owned(
        raw.split("\n\n")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
    )
}

/// The segments `normalize_page_content` joins with `"\n\n"`, without building the copy.
#[cfg(feature = "chunking")]
fn normalized_segments(raw: &str) -> impl Iterator<Item = &str> {
    raw.split("\n\n").map(str::trim).filter(|s| !s.is_empty())
}

/// A page's paragraph-normalised text, matched against a haystack without allocating its copy.
///
/// `normalize_page_content` borrows an already-normal page but allocates a joined string for
/// every page with trailing whitespace or empty paragraphs. Matching the segments directly finds
/// the same first occurrence as `haystack[start..].find(&normalize_page_content(raw))`: every
/// occurrence starts with the first trimmed segment, and candidates are tried in byte order. ~keep
#[cfg(feature = "chunking")]
struct NormalizedPage<'a> {
    raw: &'a str,
    /// Whether trimming changes `raw`, so its segments can be matched as one substring.
    already_normal: bool,
    len: usize,
}

#[cfg(feature = "chunking")]
impl<'a> NormalizedPage<'a> {
    fn new(raw: &'a str) -> Self {
        if raw.split("\n\n").all(|s| !s.is_empty() && s.trim().len() == s.len()) {
            return Self {
                raw,
                already_normal: true,
                len: raw.len(),
            };
        }
        let len = normalized_segments(raw)
            .enumerate()
            .fold(0usize, |total, (index, segment)| {
                total + segment.len() + if index == 0 { 0 } else { 2 }
            });
        Self {
            raw,
            already_normal: false,
            len,
        }
    }

    fn len(&self) -> usize {
        self.len
    }

    /// The first byte of the normalised page in `haystack[*search_offset..]`, returned as an
    /// absolute offset, like `haystack[*search_offset..].find(normalized)`.
    fn find_from(&self, haystack: &str, search_offset: usize) -> Option<usize> {
        let tail = haystack.get(search_offset..)?;
        if self.already_normal {
            return tail.find(self.raw).map(|relative| search_offset + relative);
        }
        let mut segments = normalized_segments(self.raw);
        let Some(first) = segments.next() else {
            return Some(search_offset);
        };
        let mut from = 0usize;
        while let Some(relative) = tail.get(from..)?.find(first) {
            let candidate = from + relative;
            if self.matches_at(tail, candidate) {
                return Some(search_offset + candidate);
            }
            // The next candidate may overlap this occurrence of the first segment.
            let step = tail.get(candidate..)?.chars().next().map_or(0, char::len_utf8);
            from = candidate + step;
        }
        None
    }

    /// The byte range of the first occurrence in `haystack[search_offset..]` whose paragraphs
    /// differ from the page's only in the whitespace around their breaks. A rendering keeps the
    /// space of an empty list item (`- `) that the trimmed page text drops (#5122).
    fn find_ignoring_padding(&self, haystack: &str, search_offset: usize) -> Option<std::ops::Range<usize>> {
        let tail = haystack.get(search_offset..)?;
        let first = normalized_segments(self.raw).next()?;
        let mut from = 0usize;
        while let Some(relative) = tail.get(from..)?.find(first) {
            let candidate = from + relative;
            if let Some(end) = self.padded_match_end(tail, candidate) {
                return Some(search_offset + candidate..search_offset + end);
            }
            let step = tail.get(candidate..)?.chars().next().map_or(0, char::len_utf8);
            from = candidate + step;
        }
        None
    }

    fn padded_match_end(&self, tail: &str, start: usize) -> Option<usize> {
        let mut cursor = start;
        for (index, segment) in normalized_segments(self.raw).enumerate() {
            if index > 0 {
                let rest = tail.get(cursor..)?;
                let gap = rest.len() - rest.trim_start().len();
                rest.get(..gap)?.matches('\n').nth(1)?;
                cursor += gap;
            }
            if !tail.get(cursor..)?.starts_with(segment) {
                return None;
            }
            cursor += segment.len();
        }
        Some(cursor)
    }

    fn matches_at(&self, tail: &str, start: usize) -> bool {
        let mut cursor = start;
        for (index, segment) in normalized_segments(self.raw).enumerate() {
            if index > 0 {
                if tail.get(cursor..).and_then(|rest| rest.strip_prefix("\n\n")).is_none() {
                    return false;
                }
                cursor += 2;
            }
            let Some(end) = cursor.checked_add(segment.len()) else {
                return false;
            };
            if tail.get(cursor..end) != Some(segment) {
                return false;
            }
            cursor = end;
        }
        true
    }
}

/// First pass: locate each page's content within `content`, advancing a monotonic
/// search cursor. Pages that cannot be located by either the exact-block or the
/// single-line fallback match are left as `None`, to be interpolated by
/// [`fill_boundary_gaps`].
#[cfg(feature = "chunking")]
fn locate_page_boundaries(content: &str, pages: &[crate::types::PageContent]) -> Vec<Option<PageBoundary>> {
    // Length of the page text the cursor has not yet passed: pages that stayed unplaced, and the
    // rest of a page the first-line fallback anchored, which advances the cursor by one line.
    let mut unplaced = 0usize;
    let mut located = Vec::with_capacity(pages.len());
    let mut search_offset = 0usize;
    let mut retry_budget = content.len().saturating_mul(PAGE_RETRY_SCANS);
    let mut anchored_retry_budget = content.len().saturating_mul(PAGE_ANCHORED_RETRY_SCANS);

    for page in pages {
        if page.content.trim().is_empty() {
            located.push(Some(PageBoundary {
                page_number: page.page_number,
                byte_start: search_offset,
                byte_end: search_offset,
            }));
            continue;
        }

        let normalized = NormalizedPage::new(&page.content);
        let floor = search_offset;

        let window_end = search_offset.saturating_add(unplaced.saturating_add(normalized.len()).saturating_mul(2));
        let window =
            &content[..content.floor_char_boundary(window_end.saturating_add(PAGE_SEARCH_SLACK).min(content.len()))];

        if let Some(boundary) = locate_exact_block(window, &normalized, page.page_number, &mut search_offset) {
            unplaced = 0;
            located.push(Some(boundary));
            continue;
        }

        // An exact match beyond the window beats a first-line anchor inside it: the line may be
        // repeated text that belongs to no page.
        let remaining = content.len().saturating_sub(search_offset);
        // A line without a letter or digit, such as a bare list marker, also matches inside an
        // earlier page, so it is an anchor only when the page has nothing better.
        let first_line = page
            .content
            .lines()
            .find(|line| line.contains(char::is_alphanumeric))
            .or_else(|| page.content.lines().find(|line| !line.trim().is_empty()))
            .map(str::trim);
        let anchor_in_window = first_line.and_then(|line| window[search_offset..].find(line));
        let budget = if anchor_in_window.is_some() {
            &mut anchored_retry_budget
        } else {
            &mut retry_budget
        };
        if window.len() < content.len() && remaining <= *budget {
            *budget -= remaining;
            if let Some(boundary) = locate_exact_block(content, &normalized, page.page_number, &mut search_offset) {
                unplaced = 0;
                located.push(Some(boundary));
                continue;
            }
        }

        if let (Some(line), Some(anchor)) = (first_line, anchor_in_window) {
            let anchor = search_offset + anchor;
            let mut boundary =
                locate_by_first_line(content, line, anchor, page.page_number, &normalized, &mut search_offset);
            boundary.byte_start = start_at_leading_markers(content, floor, anchor, &page.content);
            unplaced = (boundary.byte_start + normalized.len()).saturating_sub(search_offset);
            located.push(Some(boundary));
            continue;
        }

        tracing::debug!(
            page = page.page_number,
            "Could not locate page content in rendered text — will interpolate boundary"
        );
        unplaced += normalized.len();
        located.push(None);
    }

    located
}

/// Locate a page by a match of its paragraph-normalised content.
#[cfg(feature = "chunking")]
fn locate_exact_block(
    content: &str,
    normalized: &NormalizedPage<'_>,
    page_number: u32,
    search_offset: &mut usize,
) -> Option<PageBoundary> {
    let (byte_start, byte_end) = match normalized.find_from(content, *search_offset) {
        Some(start) => (start, content.floor_char_boundary(start + normalized.len())),
        None => {
            let range = normalized.find_ignoring_padding(content, *search_offset)?;
            (range.start, range.end)
        }
    };
    *search_offset = byte_end;
    Some(PageBoundary {
        page_number,
        byte_start,
        byte_end,
    })
}

/// Fallback locate: anchor on `line`, the page's first non-blank line, at `byte_start` where the
/// caller found it inside the search window.
///
/// The search cursor advances just past the matched anchor **line** — not the
/// estimated full-page length — so a bad length estimate for this page cannot
/// skip past (and thereby hide) legitimate content belonging to later pages.
/// That decoupling is what stops a single overshoot from cascading into
/// skipped boundaries for every subsequent page (#1294 root cause 2); any
/// resulting overlap between this page's estimated end and the next located
/// page's start is repaired afterwards by [`normalize_located_boundaries`].
#[cfg(feature = "chunking")]
fn locate_by_first_line(
    content: &str,
    line: &str,
    byte_start: usize,
    page_number: u32,
    normalized: &NormalizedPage<'_>,
    search_offset: &mut usize,
) -> PageBoundary {
    let raw_end = (byte_start + normalized.len()).min(content.len());
    let byte_end = content.floor_char_boundary(raw_end).max(byte_start);

    let safe_advance = content.floor_char_boundary((byte_start + line.len()).min(content.len()));
    *search_offset = safe_advance.max(*search_offset);

    PageBoundary {
        page_number,
        byte_start,
        byte_end,
    }
}

/// Move `anchor`, where the first line of `page_text` with a letter or digit was found, back over the
/// lines without one that the page starts with, such as a bare list marker. They belong to this
/// page, and not to the page before it. The start never moves before `floor`.
#[cfg(feature = "chunking")]
fn start_at_leading_markers(content: &str, floor: usize, anchor: usize, page_text: &str) -> usize {
    let markers: Vec<&str> = page_text
        .lines()
        .take_while(|line| !line.contains(char::is_alphanumeric))
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let mut start = anchor;
    for marker in markers.iter().rev() {
        let line_start = content[floor..start]
            .trim_end()
            .strip_suffix(marker)
            .filter(|before| before.is_empty() || before.ends_with('\n'))
            .map(|before| floor + before.len());
        match line_start {
            Some(line_start) => start = line_start,
            None => break,
        }
    }
    start
}

/// Repair overlaps left by [`locate_by_first_line`]'s length estimate: walking
/// right-to-left, clamp each resolved boundary's `byte_end` to at most the next
/// resolved boundary's `byte_start`, so the returned set is always
/// non-overlapping (a precondition the chunker's page-boundary validation enforces).
#[cfg(feature = "chunking")]
fn normalize_located_boundaries(located: &mut [Option<PageBoundary>]) {
    let mut next_start: Option<usize> = None;

    for boundary_opt in located.iter_mut().rev() {
        if let Some(boundary) = boundary_opt.as_mut() {
            if let Some(next) = next_start {
                boundary.byte_end = boundary.byte_end.min(next);
                boundary.byte_start = boundary.byte_start.min(boundary.byte_end);
            }
            next_start = Some(boundary.byte_start);
        }
    }
}

/// Second pass: interpolate best-effort boundaries for runs of pages that could
/// not be located in [`locate_page_boundaries`], proportionally distributing the
/// byte range between the surrounding resolved boundaries (or content start/end)
/// by each page's normalised content length. This guarantees every page is
/// assigned a boundary even when rendering diverges too far from the raw page
/// text to locate exactly (#1294).
#[cfg(feature = "chunking")]
fn fill_boundary_gaps(located: &mut [Option<PageBoundary>], pages: &[crate::types::PageContent], content: &str) {
    let content_len = content.len();
    let mut i = 0;

    while i < located.len() {
        if located[i].is_some() {
            i += 1;
            continue;
        }

        let mut j = i;
        while j < located.len() && located[j].is_none() {
            j += 1;
        }

        let gap_start = if i == 0 {
            0
        } else {
            located[i - 1].as_ref().map_or(0, |b| b.byte_end)
        };
        let gap_end = located
            .get(j)
            .and_then(|b| b.as_ref())
            .map_or(content_len, |b| b.byte_start)
            .max(gap_start);

        distribute_gap(located, &pages[i..j], i, gap_start, gap_end, content);
        i = j;
    }
}

/// Distribute `[gap_start, gap_end)` across `run_pages` (starting at
/// `located[run_start_index]`), weighted by each page's trimmed content length.
#[cfg(feature = "chunking")]
fn distribute_gap(
    located: &mut [Option<PageBoundary>],
    run_pages: &[crate::types::PageContent],
    run_start_index: usize,
    gap_start: usize,
    gap_end: usize,
    content: &str,
) {
    let weights: Vec<usize> = run_pages.iter().map(|p| p.content.trim().len().max(1)).collect();
    let total: usize = weights.iter().sum();
    let span = gap_end - gap_start;
    let last = weights.len().saturating_sub(1);

    let mut offset = gap_start;
    for (k, weight) in weights.iter().enumerate() {
        let raw_end = if k == last {
            gap_end
        } else {
            offset + (span * weight / total)
        };
        let byte_start = content.floor_char_boundary(offset.min(content.len()));
        let byte_end = content.floor_char_boundary(raw_end.clamp(byte_start, gap_end).min(content.len()));

        located[run_start_index + k] = Some(PageBoundary {
            page_number: run_pages[k].page_number,
            byte_start,
            byte_end,
        });
        offset = byte_end;
    }
}

/// Clamp page boundaries into valid char boundaries within `text`.
///
/// `byte_start`/`byte_end` are each capped at `text.len()` and snapped down to the nearest UTF-8
/// char boundary via [`str::floor_char_boundary`]. This keeps page provenance best-effort when a
/// boundary set predates the rendered text it is paired with — e.g. the raw-extractor-text offsets
/// in `metadata.pages.boundaries` used as a fallback when [`recompute_boundaries_from_pages`] cannot
/// locate a page — without tripping the chunking page-boundary validation (#1148). Boundaries that
/// are already in range and aligned are returned unchanged.
#[cfg(feature = "chunking")]
pub(crate) fn clamp_boundaries_to_text(boundaries: &[PageBoundary], text: &str) -> Vec<PageBoundary> {
    let len = text.len();
    boundaries
        .iter()
        .map(|b| PageBoundary {
            page_number: b.page_number,
            byte_start: text.floor_char_boundary(b.byte_start.min(len)),
            byte_end: text.floor_char_boundary(b.byte_end.min(len)),
        })
        .collect()
}

/// A DOCX page break, rendered or explicit, falls inside one document, so headings reach past it.
#[cfg(feature = "chunking")]
fn heading_scope(result: &ExtractedDocument) -> crate::chunking::HeadingScope {
    if matches!(result.metadata.format, Some(crate::types::FormatMetadata::Docx(_))) {
        return crate::chunking::HeadingScope::Document;
    }
    crate::chunking::HeadingScope::Page
}

/// Classify a tree-sitter code chunk's structural role from its node types.
///
/// Inspects the top-level tree-sitter node kinds captured for the chunk and maps
/// them onto the closest [`ChunkType`](crate::types::extraction::ChunkType) variant.
/// Falls back to [`ChunkType::CodeBlock`](crate::types::extraction::ChunkType::CodeBlock)
/// when no node type matches a known structural category.
#[cfg(feature = "chunking")]
fn classify_code_chunk(node_types: &[String]) -> crate::types::extraction::ChunkType {
    use crate::types::extraction::ChunkType;

    let is_class = node_types.iter().any(|t| {
        matches!(
            t.as_str(),
            "class_definition"
                | "class_declaration"
                | "struct_item"
                | "struct_declaration"
                | "interface_declaration"
                | "trait_item"
                | "enum_item"
                | "enum_declaration"
        )
    });
    if is_class {
        return ChunkType::Class;
    }

    let is_module = node_types.iter().any(|t| {
        matches!(
            t.as_str(),
            "module_definition" | "module" | "namespace_declaration" | "mod_item"
        )
    });
    if is_module {
        return ChunkType::Module;
    }

    let is_function = node_types.iter().any(|t| {
        matches!(
            t.as_str(),
            "function_definition"
                | "function_declaration"
                | "function_item"
                | "method_definition"
                | "method_declaration"
        )
    });
    if is_function {
        return ChunkType::Function;
    }

    ChunkType::CodeBlock
}

/// Names of the user-facing chunking settings that `try_code_chunks` silently
/// disregards, restricted to those the caller set away from their default value.
///
/// Tree-sitter code-aware chunking always bypasses the general-purpose splitter,
/// so `max_size`/`overlap`/`chunker_type`/`trim`
/// are *always* ignored in that path — but warning about that unconditionally
/// would fire on every code-chunked document, including the common case where
/// the caller never touched chunking config and is relying on defaults. That's
/// noise, not signal (#260): only settings the caller actually moved away from
/// their default are worth surfacing.
#[cfg(feature = "chunking")]
fn overridden_code_chunk_settings(config: &crate::core::config::ChunkingConfig) -> Vec<&'static str> {
    let default = crate::core::config::ChunkingConfig::default();
    let mut overridden = Vec::new();

    if config.max_size != default.max_size {
        overridden.push("max_size");
    }
    if config.overlap != default.overlap {
        overridden.push("overlap");
    }
    if config.chunker_type != default.chunker_type {
        overridden.push("chunker_type");
    }
    if config.trim != default.trim {
        overridden.push("trim");
    }
    overridden
}

/// Map TSLP `CodeChunk`s directly to xberg `Chunk`s, bypassing text-splitter.
///
/// When the extraction result contains code intelligence with non-empty chunks,
/// those chunks already represent semantically meaningful code boundaries produced
/// by tree-sitter. Using text-splitter would break these boundaries.
#[cfg(feature = "chunking")]
fn try_code_chunks(
    plugins: &crate::plugins::set::PluginSet,
    result: &ExtractedDocument,
    sizing: &crate::core::config::ChunkSizing,
) -> Option<Vec<crate::types::extraction::Chunk>> {
    use crate::types::metadata::{CodeMetadata, FormatMetadata};

    let FormatMetadata::Code(CodeMetadata {
        chunks: code_chunks, ..
    }) = result.metadata.format.as_ref()?
    else {
        return None;
    };

    if code_chunks.is_empty() {
        return None;
    }

    let token_counter = crate::chunking::resolve_token_counter(plugins, sizing);
    let mut chunks: Vec<_> = code_chunks
        .iter()
        .map(|code_chunk| {
            let mut chunk =
                crate::chunking::new_chunk(code_chunk.text.clone(), code_chunk.byte_start, code_chunk.byte_end);
            chunk.chunk_type = classify_code_chunk(&code_chunk.node_types);
            chunk.metadata.token_count = token_counter.as_ref().and_then(|counter| counter(&code_chunk.text));
            chunk.metadata.heading_path = code_chunk.context_path.clone();
            chunk
        })
        .collect();
    crate::chunking::number_chunks(&mut chunks);

    Some(chunks)
}

/// Whether the extraction time limit was reached: model stages poll this between batches.
#[cfg(feature = "chunking")]
fn time_limit_reached(config: &ExtractionConfig) -> bool {
    config
        .runtime
        .cancel_token
        .as_ref()
        .is_some_and(crate::cancellation::CancellationToken::time_limit_reached)
}

/// Record that the time limit ended `stage` early: the stage's output is missing and the
/// document must not be cached.
pub(super) fn report_stage_cut(warnings: &mut Vec<ProcessingWarning>, config: &ExtractionConfig, stage: &str) {
    if let Some(token) = config.runtime.cancel_token.as_ref() {
        token.note_stage_cut();
    }
    crate::core::diagnostics::push_warning(
        warnings,
        "time_limit",
        format!(
            "Extraction reached extraction_timeout_secs before {stage} finished: it was stopped and its output \
             is missing; the text and chunks produced so far are kept."
        ),
    );
}

/// Move the usage of the hosted embedding requests recorded in `memo` to the document.
#[cfg(feature = "chunking")]
fn take_embedding_usage(result: &mut ExtractedDocument, memo: &EmbeddingMemo) {
    #[cfg(feature = "embeddings")]
    {
        let usages = memo.take_usage();
        if !usages.is_empty() {
            result.llm_usage.get_or_insert_with(Vec::new).extend(usages);
        }
    }
    #[cfg(not(feature = "embeddings"))]
    let _ = (result, memo);
}

/// Attach the configured chunk vectors (dense, sparse, late-interaction) to `result.chunks`.
///
/// Each stage polls the time limit between batches. A stage the limit ends attaches nothing, so
/// the chunks stay without that kind of vector, and the cut is reported by [`report_stage_cut`].
#[cfg(feature = "chunking")]
fn attach_chunk_vectors(
    result: &mut ExtractedDocument,
    chunking_config: &crate::core::config::ChunkingConfig,
    config: &ExtractionConfig,
    memo: &EmbeddingMemo,
) {
    let _ = (config, memo);

    #[cfg(feature = "embeddings")]
    if let Some(ref embedding_config) = chunking_config.embedding
        && let Some(ref mut chunks) = result.chunks
    {
        match crate::embeddings::generate_embeddings_for_chunks(
            config.plugins(),
            chunks,
            embedding_config,
            &|| time_limit_reached(config),
            memo,
        ) {
            Ok(true) => {}
            Ok(false) => report_stage_cut(&mut result.processing_warnings, config, "chunk embeddings"),
            Err(e) => {
                crate::core::extractor::cacheability::block_publication_after_stage_failure(&e);
                tracing::warn!("Embedding generation failed: {e}. Check that ONNX Runtime is installed.");
                result.processing_warnings.push(ProcessingWarning {
                    source: Cow::Borrowed("embedding"),
                    message: Cow::Owned(e.to_string()),
                });
            }
        }
        take_embedding_usage(result, memo);
    }

    #[cfg(not(feature = "embeddings"))]
    if chunking_config.embedding.is_some() {
        tracing::warn!(
            "Embedding config provided but embeddings feature is not enabled. Recompile with --features embeddings."
        );
        result.processing_warnings.push(ProcessingWarning {
            source: Cow::Borrowed("embedding"),
            message: Cow::Borrowed("Embeddings feature not enabled"),
        });
    }

    #[cfg(feature = "sparse-embeddings")]
    if let Some(ref sparse_config) = chunking_config.sparse_embedding
        && let Some(ref mut chunks) = result.chunks
    {
        match crate::chunking::vectors::generate_sparse_vectors_for_chunks(chunks, sparse_config, &|| {
            time_limit_reached(config)
        }) {
            Ok(true) => {}
            Ok(false) => report_stage_cut(&mut result.processing_warnings, config, "sparse chunk embeddings"),
            Err(e) => {
                crate::core::extractor::cacheability::block_publication_after_stage_failure(&e);
                tracing::warn!("Sparse-embedding generation failed: {e}. Check that ONNX Runtime is installed.");
                result.processing_warnings.push(ProcessingWarning {
                    source: Cow::Borrowed("sparse_embedding"),
                    message: Cow::Owned(e.to_string()),
                });
            }
        }
    }

    #[cfg(not(feature = "sparse-embeddings"))]
    if chunking_config.sparse_embedding.is_some() {
        tracing::warn!(
            "Sparse-embedding config provided but sparse-embeddings feature is not enabled. Recompile with --features sparse-embeddings."
        );
        result.processing_warnings.push(ProcessingWarning {
            source: Cow::Borrowed("sparse_embedding"),
            message: Cow::Borrowed("sparse-embeddings feature not enabled"),
        });
    }

    #[cfg(feature = "late-interaction")]
    if let Some(ref late_config) = chunking_config.late_interaction
        && let Some(ref mut chunks) = result.chunks
    {
        match crate::chunking::vectors::generate_late_interaction_vectors_for_chunks(chunks, late_config, &|| {
            time_limit_reached(config)
        }) {
            Ok(true) => {}
            Ok(false) => report_stage_cut(
                &mut result.processing_warnings,
                config,
                "late-interaction chunk vectors",
            ),
            Err(e) => {
                crate::core::extractor::cacheability::block_publication_after_stage_failure(&e);
                tracing::warn!("Late-interaction generation failed: {e}. Check that ONNX Runtime is installed.");
                result.processing_warnings.push(ProcessingWarning {
                    source: Cow::Borrowed("late_interaction"),
                    message: Cow::Owned(e.to_string()),
                });
            }
        }
    }

    #[cfg(not(feature = "late-interaction"))]
    if chunking_config.late_interaction.is_some() {
        tracing::warn!(
            "Late-interaction config provided but late-interaction feature is not enabled. Recompile with --features late-interaction."
        );
        result.processing_warnings.push(ProcessingWarning {
            source: Cow::Borrowed("late_interaction"),
            message: Cow::Borrowed("late-interaction feature not enabled"),
        });
    }
}

/// Execute chunking if configured.
///
/// `heading_source_override`, when supplied, is a pre-rendered Markdown version of the
/// document used solely to resolve heading context for `chunker_type='markdown'` when
/// the final output format is `Plain` (Markdown syntax stripped from `content` would
/// otherwise hide heading structure from the chunker). The caller computes this once,
/// early in the pipeline, from the pre-derivation document — independent of
/// `result.formatted_content`, which by the time chunking runs (last, per #213) has
/// already been consumed by `apply_output_format`.
pub(super) fn execute_chunking(
    result: &mut ExtractedDocument,
    config: &ExtractionConfig,
    heading_source_override: Option<&str>,
) -> Result<()> {
    // Referenced only under `#[cfg(feature = "chunking")]` below; this keeps the
    // parameter warning-free on a build without that feature.
    let _ = heading_source_override;

    #[cfg(feature = "chunking")]
    execute_chunking_with_memo(result, config, heading_source_override, &EmbeddingMemo::default())?;

    #[cfg(not(feature = "chunking"))]
    if config.chunking.is_some() {
        result.processing_warnings.push(ProcessingWarning {
            source: Cow::Borrowed("chunking"),
            message: Cow::Borrowed("Chunking feature not enabled"),
        });
    }

    Ok(())
}

/// [`execute_chunking`] that shares already computed dense vectors through `memo`.
#[cfg(feature = "chunking")]
fn execute_chunking_with_memo(
    result: &mut ExtractedDocument,
    config: &ExtractionConfig,
    heading_source_override: Option<&str>,
    memo: &EmbeddingMemo,
) -> Result<()> {
    if let Some(ref chunking_config) = config.chunking {
        // Synchronous stage — `entered()` is safe here because no `.await` follows.
        #[cfg(feature = "otel")]
        let _stage_span =
            crate::telemetry::spans::pipeline_stage_span(crate::telemetry::conventions::stages::CHUNKING).entered();

        let failure_mark = crate::chunking::tokenizer_failure_mark();

        if let Some(mut code_chunks) = try_code_chunks(config.plugins(), result, &chunking_config.sizing) {
            // A failing backend leaves no chunk with a count, as in the text chunkers.
            if crate::chunking::tokenizer_failure_since(failure_mark).is_some() {
                for chunk in &mut code_chunks {
                    chunk.metadata.token_count = None;
                }
            }
            crate::chunking::report_tokenizer_failure(&mut result.processing_warnings, failure_mark);
            result.chunks = Some(code_chunks);

            let resolved_config = chunking_config.resolve_preset();

            // Tree-sitter code-aware chunking bypasses the general-purpose splitter
            // entirely, so max_size/overlap/chunker_type/trim are silently
            // ignored. Surface that (#260) — but
            // only when the caller actually moved one of those settings away from its
            // default; warning on every code-chunked document (the common case, where
            // chunking config is left at defaults) would be noise, not signal.
            let overridden_settings = overridden_code_chunk_settings(&resolved_config);
            if !overridden_settings.is_empty() {
                let verb = if overridden_settings.len() == 1 { "was" } else { "were" };
                result.processing_warnings.push(ProcessingWarning {
                    source: Cow::Borrowed("chunking"),
                    message: Cow::Owned(format!(
                        "{} {verb} ignored: tree-sitter code intelligence produced structural \
                         (function/class) chunks instead of honoring the configured chunker",
                        overridden_settings.join("/"),
                    )),
                });
            }
            attach_chunk_vectors(result, &resolved_config, config, memo);

            return Ok(());
        }

        let resolved_config = chunking_config.resolve_preset();
        let chunking_config = &resolved_config;

        // chunker_type='semantic' silently degrades to a structural-boundary heuristic
        // when no embedding model is configured (or the crate lacks the `embeddings`
        // feature); `tracing::warn!` alone is invisible to API/binding consumers (#258). ~keep
        if chunking_config.chunker_type == crate::chunking::ChunkerType::Semantic
            && crate::chunking::semantic::semantic_uses_structural_fallback(chunking_config)
        {
            result.processing_warnings.push(ProcessingWarning {
                source: Cow::Borrowed("chunking"),
                message: Cow::Borrowed(
                    "chunker_type='semantic' has no embedding model configured (or the crate was \
                     built without the 'embeddings' feature); falling back to a \
                     structural-boundary heuristic instead of embedding-driven topic detection",
                ),
            });
        }

        // Chunking a formatted rendering never reads the plain-text boundaries. ~keep
        let chunks_formatted =
            config.output_format != crate::core::config::OutputFormat::Plain && result.formatted_content.is_some();
        // The recorded element ranges replace the text searches while they still describe the
        // chunked text. ~keep
        let source_map = result
            .plain_source_map
            .as_ref()
            .filter(|map| !chunks_formatted && map.matches(&result.content));
        let source_map_is_current = source_map.is_some();
        let formatted_ranges_are_current = chunks_formatted
            && result
                .plain_source_map
                .as_ref()
                .zip(result.formatted_content.as_deref())
                .is_some_and(|(map, formatted)| map.formatted_element_spans(formatted).is_some());
        // A semantic chunk that opens with overlap takes the heading of its own text, which only
        // the chunker knows; the recorded ranges are read by where a chunk starts. ~keep
        let reads_recorded_headings = match chunking_config.chunker_type {
            crate::chunking::ChunkerType::Markdown => true,
            crate::chunking::ChunkerType::Semantic => chunking_config.overlap == 0,
            _ => false,
        };
        let recorded_headings = source_map
            .filter(|map| reads_recorded_headings && map.spans.iter().any(|span| span.heading_level.is_some()));
        let recomputed_boundaries: Option<Vec<PageBoundary>> = source_map
            .and_then(|map| map.page_boundaries(result.content.len()))
            .or_else(|| {
                result
                    .pages
                    .as_deref()
                    .filter(|_| !chunks_formatted)
                    .map(|pages| recompute_boundaries_from_pages(&result.content, pages))
            });

        let page_boundaries: Option<&[PageBoundary]> = recomputed_boundaries
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| result.metadata.pages.as_ref().and_then(|ps| ps.boundaries.as_deref()));

        let formatted_boundaries: Option<Vec<PageBoundary>> =
            if config.output_format != crate::core::config::OutputFormat::Plain {
                result.formatted_content.as_deref().and_then(|formatted| {
                    // The text search is for a rendering whose renderer recorded no pages. ~keep
                    result
                        .plain_source_map
                        .as_ref()
                        .and_then(|map| map.formatted_page_boundaries(formatted))
                        .map(<[PageBoundary]>::to_vec)
                        .or_else(|| {
                            result
                                .pages
                                .as_deref()
                                .map(|pages| recompute_boundaries_from_pages(formatted, pages))
                        })
                })
            } else {
                None
            };

        let (chunk_input, effective_page_boundaries, heading_source) =
            if config.output_format != crate::core::config::OutputFormat::Plain {
                match result.formatted_content.as_deref() {
                    Some(formatted) => {
                        let fmt_boundaries = formatted_boundaries.as_deref().filter(|s| !s.is_empty());
                        (formatted, fmt_boundaries, None)
                    }
                    None => (result.content.as_str(), page_boundaries, None),
                }
            } else {
                (
                    result.content.as_str(),
                    page_boundaries,
                    heading_source_override.or(result.formatted_content.as_deref()),
                )
            };

        let clamped_boundaries: Option<Vec<PageBoundary>> =
            effective_page_boundaries.map(|boundaries| clamp_boundaries_to_text(boundaries, chunk_input));
        let effective_page_boundaries = clamped_boundaries.as_deref();

        let heading_source = heading_source.filter(|_| recorded_headings.is_none());

        // The pages of the heading source, to map plain-text chunk offsets into it (#4452).
        let heading_source_boundaries: Option<Vec<PageBoundary>> = heading_source
            .zip(result.pages.as_deref())
            .map(|(source, pages)| clamp_boundaries_to_text(&recompute_boundaries_from_pages(source, pages), source))
            .filter(|boundaries| !boundaries.is_empty());

        let scope = heading_scope(result);
        let mut chunked = crate::chunking::chunk_text_with_heading_source(
            config.plugins(),
            chunk_input,
            chunking_config,
            effective_page_boundaries,
            heading_source,
            heading_source_boundaries.as_deref(),
            scope,
            &|| time_limit_reached(config),
            memo,
        );
        if let (Some(map), Ok(chunking_result)) = (recorded_headings, chunked.as_mut()) {
            crate::chunking::core::assign_recorded_headings(
                &mut chunking_result.chunks,
                map,
                chunk_input,
                effective_page_boundaries,
                scope,
            )?;
        }
        crate::chunking::report_tokenizer_failure(&mut result.processing_warnings, failure_mark);

        match chunked {
            Ok(chunking_result) => {
                result.chunks = Some(chunking_result.chunks);

                // `chunk_text_with_heading_source` resolves `heading_context` but never
                // derives the binding-friendly `heading_path` breadcrumb from it — only
                // `chunk_for_rag` and the code-chunk path did that (#256).
                if let Some(ref mut chunks) = result.chunks {
                    for chunk in chunks.iter_mut() {
                        chunk.metadata.heading_path =
                            crate::chunking::heading_path_from_context(&chunk.metadata.heading_context);
                    }
                }

                if let Some(ref images) = result.images
                    && let Some(ref mut chunks) = result.chunks
                {
                    // Page-addressable chunks (PDF, and any format with page boundaries):
                    // link an image when its page falls within the chunk's page range.
                    for chunk in chunks.iter_mut() {
                        if let (Some(first), Some(last)) = (chunk.metadata.first_page, chunk.metadata.last_page) {
                            chunk.metadata.image_indices = images
                                .iter()
                                .enumerate()
                                .filter_map(|(idx, img)| {
                                    let pg = img.page_number?;
                                    (pg >= first && pg <= last).then_some(idx as u32)
                                })
                                .collect();
                        }
                    }

                    // Page-less formats (DOCX/PPTX/HTML, …) carry no page number on either
                    // the chunk or its images, so the page-range match above can never link
                    // them (#256). When the whole document collapses to a single chunk,
                    // every page-less image unambiguously belongs to it — no page
                    // correlation is needed to know that. A page-less *multi*-chunk document
                    // has no reliable image-to-chunk signal today (no byte-position-aware
                    // image reference in rendered content) and is left unresolved.
                    if let [only_chunk] = chunks.as_mut_slice()
                        && only_chunk.metadata.first_page.is_none()
                        && only_chunk.metadata.last_page.is_none()
                    {
                        only_chunk.metadata.image_indices = images
                            .iter()
                            .enumerate()
                            .filter_map(|(idx, img)| img.page_number.is_none().then_some(idx as u32))
                            .collect();
                    }
                }

                if let Some(ref structure) = result.document
                    && let Some(ref mut chunks) = result.chunks
                {
                    use crate::chunking::page_spans::RecordedRanges;

                    let map = result.plain_source_map.as_ref();
                    let ranges = if formatted_ranges_are_current {
                        map.zip(result.formatted_content.as_deref())
                            .and_then(|(map, formatted)| map.formatted_element_spans(formatted))
                            .map(|spans| RecordedRanges {
                                spans,
                                end: spans.last().map_or(0, |span| span.end),
                            })
                    } else {
                        map.filter(|_| source_map_is_current).map(|map| RecordedRanges {
                            spans: &map.spans,
                            end: map.body_end,
                        })
                    };
                    crate::chunking::page_spans::populate_page_span_bboxes_from_map(chunks, structure, ranges);
                }

                attach_chunk_vectors(result, chunking_config, config, memo);
            }
            Err(crate::XbergError::Cancelled) => report_stage_cut(&mut result.processing_warnings, config, "chunking"),
            Err(e) => {
                crate::core::extractor::cacheability::block_publication_after_stage_failure(&e);
                result.processing_warnings.push(ProcessingWarning {
                    source: Cow::Borrowed("chunking"),
                    message: Cow::Owned(e.to_string()),
                });
            }
        }
    }

    // Topic detection embeds before chunking can fail, so its usage is taken on every outcome.
    take_embedding_usage(result, memo);

    Ok(())
}

/// Chunks produced before Middle/Late post-processors run, so they can read `result.chunks`.
///
/// The pass leaves out the vector stages that do not shape chunk boundaries; the final pass
/// attaches them once, to whichever chunks the result ends up with.
#[cfg(feature = "chunking")]
pub(super) struct ProvisionalChunks {
    fingerprint: Option<Vec<ChunkFingerprint>>,
    vector_stages: Option<ChunkVectorSplit>,
    /// Dense vectors from the provisional pass, so the final pass does not embed them again.
    memo: EmbeddingMemo,
}

#[cfg(not(feature = "chunking"))]
pub(super) struct ProvisionalChunks;

#[cfg(feature = "chunking")]
type ChunkFingerprint = (usize, usize, Option<u32>, Option<u32>, u64);

/// `config` split into the chunking pass and the vector stages it leaves for afterwards.
#[cfg(feature = "chunking")]
struct ChunkVectorSplit {
    chunking_pass: ExtractionConfig,
    deferred: ExtractionConfig,
}

/// Split the chunk vector stages out of `config`, or `None` when it asks for none.
///
/// Dense embeddings stay in the chunking pass for the semantic chunker, whose boundaries come
/// from them.
#[cfg(feature = "chunking")]
fn split_chunk_vectors(config: &ExtractionConfig) -> Option<ChunkVectorSplit> {
    let chunking = config.chunking.as_ref()?;
    if chunking.embedding.is_none() && chunking.sparse_embedding.is_none() && chunking.late_interaction.is_none() {
        return None;
    }
    let boundaries_need_embedding = chunking.chunker_type == crate::chunking::ChunkerType::Semantic;
    let mut chunking_pass = config.clone();
    let mut deferred = config.clone();
    if let Some(pass) = chunking_pass.chunking.as_mut() {
        pass.sparse_embedding = None;
        pass.late_interaction = None;
        if !boundaries_need_embedding {
            pass.embedding = None;
        }
    }
    if let Some(later) = deferred.chunking.as_mut()
        && boundaries_need_embedding
    {
        later.embedding = None;
    }
    Some(ChunkVectorSplit {
        chunking_pass,
        deferred,
    })
}

#[cfg(feature = "chunking")]
fn chunk_fingerprints(chunks: &[crate::types::Chunk]) -> Vec<ChunkFingerprint> {
    use std::hash::{Hash, Hasher};
    chunks
        .iter()
        .map(|chunk| {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            chunk.content.hash(&mut hasher);
            (
                chunk.metadata.byte_start,
                chunk.metadata.byte_end,
                chunk.metadata.first_page,
                chunk.metadata.last_page,
                hasher.finish(),
            )
        })
        .collect()
}

/// Copy classifications from `processed` onto the `fresh` chunk that covers the same text:
/// the processed chunk overlapping it by more than half of its bytes.
#[cfg(feature = "chunking")]
fn carry_classifications(processed: &[crate::types::Chunk], fresh: &mut [crate::types::Chunk]) {
    for chunk in fresh.iter_mut() {
        let (start, end) = (chunk.metadata.byte_start, chunk.metadata.byte_end);
        let overlap = |other: &crate::types::Chunk| {
            end.min(other.metadata.byte_end)
                .saturating_sub(start.max(other.metadata.byte_start))
        };
        let best = processed
            .iter()
            .filter(|other| !other.metadata.classifications.is_empty())
            .max_by_key(|other| overlap(other));
        if let Some(best) = best
            && overlap(best) * 2 > end.saturating_sub(start)
        {
            chunk
                .metadata
                .classifications
                .clone_from(&best.metadata.classifications);
        }
    }
}

/// Chunk ahead of Middle/Late post-processors when one of them is active, leaving out the
/// vector stages the final pass attaches.
pub(super) fn execute_provisional_chunking(
    result: &mut ExtractedDocument,
    config: &ExtractionConfig,
    heading_source_override: Option<&str>,
    chunk_readers_active: bool,
) -> Result<Option<ProvisionalChunks>> {
    if !chunk_readers_active {
        return Ok(None);
    }
    #[cfg(feature = "chunking")]
    {
        let vector_stages = split_chunk_vectors(config);
        let pass_config = vector_stages.as_ref().map_or(config, |split| &split.chunking_pass);
        let memo = EmbeddingMemo::default();
        execute_chunking_with_memo(result, pass_config, heading_source_override, &memo)?;
        let fingerprint = result.chunks.as_deref().map(chunk_fingerprints);
        Ok(Some(ProvisionalChunks {
            fingerprint,
            vector_stages,
            memo,
        }))
    }
    #[cfg(not(feature = "chunking"))]
    {
        execute_chunking(result, config, heading_source_override)?;
        Ok(Some(ProvisionalChunks))
    }
}

/// Chunk the finished content for the result.
///
/// With a provisional pass behind it, chunks the post-processors saw and edited are kept when
/// the text chunks the same way again, and their classifications follow the text otherwise.
/// The vector stages the provisional pass left out run once, on the chunks the result keeps.
pub(super) fn execute_final_chunking(
    result: &mut ExtractedDocument,
    config: &ExtractionConfig,
    heading_source_override: Option<&str>,
    provisional: Option<ProvisionalChunks>,
    redaction_masked: bool,
) -> Result<()> {
    // Masking moves and rewrites text, so nothing recorded before it is trusted. ~keep
    #[cfg(feature = "chunking")]
    if redaction_masked {
        result.plain_source_map = None;
    }
    #[cfg(feature = "chunking")]
    if let Some(provisional) = provisional {
        let processed = result.chunks.take();
        let pass_config = provisional
            .vector_stages
            .as_ref()
            .map_or(config, |split| &split.chunking_pass);
        let failure_mark = crate::chunking::tokenizer_failure_mark();
        execute_chunking_with_memo(result, pass_config, heading_source_override, &provisional.memo)?;
        let final_pass_failed = crate::chunking::tokenizer_failure_since(failure_mark).is_some();
        if let Some(mut processed) = processed {
            // The warning says token_count is unset: counts the provisional pass measured must not stand beside it.
            if final_pass_failed {
                for chunk in &mut processed {
                    chunk.metadata.token_count = None;
                }
            }
            match result.chunks.as_mut() {
                Some(fresh) if provisional.fingerprint.as_deref() == Some(chunk_fingerprints(fresh).as_slice()) => {
                    // Fresh chunking reads redacted content when anything was masked, so keep its
                    // heading metadata even when processor edits let the provisional chunks stay.
                    if redaction_masked {
                        for (chunk, fresh_chunk) in processed.iter_mut().zip(fresh.iter()) {
                            chunk.metadata.heading_context = fresh_chunk.metadata.heading_context.clone();
                            chunk
                                .metadata
                                .heading_path
                                .clone_from(&fresh_chunk.metadata.heading_path);
                        }
                    }
                    result.chunks = Some(processed);
                }
                Some(fresh) => carry_classifications(&processed, fresh),
                None => result.chunks = Some(std::mem::take(&mut processed)),
            }
        }
        if let Some(split) = provisional.vector_stages
            && let Some(chunking) = split.deferred.chunking.as_ref()
        {
            // The deferred dense stage runs only for a non-semantic chunker, whose provisional
            // pass attached no dense vectors; a semantic chunker's deferred config leaves
            // `embedding` unset. The provisional store therefore cannot carry a vector here. ~keep
            attach_chunk_vectors(
                result,
                &chunking.resolve_preset(),
                &split.deferred,
                &EmbeddingMemo::default(),
            );
        }
        return Ok(());
    }
    #[cfg(not(feature = "chunking"))]
    let _ = (provisional, redaction_masked);
    execute_chunking(result, config, heading_source_override)
}

/// Execute language detection if configured.
pub(super) fn execute_language_detection(result: &mut ExtractedDocument, config: &ExtractionConfig) -> Result<()> {
    #[cfg(feature = "language-detection")]
    if let Some(ref lang_config) = config.language_detection {
        // Synchronous stage — `entered()` is safe here because no `.await` follows.
        #[cfg(feature = "otel")]
        let _stage_span =
            crate::telemetry::spans::pipeline_stage_span(crate::telemetry::conventions::stages::LANGUAGE_DETECTION)
                .entered();

        match crate::language_detection::detect_language_details(&result.content, lang_config) {
            Ok(details) => {
                result.detected_languages = details
                    .as_ref()
                    .map(|details| details.iter().map(|detail| detail.language.clone()).collect());
                result.detected_language_confidences = details.unwrap_or_default();
            }
            Err(e) => {
                result.processing_warnings.push(ProcessingWarning {
                    source: Cow::Borrowed("language_detection"),
                    message: Cow::Owned(e.to_string()),
                });
            }
        }
    }

    #[cfg(not(feature = "language-detection"))]
    if config.language_detection.is_some() {
        result.processing_warnings.push(ProcessingWarning {
            source: Cow::Borrowed("language_detection"),
            message: Cow::Borrowed("Language detection feature not enabled"),
        });
    }

    Ok(())
}

/// Page ranges and entity spans index `content`, so they have to follow it when words are
/// removed. A range that cannot be measured again, or an entity whose text is gone, is dropped
/// with a warning rather than left pointing at other text.
#[cfg(feature = "quality")]
fn move_offsets_to_reduced_content(result: &mut ExtractedDocument) {
    let has_boundaries = result
        .metadata
        .pages
        .as_ref()
        .is_some_and(|structure| structure.boundaries.is_some());
    if has_boundaries
        && !crate::extraction::derive::reconcile_page_boundaries(
            &mut result.metadata,
            &result.content,
            result.pages.as_deref(),
        )
    {
        if let Some(structure) = result.metadata.pages.as_mut() {
            structure.boundaries = None;
        }
        crate::core::diagnostics::push_warning(
            &mut result.processing_warnings,
            "page_boundaries",
            "Token reduction changed the page text, so page byte ranges were omitted",
        );
    }

    let Some(entities) = result.entities.as_mut() else {
        return;
    };
    let mut order: Vec<usize> = (0..entities.len()).collect();
    order.sort_by_key(|&index| entities[index].start);
    let mut floor = 0;
    let mut after_last: ahash::AHashMap<&str, usize> = ahash::AHashMap::new();
    let spans: Vec<(usize, Option<usize>)> = order
        .into_iter()
        .map(|index| {
            let text = entities[index].text.as_str();
            let from = after_last.get(text).copied().unwrap_or(0).max(floor);
            let found = result
                .content
                .get(from..)
                .and_then(|rest| rest.find(text))
                .map(|at| from + at);
            if let Some(start) = found {
                floor = start;
                after_last.insert(text, start + text.len());
            }
            (index, found)
        })
        .collect();
    let mut gone = vec![false; entities.len()];
    for (index, found) in spans {
        match found {
            Some(start) => {
                let end = start + entities[index].text.len();
                entities[index].start = u32::try_from(start).unwrap_or(u32::MAX);
                entities[index].end = u32::try_from(end).unwrap_or(u32::MAX);
            }
            None => gone[index] = true,
        }
    }
    let mut gone = gone.into_iter();
    let before = entities.len();
    entities.retain(|_| !gone.next().unwrap_or(false));
    if entities.len() < before {
        crate::core::diagnostics::push_warning(
            &mut result.processing_warnings,
            "token_reduction",
            "Entities whose text token reduction removed were omitted",
        );
    }
}

/// Execute token reduction if configured.
///
/// `content_is_rendering` says that `content` holds the requested rendering, not plain text.
#[cfg_attr(not(feature = "quality"), allow(unused_variables))]
pub(super) fn execute_token_reduction(
    result: &mut ExtractedDocument,
    config: &ExtractionConfig,
    content_is_rendering: bool,
) -> Result<()> {
    #[cfg(feature = "quality")]
    if let Some(ref tr_config) = config.token_reduction {
        let level = tr_config.mode;

        if !matches!(level, crate::text::token_reduction::ReductionLevel::Off) {
            // Only line-oriented markup survives word removal; reducing tags, JSON or an
            // encoded custom rendering would corrupt it. ~keep
            let line_oriented = matches!(config.output_format, OutputFormat::Markdown | OutputFormat::Djot);
            if content_is_rendering && !line_oriented {
                result.processing_warnings.push(ProcessingWarning {
                    source: Cow::Borrowed("token_reduction"),
                    message: Cow::Borrowed(
                        "Token reduction applies to plain text, Markdown and Djot only, and no plain \
                         text is left beside the requested rendering, so nothing was reduced",
                    ),
                });
                return Ok(());
            }

            // Synchronous stage — `entered()` is safe here because no `.await` follows.
            #[cfg(feature = "otel")]
            let _stage_span =
                crate::telemetry::spans::pipeline_stage_span(crate::telemetry::conventions::stages::TOKEN_REDUCTION)
                    .entered();

            let impl_config = crate::text::token_reduction::TokenReductionConfig {
                level,
                preserve_important_words: tr_config.preserve_important_words,
                ..Default::default()
            };

            let lang_owned = result
                .detected_languages
                .as_deref()
                .and_then(|langs| langs.first().cloned());
            let lang_hint: Option<&str> = lang_owned.as_deref();

            let mut warnings: Vec<String> = Vec::new();

            match crate::text::token_reduction::reduce_tokens(&result.content, &impl_config, lang_hint) {
                Ok(reduced) if reduced != result.content => {
                    result.content = reduced;
                    move_offsets_to_reduced_content(result);
                }
                Ok(_) => {}
                Err(e) => warnings.push(e.to_string()),
            }
            if let Some(formatted) = result.formatted_content.as_deref() {
                if line_oriented {
                    let formatted_config = crate::text::token_reduction::TokenReductionConfig {
                        preserve_markdown: true,
                        ..impl_config.clone()
                    };
                    match crate::text::token_reduction::reduce_tokens(formatted, &formatted_config, lang_hint) {
                        Ok(reduced) => result.formatted_content = Some(reduced),
                        Err(e) => warnings.push(e.to_string()),
                    }
                } else {
                    result.formatted_content = None;
                    crate::core::diagnostics::push_warning(
                        &mut result.processing_warnings,
                        super::OUTPUT_FORMAT_WARNING_SOURCE,
                        "Token reduction applies to plain text, Markdown and Djot only, so the requested \
                         rendering was discarded and the reduced plain text is returned instead",
                    );
                }
            }

            for message in warnings {
                result.processing_warnings.push(ProcessingWarning {
                    source: Cow::Borrowed("token_reduction"),
                    message: Cow::Owned(message),
                });
            }
        }
    }

    #[cfg(not(feature = "quality"))]
    if config.token_reduction.is_some() {
        result.processing_warnings.push(ProcessingWarning {
            source: Cow::Borrowed("token_reduction"),
            message: Cow::Borrowed("Token reduction requires the quality feature"),
        });
    }

    Ok(())
}

#[cfg(all(test, feature = "chunking"))]
mod tests {
    use super::*;
    use crate::types::PageContent;

    #[cfg(feature = "quality")]
    #[test]
    fn token_reduction_keeps_entity_spans_on_their_text() {
        let content = "The report of the meeting is with Alice Johnson and the copy is with Bob Smith.";
        let entity = |text: &str| crate::types::entity::Entity {
            category: crate::types::entity::EntityCategory::Person,
            text: text.to_string(),
            start: content.find(text).unwrap() as u32,
            end: (content.find(text).unwrap() + text.len()) as u32,
            confidence: None,
        };
        let mut result = ExtractedDocument {
            content: content.to_string(),
            entities: Some(vec![entity("Bob Smith"), entity("Alice Johnson")]),
            ..Default::default()
        };
        let config = ExtractionConfig {
            token_reduction: Some(crate::core::config::TokenReductionOptions {
                mode: crate::text::token_reduction::ReductionLevel::Moderate,
                ..Default::default()
            }),
            ..Default::default()
        };

        execute_token_reduction(&mut result, &config, false).unwrap();

        assert!(result.content.len() < content.len(), "{}", result.content);
        let entities = result.entities.expect("entities");
        assert_eq!(entities.len(), 2);
        for entity in &entities {
            let span = entity.start as usize..entity.end as usize;
            assert_eq!(result.content.get(span), Some(entity.text.as_str()));
        }
    }

    fn make_page(page_number: u32, content: impl Into<String>) -> PageContent {
        PageContent {
            page_number,
            content: content.into(),
            tables: vec![],
            image_indices: vec![],
            image_preprocessing: None,
            hierarchy: None,
            is_blank: None,
            layout_regions: Vec::new(),
            section_name: None,
            speaker_notes: None,
            sheet_name: None,
            ocr_confidence: None,
            native_content: None,
            geometry: None,
            viewports: Vec::new(),
        }
    }

    /// A plain chunk that opens at a heading takes that heading even when the heading line repeats
    /// text already seen earlier in the document (#4684).
    #[test]
    fn plain_chunk_opening_at_a_repeated_heading_line_takes_that_heading() {
        let heading = "Applied Logistic Regression Second Edition Book And Solutions Manual Set";
        let plain = format!("Download Ebook {heading}\n\n{heading}\n\nRight here, we have countless book.");
        let markdown = format!("Download Ebook {heading}\n\n# {heading}\n\nRight here, we have countless book.");
        let mut result = ExtractedDocument {
            content: plain,
            mime_type: std::borrow::Cow::Borrowed("text/markdown"),
            ..Default::default()
        };
        let config = crate::core::config::ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Plain,
            chunking: Some(crate::core::config::ChunkingConfig {
                max_size: 100,
                overlap: 0,
                chunker_type: crate::chunking::ChunkerType::Markdown,
                ..Default::default()
            }),
            ..Default::default()
        };

        execute_chunking(&mut result, &config, Some(&markdown)).unwrap();

        let chunks = result.chunks.expect("chunks");
        let opening = chunks
            .iter()
            .find(|chunk| chunk.content.starts_with(heading))
            .unwrap_or_else(|| panic!("no chunk opens with the heading: {chunks:#?}"));
        assert_eq!(opening.metadata.heading_path, [heading], "{chunks:#?}");
    }

    /// Plain output chunked against a longer Markdown rendering: each chunk takes the heading of its
    /// own page, although the rendering's offsets run ahead of the plain ones (#4452).
    #[test]
    fn plain_chunks_take_the_heading_of_their_page_in_a_longer_rendering() {
        let words = |w: &str| format!("{w} one two three four five six seven eight nine ten.");
        let bold = |w: &str| {
            format!("**{w}** **one** **two** **three** **four** **five** **six** **seven** **eight** **nine** **ten**.")
        };
        let page = |title: &str, w: &str| format!("{title}\n\n{}\n\n{}", words(w), words(&format!("{w}2")));
        let md_page = |title: &str, w: &str| format!("# {title}\n\n{}\n\n{}", bold(w), bold(&format!("{w}2")));
        let (plain_a, plain_b) = (page("Alpha", "first"), page("Beta", "second"));
        let markdown = format!("{}\n\n{}", md_page("Alpha", "first"), md_page("Beta", "second"));
        let mut result = ExtractedDocument {
            content: format!("{plain_a}\n\n{plain_b}"),
            mime_type: std::borrow::Cow::Borrowed("application/pdf"),
            pages: Some(vec![make_page(1, plain_a), make_page(2, plain_b)]),
            ..Default::default()
        };
        let config = crate::core::config::ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Plain,
            chunking: Some(crate::core::config::ChunkingConfig {
                max_size: 60,
                overlap: 0,
                chunker_type: crate::chunking::ChunkerType::Markdown,
                ..Default::default()
            }),
            ..Default::default()
        };

        execute_chunking(&mut result, &config, Some(&markdown)).unwrap();

        let chunks = result.chunks.expect("chunks");
        let path_of = |needle: &str| {
            let chunk = chunks
                .iter()
                .find(|chunk| chunk.content.contains(needle))
                .unwrap_or_else(|| panic!("no chunk holds {needle:?}: {chunks:#?}"));
            chunk
                .metadata
                .heading_context
                .as_ref()
                .map(|c| c.headings.iter().map(|h| h.text.clone()).collect::<Vec<_>>())
                .unwrap_or_default()
        };
        assert_eq!(path_of("first2"), ["Alpha"], "{chunks:#?}");
        assert_eq!(path_of("second"), ["Beta"], "{chunks:#?}");
        assert_eq!(path_of("second2"), ["Beta"], "{chunks:#?}");
    }

    /// A page without a heading of its own carries none from the page before, although that page's
    /// heading lies in the rendering past where the plain text's second page starts (#4452).
    #[test]
    fn plain_chunks_scope_headings_by_the_pages_of_the_rendering() {
        let filler = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda.";
        let plain_one = format!("Intro\n\n{filler}\n\nLate heading\n\nclosing words of the first page.");
        let plain_two = "Prose of the second page with no heading at all, only plain sentences.".to_string();
        let bold = filler
            .split(' ')
            .map(|w| format!("**{w}**"))
            .collect::<Vec<_>>()
            .join(" ");
        let markdown = format!(
            "# Intro\n\n{bold}\n\n{bold}\n\n## Late heading\n\nclosing words of the first page.\n\n{plain_two}"
        );
        let mut result = ExtractedDocument {
            content: format!("{plain_one}\n\n{plain_two}"),
            mime_type: std::borrow::Cow::Borrowed("application/pdf"),
            pages: Some(vec![make_page(1, plain_one), make_page(2, plain_two)]),
            ..Default::default()
        };
        let config = crate::core::config::ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Plain,
            chunking: Some(crate::core::config::ChunkingConfig {
                max_size: 40,
                overlap: 0,
                chunker_type: crate::chunking::ChunkerType::Markdown,
                ..Default::default()
            }),
            ..Default::default()
        };

        execute_chunking(&mut result, &config, Some(&markdown)).unwrap();

        let chunks = result.chunks.expect("chunks");
        let second_page = chunks
            .iter()
            .find(|chunk| chunk.content.contains("Prose of"))
            .expect("chunk");
        assert_eq!(second_page.metadata.first_page, Some(2), "{chunks:#?}");
        assert!(second_page.metadata.heading_context.is_none(), "{chunks:#?}");
    }

    /// A page located by its plain text starts behind the `# ` of its rendered heading (#4359).
    /// Not a DOCX, so headings stop at the page and only that rule keeps this one.
    #[test]
    fn chunk_keeps_the_heading_that_opens_its_page() {
        let body = "The supplier sends a weekly report.";
        let mut result = ExtractedDocument {
            content: format!("Alpha\n\n{body}"),
            formatted_content: Some(format!("# Alpha\n\n{body}")),
            mime_type: std::borrow::Cow::Borrowed("application/pdf"),
            pages: Some(vec![make_page(1, format!("Alpha\n\n{body}"))]),
            ..Default::default()
        };
        let config = crate::core::config::ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Markdown,
            chunking: Some(crate::core::config::ChunkingConfig {
                max_size: 40,
                overlap: 0,
                chunker_type: crate::chunking::ChunkerType::Markdown,
                ..Default::default()
            }),
            ..Default::default()
        };

        execute_chunking(&mut result, &config, None).unwrap();

        let chunks = result.chunks.expect("chunks");
        let last = chunks.last().expect("at least one chunk");
        assert!(
            last.metadata.byte_start >= 2,
            "the chunk must start on the page: {chunks:#?}"
        );
        assert_eq!(last.metadata.heading_path, ["Alpha"], "{chunks:#?}");
    }

    /// A PDF whose second page opens with a heading, chunked from a registered renderer's output:
    /// the page-1 title does not reach the chunk that opens page 2.
    #[test]
    fn chunk_opening_a_pdf_page_with_a_heading_drops_the_previous_page_title() {
        let page_one = "General part\n\nThe supplier sends a weekly report.";
        let page_two = "Organisation\n\nMeetings are held on Mondays.";
        let mut result = ExtractedDocument {
            content: format!("{page_one}\n\n{page_two}"),
            formatted_content: Some(
                "# General part\n\nThe supplier sends a weekly report.\n\n## Organisation\n\nMeetings are held on Mondays."
                    .to_string(),
            ),
            mime_type: std::borrow::Cow::Borrowed("application/pdf"),
            pages: Some(vec![make_page(1, page_one.to_string()), make_page(2, page_two.to_string())]),
            ..Default::default()
        };
        let config = crate::core::config::ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Markdown,
            chunking: Some(crate::core::config::ChunkingConfig {
                max_size: 50,
                overlap: 0,
                chunker_type: crate::chunking::ChunkerType::Markdown,
                ..Default::default()
            }),
            ..Default::default()
        };

        execute_chunking(&mut result, &config, None).unwrap();

        let chunks = result.chunks.expect("chunks");
        let opening = chunks
            .iter()
            .find(|chunk| chunk.content.starts_with("## Organisation"))
            .unwrap_or_else(|| panic!("a chunk must open at the second heading: {chunks:#?}"));
        assert_eq!(opening.metadata.heading_path, ["Organisation"], "{chunks:#?}");
    }

    #[test]
    fn docx_format_metadata_scopes_headings_to_the_document_in_every_build() {
        let mut result = ExtractedDocument::default();
        result.metadata.format = Some(crate::types::FormatMetadata::Docx(Box::default()));
        assert!(matches!(
            heading_scope(&result),
            crate::chunking::HeadingScope::Document
        ));
    }

    /// Only a DOCX keeps headings across pages; a non-DOCX result with format metadata still
    /// scopes headings to each page (#4396).
    #[test]
    fn non_docx_format_metadata_keeps_page_heading_scope() {
        let page_one = "General part\n\nThe supplier sends a weekly report.";
        let page_two = "Organisation\n\nMeetings are held on Mondays.";
        let mut result = ExtractedDocument {
            content: format!("{page_one}\n\n{page_two}"),
            formatted_content: Some(
                "# General part\n\nThe supplier sends a weekly report.\n\n## Organisation\n\nMeetings are held on Mondays."
                    .to_string(),
            ),
            mime_type: std::borrow::Cow::Borrowed("application/pdf"),
            pages: Some(vec![make_page(1, page_one.to_string()), make_page(2, page_two.to_string())]),
            ..Default::default()
        };
        result.metadata.format = Some(crate::types::FormatMetadata::Text(crate::types::TextMetadata::default()));
        let config = crate::core::config::ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Markdown,
            chunking: Some(crate::core::config::ChunkingConfig {
                max_size: 50,
                overlap: 0,
                chunker_type: crate::chunking::ChunkerType::Markdown,
                ..Default::default()
            }),
            ..Default::default()
        };

        execute_chunking(&mut result, &config, None).unwrap();

        let chunks = result.chunks.expect("chunks");
        let opening = chunks
            .iter()
            .find(|chunk| chunk.content.starts_with("## Organisation"))
            .unwrap_or_else(|| panic!("a chunk must open at the second heading: {chunks:#?}"));
        assert_eq!(opening.metadata.heading_path, ["Organisation"], "{chunks:#?}");
    }

    #[test]
    fn normalize_page_content_borrows_when_already_normal_and_matches_reference() {
        let reference = |raw: &str| -> String {
            raw.split("\n\n")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n")
        };
        let cases = [
            "",
            "one",
            "a\n\nb",
            "a\n\n\nb",
            " a\n\nb ",
            "a \n\nb",
            "a\n\n\n\nb",
            "\n\na",
            "a\n\n",
            "a\nb\n\nc d",
            "caf\u{e9}\u{a0}\n\nx",
        ];
        for raw in cases {
            let got = normalize_page_content(raw);
            assert_eq!(got, reference(raw), "input {raw:?}");
            if !raw.is_empty() && reference(raw) == raw {
                assert!(
                    matches!(got, Cow::Borrowed(_)),
                    "already-normal {raw:?} must not allocate"
                );
            }
        }
    }

    #[test]
    fn normalized_page_finds_the_same_occurrence_as_the_normalized_copy() {
        let raws = [
            "",
            " ",
            "\n\n",
            "one",
            " one",
            "one ",
            "one \n\n",
            " a \n\n b ",
            "a\n\nb",
            "a\n\n\nb",
            "a\n\n\n\nb",
            "a \n\nb",
            "a\nb\n\nc d",
            "aa\n\nb",
            "aa \n\nb",
            "\u{e9}\u{e9} \n\nb",
            "caf\u{e9}\u{a0}\n\nx",
            "\n\na\n\n",
            "a\r\n\r\nb",
        ];
        let haystacks = [
            "",
            "one",
            "one one",
            "one\n\none",
            " a \n\n b ",
            "a\n\nb",
            "a\n\nb a\n\nb",
            "aaa\n\nb",
            "aa\n\naa\n\nb",
            "pre a\n\nb post a\n\nb",
            "\u{e9}\u{e9}\u{e9}\n\nb \u{e9}\u{e9}\n\nb",
            "a\nb\n\nc d",
            "ba\n\nb",
            "a\r\n\r\nb",
        ];
        for raw in raws {
            let expected_text = normalize_page_content(raw);
            let pattern = NormalizedPage::new(raw);
            assert_eq!(pattern.len(), expected_text.len(), "raw={raw:?}");
            for haystack in haystacks {
                let mut starts: Vec<usize> = haystack.char_indices().map(|(index, _)| index).collect();
                starts.push(haystack.len());
                for start in starts {
                    let expected = haystack[start..]
                        .find(expected_text.as_ref())
                        .map(|relative| start + relative);
                    assert_eq!(
                        pattern.find_from(haystack, start),
                        expected,
                        "raw={raw:?} haystack={haystack:?} start={start}"
                    );
                }
            }
        }
    }

    #[test]
    fn recompute_boundaries_exact_match_produces_full_boundary_set() {
        let p1 = "Hello world";
        let p2 = "Second page text";
        let p3 = "Third page here";
        let content = format!("{p1}\n\n{p2}\n\n{p3}");

        let pages = vec![make_page(1, p1), make_page(2, p2), make_page(3, p3)];
        let boundaries = recompute_boundaries_from_pages(&content, &pages);

        assert_eq!(boundaries.len(), 3, "all pages should resolve to boundaries");
        assert_eq!(&content[boundaries[0].byte_start..boundaries[0].byte_end], p1);
        assert_eq!(&content[boundaries[1].byte_start..boundaries[1].byte_end], p2);
        assert_eq!(&content[boundaries[2].byte_start..boundaries[2].byte_end], p3);
    }

    /// #3880: a page whose rendering diverges used to anchor on a far-away repeat of its first
    /// line, which moved the cursor past every page after it.
    #[test]
    fn recompute_boundaries_ignores_a_distant_repeat_of_a_first_line() {
        let p1 = "Opening page text";
        let p2_raw = "Notes\n\nthe body of this page was rewritten by rendering";
        let p2_rendered = "Remarks\n\nan entirely different rendering of the page";
        let p3 = "Closing page text";
        let filler = "unrelated filler line\n".repeat(PAGE_SEARCH_SLACK / 8);
        let content = format!("{p1}\n\n{p2_rendered}\n\n{p3}\n\n{filler}\n\nNotes");

        let pages = vec![make_page(1, p1), make_page(2, p2_raw), make_page(3, p3)];
        let boundaries = recompute_boundaries_from_pages(&content, &pages);

        assert_eq!(boundaries.len(), 3);
        let p3_start = content.find(p3).unwrap();
        assert_eq!(&content[boundaries[2].byte_start..boundaries[2].byte_end], p3);
        assert!(
            boundaries[1].byte_end <= p3_start,
            "page 2 must stay before page 3, got {:?}",
            boundaries[1]
        );
    }

    #[test]
    fn recompute_boundaries_does_not_anchor_a_page_on_a_bare_list_marker() {
        let first = "Tools\n\n-\n\nAlpha writes one-off letters";
        let second = "-\n\nAccess: writers need no press";
        let content = "Tools\n\n- \n\nAlpha writes one-off letters\n\n- \n\nAccess: writers need no press";
        let pages = vec![make_page(1, first), make_page(2, second)];

        let boundaries = recompute_boundaries_from_pages(content, &pages);

        // Each page is found whole, with the space the rendering keeps after its list marker.
        let second_start = content.find("- \n\nAccess").unwrap();
        assert_eq!(
            boundaries
                .iter()
                .map(|boundary| (boundary.page_number, boundary.byte_start, boundary.byte_end))
                .collect::<Vec<_>>(),
            [(1, 0, first.len() + 1), (2, second_start, content.len())]
        );
    }

    #[test]
    fn leading_markers_are_taken_only_from_their_own_lines_after_the_page_before() {
        let content = "one -\n\n- \n\n*\n\ntwo";
        let two = content.find("two").unwrap();
        let start = |floor, page| start_at_leading_markers(content, floor, two, page);

        assert_eq!(start(0, "-\n\n*\n\ntwo"), content.find("- ").unwrap());
        assert_eq!(start(0, "*\n\ntwo"), content.find('*').unwrap());
        assert_eq!(start(0, "-\n\n-\n\n*\n\ntwo"), content.find("- ").unwrap());
        assert_eq!(
            start(content.find('*').unwrap(), "-\n\n*\n\ntwo"),
            content.find('*').unwrap()
        );
        assert_eq!(start(0, "two"), two);
    }

    /// A page whose rendering diverges anchors on its first line with a letter, not on the bare list
    /// marker that also stands in the page before, and starts at its own marker in front of that line.
    #[test]
    fn recompute_boundaries_anchors_a_diverged_list_page_on_its_first_words() {
        let first = "Tools\n\n-\n\nAlpha writes one-off letters";
        let second = "-\n\nAccess: writers need no press\n\nraw tail";
        let content = "Tools\n\n- \n\nAlpha writes one-off letters\n\n- \n\nAccess: writers need no press\n\nnew tail";
        let pages = vec![make_page(1, first), make_page(2, second)];

        let boundaries = recompute_boundaries_from_pages(content, &pages);

        assert_eq!(boundaries[1].byte_start, content.find("- \n\nAccess").unwrap());
    }

    /// A page that follows more than the slack of text that belongs to no page is still found.
    #[test]
    fn recompute_boundaries_finds_a_page_past_the_search_window() {
        let p1 = "x".repeat(100);
        let p2 = "second page text";
        let gap = "unpaged ".repeat(PAGE_SEARCH_SLACK / 8 + 1000);
        let content = format!("{p1}\n\n{gap}\n\n{p2}");

        let pages = vec![make_page(1, p1.clone()), make_page(2, p2)];
        let boundaries = recompute_boundaries_from_pages(&content, &pages);

        assert_eq!(&content[boundaries[0].byte_start..boundaries[0].byte_end], p1);
        assert_eq!(&content[boundaries[1].byte_start..boundaries[1].byte_end], p2);
    }

    /// A first line repeated inside the window is not taken for the page while the exact page follows
    /// the window.
    #[test]
    fn recompute_boundaries_prefers_an_exact_page_past_the_window_to_a_repeated_first_line() {
        let p1 = "first page text";
        let p2 = "Notes\n\nbody";
        let gap = format!("Notes {}", "unpaged ".repeat(PAGE_SEARCH_SLACK / 8 + 1000));
        let content = format!("{p1}\n\n{gap}\n\n{p2}");
        let pages = vec![make_page(1, p1), make_page(2, p2)];

        let boundaries = recompute_boundaries_from_pages(&content, &pages);

        assert_eq!(&content[boundaries[1].byte_start..boundaries[1].byte_end], p2);
    }

    /// The retry on the whole text is budgeted: once pages that match nowhere have used it up, an
    /// exact page beyond the window is interpolated instead of searched for.
    #[test]
    fn recompute_boundaries_retry_budget_bounds_the_search_for_a_far_page() {
        let target = "the far page";
        let content = format!("{}\n\n{target}", "filler line\n".repeat(PAGE_SEARCH_SLACK));
        let mut pages: Vec<PageContent> = (1..=PAGE_RETRY_SCANS as u32 + 1)
            .map(|n| make_page(n, format!("absent-{n}")))
            .collect();
        let far = PAGE_RETRY_SCANS as u32 + 2;
        pages.push(make_page(far, target));

        let boundaries = recompute_boundaries_from_pages(&content, &pages);

        let last = boundaries.last().unwrap();
        assert_eq!(last.page_number, far);
        assert_ne!(&content[last.byte_start..last.byte_end], target);
    }

    /// Pages whose first line matches but whose body differs do not use up the retry budget a later
    /// exact page needs (#4589).
    #[test]
    fn recompute_boundaries_drifted_pages_do_not_starve_a_later_exact_page() {
        for k in [2usize, 4, 8, 16, 40] {
            let mut content = String::new();
            let mut pages = Vec::new();
            for i in 0..k {
                content.push_str(&format!("Head{i}\n\nrendered {}\n\n", "b".repeat(300)));
                pages.push(make_page(i as u32 + 1, format!("Head{i}\n\nraw {}", "a".repeat(300))));
            }
            content.push_str(&"unpaged filler. ".repeat(20000));
            let want = content.len();
            content.push_str("the exact far page");
            pages.push(make_page(k as u32 + 1, "the exact far page"));

            let boundaries = recompute_boundaries_from_pages(&content, &pages);

            assert_eq!(boundaries.last().unwrap().byte_start, want, "k={k}");
        }
    }

    /// The anchored retry budget covers more than one drifted page. Each page whose first line
    /// matches spends a retry on its own, so two of them must still leave enough budget for a
    /// target that only matches beyond the search window.
    #[test]
    fn recompute_boundaries_anchored_retry_budget_covers_several_drifted_pages() {
        let mut content = String::new();
        let mut pages = Vec::new();
        for i in 0..2 {
            content.push_str(&format!("Head{i}\n\nrendered {}\n\n", "b".repeat(300)));
            pages.push(make_page(i as u32 + 1, format!("Head{i}\n\nraw {}", "a".repeat(300))));
        }
        let target = "TargetHead\n\nexact target body";
        content.push_str(&format!(
            "TargetHead\n\nwrong target body\n\n{}",
            "filler line\n".repeat(10_000)
        ));
        let target_start = content.len();
        content.push_str(target);
        pages.push(make_page(3, target));

        let boundaries = recompute_boundaries_from_pages(&content, &pages);

        assert_eq!(
            boundaries[2].byte_start, target_start,
            "the anchored retry budget must survive two drifted pages to find the exact target"
        );
        assert_eq!(&content[boundaries[2].byte_start..boundaries[2].byte_end], target);
    }

    /// The page search window is twice the unplaced plus current page length plus the slack:
    /// a first line lying in the slack past the expected end is still anchored (#4408).
    #[test]
    fn locate_page_boundaries_searches_the_slack_past_the_window_end() {
        let anchor = "Slack anchor line";
        let page = format!("{anchor}\n\nbody that rendering changed");
        let normalized_len = normalize_page_content(&page).len();
        let window_end = normalized_len * 2;
        let at = window_end + PAGE_SEARCH_SLACK / 2;
        let content = format!("{}{anchor}", "x".repeat(at));

        let located = locate_page_boundaries(&content, &[make_page(1, page)]);

        assert_eq!(
            located[0].as_ref().map(|boundary| boundary.byte_start),
            Some(at),
            "a page in the slack must be anchored at its first line"
        );
    }

    /// The current page's length enters the window doubled (#4408).
    #[test]
    fn locate_page_boundaries_doubles_the_page_length_in_the_search_window() {
        let anchor = "Factor anchor";
        let body = "b".repeat(2048);
        let page = format!("{anchor}\n{body}");
        let normalized_len = normalize_page_content(&page).len();
        let at = normalized_len + PAGE_SEARCH_SLACK + 1024;
        let content = format!("{}{anchor}", "x".repeat(at));

        let located = locate_page_boundaries(&content, &[make_page(1, page)]);

        assert_eq!(
            located[0].as_ref().map(|boundary| boundary.byte_start),
            Some(at),
            "a page between one and two lengths past the slack must be anchored"
        );
    }

    /// The window is relative to the search cursor, not the start of the content (#4408).
    #[test]
    fn locate_page_boundaries_starts_the_window_at_the_search_offset() {
        let anchor = "Offset anchor";
        let page2 = format!("{anchor}\n{}", "b".repeat(2048));
        let page2_len = normalize_page_content(&page2).len();
        let at = page2_len * 2 + PAGE_SEARCH_SLACK + 1024;
        let page1 = "p".repeat(4096);
        let content = format!("{page1}{}{anchor}", "x".repeat(at - page1.len()));
        let pages = vec![make_page(1, page1), make_page(2, page2)];

        let located = locate_page_boundaries(&content, &pages);

        assert_eq!(located[0].as_ref().map(|boundary| boundary.byte_start), Some(0));
        assert_eq!(
            located[1].as_ref().map(|boundary| boundary.byte_start),
            Some(at),
            "the window must start at the previous page's end"
        );
    }

    /// A first-line anchor advances the cursor by one line, so the rest of the anchored page
    /// stays unplaced and widens the next page's window (#4408).
    #[test]
    fn locate_page_boundaries_keeps_the_unplaced_rest_of_a_first_line_anchor() {
        let first = "PageOneAnchor";
        let page1 = format!("{first}\n{}", "b".repeat(4096));
        let second = "PageTwoAnchor";
        let page2 = format!("{second}\nz");
        let page2_len = normalize_page_content(&page2).len();
        let unplaced_zero_window_end = first.len() + page2_len * 2;
        let at = unplaced_zero_window_end + PAGE_SEARCH_SLACK + 1024;
        let content = format!("{first}{}{second}", "x".repeat(at - first.len()));
        let pages = vec![make_page(1, page1), make_page(2, page2)];

        let located = locate_page_boundaries(&content, &pages);

        assert_eq!(located[0].as_ref().map(|boundary| boundary.byte_start), Some(0));
        assert_eq!(
            located[1].as_ref().map(|boundary| boundary.byte_start),
            Some(at),
            "the anchored page's unplaced remainder must widen the next window"
        );
    }

    /// A whole-text retry runs only when the window was truncated; when the window already
    /// covers the content it must not spend the retry budget (#4408).
    #[test]
    fn locate_page_boundaries_skips_retry_when_the_window_covers_the_content() {
        let content_len = 96 * 1024;
        let absent_len = 16 * 1024;
        let mut pages: Vec<PageContent> = (0..4)
            .map(|index| {
                let filler = char::from(b'a' + index as u8).to_string();
                make_page(index + 1, filler.repeat(absent_len))
            })
            .collect();
        let present_len = 256;
        let present = "Present page ".to_string() + &"p".repeat(present_len - "Present page ".len());
        let far = "Far page ".to_string() + &"f".repeat(present_len - "Far page ".len());
        let filler_len = content_len - present_len - far.len();
        let content = format!("{present}{}{far}", "x".repeat(filler_len));
        let far_start = content.len() - far.len();
        pages.push(make_page(5, present));
        pages.push(make_page(6, far));

        let located = locate_page_boundaries(&content, &pages);

        assert_eq!(located.len(), 6);
        assert!(located[..4].iter().all(Option::is_none), "{located:?}");
        assert_eq!(
            located[4].as_ref().map(|boundary| boundary.byte_start),
            Some(0),
            "the exact page resets the cursor"
        );
        assert_eq!(
            located[5].as_ref().map(|boundary| boundary.byte_start),
            Some(far_start),
            "the retry budget must survive pages whose window already covered the content"
        );
    }

    /// The search window covers a first-line repeat only while the preceding pages are
    /// unplaced; an exact match resets that unplaced length to zero (#4408).
    #[test]
    fn locate_page_boundaries_resets_unplaced_after_an_exact_match() {
        let page1 = "q".repeat(5000);
        let present_len = 256;
        let present = "Present page ".to_string() + &"p".repeat(present_len - "Present page ".len());
        let anchor = "PageThreeAnchor";
        let page3 = format!("{anchor}\n{}", "b".repeat(64));
        let page3_len = normalize_page_content(&page3).len();
        let correct_window_end = present.len() + page3_len * 2;
        let at = correct_window_end + PAGE_SEARCH_SLACK + 1024;
        let content = format!("{present}{}{anchor}", "x".repeat(at - present.len()));
        let pages = vec![make_page(1, page1), make_page(2, present), make_page(3, page3)];

        let located = locate_page_boundaries(&content, &pages);

        assert_eq!(located[1].as_ref().map(|boundary| boundary.byte_start), Some(0));
        assert!(
            located[2].is_none(),
            "the exact match must reset the unplaced length before the next window: {located:?}"
        );
    }

    /// The window end can fall inside a multi-byte character.
    #[test]
    fn recompute_boundaries_window_end_inside_a_multibyte_character() {
        let p1 = "a";
        let window_end = 2 * p1.len() + PAGE_SEARCH_SLACK;
        let content = format!("{p1}{}{}", "x".repeat(window_end - 1 - p1.len()), "\u{20ac}".repeat(10));
        assert!(!content.is_char_boundary(window_end));

        let boundaries = recompute_boundaries_from_pages(&content, &[make_page(1, p1)]);

        assert_eq!(&content[boundaries[0].byte_start..boundaries[0].byte_end], p1);
    }

    /// A page the first-line fallback anchored advances the cursor by one line only, so the
    /// next page may start further ahead than the window of a page that was placed exactly.
    #[test]
    fn recompute_boundaries_finds_the_page_after_a_long_first_line_match() {
        let body = "word ".repeat(PAGE_SEARCH_SLACK);
        let p1_raw = format!("Heading one\n\n{body}");
        let p1_rendered = format!("Heading one\n\nX{body}");
        let p2 = "Second page text";
        let content = format!("{p1_rendered}\n\n{p2}");

        let pages = vec![make_page(1, p1_raw), make_page(2, p2)];
        let boundaries = recompute_boundaries_from_pages(&content, &pages);

        assert_eq!(&content[boundaries[1].byte_start..boundaries[1].byte_end], p2);
    }

    #[test]
    fn recompute_boundaries_raw_content_causes_interpolated_page() {
        let p1_clean = "Hello world";
        let p2_raw = "ab\x01cd";
        let p2_clean = "ab-cd";
        let p3_clean = "Third page";
        let content = format!("{p1_clean}\n\n{p2_clean}\n\n{p3_clean}");

        let pages = vec![make_page(1, p1_clean), make_page(2, p2_raw), make_page(3, p3_clean)];
        let boundaries = recompute_boundaries_from_pages(&content, &pages);

        assert_eq!(
            boundaries.len(),
            3,
            "every page must get a boundary, including unlocatable ones"
        );
        assert_eq!(boundaries[0].page_number, 1);
        assert_eq!(
            boundaries[1].page_number, 2,
            "unlocatable page 2 must be interpolated, not skipped"
        );
        assert_eq!(boundaries[2].page_number, 3);

        for w in boundaries.windows(2) {
            assert!(
                w[0].byte_end <= w[1].byte_start,
                "boundaries must be non-overlapping: {:?} then {:?}",
                w[0],
                w[1]
            );
        }
        assert!(boundaries[1].byte_start <= boundaries[1].byte_end);
        assert!(boundaries[1].byte_end <= content.len());
        assert!(boundaries[1].byte_start >= boundaries[0].byte_end);
        assert!(boundaries[1].byte_end <= boundaries[2].byte_start);
    }

    #[test]
    fn recompute_boundaries_fallback_length_overshoot_does_not_cascade() {
        let page_a_raw = "Start marker\n\nExtra padding text that never appears in the final rendering";
        let content = "Start marker\n\nNext page text";

        let pages = vec![make_page(1, page_a_raw), make_page(2, "Next page text")];
        let boundaries = recompute_boundaries_from_pages(content, &pages);

        assert_eq!(
            boundaries.len(),
            2,
            "both pages must resolve; overshoot must not skip page 2"
        );
        assert_eq!(boundaries[0].page_number, 1);
        assert_eq!(boundaries[1].page_number, 2);
        assert!(
            boundaries[0].byte_end <= boundaries[1].byte_start,
            "overshot page 1 end ({}) must be clamped below page 2 start ({})",
            boundaries[0].byte_end,
            boundaries[1].byte_start
        );
        assert_eq!(
            &content[boundaries[1].byte_start..boundaries[1].byte_end],
            "Next page text",
            "page 2 must resolve via exact match once the search cursor isn't overshot"
        );
    }

    #[test]
    fn recompute_boundaries_cleaned_content_resolves_all_pages() {
        let p1_clean = "Hello world";
        let p2_clean = "ab-cd";
        let p3_clean = "Third page";
        let content = format!("{p1_clean}\n\n{p2_clean}\n\n{p3_clean}");

        let pages = vec![make_page(1, p1_clean), make_page(2, p2_clean), make_page(3, p3_clean)];
        let boundaries = recompute_boundaries_from_pages(&content, &pages);

        assert_eq!(boundaries.len(), 3, "all pages should resolve after fix");
        assert_eq!(&content[boundaries[1].byte_start..boundaries[1].byte_end], p2_clean);
    }

    #[test]
    fn recompute_boundaries_trailing_space_pages_all_resolve() {
        let p1_raw = "Heading \n\nBody paragraph one. ";
        let p2_raw = "Second heading \n\nBody paragraph two. ";
        let p3_raw = "Conclusion. ";

        let p1_norm = "Heading\n\nBody paragraph one.";
        let p2_norm = "Second heading\n\nBody paragraph two.";
        let p3_norm = "Conclusion.";
        let content = format!("{p1_norm}\n\n{p2_norm}\n\n{p3_norm}");

        let pages = vec![make_page(1, p1_raw), make_page(2, p2_raw), make_page(3, p3_raw)];
        let boundaries = recompute_boundaries_from_pages(&content, &pages);

        assert_eq!(boundaries.len(), 3, "all pages must resolve despite trailing spaces");
        assert_eq!(&content[boundaries[0].byte_start..boundaries[0].byte_end], p1_norm);
        assert_eq!(&content[boundaries[1].byte_start..boundaries[1].byte_end], p2_norm);
        assert_eq!(&content[boundaries[2].byte_start..boundaries[2].byte_end], p3_norm);
    }

    #[test]
    fn recompute_boundaries_after_ocr_fills_scanned_pdf() {
        let p1_ocr = "Invoice\n\nBill To: Acme Corp";
        let p2_ocr = "Line items\n\nProduct A  $100.00";
        let p3_ocr = "Total: $100.00";

        let pages = vec![make_page(1, p1_ocr), make_page(2, p2_ocr), make_page(3, p3_ocr)];

        let combined: String = pages
            .iter()
            .filter(|p| !p.content.trim().is_empty())
            .map(|p| p.content.trim())
            .collect::<Vec<_>>()
            .join("\n\n");

        let boundaries = recompute_boundaries_from_pages(&combined, &pages);

        assert_eq!(boundaries.len(), 3, "all OCR-filled pages should resolve to boundaries");

        for b in &boundaries {
            assert!(
                b.byte_start <= b.byte_end,
                "page {} boundary start ({}) must not exceed end ({})",
                b.page_number,
                b.byte_start,
                b.byte_end
            );
            assert!(
                b.byte_end <= combined.len(),
                "page {} byte_end ({}) exceeds combined content length ({})",
                b.page_number,
                b.byte_end,
                combined.len()
            );
        }

        let p1 = &boundaries[0];
        assert!(
            combined[p1.byte_start..p1.byte_end].contains("Invoice"),
            "page 1 boundary should cover the OCR text starting with 'Invoice'"
        );

        let p3 = &boundaries[2];
        assert!(
            combined[p3.byte_start..p3.byte_end].contains("Total"),
            "page 3 boundary should cover the OCR text containing 'Total'"
        );
    }

    fn make_result_with_formatted(plain: &str, formatted: &str) -> ExtractedDocument {
        ExtractedDocument {
            content: plain.to_string(),
            formatted_content: Some(formatted.to_string()),
            mime_type: std::borrow::Cow::Borrowed("application/pdf"),
            ..Default::default()
        }
    }

    fn make_result_with_pages_and_formatted(
        plain: &str,
        formatted: &str,
        pages: Vec<crate::types::PageContent>,
    ) -> ExtractedDocument {
        ExtractedDocument {
            content: plain.to_string(),
            formatted_content: Some(formatted.to_string()),
            pages: Some(pages),
            mime_type: std::borrow::Cow::Borrowed("application/pdf"),
            ..Default::default()
        }
    }

    fn markdown_chunking_config() -> crate::core::config::ExtractionConfig {
        crate::core::config::ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Markdown,
            chunking: Some(crate::core::config::ChunkingConfig {
                max_size: 2000,
                overlap: 0,
                trim: true,
                chunker_type: crate::chunking::ChunkerType::Markdown,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn chunks_content_is_markdown_when_output_format_is_markdown() {
        let plain = "SH-001 Luca Bianchi Common Germany 3500000\nSH-002 Jeni Doe Common Singapore 2800000";
        let markdown = "| SH-001 | Luca Bianchi | Common | Germany | 3,500,000 |\n\
                        | SH-002 | Jeni Doe | Common | Singapore | 2,800,000 |";

        let config = markdown_chunking_config();
        let mut result = make_result_with_formatted(plain, markdown);

        execute_chunking(&mut result, &config, None).unwrap();

        let chunks = result.chunks.expect("chunks must be populated");
        assert!(!chunks.is_empty());
        for chunk in &chunks {
            assert!(
                chunk.content.contains('|'),
                "chunk content must be markdown (contain '|'), got: {:?}",
                chunk.content
            );
        }
        for chunk in &chunks {
            assert!(
                !chunk.content.starts_with("SH-001 Luca"),
                "chunk content must not be plain text, got: {:?}",
                chunk.content
            );
        }
        assert!(
            result.formatted_content.is_some(),
            "formatted_content must not be consumed by chunking"
        );
    }

    #[test]
    fn chunks_content_is_plain_when_output_format_is_plain() {
        let plain = "# Heading\n\nRow one content\nRow two content";
        let heading_source = "# Heading\n\nRow one content\nRow two content";

        let config = crate::core::config::ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Plain,
            chunking: Some(crate::core::config::ChunkingConfig {
                max_size: 2000,
                overlap: 0,
                trim: true,
                chunker_type: crate::chunking::ChunkerType::Markdown,
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut result = ExtractedDocument {
            content: plain.to_string(),
            formatted_content: Some(heading_source.to_string()),
            mime_type: std::borrow::Cow::Borrowed("text/plain"),
            ..Default::default()
        };

        execute_chunking(&mut result, &config, None).unwrap();

        let chunks = result.chunks.expect("chunks must be populated");
        assert!(!chunks.is_empty());
        let all_content: String = chunks.iter().map(|c| c.content.as_str()).collect::<Vec<_>>().join(" ");
        assert!(
            all_content.contains("Row one content") || all_content.contains("Heading"),
            "plain-mode chunks must contain source text, got: {:?}",
            all_content
        );
        assert!(
            result.formatted_content.is_some(),
            "Plain path must not consume formatted_content"
        );
    }

    #[test]
    fn chunks_content_matches_when_no_formatted_content_and_markdown_format() {
        let plain = "Some plain text without markdown pre-render";

        let config = markdown_chunking_config();
        let mut result = ExtractedDocument {
            content: plain.to_string(),
            formatted_content: None,
            mime_type: std::borrow::Cow::Borrowed("text/plain"),
            ..Default::default()
        };

        execute_chunking(&mut result, &config, None).unwrap();

        let chunks = result.chunks.expect("chunks must be populated");
        assert!(!chunks.is_empty());
        assert_eq!(chunks[0].content, plain);
    }

    #[test]
    fn chunks_content_uses_formatted_content_for_djot_output_format() {
        let plain = "row one data\nrow two data";
        let djot = "{row one | data}\n{row two | data}";

        let config = crate::core::config::ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Djot,
            chunking: Some(crate::core::config::ChunkingConfig {
                max_size: 2000,
                overlap: 0,
                trim: true,
                chunker_type: crate::chunking::ChunkerType::Text,
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut result = make_result_with_formatted(plain, djot);

        execute_chunking(&mut result, &config, None).unwrap();

        let chunks = result.chunks.expect("chunks must be populated");
        assert!(!chunks.is_empty());
        let all_content: String = chunks.iter().map(|c| c.content.as_str()).collect::<Vec<_>>().join("\n");
        assert!(
            all_content.contains('{'),
            "chunk content must use djot formatted_content, got: {:?}",
            all_content
        );
        assert!(
            !all_content.starts_with("row one data\nrow two"),
            "chunk content must not be plain text, got: {:?}",
            all_content
        );
    }

    #[test]
    fn chunk_page_metadata_is_none_when_pages_field_absent() {
        let plain = "Page one content\n\nPage two content";
        let markdown = "# Page one\n\nPage one content\n\n# Page two\n\nPage two content";

        let config = markdown_chunking_config();
        let mut result = make_result_with_formatted(plain, markdown);

        execute_chunking(&mut result, &config, None).unwrap();

        let chunks = result.chunks.expect("chunks must be populated");
        assert!(!chunks.is_empty());
        for chunk in &chunks {
            assert!(
                chunk.metadata.first_page.is_none(),
                "first_page must be None when result.pages is absent, got: {:?}",
                chunk.metadata.first_page
            );
        }
    }

    #[test]
    fn chunk_page_provenance_present_for_markdown_output_with_pages() {
        let p1 = "Introduction text for page one";
        let p2 = "Conclusion text for page two";
        let plain = format!("{p1}\n\n{p2}");
        let markdown = format!("# Introduction\n\n{p1}\n\n# Conclusion\n\n{p2}");

        let pages = vec![make_page(1, p1), make_page(2, p2)];
        let config = markdown_chunking_config();
        let mut result = make_result_with_pages_and_formatted(&plain, &markdown, pages);

        execute_chunking(&mut result, &config, None).unwrap();

        let chunks = result.chunks.expect("chunks must be populated");
        assert!(!chunks.is_empty(), "chunks must be non-empty");
        let has_provenance = chunks.iter().any(|c| c.metadata.first_page.is_some());
        assert!(
            has_provenance,
            "at least one chunk must carry first_page when result.pages is populated and output_format=Markdown"
        );
    }

    #[test]
    fn chunk_page_provenance_single_page_markdown_output() {
        let p1 = "Single page content for the document";
        let markdown = format!("# Document\n\n{p1}");

        let pages = vec![make_page(1, p1)];
        let config = markdown_chunking_config();
        let mut result = ExtractedDocument {
            content: p1.to_string(),
            formatted_content: Some(markdown),
            pages: Some(pages),
            mime_type: std::borrow::Cow::Borrowed("application/pdf"),
            ..Default::default()
        };

        execute_chunking(&mut result, &config, None).unwrap();

        let chunks = result
            .chunks
            .expect("chunks must be Some(...) — not null — for single-page with chunking configured");
        assert!(!chunks.is_empty(), "chunks must be non-empty when content is present");
        let has_page_one = chunks.iter().any(|c| c.metadata.first_page == Some(1));
        assert!(
            has_page_one,
            "single-page chunk must have first_page = Some(1) for markdown output, got: {:?}",
            chunks.iter().map(|c| c.metadata.first_page).collect::<Vec<_>>()
        );
    }

    #[test]
    fn chunk_page_provenance_plain_output_unaffected_by_formatted_boundaries() {
        let p1 = "First page text";
        let p2 = "Second page text";
        let plain = format!("{p1}\n\n{p2}");
        let heading_source = format!("# Doc\n\n{p1}\n\n# End\n\n{p2}");

        let pages = vec![make_page(1, p1), make_page(2, p2)];
        let config = crate::core::config::ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Plain,
            chunking: Some(crate::core::config::ChunkingConfig {
                max_size: 2000,
                overlap: 0,
                trim: true,
                chunker_type: crate::chunking::ChunkerType::Markdown,
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut result = ExtractedDocument {
            content: plain.clone(),
            formatted_content: Some(heading_source),
            pages: Some(pages),
            mime_type: std::borrow::Cow::Borrowed("application/pdf"),
            ..Default::default()
        };

        execute_chunking(&mut result, &config, None).unwrap();

        let chunks = result.chunks.expect("chunks must be populated");
        assert!(!chunks.is_empty());
        for chunk in &chunks {
            assert!(
                !chunk.content.contains("# Doc"),
                "plain-output chunks must not contain markdown heading syntax"
            );
        }
        let has_provenance = chunks.iter().any(|c| c.metadata.first_page.is_some());
        assert!(
            has_provenance,
            "plain-output chunks must carry page provenance when result.pages is set"
        );
    }

    #[test]
    fn chunk_page_provenance_html_output_ascii_content() {
        let p1 = "Introduction section content";
        let p2 = "Conclusion section content";
        let plain = format!("{p1}\n\n{p2}");
        let html = format!("<p>{p1}</p>\n<p>{p2}</p>");

        let pages = vec![make_page(1, p1), make_page(2, p2)];
        let config = crate::core::config::ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Html,
            chunking: Some(crate::core::config::ChunkingConfig {
                max_size: 2000,
                overlap: 0,
                trim: true,
                chunker_type: crate::chunking::ChunkerType::Text,
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut result = ExtractedDocument {
            content: plain,
            formatted_content: Some(html),
            pages: Some(pages),
            mime_type: std::borrow::Cow::Borrowed("application/pdf"),
            ..Default::default()
        };

        execute_chunking(&mut result, &config, None).unwrap();

        let chunks = result.chunks.expect("chunks must be populated for HTML output");
        assert!(!chunks.is_empty());
        let has_provenance = chunks.iter().any(|c| c.metadata.first_page.is_some());
        assert!(
            has_provenance,
            "HTML output with ASCII page text must carry page provenance; got: {:?}",
            chunks.iter().map(|c| c.metadata.first_page).collect::<Vec<_>>()
        );
    }

    #[test]
    fn chunk_page_provenance_html_output_recovers_via_interpolation_for_html_special_chars() {
        let p1_raw = "AT&T quarterly report";
        let plain = p1_raw.to_string();
        let html = "<p>AT&amp;T quarterly report</p>".to_string();

        let pages = vec![make_page(1, p1_raw)];
        let config = crate::core::config::ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Html,
            chunking: Some(crate::core::config::ChunkingConfig {
                max_size: 2000,
                overlap: 0,
                trim: true,
                chunker_type: crate::chunking::ChunkerType::Text,
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut result = ExtractedDocument {
            content: plain,
            formatted_content: Some(html),
            pages: Some(pages),
            mime_type: std::borrow::Cow::Borrowed("application/pdf"),
            ..Default::default()
        };

        execute_chunking(&mut result, &config, None).unwrap();

        let chunks = result.chunks.expect("chunks must still be produced");
        assert!(!chunks.is_empty());
        for chunk in &chunks {
            assert_eq!(
                chunk.metadata.first_page,
                Some(1),
                "single un-locatable page must still be interpolated to page 1, got: {:?}",
                chunk.metadata.first_page
            );
            assert_eq!(chunk.metadata.last_page, Some(1));
        }
    }

    #[test]
    fn chunk_page_provenance_djot_output_with_pages() {
        let p1 = "Djot page one text";
        let p2 = "Djot page two text";
        let plain = format!("{p1}\n\n{p2}");
        let djot = format!("# Section One\n\n{p1}\n\n# Section Two\n\n{p2}");

        let pages = vec![make_page(1, p1), make_page(2, p2)];
        let config = crate::core::config::ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Djot,
            chunking: Some(crate::core::config::ChunkingConfig {
                max_size: 2000,
                overlap: 0,
                trim: true,
                chunker_type: crate::chunking::ChunkerType::Text,
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut result = ExtractedDocument {
            content: plain,
            formatted_content: Some(djot),
            pages: Some(pages),
            mime_type: std::borrow::Cow::Borrowed("application/pdf"),
            ..Default::default()
        };

        execute_chunking(&mut result, &config, None).unwrap();

        let chunks = result.chunks.expect("chunks must be populated for Djot output");
        assert!(!chunks.is_empty());
        let has_provenance = chunks.iter().any(|c| c.metadata.first_page.is_some());
        assert!(
            has_provenance,
            "Djot output must carry page provenance when result.pages is populated"
        );
    }

    #[test]
    fn chunk_page_provenance_multi_chunk_single_page() {
        let p1 = "Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi";
        let plain = p1.to_string();
        let markdown = format!("# Doc\n\n{p1}");

        let pages = vec![make_page(1, p1)];
        let config = crate::core::config::ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Markdown,
            chunking: Some(crate::core::config::ChunkingConfig {
                max_size: 20,
                overlap: 0,
                trim: true,
                chunker_type: crate::chunking::ChunkerType::Text,
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut result = ExtractedDocument {
            content: plain,
            formatted_content: Some(markdown),
            pages: Some(pages),
            mime_type: std::borrow::Cow::Borrowed("application/pdf"),
            ..Default::default()
        };

        execute_chunking(&mut result, &config, None).unwrap();

        let chunks = result.chunks.expect("chunks must be populated");
        assert!(chunks.len() > 1, "small cap must produce multiple chunks");
        for chunk in &chunks {
            if chunk.metadata.first_page.is_some() {
                assert_eq!(
                    chunk.metadata.first_page,
                    Some(1),
                    "all chunks of a single-page document must have first_page = Some(1)"
                );
                assert_eq!(
                    chunk.metadata.last_page,
                    Some(1),
                    "all chunks of a single-page document must have last_page = Some(1)"
                );
            }
        }
        let attributed = chunks.iter().filter(|c| c.metadata.first_page.is_some()).count();
        assert!(attributed > 0, "at least one chunk must be attributed to page 1");
    }

    fn plain_chunking_config() -> crate::core::config::ExtractionConfig {
        crate::core::config::ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Plain,
            chunking: Some(crate::core::config::ChunkingConfig {
                max_size: 2000,
                overlap: 0,
                trim: true,
                chunker_type: crate::chunking::ChunkerType::Text,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn chunk_page_provenance_single_page_plain_output() {
        let p1 = "Single page plain text content for the document";
        let config = plain_chunking_config();
        let mut result = ExtractedDocument {
            content: p1.to_string(),
            pages: Some(vec![make_page(1, p1)]),
            mime_type: std::borrow::Cow::Borrowed("application/pdf"),
            ..Default::default()
        };

        execute_chunking(&mut result, &config, None).unwrap();

        let chunks = result.chunks.expect("chunks must be Some for plain single-page");
        assert!(!chunks.is_empty());
        for chunk in &chunks {
            assert_eq!(chunk.metadata.first_page, Some(1));
            assert_eq!(chunk.metadata.last_page, Some(1));
        }
    }

    #[test]
    fn chunk_page_provenance_single_page_plain_output_content_empty_produces_empty_chunks() {
        let config = plain_chunking_config();
        let mut result = ExtractedDocument {
            content: String::new(),
            pages: Some(vec![make_page(1, "")]),
            mime_type: std::borrow::Cow::Borrowed("application/pdf"),
            ..Default::default()
        };

        execute_chunking(&mut result, &config, None).unwrap();

        let chunks = result
            .chunks
            .expect("chunks must be Some([]) not None for empty content");
        assert!(chunks.is_empty());
    }

    #[test]
    #[cfg(feature = "chunking")]
    fn clamp_boundaries_to_text_caps_stale_offsets_within_text() {
        use crate::chunking::validation::validate_utf8_boundaries;

        let text = "rendered content that is shorter than the raw extractor text";
        let stale = [PageBoundary {
            page_number: 1,
            byte_start: 0,
            byte_end: text.len() + 926,
        }];
        assert!(validate_utf8_boundaries(text, &stale).is_err());

        let clamped = clamp_boundaries_to_text(&stale, text);
        assert_eq!(clamped[0].byte_start, 0);
        assert_eq!(clamped[0].byte_end, text.len());
        assert!(validate_utf8_boundaries(text, &clamped).is_ok());

        let valid = [PageBoundary {
            page_number: 2,
            byte_start: 0,
            byte_end: 10,
        }];
        let unchanged = clamp_boundaries_to_text(&valid, text);
        assert_eq!(unchanged[0].byte_start, 0);
        assert_eq!(unchanged[0].byte_end, 10);
        assert_eq!(unchanged[0].page_number, 2);

        let multibyte = "héllo";
        let mid = [PageBoundary {
            page_number: 1,
            byte_start: 0,
            byte_end: 100,
        }];
        let mb = clamp_boundaries_to_text(&mid, multibyte);
        assert_eq!(mb[0].byte_end, multibyte.len());
        assert!(multibyte.is_char_boundary(mb[0].byte_end));
    }

    type ChunkSummary = (String, Option<u32>, Option<u32>, usize, usize);

    fn chunk_summary(result: &ExtractedDocument) -> Vec<ChunkSummary> {
        result
            .chunks
            .as_ref()
            .expect("chunks must be populated")
            .iter()
            .map(|c| {
                (
                    c.content.clone(),
                    c.metadata.first_page,
                    c.metadata.last_page,
                    c.metadata.byte_start,
                    c.metadata.byte_end,
                )
            })
            .collect()
    }

    fn three_page_chunking_config(output_format: crate::core::config::OutputFormat) -> ExtractionConfig {
        crate::core::config::ExtractionConfig {
            output_format,
            chunking: Some(crate::core::config::ChunkingConfig {
                max_size: 40,
                overlap: 0,
                trim: true,
                chunker_type: crate::chunking::ChunkerType::Markdown,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn chunk_pages_and_offsets_are_pinned_per_output_format() {
        let (p1, p2, p3) = (
            "Alpha page one body text",
            "Bravo page two body text",
            "Charlie page three text",
        );
        let plain = format!("{p1}\n\n{p2}\n\n{p3}");
        let markdown = format!("# One\n\n{p1}\n\n# Two\n\n{p2}\n\n# Three\n\n{p3}");
        let pages = || {
            vec![
                make_page(1, p1),
                make_page(2, format!("# Two\n\n{p2}")),
                make_page(3, format!("# Three\n\n{p3}")),
            ]
        };

        let mut formatted = make_result_with_pages_and_formatted(&plain, &markdown, pages());
        execute_chunking(
            &mut formatted,
            &three_page_chunking_config(crate::core::config::OutputFormat::Markdown),
            None,
        )
        .unwrap();
        assert_eq!(
            chunk_summary(&formatted),
            vec![
                ("# One\n\nAlpha page one body text".to_string(), Some(1), Some(1), 0, 31),
                (
                    "# Two\n\nBravo page two body text".to_string(),
                    Some(2),
                    Some(2),
                    33,
                    64
                ),
                (
                    "# Three\n\nCharlie page three text".to_string(),
                    Some(3),
                    Some(3),
                    66,
                    98
                ),
            ]
        );

        let mut unformatted = ExtractedDocument {
            content: markdown.clone(),
            pages: Some(pages()),
            mime_type: std::borrow::Cow::Borrowed("application/pdf"),
            ..Default::default()
        };
        execute_chunking(
            &mut unformatted,
            &three_page_chunking_config(crate::core::config::OutputFormat::Markdown),
            None,
        )
        .unwrap();
        assert_eq!(
            chunk_summary(&unformatted),
            vec![
                ("# One\n\nAlpha page one body text".to_string(), Some(1), Some(1), 0, 31),
                (
                    "# Two\n\nBravo page two body text".to_string(),
                    Some(2),
                    Some(2),
                    33,
                    64
                ),
                (
                    "# Three\n\nCharlie page three text".to_string(),
                    Some(3),
                    Some(3),
                    66,
                    98
                ),
            ]
        );

        let mut as_plain = make_result_with_pages_and_formatted(&plain, &markdown, pages());
        execute_chunking(
            &mut as_plain,
            &three_page_chunking_config(crate::core::config::OutputFormat::Plain),
            None,
        )
        .unwrap();
        assert_eq!(
            chunk_summary(&as_plain),
            vec![
                ("Alpha page one body text".to_string(), Some(1), Some(1), 0, 24),
                ("Bravo page two body text".to_string(), Some(2), Some(3), 26, 50),
                ("Charlie page three text".to_string(), Some(3), Some(3), 52, 75),
            ]
        );
    }

    #[cfg(feature = "chunking")]
    fn derived_two_page_document(first_heading: &str, second_heading: &str) -> ExtractedDocument {
        derived_two_page_document_as(first_heading, second_heading, crate::core::config::OutputFormat::Plain)
    }

    #[cfg(feature = "chunking")]
    fn derived_two_page_document_as(
        first_heading: &str,
        second_heading: &str,
        output_format: crate::core::config::OutputFormat,
    ) -> ExtractedDocument {
        use crate::types::internal_builder::InternalDocumentBuilder;

        let mut builder = InternalDocumentBuilder::new("pdf");
        builder.push_heading(1, first_heading, Some(1), None);
        builder.push_paragraph("The same body text on both pages.", vec![], Some(1), None);
        builder.push_heading(1, second_heading, Some(2), None);
        builder.push_paragraph("The same body text on both pages.", vec![], Some(2), None);
        crate::extraction::derive::derive_extraction_result(builder.build(), false, output_format)
    }

    #[cfg(feature = "chunking")]
    fn body_chunks(result: &ExtractedDocument) -> Vec<(Option<u32>, Vec<String>)> {
        result
            .chunks
            .as_ref()
            .expect("chunks")
            .iter()
            .filter(|chunk| chunk.content.ends_with("pages."))
            .map(|chunk| (chunk.metadata.first_page, chunk.metadata.heading_path.clone()))
            .collect()
    }

    #[test]
    #[cfg(feature = "chunking")]
    fn recorded_ranges_give_identical_paragraphs_their_own_page_and_heading() {
        let mut result = derived_two_page_document("Alpha heading", "Bravo heading");
        assert!(result.plain_source_map.is_some());

        execute_chunking(
            &mut result,
            &three_page_chunking_config(crate::core::config::OutputFormat::Plain),
            None,
        )
        .unwrap();

        assert_eq!(
            body_chunks(&result),
            vec![
                (Some(1), vec!["Alpha heading".to_string()]),
                (Some(2), vec!["Bravo heading".to_string()]),
            ]
        );
    }

    #[test]
    #[cfg(feature = "chunking")]
    fn recorded_pages_of_a_formatted_rendering_need_no_text_search() {
        let markdown = crate::core::config::OutputFormat::Markdown;
        let mut result = derived_two_page_document_as("Alpha heading", "Bravo heading", markdown.clone());
        // Without page texts there is nothing to search for.
        result.pages = None;

        execute_chunking(&mut result, &three_page_chunking_config(markdown), None).unwrap();

        assert_eq!(
            body_chunks(&result),
            vec![
                (Some(1), vec!["Alpha heading".to_string()]),
                (Some(2), vec!["Bravo heading".to_string()]),
            ]
        );
    }

    #[test]
    #[cfg(feature = "chunking")]
    fn a_rewritten_rendering_does_not_use_the_recorded_pages() {
        let markdown = crate::core::config::OutputFormat::Markdown;
        let mut result = derived_two_page_document_as("Alpha heading", "Bravo heading", markdown.clone());
        result.pages = None;
        let formatted = result.formatted_content.as_mut().expect("a rendering");
        formatted.insert_str(0, "Added line.\n\n");

        execute_chunking(&mut result, &three_page_chunking_config(markdown), None).unwrap();

        for chunk in result.chunks.as_ref().expect("chunks") {
            assert_eq!(chunk.metadata.first_page, None);
        }
    }

    #[test]
    #[cfg(feature = "chunking")]
    fn a_rewritten_content_is_chunked_as_without_recorded_ranges() {
        let config = three_page_chunking_config(crate::core::config::OutputFormat::Plain);
        let mut rewritten = derived_two_page_document("Alpha heading", "Bravo heading");
        rewritten.content = format!("Added line.\n\n{}", rewritten.content);
        let mut without_map = rewritten.clone();
        without_map.plain_source_map = None;

        execute_chunking(&mut rewritten, &config, None).unwrap();
        execute_chunking(&mut without_map, &config, None).unwrap();

        assert_eq!(chunk_summary(&rewritten), chunk_summary(&without_map));
        assert_eq!(body_chunks(&rewritten), body_chunks(&without_map));
    }

    #[test]
    #[cfg(feature = "chunking")]
    fn a_masked_heading_term_reaches_no_heading_context() {
        let mut result = derived_two_page_document("Zarnak heading", "Bravo heading");
        result.content = result.content.replace("Zarnak", "[NAME]");

        execute_final_chunking(
            &mut result,
            &three_page_chunking_config(crate::core::config::OutputFormat::Plain),
            None,
            None,
            true,
        )
        .unwrap();

        assert!(result.plain_source_map.is_none());
        for chunk in result.chunks.as_ref().expect("chunks") {
            assert!(!format!("{:?}", chunk.metadata.heading_context).contains("Zarnak"));
            assert!(
                !chunk
                    .metadata
                    .heading_path
                    .iter()
                    .any(|heading| heading.contains("Zarnak"))
            );
        }
    }

    /// Regression test for #258: `chunker_type='semantic'` without an embedding model
    /// (the default in this feature build, and always the case without the
    /// `embeddings` feature) silently falls back to a structural-boundary heuristic.
    /// `tracing::warn!` alone is invisible to API/binding consumers, so a real
    /// `ProcessingWarning` must be pushed.
    #[test]
    fn semantic_chunker_fallback_pushes_processing_warning() {
        let config = crate::core::config::ExtractionConfig {
            chunking: Some(crate::core::config::ChunkingConfig {
                max_size: 500,
                overlap: 0,
                trim: true,
                chunker_type: crate::chunking::ChunkerType::Semantic,
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut result = ExtractedDocument {
            content: "Some content to chunk semantically.".to_string(),
            mime_type: std::borrow::Cow::Borrowed("text/plain"),
            ..Default::default()
        };

        execute_chunking(&mut result, &config, None).unwrap();

        assert!(
            result
                .processing_warnings
                .iter()
                .any(|w| w.source == "chunking" && w.message.contains("structural-boundary heuristic")),
            "expected a 'chunking' ProcessingWarning about the structural-boundary fallback, got: {:?}",
            result.processing_warnings
        );
    }

    /// Regression test for #256: `chunk_text_with_heading_source` resolves
    /// `heading_context` per chunk, but `execute_chunking` never derived the
    /// binding-friendly `heading_path` breadcrumb from it.
    #[test]
    fn heading_path_derived_from_heading_context_after_chunking() {
        let markdown = "# Title\n\nIntro paragraph text.\n\n## Section\n\nSection body text here.";
        let config = crate::core::config::ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Markdown,
            chunking: Some(crate::core::config::ChunkingConfig {
                max_size: 40,
                overlap: 0,
                trim: true,
                chunker_type: crate::chunking::ChunkerType::Markdown,
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut result = make_result_with_formatted(markdown, markdown);

        execute_chunking(&mut result, &config, None).unwrap();

        let chunks = result.chunks.expect("chunks must be populated");
        assert!(!chunks.is_empty());
        let has_populated_path = chunks
            .iter()
            .any(|c| c.metadata.heading_context.is_some() && !c.metadata.heading_path.is_empty());
        assert!(
            has_populated_path,
            "at least one chunk under a heading must have a non-empty heading_path, got: {:?}",
            chunks.iter().map(|c| &c.metadata.heading_path).collect::<Vec<_>>()
        );
        for chunk in &chunks {
            let expected: Vec<String> = chunk
                .metadata
                .heading_context
                .as_ref()
                .map(|ctx| ctx.headings.iter().map(|h| h.text.clone()).collect())
                .unwrap_or_default();
            assert_eq!(
                chunk.metadata.heading_path, expected,
                "heading_path must equal heading_context.headings[].text in order"
            );
        }
    }

    /// Regression test for #256: page-less formats (DOCX/PPTX/HTML, simulated here by a
    /// document with no `pages`) never linked images to chunks, because the image-index
    /// filter required `img.page_number` to be `Some(_)` unconditionally. When the whole
    /// document collapses to a single page-less chunk, every page-less image
    /// unambiguously belongs to it.
    #[test]
    fn image_indices_populated_for_pageless_single_chunk_document() {
        use crate::types::ExtractedImage;

        let config = crate::core::config::ExtractionConfig {
            chunking: Some(crate::core::config::ChunkingConfig {
                max_size: 2000,
                overlap: 0,
                trim: true,
                chunker_type: crate::chunking::ChunkerType::Text,
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut result = ExtractedDocument {
            content: "A short document with one embedded image.".to_string(),
            mime_type: std::borrow::Cow::Borrowed(
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            ),
            images: Some(vec![ExtractedImage {
                page_number: None,
                ..Default::default()
            }]),
            ..Default::default()
        };

        execute_chunking(&mut result, &config, None).unwrap();

        let chunks = result.chunks.expect("chunks must be populated");
        assert_eq!(
            chunks.len(),
            1,
            "expected the whole short document to be a single chunk"
        );
        assert_eq!(chunks[0].metadata.first_page, None);
        assert_eq!(chunks[0].metadata.last_page, None);
        assert_eq!(
            chunks[0].metadata.image_indices,
            vec![0u32],
            "the single page-less chunk must link the single page-less image"
        );
    }

    /// A multi-chunk page-less document has no reliable per-chunk image signal today;
    /// image_indices must stay empty rather than guessing (documented residual gap).
    #[test]
    fn image_indices_stay_empty_for_pageless_multi_chunk_document() {
        use crate::types::ExtractedImage;

        let config = crate::core::config::ExtractionConfig {
            chunking: Some(crate::core::config::ChunkingConfig {
                max_size: 20,
                overlap: 0,
                trim: true,
                chunker_type: crate::chunking::ChunkerType::Text,
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut result = ExtractedDocument {
            content: "First chunk text here. Second chunk text here. Third chunk text here.".to_string(),
            mime_type: std::borrow::Cow::Borrowed("text/html"),
            images: Some(vec![ExtractedImage {
                page_number: None,
                ..Default::default()
            }]),
            ..Default::default()
        };

        execute_chunking(&mut result, &config, None).unwrap();

        let chunks = result.chunks.expect("chunks must be populated");
        assert!(chunks.len() > 1, "expected multiple chunks, got {}", chunks.len());
        for chunk in &chunks {
            assert!(
                chunk.metadata.image_indices.is_empty(),
                "multi-chunk page-less documents have no reliable image signal yet"
            );
        }
    }

    /// Builds an `ExtractedDocument` carrying a single tree-sitter code chunk, so
    /// `try_code_chunks` takes the code-aware path in `execute_chunking`.
    fn make_code_result() -> ExtractedDocument {
        use crate::types::metadata::{CodeChunkInfo, CodeMetadata, FormatMetadata};

        let mut result = ExtractedDocument {
            content: "fn main() {}".to_string(),
            mime_type: std::borrow::Cow::Borrowed("text/x-rust"),
            ..Default::default()
        };
        result.metadata.format = Some(FormatMetadata::Code(CodeMetadata {
            chunks: vec![CodeChunkInfo {
                text: "fn main() {}".to_string(),
                context_path: vec![],
                node_types: vec!["function_item".to_string()],
                byte_start: 0,
                byte_end: 12,
            }],
            data: None,
        }));
        result
    }

    /// Regression test for #260: tree-sitter code-aware chunking silently bypasses the
    /// user's `max_size`/`overlap`/`chunker_type`/`trim`
    /// with no indication anything was overridden. When the caller has actually moved
    /// settings away from their defaults, the exact overridden names must be surfaced.
    #[test]
    fn code_chunking_override_pushes_processing_warning_naming_overridden_settings() {
        let config = crate::core::config::ExtractionConfig {
            chunking: Some(crate::core::config::ChunkingConfig {
                max_size: 20,
                overlap: 5,
                trim: true,
                chunker_type: crate::chunking::ChunkerType::Text,
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut result = make_code_result();

        execute_chunking(&mut result, &config, None).unwrap();

        assert!(result.chunks.is_some(), "code chunks must still be produced");
        let warning = result
            .processing_warnings
            .iter()
            .find(|w| w.source == "chunking")
            .unwrap_or_else(|| {
                panic!(
                    "expected a 'chunking' ProcessingWarning, got: {:?}",
                    result.processing_warnings
                )
            });
        assert_eq!(warning.source, "chunking");
        assert_eq!(
            warning.message,
            "max_size/overlap were ignored: tree-sitter code intelligence produced \
             structural (function/class) chunks instead of honoring the configured chunker",
            "warning must name exactly the settings the caller overrode (trim=true and \
             chunker_type=Text are both defaults here, so must not be listed)"
        );
    }

    /// Regression test for #260 scoping: when the caller leaves chunking config at its
    /// defaults, tree-sitter code-aware chunking must NOT push an override warning — every
    /// code-chunked document would otherwise get a warning that is never actionable, which
    /// is noise rather than signal.
    #[test]
    fn code_chunking_with_default_settings_pushes_no_override_warning() {
        let config = crate::core::config::ExtractionConfig {
            chunking: Some(crate::core::config::ChunkingConfig::default()),
            ..Default::default()
        };
        let mut result = make_code_result();

        execute_chunking(&mut result, &config, None).unwrap();

        assert!(result.chunks.is_some(), "code chunks must still be produced");
        assert_eq!(
            result.processing_warnings.len(),
            0,
            "no ProcessingWarning must be pushed when chunking config is left at defaults, got: {:?}",
            result.processing_warnings
        );
    }

    /// Regression test for #255: the code-chunk path (`try_code_chunks`) always set
    /// `token_count: None`, even with `ChunkSizing::Tokenizer` configured.
    #[cfg(feature = "chunking-tokenizers")]
    #[test]
    fn code_chunk_token_count_populated_from_registered_tokenizer_backend() {
        use crate::plugins::{Plugin, TokenizerBackend};
        use crate::types::metadata::{CodeChunkInfo, CodeMetadata, FormatMetadata};
        use std::sync::Arc;

        struct WordCountTokenizer;
        impl Plugin for WordCountTokenizer {
            fn name(&self) -> &str {
                "features-code-chunk-word-count-tokenizer"
            }
            fn version(&self) -> String {
                "1.0.0".to_string()
            }
            fn initialize(&self) -> crate::Result<()> {
                Ok(())
            }
            fn shutdown(&self) -> crate::Result<()> {
                Ok(())
            }
        }
        impl TokenizerBackend for WordCountTokenizer {
            fn count_tokens(&self, text: &str) -> usize {
                text.split_whitespace().count()
            }
        }

        let plugins = crate::plugins::set::PluginSet::isolated();
        plugins
            .register_tokenizer_backend(Arc::new(WordCountTokenizer))
            .unwrap();

        let config = crate::core::config::ExtractionConfig {
            chunking: Some(crate::core::config::ChunkingConfig {
                sizing: crate::core::config::ChunkSizing::Tokenizer {
                    model: "features-code-chunk-word-count-tokenizer".to_string(),
                    cache_dir: None,
                },
                ..Default::default()
            }),
            ..Default::default()
        }
        .with_plugin_set(plugins);
        let code_text = "fn add(a: i32, b: i32) -> i32 { a + b }";
        let mut result = ExtractedDocument {
            content: code_text.to_string(),
            mime_type: std::borrow::Cow::Borrowed("text/x-rust"),
            ..Default::default()
        };
        result.metadata.format = Some(FormatMetadata::Code(CodeMetadata {
            chunks: vec![CodeChunkInfo {
                text: code_text.to_string(),
                context_path: vec![],
                node_types: vec!["function_item".to_string()],
                byte_start: 0,
                byte_end: code_text.len(),
            }],
            data: None,
        }));

        execute_chunking(&mut result, &config, None).unwrap();

        let chunks = result.chunks.expect("code chunks must be produced");
        assert_eq!(chunks.len(), 1);
        assert_eq!(
            chunks[0].metadata.token_count,
            Some(code_text.split_whitespace().count()),
            "code chunk token_count must be populated from the registered tokenizer backend"
        );
    }

    /// Counts words, but reports zero (a failed host-language call) for text containing `fail_on`.
    #[cfg(feature = "chunking-tokenizers")]
    struct FlakyWordTokenizer {
        name: &'static str,
        fail_on: Option<&'static str>,
    }

    #[cfg(feature = "chunking-tokenizers")]
    impl crate::plugins::Plugin for FlakyWordTokenizer {
        fn name(&self) -> &str {
            self.name
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    #[cfg(feature = "chunking-tokenizers")]
    impl crate::plugins::TokenizerBackend for FlakyWordTokenizer {
        fn count_tokens(&self, text: &str) -> usize {
            // The registration probe counts "a" and must succeed.
            if text != "a" && self.fail_on.is_some_and(|needle| text.contains(needle)) {
                return 0;
            }
            text.split_whitespace().count()
        }
    }

    #[cfg(feature = "chunking-tokenizers")]
    #[test]
    fn failing_tokenizer_backend_is_reported_for_code_chunks() {
        let plugins = crate::plugins::set::PluginSet::isolated();
        plugins
            .register_tokenizer_backend(std::sync::Arc::new(FlakyWordTokenizer {
                name: "failing-code-tokenizer",
                fail_on: Some("fn"),
            }))
            .unwrap();
        let config = crate::core::config::ExtractionConfig {
            chunking: Some(crate::core::config::ChunkingConfig {
                sizing: crate::core::config::ChunkSizing::Tokenizer {
                    model: "failing-code-tokenizer".to_string(),
                    cache_dir: None,
                },
                ..Default::default()
            }),
            ..Default::default()
        }
        .with_plugin_set(plugins);
        let mut result = make_code_result();

        execute_chunking(&mut result, &config, None).unwrap();

        let chunks = result.chunks.expect("code chunks must be produced");
        assert_eq!(chunks[0].metadata.token_count, None);
        assert_eq!(result.processing_warnings.len(), 1, "{:?}", result.processing_warnings);
        assert!(result.processing_warnings[0].message.contains("failing-code-tokenizer"));
    }

    #[cfg(feature = "chunking-tokenizers")]
    #[test]
    fn partially_failing_tokenizer_backend_leaves_every_code_chunk_count_unset() {
        use crate::types::metadata::{CodeChunkInfo, FormatMetadata};

        let plugins = crate::plugins::set::PluginSet::isolated();
        plugins
            .register_tokenizer_backend(std::sync::Arc::new(FlakyWordTokenizer {
                name: "partly-failing-code-tokenizer",
                fail_on: Some("fn"),
            }))
            .unwrap();
        let config = crate::core::config::ExtractionConfig {
            chunking: Some(crate::core::config::ChunkingConfig {
                sizing: crate::core::config::ChunkSizing::Tokenizer {
                    model: "partly-failing-code-tokenizer".to_string(),
                    cache_dir: None,
                },
                ..Default::default()
            }),
            ..Default::default()
        }
        .with_plugin_set(plugins);
        let mut result = make_code_result();
        let Some(FormatMetadata::Code(code)) = result.metadata.format.as_mut() else {
            panic!("code metadata");
        };
        code.chunks.push(CodeChunkInfo {
            text: "let value = 1;".to_string(),
            context_path: vec![],
            node_types: vec!["let_declaration".to_string()],
            byte_start: 13,
            byte_end: 27,
        });

        execute_chunking(&mut result, &config, None).unwrap();

        let chunks = result.chunks.expect("code chunks must be produced");
        assert_eq!(chunks.len(), 2);
        assert!(
            chunks.iter().all(|chunk| chunk.metadata.token_count.is_none()),
            "{chunks:#?}"
        );
        assert_eq!(result.processing_warnings.len(), 1, "{:?}", result.processing_warnings);
    }

    /// Run chunking twice, as the provisional and final pipeline passes do (#4353).
    #[cfg(feature = "chunking-tokenizers")]
    fn chunk_twice_with_tokenizer(
        name: &'static str,
        fail_on: Option<&'static str>,
        content: &str,
        chunker_type: crate::chunking::ChunkerType,
    ) -> ExtractedDocument {
        let plugins = crate::plugins::set::PluginSet::isolated();
        plugins
            .register_tokenizer_backend(std::sync::Arc::new(FlakyWordTokenizer { name, fail_on }))
            .unwrap();
        let config = crate::core::config::ExtractionConfig {
            chunking: Some(crate::core::config::ChunkingConfig {
                max_size: 60,
                overlap: 0,
                chunker_type,
                sizing: crate::core::config::ChunkSizing::Tokenizer {
                    model: name.to_string(),
                    cache_dir: None,
                },
                ..Default::default()
            }),
            ..Default::default()
        }
        .with_plugin_set(plugins);
        let mut result = ExtractedDocument {
            content: content.to_string(),
            mime_type: std::borrow::Cow::Borrowed("text/plain"),
            ..Default::default()
        };
        execute_chunking(&mut result, &config, None).unwrap();
        execute_chunking(&mut result, &config, None).unwrap();
        result
    }

    #[cfg(feature = "chunking-tokenizers")]
    #[test]
    fn failing_tokenizer_backend_is_reported_once_and_leaves_token_count_unset() {
        use crate::chunking::ChunkerType;

        let content = "Sentence number one of the sample text. ".repeat(12);
        for (name, chunker_type) in [
            ("failing-text-tokenizer", ChunkerType::Text),
            ("failing-markdown-tokenizer", ChunkerType::Markdown),
            ("failing-semantic-tokenizer", ChunkerType::Semantic),
        ] {
            let result = chunk_twice_with_tokenizer(name, Some(""), &content, chunker_type);

            let chunks = result.chunks.expect("chunks must still be produced");
            assert!(!chunks.is_empty());
            for chunk in &chunks {
                assert_eq!(chunk.metadata.token_count, None, "{name}: {:?}", chunk.content);
            }
            let reported: Vec<_> = result
                .processing_warnings
                .iter()
                .filter(|warning| warning.source == "chunking" && warning.message.contains(name))
                .collect();
            assert_eq!(reported.len(), 1, "{:?}", result.processing_warnings);
        }
    }

    #[cfg(feature = "chunking-tokenizers")]
    #[test]
    fn partially_failing_tokenizer_backend_leaves_every_count_unset_and_sizes_by_characters() {
        let content = format!(
            "{}\n\nThis paragraph holds the word POISON once.",
            "Plain words only in this paragraph here."
        );
        let result = chunk_twice_with_tokenizer(
            "partially-failing-tokenizer",
            Some("POISON"),
            &content,
            crate::chunking::ChunkerType::Text,
        );

        let chunks = result.chunks.expect("chunks must be produced");
        assert!(chunks.len() > 1, "{chunks:?}");
        for chunk in &chunks {
            assert_eq!(chunk.metadata.token_count, None, "{:?}", chunk.content);
            assert!(chunk.content.chars().count() <= 60, "{:?}", chunk.content);
        }
        assert_eq!(result.processing_warnings.len(), 1, "{:?}", result.processing_warnings);
    }

    /// Counts words until `broken` is set, then reports zero for everything but the registration probe.
    #[cfg(feature = "chunking-tokenizers")]
    struct SwitchTokenizer {
        broken: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }

    #[cfg(feature = "chunking-tokenizers")]
    impl crate::plugins::Plugin for SwitchTokenizer {
        fn name(&self) -> &str {
            "switch-tokenizer"
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    #[cfg(feature = "chunking-tokenizers")]
    impl crate::plugins::TokenizerBackend for SwitchTokenizer {
        fn count_tokens(&self, text: &str) -> usize {
            if text != "a" && self.broken.load(std::sync::atomic::Ordering::SeqCst) {
                return 0;
            }
            text.split_whitespace().count()
        }
    }

    #[cfg(feature = "chunking-tokenizers")]
    #[test]
    fn a_final_pass_that_fails_discards_the_counts_of_the_provisional_pass() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let plugins = crate::plugins::set::PluginSet::isolated();
        let broken = std::sync::Arc::new(AtomicBool::new(false));
        plugins
            .register_tokenizer_backend(std::sync::Arc::new(SwitchTokenizer { broken: broken.clone() }))
            .unwrap();
        let config = crate::core::config::ExtractionConfig {
            chunking: Some(crate::core::config::ChunkingConfig {
                max_size: 60,
                overlap: 0,
                sizing: crate::core::config::ChunkSizing::Tokenizer {
                    model: "switch-tokenizer".to_string(),
                    cache_dir: None,
                },
                ..Default::default()
            }),
            ..Default::default()
        }
        .with_plugin_set(plugins);
        let mut result = ExtractedDocument {
            content: "A short sentence of five words.".to_string(),
            mime_type: std::borrow::Cow::Borrowed("text/plain"),
            ..Default::default()
        };

        let provisional = execute_provisional_chunking(&mut result, &config, None, true).unwrap();
        let counted = result.chunks.as_ref().expect("provisional chunks");
        assert!(counted.iter().all(|chunk| chunk.metadata.token_count.is_some()));
        broken.store(true, Ordering::SeqCst);
        execute_final_chunking(&mut result, &config, None, provisional, false).unwrap();

        let chunks = result.chunks.expect("chunks must be produced");
        assert!(!chunks.is_empty());
        assert!(
            chunks.iter().all(|chunk| chunk.metadata.token_count.is_none()),
            "{chunks:#?}"
        );
        assert_eq!(result.processing_warnings.len(), 1, "{:?}", result.processing_warnings);
    }

    /// A result chunked while a backend reports zero tokens blocks publication of the outer result (#4571).
    #[cfg(all(
        feature = "chunking-tokenizers",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    #[tokio::test]
    async fn a_zero_token_backend_blocks_publication_of_the_outer_result() {
        use crate::core::extractor::cacheability;

        let content = "Sentence number one of the sample text. ".repeat(12);
        let (healthy, failed) = cacheability::scope(async {
            let healthy = cacheability::can_publish_outer_result();
            chunk_twice_with_tokenizer(
                "blocking-zero-token-tokenizer",
                Some(""),
                &content,
                crate::chunking::ChunkerType::Text,
            );
            (healthy, cacheability::can_publish_outer_result())
        })
        .await;

        assert!(healthy);
        assert!(!failed, "a zero-token backend must block cache publication");
    }

    /// A file sized by a registered tokenizer backend has no cache key, so a result chunked while
    /// the backend reports zero tokens is not served once the backend is healthy again (#4571).
    #[cfg(all(
        feature = "chunking-tokenizers",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    #[tokio::test]
    async fn a_registered_tokenizer_backend_leaves_a_file_without_a_cache_key() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let plugins = std::sync::Arc::new(crate::plugins::set::PluginSet::cached_for_test());
        let broken = std::sync::Arc::new(AtomicBool::new(true));
        plugins
            .register_tokenizer_backend(std::sync::Arc::new(SwitchTokenizer { broken: broken.clone() }))
            .unwrap();
        let config = crate::core::config::ExtractionConfig {
            use_cache: true,
            chunking: Some(crate::core::config::ChunkingConfig {
                max_size: 60,
                overlap: 0,
                sizing: crate::core::config::ChunkSizing::Tokenizer {
                    model: "switch-tokenizer".to_string(),
                    cache_dir: None,
                },
                ..Default::default()
            }),
            ..Default::default()
        }
        .with_plugin_set(plugins.clone());
        assert!(crate::core::extractor::cache_key::config_fingerprint(&config, Some("text/plain")).is_none());
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("zero-token-cache.txt");
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::fs::write(&path, format!("Unique zero token document {unique}. ").repeat(8)).unwrap();

        let degraded = crate::core::extractor::extract_file(&path, Some("text/plain"), &config)
            .await
            .unwrap();
        assert_eq!(
            degraded.processing_warnings.len(),
            1,
            "{:?}",
            degraded.processing_warnings
        );

        broken.store(false, Ordering::SeqCst);
        let healed = crate::core::extractor::extract_file(&path, Some("text/plain"), &config)
            .await
            .unwrap();
        assert!(
            healed.processing_warnings.is_empty(),
            "{:?}",
            healed.processing_warnings
        );
        let chunks = healed.chunks.expect("chunks must be produced");
        assert!(chunks.iter().all(|chunk| chunk.metadata.token_count.is_some()));
    }

    #[cfg(feature = "chunking-tokenizers")]
    #[test]
    fn healthy_tokenizer_backend_reports_no_warning() {
        let content = "Sentence number one of the sample text.\n\n\n\n".repeat(12);
        let result = chunk_twice_with_tokenizer(
            "healthy-tokenizer",
            None,
            &content,
            crate::chunking::ChunkerType::Markdown,
        );

        assert!(
            result.processing_warnings.is_empty(),
            "{:?}",
            result.processing_warnings
        );
        let chunks = result.chunks.expect("chunks must be produced");
        assert!(chunks.iter().all(|chunk| chunk.metadata.token_count.is_some()));
    }

    #[test]
    fn retained_provisional_chunks_take_fresh_headings_when_redaction_masked_anything() {
        let config = ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Plain,
            chunking: Some(crate::core::config::ChunkingConfig {
                chunker_type: crate::core::config::ChunkerType::Markdown,
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut result = ExtractedDocument {
            content: "Contact Jane Doe\nBody".to_string(),
            ..Default::default()
        };
        let heading_source = "# Contact Jane Doe\n\nBody";
        let provisional = execute_provisional_chunking(&mut result, &config, Some(heading_source), true)
            .expect("provisional chunking succeeds")
            .expect("provisional chunks are active");
        let provisional_chunks = result.chunks.as_ref().expect("provisional chunks exist");
        assert_eq!(provisional_chunks[0].metadata.heading_path, ["Contact Jane Doe"]);

        result.redaction_report = Some(crate::types::redaction::RedactionReport {
            findings: vec![],
            total_redacted: 1,
        });
        execute_final_chunking(&mut result, &config, None, Some(provisional), true).expect("final chunking succeeds");

        let chunks = result.chunks.as_ref().expect("final chunks exist");
        assert!(
            chunks.iter().all(|chunk| chunk.metadata.heading_context.is_none()),
            "{:?}",
            chunks
                .iter()
                .map(|chunk| &chunk.metadata.heading_context)
                .collect::<Vec<_>>()
        );
        assert!(
            chunks.iter().all(|chunk| chunk.metadata.heading_path.is_empty()),
            "{:?}",
            chunks
                .iter()
                .map(|chunk| &chunk.metadata.heading_path)
                .collect::<Vec<_>>()
        );
    }
}

#[cfg(all(test, feature = "quality"))]
mod token_reduction_tests {
    use super::*;
    use crate::core::config::{OutputFormat, ReductionLevel, TokenReductionOptions};

    fn config(mode: ReductionLevel, preserve_important_words: bool, output_format: OutputFormat) -> ExtractionConfig {
        ExtractionConfig {
            output_format,
            token_reduction: Some(TokenReductionOptions {
                mode,
                preserve_important_words,
            }),
            ..Default::default()
        }
    }

    #[test]
    fn should_pass_preserve_important_words_to_the_reducer() {
        let content = "documentation implementation specification organization architecture \
             infrastructure optimization configuration authentication authorization synchronization \
             virtualization containerization orchestration serialization CEO CEO CEO";
        let reduce = |preserve: bool| {
            let mut result = ExtractedDocument {
                content: content.to_string(),
                ..Default::default()
            };
            let config = config(ReductionLevel::Aggressive, preserve, OutputFormat::Plain);
            execute_token_reduction(&mut result, &config, false).unwrap();
            result.content
        };

        assert!(reduce(true).contains("CEO"), "{}", reduce(true));
        assert!(!reduce(false).contains("CEO"), "{}", reduce(false));
    }

    #[test]
    fn should_keep_the_line_structure_of_formatted_markdown() {
        let paragraph = "The report is a summary of the results for the company. ".repeat(30);
        let markdown = format!(
            "# The Results\n\n{paragraph}\n\n- the first item\n- the second item\n\n| the name | the value |\n| --- | --- |\n| a | b |"
        );
        let structural = |text: &str| -> Vec<String> {
            text.lines()
                .filter(|line| line.starts_with(['#', '-', '|']))
                .map(str::to_string)
                .collect()
        };

        for mode in [
            ReductionLevel::Light,
            ReductionLevel::Moderate,
            ReductionLevel::Aggressive,
        ] {
            let mut result = ExtractedDocument {
                content: paragraph.clone(),
                formatted_content: Some(markdown.clone()),
                ..Default::default()
            };
            execute_token_reduction(&mut result, &config(mode, true, OutputFormat::Markdown), false).unwrap();

            let reduced = result.formatted_content.expect("the rendering is kept");
            assert_eq!(structural(&reduced), structural(&markdown), "{mode:?}");
        }
    }

    #[test]
    fn should_discard_a_rendering_that_token_reduction_cannot_rewrite() {
        let mut result = ExtractedDocument {
            content: "The report is a summary of the results.".to_string(),
            formatted_content: Some("<p>The report is a summary of the results.</p>".to_string()),
            ..Default::default()
        };

        execute_token_reduction(
            &mut result,
            &config(ReductionLevel::Moderate, true, OutputFormat::Html),
            false,
        )
        .unwrap();

        assert_eq!(result.formatted_content, None);
        assert_eq!(result.processing_warnings.len(), 1);
        assert_eq!(result.processing_warnings[0].source, "output_format");
    }

    #[test]
    fn should_report_plain_output_for_every_rendering_that_token_reduction_discards() {
        for output_format in [
            OutputFormat::Html,
            OutputFormat::Json,
            OutputFormat::DocTags,
            OutputFormat::Custom("my-xml".to_string()),
        ] {
            let mut result = ExtractedDocument {
                content: "The report is a summary of the results.".to_string(),
                formatted_content: Some("<rendering/>".to_string()),
                ..Default::default()
            };
            let config = config(ReductionLevel::Moderate, true, output_format.clone());
            execute_token_reduction(&mut result, &config, false).unwrap();
            let reduced = result.content.clone();

            assert!(!reduced.is_empty(), "{output_format:?}");
            assert_eq!(result.formatted_content, None, "{output_format:?}");
            assert_eq!(
                result
                    .processing_warnings
                    .iter()
                    .filter(|warning| warning.source == "output_format")
                    .count(),
                1,
                "{output_format:?}"
            );

            let result = crate::core::pipeline::apply_output_format(result, output_format.clone());

            assert_eq!(
                result.metadata.output_format.as_deref(),
                Some("plain"),
                "{output_format:?}"
            );
            assert_eq!(result.content, reduced, "{output_format:?}");
        }
    }
}

#[cfg(all(
    test,
    feature = "chunking",
    feature = "embeddings",
    feature = "liter-llm",
    not(target_arch = "wasm32")
))]
mod hosted_embedding_usage_tests {
    use super::*;
    use crate::core::config::{ChunkingConfig, EmbeddingConfig, EmbeddingModelType};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, Request, ResponseTemplate};

    /// One vector per input, each request billed 5 tokens.
    fn billed_embeddings(request: &Request) -> ResponseTemplate {
        let body: serde_json::Value = request.body_json().expect("JSON request");
        let inputs = body["input"].as_array().expect("a list of inputs").len();
        let data: Vec<serde_json::Value> = (0..inputs)
            .map(|index| serde_json::json!({"object": "embedding", "index": index, "embedding": [1.0, 0.0]}))
            .collect();
        ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "object": "list", "model": "text-embedding-3-small", "data": data,
            "usage": {"prompt_tokens": 5, "total_tokens": 5}
        }))
    }

    async fn hosted_chunking(chunker_type: crate::chunking::ChunkerType) -> (MockServer, ExtractionConfig) {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .respond_with(billed_embeddings)
            .mount(&server)
            .await;
        let config = ExtractionConfig {
            chunking: Some(ChunkingConfig {
                max_size: 40,
                overlap: 0,
                chunker_type,
                embedding: Some(EmbeddingConfig {
                    model: EmbeddingModelType::Llm {
                        llm: Box::new(crate::llm::usage::test_support::config_for(&server)),
                    },
                    batch_size: 100,
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        };
        (server, config)
    }

    fn two_topics() -> ExtractedDocument {
        ExtractedDocument {
            content: "Solar panels turn light into power.\n\nQubits hold a superposition.".to_string(),
            mime_type: Cow::Borrowed("text/plain"),
            ..Default::default()
        }
    }

    /// The usage entries, and how many requests the provider answered.
    async fn billed_and_sent(server: &MockServer, result: &ExtractedDocument) -> (Vec<Option<u64>>, usize) {
        let usage = result.llm_usage.as_deref().unwrap_or_default();
        let requests = server.received_requests().await.expect("wire requests available");
        (usage.iter().map(|entry| entry.total_tokens).collect(), requests.len())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn llm_usage_of_hosted_chunk_embeddings_is_recorded_once_per_request() {
        let (server, config) = hosted_chunking(crate::chunking::ChunkerType::Text).await;
        let mut result = two_topics();

        execute_chunking(&mut result, &config, None).expect("chunking succeeds");

        assert_eq!(billed_and_sent(&server, &result).await, (vec![Some(5)], 1));
    }

    /// Each paragraph fits one semantic segment and both together do not, so topic detection has
    /// two segments to embed.
    fn two_segments() -> ExtractedDocument {
        ExtractedDocument {
            content: "Solar panels turn sunlight into electric power through cells made of silicon. \
                      Their output follows the weather and the season, so a home array is often paired \
                      with a battery.\n\n\
                      Qubits hold a superposition of two states until a measurement forces one of them. \
                      Keeping them coherent needs very low temperatures and careful shielding from any \
                      stray noise."
                .to_string(),
            mime_type: Cow::Borrowed("text/plain"),
            ..Default::default()
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn llm_usage_of_semantic_topic_detection_is_recorded() {
        let (server, config) = hosted_chunking(crate::chunking::ChunkerType::Semantic).await;
        let mut result = two_segments();

        execute_chunking(&mut result, &config, None).expect("chunking succeeds");

        assert_eq!(billed_and_sent(&server, &result).await, (vec![Some(5), Some(5)], 2));
    }
}

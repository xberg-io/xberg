//! Split-and-extract for multi-document PDFs.
//!
//! A single PDF often concatenates several logical documents (a scanned batch of
//! invoices, letters, or forms). [`split_and_extract`] detects sub-document
//! boundaries and returns one [`ExtractedDocument`] per segment from a **single
//! parse** — the caller does not have to slice the PDF externally and re-parse
//! each slice.
//!
//! Two strategies are supported (see [`SplitStrategy`]):
//!
//! - [`SplitStrategy::PageRanges`] — caller-supplied 1-indexed inclusive page
//!   ranges. Deterministic; use when the boundaries are already known.
//! - [`SplitStrategy::Auto`] — heuristic boundary detection via
//!   [`crate::heuristics::multidoc`] (blank/letterhead/density/page-one signals).
//!   Requires the `heuristics` feature.
//!
//! This module is **not** part of the language-binding surface; it is core-Rust
//! only (see `split_and_extract` in `alef.toml` `[crates.exclude]`).

use std::borrow::Cow;
use std::ops::{Range, RangeInclusive};

use crate::cancellation::ExtractOptions;
use crate::core::config::{ExtractInput, ExtractionConfig};
use crate::error::XbergError;
use crate::types::{Chunk, DocumentCounts, ExtractedDocument, PageBoundary, ProcessingWarning};
use crate::{Result, core};

/// How to partition a multi-document PDF before extraction.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub enum SplitStrategy {
    /// Heuristic boundary detection (page-one markers, letterhead resets, text
    /// density shifts). Requires the `heuristics` feature.
    #[default]
    Auto,
    /// Caller-supplied 1-indexed, inclusive page ranges.
    PageRanges(Vec<RangeInclusive<u32>>),
}

/// Configuration for [`split_and_extract`].
///
/// Construct with struct-update syntax, e.g.
/// `SplitConfig { strategy: SplitStrategy::PageRanges(vec![1..=3]), ..Default::default() }`,
/// or take the `Auto` default via `SplitConfig::default()`.
#[derive(Debug, Clone, Default)]
pub struct SplitConfig {
    /// Boundary-detection strategy.
    pub strategy: SplitStrategy,
    /// Extraction config applied to every segment. Per-page content extraction
    /// is forced on internally regardless of this value.
    pub extraction: ExtractionConfig,
}

/// One extracted sub-document plus the page span it came from.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct SplitSegment {
    /// 1-indexed inclusive page range in the original document.
    pub page_range: RangeInclusive<u32>,
    /// The sub-document extracted from `page_range`.
    pub document: ExtractedDocument,
}

/// Detect boundaries in a single PDF and extract each segment from one parse.
///
/// The PDF is parsed once (with per-page content extraction forced on), then
/// partitioned into segments according to `config.strategy`. Page/table/image
/// attribution is preserved in the original page coordinate system.
///
/// With chunking enabled, a segment's `content` is the matching slice of the document
/// rendering (in the requested output format), and every chunk's `byte_start`/`byte_end`
/// refer to that segment `content`. Where a page's text cannot be found exactly in the
/// rendering, the edge between two segments is estimated. A chunk that crosses a segment
/// edge is cut there and loses its vectors and token count. A chunk whose text cannot be
/// found in the segment is dropped, with a `split:chunking` processing warning.
///
/// A segment's `metadata.pages.boundaries` index the segment `content`.
///
/// # Errors
///
/// - [`XbergError::UnsupportedFormat`] if `bytes` is not a PDF (PDF is the only
///   page-addressable format supported today).
/// - [`XbergError::Validation`] for an empty document, invalid page ranges, or
///   `Auto` requested without the `heuristics` feature.
/// - Any error propagated from the underlying single-document extraction.
pub async fn split_and_extract(bytes: &[u8], config: &SplitConfig) -> Result<Vec<SplitSegment>> {
    split_and_extract_with_options(bytes, config, &ExtractOptions::default()).await
}

/// [`split_and_extract`] with per-call [`ExtractOptions`].
///
/// # Errors
///
/// The errors of [`split_and_extract`], plus [`XbergError::Cancelled`] when `options.cancel` is cancelled.
#[cfg_attr(alef, alef(skip))]
pub async fn split_and_extract_with_options(
    bytes: &[u8],
    config: &SplitConfig,
    options: &ExtractOptions,
) -> Result<Vec<SplitSegment>> {
    let limits = config.extraction.security_limits.clone().unwrap_or_default();
    let mime = core::mime::detect_mime_type_from_bytes_with_limits(bytes, &limits)?;
    if mime != "application/pdf" {
        return Err(XbergError::UnsupportedFormat(format!(
            "split_and_extract currently supports PDF only, got {mime}"
        )));
    }

    let mut extraction = config.extraction.clone();
    extraction
        .pages
        .get_or_insert_with(core::config::PageConfig::default)
        .extract_pages = true;

    let input = ExtractInput::from_bytes(bytes.to_vec(), mime, None);
    let result = crate::extract_with_options(input, &extraction, options).await?;
    let doc = result
        .results
        .into_iter()
        .next()
        .ok_or_else(|| XbergError::validation("split_and_extract: extraction produced no document"))?;

    let total_pages = doc.pages.as_ref().map_or(0, Vec::len) as u32;
    if total_pages == 0 {
        return Err(XbergError::validation(
            "split_and_extract requires a page-addressable PDF with at least one page",
        ));
    }

    let ranges = match &config.strategy {
        SplitStrategy::PageRanges(ranges) => ranges_from_page_ranges(ranges, total_pages)?,
        SplitStrategy::Auto => auto_ranges(&doc, total_pages)?,
    };

    // Enrichment stages (chunking, keywords, NER, summarisation, quality scoring, LLM
    // calls, ...) all ran once, on the whole (pre-split) document. `sub_document_for_range`
    // decides, field by field, whether that single result can be partitioned by page or
    // must be treated as describing the whole source document; see its doc comment.
    let warnings = deduped_split_warnings(&doc.processing_warnings);

    let page_spans = document_page_spans(&doc);

    Ok(ranges
        .iter()
        .enumerate()
        .map(|(index, range)| sub_document_for_range(&doc, page_spans.as_deref(), range, index == 0, &warnings))
        .collect())
}

/// Validate and normalize caller-supplied page ranges (1-indexed, inclusive).
fn ranges_from_page_ranges(ranges: &[RangeInclusive<u32>], total_pages: u32) -> Result<Vec<RangeInclusive<u32>>> {
    if ranges.is_empty() {
        return Err(XbergError::validation(
            "SplitStrategy::PageRanges requires at least one page range",
        ));
    }
    let mut out = Vec::with_capacity(ranges.len());
    for range in ranges {
        let (start, end) = (*range.start(), *range.end());
        if start < 1 || start > end || end > total_pages {
            return Err(XbergError::validation(format!(
                "invalid page range {start}..={end} for a {total_pages}-page document \
                 (expected 1 <= start <= end <= {total_pages})"
            )));
        }
        out.push(start..=end);
    }
    Ok(out)
}

/// Derive segment ranges from heuristic boundary detection.
#[cfg(feature = "heuristics")]
fn auto_ranges(doc: &ExtractedDocument, total_pages: u32) -> Result<Vec<RangeInclusive<u32>>> {
    use crate::heuristics::multidoc::{MultidocThresholds, boundaries_from_extraction_result};

    let boundaries = boundaries_from_extraction_result(doc, &MultidocThresholds::default())?;
    Ok(fold_boundaries_into_ranges(&boundaries, total_pages))
}

/// Fold detected boundaries into contiguous, non-overlapping page ranges.
///
/// Each real boundary's `start_page` is the page where a new sub-document
/// begins; `Start`/`End` are sentinels and the leading `1` seeds the first
/// segment.
#[cfg(feature = "heuristics")]
fn fold_boundaries_into_ranges(
    boundaries: &[crate::heuristics::multidoc::DocumentBoundary],
    total_pages: u32,
) -> Vec<RangeInclusive<u32>> {
    use crate::heuristics::multidoc::BoundaryReason;

    let mut starts: Vec<u32> = boundaries
        .iter()
        .filter(|b| {
            matches!(
                b.reason,
                BoundaryReason::PageOneMarker | BoundaryReason::LetterheadReset | BoundaryReason::DensityShift
            )
        })
        .map(|b| b.start_page)
        .filter(|&p| (1..=total_pages).contains(&p))
        .collect();
    starts.push(1);
    starts.sort_unstable();
    starts.dedup();

    let mut ranges = Vec::with_capacity(starts.len());
    for (index, &start) in starts.iter().enumerate() {
        let end = starts.get(index + 1).map_or(total_pages, |&next| next - 1);
        if start <= end {
            ranges.push(start..=end);
        }
    }
    ranges
}

/// `Auto` requires the `heuristics` feature; fail clearly when it is absent.
#[cfg(not(feature = "heuristics"))]
fn auto_ranges(_doc: &ExtractedDocument, _total_pages: u32) -> Result<Vec<RangeInclusive<u32>>> {
    Err(XbergError::validation(
        "SplitStrategy::Auto requires the 'heuristics' feature; use SplitStrategy::PageRanges instead",
    ))
}

/// Build one sub-document for `range` by partitioning the already-parsed data by
/// page attribution. No re-parse: pages, tables, and images are filtered from
/// the single whole-document parse.
///
/// Every enrichment stage (chunking, keywords, NER, summarisation, quality scoring,
/// classification, LLM calls, ...) already ran exactly once against the whole
/// (pre-split) document, inside the single `crate::extract` call in
/// [`split_and_extract`]. There is no per-split re-run of any post-processor. So for
/// every field on [`ExtractedDocument`] this function has to decide how a *single*
/// whole-document result should be distributed across `N` segments:
///
/// - **Page-attributed collections** (`tables`, `images`, `annotations`, `formulas`,
///   `ocr_elements`, `ocr_page_failures`, `page_classifications`, `chunks`, `elements`,
///   `uris`, `form_fields`) are filtered to the items whose page falls in `range`, mirroring
///   the pre-existing `tables`/`images` behaviour. Items whose page attribution is
///   optional and unset (e.g. a `form_field` with `page: None`) cannot be excluded
///   safely, so they are included in *every* segment rather than dropped.
/// - **Whole-document descriptive/scalar fields** (`detected_languages`,
///   `detected_language_confidences`, `quality_score`, `summary`, `extraction_confidence`, `translation`,
///   `structured_output`, `document`, `code_intelligence`,
///   `children`) describe the source document as a whole and cannot be
///   meaningfully split by page range (there is, for example, no sub-tree of
///   `DocumentStructure` scoped to a page range without walking that module's own
///   node/page mapping). They are cloned into every segment unchanged, the same way
///   `mime_type` already was.
/// - **Whole-document countable/resource lists** (`entities`, `extracted_keywords`,
///   `llm_usage`, `redaction_report`, `revisions`) carry byte offsets into the
///   *original* `content` (or, for `llm_usage`, represent LLM calls billed once for
///   the whole document) that would misrepresent the split's own `content` or double
///   count cost/PII findings if duplicated across segments. They are attached only to
///   the first segment (`is_first`); later segments get `None` rather than an
///   inflated or misattributed copy.
/// - **`content`** is the slice of the source `content` spanning the range when the source
///   has chunks and `page_spans` (see [`document_page_spans`]) has every page of the range, with a
///   non-empty part for each page that has text, so that chunk offsets can be shifted. Otherwise it
///   is the page texts joined. In both cases
///   `metadata.pages.boundaries` is rebuilt to index this `content`.
/// - **`processing_warnings`** are deduplicated once (see [`deduped_split_warnings`])
///   and attached to every segment, tagged to make clear they originate from the
///   pre-split extraction rather than per-segment processing.
/// - Pipeline-internal fields (`formatted_content`, `ocr_internal_document`,
///   `internal_document`) are transient implementation state already consumed by the
///   time `crate::extract` returns; they are intentionally left at their `Default`.
fn sub_document_for_range(
    source: &ExtractedDocument,
    page_spans: Option<&[PageBoundary]>,
    range: &RangeInclusive<u32>,
    is_first: bool,
    warnings: &[ProcessingWarning],
) -> SplitSegment {
    let (start, end) = (*range.start(), *range.end());
    let in_range = |page: u32| (start..=end).contains(&page);

    let pages: Vec<crate::types::PageContent> = source
        .pages
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter(|page| in_range(page.page_number))
        .cloned()
        .collect();

    let has_part = |spans: &[PageBoundary], number: u32| {
        spans
            .iter()
            .any(|span| span.page_number == number && span.byte_start < span.byte_end)
    };
    let span = page_spans
        .filter(|spans| {
            pages
                .iter()
                .all(|page| page.content.trim().is_empty() || has_part(spans, page.page_number))
        })
        .and_then(|spans| segment_span(spans, start, end));
    let (content, boundaries) = match (&span, page_spans) {
        (Some(span), Some(spans)) => (
            source.content[span.clone()].to_string(),
            rebase_boundaries(spans, start, end, span),
        ),
        _ => join_pages(&pages),
    };

    let tables = filter_by_page(&source.tables, start, end, |table| table.page_number);

    let images: Option<Vec<crate::types::ExtractedImage>> = source
        .images
        .as_ref()
        .map(|images| filter_by_optional_page(images, start, end, |image| image.page_number));

    let image_index_map = build_image_index_map(source.images.as_deref().unwrap_or(&[]), start, end);

    let mut metadata = source.metadata.clone();
    if let Some(page_structure) = metadata.pages.as_mut() {
        page_structure.total_count = pages.len() as u32;
        page_structure.boundaries = Some(boundaries);
    }

    let mut processing_warnings = warnings.to_vec();
    let chunks = source.chunks.as_ref().map(|chunks| {
        let (chunks, dropped) = split_chunks(chunks, start, end, &image_index_map, &content, span.as_ref());
        if dropped > 0 {
            processing_warnings.push(ProcessingWarning {
                source: Cow::Borrowed("split:chunking"),
                message: Cow::Owned(format!(
                    "{dropped} chunk(s) could not be located in this segment and were dropped"
                )),
            });
        }
        chunks
    });

    let counts = DocumentCounts {
        pages: pages.len(),
        tables: tables.len(),
        images: images.as_ref().map_or(0, Vec::len),
    };

    let document = ExtractedDocument {
        content,
        mime_type: source.mime_type.clone(),
        metadata,
        extraction_method: source.extraction_method,
        tables,
        counts,
        // Whole-document descriptive/scalar fields: identical across every segment.
        detected_languages: source.detected_languages.clone(),
        detected_language_confidences: source.detected_language_confidences.clone(),
        quality_score: source.quality_score,
        summary: source.summary.clone(),
        extraction_confidence: source.extraction_confidence,
        translation: source.translation.clone(),
        structured_output: source.structured_output.clone(),
        document: source.document.clone(),
        code_intelligence: source.code_intelligence.clone(),
        children: source.children.clone(),
        // The deduplicated whole-document warnings, plus this segment's own.
        processing_warnings,
        output_format_downgraded: source.output_format_downgraded,
        // Whole-document countable/resource lists: first segment only, see doc comment.
        extracted_keywords: is_first.then(|| source.extracted_keywords.clone()).flatten(),
        entities: is_first.then(|| source.entities.clone()).flatten(),
        llm_usage: is_first.then(|| source.llm_usage.clone()).flatten(),
        redaction_report: is_first.then(|| source.redaction_report.clone()).flatten(),
        revisions: is_first.then(|| source.revisions.clone()).flatten(),
        // Page-attributed collections: filtered to `range`.
        images,
        pages: source.pages.is_some().then_some(pages),
        pdf_page_coordinate_frames: source
            .pdf_page_coordinate_frames
            .as_ref()
            .map(|frames| filter_by_page(frames, start, end, |frame| frame.page_number))
            .filter(|frames| !frames.is_empty()),
        ocr_page_coordinate_frames: source
            .ocr_page_coordinate_frames
            .as_ref()
            .map(|frames| filter_by_page(frames, start, end, |frame| frame.page_number))
            .filter(|frames| !frames.is_empty()),
        elements: source
            .elements
            .as_ref()
            .map(|elements| filter_by_optional_page(elements, start, end, |element| element.metadata.page_number)),
        ocr_elements: source
            .ocr_elements
            .as_ref()
            .map(|elements| filter_by_page(elements, start, end, |element| element.page_number)),
        annotations: source
            .annotations
            .as_ref()
            .map(|items| filter_by_page(items, start, end, |item| item.page_number)),
        uris: source
            .uris
            .as_ref()
            .map(|items| filter_by_optional_page(items, start, end, |item| item.page)),
        page_classifications: source
            .page_classifications
            .as_ref()
            .map(|items| filter_by_page(items, start, end, |item| item.page_number)),
        formulas: filter_by_optional_page(&source.formulas, start, end, |formula| formula.page),
        form_fields: filter_by_optional_page(&source.form_fields, start, end, |field| field.page),
        ocr_page_failures: source
            .ocr_page_failures
            .as_ref()
            .map(|items| filter_by_page(items, start, end, |failure| failure.page))
            .filter(|items| !items.is_empty()),
        chunks,
        // Pipeline-internal/transient fields: not part of the enrichment contract, left default.
        ..Default::default()
    };

    SplitSegment {
        page_range: range.clone(),
        document,
    }
}

/// Keep only the items whose (required) page falls within `start..=end`.
fn filter_by_page<T: Clone>(items: &[T], start: u32, end: u32, page_of: impl Fn(&T) -> u32) -> Vec<T> {
    items
        .iter()
        .filter(|item| (start..=end).contains(&page_of(item)))
        .cloned()
        .collect()
}

/// Keep only the items whose page falls within `start..=end`. Items whose page
/// attribution is `None` cannot be excluded safely and are kept in every segment.
fn filter_by_optional_page<T: Clone>(items: &[T], start: u32, end: u32, page_of: impl Fn(&T) -> Option<u32>) -> Vec<T> {
    items
        .iter()
        .filter(|item| page_of(item).is_none_or(|page| (start..=end).contains(&page)))
        .cloned()
        .collect()
}

/// Map each image's position in the whole-document `images` vector to its position in
/// the filtered, split-local `images` vector (`None` if it did not survive filtering),
/// so that `Chunk::metadata::image_indices` can be remapped onto valid indices.
///
/// The survival predicate MUST stay identical to [`filter_by_optional_page`], which is what
/// actually builds the split-local vector: an image with no page attribution is kept in every
/// segment, so it occupies a slot here too. Numbering it `None` instead would leave every
/// later image's remapped index one too low, silently pointing each chunk at the wrong image.
fn build_image_index_map(images: &[crate::types::ExtractedImage], start: u32, end: u32) -> Vec<Option<u32>> {
    let mut next_index = 0u32;
    images
        .iter()
        .map(|image| {
            image
                .page_number
                .is_none_or(|page| (start..=end).contains(&page))
                .then(|| {
                    let assigned = next_index;
                    next_index += 1;
                    assigned
                })
        })
        .collect()
}

/// Whether a chunk overlaps `start..=end`. Chunks without page-tracking metadata
/// (`first_page`/`last_page` unset) cannot be attributed to a range and are treated
/// as overlapping every range rather than being silently dropped.
fn chunk_overlaps_range(chunk: &Chunk, start: u32, end: u32) -> bool {
    match (chunk.metadata.first_page, chunk.metadata.last_page) {
        (Some(first), Some(last)) => first <= end && last >= start,
        _ => true,
    }
}

/// The part of `source.content` each page covers, or `None` when no chunk's offsets index
/// that content (there is then nothing to shift) or no page range can be derived.
///
/// The ranges are derived from the final content the way chunking derives them. The stored
/// `metadata.pages.boundaries` may be absent (unmappable rendering) or describe the content
/// before a later step rewrote it (token reduction).
fn document_page_spans(source: &ExtractedDocument) -> Option<Vec<PageBoundary>> {
    // A binary output format or a processor's own chunks leave offsets that index something else. ~keep
    let indexes_content = |chunk: &Chunk| {
        let range = chunk.metadata.byte_start..chunk.metadata.byte_end;
        source.content.get(range) == Some(chunk.content.as_str())
    };
    if !source.chunks.as_ref()?.iter().any(indexes_content) {
        return None;
    }
    #[cfg(feature = "chunking")]
    let located = core::pipeline::features::recompute_boundaries_from_pages(&source.content, source.pages.as_deref()?);
    #[cfg(not(feature = "chunking"))]
    let located = source.metadata.pages.as_ref()?.boundaries.clone()?;

    let usable = located
        .iter()
        .all(|page| source.content.get(page.byte_start..page.byte_end).is_some());
    let has_text = located.iter().any(|page| page.byte_start < page.byte_end);
    (usable && has_text).then(|| cover_content(&source.content, located))
}

/// Widen the located page ranges so that together they hold all of `content`: markup a
/// renderer wrote around a page's text, or text no page matched, must not fall between two
/// segments. Each page runs from its start to the next page's; a blank page stays empty.
fn cover_content(content: &str, mut spans: Vec<PageBoundary>) -> Vec<PageBoundary> {
    let mut previous = None;
    for span in spans.iter_mut().filter(|span| span.byte_start < span.byte_end) {
        span.byte_start = previous.map_or(0, |previous| page_start(content, previous, span.byte_start));
        previous = Some(span.byte_start);
    }

    let mut next_start = content.len();
    for span in spans.iter_mut().rev().filter(|span| span.byte_start < span.byte_end) {
        span.byte_end = content[..next_start].trim_end().len().max(span.byte_start);
        next_start = span.byte_start;
    }

    let mut previous_end = 0;
    for span in &mut spans {
        if span.byte_start >= span.byte_end {
            (span.byte_start, span.byte_end) = (previous_end, previous_end);
        }
        previous_end = span.byte_end;
    }
    spans
}

/// Where a page located at `at` begins: at the start of its line when only markup precedes it
/// there, else at the start of the word `at` falls inside, else at the next word, so an estimated
/// offset splits no word and takes none from the page before.
fn page_start(content: &str, previous: usize, at: usize) -> usize {
    let before = &content[..at];
    let line = before.rfind('\n').map_or(0, |newline| newline + 1);
    if line > previous && !before[line..].chars().any(char::is_alphanumeric) {
        return line;
    }
    let is_word = |character: char| !character.is_whitespace();
    if !(before.chars().next_back().is_some_and(is_word) && content[at..].chars().next().is_some_and(is_word)) {
        return content.len() - content[at..].trim_start().len();
    }
    before
        .char_indices()
        .rfind(|(_, character)| character.is_whitespace())
        .map(|(index, character)| index + character.len_utf8())
        .filter(|&word| word > previous)
        .unwrap_or(at)
}

/// The byte span holding pages `start..=end`, or `None` unless every page of the range has one.
/// Blank pages do not widen it, so it takes on no separator of a neighbouring page.
fn segment_span(spans: &[PageBoundary], start: u32, end: u32) -> Option<Range<usize>> {
    let mut seen = std::collections::HashSet::new();
    let mut blank = None;
    let mut joined: Option<Range<usize>> = None;
    for page in spans.iter().filter(|page| (start..=end).contains(&page.page_number)) {
        seen.insert(page.page_number);
        if page.byte_start == page.byte_end {
            blank.get_or_insert(page.byte_start..page.byte_end);
            continue;
        }
        joined = Some(match joined {
            Some(span) => span.start.min(page.byte_start)..span.end.max(page.byte_end),
            None => page.byte_start..page.byte_end,
        });
    }
    joined.or(blank).filter(|_| seen.len() == (start..=end).count())
}

/// The boundaries of pages `start..=end`, measured from the start of `span`.
fn rebase_boundaries(spans: &[PageBoundary], start: u32, end: u32, span: &Range<usize>) -> Vec<PageBoundary> {
    spans
        .iter()
        .filter(|page| (start..=end).contains(&page.page_number))
        .map(|page| PageBoundary {
            byte_start: page.byte_start.clamp(span.start, span.end) - span.start,
            byte_end: page.byte_end.clamp(span.start, span.end) - span.start,
            page_number: page.page_number,
        })
        .collect()
}

/// The page texts joined by blank lines, with each page's boundary in the result.
fn join_pages(pages: &[crate::types::PageContent]) -> (String, Vec<PageBoundary>) {
    let mut content = String::new();
    let boundaries = pages
        .iter()
        .map(|page| {
            if !page.content.is_empty() && !content.is_empty() {
                content.push_str("\n\n");
            }
            let byte_start = content.len();
            content.push_str(&page.content);
            PageBoundary {
                byte_start,
                byte_end: content.len(),
                page_number: page.page_number,
            }
        })
        .collect();
    (content, boundaries)
}

/// Select the chunks of one segment and make their offsets index its `content`.
///
/// With a `span` (the slice of the whole-document content that `content` is), the chunks
/// intersecting it are shifted by its start, and one that crosses an edge is cut there.
/// Without one, the chunks overlapping the page range are searched for in `content`; one
/// that extends past the range is cut to the text it shares with an edge of `content`, and
/// one that cannot be placed is dropped. A cut chunk loses its vectors and token count.
///
/// Each surviving chunk has its `image_indices` remapped onto the split-local `images`
/// vector, its pages limited to the range, and `chunk_index`/`total_chunks` renumbered.
/// The second value is the number of chunks that could not be placed.
fn split_chunks(
    chunks: &[Chunk],
    start: u32,
    end: u32,
    image_index_map: &[Option<u32>],
    content: &str,
    span: Option<&Range<usize>>,
) -> (Vec<Chunk>, usize) {
    let mut dropped = 0;
    let mut out: Vec<Chunk> = match span {
        Some(span) => chunks
            .iter()
            .filter(|chunk| chunk.metadata.byte_start < span.end && chunk.metadata.byte_end > span.start)
            .filter_map(|chunk| shift_chunk(chunk, content, span))
            .collect(),
        None => {
            let mut search_from = 0;
            let overlapping = chunks.iter().filter(|chunk| chunk_overlaps_range(chunk, start, end));
            overlapping
                .filter_map(|chunk| {
                    let placed = locate_chunk(chunk, content, &mut search_from, start, end);
                    dropped += usize::from(placed.is_none());
                    placed
                })
                .collect()
        }
    };

    let total_chunks = out.len();
    for (index, chunk) in out.iter_mut().enumerate() {
        chunk.metadata.chunk_index = index;
        chunk.metadata.total_chunks = total_chunks;
        chunk.metadata.first_page = chunk.metadata.first_page.map(|page| page.clamp(start, end));
        chunk.metadata.last_page = chunk.metadata.last_page.map(|page| page.clamp(start, end));
        chunk.metadata.image_indices = chunk
            .metadata
            .image_indices
            .iter()
            .filter_map(|&old_index| image_index_map.get(old_index as usize).copied().flatten())
            .collect();
        chunk
            .metadata
            .page_spans
            .retain(|span| (start..=end).contains(&span.page));
    }
    (out, dropped)
}

/// Move a chunk that intersects `span` into the segment's coordinates. A chunk inside the
/// span keeps its text, which may differ from the slice (a repeated table header).
fn shift_chunk(chunk: &Chunk, content: &str, span: &Range<usize>) -> Option<Chunk> {
    let (byte_start, byte_end) = (chunk.metadata.byte_start, chunk.metadata.byte_end);
    let range = byte_start.max(span.start) - span.start..byte_end.min(span.end) - span.start;
    if byte_start >= span.start && byte_end <= span.end {
        let mut shifted = chunk.clone();
        shifted.metadata.byte_start = range.start;
        shifted.metadata.byte_end = range.end;
        return Some(shifted);
    }
    cut_chunk(chunk, content, range)
}

/// Place a chunk in a segment `content` whose position in the whole document is unknown.
fn locate_chunk(chunk: &Chunk, content: &str, search_from: &mut usize, start: u32, end: u32) -> Option<Chunk> {
    let text = chunk.content.as_str();
    let found = content[*search_from..]
        .find(text)
        .map(|at| *search_from + at)
        .or_else(|| content.find(text));
    if let Some(at) = found {
        *search_from = at + content[at..].chars().next().map_or(0, char::len_utf8);
        let mut placed = chunk.clone();
        placed.metadata.byte_start = at;
        placed.metadata.byte_end = at + text.len();
        return Some(placed);
    }

    // Only a chunk that may reach outside the range is cut; a coincidental match would
    // otherwise turn a chunk of another page into a fragment of this one.
    let starts_before = chunk.metadata.first_page.is_none_or(|page| page < start);
    let ends_after = chunk.metadata.last_page.is_none_or(|page| page > end);
    if (starts_before || ends_after) && !content.is_empty() && text.contains(content) {
        return cut_chunk(chunk, content, 0..content.len());
    }
    let head = if starts_before {
        Some(suffix_prefix_len(text, content))
            .filter(|&len| text[..text.len() - len].ends_with(char::is_whitespace))
            .unwrap_or(0)
    } else {
        0
    };
    let tail = if ends_after {
        Some(suffix_prefix_len(content, text))
            .filter(|&len| text[len..].starts_with(char::is_whitespace))
            .unwrap_or(0)
    } else {
        0
    };
    match (head, tail) {
        (0, 0) => None,
        _ if head >= tail => cut_chunk(chunk, content, 0..head),
        _ => cut_chunk(chunk, content, content.len() - tail..content.len()),
    }
}

/// The part of a chunk that is `content[range]`, or `None` when that part is blank. The
/// vectors and token count described the whole chunk, so they are removed.
fn cut_chunk(chunk: &Chunk, content: &str, range: Range<usize>) -> Option<Chunk> {
    let text = content.get(range.clone()).filter(|text| !text.trim().is_empty())?;
    let mut cut = chunk.clone();
    cut.content = text.to_string();
    cut.metadata.byte_start = range.start;
    cut.metadata.byte_end = range.end;
    cut.metadata.token_count = None;
    cut.embedding = None;
    cut.sparse_embedding = None;
    cut.late_interaction = None;
    Some(cut)
}

/// Length in bytes of the longest suffix of `text` that is a prefix of `pattern`, in linear
/// time (Knuth-Morris-Pratt). Matching whole UTF-8 strings keeps the result on a char boundary.
fn suffix_prefix_len(text: &str, pattern: &str) -> usize {
    let len = text.len().min(pattern.len());
    let (text, pattern) = (&text.as_bytes()[text.len() - len..], &pattern.as_bytes()[..len]);
    let mut fallback = vec![0usize; len];
    let mut matched = 0;
    for (index, &byte) in pattern.iter().enumerate().skip(1) {
        while matched > 0 && byte != pattern[matched] {
            matched = fallback[matched - 1];
        }
        matched += usize::from(byte == pattern[matched]);
        fallback[index] = matched;
    }
    matched = 0;
    for &byte in text {
        // `text` is no longer than `pattern`, so a full match can only end on its last byte.
        while matched > 0 && byte != pattern[matched] {
            matched = fallback[matched - 1];
        }
        matched += usize::from(byte == pattern[matched]);
    }
    matched
}

/// Deduplicate `processing_warnings` by `(source, message)` and tag each survivor's
/// `source` to make clear it was surfaced by the pre-split whole-document extraction
/// that `split_and_extract` partitions, not by per-segment processing.
fn deduped_split_warnings(warnings: &[ProcessingWarning]) -> Vec<ProcessingWarning> {
    let mut seen = std::collections::HashSet::new();
    warnings
        .iter()
        .filter(|warning| seen.insert((warning.source.clone(), warning.message.clone())))
        .map(|warning| ProcessingWarning {
            source: Cow::Owned(format!("split:{}", warning.source)),
            message: warning.message.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::page::{PageContent, PageStructure, PageUnitType};
    use crate::types::{ExtractedImage, Metadata, Table};

    #[cfg(feature = "office")]
    #[tokio::test]
    async fn input_is_sniffed_under_the_configured_limits() {
        use crate::core::mime::{DOCX_MIME_TYPE, docx_only_package_inspection_recognises};
        use crate::extractors::security::SecurityLimits;

        let one_file = SecurityLimits {
            max_files_in_archive: 1,
            ..Default::default()
        };

        for (security_limits, sniffed) in [(None, DOCX_MIME_TYPE), (Some(one_file), "application/zip")] {
            let config = SplitConfig {
                strategy: SplitStrategy::Auto,
                extraction: ExtractionConfig {
                    security_limits,
                    ..Default::default()
                },
            };

            let error = split_and_extract(&docx_only_package_inspection_recognises(), &config)
                .await
                .unwrap_err();

            assert!(
                matches!(&error, XbergError::UnsupportedFormat(message)
                    if *message == format!("split_and_extract currently supports PDF only, got {sniffed}")),
                "{error:?}"
            );
        }
    }

    fn sub_document_for_range(
        source: &ExtractedDocument,
        range: &RangeInclusive<u32>,
        is_first: bool,
        warnings: &[ProcessingWarning],
    ) -> SplitSegment {
        let page_spans = document_page_spans(source);
        super::sub_document_for_range(source, page_spans.as_deref(), range, is_first, warnings)
    }

    fn page(page_number: u32, content: &str) -> PageContent {
        PageContent {
            page_number,
            content: content.to_string(),
            tables: Vec::new(),
            image_indices: Vec::new(),
            image_preprocessing: None,
            hierarchy: None,
            is_blank: None,
            layout_regions: None,
            speaker_notes: None,
            section_name: None,
            sheet_name: None,
            ocr_confidence: None,
            native_content: None,
            geometry: None,
            viewports: None,
        }
    }

    fn table(page_number: u32) -> Table {
        Table {
            page_number,
            ..Default::default()
        }
    }

    fn image(page_number: u32) -> ExtractedImage {
        ExtractedImage {
            page_number: Some(page_number),
            ..Default::default()
        }
    }

    /// A 5-page document: pages carry text; tables on pages 1 and 4; images on
    /// pages 2 and 5.
    fn sample_doc() -> ExtractedDocument {
        ExtractedDocument {
            content: "whole".to_string(),
            mime_type: "application/pdf".into(),
            metadata: Metadata {
                pages: Some(PageStructure {
                    total_count: 5,
                    unit_type: PageUnitType::Page,
                    boundaries: None,
                    pages: None,
                }),
                ..Default::default()
            },
            tables: vec![std::sync::Arc::new(table(1)), std::sync::Arc::new(table(4))],
            images: Some(vec![image(2), image(5)]),
            pages: Some((1..=5).map(|n| page(n, &format!("page {n} text"))).collect()),
            ..Default::default()
        }
    }

    fn chunk_of(content: &str, range: Range<usize>, first: u32, last: u32) -> Chunk {
        Chunk {
            content: content[range.clone()].to_string(),
            chunk_type: Default::default(),
            embedding: Some(vec![0.5]),
            sparse_embedding: None,
            late_interaction: None,
            metadata: crate::types::ChunkMetadata {
                byte_start: range.start,
                byte_end: range.end,
                token_count: Some(3),
                chunk_index: 0,
                total_chunks: 4,
                first_page: Some(first),
                last_page: Some(last),
                heading_context: None,
                heading_path: Vec::new(),
                image_indices: Vec::new(),
                node_ids: Vec::new(),
                page_spans: Vec::new(),
                classifications: Vec::new(),
            },
        }
    }

    fn boundaries_of(document: &ExtractedDocument) -> Vec<(usize, usize, u32)> {
        let structure = document.metadata.pages.as_ref().expect("page structure");
        let boundaries = structure.boundaries.as_ref().expect("boundaries");
        boundaries
            .iter()
            .map(|boundary| (boundary.byte_start, boundary.byte_end, boundary.page_number))
            .collect()
    }

    /// Three pages inside `content`, with one chunk per page and a last one straddling
    /// pages 1 and 2.
    fn chunked_doc(content: &str, page_texts: [&str; 3]) -> ExtractedDocument {
        let at = |needle: &str| {
            let start = content.find(needle).expect("the content holds the page text");
            start..start + needle.len()
        };
        let chunk = |range, first, last| chunk_of(content, range, first, last);
        let mut doc = sample_doc();
        doc.content = content.to_string();
        doc.pages = Some((1..).zip(page_texts).map(|(n, text)| page(n, text)).collect());
        doc.metadata.pages.as_mut().expect("page structure").boundaries = Some(
            (1..)
                .zip(page_texts)
                .map(|(page_number, text)| PageBoundary {
                    byte_start: at(text).start,
                    byte_end: at(text).end,
                    page_number,
                })
                .collect(),
        );
        let mut chunks: Vec<Chunk> = (1..).zip(page_texts).map(|(n, text)| chunk(at(text), n, n)).collect();
        chunks.push(chunk(at(page_texts[0]).start + 6..at(page_texts[1]).start + 4, 1, 2));
        doc.chunks = Some(chunks);
        doc
    }

    fn assert_offsets_index_content(document: &ExtractedDocument) {
        for chunk in document.chunks.as_ref().expect("chunks") {
            assert_eq!(
                document.content.get(chunk.metadata.byte_start..chunk.metadata.byte_end),
                Some(chunk.content.as_str())
            );
        }
    }

    fn chunk_texts(document: &ExtractedDocument) -> Vec<&str> {
        let chunks = document.chunks.as_ref().expect("chunks");
        chunks.iter().map(|chunk| chunk.content.as_str()).collect()
    }

    #[test]
    fn segment_chunk_offsets_index_the_segment_content() {
        let doc = chunked_doc(
            "first page body\n\nsecond page body\n\nthird page body",
            ["first page body", "second page body", "third page body"],
        );

        let segments: Vec<ExtractedDocument> = [1..=1, 2..=2, 3..=3]
            .iter()
            .map(|range| sub_document_for_range(&doc, range, false, &[]).document)
            .collect();

        segments.iter().for_each(assert_offsets_index_content);
        assert_eq!(chunk_texts(&segments[0]), vec!["first page body", "page body"]);
        assert_eq!(chunk_texts(&segments[1]), vec!["second page body", "seco"]);
        assert_eq!(chunk_texts(&segments[2]), vec!["third page body"]);
        for segment in &segments[..2] {
            let straddler = &segment.chunks.as_ref().expect("chunks")[1];
            assert_eq!(straddler.embedding, None);
            assert_eq!(straddler.metadata.token_count, None);
        }
        assert_eq!(boundaries_of(&segments[1]), vec![(0, 16, 2)]);
    }

    #[cfg(feature = "chunking")]
    #[test]
    fn markup_inside_a_page_loses_no_chunk_of_a_rendered_document() {
        let content = "# One\n\nintro\n\n- alpha\n\n## Two\n\n- beta\n\n# Three\n\ngamma";
        let texts = ["# One\n\nintro\n\n- alpha", "## Two\n\n- beta", "# Three\n\ngamma"];
        let mut doc = sample_doc();
        doc.content = content.to_string();
        doc.pages = Some(vec![
            page(1, "One\n\nintro\n\nalpha"),
            page(2, "Two\n\nbeta"),
            page(3, "Three\n\ngamma"),
        ]);
        doc.chunks = Some(
            (1..)
                .zip(texts)
                .map(|(n, text)| {
                    let start = content.find(text).expect("the content holds the chunk");
                    chunk_of(content, start..start + text.len(), n, n)
                })
                .collect(),
        );

        for (n, text) in (1..).zip(texts) {
            let segment = sub_document_for_range(&doc, &(n..=n), false, &[]).document;

            assert_eq!(segment.content, text);
            assert_eq!(chunk_texts(&segment), vec![text]);
            assert_offsets_index_content(&segment);
            assert_eq!(boundaries_of(&segment), vec![(0, text.len(), n)]);
            assert!(segment.processing_warnings.is_empty());
        }
    }

    #[cfg(feature = "chunking")]
    #[test]
    fn stale_stored_boundaries_do_not_shape_a_segment() {
        let mut doc = chunked_doc(
            "first page body\n\nsecond page body\n\nthird page body",
            ["first page body", "second page body", "third page body"],
        );
        let structure = doc.metadata.pages.as_mut().expect("page structure");
        structure.boundaries = Some(
            [(0, 5, 1), (5, 20, 2), (20, 40, 3)]
                .map(|(byte_start, byte_end, page_number)| PageBoundary {
                    byte_start,
                    byte_end,
                    page_number,
                })
                .to_vec(),
        );

        let segment = sub_document_for_range(&doc, &(2..=2), false, &[]).document;

        assert_eq!(segment.content, "second page body");
        assert_eq!(chunk_texts(&segment), vec!["second page body", "seco"]);
        assert_eq!(boundaries_of(&segment), vec![(0, 16, 2)]);
    }

    #[cfg(feature = "chunking")]
    #[test]
    fn a_page_missing_from_the_rendering_takes_no_word_from_the_page_before() {
        let content = "first page body\n\nSECOND X\n\nthird page body";
        let texts = ["first page body", "SECOND X", "third page body"];
        let mut doc = sample_doc();
        doc.content = content.to_string();
        doc.pages = Some(vec![
            page(1, "first page body"),
            page(2, "second page body"),
            page(3, "third page body"),
        ]);
        doc.chunks = Some(
            (1..)
                .zip(texts)
                .map(|(n, text)| {
                    let start = content.find(text).expect("the content holds the chunk");
                    chunk_of(content, start..start + text.len(), n, n)
                })
                .collect(),
        );

        for (n, text) in (1..).zip(texts) {
            let segment = sub_document_for_range(&doc, &(n..=n), false, &[]).document;

            assert_eq!(segment.content, text);
            assert_eq!(chunk_texts(&segment), vec![text]);
            assert_eq!(segment.chunks.as_ref().expect("chunks")[0].embedding, Some(vec![0.5]));
            assert!(segment.processing_warnings.is_empty());
        }
    }

    #[cfg(feature = "chunking")]
    #[test]
    fn a_page_with_text_but_no_part_of_the_content_is_joined_from_its_text() {
        let content = "first page body\n\nthird page body";
        let mut doc = sample_doc();
        doc.content = content.to_string();
        doc.pages = Some(vec![
            page(1, "first page body"),
            page(2, "missing words"),
            page(3, "third page body"),
        ]);
        doc.chunks = Some(vec![chunk_of(content, 0..15, 1, 1)]);

        let segment = sub_document_for_range(&doc, &(2..=2), false, &[]).document;

        assert_eq!(segment.content, "missing words");
        assert_eq!(boundaries_of(&segment), vec![(0, 13, 2)]);
    }

    #[test]
    fn a_segment_of_a_rendered_document_keeps_every_chunk() {
        let doc = chunked_doc("# first\n\n# second\n\n# third", ["# first", "# second", "# third"]);

        let segment = sub_document_for_range(&doc, &(2..=3), false, &[]).document;

        assert_eq!(segment.content, "# second\n\n# third");
        assert_eq!(chunk_texts(&segment), vec!["# second", "# third", "# se"]);
        assert_offsets_index_content(&segment);
        assert!(segment.processing_warnings.is_empty());
    }

    #[test]
    fn a_chunk_that_cannot_be_located_is_dropped_with_a_warning() {
        let mut doc = chunked_doc(
            "first page body\n\nsecond page body\n\nthird page body",
            ["first page body", "second page body", "third page body"],
        );
        // A range with a page the source does not hold cannot be sliced out of the content.
        doc.pages.as_mut().expect("pages").truncate(2);
        let chunks = doc.chunks.as_mut().expect("chunks");
        chunks.remove(2);
        chunks[0].content = "not in any page".to_string();

        let segment = sub_document_for_range(&doc, &(1..=3), false, &[]).document;

        assert_eq!(chunk_texts(&segment), vec!["second page body", "page body\n\nseco"]);
        assert_offsets_index_content(&segment);
        assert_eq!(segment.processing_warnings.len(), 1);
        assert_eq!(segment.processing_warnings[0].source.as_ref(), "split:chunking");
        assert_eq!(
            segment.processing_warnings[0].message.as_ref(),
            "1 chunk(s) could not be located in this segment and were dropped"
        );
    }

    #[test]
    fn suffix_prefix_len_finds_the_longest_overlap() {
        assert_eq!(suffix_prefix_len("abcab", "cabz"), 3);
        assert_eq!(suffix_prefix_len("aaaa", "aa"), 2);
        assert_eq!(suffix_prefix_len("abc", "xyz"), 0);
        assert_eq!(suffix_prefix_len("", "abc"), 0);
    }

    #[test]
    #[allow(clippy::reversed_empty_ranges)]
    fn page_ranges_validation_rejects_out_of_bounds() {
        assert!(
            ranges_from_page_ranges(std::slice::from_ref(&(1..=6)), 5).is_err(),
            "end beyond page count"
        );
        assert!(
            ranges_from_page_ranges(std::slice::from_ref(&(0..=2)), 5).is_err(),
            "start below 1"
        );
        assert!(
            ranges_from_page_ranges(std::slice::from_ref(&(3..=2)), 5).is_err(),
            "start after end"
        );
        assert!(ranges_from_page_ranges(&[], 5).is_err(), "empty range list");
        assert!(ranges_from_page_ranges(&[1..=3, 4..=5], 5).is_ok());
    }

    #[test]
    fn sub_document_partitions_pages_tables_images_by_range() {
        let doc = sample_doc();
        let segment = sub_document_for_range(&doc, &(1..=3), true, &[]);

        assert_eq!(segment.page_range, 1..=3);
        let out = &segment.document;
        let page_numbers: Vec<u32> = out.pages.as_ref().unwrap().iter().map(|p| p.page_number).collect();
        assert_eq!(page_numbers, vec![1, 2, 3]);
        assert_eq!(out.tables.len(), 1);
        assert_eq!(out.tables[0].page_number, 1);
        assert_eq!(out.images.as_ref().unwrap().len(), 1);
        assert_eq!(out.images.as_ref().unwrap()[0].page_number, Some(2));
        assert_eq!(out.content, "page 1 text\n\npage 2 text\n\npage 3 text");
        assert_eq!(boundaries_of(out), vec![(0, 11, 1), (13, 24, 2), (26, 37, 3)]);
        assert_eq!(out.counts.pages, 3);
        assert_eq!(out.counts.tables, 1);
        assert_eq!(out.counts.images, 1);
        assert_eq!(out.metadata.pages.as_ref().unwrap().total_count, 3);
    }

    #[test]
    fn every_segment_keeps_the_downgraded_output_format_flag() {
        let mut doc = sample_doc();
        doc.output_format_downgraded = true;

        let first = sub_document_for_range(&doc, &(1..=3), true, &[]);
        let second = sub_document_for_range(&doc, &(4..=5), false, &[]);

        assert!(first.document.output_format_downgraded);
        assert!(second.document.output_format_downgraded);
    }

    #[test]
    fn a_segment_carries_the_kept_text_layer_of_its_pages() {
        let mut doc = sample_doc();
        doc.pages.as_mut().expect("the sample has pages")[1].native_content = Some("Ref KX-204".to_string());

        let segment = sub_document_for_range(&doc, &(1..=3), true, &[]);

        let pages = segment.document.pages.as_ref().expect("the segment has pages");
        assert_eq!(pages[1].page_number, 2);
        assert_eq!(pages[1].native_content.as_deref(), Some("Ref KX-204"));
        assert_eq!(pages[0].native_content, None);
        assert_eq!(pages[0].content, "page 1 text");
    }

    #[test]
    fn sub_document_second_segment_covers_remaining_pages() {
        let doc = sample_doc();
        let segment = sub_document_for_range(&doc, &(4..=5), false, &[]);
        let out = &segment.document;
        assert_eq!(out.counts.pages, 2);
        assert_eq!(out.tables[0].page_number, 4);
        assert_eq!(out.images.as_ref().unwrap()[0].page_number, Some(5));
    }

    #[cfg(feature = "heuristics")]
    #[test]
    fn auto_ranges_single_document_yields_one_full_range() {
        let doc = sample_doc();
        let ranges = auto_ranges(&doc, 5).unwrap();
        assert_eq!(ranges, std::iter::once(1..=5).collect::<Vec<_>>());
    }

    #[cfg(feature = "heuristics")]
    #[test]
    fn auto_ranges_folds_boundaries_into_contiguous_ranges() {
        use crate::heuristics::multidoc::{BoundaryReason, DocumentBoundary};

        let boundaries = vec![
            DocumentBoundary {
                start_page: 1,
                end_page: 1,
                confidence: 1.0,
                reason: BoundaryReason::Start,
            },
            DocumentBoundary {
                start_page: 3,
                end_page: 3,
                confidence: 0.9,
                reason: BoundaryReason::PageOneMarker,
            },
            DocumentBoundary {
                start_page: 5,
                end_page: 5,
                confidence: 0.85,
                reason: BoundaryReason::LetterheadReset,
            },
            DocumentBoundary {
                start_page: 8,
                end_page: 8,
                confidence: 1.0,
                reason: BoundaryReason::End,
            },
        ];
        let ranges = fold_boundaries_into_ranges(&boundaries, 8);
        assert_eq!(ranges, vec![1..=2, 3..=4, 5..=8]);
    }
}

/// Issue #210 — every enrichment field must survive `split_and_extract`.
///
/// These are unit tests rather than integration tests because the enrichment
/// fields under test (`entities`, `summary`, `translation`, `redaction_report`,
/// `llm_usage`, `page_classifications`, `code_intelligence`, …) are populated by
/// backends that need ONNX models, network access, or an LLM provider. They cannot
/// be produced deterministically from a fixture PDF through the public
/// `split_and_extract` entry point, and `sub_document_for_range` — the function that
/// owns the field-by-field distribution decision — is private to this module.
/// The reachable subset is covered end-to-end in
/// `tests/issue_210_split_and_extract_enrichment.rs`.
#[cfg(test)]
mod enrichment_preservation_tests {
    use std::collections::HashMap;

    use super::*;
    use crate::types::annotations::{PdfAnnotation, PdfAnnotationType};
    use crate::types::classification::{ClassificationLabel, PageClassification};
    use crate::types::document_structure::DocumentStructure;
    use crate::types::entity::{Entity, EntityCategory};
    use crate::types::extraction::{
        ArchiveEntry, Chunk, ChunkMetadata, ChunkType, Element, ElementMetadata, ElementType, ExtractionMethod,
        LlmUsage, PageSpan,
    };
    use crate::types::form_field::{FormFieldType, PdfFormField};
    use crate::types::formula::Formula;
    use crate::types::ocr_elements::OcrElement;
    use crate::types::page::{PageContent, PageStructure, PageUnitType};
    use crate::types::redaction::{PiiCategory, RedactionFinding, RedactionReport, RedactionStrategy};
    use crate::types::revisions::{DocumentRevision, RevisionDelta, RevisionKind};
    use crate::types::summary::{DocumentSummary, SummaryStrategy};
    use crate::types::translation::Translation;
    use crate::types::uri::{ExtractedUri, UriKind};
    use crate::types::{ExtractedImage, Metadata, OcrPageFailure, Table};

    fn sub_document_for_range(
        source: &ExtractedDocument,
        range: &RangeInclusive<u32>,
        is_first: bool,
        warnings: &[ProcessingWarning],
    ) -> SplitSegment {
        let page_spans = document_page_spans(source);
        super::sub_document_for_range(source, page_spans.as_deref(), range, is_first, warnings)
    }

    fn page(page_number: u32) -> PageContent {
        PageContent {
            page_number,
            content: format!("page {page_number} text"),
            tables: Vec::new(),
            image_indices: Vec::new(),
            image_preprocessing: None,
            hierarchy: None,
            is_blank: None,
            layout_regions: None,
            speaker_notes: None,
            section_name: None,
            sheet_name: None,
            ocr_confidence: None,
            native_content: None,
            geometry: None,
            viewports: None,
        }
    }

    fn table(page_number: u32) -> Table {
        Table {
            page_number,
            ..Default::default()
        }
    }

    fn image(image_index: u32, page_number: Option<u32>) -> ExtractedImage {
        ExtractedImage {
            image_index,
            page_number,
            ..Default::default()
        }
    }

    fn element(text: &str, page_number: Option<u32>) -> Element {
        Element {
            element_id: String::new(),
            element_type: ElementType::NarrativeText,
            text: text.to_string(),
            metadata: ElementMetadata {
                page_number,
                filename: None,
                coordinates: None,
                element_index: None,
                additional: HashMap::new(),
            },
        }
    }

    fn ocr_element(text: &str, page_number: u32) -> OcrElement {
        OcrElement {
            text: text.to_string(),
            page_number,
            ..Default::default()
        }
    }

    fn annotation(page_number: u32) -> PdfAnnotation {
        PdfAnnotation {
            annotation_type: PdfAnnotationType::Text,
            content: Some(format!("note on {page_number}")),
            page_number,
            bounding_box: None,
            author: None,
            modified: None,
            color: None,
            subject: None,
            quad_points: None,
            marked_text: None,
            vertices: None,
            ink_list: None,
            measure: None,
        }
    }

    fn formula(latex: &str, page: u32) -> Formula {
        Formula {
            latex: latex.to_string(),
            bbox: None,
            page: Some(page),
        }
    }

    fn form_field(name: &str, page: Option<u32>) -> PdfFormField {
        PdfFormField {
            name: name.to_string(),
            full_name: format!("form.{name}"),
            field_type: FormFieldType::default(),
            value: None,
            default_value: None,
            flags: 0,
            page,
            bbox: None,
            max_length: None,
            tooltip: None,
        }
    }

    fn uri(url: &str, page: Option<u32>) -> ExtractedUri {
        ExtractedUri {
            url: url.to_string(),
            label: None,
            page,
            kind: UriKind::Hyperlink,
        }
    }

    fn classification(page_number: u32, label: &str) -> PageClassification {
        PageClassification {
            page_number,
            labels: vec![ClassificationLabel {
                label: label.to_string(),
                confidence: Some(0.5),
            }],
        }
    }

    fn warning(source: &'static str, message: &'static str) -> ProcessingWarning {
        ProcessingWarning {
            source: Cow::Borrowed(source),
            message: Cow::Borrowed(message),
        }
    }

    fn chunk(content: &str, pages: Option<(u32, u32)>, image_indices: Vec<u32>, spans: Vec<u32>) -> Chunk {
        Chunk {
            content: content.to_string(),
            chunk_type: ChunkType::default(),
            embedding: Some(vec![0.5, 0.25]),
            sparse_embedding: None,
            late_interaction: None,
            metadata: ChunkMetadata {
                byte_start: 0,
                byte_end: content.len(),
                token_count: Some(7),
                // Deliberately bogus whole-document numbering: the split must renumber it.
                chunk_index: 99,
                total_chunks: 99,
                first_page: pages.map(|(first, _)| first),
                last_page: pages.map(|(_, last)| last),
                heading_context: None,
                heading_path: Vec::new(),
                image_indices,
                node_ids: Vec::new(),
                page_spans: spans.into_iter().map(|page| PageSpan { page, bbox: None }).collect(),
                classifications: Vec::new(),
            },
        }
    }

    /// A 6-page document with *every* enrichment field populated.
    ///
    /// Page attribution (used by the per-segment assertions below):
    /// - tables: 1, 6            - images: 2, 4          - annotations: 1, 4
    /// - formulas: 2, 6          - ocr_elements: 3, 6    - classifications: 2, 4
    /// - uris: 1, 6, none        - form_fields: 3, none  - elements: 1, 4, none
    /// - chunks: 1-2, 3-4, 5-6, and one with no page attribution, each with text found in its pages
    ///
    /// Page 5 deliberately carries no page-attributed enrichment at all.
    fn enriched_doc() -> ExtractedDocument {
        ExtractedDocument {
            content: "whole document".to_string(),
            mime_type: "application/pdf".into(),
            metadata: Metadata {
                pages: Some(PageStructure {
                    total_count: 6,
                    unit_type: PageUnitType::Page,
                    boundaries: None,
                    pages: None,
                }),
                ..Default::default()
            },
            extraction_method: Some(ExtractionMethod::Native),
            tables: vec![std::sync::Arc::new(table(1)), std::sync::Arc::new(table(6))],
            counts: DocumentCounts {
                pages: 6,
                tables: 2,
                images: 2,
            },
            detected_languages: Some(vec!["en".to_string(), "de".to_string()]),
            chunks: Some(vec![
                chunk("page 1", Some((1, 2)), vec![0], vec![1, 2]),
                chunk("page 3", Some((3, 4)), vec![1], vec![3, 4]),
                chunk("page 5", Some((5, 6)), Vec::new(), vec![5, 6]),
                chunk("text", None, Vec::new(), Vec::new()),
            ]),
            images: Some(vec![image(0, Some(2)), image(1, Some(4))]),
            pages: Some((1..=6).map(page).collect()),
            elements: Some(vec![
                element("e1", Some(1)),
                element("e2", Some(4)),
                element("e3", None),
            ]),
            ocr_elements: Some(vec![ocr_element("o3", 3), ocr_element("o6", 6)]),
            document: Some(DocumentStructure {
                nodes: Vec::new(),
                source_format: Some("pdf".to_string()),
                relationships: Vec::new(),
                node_types: vec!["paragraph".to_string()],
            }),
            extracted_keywords: Some(vec![crate::types::keywords::Keyword {
                text: "invoice".to_string(),
                score: 0.5,
                algorithm: crate::types::keywords::KeywordAlgorithm::default(),
                positions: Some(vec![3]),
            }]),
            detected_language_confidences: Some(vec![crate::types::LanguageConfidence {
                language: "en".to_string(),
                confidence: 0.9,
                proportion: 1.0,
                script: "Latin".to_string(),
                reliable: true,
            }]),
            quality_score: Some(0.75),
            processing_warnings: vec![
                warning("chunking", "tokenizer fallback"),
                warning("chunking", "tokenizer fallback"),
                warning("language_detection", "low confidence"),
            ],
            annotations: Some(vec![annotation(1), annotation(4)]),
            children: Some(vec![ArchiveEntry {
                path: "inner.txt".to_string(),
                mime_type: "text/plain".to_string(),
                result: Box::new(ExtractedDocument::default()),
            }]),
            uris: Some(vec![
                uri("https://one.example", Some(1)),
                uri("https://six.example", Some(6)),
                uri("https://pageless.example", None),
            ]),
            revisions: Some(vec![DocumentRevision {
                revision_id: "r1".to_string(),
                author: Some("Ada".to_string()),
                timestamp: None,
                kind: RevisionKind::Insertion,
                anchor: None,
                delta: RevisionDelta::default(),
            }]),
            structured_output: Some(serde_json::json!({ "invoice_total": 42 })),
            code_intelligence: Some(serde_json::json!({ "functions": 3 })),
            llm_usage: Some(vec![LlmUsage {
                model: "gpt-test".to_string(),
                source: "vlm-ocr".to_string(),
                input_tokens: Some(11),
                output_tokens: Some(5),
                total_tokens: Some(16),
                estimated_cost: Some(0.25),
                finish_reason: Some("stop".to_string()),
            }]),
            entities: Some(vec![Entity {
                category: EntityCategory::Person,
                text: "Ada".to_string(),
                start: 0,
                end: 3,
                confidence: Some(0.9),
            }]),
            summary: Some(DocumentSummary {
                text: "a summary".to_string(),
                strategy: SummaryStrategy::Extractive,
                token_count: Some(3),
            }),
            extraction_confidence: Some(crate::types::confidence::ExtractionConfidence {
                text_coverage: 0.8,
                ocr_aggregate: None,
                schema_compliance: crate::types::confidence::SchemaCompliance::AllValid,
                combined: 0.9,
            }),
            translation: Some(Translation {
                target_lang: "de".to_string(),
                source_lang: Some("en".to_string()),
                content: "ganzes dokument".to_string(),
                formatted_content: None,
            }),
            page_classifications: Some(vec![classification(2, "invoice"), classification(4, "letter")]),
            redaction_report: Some(RedactionReport {
                findings: vec![RedactionFinding {
                    start: 0,
                    end: 3,
                    category: PiiCategory::Email,
                    strategy: RedactionStrategy::Mask,
                    replacement_token: "[REDACTED]".to_string(),
                    country: None,
                    identifier: None,
                    surface: None,
                }],
                total_redacted: 1,
            }),
            formulas: vec![formula("e=mc^2", 2), formula("a+b", 6)],
            form_fields: vec![form_field("f3", Some(3)), form_field("fnone", None)],
            ocr_page_failures: Some(vec![
                OcrPageFailure {
                    page: 2,
                    error: "backend timed out".to_string(),
                    recovered: true,
                },
                OcrPageFailure {
                    page: 5,
                    error: "recognition failed".to_string(),
                    recovered: false,
                },
            ]),
            ..Default::default()
        }
    }

    /// Split [`enriched_doc`] into the three segments 1..=2, 3..=4, 5..=6.
    fn three_segments(source: &ExtractedDocument) -> Vec<SplitSegment> {
        let warnings = deduped_split_warnings(&source.processing_warnings);
        [1..=2u32, 3..=4u32, 5..=6u32]
            .iter()
            .enumerate()
            .map(|(index, range)| sub_document_for_range(source, range, index == 0, &warnings))
            .collect()
    }

    fn segment(source: &ExtractedDocument, range: RangeInclusive<u32>, is_first: bool) -> SplitSegment {
        let warnings = deduped_split_warnings(&source.processing_warnings);
        sub_document_for_range(source, &range, is_first, &warnings)
    }

    fn uri_urls(document: &ExtractedDocument) -> Vec<&str> {
        document
            .uris
            .as_ref()
            .expect("uris must survive the split")
            .iter()
            .map(|item| item.url.as_str())
            .collect()
    }

    fn element_texts(document: &ExtractedDocument) -> Vec<&str> {
        document
            .elements
            .as_ref()
            .expect("elements must survive the split")
            .iter()
            .map(|item| item.text.as_str())
            .collect()
    }

    fn form_field_names(document: &ExtractedDocument) -> Vec<&str> {
        document.form_fields.iter().map(|item| item.name.as_str()).collect()
    }

    fn chunk_contents(document: &ExtractedDocument) -> Vec<&str> {
        document
            .chunks
            .as_ref()
            .expect("chunks must survive the split")
            .iter()
            .map(|item| item.content.as_str())
            .collect()
    }

    #[test]
    fn should_copy_whole_document_scalar_enrichment_onto_every_segment_when_split_into_three() {
        let source = enriched_doc();
        let segments = three_segments(&source);
        assert_eq!(segments.len(), 3, "three ranges must yield three segments");

        for (index, split) in segments.iter().enumerate() {
            let out = &split.document;
            assert_eq!(out.mime_type.as_ref(), "application/pdf", "segment {index}");
            assert_eq!(out.extraction_method, Some(ExtractionMethod::Native), "segment {index}");
            assert_eq!(
                out.detected_languages,
                Some(vec!["en".to_string(), "de".to_string()]),
                "segment {index}"
            );
            assert_eq!(out.quality_score, Some(0.75), "segment {index}");
            assert_eq!(
                out.detected_language_confidences, source.detected_language_confidences,
                "segment {index}"
            );

            let summary = out
                .summary
                .as_ref()
                .unwrap_or_else(|| panic!("summary on segment {index}"));
            assert_eq!(summary.text, "a summary");
            assert_eq!(summary.strategy, SummaryStrategy::Extractive);
            assert_eq!(summary.token_count, Some(3));

            let translation = out
                .translation
                .as_ref()
                .unwrap_or_else(|| panic!("translation on segment {index}"));
            assert_eq!(translation.target_lang, "de");
            assert_eq!(translation.source_lang.as_deref(), Some("en"));
            assert_eq!(translation.content, "ganzes dokument");
            assert_eq!(translation.formatted_content, None);

            assert_eq!(
                out.structured_output,
                Some(serde_json::json!({ "invoice_total": 42 })),
                "segment {index}"
            );

            let structure = out
                .document
                .as_ref()
                .unwrap_or_else(|| panic!("document structure on segment {index}"));
            assert_eq!(structure.source_format.as_deref(), Some("pdf"));
            assert_eq!(structure.node_types, vec!["paragraph".to_string()]);

            let children = out
                .children
                .as_ref()
                .unwrap_or_else(|| panic!("children on segment {index}"));
            assert_eq!(children.len(), 1);
            assert_eq!(children[0].path, "inner.txt");
            assert_eq!(children[0].mime_type, "text/plain");

            {
                let confidence = out
                    .extraction_confidence
                    .as_ref()
                    .unwrap_or_else(|| panic!("extraction confidence on segment {index}"));
                assert_eq!(confidence.text_coverage, 0.8);
                assert_eq!(confidence.combined, 0.9);
                assert_eq!(confidence.ocr_aggregate, None);
            }

            assert_eq!(
                out.code_intelligence,
                Some(serde_json::json!({ "functions": 3 })),
                "segment {index}"
            );
        }
    }

    #[test]
    fn should_attach_whole_document_resource_lists_to_the_first_segment_only_when_split_into_three() {
        let source = enriched_doc();
        let segments = three_segments(&source);

        let first = &segments[0].document;

        let entities = first.entities.as_ref().expect("entities on the first segment");
        assert_eq!(entities.len(), 1);
        assert_eq!(entities[0].category, EntityCategory::Person);
        assert_eq!(entities[0].text, "Ada");
        assert_eq!(entities[0].start, 0);
        assert_eq!(entities[0].end, 3);
        assert_eq!(entities[0].confidence, Some(0.9));

        let report = first
            .redaction_report
            .as_ref()
            .expect("redaction report on first segment");
        assert_eq!(report.total_redacted, 1);
        assert_eq!(report.findings.len(), 1);
        assert_eq!(report.findings[0].category, PiiCategory::Email);
        assert_eq!(report.findings[0].replacement_token, "[REDACTED]");

        let usage = first.llm_usage.as_ref().expect("llm usage on first segment");
        assert_eq!(usage.len(), 1);
        assert_eq!(usage[0].model, "gpt-test");
        assert_eq!(usage[0].source, "vlm-ocr");
        assert_eq!(usage[0].total_tokens, Some(16));
        assert_eq!(usage[0].estimated_cost, Some(0.25));

        let revisions = first.revisions.as_ref().expect("revisions on first segment");
        assert_eq!(revisions.len(), 1);
        assert_eq!(revisions[0].revision_id, "r1");
        assert_eq!(revisions[0].kind, RevisionKind::Insertion);

        {
            let keywords = first
                .extracted_keywords
                .as_ref()
                .expect("extracted keywords on first segment");
            assert_eq!(keywords.len(), 1);
            assert_eq!(keywords[0].text, "invoice");
            assert_eq!(keywords[0].score, 0.5);
            assert_eq!(keywords[0].positions, Some(vec![3]));
        }

        for (index, split) in segments.iter().enumerate().skip(1) {
            let out = &split.document;
            assert_eq!(out.entities, None, "segment {index} must not duplicate entities");
            assert_eq!(
                out.redaction_report, None,
                "segment {index} must not duplicate the redaction report"
            );
            assert!(out.llm_usage.is_none(), "segment {index} must not duplicate llm usage");
            assert!(out.revisions.is_none(), "segment {index} must not duplicate revisions");
            assert_eq!(
                out.extracted_keywords, None,
                "segment {index} must not duplicate keywords"
            );
        }
    }

    #[test]
    fn should_partition_page_attributed_enrichment_per_segment_when_split_into_three() {
        let source = enriched_doc();
        let segments = three_segments(&source);

        let first = &segments[0].document;
        assert_eq!(segments[0].page_range, 1..=2);
        assert_eq!(first.content, "page 1 text\n\npage 2 text");
        assert_eq!(
            first.counts,
            DocumentCounts {
                pages: 2,
                tables: 1,
                images: 1
            }
        );
        assert_eq!(first.metadata.pages.as_ref().expect("page structure").total_count, 2);
        assert_eq!(
            first.tables.iter().map(|t| t.page_number).collect::<Vec<_>>(),
            vec![1u32]
        );
        assert_eq!(
            first
                .images
                .as_ref()
                .expect("images")
                .iter()
                .map(|i| i.image_index)
                .collect::<Vec<_>>(),
            vec![0u32]
        );
        assert_eq!(
            first
                .annotations
                .as_ref()
                .expect("annotations")
                .iter()
                .map(|a| a.page_number)
                .collect::<Vec<_>>(),
            vec![1u32]
        );
        assert_eq!(
            first.formulas.iter().map(|f| f.latex.as_str()).collect::<Vec<_>>(),
            vec!["e=mc^2"]
        );
        assert_eq!(first.ocr_elements.as_ref().expect("ocr elements").len(), 0);
        assert_eq!(
            first.page_classifications.as_ref().expect("classifications"),
            &vec![classification(2, "invoice")]
        );
        assert_eq!(element_texts(first), vec!["e1", "e3"]);

        let second = &segments[1].document;
        assert_eq!(segments[1].page_range, 3..=4);
        assert_eq!(second.content, "page 3 text\n\npage 4 text");
        assert_eq!(
            second.counts,
            DocumentCounts {
                pages: 2,
                tables: 0,
                images: 1
            }
        );
        assert_eq!(second.tables.len(), 0);
        assert_eq!(
            second
                .images
                .as_ref()
                .expect("images")
                .iter()
                .map(|i| i.image_index)
                .collect::<Vec<_>>(),
            vec![1u32]
        );
        assert_eq!(
            second
                .annotations
                .as_ref()
                .expect("annotations")
                .iter()
                .map(|a| a.page_number)
                .collect::<Vec<_>>(),
            vec![4u32]
        );
        assert_eq!(second.formulas.len(), 0);
        assert_eq!(
            second
                .ocr_elements
                .as_ref()
                .expect("ocr elements")
                .iter()
                .map(|e| e.text.as_str())
                .collect::<Vec<_>>(),
            vec!["o3"]
        );
        assert_eq!(
            second.page_classifications.as_ref().expect("classifications"),
            &vec![classification(4, "letter")]
        );
        assert_eq!(element_texts(second), vec!["e2", "e3"]);

        let third = &segments[2].document;
        assert_eq!(segments[2].page_range, 5..=6);
        assert_eq!(third.content, "page 5 text\n\npage 6 text");
        assert_eq!(
            third.counts,
            DocumentCounts {
                pages: 2,
                tables: 1,
                images: 0
            }
        );
        assert_eq!(
            third.tables.iter().map(|t| t.page_number).collect::<Vec<_>>(),
            vec![6u32]
        );
        assert_eq!(third.images.as_ref().expect("images").len(), 0);
        assert_eq!(third.annotations.as_ref().expect("annotations").len(), 0);
        assert_eq!(
            third.formulas.iter().map(|f| f.latex.as_str()).collect::<Vec<_>>(),
            vec!["a+b"]
        );
        assert_eq!(
            third
                .ocr_elements
                .as_ref()
                .expect("ocr elements")
                .iter()
                .map(|e| e.text.as_str())
                .collect::<Vec<_>>(),
            vec!["o6"]
        );
        assert_eq!(third.page_classifications.as_ref().expect("classifications").len(), 0);
        assert_eq!(element_texts(third), vec!["e3"]);
    }

    #[test]
    fn should_keep_enrichment_without_page_attribution_in_every_segment() {
        let source = enriched_doc();
        let segments = three_segments(&source);

        assert_eq!(
            uri_urls(&segments[0].document),
            vec!["https://one.example", "https://pageless.example"]
        );
        assert_eq!(uri_urls(&segments[1].document), vec!["https://pageless.example"]);
        assert_eq!(
            uri_urls(&segments[2].document),
            vec!["https://six.example", "https://pageless.example"]
        );

        assert_eq!(form_field_names(&segments[0].document), vec!["fnone"]);
        assert_eq!(form_field_names(&segments[1].document), vec!["f3", "fnone"]);
        assert_eq!(form_field_names(&segments[2].document), vec!["fnone"]);

        for (index, split) in segments.iter().enumerate() {
            assert!(
                element_texts(&split.document).contains(&"e3"),
                "the page-less element must appear on segment {index}"
            );
        }
    }

    #[test]
    fn should_filter_and_renumber_chunks_per_segment_when_split_into_three() {
        let source = enriched_doc();
        let segments = three_segments(&source);

        assert_eq!(chunk_contents(&segments[0].document), vec!["page 1", "text"]);
        assert_eq!(chunk_contents(&segments[1].document), vec!["page 3", "text"]);
        assert_eq!(chunk_contents(&segments[2].document), vec!["page 5", "text"]);

        for (index, split) in segments.iter().enumerate() {
            let chunks = split.document.chunks.as_ref().expect("chunks");
            assert_eq!(
                chunks.iter().map(|c| c.metadata.chunk_index).collect::<Vec<_>>(),
                vec![0usize, 1],
                "segment {index} must renumber chunk_index"
            );
            assert_eq!(
                chunks.iter().map(|c| c.metadata.total_chunks).collect::<Vec<_>>(),
                vec![2usize, 2],
                "segment {index} must renumber total_chunks"
            );
            assert_eq!(
                chunks[0].embedding,
                Some(vec![0.5f32, 0.25]),
                "segment {index} must keep chunk embeddings"
            );
            assert_eq!(chunks[0].metadata.token_count, Some(7), "segment {index}");
            assert_eq!(chunks[1].metadata.page_spans, Vec::<PageSpan>::new(), "segment {index}");
        }

        assert_eq!(
            segments[0].document.chunks.as_ref().expect("chunks")[0]
                .metadata
                .page_spans,
            vec![PageSpan { page: 1, bbox: None }, PageSpan { page: 2, bbox: None }]
        );
        assert_eq!(
            segments[1].document.chunks.as_ref().expect("chunks")[0]
                .metadata
                .page_spans,
            vec![PageSpan { page: 3, bbox: None }, PageSpan { page: 4, bbox: None }]
        );

        // `image_indices` are indices into the segment's own `images` vector.
        assert_eq!(
            segments[0].document.chunks.as_ref().expect("chunks")[0]
                .metadata
                .image_indices,
            vec![0u32]
        );
        assert_eq!(
            segments[1].document.chunks.as_ref().expect("chunks")[0]
                .metadata
                .image_indices,
            vec![0u32],
            "the page-4 image is at split-local index 0 in segment 3..=4"
        );
        assert_eq!(
            segments[2].document.chunks.as_ref().expect("chunks")[0]
                .metadata
                .image_indices,
            Vec::<u32>::new()
        );
    }

    #[test]
    fn should_remap_chunk_image_indices_when_an_image_has_no_page_attribution() {
        let mut source = enriched_doc();
        // Whole-document images: [page-less, page 2, page 4]. The page-less image is kept
        // in every segment, so it still occupies split-local index 0 in segment 1..=2 and
        // the page-2 image lands at split-local index 1.
        source.images = Some(vec![image(7, None), image(0, Some(2)), image(1, Some(4))]);
        source.chunks = Some(vec![chunk("page 1", Some((1, 2)), vec![1], vec![1, 2])]);

        let split = segment(&source, 1..=2, true);
        let images = split.document.images.as_ref().expect("images");
        assert_eq!(
            images.iter().map(|i| i.image_index).collect::<Vec<_>>(),
            vec![7u32, 0],
            "the page-less image is kept alongside the page-2 image"
        );

        let chunks = split.document.chunks.as_ref().expect("chunks");
        assert_eq!(
            chunks[0].metadata.image_indices,
            vec![1u32],
            "the page-2 image sits at split-local index 1 once the page-less image is kept"
        );
        assert_eq!(
            images[chunks[0].metadata.image_indices[0] as usize].image_index, 0,
            "the remapped index must resolve back to the same image"
        );
    }

    #[test]
    fn should_dedupe_and_tag_processing_warnings_on_every_segment() {
        let source = enriched_doc();
        let segments = three_segments(&source);

        for (index, split) in segments.iter().enumerate() {
            let warnings = &split.document.processing_warnings;
            assert_eq!(warnings.len(), 2, "segment {index} must carry the deduped warnings");
            assert_eq!(warnings[0].source.as_ref(), "split:chunking");
            assert_eq!(warnings[0].message.as_ref(), "tokenizer fallback");
            assert_eq!(warnings[1].source.as_ref(), "split:language_detection");
            assert_eq!(warnings[1].message.as_ref(), "low confidence");
        }
    }

    #[test]
    fn should_preserve_every_enrichment_field_when_document_splits_into_one_segment() {
        let source = enriched_doc();
        let split = segment(&source, 1..=6, true);
        let out = &split.document;

        assert_eq!(split.page_range, 1..=6);
        assert_eq!(
            out.counts,
            DocumentCounts {
                pages: 6,
                tables: 2,
                images: 2
            }
        );
        assert_eq!(out.tables.len(), 2);
        assert_eq!(out.images.as_ref().expect("images").len(), 2);
        assert_eq!(out.annotations.as_ref().expect("annotations").len(), 2);
        assert_eq!(out.formulas.len(), 2);
        assert_eq!(out.ocr_elements.as_ref().expect("ocr elements").len(), 2);
        assert_eq!(out.page_classifications.as_ref().expect("classifications").len(), 2);
        assert_eq!(
            uri_urls(out),
            vec!["https://one.example", "https://six.example", "https://pageless.example"]
        );
        assert_eq!(form_field_names(out), vec!["f3", "fnone"]);
        assert_eq!(element_texts(out), vec!["e1", "e2", "e3"]);

        let chunks = out.chunks.as_ref().expect("chunks");
        assert_eq!(chunk_contents(out), vec!["page 1", "page 3", "page 5", "text"]);
        assert_eq!(
            chunks.iter().map(|c| c.metadata.chunk_index).collect::<Vec<_>>(),
            vec![0usize, 1, 2, 3]
        );
        assert_eq!(
            chunks.iter().map(|c| c.metadata.total_chunks).collect::<Vec<_>>(),
            vec![4usize; 4]
        );

        assert_eq!(out.detected_languages, Some(vec!["en".to_string(), "de".to_string()]));
        assert_eq!(out.quality_score, Some(0.75));
        assert_eq!(out.summary.as_ref().expect("summary").text, "a summary");
        assert_eq!(out.translation.as_ref().expect("translation").target_lang, "de");
        assert_eq!(out.entities.as_ref().expect("entities").len(), 1);
        assert_eq!(
            out.redaction_report.as_ref().expect("redaction report").total_redacted,
            1
        );
        assert_eq!(out.llm_usage.as_ref().expect("llm usage").len(), 1);
        assert_eq!(out.revisions.as_ref().expect("revisions").len(), 1);
        assert_eq!(out.structured_output, Some(serde_json::json!({ "invoice_total": 42 })));
        assert_eq!(out.children.as_ref().expect("children").len(), 1);
        assert_eq!(out.processing_warnings.len(), 2);
        assert_eq!(out.ocr_page_failures.as_ref().expect("ocr page failures").len(), 2);
        assert_eq!(out.extracted_keywords.as_ref().expect("keywords").len(), 1);
    }

    #[test]
    fn should_yield_empty_page_attributed_collections_when_a_segment_has_no_enrichment() {
        let source = enriched_doc();
        // Page 5 carries no table, image, annotation, formula, OCR element,
        // classification, page-bound URI, page-bound form field or page-bound element.
        let split = segment(&source, 5..=5, false);
        let out = &split.document;

        assert_eq!(out.content, "page 5 text");
        assert_eq!(
            out.counts,
            DocumentCounts {
                pages: 1,
                tables: 0,
                images: 0
            }
        );
        assert_eq!(out.tables.len(), 0);
        assert_eq!(out.images.as_ref().expect("images").len(), 0);
        assert_eq!(out.annotations.as_ref().expect("annotations").len(), 0);
        assert_eq!(out.formulas.len(), 0);
        assert_eq!(out.ocr_elements.as_ref().expect("ocr elements").len(), 0);
        assert_eq!(out.page_classifications.as_ref().expect("classifications").len(), 0);

        // Page-less enrichment still rides along.
        assert_eq!(uri_urls(out), vec!["https://pageless.example"]);
        assert_eq!(form_field_names(out), vec!["fnone"]);
        assert_eq!(element_texts(out), vec!["e3"]);

        // The 5..=6 chunk overlaps this range; its page spans are trimmed to page 5.
        assert_eq!(chunk_contents(out), vec!["page 5", "text"]);
        let chunks = out.chunks.as_ref().expect("chunks");
        assert_eq!(chunks[0].metadata.page_spans, vec![PageSpan { page: 5, bbox: None }]);
        assert_eq!(chunks[0].metadata.chunk_index, 0);
        assert_eq!(chunks[0].metadata.total_chunks, 2);

        // Whole-document enrichment is still present; first-segment-only lists are not.
        assert_eq!(out.detected_languages, Some(vec!["en".to_string(), "de".to_string()]));
        assert_eq!(out.quality_score, Some(0.75));
        assert_eq!(out.summary.as_ref().expect("summary").text, "a summary");
        assert_eq!(out.processing_warnings.len(), 2);
        assert!(!out.metadata.additional.contains_key("ocr_page_failures"));
        assert_eq!(
            out.ocr_page_failures,
            Some(vec![OcrPageFailure {
                page: 5,
                error: "recognition failed".to_string(),
                recovered: false,
            }])
        );
        let without_failures = segment(&source, 3..=4, false);
        assert_eq!(without_failures.document.ocr_page_failures, None);
        assert_eq!(out.entities, None);
        assert!(out.llm_usage.is_none());
    }
}

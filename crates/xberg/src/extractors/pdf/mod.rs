//! PDF document extractor.
//!
//! Provides extraction of text, metadata, tables, and images from PDF documents
//! using xberg_native_pdf (pure Rust). Supports both native text extraction and OCR fallback.

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
mod automatic_fallback;
#[cfg(all(test, any(feature = "ocr", feature = "ocr-pipeline")))]
mod automatic_fallback_tests;
mod extraction;
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
mod ink_probe;
#[cfg(feature = "layout-detection")]
mod layout_hints;
#[cfg(all(feature = "pdf", feature = "layout-detection"))]
mod layout_runner;
#[cfg(all(test, any(feature = "ocr", feature = "ocr-pipeline")))]
mod loses_whole_read_tests;
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
mod mixed_tables;
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
mod native_auto_route;
#[cfg(feature = "pdf")]
mod native_finalize;
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
mod native_routing;
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
mod picture_layer;
#[cfg(all(
    test,
    feature = "pdf",
    feature = "layout-detection",
    feature = "tokio-runtime",
    any(feature = "ocr", feature = "ocr-pipeline")
))]
mod reopen_password_layout_tests;
#[cfg(all(test, feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
mod reopen_password_tests;
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
mod unreadable_script;
#[cfg(all(test, any(feature = "ocr", feature = "ocr-pipeline")))]
mod whole_document_hints_tests;
#[cfg(all(test, feature = "pdf", feature = "layout-detection", feature = "tokio-runtime"))]
pub(crate) use layout_runner::inherit_test_selected_page_detections;
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
pub(crate) use native_auto_route::layer_holds_no_text;
pub(crate) mod ocr;
#[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
mod outline_ocr;
mod pages;
#[cfg(all(feature = "pdf", feature = "pdf-pdfium", not(target_arch = "wasm32")))]
mod pdfium_engine;
#[cfg(all(feature = "pdf", feature = "pdf-pdfium", not(target_arch = "wasm32")))]
pub(crate) use pdfium_engine::probe_binding as probe_pdfium_binding;
#[cfg(feature = "layout-detection")]
pub(crate) mod reading_order;
#[cfg(all(feature = "liter-llm", feature = "layout-detection"))]
mod region_vlm;
#[cfg(feature = "pdf")]
pub(crate) mod rotation;
mod unmapped_glyphs;

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::plugins::extractor::BuiltinExtractor;
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
use crate::types::{ExtractionMethod, Metadata};
use async_trait::async_trait;
#[cfg(feature = "tokio-runtime")]
use std::path::Path;

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
use automatic_fallback::{automatic_page_acceptance_supported, with_native_page_acceptance};
use extraction::extract_all_from_native_document;
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
use mixed_tables::merge_mixed_ocr_tables;
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn is_khmer_digit(character: char) -> bool {
    ('\u{17e0}'..='\u{17e9}').contains(&character)
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn extraction_method_after_mixed_ocr(replacements: &ahash::AHashMap<u32, String>) -> ExtractionMethod {
    if replacements.is_empty() {
        ExtractionMethod::Native
    } else {
        ExtractionMethod::Mixed
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn boundaries_for_ocr_output(
    extraction_method: ExtractionMethod,
    text: &str,
    native_boundaries: Option<&[crate::types::PageBoundary]>,
    replacements: Option<&ahash::AHashMap<u32, String>>,
    ocr_page_texts: Option<&[String]>,
    config: &ExtractionConfig,
) -> Option<Vec<crate::types::PageBoundary>> {
    match extraction_method {
        ExtractionMethod::Native | ExtractionMethod::Mixed => native_boundaries.map(|boundaries| {
            replacements.map_or_else(
                || boundaries.to_vec(),
                |accepted| ocr::boundaries_after_replacements(boundaries, accepted),
            )
        }),
        ExtractionMethod::Ocr => {
            let page_texts = ocr_page_texts?;
            ocr_page_body_spans(text, page_texts, config).or_else(|| ordered_ocr_page_spans(text, page_texts))
        }
    }
}

/// Document-level OCR plugins can supply a transcript with their own page separators.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn ordered_ocr_page_spans(text: &str, page_texts: &[String]) -> Option<Vec<crate::types::PageBoundary>> {
    let mut boundaries = Vec::with_capacity(page_texts.len());
    let mut offset = 0;
    for (index, page_text) in page_texts.iter().enumerate() {
        let byte_start = offset + text.get(offset..)?.find(page_text)?;
        let byte_end = byte_start + page_text.len();
        boundaries.push(crate::types::PageBoundary {
            byte_start,
            byte_end,
            page_number: (index + 1) as u32,
        });
        offset = byte_end;
    }
    if offset == 0 {
        return None;
    }

    // The forward scan gives the earliest placement of every body. If any body can
    // land later in the reverse scan, the transcript does not identify its page span.
    let mut end = text.len();
    for (page_text, boundary) in page_texts.iter().zip(&boundaries).rev() {
        if page_text.is_empty() {
            continue;
        }
        let latest_start = text.get(..end)?.rfind(page_text.as_str())?;
        if latest_start != boundary.byte_start {
            return None;
        }
        end = latest_start;
    }
    Some(boundaries)
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn ocr_page_marker_format(config: &ExtractionConfig) -> Option<&str> {
    config
        .pages
        .as_ref()
        .filter(|pages| pages.insert_page_markers)
        .map(|pages| pages.marker_format.as_str())
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn ocr_page_prefix(
    marker_format: Option<&str>,
    page_index: usize,
    page_index_offset: usize,
) -> std::borrow::Cow<'static, str> {
    match marker_format {
        Some(format) => format
            .replace("{page_num}", &(page_index_offset + page_index + 1).to_string())
            .into(),
        None if page_index > 0 => "\n\n".into(),
        None => "".into(),
    }
}

/// Walk the same prefixes and bodies as the page join, including empty bodies.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn ocr_page_body_spans(
    text: &str,
    page_texts: &[String],
    config: &ExtractionConfig,
) -> Option<Vec<crate::types::PageBoundary>> {
    let marker_format = ocr_page_marker_format(config);
    let mut remaining = text;
    let mut boundaries = Vec::with_capacity(page_texts.len());
    for (index, page_text) in page_texts.iter().enumerate() {
        let prefix = ocr_page_prefix(marker_format, index, 0);
        remaining = remaining.strip_prefix(prefix.as_ref())?;
        let byte_start = text.len() - remaining.len();
        remaining = remaining.strip_prefix(page_text.as_str())?;
        boundaries.push(crate::types::PageBoundary {
            byte_start,
            byte_end: text.len() - remaining.len(),
            page_number: (index + 1) as u32,
        });
    }
    remaining.is_empty().then_some(boundaries)
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn accepted_mixed_ocr_elements(
    structured_pages: &ahash::AHashMap<u32, InternalDocument>,
) -> Vec<crate::types::OcrElement> {
    let mut page_numbers = structured_pages.keys().copied().collect::<Vec<_>>();
    page_numbers.sort_unstable();
    page_numbers
        .into_iter()
        .filter_map(|page_number| structured_pages.get(&page_number))
        .filter_map(|page| {
            page.prebuilt_ocr_elements
                .clone()
                .or_else(|| crate::extraction::derive::build_ocr_elements(page))
        })
        .flatten()
        .collect()
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn accepted_mixed_ocr_tables(structured_pages: &ahash::AHashMap<u32, InternalDocument>) -> Vec<crate::types::Table> {
    let mut page_numbers = structured_pages.keys().copied().collect::<Vec<_>>();
    page_numbers.sort_unstable();
    page_numbers
        .into_iter()
        .filter_map(|page_number| structured_pages.get(&page_number))
        .flat_map(|page| page.tables.iter())
        .cloned()
        .collect()
}

/// One coordinate frame per OCR page that has both a captured frame (GH#1645) and public
/// elements -- a page whose elements were all filtered out (margins, quality gate) has
/// nothing for a consumer to join the frame to, so it is omitted rather than emitted with an
/// empty element set. Sorted by page number for a deterministic, reader-facing array; the
/// backing `structured_pages` is an `AHashMap`, whose iteration order is unspecified.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(crate) fn accepted_mixed_ocr_coordinate_frames(
    structured_pages: &ahash::AHashMap<u32, InternalDocument>,
) -> Vec<crate::types::OcrPageCoordinateFrame> {
    let mut page_numbers = structured_pages.keys().copied().collect::<Vec<_>>();
    page_numbers.sort_unstable();
    page_numbers
        .into_iter()
        .filter_map(|page_number| structured_pages.get(&page_number))
        .filter(|page| {
            page.prebuilt_ocr_elements.as_ref().map_or_else(
                || {
                    page.elements
                        .iter()
                        .any(|element| matches!(element.kind, ElementKind::OcrText { .. }))
                },
                |elements| !elements.is_empty(),
            )
        })
        .filter_map(|page| page.ocr_coordinate_frame)
        .collect()
}

/// Reject a document whose page count exceeds `security_limits.max_pages` before any
/// per-page work (layout detection, OCR, rendering) begins (#1451).
///
/// Counts pages with `xberg_native_pdf` first and falls back to `lopdf` when that cannot
/// open the document at all.
///
/// The fallback exists because the `xberg_native_pdf` open is the sole gate on this cap, and
/// some documents only `lopdf` can open — so without it, a document `xberg_native_pdf` rejects skips the cap
/// entirely and is then handed to an extraction path that may still recover it. That
/// is the shape a hostile input would take against a security limit.
///
/// Measured, so the comment does not outlive the fact: over the 488 PDFs in
/// `test_documents/`, exactly one defeats the `xberg_native_pdf` count — `corrupt_truncated.pdf`,
/// which `lopdf` also cannot read and which fails extraction anyway. An encrypted document
/// whose page tree sits in encrypted object streams is counted only after authenticating, so
/// the count authenticates with the configured passwords like every other reopen.
///
/// A document neither parser can count is rejected when `max_pages` is set: letting it through
/// would skip the limit for exactly the documents an attacker can shape to defeat the count.
/// `max_pages` is opt-in (`SecurityLimits` defaults it to `None`, the fast path below).
#[cfg(feature = "pdf")]
fn enforce_page_limit(content: &PdfSource<'_>, config: &ExtractionConfig) -> Result<()> {
    enforce_page_limit_with(content, config, || native_page_count(content, config))
}

/// [`enforce_page_limit`] with the `xberg_native_pdf` count supplied by a caller that has
/// already taken it, so the document is not opened a second time to count it again.
#[cfg(feature = "pdf")]
fn enforce_page_limit_with(
    content: &[u8],
    config: &ExtractionConfig,
    native_count: impl FnOnce() -> Option<usize>,
) -> Result<()> {
    let max_pages = config.security_limits.as_ref().and_then(|limits| limits.max_pages);
    let Some(max_pages) = max_pages else {
        return Ok(());
    };

    let Some(page_count) = native_count().or_else(|| lopdf_page_count(content)) else {
        return Err(crate::XbergError::validation(format!(
            "cannot count the pages of this PDF to enforce max_pages ({max_pages}); \
             if it is encrypted, set pdf_options.passwords"
        )));
    };

    Ok(crate::extractors::security::enforce_page_count(
        page_count,
        Some(max_pages),
    )?)
}

/// Whether a failed OCR fallback has left nothing at all to return.
///
/// The automatic fallback exists to replace native text that scored below the OCR trigger, so on
/// failure, returning that native text with a warning is right whenever there is some. When there
/// is none, "success with empty content" is indistinguishable from a legitimately empty PDF: the
/// caller cannot tell that OCR was required and produced nothing, because `quality_score` is
/// documented as not a completeness signal and `ProcessingWarning` is free text.
///
/// `run_ocr_pipeline_for_page` already builds a typed error for exactly this case, and its comment
/// states the intent — "Degrading a per-page failure to a warning must not turn a wholesale OCR
/// failure into a silently empty document". Apply the same rule when the operator's VLM allowance
/// prevents a forced OCR run from recovering with a later stage.
///
/// Whitespace-only counts as nothing: a document yielding `"\n\n  "` is as total a loss as `""`.
/// So does text of only lost-glyph markers: it is the same predicate that sends the page to OCR. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn failed_ocr_fallback_is_total_loss(native_text: &str) -> bool {
    native_text_holds_no_content(native_text)
}

#[cfg(feature = "ocr-pipeline")]
use crate::plugins::registry::automatic_ocr_backend_is_registered;

/// Whether the colour and font of each text run are read. The annotations live on the document
/// structure, so nothing is read without it and a flat extraction stays as it is.
#[cfg(feature = "pdf")]
fn extracts_text_style(config: &ExtractionConfig) -> bool {
    config.include_document_structure
}

/// Whether `pdf_options.keep_white_text` keeps white text that sits on no painted content.
#[cfg(feature = "pdf")]
fn keeps_white_text(config: &ExtractionConfig) -> bool {
    config
        .pdf_options
        .as_ref()
        .is_some_and(|options| options.keep_white_text)
}

/// Page count via `xberg_native_pdf`. `None` when it cannot open or count the document,
/// in which case the caller falls back to [`lopdf_page_count`].
#[cfg(feature = "pdf")]
fn native_page_count(content: &PdfSource<'_>, config: &ExtractionConfig) -> Option<usize> {
    crate::pdf::native::NativeDocument::open_owned_bytes_with_passwords_counting(
        content.to_shared(),
        configured_passwords(config),
        crate::pdf::native::limits::config_native_limits(config),
    )
    .0
}

/// The passwords `pdf_options.passwords` configures, in order.
#[cfg(feature = "pdf")]
pub(crate) fn configured_passwords(config: &ExtractionConfig) -> &[String] {
    config
        .pdf_options
        .as_ref()
        .and_then(|options| options.passwords.as_deref())
        .unwrap_or_default()
}

/// A native document opened once for a `max_pages` extraction so the page-limit gate and the
/// main native extraction share one parse instead of parsing the same bytes twice.
#[cfg(feature = "pdf")]
struct PreopenedNativeDocument {
    result: Result<crate::pdf::native::NativeDocument>,
}

/// Open the document for a `max_pages` extraction, count it with the configured passwords and
/// enforce the page limit, returning the opened document for the main extraction to consume.
#[cfg(feature = "pdf")]
fn open_native_document_with_page_limit(
    content: bytes::Bytes,
    config: &ExtractionConfig,
) -> Result<PreopenedNativeDocument> {
    let source = PdfSource::Shared(content.clone());
    let (native_count, result) = crate::pdf::native::NativeDocument::open_owned_bytes_with_passwords_counting(
        content,
        configured_passwords(config),
        crate::pdf::native::limits::config_native_limits(config),
    );
    enforce_page_limit_with(&source, config, || native_count)?;
    Ok(PreopenedNativeDocument { result })
}

/// Page count via `lopdf`, for documents `xberg_native_pdf` could not open or count.
#[cfg(feature = "pdf")]
fn lopdf_page_count(content: &[u8]) -> Option<usize> {
    let document = lopdf::Document::load_mem(content).ok()?;
    // lopdf reads the page tree of an encrypted object-stream document as empty, and a count of
    // zero would pass every `max_pages`. ~keep
    Some(document.get_pages().len()).filter(|&count| count > 0)
}

#[cfg(feature = "pdf")]
struct OutlineAndRevisionData {
    outline_entries: Vec<crate::pdf::bookmarks::PdfOutlineEntry>,
    bookmark_uris: Vec<crate::types::ExtractedUri>,
    revisions: Option<Vec<crate::types::DocumentRevision>>,
}

/// The outline and incremental-update history, read from the document extraction already
/// opened instead of a second, whole-file lopdf parse.
///
/// It runs on every document rather than behind a raw-byte scan for `/Outlines` or `/Prev`:
/// both reads stop at the catalog and the trailer chain, while the scan read every byte of a
/// mapped file and so kept all of it resident. ~keep
#[cfg(feature = "pdf")]
fn extract_outline_and_revision_data(
    document: &xberg_native_pdf::PdfDocument,
    page_limit: Option<usize>,
) -> OutlineAndRevisionData {
    let graph = crate::pdf::object_graph::NativeObjectGraph::new(document);
    let outline_entries = crate::pdf::bookmarks::extract_outline_entries(&graph, page_limit);
    let bookmark_uris = crate::pdf::bookmarks::extract_bookmarks_from_entries(&outline_entries);
    let revisions = crate::pdf::xref_revisions::extract_pdf_xref_revisions(document.source_bytes(), &graph);
    OutlineAndRevisionData {
        outline_entries,
        bookmark_uris,
        revisions,
    }
}

/// A cancelled extraction fails inside the native engine and the stages above it with their own
/// errors, or those stages fall back and succeed without the content they could not read. Either
/// way, report the cancellation.
#[cfg(feature = "pdf")]
fn report_cancellation<T>(result: Result<T>, config: &ExtractionConfig) -> Result<T> {
    ensure_pdf_not_cancelled(config)?;
    result
}

#[cfg(feature = "pdf")]
fn pdf_page_limit(config: &ExtractionConfig) -> Option<usize> {
    config
        .runtime
        .cancel_token
        .as_ref()
        .and_then(|token| token.pdf_page_limit)
}

/// The passwords and page limit every reopen of the source bytes applies.
#[cfg(all(
    feature = "pdf",
    any(feature = "ocr", feature = "ocr-pipeline", feature = "layout-detection")
))]
fn pdf_reopen(config: &ExtractionConfig) -> crate::pdf::native::PdfReopen {
    crate::pdf::native::PdfReopen {
        passwords: config
            .pdf_options
            .as_ref()
            .and_then(|options| options.passwords.clone())
            .unwrap_or_default(),
        page_limit: pdf_page_limit(config),
        limits: crate::pdf::native::limits::config_native_limits(config),
    }
}

#[cfg(feature = "pdf")]
#[derive(Clone, Copy)]
struct TruncatedPages {
    limit: usize,
    total: usize,
}

#[cfg(feature = "pdf")]
fn limit_native_pages(doc: &mut xberg_native_pdf::PdfDocument, limit: Option<usize>) -> Result<Option<TruncatedPages>> {
    match limit {
        Some(limit) => doc
            .limit_pages(limit)
            .map(|total| total.map(|total| TruncatedPages { limit, total }))
            .map_err(|e| crate::XbergError::parsing(format!("Failed to get PDF page count: {e}"))),
        None => Ok(None),
    }
}

#[cfg(feature = "pdf")]
fn prefix_warning(limit: usize, total: usize) -> crate::types::ProcessingWarning {
    let first_skipped = limit + 1;
    let skipped = if first_skipped == total {
        format!("skipped page {total}")
    } else {
        format!("skipped pages {first_skipped} through {total}")
    };
    crate::types::ProcessingWarning {
        source: "pdf_page_limit".into(),
        message: format!("Limited extraction to pages 1 through {limit} of {total} PDF pages and {skipped}").into(),
    }
}

#[cfg(feature = "pdf")]
struct NativeBlockingOutput {
    source: bytes::Bytes,
    truncated_pages: Option<TruncatedPages>,
    #[cfg(feature = "tokio-runtime")]
    may_have_embedded_files: bool,
    extraction: extraction::PdfExtractionPhaseResult,
    #[cfg(all(
        feature = "pdf",
        feature = "ocr",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    image_gap: crate::extraction::image_ocr::pdf_gap::Published,
    bookmark_uris: Vec<crate::types::ExtractedUri>,
    pdf_revisions: Option<Vec<crate::types::DocumentRevision>>,
    diagrams: Vec<crate::types::diagram::DiagramGraph>,
    #[cfg(feature = "layout-detection")]
    layout_images: Option<Vec<std::sync::Arc<image::RgbImage>>>,
    #[cfg(feature = "layout-detection")]
    layout_hints: Option<Vec<Vec<crate::pdf::structure::types::LayoutHint>>>,
    #[cfg(feature = "layout-detection")]
    layout_acceleration_override: Option<crate::core::config::acceleration::AccelerationConfig>,
}

/// Whether the extraction time limit stopped the native text loop before its last page.
///
/// The pages it did read are the result. The pages after it are unread, not pages without a text
/// layer, so no OCR route may take them for scans: with the stop in force it would read none of
/// them and fail the call, losing the pages already read.
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
fn native_text_stopped_by_time_limit(config: &ExtractionConfig) -> bool {
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    {
        config
            .runtime
            .cancel_token
            .as_ref()
            .is_some_and(crate::cancellation::CancellationToken::cut_short_by_time_limit)
    }
    #[cfg(not(all(feature = "tokio-runtime", not(target_arch = "wasm32"))))]
    {
        let _ = config;
        false
    }
}

#[cfg(feature = "pdf")]
fn ensure_pdf_not_cancelled(config: &ExtractionConfig) -> Result<()> {
    crate::cancellation::check_cancelled(config.runtime.cancel_token.as_ref())
}

#[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
async fn spawn_pdf_blocking<F, T>(work: F) -> Result<T>
where
    F: FnOnce() -> Result<T> + Send + 'static,
    T: Send + 'static,
{
    #[cfg(all(test, feature = "ocr-pipeline"))]
    let work = crate::plugins::registry::carry_test_ocr_backend(work);
    tokio::task::spawn_blocking(crate::core::extractor::cacheability::blocking(work))
        .await
        .map_err(|error| crate::XbergError::Other(format!("native PDF extraction task failed: {error}")))?
}

#[cfg(all(feature = "pdf", any(not(feature = "tokio-runtime"), target_arch = "wasm32")))]
async fn spawn_pdf_blocking<F, T>(work: F) -> Result<T>
where
    F: FnOnce() -> Result<T>,
{
    work()
}

#[cfg(feature = "pdf")]
#[cfg_attr(not(any(feature = "ocr", feature = "ocr-pipeline")), allow(dead_code))]
pub(crate) fn check_pdf_blocking_stop(token: Option<&crate::cancellation::CancellationToken>) -> Result<()> {
    let Some(token) = token else {
        return Ok(());
    };
    if token.is_cancelled() {
        return Err(crate::XbergError::Cancelled);
    }
    if token.time_limit_reached() {
        return Err(crate::XbergError::Timeout {
            elapsed_ms: 0,
            limit_ms: 0,
        });
    }
    Ok(())
}

#[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[cfg_attr(not(any(feature = "ocr", feature = "ocr-pipeline")), allow(dead_code))]
const BLOCKING_STOP_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);

#[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[cfg_attr(not(any(feature = "ocr", feature = "ocr-pipeline")), allow(dead_code))]
enum BlockingThreadOutcome<T> {
    Completed(Result<T>),
    Panicked(Box<dyn std::any::Any + Send + 'static>),
}

#[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
fn blocking_panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "unknown panic payload".to_string()
    }
}

/// Run blocking PDF work off the async task and stop waiting when `token` cancels or the time
/// limit ends, instead of holding the timer task until the blocking call returns.
///
/// Render, OCR rasterization and render-admission hooks may not yield, and a page render that
/// never returns would otherwise keep `extraction_timeout_secs` from firing. The work runs on its
/// own named thread rather than Tokio's blocking pool: an uncooperative hook or renderer cannot
/// be cancelled in Rust, and a detached thread must not hold up runtime teardown after the caller
/// has already returned. The thread detaches; its result is dropped if the caller stopped waiting.
#[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[cfg_attr(not(any(feature = "ocr", feature = "ocr-pipeline")), allow(dead_code))]
pub(crate) async fn spawn_pdf_blocking_until_stopped<F, T>(
    token: Option<&crate::cancellation::CancellationToken>,
    work: F,
) -> Result<T>
where
    F: FnOnce() -> Result<T> + Send + 'static,
    T: Send + 'static,
{
    check_pdf_blocking_stop(token)?;
    let token = token.cloned();
    let wrapped = crate::core::extractor::cacheability::blocking(work);
    #[cfg(all(test, feature = "ocr-pipeline"))]
    let wrapped = crate::plugins::registry::carry_test_ocr_backend(wrapped);
    let worker_token = token.clone();
    let (sender, mut receiver) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("xberg-pdf-blocking".to_string())
        .spawn(move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                check_pdf_blocking_stop(worker_token.as_ref())?;
                wrapped()
            }));
            let outcome = match outcome {
                Ok(result) => BlockingThreadOutcome::Completed(result),
                Err(payload) => BlockingThreadOutcome::Panicked(payload),
            };
            let _ = sender.send(outcome);
        })
        .map_err(|error| crate::XbergError::Other(format!("failed to spawn native PDF blocking task: {error}")))?;

    loop {
        check_pdf_blocking_stop(token.as_ref())?;
        let received = if token.is_some() {
            match tokio::time::timeout(BLOCKING_STOP_POLL_INTERVAL, &mut receiver).await {
                Ok(received) => received,
                Err(_) => continue,
            }
        } else {
            receiver.await
        };
        return match received {
            Ok(BlockingThreadOutcome::Completed(result)) => result,
            Ok(BlockingThreadOutcome::Panicked(payload)) => Err(crate::XbergError::Other(format!(
                "native PDF extraction task failed: task panicked with message {:?}",
                blocking_panic_message(payload.as_ref())
            ))),
            Err(_) => Err(crate::XbergError::Other(
                "native PDF blocking task ended without a result".to_string(),
            )),
        };
    }
}

#[cfg(all(feature = "pdf", any(not(feature = "tokio-runtime"), target_arch = "wasm32")))]
#[cfg_attr(not(any(feature = "ocr", feature = "ocr-pipeline")), allow(dead_code))]
pub(crate) async fn spawn_pdf_blocking_until_stopped<F, T>(
    token: Option<&crate::cancellation::CancellationToken>,
    work: F,
) -> Result<T>
where
    F: FnOnce() -> Result<T>,
{
    check_pdf_blocking_stop(token)?;
    work()
}

/// The PDF bytes an extraction reads: borrowed from an in-memory caller, or a shared buffer
/// the native engine takes over without a copy.
enum PdfSource<'a> {
    Borrowed(&'a [u8]),
    /// A heap buffer, or a file mapping from [`crate::core::io::open_file_bytes`].
    Shared(bytes::Bytes),
    /// A borrowed caller buffer together with the one shared copy every reader of it takes,
    /// so the page count, the layout pass and the native engine do not each copy the slice.
    /// It still derefs to the caller's slice, which later stages keep reading.
    #[cfg_attr(not(feature = "pdf"), allow(dead_code))]
    Copied(&'a [u8], bytes::Bytes),
}

impl std::ops::Deref for PdfSource<'_> {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            Self::Borrowed(bytes) | Self::Copied(bytes, _) => bytes,
            Self::Shared(bytes) => bytes,
        }
    }
}

#[cfg(feature = "pdf")]
impl<'a> PdfSource<'a> {
    /// A shared handle on the bytes, copying only a source that has no shared buffer yet.
    fn to_shared(&self) -> bytes::Bytes {
        match self {
            Self::Borrowed(bytes) => crate::core::io::owned_or_copy(None, bytes),
            Self::Shared(bytes) | Self::Copied(_, bytes) => bytes.clone(),
        }
    }

    /// Take the shared copy of a borrowed source now, so every later reader shares it.
    fn into_copied(self) -> Self {
        match self {
            Self::Borrowed(bytes) => Self::Copied(bytes, crate::core::io::owned_or_copy(None, bytes)),
            source => source,
        }
    }
}

impl<'a> From<&'a [u8]> for PdfSource<'a> {
    fn from(bytes: &'a [u8]) -> Self {
        Self::Borrowed(bytes)
    }
}

/// Load a PDF from disk without copying a large file onto the heap.
///
/// Files over the `open_file_bytes` threshold are mapped and the mapping becomes the native
/// document's source, so object and stream reads page in only what they touch. The file must
/// not be modified or truncated while the extraction runs (the `open_file_bytes` contract); the
/// extractor copies any result buffer that slices the mapping before returning.
#[cfg(feature = "tokio-runtime")]
async fn load_pdf_source(path: &Path) -> Result<bytes::Bytes> {
    let open = |path: &Path| -> Result<bytes::Bytes> {
        let file = crate::core::io::open_file_bytes(path)?;
        #[cfg(all(test, feature = "pdf"))]
        source_mapping_tests::record_loaded(&file);
        Ok(file.into_bytes())
    };
    #[cfg(not(target_arch = "wasm32"))]
    {
        let path = path.to_path_buf();
        tokio::task::spawn_blocking(move || open(&path))
            .await
            .map_err(|error| crate::XbergError::Other(format!("PDF file read task failed: {error}")))?
    }
    #[cfg(target_arch = "wasm32")]
    open(path)
}

/// Copy every result buffer that is a slice of the file mapping onto the heap.
///
/// A returned document outlives the extraction and may be cached, while a mapped file can be
/// truncated by another process at any time and a read of the vanished pages then raises
/// SIGBUS. The engine copies image payloads already; this makes that a checked invariant
/// instead of an assumption, so a future zero-copy slice cannot keep the mapping alive.
#[cfg(feature = "tokio-runtime")]
fn detach_from_source(document: &mut InternalDocument, source: &std::ops::Range<usize>) {
    fn detach_images(images: &mut [crate::types::ExtractedImage], source: &std::ops::Range<usize>) {
        for image in images {
            let start = image.data.as_ptr() as usize;
            if !image.data.is_empty() && source.contains(&start) {
                image.data = bytes::Bytes::copy_from_slice(&image.data);
            }
            if let Some(nested) = image.ocr_result.as_mut() {
                detach_document(nested, source);
            }
        }
    }
    fn detach_document(document: &mut crate::types::ExtractedDocument, source: &std::ops::Range<usize>) {
        if let Some(images) = document.images.as_mut() {
            detach_images(images, source);
        }
        for child in document.children.iter_mut().flatten() {
            detach_document(&mut child.result, source);
        }
    }
    detach_images(&mut document.images, source);
    for child in document.children.iter_mut().flatten() {
        detach_document(&mut child.result, source);
    }
}

#[cfg(all(feature = "pdf", feature = "tokio-runtime"))]
fn may_have_embedded_files(document: &xberg_native_pdf::PdfDocument) -> bool {
    if document.is_encrypted() || !document.has_unrecovered_catalog() {
        return true;
    }
    let Ok(catalog) = document.catalog() else {
        return true;
    };
    let Some(catalog) = catalog.as_dict() else {
        return true;
    };
    let Some(names) = catalog.get("Names") else {
        return false;
    };
    // A name tree of only `/Dests` or `/JavaScript` holds no attachment; anything this
    // parser cannot resolve is left to the lopdf attachment pass.
    document
        .resolve_object(names)
        .ok()
        .and_then(|names| names.as_dict().map(|names| names.contains_key("EmbeddedFiles")))
        .unwrap_or(true)
}

#[cfg(feature = "pdf")]
struct NativeBlockingInput {
    content: bytes::Bytes,
    config: ExtractionConfig,
    #[cfg(feature = "layout-detection")]
    layout_images: Option<Vec<std::sync::Arc<image::RgbImage>>>,
    #[cfg(feature = "layout-detection")]
    layout_results: Option<Vec<crate::pdf::structure::types::PageLayoutResult>>,
    #[cfg(feature = "layout-detection")]
    layout_hints: Option<Vec<Vec<crate::pdf::structure::types::LayoutHint>>>,
    #[cfg(feature = "layout-detection")]
    layout_acceleration_override: Option<crate::core::config::acceleration::AccelerationConfig>,
    #[cfg(feature = "layout-detection")]
    region_text_layout: Option<crate::engine::layout_region_text::RegionTextLayout>,
    preopened_native: Option<PreopenedNativeDocument>,
}

#[cfg(feature = "pdf")]
fn extract_native_blocking(input: NativeBlockingInput) -> Result<NativeBlockingOutput> {
    let NativeBlockingInput {
        content,
        config,
        #[cfg(feature = "layout-detection")]
        layout_images,
        #[cfg(feature = "layout-detection")]
        layout_results,
        #[cfg(feature = "layout-detection")]
        layout_hints,
        #[cfg(feature = "layout-detection")]
        layout_acceleration_override,
        #[cfg(feature = "layout-detection")]
        region_text_layout,
        preopened_native,
    } = input;
    ensure_pdf_not_cancelled(&config)?;
    let passwords = config
        .pdf_options
        .as_ref()
        .and_then(|options| options.passwords.as_deref())
        .unwrap_or(&[]);
    let mut native_document = match preopened_native {
        Some(preopened) => preopened.result?,
        None => crate::pdf::native::NativeDocument::open_owned_bytes_with_passwords(
            content,
            passwords,
            crate::pdf::native::limits::config_native_limits(&config),
        )?,
    };
    let page_limit = pdf_page_limit(&config);
    let truncated_pages = limit_native_pages(&mut native_document.doc, page_limit)?;
    native_document.doc.set_keep_white_text(keeps_white_text(&config));
    native_document.doc.set_read_styles(extracts_text_style(&config));
    #[cfg(all(test, feature = "tokio-runtime"))]
    {
        source_mapping_tests::record_opened(native_document.doc.source_bytes());
        style_reading_tests::record_read(native_document.doc.source_bytes(), native_document.doc.reads_styles());
    }
    let OutlineAndRevisionData {
        outline_entries,
        bookmark_uris,
        revisions: pdf_revisions,
    } = extract_outline_and_revision_data(&native_document.doc, truncated_pages.map(|pages| pages.limit));
    #[cfg(feature = "tokio-runtime")]
    let may_have_embedded_files = may_have_embedded_files(&native_document.doc);
    ensure_pdf_not_cancelled(&config)?;
    let diagrams = if wants_dot_output(&config) {
        crate::extraction::diagram::pdf::recover(&mut native_document)
    } else {
        Vec::new()
    };
    #[cfg(all(
        feature = "pdf",
        feature = "ocr",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    let mut image_gap = crate::extraction::image_ocr::pdf_gap::Published::default();
    native_document.doc.begin_page_passes();
    let extraction = extract_all_from_native_document(
        &mut native_document,
        &config,
        &outline_entries,
        truncated_pages.is_some(),
        #[cfg(all(
            feature = "pdf",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        &mut image_gap,
        #[cfg(feature = "layout-detection")]
        extraction::NativeLayoutInput {
            hints: layout_hints.as_deref(),
            images: layout_images.as_deref(),
            results: layout_results.as_deref(),
            acceleration: layout_acceleration_override.as_ref(),
            region_text: region_text_layout.as_ref(),
        },
    );
    native_document.doc.release_page_caches();
    xberg_native_pdf::release_memory::return_freed_memory_to_os();
    let extraction = extraction?;
    ensure_pdf_not_cancelled(&config)?;

    Ok(NativeBlockingOutput {
        source: native_document.doc.source_bytes().clone(),
        truncated_pages,
        #[cfg(feature = "tokio-runtime")]
        may_have_embedded_files,
        extraction,
        #[cfg(all(
            feature = "pdf",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        image_gap,
        bookmark_uris,
        pdf_revisions,
        diagrams,
        #[cfg(feature = "layout-detection")]
        layout_images,
        #[cfg(feature = "layout-detection")]
        layout_hints,
        #[cfg(feature = "layout-detection")]
        layout_acceleration_override,
    })
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PdfDocumentOrigin {
    Native,
    Mixed,
    Ocr,
}

/// Flat paragraph document for PDF text that arrived without structure.
///
/// `text` is whichever of native or OCR text won the extraction-method decision, and
/// neither is guaranteed LF-only: `crate::pdf::text::fix_pdf_control_chars` explicitly
/// whitelists `\r` as a character to preserve, and the VLM OCR backend returns model
/// markdown verbatim from an HTTP response. Normalize before splitting (#316).
/// `boundaries` must describe `text` itself, not some earlier revision of it -- on the
/// mixed path that means the output of `ocr::boundaries_after_replacements`, since OCR
/// replacement shifts every later offset. Split at verified page edges before finding
/// paragraphs. Text between page spans remains part of the document without a page tag.
///
/// Tagging matters well beyond bookkeeping: `ExtractedDocument.pages` is derived from
/// `element.page` (`extraction::derive::build_pages`), so a flat document with no page
/// tags yields `pages: None` -- indistinguishable at the call site from "this document
/// has no pages", and a silent shape change between the native and OCR paths for the
/// same input. Every arm that falls back here previously lost per-page access entirely. ~keep
fn flat_pdf_document(
    text: &str,
    mime_type: &str,
    boundaries: Option<&[crate::types::PageBoundary]>,
) -> InternalDocument {
    let mut doc = InternalDocument::new("pdf");
    doc.mime_type = mime_type.to_string();
    let usable = boundaries.filter(|bounds| {
        bounds.windows(2).all(|pair| pair[0].byte_end <= pair[1].byte_start)
            && bounds
                .iter()
                .all(|boundary| text.get(boundary.byte_start..boundary.byte_end).is_some())
    });

    let mut offset = 0;
    for boundary in usable
        .into_iter()
        .flatten()
        .filter(|boundary| boundary.byte_start < boundary.byte_end)
    {
        append_flat_pdf_paragraphs(&mut doc, &text[offset..boundary.byte_start], None);
        append_flat_pdf_paragraphs(
            &mut doc,
            &text[boundary.byte_start..boundary.byte_end],
            Some(boundary.page_number),
        );
        offset = boundary.byte_end;
    }
    append_flat_pdf_paragraphs(&mut doc, &text[offset..], None);
    doc
}

fn append_flat_pdf_paragraphs(doc: &mut InternalDocument, text: &str, page: Option<u32>) {
    let normalized = crate::extraction::transform::normalize_line_endings(text);
    for paragraph in normalized.split("\n\n").map(str::trim).filter(|text| !text.is_empty()) {
        let mut element = InternalElement::text(ElementKind::Paragraph, paragraph, 0);
        element.page = page;
        doc.push_element(element);
    }
}

#[cfg(feature = "pdf")]
fn apply_extracted_pdf_metadata(
    metadata: &mut Metadata,
    extracted: crate::pdf::metadata::PdfExtractionMetadata,
    enabled: bool,
) {
    if !enabled {
        return;
    }

    metadata.title = extracted.title;
    metadata.subject = extracted.subject;
    metadata.authors = extracted.authors;
    metadata.keywords = extracted.keywords;
    metadata.created_at = extracted.created_at;
    metadata.modified_at = extracted.modified_at;
    metadata.created_by = extracted.created_by;
    metadata.pages = extracted.page_structure;
    metadata.format = Some(crate::types::FormatMetadata::Pdf(extracted.pdf_specific));
}

const MIN_NATIVE_TOKENS_FOR_STRUCTURE_COVERAGE: usize = 20;
const MIN_STRUCTURED_NATIVE_TOKEN_COVERAGE: f64 = 0.70;

/// Lowercased words of `text` with edge ASCII punctuation trimmed. Tokens with no
/// alphanumeric character (bullet and dash glyphs) are dropped: a structured list
/// renders them as markers, so they can never be matched against the native text.
fn normalized_pdf_tokens(text: &str) -> impl Iterator<Item = String> + '_ {
    pdf_token_keys(text).map(PdfToken::into_lowercase)
}

/// [`normalized_pdf_tokens`] as keys that borrow `text`, for counting tokens without a
/// `String` per word.
fn pdf_token_keys(text: &str) -> impl Iterator<Item = PdfToken<'_>> + '_ {
    text.split_whitespace()
        .map(|word| PdfToken::new(word.trim_matches(|character: char| character.is_ascii_punctuation())))
        .filter(|token| token.stored().chars().any(char::is_alphanumeric))
}

/// Bytes a [`PdfToken`] hash is fed at a time; any fixed size gives equal tokens equal hashes.
const PDF_TOKEN_HASH_CHUNK: usize = 32;

/// A word whose identity is its `str::to_lowercase` form, built only when lowercasing changes a
/// non-ASCII character.
enum PdfToken<'a> {
    /// A word whose lowercase form is its bytes with ASCII letters lowercased: an ASCII word,
    /// or one every character of which lowercases to itself.
    Raw(&'a str),
    /// The `str::to_lowercase` of any other word.
    Lowered(String),
}

impl<'a> PdfToken<'a> {
    fn new(word: &'a str) -> Self {
        let lowercases_to_itself = |character: char| {
            let mut lowered = character.to_lowercase();
            lowered.next() == Some(character) && lowered.next().is_none()
        };
        if word.is_ascii() || word.chars().all(lowercases_to_itself) {
            Self::Raw(word)
        } else {
            Self::Lowered(word.to_lowercase())
        }
    }

    /// The text held; ASCII case aside, the lowercase form.
    fn stored(&self) -> &str {
        match self {
            Self::Raw(word) => word,
            Self::Lowered(word) => word,
        }
    }

    fn lowercase_bytes(&self) -> impl Iterator<Item = u8> + '_ {
        self.stored().bytes().map(|byte| byte.to_ascii_lowercase())
    }

    fn into_lowercase(self) -> String {
        match self {
            Self::Raw(word) => word.to_ascii_lowercase(),
            Self::Lowered(word) => word,
        }
    }
}

impl PartialEq for PdfToken<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.stored().len() == other.stored().len() && self.lowercase_bytes().eq(other.lowercase_bytes())
    }
}

impl Eq for PdfToken<'_> {}

impl std::hash::Hash for PdfToken<'_> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        let mut chunk = [0u8; PDF_TOKEN_HASH_CHUNK];
        let mut filled = 0;
        for byte in self.lowercase_bytes() {
            chunk[filled] = byte;
            filled += 1;
            if filled == chunk.len() {
                state.write(&chunk);
                filled = 0;
            }
        }
        state.write(&chunk[..filled]);
        state.write_u8(0xff);
    }
}

/// `text` without its `$..$` and `$$..$$` math. The native text and the structured elements each
/// rebuild a formula from its glyphs and write different TeX, so its tokens never match across the
/// two; a page of formulas would otherwise read as text the structure dropped. A lone `$` opens no
/// math, so a price keeps its words.
fn without_math_spans(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut remaining = text;
    while let Some(start) = remaining.find('$') {
        kept.push_str(&remaining[..start]);
        let after = &remaining[start..];
        let delimiter = if after.starts_with("$$") { "$$" } else { "$" };
        let body = &after[delimiter.len()..];
        match body.find(delimiter) {
            Some(end) => {
                kept.push(' ');
                remaining = &body[end + delimiter.len()..];
            }
            None => {
                kept.push_str(after);
                return kept;
            }
        }
    }
    kept.push_str(remaining);
    kept
}

fn structured_native_token_coverage(document: &InternalDocument, native_text: &str) -> Option<f64> {
    let native_text = without_math_spans(native_text);
    let native_tokens = pdf_token_keys(&native_text).collect::<Vec<_>>();
    if native_tokens.len() < MIN_NATIVE_TOKENS_FOR_STRUCTURE_COVERAGE {
        return None;
    }
    let native_token_count = native_tokens.len();

    let mut represented = ahash::AHashMap::<PdfToken<'_>, usize>::new();
    for token in document
        .elements
        .iter()
        .flat_map(|element| pdf_token_keys(&element.text))
        .chain(
            document
                .tables
                .iter()
                .flat_map(|table| table.cells.iter().flatten())
                .flat_map(|cell| pdf_token_keys(cell)),
        )
    {
        *represented.entry(token).or_default() += 1;
    }

    let mut matched = 0usize;
    for token in native_tokens {
        if let Some(remaining) = represented.get_mut(&token)
            && *remaining > 0
        {
            *remaining -= 1;
            matched += 1;
        }
    }
    Some(matched as f64 / native_token_count as f64)
}

fn select_native_pdf_document(
    text: &str,
    mime_type: &str,
    pre_rendered_doc: Option<InternalDocument>,
    boundaries: Option<&[crate::types::PageBoundary]>,
) -> (InternalDocument, bool) {
    let Some(mut document) = pre_rendered_doc else {
        return (flat_pdf_document(text, mime_type, boundaries), false);
    };
    document.mime_type = mime_type.to_string();

    let coverage = structured_native_token_coverage(&document, text);
    if coverage.is_none_or(|coverage| coverage >= MIN_STRUCTURED_NATIVE_TOKEN_COVERAGE) {
        return (document, true);
    }

    tracing::warn!(
        coverage = coverage.unwrap_or_default(),
        minimum_coverage = MIN_STRUCTURED_NATIVE_TOKEN_COVERAGE,
        "PDF structure omitted substantial native text; using complete native text"
    );
    (flat_pdf_document(text, mime_type, boundaries), false)
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[allow(clippy::too_many_arguments)]
fn select_pdf_document(
    extraction_method: ExtractionMethod,
    text: &str,
    mime_type: &str,
    pre_rendered_doc: Option<InternalDocument>,
    ocr_internal_doc: Option<InternalDocument>,
    ocr_results: Option<&ahash::AHashMap<u32, String>>,
    structured_ocr_pages: Option<&ahash::AHashMap<u32, InternalDocument>>,
    boundaries: Option<&[crate::types::PageBoundary]>,
    output_format: &crate::core::config::OutputFormat,
) -> (InternalDocument, PdfDocumentOrigin, bool) {
    let (mut doc, origin, structured) = match extraction_method {
        ExtractionMethod::Native => {
            let (document, structured) = select_native_pdf_document(text, mime_type, pre_rendered_doc, boundaries);
            (document, PdfDocumentOrigin::Native, structured)
        }
        ExtractionMethod::Mixed => {
            // A native document with no text layer at all (a fully scanned PDF) makes
            // `pre_rendered_doc` `None`: `extract_document_structure_from_segments` ran
            // over zero segments and its caller (`extraction.rs`) collapses an empty
            // result to `None` rather than an empty `InternalDocument`. That used to fall
            // straight through to `flat_pdf_document`, which only ever emits `Paragraph`
            // elements from `text` -- discarding every heading/list-item the document-global
            // OCR heuristic (`ocr::heuristically_restructured_ocr_pages`) recovered into
            // `structured_ocr_pages`, because nothing here ever looked at that map. `text`
            // has already had the OCR replacements applied (see `apply_ocr_page_replacements`
            // upstream) so `flat_pdf_document` still seeds the right per-page paragraphs for
            // every page, OCR'd or not; the merge below then replaces the OCR'd pages'
            // flattened paragraphs with their structured elements, exactly like the
            // `Some(pre_rendered_doc)` branch already does for a native document.
            //
            // Gated on `output_format != Plain`: `render_plain` renders straight off
            // `doc.elements`, so merging in `structured_ocr_pages` (paragraph-segmented
            // per-page OCR documents, not the raw line-broken text `flat_pdf_document`
            // splits on) would change Plain-format bytes for a document that previously
            // never took this branch's merge path. Plain output for this `None` case
            // must stay exactly what `flat_pdf_document(text, ..)` alone produced before
            // this fix.
            let had_native_document = pre_rendered_doc.is_some();
            let mut doc = pre_rendered_doc.unwrap_or_else(|| flat_pdf_document(text, mime_type, boundaries));
            let should_merge = had_native_document || *output_format != crate::core::config::OutputFormat::Plain;
            let merged_ocr_content = if should_merge && let Some(results) = ocr_results {
                if let Some(structured_pages) = structured_ocr_pages {
                    ocr::merge_structured_ocr_pages_into_internal_document(&mut doc, results, structured_pages);
                } else {
                    ocr::merge_ocr_pages_into_internal_document(&mut doc, results);
                }
                true
            } else {
                false
            };
            (doc, PdfDocumentOrigin::Mixed, had_native_document || merged_ocr_content)
        }
        ExtractionMethod::Ocr => match ocr_internal_doc {
            Some(doc) => (doc, PdfDocumentOrigin::Ocr, true),
            None => (
                flat_pdf_document(text, mime_type, boundaries),
                PdfDocumentOrigin::Ocr,
                false,
            ),
        },
    };
    if extraction_method == ExtractionMethod::Mixed
        && let (Some(replacements), Some(pages)) = (ocr_results, structured_ocr_pages)
    {
        // Plain output can skip structural merging but still owns the accepted pages' diagnostics. ~keep
        ocr::merge_source_strip_frames(&mut doc, replacements, pages);
        ocr::merge_page_segmentation_modes(&mut doc, replacements, pages);
    }
    doc.mime_type = mime_type.to_string();
    (doc, origin, structured)
}

fn attach_unrepresented_tables(doc: &mut InternalDocument, tables: Vec<crate::types::Table>) {
    if doc.tables.is_empty() {
        for table in tables {
            doc.push_table(table);
        }
    }
}

/// Share of a table's cell tokens that must already be in the element stream
/// before the table counts as represented; also the share of a table's or a
/// paragraph's tokens a VLM region answer must carry to replace it.
const MIN_TABLE_TOKEN_REPRESENTATION: f64 = 0.90;
/// Cell-token count below which the containment check abstains: on a handful of
/// tokens an incidental overlap with unrelated prose is likely, and injecting a
/// duplicate is cheaper than dropping a real table.
const MIN_TABLE_TOKENS_FOR_CONTAINMENT: usize = 8;

/// Tokens of `texts`, as a consumable multiset.
fn token_multiset<'a>(texts: impl IntoIterator<Item = &'a str>) -> ahash::AHashMap<String, usize> {
    let mut represented = ahash::AHashMap::<String, usize>::new();
    for text in texts {
        for token in normalized_pdf_tokens(text) {
            *represented.entry(token).or_default() += 1;
        }
    }
    represented
}

/// Tokens the element stream already renders, as a consumable multiset.
fn element_token_multiset(doc: &InternalDocument) -> ahash::AHashMap<String, usize> {
    token_multiset(doc.elements.iter().map(|element| element.text.as_str()))
}

/// Whether `table`'s cell text is already carried by the element stream.
///
/// Compares on `normalized_pdf_tokens`, so whitespace, line wrapping and edge
/// punctuation do not matter — a table reconstructed from prose lines that are
/// still in the stream verbatim reads as represented. Accounting is multiset
/// based like [`structured_native_token_coverage`]: each text occurrence backs at
/// most one cell occurrence, and the occurrences are consumed only when the table
/// is judged represented, so one table cannot mask the next.
///
/// Both bailouts err toward returning `false` (inject), because a duplicated
/// table costs precision while a dropped one costs content.
fn table_is_represented(table: &crate::types::Table, represented: &mut ahash::AHashMap<String, usize>) -> bool {
    let tokens = token_multiset(table.cells.iter().flatten().map(String::as_str));
    if tokens.values().sum::<usize>() < MIN_TABLE_TOKENS_FOR_CONTAINMENT {
        return false;
    }
    take_if_represented(tokens, represented)
}

/// Takes `tokens` out of `pool` when the pool holds at least `MIN_TABLE_TOKEN_REPRESENTATION` of them, so
/// two texts cannot claim the same tokens. Without verifiable tokens, preserve the original content. ~keep
fn take_if_represented(tokens: ahash::AHashMap<String, usize>, pool: &mut ahash::AHashMap<String, usize>) -> bool {
    let total: usize = tokens.values().sum();
    if total == 0 {
        return false;
    }
    let matched: usize = tokens
        .iter()
        .map(|(token, count)| (*count).min(pool.get(token).copied().unwrap_or_default()))
        .sum();
    if (matched as f64 / total as f64) < MIN_TABLE_TOKEN_REPRESENTATION {
        return false;
    }
    for (token, count) in tokens {
        if let Some(remaining) = pool.get_mut(&token) {
            *remaining = remaining.saturating_sub(count);
        }
    }
    true
}

fn inject_unrepresented_table_elements(doc: &mut InternalDocument, allow_injection: bool) {
    if !allow_injection
        || doc
            .elements
            .iter()
            .any(|element| matches!(element.kind, ElementKind::Table { .. }))
    {
        return;
    }

    // The `Table`-element guard above only ever fires on the structured path;
    // `flat_pdf_document` builds nothing but `Paragraph`s, so on the flat path
    // every detected table was injected on top of native text that already
    // contained the words it was reconstructed from — the same content rendered
    // twice (pdfa_031). Inject only the tables whose cells are genuinely absent. ~keep
    let mut represented = element_token_multiset(doc);
    let unrepresented = (0..doc.tables.len() as u32)
        .filter(|table_index| !table_is_represented(&doc.tables[*table_index as usize], &mut represented))
        .collect::<Vec<_>>();
    for table_index in unrepresented {
        doc.push_element(InternalElement::text(ElementKind::Table { table_index }, "", 0));
    }
}

/// Surface filled AcroForm/XFA field values in rendered content (issue #64).
///
/// `doc.form_fields` already reaches the typed `ExtractedDocument.form_fields`
/// API, but nothing renders it into `content`. For the plain-text path this is
/// usually harmless: `native::text`'s `append_missing_widget_values` already
/// splices Widget `/V` values into the flat native text before it is chopped
/// into `Paragraph` elements. But the *structured* path (Markdown/HTML/Djot,
/// built from `pdf::native::hierarchy`'s span segments) never sees that
/// splice — a filled, non-flattened form renders with none of its entered
/// values.
///
/// Follows `inject_unrepresented_table_elements`'s pattern: push one
/// `ElementKind::Paragraph` per field that has a non-empty value and isn't
/// already present verbatim somewhere in the document (the containment check
/// is what keeps the plain-text path, which already has the value, from
/// getting a duplicate).
fn inject_unrepresented_form_field_elements(
    doc: &mut InternalDocument,
    form_fields: &[crate::types::PdfFormField],
    hidden_form_fields: &std::collections::HashSet<usize>,
) {
    for (index, field) in form_fields.iter().enumerate() {
        if hidden_form_fields.contains(&index) {
            continue;
        }
        let Some(value) = field.value.as_ref().filter(|v| !v.is_empty()) else {
            continue;
        };
        if doc.elements.iter().any(|element| element.text.contains(value.as_str())) {
            continue;
        }
        let display_name = if field.full_name.is_empty() {
            field.name.as_str()
        } else {
            field.full_name.as_str()
        };
        doc.push_element(InternalElement::text(
            ElementKind::Paragraph,
            format!("{display_name}: {value}"),
            0,
        ));
    }
}

/// A page the extraction time limit left unread is neither blank nor not blank, as on the native
/// path: its `is_blank` is cleared. A page whose native text still gives it content was recovered
/// and keeps the flag it was given.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn clear_blank_flag_of_unread_pages(
    page_contents: &mut Option<Vec<crate::types::PageContent>>,
    page_structure: &mut Option<crate::types::PageStructure>,
    failures: &[crate::types::OcrPageFailure],
) {
    let unread: std::collections::HashSet<u32> = failures
        .iter()
        .filter(|failure| failure.error == ocr::TIME_LIMIT_UNREAD_PAGE_ERROR && !failure.recovered)
        .map(|failure| failure.page)
        .collect();
    if unread.is_empty() {
        return;
    }
    for page in page_contents.iter_mut().flatten() {
        if unread.contains(&page.page_number) {
            page.is_blank = None;
        }
    }
    for info in page_structure
        .as_mut()
        .and_then(|structure| structure.pages.as_mut())
        .into_iter()
        .flatten()
    {
        if unread.contains(&info.number) {
            info.is_blank = None;
        }
    }
}

/// Compute language/dictionary-implausible pages (issue #1696), record them on
/// `pdf_metadata.pdf_specific.implausible_text_pages`, and merge them into
/// `pdf_metadata.pdf_specific.scanned_pages` so `OcrStrategy::ScannedPages` (via
/// `scanned_pages_to_ocr`, which reads `scanned_pages`) picks the signal up for free --
/// mirroring how `native::metadata::ocr_routing_pages` already merges `fabricated_text_pages`
/// into the same field for the provenance signal.
///
/// Runs unconditionally (using the default `OcrQualityThresholds` when `config.ocr` is `None`)
/// so `ScannedPages` and the metadata field both see the signal regardless of whether the
/// caller configured OCR explicitly. Whenever `Auto` will not act on the signal, a deduped
/// warning is pushed instead, keeping the defect visible rather than silently discarded; when
/// it will, the warning is suppressed, since it would otherwise tell the caller the pages were
/// dropped on the floor while `Auto` was in fact about to route them. That "will it run"
/// question is answered by `near_empty_ocr_fallback_applies` and nothing else -- see the
/// comment on the warning below for why a second derivation of it is not acceptable. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn record_implausible_text_pages(
    config: &ExtractionConfig,
    pdf_metadata: &mut crate::pdf::metadata::PdfExtractionMetadata,
    native_text: &str,
    boundaries: Option<&[crate::types::PageBoundary]>,
    warnings: &mut Vec<crate::types::ProcessingWarning>,
) -> ocr::PlausibilityScan {
    let default_ocr_config = config.ocr_or_default();
    let ocr_config: &crate::core::config::OcrConfig = &default_ocr_config;
    let thresholds = ocr_config.effective_thresholds();

    let scan = ocr::scan_text_plausibility(
        native_text,
        boundaries,
        pdf_metadata.pdf_specific.page_count,
        &thresholds,
    );

    pdf_metadata.pdf_specific.implausible_text_pages = thresholds
        .enable_plausibility_ocr_routing
        .then(|| scan.implausible.clone());

    // An abstention is not a pass. Say so, or an empty `implausible_text_pages` reads as a
    // clean bill of health on a document the check never got to look at (issue #1709). Forced
    // OCR is the exception: it discards the native layer, so the caller never receives the text
    // this notice is about and has already taken the action it would advise. ~keep
    if !config.ocr_mode.forces_all() && scan.judged == 0 && !scan.unjudged.is_empty() {
        crate::core::diagnostics::push_warning_deduped(
            warnings,
            crate::types::ProcessingWarning {
                source: std::borrow::Cow::Borrowed("ocr"),
                message: std::borrow::Cow::Owned(format!(
                    "No page of this document holds enough prose to read, so the language check \
                     for a wrong glyph-to-Unicode mapping could not judge any of the {} page(s) \
                     it examined (issue #1709). An empty `implausible_text_pages` reports here \
                     that the check did not run, not that the text layer is correct. If the text \
                     looks wrong, extract the document again with OCR forced.",
                    scan.unjudged.len()
                )),
            },
        );
    }

    let implausible_pages = scan.implausible.clone();
    if !implausible_pages.is_empty() {
        let mut merged = pdf_metadata.pdf_specific.scanned_pages.clone().unwrap_or_default();
        merged.extend(implausible_pages.iter().copied());
        merged.sort_unstable();
        merged.dedup();
        pdf_metadata.pdf_specific.scanned_pages = Some(merged);

        // GH#1890: this must call the routing predicate, never re-derive it. The earlier
        // `config.ocr.is_none() && ocr_near_empty_fallback != Some(true)` agreed with
        // `near_empty_ocr_fallback_applies` only until GH#1752 added `Some(false)`: with an `ocr`
        // block and the fallback switched off, the `else if` in `extract_core_native` that gates the
        // routing does not run AND that condition suppressed this warning, so the caller got garbage
        // text with no diagnostic at all. `Some(true)` with no `ocr` block and no registered automatic
        // backend diverged the same way. ~keep
        if !near_empty_ocr_fallback_applies(config, native_text) {
            crate::core::diagnostics::push_warning_deduped(
                warnings,
                crate::types::ProcessingWarning {
                    source: std::borrow::Cow::Borrowed("ocr"),
                    message: std::borrow::Cow::Owned(format!(
                        "Page(s) {implausible_pages:?} do not read as any real detectable language, \
                         suggesting a wrong glyph-to-Unicode mapping (issue #1696), but the automatic \
                         OCR fallback does not run for this extraction, so they were not routed to \
                         OCR. Set `ocr`, and leave `ocr_near_empty_fallback` unset or set it to \
                         `true`, to route these pages to OCR."
                    )),
                },
            );
        }
    }
    scan
}

/// Whether `OcrStrategy::ScannedPages` folds the per-page text-quality gate into its page
/// selection, on top of the pages scan detection flagged.
///
/// `ExtractionConfig::ocr_scanned_page_quality_gate` is the caller's explicit answer;
/// `None` derives it from whether an `ocr` block is present, which is what this condition
/// was before GH#1752 gave the behaviour a setting of its own. `Some(true)` without an `ocr`
/// block also requires a registered automatic backend, mirroring the sibling
/// `near_empty_ocr_fallback_applies`'s own `Some(true)` arm (its doc comment states the same
/// requirement) -- without this, a whole-document failure inside the gate selected every page
/// for OCR with nothing able to run it, turning a would-be native-text degradation into a
/// hard extraction failure. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn scanned_page_quality_gate_enabled(config: &ExtractionConfig) -> bool {
    config
        .ocr_scanned_page_quality_gate
        .map(|on| on && (config.ocr.is_some() || automatic_ocr_backend_is_registered()))
        .unwrap_or(config.ocr.is_some())
}

/// True when the native text is blank or holds only lost-glyph markers. The extractor keeps one
/// marker for each Type0 glyph without a Unicode value, so a page that lost every glyph reads as
/// markers and must count as absent text. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn native_text_holds_no_content(native_text: &str) -> bool {
    native_text
        .chars()
        .all(|c| c.is_whitespace() || unmapped_glyphs::is_lost_glyph(c))
}

/// Whether the `Auto` near-empty fallback branch runs for this document.
///
/// `ExtractionConfig::ocr_near_empty_fallback` is the caller's explicit answer:
///
/// - `Some(true)` runs the branch whenever there is something to run it with, so the
///   text-quality gate inside it -- not the much narrower "no text at all" test -- decides.
///   An automatic OCR backend must be registered, exactly as #1338's carve-out requires.
/// - `Some(false)` never runs it, even with an explicit `ocr` block.
/// - `None` derives the answer the way this condition did before GH#1752 gave the behaviour
///   a setting of its own: always with an `ocr` block, and otherwise only for genuinely
///   absent native text, so a legitimately sparse PDF stays native under a default config.
///   ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn near_empty_ocr_fallback_applies(config: &ExtractionConfig, native_text: &str) -> bool {
    match config.ocr_near_empty_fallback {
        Some(false) => false,
        Some(true) => config.ocr.is_some() || automatic_ocr_backend_is_registered(),
        None => {
            config.ocr.is_some() || (native_text_holds_no_content(native_text) && automatic_ocr_backend_is_registered())
        }
    }
}

/// Pages to OCR under `OcrStrategy::ScannedPages`, 1-indexed.
///
/// The union of detected scans and pages failing the text-quality gate, so never
/// a subset of what `Auto` would OCR -- unless the gate is off, in which case only
/// detected scans are selected. See [`scanned_page_quality_gate_enabled`].
///
/// `None` means fall through to the `Auto` gate: wrong strategy, no page
/// qualifies, or the gate wants the whole document rather than a page subset.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn scanned_pages_to_ocr(
    config: &ExtractionConfig,
    pdf_metadata: &crate::pdf::metadata::PdfExtractionMetadata,
    native_text: &str,
    boundaries: Option<&[crate::types::PageBoundary]>,
) -> Option<Vec<u32>> {
    if !config.requests_scanned_pages() {
        return None;
    }

    let mut pages = pdf_metadata.pdf_specific.scanned_pages.clone()?;

    if scanned_page_quality_gate_enabled(config) {
        // Thresholds come from the caller's `ocr` block when there is one; the gate can now
        // be switched on without one, and then reads the same defaults every other
        // no-explicit-block OCR route reads. ~keep
        let default_ocr_config = config.ocr_or_default();
        let ocr_config: &crate::core::config::OcrConfig = &default_ocr_config;
        let decision = ocr::evaluate_per_page_ocr(
            native_text,
            boundaries,
            pdf_metadata.pdf_specific.page_count,
            &ocr_config.effective_thresholds(),
        );
        if decision.whole_doc_failure {
            // A whole-document failure is itself a `ScannedPages` signal (see
            // discarding the signal and relying on the caller's `Auto` fallthrough.
            let page_count = pdf_metadata.pdf_specific.page_count.unwrap_or(0);
            return if page_count == 0 {
                None
            } else {
                Some((1..=page_count).collect())
            };
        }
        pages.extend(decision.failing_pages);
    }

    pages.sort_unstable();
    pages.dedup();

    if pages.is_empty() { None } else { Some(pages) }
}
use pages::{assign_hierarchy_to_pages, assign_tables_and_images_to_pages, reconcile_native_page_tables};

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn replace_tables_with_ocr_output(tables: &mut Vec<crate::types::Table>, mut ocr_tables: Vec<crate::types::Table>) {
    if ocr_tables.is_empty() {
        return;
    }

    ocr_tables.sort_by_key(|table| table.page_number);
    *tables = ocr_tables;
}

#[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-pipeline")))]
fn prepare_ocr_layout_inputs(
    images: Vec<std::sync::Arc<image::RgbImage>>,
    mut detections: Vec<crate::layout::DetectionResult>,
) -> (Vec<image::DynamicImage>, Vec<crate::layout::DetectionResult>) {
    if detections.len() != images.len() {
        tracing::warn!(
            images = images.len(),
            detections = detections.len(),
            "OCR layout input cardinality mismatch; discarding detections while reusing page rasters"
        );
        detections = images
            .iter()
            .map(|image| crate::layout::DetectionResult {
                page_width: image.width(),
                page_height: image.height(),
                detections: Vec::new(),
                deformation: None,
            })
            .collect();
    } else {
        for (page_index, (image, detection)) in images.iter().zip(&mut detections).enumerate() {
            if detection.page_width != image.width() || detection.page_height != image.height() {
                tracing::warn!(
                    page = page_index + 1,
                    image_width = image.width(),
                    image_height = image.height(),
                    detection_width = detection.page_width,
                    detection_height = detection.page_height,
                    "OCR layout dimensions mismatch; discarding detections for this page"
                );
                *detection = crate::layout::DetectionResult {
                    page_width: image.width(),
                    page_height: image.height(),
                    detections: Vec::new(),
                    deformation: None,
                };
            }
        }
    }

    let images = images
        .into_iter()
        .map(|image| {
            image::DynamicImage::ImageRgb8(std::sync::Arc::try_unwrap(image).unwrap_or_else(|shared| (*shared).clone()))
        })
        .collect();
    (images, detections)
}

/// Layout gate audit trail: 1-indexed skipped pages and per-page decision
/// reasons, both `None` unless the `Auto` gate or a `pages` list ran on the
/// whole-document OCR route (the mixed OCR route records none).
///
/// Unused only when both OCR features and the pdf + layout-detection pair
/// are off; the allow is scoped wider because cfg algebra for "either user
/// present" is not worth the noise.
#[cfg_attr(not(any(feature = "ocr", feature = "ocr-pipeline")), allow(dead_code))]
type OcrLayoutGateDecisions = (Option<Vec<u32>>, Option<Vec<String>>);

/// Whether the markdown layout pass's rasters may be reused as OCR input.
///
/// Under `LayoutStrategy::Auto` or a `pages` list with `SkipRender`,
/// gate-skipped pages carry 64x64 white placeholders. Rotated pages also
/// remain in the display-space coordinate frame required by Markdown layout.
/// Reuse is therefore allowed only when every page ran the model and no page
/// has an effective `/Rotate`; otherwise OCR reruns layout with normalized
/// rasters. ~keep
#[cfg(all(
    feature = "pdf",
    feature = "layout-detection",
    any(feature = "ocr", feature = "ocr-pipeline")
))]
fn markdown_layout_reusable_for_ocr(
    decisions: Option<&[crate::pdf::layout_gate::PageGateDecision]>,
    page_rotations: &[u32],
) -> bool {
    decisions.is_none_or(|decisions| decisions.iter().all(|decision| decision.run_layout))
        && page_rotations
            .iter()
            .all(|&rotation| markdown_layout_page_usable_for_native(rotation))
}

/// Whether a page's markdown layout raster and detections may still feed the native path when
/// OCR cannot reuse them: a rotated page's detections are in display space, but formula
/// recognition maps them against the MediaBox (`pdf_page_sizes_pt`). Its layout hints are in the
/// displayed frame too (`displayed_page_dimensions`), so region VLM would match a region against
/// native text in the unrotated one.
#[cfg(all(
    feature = "pdf",
    feature = "layout-detection",
    any(feature = "ocr", feature = "ocr-pipeline")
))]
fn markdown_layout_page_usable_for_native(rotation: u32) -> bool {
    rotation.is_multiple_of(360)
}

/// Convert gate decisions into the metadata representation.
#[cfg(all(feature = "pdf", feature = "layout-detection"))]
fn layout_gate_metadata(decisions: Option<&[crate::pdf::layout_gate::PageGateDecision]>) -> OcrLayoutGateDecisions {
    let Some(decisions) = decisions else {
        return (None, None);
    };
    let gated = decisions
        .iter()
        .enumerate()
        .filter(|(_, decision)| !decision.run_layout)
        .map(|(page_index, _)| page_index as u32 + 1)
        .collect();
    let reasons = decisions
        .iter()
        .map(|decision| decision.reason.wire_name().to_string())
        .collect();
    (Some(gated), Some(reasons))
}

#[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-pipeline")))]
fn config_with_layout_acceleration_override(
    config: &ExtractionConfig,
    acceleration_override: Option<crate::core::config::acceleration::AccelerationConfig>,
) -> std::borrow::Cow<'_, ExtractionConfig> {
    let Some(acceleration) = acceleration_override else {
        return std::borrow::Cow::Borrowed(config);
    };

    let mut effective = config.clone();
    if let Some(layout) = effective.layout.as_mut() {
        layout.acceleration = Some(acceleration);
    } else {
        effective.acceleration = Some(acceleration);
    }
    std::borrow::Cow::Owned(effective)
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
type WholePageOcrOutput = (
    String,
    Vec<crate::types::Table>,
    Vec<crate::types::OcrElement>,
    Option<crate::types::internal::InternalDocument>,
    Vec<crate::types::LlmUsage>,
    Vec<String>,
    Option<Vec<crate::types::ExtractedImage>>,
    Vec<crate::types::Formula>,
    ahash::AHashMap<u32, crate::types::ImagePreprocessingMetadata>,
    ahash::AHashMap<u32, crate::types::page::PageOcrConfidence>,
    OcrLayoutGateDecisions,
    Option<crate::types::ProcessingWarning>,
    Vec<crate::types::ProcessingWarning>,
    bool,
);

#[cfg(all(test, paddle_ocr, feature = "ocr"))]
async fn run_ocr_with_layout(
    content: &bytes::Bytes,
    config: &ExtractionConfig,
    path: Option<&std::path::Path>,
    page_ocr_hints: Option<ocr::PageOcrHints>,
    #[cfg(feature = "layout-detection")] precomputed_layout_images: Option<Vec<std::sync::Arc<image::RgbImage>>>,
    #[cfg(feature = "layout-detection")] precomputed_layout_detections: Option<Vec<crate::layout::DetectionResult>>,
    #[cfg(feature = "layout-detection")] precomputed_layout_acceleration_override: Option<
        crate::core::config::acceleration::AccelerationConfig,
    >,
) -> ocr::OcrRunResult<WholePageOcrOutput> {
    run_ocr_with_layout_pages(
        content,
        config,
        path,
        PageOcrLayoutContext {
            pages: None,
            hints: page_ocr_hints,
            #[cfg(all(feature = "pdf", feature = "layout-detection"))]
            rendered_layout_pages: Vec::new(),
        },
        #[cfg(feature = "layout-detection")]
        precomputed_layout_images,
        #[cfg(feature = "layout-detection")]
        precomputed_layout_detections,
        #[cfg(feature = "layout-detection")]
        precomputed_layout_acceleration_override,
    )
    .await
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
struct PageOcrLayoutContext<'a> {
    pages: Option<&'a crate::core::layout_pages::LayoutPageSelection>,
    hints: Option<ocr::PageOcrHints>,
    #[cfg(all(feature = "pdf", feature = "layout-detection"))]
    rendered_layout_pages: Vec<bool>,
}

/// Run OCR with optional layout detection on PDF bytes.
///
/// Reuses detections from native extraction when available. Otherwise, when
/// layout detection is configured, it runs a soft-failing layout pass before
/// OCR. Layout failures are logged and OCR continues without layout hints.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
async fn run_ocr_with_layout_pages(
    content: &bytes::Bytes,
    config: &ExtractionConfig,
    path: Option<&std::path::Path>,
    context: PageOcrLayoutContext<'_>,
    #[cfg(feature = "layout-detection")] precomputed_layout_images: Option<Vec<std::sync::Arc<image::RgbImage>>>,
    #[cfg(feature = "layout-detection")] precomputed_layout_detections: Option<Vec<crate::layout::DetectionResult>>,
    #[cfg(feature = "layout-detection")] precomputed_layout_acceleration_override: Option<
        crate::core::config::acceleration::AccelerationConfig,
    >,
) -> ocr::OcrRunResult<WholePageOcrOutput> {
    let PageOcrLayoutContext {
        pages: layout_pages,
        hints: page_ocr_hints,
        #[cfg(all(feature = "pdf", feature = "layout-detection"))]
        mut rendered_layout_pages,
    } = context;
    #[cfg(all(feature = "pdf", feature = "layout-detection"))]
    let mut layout_warning = None;
    #[cfg(not(all(feature = "pdf", feature = "layout-detection")))]
    let layout_warning = None;

    // `xberg_native_pdf` glyph-drop warnings captured while the layout pass rendered
    // its pages (#353); populated only on the layout-detection path, since
    // that is the only render call site routed through `spawn_blocking`.
    #[cfg(all(feature = "pdf", feature = "layout-detection"))]
    let mut layout_glyph_drop_warnings: Vec<crate::types::ProcessingWarning> = Vec::new();
    #[cfg(not(all(feature = "pdf", feature = "layout-detection")))]
    let layout_glyph_drop_warnings: Vec<crate::types::ProcessingWarning> = Vec::new();

    #[cfg(all(feature = "pdf", feature = "layout-detection"))]
    let mut ocr_layout_gate_decisions: OcrLayoutGateDecisions = (None, None);
    #[cfg(not(all(feature = "pdf", feature = "layout-detection")))]
    let ocr_layout_gate_decisions: OcrLayoutGateDecisions = (None, None);

    let _ = &layout_pages;
    #[cfg(feature = "layout-detection")]
    let mut layout_acceleration_override = precomputed_layout_acceleration_override;

    #[cfg(all(feature = "pdf", feature = "layout-detection"))]
    let mut layout_raster_dpis = crate::pdf::render::OcrRasterDpis::new();
    #[cfg(all(feature = "pdf", feature = "layout-detection"))]
    let owned_layout = if precomputed_layout_detections.is_none() || precomputed_layout_images.is_none() {
        if let Some(layout_config) = config.resolved_layout_config() {
            let thread_budget = config.thread_budget();
            let default_security_limits = crate::extractors::security::SecurityLimits::default();
            let security_limits = config.security_limits.as_ref().unwrap_or(&default_security_limits);
            match layout_runner::run_layout_for_ocr_with_pages(
                content,
                layout_config.as_ref(),
                thread_budget,
                security_limits,
                config.images.as_ref(),
                layout_pages,
                pdf_reopen(config),
                config.runtime.cancel_token.as_ref(),
            )
            .await
            {
                Ok((
                    layout_runner::LayoutAttempt {
                        output:
                            layout_runner::LayoutRunOutput {
                                data: Some(layout),
                                gate_decisions,
                                raster_dpis,
                                rendered_pages,
                                ..
                            },
                        acceleration_override,
                        warning,
                    },
                    glyph_drop_warnings,
                )) => {
                    layout_acceleration_override = acceleration_override;
                    layout_raster_dpis = raster_dpis;
                    rendered_layout_pages = rendered_pages;
                    layout_warning = warning;
                    layout_glyph_drop_warnings = glyph_drop_warnings;
                    ocr_layout_gate_decisions = layout_gate_metadata(gate_decisions.as_deref());
                    Some(layout)
                }
                Ok((
                    layout_runner::LayoutAttempt {
                        output:
                            layout_runner::LayoutRunOutput {
                                data: None,
                                gate_decisions,
                                ..
                            },
                        acceleration_override: _,
                        warning,
                    },
                    glyph_drop_warnings,
                )) => {
                    layout_warning = warning;
                    layout_glyph_drop_warnings = glyph_drop_warnings;
                    tracing::info!("OCR layout: layout gate skipped every page, continuing without layout assembly");
                    ocr_layout_gate_decisions = layout_gate_metadata(gate_decisions.as_deref());
                    None
                }
                Err(error) => {
                    tracing::warn!(
                        error = %error,
                        "OCR layout detection failed; continuing without layout assembly"
                    );
                    layout_warning = Some(layout_runner::layout_failure_warning(&error));
                    None
                }
            }
        } else {
            None
        }
    } else {
        None
    };

    #[cfg(all(feature = "pdf", feature = "layout-detection"))]
    let layout_inputs = match (precomputed_layout_images, precomputed_layout_detections) {
        (Some(images), Some(detections)) => Some((images, detections)),
        _ => owned_layout.map(|(images, _, _, detections)| (images, detections)),
    };
    #[cfg(all(not(feature = "pdf"), feature = "layout-detection"))]
    let layout_inputs = precomputed_layout_images.zip(precomputed_layout_detections);

    #[cfg(feature = "layout-detection")]
    let prepared_layout_inputs =
        layout_inputs.map(|(images, detections)| prepare_ocr_layout_inputs(images, detections));
    #[cfg(feature = "layout-detection")]
    let ocr_images = prepared_layout_inputs.as_ref().map(|(images, _)| images.as_slice());
    #[cfg(feature = "layout-detection")]
    let layout_detections = prepared_layout_inputs
        .as_ref()
        .map(|(_, detections)| detections.as_slice());

    // The whole-document OCR routes read their formulas on the override of the layout run they use, their own
    // or one the native route hands in, as it stands. That includes the CPU choice of RT-DETR for an automatic
    // provider (macOS), which the native route and the OCR pages of a mixed PDF filter out with
    // `formula_acceleration_override`. ~keep
    #[cfg(feature = "layout-detection")]
    let effective_config = config_with_layout_acceleration_override(config, layout_acceleration_override);
    #[cfg(feature = "layout-detection")]
    let config = effective_config.as_ref();

    #[cfg(all(feature = "pdf", feature = "layout-detection"))]
    let page_ocr_hints = {
        let mut hints = page_ocr_hints;
        if prepared_layout_inputs.is_some() {
            let hints = hints.get_or_insert_with(Default::default);
            // OCR layout renders undo /Rotate. The Markdown reuse gate only passes unrotated
            // pages, so those rasters also share the MediaBox frame. ~keep
            hints.layout_rasters_in_page_frame = Some(rendered_layout_pages.into());
            if !layout_raster_dpis.is_empty() {
                hints.raster_dpis = Some(std::sync::Arc::new(layout_raster_dpis));
            }
        }
        hints
    };

    let default_ocr_config = config.ocr_or_default();
    let ocr_config: &crate::core::config::OcrConfig = &default_ocr_config;
    #[cfg(all(
        paddle_ocr,
        feature = "ocr",
        feature = "pdf",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    let ocr_images_absent = {
        #[cfg(feature = "layout-detection")]
        let absent = ocr_images.is_none();
        #[cfg(not(feature = "layout-detection"))]
        let absent = true;
        absent
    };

    #[cfg(all(
        paddle_ocr,
        feature = "ocr",
        feature = "pdf",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    let mut accepted_first_pass = None;
    #[cfg(all(
        paddle_ocr,
        feature = "ocr",
        feature = "pdf",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    if ocr::uses_default_ocr_pipeline(ocr_config)
        && ocr_config.backend == "tesseract"
        && ocr_images_absent
        && let Some(pipeline) = ocr_config.effective_pipeline()
    {
        accepted_first_pass = ocr::accepted_single_page_first_pass(
            content,
            config,
            path,
            page_ocr_hints.clone(),
            &pipeline.quality_thresholds,
        )
        .await;
    }

    #[cfg(all(
        paddle_ocr,
        feature = "ocr",
        feature = "pdf",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    let has_accepted_first_pass = accepted_first_pass.is_some();
    #[cfg(not(all(
        paddle_ocr,
        feature = "ocr",
        feature = "pdf",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    )))]
    let has_accepted_first_pass = false;

    if let Some(pipeline) = ocr_config.effective_pipeline()
        && !has_accepted_first_pass
    {
        #[cfg(paddle_ocr)]
        // The synthesized classical pipeline is an automatic page-quality fallback. Running
        // it here as one document lets a good page's score hide a bad page, so use the same
        // page-local runner as selected-page OCR. Explicit pipelines retain their configured
        // document scope because their stages may intentionally process the document. ~keep
        if ocr::uses_default_ocr_pipeline(ocr_config) && ocr_config.backend == "tesseract" {
            let (text, tables, elements, document, usage, page_texts, rasters, formulas, preprocessing, confidence) =
                Box::pin(ocr::extract_full_document_ocr_pipeline_per_page(
                    content,
                    config,
                    path,
                    page_ocr_hints,
                    #[cfg(feature = "layout-detection")]
                    prepared_layout_inputs.as_ref(),
                ))
                .await?;
            #[cfg(feature = "formula-recognition")]
            let (mut document, mut formulas, mut usage) = (document, formulas, usage);
            #[cfg(feature = "formula-recognition")]
            if let (Some((images, detections)), Some(context)) =
                (prepared_layout_inputs.as_ref(), FormulaContext::new(config, content))
            {
                let warnings = recognize_pdf_formula_regions(
                    document.as_mut(),
                    &mut formulas,
                    images,
                    detections,
                    &context,
                    &mut usage,
                )
                .await?;
                crate::core::diagnostics::dedup_extend_warnings(&mut layout_glyph_drop_warnings, warnings);
            }
            return Ok((
                text,
                tables,
                elements,
                document,
                usage,
                page_texts,
                rasters,
                formulas,
                preprocessing,
                confidence,
                ocr_layout_gate_decisions,
                layout_warning,
                layout_glyph_drop_warnings,
                false,
            ));
        }

        let (
            mut text,
            mut ocr_tables,
            ocr_elements,
            mut pipeline_doc,
            llm_usage,
            mut ocr_pts,
            pipeline_rasters,
            pipeline_formulas,
            preprocessing,
            pipeline_ocr_confidence,
        ) = Box::pin(ocr::run_ocr_pipeline(
            Some(content),
            #[cfg(feature = "layout-detection")]
            ocr_images,
            #[cfg(not(feature = "layout-detection"))]
            None,
            #[cfg(feature = "layout-detection")]
            layout_detections,
            config,
            &pipeline,
            path,
            page_ocr_hints,
        ))
        .await?;
        // GH#1892: the whole-document route repaired nothing, so `numeric_repair` was honoured for
        // `force_ocr_pages` and silently ignored for `force_ocr` under one identical flag. Placed
        // ahead of formula recognition on purpose -- see the function's own doc comment. ~keep
        if ocr::numeric_repair_enabled(config) {
            ocr::apply_numeric_repair_to_whole_document_ocr(
                &mut text,
                &mut ocr_pts,
                pipeline_doc.as_mut(),
                &mut ocr_tables,
                config,
            );
        }
        #[cfg(feature = "formula-recognition")]
        let (mut pipeline_doc, mut pipeline_formulas, mut llm_usage) = (pipeline_doc, pipeline_formulas, llm_usage);
        #[cfg(feature = "formula-recognition")]
        if let (Some((images, detections)), Some(context)) =
            (prepared_layout_inputs.as_ref(), FormulaContext::new(config, content))
        {
            let warnings = recognize_pdf_formula_regions(
                pipeline_doc.as_mut(),
                &mut pipeline_formulas,
                images,
                detections,
                &context,
                &mut llm_usage,
            )
            .await?;
            crate::core::diagnostics::dedup_extend_warnings(&mut layout_glyph_drop_warnings, warnings);
        }
        return Ok((
            text,
            ocr_tables,
            ocr_elements,
            pipeline_doc,
            llm_usage,
            ocr_pts,
            pipeline_rasters,
            pipeline_formulas,
            preprocessing,
            pipeline_ocr_confidence,
            ocr_layout_gate_decisions,
            layout_warning,
            layout_glyph_drop_warnings,
            false,
        ));
    }

    let (
        (
            mut text,
            _mean_conf,
            mut ocr_tables,
            ocr_elements,
            mut ocr_doc,
            llm_usage,
            mut ocr_pts,
            ocr_rasters,
            formulas,
            preprocessing,
            ocr_confidence,
        ),
        discarded_visible_native_page,
    ) = {
        #[cfg(all(
            paddle_ocr,
            feature = "ocr",
            feature = "pdf",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        let first_pass = accepted_first_pass;
        #[cfg(not(all(
            paddle_ocr,
            feature = "ocr",
            feature = "pdf",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        )))]
        let first_pass: Option<_> = None;
        match first_pass {
            Some(output) => output,
            None => {
                Box::pin(ocr::extract_with_ocr_with_page_hints_and_evidence(
                    Some(content),
                    #[cfg(feature = "layout-detection")]
                    ocr_images,
                    #[cfg(not(feature = "layout-detection"))]
                    None,
                    #[cfg(feature = "layout-detection")]
                    layout_detections,
                    config,
                    path,
                    page_ocr_hints,
                ))
                .await?
            }
        }
    };
    // GH#1892: same repair as the pipeline branch above -- this is the other half of the
    // whole-document route, the one `force_ocr` and the near-empty `Auto` fallback reach. ~keep
    if ocr::numeric_repair_enabled(config) {
        ocr::apply_numeric_repair_to_whole_document_ocr(
            &mut text,
            &mut ocr_pts,
            ocr_doc.as_mut(),
            &mut ocr_tables,
            config,
        );
    }
    #[cfg(feature = "formula-recognition")]
    let (mut ocr_doc, mut formulas, mut llm_usage) = (ocr_doc, formulas, llm_usage);
    #[cfg(feature = "formula-recognition")]
    if let (Some((images, detections)), Some(context)) =
        (prepared_layout_inputs.as_ref(), FormulaContext::new(config, content))
    {
        let warnings = recognize_pdf_formula_regions(
            ocr_doc.as_mut(),
            &mut formulas,
            images,
            detections,
            &context,
            &mut llm_usage,
        )
        .await?;
        crate::core::diagnostics::dedup_extend_warnings(&mut layout_glyph_drop_warnings, warnings);
    }
    Ok((
        text,
        ocr_tables,
        ocr_elements,
        ocr_doc,
        llm_usage,
        ocr_pts,
        ocr_rasters,
        formulas,
        preprocessing,
        ocr_confidence,
        ocr_layout_gate_decisions,
        layout_warning,
        layout_glyph_drop_warnings,
        discarded_visible_native_page,
    ))
}

/// The formula detections of one page, sorted by raw `y1` then `x1`.
///
/// This comparator deliberately matches the order the OCR side channel emits
/// formulas in (`glm_ocr_backend::process_paired` sorts its regions the same
/// way). Pairing falls back to position when the page has no geometry or
/// overlap cannot pair every region, so both sides must sort identically. It
/// is NOT the row-banded reading order the image extractor uses for element
/// layout; do not "unify" them while that fallback exists.
#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
fn formula_regions_in_reading_order(
    detection: &crate::layout::DetectionResult,
) -> Vec<&crate::layout::LayoutDetection> {
    let mut regions: Vec<&crate::layout::LayoutDetection> = detection
        .detections
        .iter()
        .filter(|d| matches!(d.class_name, crate::layout::LayoutClass::Formula))
        .collect();
    regions.sort_by(|a, b| a.bbox.y1.total_cmp(&b.bbox.y1).then(a.bbox.x1.total_cmp(&b.bbox.x1)));
    regions
}

#[cfg(all(
    test,
    feature = "pdf",
    feature = "layout-detection",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]
mod layout_page_selection_tests;

#[cfg(all(
    test,
    feature = "pdf",
    feature = "layout-detection",
    feature = "ocr",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]
mod raster_pruning_tests;

#[cfg(all(test, feature = "formula-recognition", feature = "layout-detection"))]
mod formula_region_tests;
#[cfg(all(
    test,
    feature = "formula-recognition",
    feature = "layout-detection",
    feature = "liter-llm"
))]
mod formula_vlm_tests;

/// A page raster the formula recognizer can crop, however the flow stores it.
#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
trait AsPageRgb: Sync {
    fn page_rgb(&self) -> std::borrow::Cow<'_, image::RgbImage>;
    fn page_dimensions(&self) -> (u32, u32);
}
#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
impl AsPageRgb for image::DynamicImage {
    fn page_rgb(&self) -> std::borrow::Cow<'_, image::RgbImage> {
        std::borrow::Cow::Owned(self.to_rgb8())
    }
    fn page_dimensions(&self) -> (u32, u32) {
        (self.width(), self.height())
    }
}
#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
impl AsPageRgb for std::sync::Arc<image::RgbImage> {
    fn page_rgb(&self) -> std::borrow::Cow<'_, image::RgbImage> {
        std::borrow::Cow::Borrowed(self.as_ref())
    }
    fn page_dimensions(&self) -> (u32, u32) {
        self.dimensions()
    }
}
#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
impl AsPageRgb for image::RgbImage {
    fn page_rgb(&self) -> std::borrow::Cow<'_, image::RgbImage> {
        std::borrow::Cow::Borrowed(self)
    }
    fn page_dimensions(&self) -> (u32, u32) {
        self.dimensions()
    }
}

#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
fn bbox_intersection_area(a: &crate::types::BoundingBox, b: &crate::types::BoundingBox) -> f64 {
    let ix = (a.x1.min(b.x1) - a.x0.max(b.x0)).max(0.0);
    let iy = (a.y1.min(b.y1) - a.y0.max(b.y0)).max(0.0);
    ix * iy
}

#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
fn bbox_area(b: &crate::types::BoundingBox) -> f64 {
    (b.x1 - b.x0) * (b.y1 - b.y0)
}

/// Intersection area over the smaller box's area, in a shared coordinate
/// space. 0.0 when either box is degenerate.
#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
fn bbox_overlap_ratio(a: &crate::types::BoundingBox, b: &crate::types::BoundingBox) -> f64 {
    let min_area = bbox_area(a).min(bbox_area(b));
    if min_area <= 0.0 {
        0.0
    } else {
        bbox_intersection_area(a, b) / min_area
    }
}

/// Intersection over union. Breaks ties between overlaps of 1.0, where one
/// box sits inside several others.
#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
fn bbox_iou(a: &crate::types::BoundingBox, b: &crate::types::BoundingBox) -> f64 {
    let intersection = bbox_intersection_area(a, b);
    let union = bbox_area(a) + bbox_area(b) - intersection;
    if union <= 0.0 { 0.0 } else { intersection / union }
}

/// A detection must cover a slot's box (or vice versa) by at least this
/// fraction of the smaller area to pair with it geometrically.
#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
const FORMULA_PAIR_MIN_OVERLAP: f64 = 0.5;

#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
fn complete_formula_assignment(
    start: usize,
    choices: &[Vec<usize>],
    assigned: &mut [Option<usize>],
    slot_owners: &mut [Option<usize>],
) -> bool {
    let mut pending = std::collections::VecDeque::from([start]);
    let mut visited_regions = vec![false; assigned.len()];
    let mut predecessors = vec![None; slot_owners.len()];
    visited_regions[start] = true;
    while let Some(region) = pending.pop_front() {
        for &slot in &choices[region] {
            if predecessors[slot].is_some() {
                continue;
            }
            predecessors[slot] = Some(region);
            if let Some(owner) = slot_owners[slot] {
                if !visited_regions[owner] {
                    visited_regions[owner] = true;
                    pending.push_back(owner);
                }
            } else {
                let mut next_slot = slot;
                while let Some(region) = predecessors[next_slot] {
                    let previous_slot = assigned[region].replace(next_slot);
                    slot_owners[next_slot] = Some(region);
                    let Some(previous_slot) = previous_slot else { break };
                    next_slot = previous_slot;
                }
                return true;
            }
        }
    }
    false
}

/// Assign each detected region to at most one formula slot on one side
/// (side-channel formulas or formula elements).
///
/// With region geometry, region/slot pairs whose bounding boxes (both in PDF
/// points) overlap enough are initially accepted best first, by overlap and
/// then IoU, independently of region order.
/// When the counts match, contested slots are reassigned along augmenting
/// paths when needed to pair every region. If no complete matching exists,
/// geometry is not trusted for the page and pairing is positional in reading
/// order, as it is without geometry; the OCR side
/// channel emits its formulas in the same sort (see
/// [`formula_regions_in_reading_order`]). When the counts differ, unpaired
/// regions stay unassigned, and without geometry nothing is assigned.
#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
fn assign_formula_slots(
    region_count: usize,
    slot_bboxes: &[Option<crate::types::BoundingBox>],
    regions_pts: Option<&[crate::types::BoundingBox]>,
) -> Vec<Option<usize>> {
    let counts_match = slot_bboxes.len() == region_count;
    let positional = || (0..region_count).map(Some).collect();
    let Some(regions_pts) = regions_pts else {
        return if counts_match {
            positional()
        } else {
            vec![None; region_count]
        };
    };
    debug_assert_eq!(regions_pts.len(), region_count);
    let mut candidates: Vec<(usize, usize, f64, f64)> = Vec::new();
    for (region_idx, region) in regions_pts.iter().enumerate() {
        for (slot_idx, slot) in slot_bboxes.iter().enumerate() {
            let Some(slot) = slot else { continue };
            let overlap = bbox_overlap_ratio(region, slot);
            if overlap >= FORMULA_PAIR_MIN_OVERLAP {
                candidates.push((region_idx, slot_idx, overlap, bbox_iou(region, slot)));
            }
        }
    }
    candidates.sort_by(|&(_, _, overlap_a, iou_a), &(_, _, overlap_b, iou_b)| {
        overlap_b.total_cmp(&overlap_a).then(iou_b.total_cmp(&iou_a))
    });
    let mut assigned: Vec<Option<usize>> = vec![None; region_count];
    let mut slot_taken = vec![false; slot_bboxes.len()];
    for &(region_idx, slot_idx, _, _) in &candidates {
        if assigned[region_idx].is_none() && !slot_taken[slot_idx] {
            assigned[region_idx] = Some(slot_idx);
            slot_taken[slot_idx] = true;
        }
    }
    if counts_match && assigned.contains(&None) {
        let mut choices = vec![Vec::new(); region_count];
        for (region_idx, slot_idx, _, _) in candidates {
            choices[region_idx].push(slot_idx);
        }
        let mut slot_owners = vec![None; slot_bboxes.len()];
        for (region, slot) in assigned.iter().enumerate() {
            if let Some(slot) = slot {
                slot_owners[*slot] = Some(region);
            }
        }
        for region in 0..region_count {
            if assigned[region].is_none()
                && !complete_formula_assignment(region, &choices, &mut assigned, &mut slot_owners)
            {
                return positional();
            }
        }
    }
    assigned
}

/// Whether an unpaired detection may become a new formula on this page.
///
/// Without region geometry, a count mismatch cannot pair regions with the
/// existing formula text, so a synthesized formula would duplicate one the
/// page already carries. Synthesis is safe when geometry exists, or when the
/// page carries no formula text at all (then there is nothing to duplicate).
#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
fn formula_synthesis_allowed(has_region_geometry: bool, formula_slot_count: usize, element_slot_count: usize) -> bool {
    has_region_geometry || (formula_slot_count == 0 && element_slot_count == 0)
}

/// Per-page MediaBox sizes in points, for mapping detection bboxes into PDF
/// point space. `None` when the document cannot be opened (for example an
/// encrypted PDF); synthesized formulas then keep pixel coordinates, the
/// documented fallback for pages whose geometry is unavailable.
///
/// The page rasters reaching formula recognition are MediaBox-oriented: OCR
/// rasters are normalized, and a rotated page's markdown raster is replaced by
/// a placeholder with no detections (`markdown_layout_page_usable_for_native`).
#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
fn pdf_page_sizes_pt(
    content: &bytes::Bytes,
    reopen: &crate::pdf::native::PdfReopen,
    page_count: usize,
) -> Option<Vec<(f32, f32)>> {
    let reopen = crate::pdf::native::PdfReopen {
        passwords: reopen.passwords.clone(),
        page_limit: Some(page_count),
        limits: reopen.limits.clone(),
    };
    let doc = reopen.open(content.clone()).ok()?;
    Some(
        (0..page_count)
            .map(|index| crate::pdf::render::get_page_dimensions_pt(&doc, index))
            .collect(),
    )
}

#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
struct FormulaPageInput<'a> {
    page_index: usize,
    image: &'a dyn AsPageRgb,
    detection: &'a crate::layout::DetectionResult,
    /// The layout setting with the provider the layout run of this page's input ended on. ~keep
    layout: &'a crate::core::config::LayoutDetectionConfig,
}

#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
struct FormulaPageInputs<'a> {
    page_count: usize,
    pages: Vec<FormulaPageInput<'a>>,
}

// ~keep A sparse borrowed view retains physical page indices and pairs each detection with its
// own raster. Original Markdown inputs remain untouched for VLM region extraction.
#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
fn select_formula_page_inputs<'a>(
    native: Option<(
        &'a [std::sync::Arc<image::RgbImage>],
        &'a [crate::layout::DetectionResult],
    )>,
    native_layout: &'a crate::core::config::LayoutDetectionConfig,
    mixed: Option<(&'a [image::DynamicImage], &'a [crate::layout::DetectionResult])>,
    mixed_layout: &'a crate::core::config::LayoutDetectionConfig,
) -> FormulaPageInputs<'a> {
    let page_count = native
        .map_or(0, |(images, _)| images.len())
        .max(mixed.map_or(0, |(images, _)| images.len()));
    let pages = (0..page_count)
        .filter_map(|page_index| {
            let mixed_page = mixed.and_then(|(images, detections)| {
                let detection = detections.get(page_index)?;
                if !detection
                    .detections
                    .iter()
                    .any(|region| matches!(region.class_name, crate::layout::LayoutClass::Formula))
                {
                    return None;
                }
                let image = images.get(page_index)?;
                Some(FormulaPageInput {
                    page_index,
                    image: image.as_rgb8().map_or(image as &dyn AsPageRgb, |rgb| rgb),
                    detection,
                    layout: mixed_layout,
                })
            });
            mixed_page.or_else(|| {
                let (images, detections) = native?;
                Some(FormulaPageInput {
                    page_index,
                    image: images.get(page_index)?,
                    detection: detections.get(page_index)?,
                    layout: native_layout,
                })
            })
        })
        .collect();
    FormulaPageInputs { page_count, pages }
}

/// What formula recognition reads beside the pages: the layout settings, the model in effect
/// ([`formula_model_in_effect`]), the VLM `formula_model: vlm` asks, and the PDF bytes the page
/// sizes come from. `layout` is the resolved setting, so the global acceleration setting is its
/// fallback; a page input carries the provider that its own layout run ended on. ~keep
#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
struct FormulaContext<'a> {
    layout: std::borrow::Cow<'a, crate::core::config::LayoutDetectionConfig>,
    model: Option<crate::core::config::layout::FormulaModel>,
    #[cfg_attr(not(feature = "liter-llm"), allow(dead_code))]
    vlm: Option<&'a crate::core::config::LlmConfig>,
    content: &'a bytes::Bytes,
    reopen: crate::pdf::native::PdfReopen,
    /// The request's cancellation token; recognition stops between crops and decode steps once it fires.
    cancel_token: Option<crate::cancellation::CancellationToken>,
}

#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
impl<'a> FormulaContext<'a> {
    /// `None` without `config.layout`.
    fn new(config: &'a ExtractionConfig, content: &'a bytes::Bytes) -> Option<Self> {
        let layout = config.resolved_layout_config()?;
        let model = formula_model_in_effect(config);
        let vlm = config
            .ocr
            .as_ref()
            .and_then(|ocr| ocr.vlm_config.as_ref())
            .filter(|_| model == Some(crate::core::config::layout::FormulaModel::Vlm));
        Some(Self {
            layout,
            model,
            vlm,
            content,
            reopen: pdf_reopen(config),
            cancel_token: config.runtime.cancel_token.clone(),
        })
    }

    fn reads_with_vlm(&self) -> bool {
        self.model == Some(crate::core::config::layout::FormulaModel::Vlm)
    }
}

/// Recognize layout-detected formula regions on rendered PDF pages.
///
/// Each detected region pairs with the formula text the extraction side
/// already produced (side-channel formulas and formula elements), per page,
/// by bounding-box overlap in PDF points. When the counts match but overlap
/// cannot pair every region, the page pairs in reading order instead (see
/// [`assign_formula_slots`] for the rule). Recognized LaTeX replaces the
/// text of paired slots. A region paired with nothing — for example on a
/// scanned page whose OCR backend emits plain text only — becomes a new
/// formula with its bbox in PDF points. Failures keep the existing text. The usage of
/// `formula_model: vlm` requests is appended to `llm_usage`.
#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
async fn recognize_pdf_formula_regions(
    ocr_doc: Option<&mut crate::types::internal::InternalDocument>,
    formulas: &mut Vec<crate::types::Formula>,
    images: &[impl AsPageRgb],
    detections: &[crate::layout::DetectionResult],
    context: &FormulaContext<'_>,
    llm_usage: &mut Vec<crate::types::LlmUsage>,
) -> Result<Vec<crate::types::ProcessingWarning>> {
    let pages = images
        .iter()
        .zip(detections)
        .enumerate()
        .map(|(page_index, (image, detection))| FormulaPageInput {
            page_index,
            image,
            detection,
            layout: &context.layout,
        })
        .collect();
    let inputs = FormulaPageInputs {
        page_count: images.len(),
        pages,
    };
    recognize_pdf_formula_page_inputs(ocr_doc, formulas, &inputs, context, llm_usage).await
}

/// Plans every page's regions, recognizes them all, then splices each page's answers. A formula
/// synthesized on page p carries page p, so a later page's plan never sees it and planning every
/// page ahead of the splice pairs as a page-by-page pass would. Returns one warning for each distinct
/// recognition failure; the caller moves them onto its sink. ~keep
#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
async fn recognize_pdf_formula_page_inputs(
    mut ocr_doc: Option<&mut crate::types::internal::InternalDocument>,
    formulas: &mut Vec<crate::types::Formula>,
    inputs: &FormulaPageInputs<'_>,
    context: &FormulaContext<'_>,
    llm_usage: &mut Vec<crate::types::LlmUsage>,
) -> Result<Vec<crate::types::ProcessingWarning>> {
    if context.model.is_none() {
        if context.layout.formula_model == Some(crate::core::config::layout::FormulaModel::Vlm) {
            tracing::warn!("formula_model `vlm` needs ocr.vlm_config; formulas keep their text layer");
        }
        return Ok(Vec::new());
    }
    let plans = FormulaPlanner::new(ocr_doc.as_deref(), formulas.as_slice(), context, inputs.page_count).plan(inputs);
    let mut answers = recognize_formula_jobs(&plans, context, llm_usage).await?.into_iter();
    let mut splice = FormulaSplice {
        demote_unanswered: context.reads_with_vlm(),
        ..FormulaSplice::default()
    };
    for plan in &plans {
        splice_formula_page(ocr_doc.as_deref_mut(), formulas, plan, &mut answers, &mut splice);
    }
    if let Some(doc) = ocr_doc {
        // Before the insert below, which shifts the indices `demoted` holds.
        for index in splice.demoted {
            doc.elements[index].kind = ElementKind::Paragraph;
        }
        insert_missing_formula_elements(doc, splice.missing_elements);
    }
    Ok(splice.warnings)
}

/// A formula region to recognize: its index among its page's regions in reading order, its
/// pixel crop `(x, y, w, h)`, and the text layer a VLM answer for it is checked against.
#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
struct FormulaJob {
    region: usize,
    rect: (u32, u32, u32, u32),
    #[cfg_attr(not(feature = "liter-llm"), allow(dead_code))]
    text_layer: Option<String>,
}

/// A page's formula regions paired with the formula text it already carries. `elements` are the
/// indices of its formula elements in the document; the assignments index into them and into the
/// page's side-channel formulas.
#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
struct FormulaPagePlan<'a> {
    page_idx: usize,
    image: &'a dyn AsPageRgb,
    /// The layout setting with the provider the layout run of this page's input ended on. ~keep
    layout: &'a crate::core::config::LayoutDetectionConfig,
    elements: Vec<usize>,
    regions_pts: Option<Vec<crate::types::BoundingBox>>,
    formula_assign: Vec<Option<usize>>,
    element_assign: Vec<Option<usize>>,
    allow_synthesis: bool,
    jobs: Vec<FormulaJob>,
}

#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
impl FormulaPagePlan<'_> {
    /// The region's box in PDF points, or in pixels when the page geometry is unavailable.
    fn region_box(&self, job: &FormulaJob) -> crate::types::BoundingBox {
        let (x, y, w, h) = job.rect;
        self.regions_pts
            .as_ref()
            .map(|pts| pts[job.region])
            .unwrap_or(crate::types::BoundingBox {
                x0: f64::from(x),
                y0: f64::from(y),
                x1: f64::from(x + w),
                y1: f64::from(y + h),
            })
    }
}

#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
struct FormulaPlanner<'d> {
    doc: Option<&'d crate::types::internal::InternalDocument>,
    formulas: &'d [crate::types::Formula],
    context: &'d FormulaContext<'d>,
    page_count: usize,
    /// Page MediaBox sizes, parsed once on first need (geometric pairing or a
    /// synthesized bbox); fully positional pages never pay for the parse.
    page_sizes_pt: Option<Option<Vec<(f32, f32)>>>,
    /// Under `formula_model: vlm`, each page's non-empty elements with their boxes, corners ordered.
    page_texts: Vec<Vec<(crate::types::BoundingBox, &'d str)>>,
}

#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
impl<'d> FormulaPlanner<'d> {
    fn new(
        doc: Option<&'d crate::types::internal::InternalDocument>,
        formulas: &'d [crate::types::Formula],
        context: &'d FormulaContext<'d>,
        page_count: usize,
    ) -> Self {
        let mut page_texts = vec![Vec::new(); page_count];
        if context.reads_with_vlm()
            && let Some(doc) = doc
        {
            for element in &doc.elements {
                if let (Some(page), Some(bbox)) = (element.page, element.bbox)
                    && let Some(slot) = page_texts.get_mut((page as usize).saturating_sub(1))
                    && !element.text.trim().is_empty()
                {
                    // A native glyph run can carry an inverted box (x0 > x1 or y0 > y1), and the box
                    // helpers read corners as written.
                    let bbox = crate::types::BoundingBox {
                        x0: bbox.x0.min(bbox.x1),
                        y0: bbox.y0.min(bbox.y1),
                        x1: bbox.x0.max(bbox.x1),
                        y1: bbox.y0.max(bbox.y1),
                    };
                    slot.push((bbox, element.text.as_str()));
                }
            }
        }
        Self {
            doc,
            formulas,
            context,
            page_count,
            page_sizes_pt: None,
            page_texts,
        }
    }

    fn plan<'a>(mut self, inputs: &FormulaPageInputs<'a>) -> Vec<FormulaPagePlan<'a>> {
        let mut element_slots: Vec<Vec<usize>> = vec![Vec::new(); self.page_count];
        for (index, element) in self.doc.map_or(&[][..], |doc| &doc.elements).iter().enumerate() {
            if matches!(element.kind, crate::types::internal::ElementKind::Formula)
                && let Some(page) = element.page
                && let Some(slot) = element_slots.get_mut((page as usize).saturating_sub(1))
            {
                slot.push(index);
            }
        }
        inputs
            .pages
            .iter()
            .filter_map(|input| {
                let elements = element_slots.get_mut(input.page_index).map(std::mem::take);
                self.plan_page(input, elements.unwrap_or_default())
            })
            .collect()
    }

    fn page_size(&mut self, page_idx: usize) -> Option<(f32, f32)> {
        let (content, reopen, page_count) = (self.context.content, &self.context.reopen, self.page_count);
        self.page_sizes_pt
            .get_or_insert_with(|| pdf_page_sizes_pt(content, reopen, page_count))
            .as_ref()
            .and_then(|sizes| sizes.get(page_idx).copied())
    }

    fn plan_page<'a>(&mut self, input: &FormulaPageInput<'a>, elements: Vec<usize>) -> Option<FormulaPagePlan<'a>> {
        let regions = formula_regions_in_reading_order(input.detection);
        let page_number = (input.page_index + 1) as u32;
        if regions.is_empty() {
            tracing::debug!(
                page = page_number,
                detections = input.detection.detections.len(),
                "layout detected no formula regions on this page; formula recognition skipped"
            );
            return None;
        }
        let formula_slots: Vec<usize> = (0..self.formulas.len())
            .filter(|&index| self.formulas[index].page == Some(page_number))
            .collect();
        let formula_boxes: Vec<Option<crate::types::BoundingBox>> =
            formula_slots.iter().map(|&index| self.formulas[index].bbox).collect();
        let element_boxes: Vec<Option<crate::types::BoundingBox>> = elements
            .iter()
            .map(|&index| self.doc.and_then(|doc| doc.elements[index].bbox))
            .collect();
        let (width, height) = input.image.page_dimensions();
        let counts_differ = formula_boxes.len() != regions.len() || element_boxes.len() != regions.len();
        // The VLM answer check needs the regions in points to find their text layer.
        let page_size = if counts_differ
            || self.context.reads_with_vlm()
            || formula_boxes.iter().chain(&element_boxes).any(Option::is_some)
        {
            self.page_size(input.page_index)
        } else {
            None
        };
        let regions_pts = page_size.map(|page_size| regions_in_points(&regions, (width, height), page_size));
        if counts_differ && (!formula_boxes.is_empty() || !element_boxes.is_empty()) {
            warn_formula_counts_differ(
                page_number,
                regions.len(),
                (formula_boxes.len(), element_boxes.len()),
                regions_pts.is_some(),
            );
        }
        let allow_synthesis =
            formula_synthesis_allowed(regions_pts.is_some(), formula_boxes.len(), element_boxes.len());
        let formula_assign = assign_formula_slots(regions.len(), &formula_boxes, regions_pts.as_deref());
        let element_assign = assign_formula_slots(regions.len(), &element_boxes, regions_pts.as_deref());
        let jobs = regions
            .iter()
            .enumerate()
            .filter_map(|(region, detection)| {
                let paired = (
                    formula_assign[region].map(|i| formula_slots[i]),
                    element_assign[region].map(|i| elements[i]),
                );
                if paired == (None, None) && !allow_synthesis {
                    return None;
                }
                let rect = detection.bbox.clamp_to_image(width, height)?;
                let region_pts = regions_pts.as_ref().map(|pts| &pts[region]);
                let text_layer = self.region_text_layer(input.page_index, region_pts, paired);
                Some(FormulaJob {
                    region,
                    rect,
                    text_layer,
                })
            })
            .collect();
        Some(FormulaPagePlan {
            page_idx: input.page_index,
            image: input.image,
            layout: input.layout,
            elements,
            regions_pts,
            formula_assign,
            element_assign,
            allow_synthesis,
            jobs,
        })
    }

    /// The text layer a VLM answer for a region is checked against: every element mostly inside
    /// the region, not only the paired one, which can hold just part of the equation when its
    /// lines were split across paragraphs; without them, the paired formula's or element's text.
    fn region_text_layer(
        &self,
        page_idx: usize,
        region_pts: Option<&crate::types::BoundingBox>,
        (formula, element): (Option<usize>, Option<usize>),
    ) -> Option<String> {
        if !self.context.reads_with_vlm() {
            return None;
        }
        let inside = region_pts.and_then(|region| {
            let parts: Vec<&str> = self
                .page_texts
                .get(page_idx)?
                .iter()
                .filter(|(bbox, _)| {
                    let area = bbox_area(bbox);
                    area > 0.0 && bbox_intersection_area(bbox, region) / area >= 0.5
                })
                .map(|(_, text)| *text)
                .collect();
            (!parts.is_empty()).then(|| parts.join(" "))
        });
        inside.or_else(|| {
            element
                .and_then(|index| self.doc.map(|doc| doc.elements[index].text.clone()))
                .or_else(|| formula.map(|index| self.formulas[index].latex.clone()))
        })
    }
}

/// The regions' pixel boxes in PDF points, for a `(width, height)` raster of a page `page_size_pt`.
#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
fn regions_in_points(
    regions: &[&crate::layout::LayoutDetection],
    (width, height): (u32, u32),
    (page_w_pt, page_h_pt): (f32, f32),
) -> Vec<crate::types::BoundingBox> {
    regions
        .iter()
        .map(|region| {
            let pixel = crate::types::BoundingBox {
                x0: f64::from(region.bbox.x1),
                y0: f64::from(region.bbox.y1),
                x1: f64::from(region.bbox.x2),
                y1: f64::from(region.bbox.y2),
            };
            crate::pdf::render::pixel_bbox_to_pdf_points(pixel, width, height, page_w_pt, page_h_pt)
        })
        .collect()
}

#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
fn warn_formula_counts_differ(page: u32, detections: usize, (formulas, elements): (usize, usize), geometry: bool) {
    if geometry {
        tracing::warn!(
            page,
            detections,
            formulas,
            elements,
            "formula counts differ from detections; pairing regions by bounding-box overlap"
        );
    } else {
        tracing::warn!(
            page,
            detections,
            formulas,
            elements,
            "formula counts differ from detections and the page geometry is unavailable; keeping OCR text on this page"
        );
    }
}

/// A formula region's recognition: the LaTeX (`None` when there is none), or why it failed.
#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
type FormulaAnswer = std::result::Result<Option<String>, String>;

/// The answers to every planned region, in plan order: one VLM batch for the document, or
/// LaTeX-OCR one crop at a time.
#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
async fn recognize_formula_jobs(
    plans: &[FormulaPagePlan<'_>],
    context: &FormulaContext<'_>,
    #[cfg_attr(not(feature = "liter-llm"), allow(unused_variables, clippy::ptr_arg))] llm_usage: &mut Vec<
        crate::types::LlmUsage,
    >,
) -> Result<Vec<FormulaAnswer>> {
    // Without `liter-llm`, `validate_backend` refuses `formula_model: vlm`.
    #[cfg(feature = "liter-llm")]
    if let Some(vlm) = context.vlm {
        return Ok(ask_vlm_formulas(plans, context, vlm, llm_usage).await);
    }
    recognize_formula_crops(plans, context).await
}

/// LaTeX-OCR on every planned region, one crop at a time, each on its page's provider.
#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
async fn recognize_formula_crops(
    plans: &[FormulaPagePlan<'_>],
    context: &FormulaContext<'_>,
) -> Result<Vec<FormulaAnswer>> {
    let mut answers = Vec::new();
    for plan in plans {
        let rgb = plan.image.page_rgb();
        for job in &plan.jobs {
            let (x, y, w, h) = job.rect;
            let crop = image::imageops::crop_imm(rgb.as_ref(), x, y, w, h).to_image();
            crate::cancellation::check_stopped(context.cancel_token.as_ref())?;
            let answer = crate::formula_recognition::recognize_crop_blocking(
                crop,
                plan.layout.acceleration.clone(),
                context.cancel_token.clone(),
            )
            .await;
            match answer {
                Ok(latex) => answers.push(Ok(latex)),
                Err(crate::formula_recognition::FormulaError::Cancelled) => return Err(crate::XbergError::Cancelled),
                Err(crate::formula_recognition::FormulaError::Failed(reason)) => {
                    crate::core::extractor::cacheability::block_publication_after_untyped_stage_failure();
                    answers.push(Err(reason));
                }
            }
        }
    }
    Ok(answers)
}

/// `plan`'s page raster, converted once for the run of its regions.
#[cfg(all(feature = "formula-recognition", feature = "layout-detection", feature = "liter-llm"))]
fn page_raster<'c, 'a>(
    cache: &'c mut Option<(usize, std::borrow::Cow<'a, image::RgbImage>)>,
    plan: &FormulaPagePlan<'a>,
) -> &'c image::RgbImage {
    if cache.as_ref().is_some_and(|(page, _)| *page != plan.page_idx) {
        *cache = None;
    }
    &cache.get_or_insert_with(|| (plan.page_idx, plan.image.page_rgb())).1
}

/// Asks `ocr.vlm_config` about every planned region as one batch, each crop cut and encoded only
/// when a request slot frees.
#[cfg(all(feature = "formula-recognition", feature = "layout-detection", feature = "liter-llm"))]
async fn ask_vlm_formulas(
    plans: &[FormulaPagePlan<'_>],
    context: &FormulaContext<'_>,
    vlm: &crate::core::config::LlmConfig,
    llm_usage: &mut Vec<crate::types::LlmUsage>,
) -> Vec<FormulaAnswer> {
    let jobs: Vec<(&FormulaPagePlan<'_>, &FormulaJob)> = plans
        .iter()
        .flat_map(|plan| plan.jobs.iter().map(move |job| (plan, job)))
        .collect();
    let prompt = region_vlm::formula_prompt(&context.layout);
    let mut raster = None;
    let requests = jobs.iter().map(|&(plan, job)| {
        let (x, y, w, h) = job.rect;
        let crop = image::imageops::crop_imm(page_raster(&mut raster, plan), x, y, w, h).to_image();
        let png = region_vlm::encode_region_png(plan.page_idx, &crop)
            .ok_or_else(|| crate::XbergError::ocr("formula crop failed to PNG-encode".to_string()))?;
        Ok(region_vlm::VlmRequest::formula(
            png,
            (plan.page_idx, job.region),
            prompt.clone(),
            vlm,
        ))
    });
    // The client queues past `max_concurrency` anyway; bounding the batch by it keeps the crops lazy.
    let concurrency = vlm.max_concurrency.unwrap_or(1).max(1);
    let answers = region_vlm::ask_vlm_many(region_vlm::VlmBatchKind::Formula, requests, vlm, concurrency).await;
    jobs.iter()
        .zip(answers)
        .map(|(&(plan, job), (answer, usage, vlm_ms))| {
            llm_usage.extend(usage);
            accept_formula_answer(plan, job, answer, vlm_ms)
        })
        .collect()
}

/// A VLM answer as the region's LaTeX, delimiters stripped: `None` when nothing but `$` is left
/// or too few of its letters and digits are in the region's text layer
/// ([`region_vlm::text_layer_share`]). No recall check: a formula's text layer is mostly glyphs a
/// missing encoding put elsewhere, which is why the VLM reads it, so a right answer rarely
/// carries all of it.
#[cfg(all(feature = "formula-recognition", feature = "layout-detection", feature = "liter-llm"))]
fn accept_formula_answer(
    plan: &FormulaPagePlan<'_>,
    job: &FormulaJob,
    answer: crate::Result<String>,
    vlm_ms: u64,
) -> FormulaAnswer {
    let answer = answer.map_err(|error| {
        crate::core::extractor::cacheability::block_publication_after_stage_failure(&error);
        format!("VLM formula recognition failed: {error}")
    })?;
    let latex = crate::extraction::derive::strip_math_delimiters(&answer);
    if latex.chars().all(|c| c == '$' || c.is_whitespace()) {
        return Ok(None);
    }
    let share = job
        .text_layer
        .as_deref()
        .and_then(|text_layer| region_vlm::text_layer_share(latex, text_layer));
    let accepted = share.is_none_or(|share| share >= region_vlm::MIN_FORMULA_TEXT_LAYER_SHARE);
    tracing::debug!(
        target: "xberg::region_vlm",
        page = plan.page_idx + 1,
        kind = "formula",
        vlm_ms,
        share = share.unwrap_or(-1.0),
        accepted,
        crop_w = job.rect.2,
        crop_h = job.rect.3,
        "VLM region"
    );
    Ok(accepted.then(|| latex.to_string()))
}

/// What splicing every page leaves for the end: formulas to insert as elements and, under
/// `formula_model: vlm`, the formula elements to turn back into paragraphs.
#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
#[derive(Default)]
struct FormulaSplice {
    demote_unanswered: bool,
    missing_elements: Vec<(crate::types::Formula, bool)>,
    demoted: Vec<usize>,
    warnings: Vec<crate::types::ProcessingWarning>,
}

/// `latex` tagged with the equation number the text it replaces ends with, when the model left it
/// out: formula models read a display equation's number as layout, but the prose cites it. The
/// number is taken only from the replaced text, so one left in a neighbouring paragraph is never
/// written twice.
#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
fn keep_equation_number(latex: String, replaced: &str) -> String {
    let Some(number) = replaced
        .split_whitespace()
        .next_back()
        .map(|token| token.trim_end_matches(['.', ',', ';']))
        .filter(|token| crate::pdf::native::math_latex::is_equation_number(token))
    else {
        return latex;
    };
    if carries_equation_number(&latex, number) {
        return latex;
    }
    crate::extraction::derive::tag_equation(&latex, number)
}

/// Whether `latex` numbers itself: a `\tag`, `\eqno` or `\leqno`, or `number` anywhere in it
/// however it is spaced or set (`\quad(3)`, `\left(3\right)`, `_{(3)}`). A number of its own that
/// differs does not count, so that formula shows both.
#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
fn carries_equation_number(latex: &str, number: &str) -> bool {
    ["\\tag", "\\eqno", "\\leqno"]
        .iter()
        .any(|command| latex.contains(command))
        || plain_tex(latex).contains(&plain_tex(number))
}

/// `latex` without whitespace, braces, `~`, script marks and command names, so an equation number
/// reads the same however it was spaced, sized or set (`\quad`, `\left`, `\big`, `\mathbf`).
#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
fn plain_tex(latex: &str) -> String {
    let mut plain = String::with_capacity(latex.len());
    let mut chars = latex.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                if chars.next_if(char::is_ascii_alphabetic).is_some() {
                    while chars.next_if(char::is_ascii_alphabetic).is_some() {}
                } else {
                    match chars.next() {
                        Some(',' | ';' | ':' | '!' | ' ') | None => {}
                        Some(other) => plain.extend(['\\', other]),
                    }
                }
            }
            '{' | '}' | '~' | '_' | '^' => {}
            c if c.is_whitespace() => {}
            c => plain.push(c),
        }
    }
    plain
}

/// Whether the native math rebuild wrote this formula element's text as TeX.
#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
fn is_native_math_formula(element: &InternalElement) -> bool {
    element
        .attributes
        .as_ref()
        .is_some_and(|attributes| attributes.contains_key(crate::types::internal::NATIVE_MATH_FORMULA_ATTRIBUTE))
}

/// Writes a page's answers into the formula slots their regions pair with, or synthesizes a
/// formula for an unpaired region where the page allows it. A failed region keeps its text; when a
/// VLM was asked, a formula element it pairs with is demoted, since `$$` around a text
/// layer's math glyphs reads worse than the plain text, unless the native math rebuild wrote it.
#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
fn splice_formula_page(
    mut doc: Option<&mut crate::types::internal::InternalDocument>,
    formulas: &mut Vec<crate::types::Formula>,
    plan: &FormulaPagePlan<'_>,
    answers: &mut impl Iterator<Item = FormulaAnswer>,
    splice: &mut FormulaSplice,
) {
    let page_number = (plan.page_idx + 1) as u32;
    let formula_slots: Vec<usize> = (0..formulas.len())
        .filter(|&index| formulas[index].page == Some(page_number))
        .collect();
    let mut synthesized: Vec<crate::types::Formula> = Vec::new();
    let mut replaced_regions = 0;
    for job in &plan.jobs {
        let answer = answers
            .next()
            .unwrap_or_else(|| Err("formula recognition returned too few answers".to_string()));
        let formula_slot = plan.formula_assign[job.region].and_then(|i| formula_slots.get(i).copied());
        let element_slot = plan.element_assign[job.region].and_then(|i| plan.elements.get(i).copied());
        if splice.demote_unanswered
            && !matches!(answer, Ok(Some(_)))
            && let (Some(index), Some(doc)) = (element_slot, doc.as_deref())
            && !is_native_math_formula(&doc.elements[index])
        {
            splice.demoted.push(index);
        }
        match answer {
            Ok(Some(latex)) => {
                let latex = match (element_slot, doc.as_deref()) {
                    (Some(index), Some(doc)) => keep_equation_number(latex, &doc.elements[index].text),
                    _ => latex,
                };
                let bbox = formula_slot
                    .and_then(|index| formulas[index].bbox)
                    .unwrap_or_else(|| plan.region_box(job));
                let formula = |latex: String| crate::types::Formula {
                    latex,
                    bbox: Some(bbox),
                    page: Some(page_number),
                };
                if element_slot.is_none() && (formula_slot.is_some() || plan.allow_synthesis) {
                    splice
                        .missing_elements
                        .push((formula(latex.clone()), plan.regions_pts.is_some()));
                }
                if let Some(index) = formula_slot {
                    formulas[index].latex = latex.clone();
                }
                if let (Some(index), Some(doc)) = (element_slot, doc.as_deref_mut()) {
                    doc.elements[index].text = latex.clone();
                }
                if formula_slot.is_some() || element_slot.is_some() {
                    replaced_regions += 1;
                } else if plan.allow_synthesis {
                    synthesized.push(formula(latex));
                }
            }
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(
                    error = %error,
                    page = page_number,
                    "pdf formula recognition failed; keeping OCR text"
                );
                crate::core::diagnostics::push_warning_deduped(
                    &mut splice.warnings,
                    crate::ort_discovery::provider_failure_warning(
                        "formula_recognition",
                        format!("formula recognition failed on page {page_number} ({error}); kept the page text"),
                        plan.layout.acceleration.as_ref(),
                    ),
                );
            }
        }
    }
    trace_formula_recognition(page_number, replaced_regions, synthesized.len());
    if !synthesized.is_empty() {
        tracing::info!(
            page = page_number,
            formulas = synthesized.len(),
            "recognized formulas from layout regions with no extracted formula text"
        );
        formulas.extend(synthesized);
    }
}

#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
fn trace_formula_recognition(page: u32, replaced: usize, synthesized: usize) {
    if replaced != 0 || synthesized != 0 {
        tracing::debug!(
            target: "xberg::extractors::pdf::formula_evidence",
            page = page,
            replaced = replaced,
            synthesized = synthesized,
            "native PDF formula recognition applied"
        );
    }
}

#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
fn insert_missing_formula_elements(doc: &mut InternalDocument, missing_elements: Vec<(crate::types::Formula, bool)>) {
    let mut deferred_ids = std::collections::HashSet::new();
    for (formula, has_point_geometry) in missing_elements {
        insert_recognized_formula_element(doc, formula, has_point_geometry, &mut deferred_ids);
    }
}

#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
fn insert_recognized_formula_element(
    doc: &mut InternalDocument,
    formula: crate::types::Formula,
    has_point_geometry: bool,
    deferred_ids: &mut std::collections::HashSet<crate::types::internal::InternalElementId>,
) {
    let mut at = doc.elements.len();
    for (index, element) in doc.elements.iter().enumerate() {
        if element.page > formula.page
            || (has_point_geometry
                && element.page == formula.page
                && element
                    .bbox
                    .zip(formula.bbox)
                    .is_some_and(|(existing, recognized)| existing.y1 < recognized.y0))
        {
            at = index;
            break;
        }
    }
    let before_later_page = doc.elements.get(at).is_some_and(|element| element.page > formula.page);
    // ~keep New root-level math must precede unopened containers without splitting their first member from the start.
    while at > 0
        && doc.elements[at - 1].kind.is_container_start()
        && (doc.elements[at - 1].page.is_none() || doc.elements[at - 1].page >= formula.page)
    {
        at -= 1;
    }
    // ~keep Cross a following page's boundary only for earlier-page math; same-page math stays after its boundary.
    if before_later_page {
        while at > 0 && matches!(doc.elements[at - 1].kind, ElementKind::PageBreak) {
            at -= 1;
        }
    }
    let Some(safe_at) = formula_container_boundary(doc, at, formula.page) else {
        doc.processing_warnings.push(crate::types::ProcessingWarning {
            source: std::borrow::Cow::Borrowed("formula_recognition"),
            message: std::borrow::Cow::Owned(format!(
                "recognized formula on page {} retained in side channel; body insertion declined because no safe same-page container boundary exists",
                formula.page.unwrap_or(0),
            )),
        });
        return;
    };
    let is_deferred = safe_at > at;
    if is_deferred {
        // ~keep Only formulas deferred by this batch share its insertion cursor; original following math stays after them.
        at = safe_at;
        while doc.elements.get(at).is_some_and(|element| {
            matches!(element.kind, ElementKind::Formula)
                && element.page == formula.page
                && deferred_ids.contains(&element.id)
        }) {
            at += 1;
        }
    } else {
        at = safe_at;
    }
    let first_on_page = !doc.elements.iter().any(|element| element.page == formula.page);
    if first_on_page && at > 0 && !matches!(doc.elements[at - 1].kind, ElementKind::PageBreak) {
        insert_formula_document_element(doc, at, InternalElement::text(ElementKind::PageBreak, "", 0));
        at += 1;
    }
    let mut element = InternalElement::text(ElementKind::Formula, formula.latex, 0);
    element.page = formula.page;
    element.bbox = formula.bbox;
    insert_formula_document_element(doc, at, element);
    if is_deferred {
        deferred_ids.insert(doc.elements[at].id.clone());
    }
    if first_on_page
        && doc
            .elements
            .get(at + 1)
            .is_some_and(|next| !matches!(next.kind, ElementKind::PageBreak))
    {
        insert_formula_document_element(doc, at + 1, InternalElement::text(ElementKind::PageBreak, "", 0));
    }
}

// ~keep Detection geometry cannot assign list-item ownership. Defer standalone math until all open containers close.
#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
fn formula_container_boundary(doc: &InternalDocument, at: usize, page: Option<u32>) -> Option<usize> {
    let mut open = Vec::new();
    for element in &doc.elements[..at] {
        update_formula_container_stack(&mut open, element.kind);
    }
    if open.is_empty() {
        return Some(at);
    }
    for (offset, element) in doc.elements[at..].iter().enumerate() {
        if matches!(element.kind, ElementKind::PageBreak)
            || element.page.is_some_and(|element_page| Some(element_page) != page)
        {
            return None;
        }
        update_formula_container_stack(&mut open, element.kind);
        if open.is_empty() {
            return Some(at + offset + 1);
        }
    }
    None
}

#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
fn update_formula_container_stack(open: &mut Vec<ElementKind>, kind: ElementKind) {
    if kind.is_container_start() {
        open.push(kind);
    } else if let Some(position) = open.iter().rposition(|start| {
        matches!(
            (start, kind),
            (ElementKind::ListStart { .. }, ElementKind::ListEnd)
                | (ElementKind::QuoteStart, ElementKind::QuoteEnd)
                | (ElementKind::GroupStart, ElementKind::GroupEnd)
        )
    }) {
        open.truncate(position);
    }
}

/// Put a picture's OCR text anchor after the last element of its own page, so the recovered
/// text reads before the next page instead of after the whole document.
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
fn insert_image_ocr_text_anchor(doc: &mut InternalDocument, anchor: InternalElement) {
    let next_page = anchor.page.and_then(|page| {
        doc.elements
            .iter()
            .position(|element| element.page.is_some_and(|other| other > page))
    });
    let Some(at) = next_page else {
        doc.push_element(anchor);
        return;
    };
    for relationship in &mut doc.relationships {
        if relationship.source >= at as u32 {
            relationship.source += 1;
        }
        if let crate::types::internal::RelationshipTarget::Index(target) = &mut relationship.target
            && *target >= at as u32
        {
            *target += 1;
        }
    }
    doc.elements.insert(at, anchor);
}

/// Gives `element`, about to be spliced into `doc`, an ID no element of `doc` has.
#[cfg(all(
    feature = "layout-detection",
    any(feature = "formula-recognition", feature = "liter-llm")
))]
fn assign_unique_element_id(doc: &InternalDocument, element: &mut InternalElement) {
    // ~keep Insertion positions can be reused after shifts; allocate a fresh identity without renumbering old IDs.
    let mut identity_index = doc.elements.len() as u32;
    loop {
        element.id = crate::types::internal::InternalElementId::generate(
            element.kind.discriminant(),
            &element.text,
            element.page,
            identity_index,
        );
        if doc.elements.iter().all(|existing| existing.id != element.id) {
            break;
        }
        identity_index = identity_index.wrapping_add(1);
    }
}

#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
fn insert_formula_document_element(doc: &mut InternalDocument, at: usize, mut element: InternalElement) {
    assign_unique_element_id(doc, &mut element);
    // ~keep Preserve stable element IDs while moving positional relationship endpoints with their elements.
    for relationship in &mut doc.relationships {
        if relationship.source >= at as u32 {
            relationship.source += 1;
        }
        if let crate::types::internal::RelationshipTarget::Index(target) = &mut relationship.target
            && *target >= at as u32
        {
            *target += 1;
        }
    }
    doc.elements.insert(at, element);
}

#[cfg(all(
    test,
    feature = "pdf",
    feature = "layout-detection",
    feature = "ocr",
    feature = "formula-recognition",
    feature = "tokio-runtime"
))]
pub(crate) async fn recognize_formula_regions_for_test(
    doc: &mut InternalDocument,
    formulas: &mut Vec<crate::types::Formula>,
    images: &[std::sync::Arc<image::RgbImage>],
    detections: &[crate::layout::DetectionResult],
    layout: &crate::core::config::LayoutDetectionConfig,
) {
    let context = FormulaContext {
        layout: std::borrow::Cow::Borrowed(layout),
        model: layout.formula_model,
        vlm: None,
        content: &bytes::Bytes::copy_from_slice(&[]),
        reopen: crate::pdf::native::PdfReopen::default(),
        cancel_token: None,
    };
    let mut llm_usage = Vec::new();
    let warnings =
        recognize_pdf_formula_regions(Some(&mut *doc), formulas, images, detections, &context, &mut llm_usage)
            .await
            .expect("formula recognition is not cancelled");
    crate::core::diagnostics::dedup_extend_warnings(&mut doc.processing_warnings, warnings);
}

/// `ocr.backend_options.deskew` levels the raster, and this route cannot map boxes back out of
/// the leveled frame, so a PDF extraction refuses it.
fn reject_raster_deskew(config: &ExtractionConfig) -> Result<()> {
    #[cfg(any(paddle_ocr, all(sceptre_ocr, not(target_arch = "wasm32"))))]
    if !config.effective_disable_ocr()
        && let Some(ocr) = config.ocr.as_ref()
    {
        crate::image::deskew::reject_for_pdf(ocr)?;
    }
    #[cfg(not(any(paddle_ocr, all(sceptre_ocr, not(target_arch = "wasm32")))))]
    let _ = config;
    Ok(())
}

/// Whether the caller actually asked for the recovered diagram, i.e. the
/// request's output format resolves to the `dot` renderer.
///
/// `OutputFormat::Custom` is how any renderer, built-in or registered, is
/// selected (see `plugins::registry::RendererRegistry`), so matching the
/// renderer name here is the same test `derive_extraction_result` uses to
/// decide which renderer runs — not a looser proxy for it.
#[cfg(feature = "pdf")]
fn wants_dot_output(config: &ExtractionConfig) -> bool {
    matches!(&config.output_format, crate::core::config::OutputFormat::Custom(name) if name == "dot")
}

#[cfg(feature = "pdf")]
fn inline_image_ocr_enabled(config: &ExtractionConfig) -> bool {
    !config.effective_disable_ocr()
        && config
            .pdf_options
            .as_ref()
            .is_some_and(|options| options.ocr_inline_images)
}

/// One inline image of `page` read by the backend, on more backgrounds when its transparency asks for it.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
async fn read_inline_image(
    backend: &dyn crate::plugins::OcrBackend,
    (data, page): (&bytes::Bytes, Option<u32>),
    limits: &crate::extractors::security::SecurityLimits,
    ocr_config: &crate::core::config::OcrConfig,
) -> Result<crate::types::ExtractedDocument> {
    #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
    {
        use crate::extraction::image_ocr::backgrounds;

        let reads = backgrounds::PictureReads::new(data, limits);
        let mut ocr_config = std::borrow::Cow::Borrowed(ocr_config);
        if reads.has_others() {
            backgrounds::ask_for_words(ocr_config.to_mut());
        }
        let ocr_config = ocr_config.as_ref();
        let read = |bytes: bytes::Bytes| async move { backend.process_image(&bytes, ocr_config).await };
        let mut result = reads.first(page, read).await;
        reads.add_others(&mut result, read).await;
        result
    }
    #[cfg(not(all(feature = "ocr", feature = "tokio-runtime")))]
    {
        let _ = page;
        let on_background = crate::extraction::image_decode::flatten_alpha_for_ocr(data, limits);
        backend.process_image(&on_background, ocr_config).await
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
async fn apply_inline_image_ocr(imgs: &mut [crate::types::ExtractedImage], config: &ExtractionConfig) -> Result<()> {
    let resolved_ocr_config = ocr::resolve_ocr_config(config);
    let ocr_config = resolved_ocr_config.as_ref();
    crate::plugins::ensure_ocr_backends_initialized();
    let backend = {
        let registry = crate::plugins::registry::get_ocr_backend_registry();
        registry.read().get(&ocr_config.backend)?
    };
    let mut ocr_config_with_format = ocr_config.clone();
    ocr_config_with_format.inherit_output_format(&config.output_format);
    // GH#1651: this embedded-image route never carried the caller's decode limits,
    // so every decode ran under `SecurityLimits::default()`. Conditional so a limit
    // set directly on `OcrConfig` is not replaced by `None`. ~keep
    if let Some(limits) = config.security_limits.clone() {
        ocr_config_with_format.security_limits = Some(limits);
    }
    let limits = ocr_config_with_format.security_limits.clone().unwrap_or_default();
    for img in imgs.iter_mut() {
        if config.runtime.cancel_token.as_ref().is_some_and(|t| t.is_cancelled()) {
            break;
        }
        let picture = (&img.data, img.page_number);
        match read_inline_image(backend.as_ref(), picture, &limits, &ocr_config_with_format).await {
            Ok(mut ocr_result) => {
                crate::extraction::derive::backfill_public_tables(&mut ocr_result);
                ocr_config.apply_public_element_policy(&mut ocr_result);
                img.ocr_result = Some(Box::new(ocr_result));
            }
            Err(e @ crate::XbergError::Cancelled) => return Err(e),
            Err(e) => {
                tracing::warn!(
                    page = img.page_number,
                    image_index = img.image_index,
                    error = %e.pdf_ocr_trace_category(),
                    "inline image OCR failed; image returned without OCR result"
                );
            }
        }
    }
    Ok(())
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn attach_pdf_preprocessing_metadata(
    pages: &mut Option<Vec<crate::types::PageContent>>,
    by_page: &ahash::AHashMap<u32, crate::types::ImagePreprocessingMetadata>,
) -> Option<crate::types::ImagePreprocessingMetadata> {
    if let Some(pages) = pages {
        for page in pages {
            page.image_preprocessing = by_page.get(&page.page_number).cloned();
        }
    }

    by_page
        .iter()
        .min_by_key(|(page_number, _)| *page_number)
        .map(|(_, metadata)| metadata.clone())
}

/// Attach each OCR'd page's confidence summary to its [`crate::types::PageContent`] (#1568).
///
/// `by_page` is keyed by 1-based page number and only holds pages an OCR route actually ran,
/// so a natively extracted page keeps `ocr_confidence: None` -- absence means "not OCR'd",
/// distinct from an entry whose `score` is `None` because the backend has no calibrated
/// legibility scale. Unlike `attach_pdf_preprocessing_metadata` there is no document-level
/// aggregate: averaging per-page confidences across pages OCR'd by different backends (the
/// pipeline route's stages) would compare incomparable scales. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn attach_pdf_ocr_confidence(
    pages: &mut Option<Vec<crate::types::PageContent>>,
    by_page: &ahash::AHashMap<u32, crate::types::page::PageOcrConfidence>,
) {
    if let Some(pages) = pages {
        for page in pages {
            page.ocr_confidence = by_page.get(&page.page_number).cloned();
        }
    }
}

/// Replace a page's `content` with OCR text and recompute `is_blank` from it.
///
/// With `keep_native_content`, the text layer that `content` held moves to `native_content`
/// when it is not blank and differs from the OCR text. The same rule applies on every OCR route.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn replace_page_content_with_ocr_text(page: &mut crate::types::PageContent, ocr_text: &str, keep_native_content: bool) {
    let ocr_content = crate::pdf::text::fix_pdf_control_chars(ocr_text).into_owned();
    let native = std::mem::replace(&mut page.content, ocr_content);
    let keep = keep_native_content && !native.trim().is_empty() && native != page.content;
    page.native_content = keep.then_some(native);
    page.is_blank = Some(crate::extraction::blank_detection::is_page_text_blank(&page.content));
}

/// Publish the same page bodies used to assemble the document. Restored native bodies
/// leave `native_content` unset, and only accepted reads are marked as OCR text pages (#2939).
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn replace_pages_with_ocr_page_texts(
    pages: &mut [crate::types::PageContent],
    ocr_page_texts: &[String],
    restored_page_texts: Option<&[String]>,
    keep_native_content: bool,
) -> Vec<u32> {
    let mut replaced = Vec::new();
    let page_texts = restored_page_texts.unwrap_or(ocr_page_texts);
    let count = if page_texts.len() == 1 {
        pages.len()
    } else {
        page_texts.len()
    };
    for (index, page) in pages.iter_mut().take(count).enumerate() {
        let text = page_texts.get(index).map_or("", String::as_str);
        let accepted = ocr_page_texts.get(index).is_some_and(|read| !read.trim().is_empty());
        if restored_page_texts.is_some() && !accepted {
            page.content = crate::pdf::text::fix_pdf_control_chars(text).into_owned();
            page.native_content = None;
            page.is_blank = Some(crate::extraction::blank_detection::is_page_text_blank(&page.content));
        } else {
            replace_page_content_with_ocr_text(page, text, keep_native_content);
        }
        if accepted {
            replaced.push(page.page_number);
        }
    }
    replaced
}

/// The native text of each page, from the page contents when they were built and from the page
/// boundaries otherwise; empty when neither is available.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn native_page_texts_for_restore(
    page_contents: Option<&[crate::types::PageContent]>,
    native_text: &str,
    boundaries: Option<&[crate::types::PageBoundary]>,
) -> Vec<String> {
    if let Some(pages) = page_contents {
        return pages.iter().map(|page| page.content.clone()).collect();
    }
    boundaries
        .into_iter()
        .flatten()
        .map(|boundary| {
            native_text
                .get(boundary.byte_start..boundary.byte_end)
                .unwrap_or_default()
                .to_string()
        })
        .collect()
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
type RestoredPageReads = (Vec<String>, Vec<(u32, usize)>);

/// Put the native text of every page whose forced OCR read was discarded back into the
/// whole-document output, so the document agrees with the pages (GH#3013).
///
/// The whole-document read has no text for such a page, so the document content, the structured
/// document and the page boundaries would otherwise lose it while the page keeps it. A single
/// blank read stands for the whole document and discards every page. Returns the per-page texts
/// of the restored document and the lost native glyph counts by page, or `None` when no page was
/// restored or the flat text was assembled independently of its page texts.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn restore_discarded_page_reads(
    text: &mut String,
    document: &mut Option<InternalDocument>,
    ocr_page_texts: &[String],
    native_pages: &[String],
    config: &ExtractionConfig,
) -> Option<RestoredPageReads> {
    let whole_document_blank = ocr_page_texts.len() == 1 && ocr_page_texts[0].trim().is_empty();
    if native_pages.is_empty() || (ocr_page_texts.len() != native_pages.len() && !whole_document_blank) {
        return None;
    }
    if !(whole_document_blank && text.trim().is_empty()) {
        ocr_page_body_spans(text, ocr_page_texts, config)?;
    }
    let mut reads = if whole_document_blank {
        vec![String::new(); native_pages.len()]
    } else {
        ocr_page_texts.to_vec()
    };
    let mut lost_glyphs = Vec::new();
    let mut restored = ahash::AHashMap::new();
    for (index, (read, native)) in reads.iter_mut().zip(native_pages).enumerate() {
        if read.trim().is_empty() && !native.trim().is_empty() {
            read.clone_from(native);
            let page = (index + 1) as u32;
            let lost = unmapped_glyphs::strip_native_fragment(read);
            if lost > 0 {
                lost_glyphs.push((page, lost));
            }
            restored.insert(page, read.clone());
        }
    }
    if restored.is_empty() {
        return None;
    }
    *text = ocr::join_run_pages(&reads, ocr_page_marker_format(config), 0);

    if let Some(document) = document.as_mut() {
        report_restored_native_page_failures(document, &restored);
        ocr::merge_ocr_pages_into_internal_document(document, &restored);
        // The merge writes a page's text as OCR blocks, but these pages hold native text with no
        // OCR geometry or confidence, so they must not surface as OCR elements.
        for element in &mut document.elements {
            if element.page.is_some_and(|page| restored.contains_key(&page))
                && matches!(element.kind, crate::types::internal::ElementKind::OcrText { .. })
            {
                element.kind = crate::types::internal::ElementKind::Paragraph;
            }
        }
    }

    Some((reads, lost_glyphs))
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn report_restored_native_page_failures(document: &mut InternalDocument, restored: &ahash::AHashMap<u32, String>) {
    for failure in &mut document.ocr_page_failures {
        if failure.recovered || restored.get(&failure.page).is_none_or(|text| text.trim().is_empty()) {
            continue;
        }
        failure.recovered = true;
        ocr::report_native_page_recovery(&mut document.processing_warnings, failure);
    }
}

/// Attach the OCR text page list to the selected document where its reader honors it.
///
/// `is_ocr_page_text` (#2902) treats every page of a `pdf`, `image` or `ocr` source as OCR
/// text before it looks at the list, so a list this extractor builds for such a document --
/// including the documents it builds itself, always of source format `pdf` -- could never
/// change a derived result (#3014) and is not attached. `select_pdf_document`'s Ocr arm
/// returns an adopted OCR backend document verbatim, and such a document keeps its own
/// source format (for example a plugin's `hocr` structure), which is exactly the source the
/// reader honors the list on: there the marks are attached exactly as before #3014, and
/// #2902's re-rendering re-renders the marked pages from their elements.
///
/// The marks extend any list the adopted document already carries rather than overwriting
/// it: the reader only consults membership, so the adopter's own marks stay readable beside
/// the extractor's. Both the gate and `is_ocr_page_text` read the shared
/// `source_short_circuits_ocr_page_text`, so the two cannot drift.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn attach_ocr_text_page_marks(doc: &mut InternalDocument, ocr_text_pages: Vec<u32>) {
    if !crate::extraction::derive::source_short_circuits_ocr_page_text(&doc.source_format) {
        for page in ocr_text_pages {
            if !doc.ocr_text_pages.contains(&page) {
                doc.ocr_text_pages.push(page);
            }
        }
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn automatic_unmapped_text_hints(metadata: &crate::pdf::metadata::PdfExtractionMetadata) -> Option<ocr::PageOcrHints> {
    let pages = metadata.pdf_specific.fabricated_text_pages.as_ref()?;
    (!pages.is_empty()).then(|| ocr::PageOcrHints {
        source_dpi: None,
        known_full_page_scan: false,
        single_block_pages: Some(std::sync::Arc::new(pages.iter().copied().collect())),
        native_page_layers: None,
        ..Default::default()
    })
}

/// Hints for the whole-document OCR fallback: the fabricated-text pages, plus the readable text
/// layer of each page, so a page whose OCR text is judged recognition noise keeps its layer.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn whole_document_ocr_hints(
    metadata: &crate::pdf::metadata::PdfExtractionMetadata,
    native_text: &str,
    boundaries: Option<&[crate::types::PageBoundary]>,
    config: &ExtractionConfig,
    band_kept: &[u32],
) -> Option<ocr::PageOcrHints> {
    let thresholds = config
        .ocr
        .as_ref()
        .and_then(|ocr| ocr.quality_thresholds.clone())
        .unwrap_or_default();
    let mut layers = ocr::clean_native_page_layers(native_text, boundaries.unwrap_or(&[]), None, &thresholds);
    for (page, layer) in ocr::band_layers(native_text, boundaries.unwrap_or(&[]), band_kept) {
        layers.entry(page).or_insert(layer);
    }
    let layers = (!layers.is_empty()).then(|| std::sync::Arc::new(layers));
    let mut hints = automatic_unmapped_text_hints(metadata);
    if !band_kept.is_empty() {
        hints.get_or_insert_with(Default::default).band_kept = band_kept.to_vec();
    }
    if layers.is_some() {
        hints
            .get_or_insert_with(|| ocr::PageOcrHints {
                source_dpi: None,
                known_full_page_scan: false,
                single_block_pages: None,
                native_page_layers: None,
                ..Default::default()
            })
            .native_page_layers = layers;
    }
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    if !config.requests_scanned_pages()
        && config.ocr.as_ref().is_some_and(ocr::uses_default_ocr_pipeline)
        && let Some([boundary]) = boundaries
        && boundary.page_number == 1
        && let Some(native) = native_text.get(boundary.byte_start..boundary.byte_end)
        && native.contains(unmapped_glyphs::is_lost_glyph)
    {
        hints.get_or_insert_with(Default::default).single_native_type0_page = Some(native.into());
    }
    hints
}

/// The formula model that will read the layout's formula regions: `formula_model` as configured,
/// except that `vlm` needs `ocr.vlm_config`. Disabled OCR skips only page OCR, so it does not stop
/// a formula read the user configured a VLM for. `None` without the `formula-recognition` feature.
#[cfg(feature = "layout-detection")]
pub(crate) fn formula_model_in_effect(config: &ExtractionConfig) -> Option<crate::core::config::layout::FormulaModel> {
    use crate::core::config::layout::FormulaModel;

    if !cfg!(feature = "formula-recognition") {
        return None;
    }
    match config.layout.as_ref()?.formula_model? {
        FormulaModel::Vlm => config
            .ocr
            .as_ref()
            .filter(|ocr| ocr.vlm_config.is_some())
            .map(|_| FormulaModel::Vlm),
        model => Some(model),
    }
}

/// Whether a formula model will read the layout's formula regions.
#[cfg(feature = "layout-detection")]
fn formula_model_configured(config: &ExtractionConfig) -> bool {
    formula_model_in_effect(config).is_some()
}

#[cfg(all(
    feature = "layout-detection",
    any(feature = "formula-recognition", feature = "liter-llm"),
    any(feature = "ocr", feature = "ocr-pipeline")
))]
fn native_layout_readers_configured(config: &ExtractionConfig) -> bool {
    let formula_reads = formula_model_configured(config);
    #[cfg(feature = "liter-llm")]
    let vlm_reads = region_vlm::region_plan(config).is_some();
    #[cfg(not(feature = "liter-llm"))]
    let vlm_reads = false;
    formula_reads || vlm_reads
}

/// Whether the layout rasters outlive routing: only a formula model or a VLM region reader looks
/// at them afterwards. Otherwise they would stay resident until the extraction returns (~6 MB
/// per Letter page at 150 DPI).
#[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-pipeline")))]
fn layout_rasters_read_after_routing(config: &ExtractionConfig) -> bool {
    #[cfg(any(feature = "formula-recognition", feature = "liter-llm"))]
    {
        native_layout_readers_configured(config)
    }
    #[cfg(not(any(feature = "formula-recognition", feature = "liter-llm")))]
    {
        let _ = config;
        false
    }
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
use unreadable_script::{dropped_script_warnings, every_page_dropped_script, pages_that_dropped_script};

#[cfg(all(
    any(feature = "ocr", feature = "ocr-pipeline"),
    not(all(feature = "ocr", not(target_arch = "wasm32")))
))]
fn every_page_dropped_script(_: &[u32], _: &str, _: Option<&[crate::types::PageBoundary]>, _: &[String]) -> bool {
    false
}

#[cfg(all(
    any(feature = "ocr", feature = "ocr-pipeline"),
    not(all(feature = "ocr", not(target_arch = "wasm32")))
))]
fn pages_that_dropped_script(_: &[u32], _: &str, _: Option<&[crate::types::PageBoundary]>, _: &[String]) -> Vec<u32> {
    Vec::new()
}

#[cfg(all(
    any(feature = "ocr", feature = "ocr-pipeline"),
    not(all(feature = "ocr", not(target_arch = "wasm32")))
))]
fn dropped_script_warnings(
    _: &[u32],
    _: &str,
    _: Option<&[crate::types::PageBoundary]>,
) -> Vec<crate::types::ProcessingWarning> {
    Vec::new()
}

/// Whether the targeted run's failures hand the document back to the whole-document read: any
/// page failure the run could not recover, on a page the whole read read with text. A page whose
/// script the whole read dropped (`dropped_pages`) never decides alone — a dropped page always
/// has native text, which recovers its failure first — so its conjunct is redundant through the
/// public API, but it keeps the fallback away from the pages the targeted run exists to serve.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn loses_whole_read(
    whole_read_pages: Option<&[String]>,
    failures: &[crate::types::OcrPageFailure],
    dropped_pages: &[u32],
) -> bool {
    whole_read_pages.is_some_and(|pages| {
        failures.iter().any(|failure| {
            !failure.recovered
                && !dropped_pages.contains(&failure.page)
                && failure
                    .page
                    .checked_sub(1)
                    .and_then(|index| pages.get(index as usize))
                    .is_some_and(|text| !text.trim().is_empty())
        })
    })
}

/// PDF document extractor using xberg_native_pdf.
#[cfg_attr(alef, alef(skip))]
pub struct PdfExtractor;

impl Default for PdfExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl PdfExtractor {
    pub(crate) fn new() -> Self {
        Self
    }
}

impl Plugin for PdfExtractor {
    fn name(&self) -> &str {
        "pdf-extractor"
    }

    fn version(&self) -> String {
        env!("CARGO_PKG_VERSION").to_string()
    }

    fn initialize(&self) -> Result<()> {
        Ok(())
    }

    fn shutdown(&self) -> Result<()> {
        Ok(())
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for PdfExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        crate::pdf::render::with_task_render_warnings(self.extract_core(content.into(), mime_type, config, None)).await
    }

    /// Takes the caller's shared buffer as the native document's source, so the upload is
    /// never copied; the borrowed [`extract_content`](Self::extract_content) path copies once.
    async fn extract_shared(
        &self,
        content: bytes::Bytes,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        #[cfg(feature = "tokio-runtime")]
        let source = content.as_ptr() as usize..content.as_ptr() as usize + content.len();
        let result = crate::pdf::render::with_task_render_warnings(self.extract_core(
            PdfSource::Shared(content),
            mime_type,
            config,
            None,
        ))
        .await;
        #[cfg(feature = "tokio-runtime")]
        {
            // A cached result must not pin the caller's whole buffer through an image slice.
            return result.map(|mut document| {
                detach_from_source(&mut document, &source);
                document
            });
        }
        #[cfg(not(feature = "tokio-runtime"))]
        result
    }

    #[cfg(feature = "tokio-runtime")]
    async fn extract_path(&self, path: &Path, mime_type: &str, config: &ExtractionConfig) -> Result<InternalDocument> {
        let bytes = load_pdf_source(path).await?;
        let source = bytes.as_ptr() as usize..bytes.as_ptr() as usize + bytes.len();
        #[cfg(feature = "pdf")]
        crate::pdf::native_text::set_current_pdf_path(Some(path.to_path_buf()));
        let result = crate::pdf::render::with_task_render_warnings(self.extract_core(
            PdfSource::Shared(bytes),
            mime_type,
            config,
            Some(path),
        ))
        .await;
        #[cfg(feature = "pdf")]
        crate::pdf::native_text::set_current_pdf_path(None);
        result.map(|mut document| {
            detach_from_source(&mut document, &source);
            document
        })
    }

    // PDF tables have no document total: ruled and tagged tables are each checked against
    // `max_table_cells` when they are converted.
    fn enforces_table_cell_limit(&self) -> bool {
        false
    }

    fn supported_mime_types(&self) -> &[&str] {
        &["application/pdf"]
    }

    fn builtin_kind(&self) -> BuiltinExtractor {
        BuiltinExtractor::Pdf
    }
}

#[cfg(all(feature = "pdf", feature = "layout-detection"))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl crate::core::layout_pages::LayoutPagesExtractor for PdfExtractor {
    async fn extract_with_layout_pages(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
        pages: &crate::core::layout_pages::LayoutPageSelection,
    ) -> Result<InternalDocument> {
        if config
            .pdf_options
            .as_ref()
            .is_some_and(|options| options.backend != crate::core::config::PdfBackend::Native)
        {
            return Err(crate::XbergError::validation(
                "explicit layout-page selection requires the native PDF backend".to_string(),
            ));
        }
        reject_raster_deskew(config)?;
        let content = PdfSource::Borrowed(content).into_copied();
        let native_count = native_page_count(&content, config);
        enforce_page_limit_with(&content, config, || native_count)?;
        let page_count = native_count.ok_or_else(|| {
            crate::XbergError::validation("unable to count PDF pages for explicit layout selection".to_string())
        })?;
        let result = self
            .extract_core_native_with_layout_pages(content, mime_type, config, None, Some(pages))
            .await;
        let mut document = report_cancellation(result, config)?;
        for warning in pages.warnings(page_count) {
            crate::core::diagnostics::push_warning_deduped(&mut document.processing_warnings, warning);
        }
        Ok(document)
    }
}

impl PdfExtractor {
    /// Core extraction logic shared between extract_bytes and extract_file.
    ///
    /// Accepts an optional `path` which is passed to OCR backends to allow
    /// direct document-level processing (bypassing page rendering).
    ///
    /// This is the dispatch seam for `PdfConfig::backend` (#702): the single place
    /// that routes a PDF extraction request to a backend implementation. Adding a
    /// real `PdfBackend::Pdfium` engine means adding a branch here, not touching
    /// `extract_content`/`extract_path` or any caller. The dispatch is enforced here
    /// -- in the core crate, below every binding -- rather than only in
    /// `xberg-cli`'s `ExtractionOverrides::validate`, because any caller that builds
    /// `ExtractionConfig` directly (library use, the API/MCP servers, or a language
    /// binding) sets `PdfConfig::backend` without ever going through CLI validation.
    /// Without an enforcement point here, such a caller selecting
    /// `PdfBackend::Pdfium` would have silently gotten `xberg_native_pdf` output mislabeled
    /// as pdfium.
    async fn extract_core(
        &self,
        content: PdfSource<'_>,
        mime_type: &str,
        config: &ExtractionConfig,
        path: Option<&std::path::Path>,
    ) -> Result<InternalDocument> {
        tracing::debug!(format = "pdf", size_bytes = content.len(), "extraction starting");
        reject_raster_deskew(config)?;
        #[cfg(feature = "pdf")]
        {
            if let Some(options) = config.pdf_options.as_ref() {
                options.validate()?;
            }
            let backend = config
                .pdf_options
                .as_ref()
                .map(|options| options.backend)
                .unwrap_or_default();
            let result = match backend {
                crate::core::config::PdfBackend::Native => {
                    self.extract_core_native(content, mime_type, config, path).await
                }
                crate::core::config::PdfBackend::Pdfium => {
                    self.extract_core_pdfium(&content, mime_type, config, path).await
                }
            };
            report_cancellation(result, config)
        }
        #[cfg(not(feature = "pdf"))]
        self.extract_core_native(content, mime_type, config, path).await
    }

    /// Dispatch target for `PdfBackend::Pdfium`.
    ///
    /// Without the `pdf-pdfium` Cargo feature, `pdfium-render` is not
    /// even compiled in, so this fails loudly rather than falling back to
    /// `extract_core_native`: silently reusing `xberg_native_pdf` output under a caller's
    /// `PdfBackend::Pdfium` selection would produce a document the caller believes
    /// came from pdfium, which is worse than an error.
    #[cfg(all(feature = "pdf", not(all(feature = "pdf-pdfium", not(target_arch = "wasm32")))))]
    async fn extract_core_pdfium(
        &self,
        _content: &[u8],
        _mime_type: &str,
        _config: &ExtractionConfig,
        _path: Option<&std::path::Path>,
    ) -> Result<InternalDocument> {
        let reason = if cfg!(target_arch = "wasm32") {
            "the pdfium engine is not available on wasm32 targets"
        } else {
            "this build was compiled without the 'pdf-pdfium' Cargo feature"
        };
        Err(crate::XbergError::validation(format!(
            "PDF extraction requested backend 'pdfium', but {reason}, so no pdfium extraction \
             engine is available. Use the default 'native' backend instead, or on a native \
             target rebuild with --features pdf-pdfium to enable pdfium extraction."
        )))
    }

    /// Dispatch target for `PdfBackend::Pdfium` when the `pdf-pdfium` feature is
    /// enabled (#702).
    ///
    /// Delegates to [`pdfium_engine::extract`], a deliberately smaller engine than
    /// `extract_core_native`: see that module's doc comment for exactly what it
    /// extracts and what it does not (no tables, images, annotations, form fields,
    /// embedded files, or OCR fallback). Binding to the pdfium shared library is a
    /// runtime concern -- see `pdfium_engine::bind_once` -- so this can still fail
    /// with an actionable `XbergError::MissingDependency` even though the feature
    /// compiled cleanly.
    #[cfg(all(feature = "pdf", feature = "pdf-pdfium", not(target_arch = "wasm32")))]
    async fn extract_core_pdfium(
        &self,
        content: &PdfSource<'_>,
        mime_type: &str,
        config: &ExtractionConfig,
        _path: Option<&std::path::Path>,
    ) -> Result<InternalDocument> {
        enforce_page_limit(content, config)?;
        pdfium_engine::extract(content, mime_type, config).await
    }

    /// Core extraction via the xberg_native_pdf backend.
    ///
    /// Runs text + metadata, tables, and annotation extraction through the native
    /// modules, then builds an `InternalDocument` using the same post-processing
    /// pipeline (OCR evaluation, page assembly, image extraction, bookmarks, etc.).
    #[cfg(feature = "pdf")]
    async fn extract_core_native(
        &self,
        content: PdfSource<'_>,
        mime_type: &str,
        config: &ExtractionConfig,
        path: Option<&std::path::Path>,
    ) -> Result<InternalDocument> {
        // ~keep Keep the added compatibility wrapper from doubling the native future's stack footprint.
        crate::core::runtime::pin_boxed(|| {
            self.extract_core_native_with_layout_pages(content, mime_type, config, path, None)
        })
        .await
    }

    #[cfg(feature = "pdf")]
    async fn extract_core_native_with_layout_pages(
        &self,
        content: PdfSource<'_>,
        mime_type: &str,
        config: &ExtractionConfig,
        path: Option<&std::path::Path>,
        layout_pages: Option<&crate::core::layout_pages::LayoutPageSelection>,
    ) -> Result<InternalDocument> {
        let _ = (&path, &layout_pages);

        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        let scoped_region_config = ocr::with_document_region_ocr_budget(config);
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        let config = scoped_region_config.as_ref();
        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        let scoped_vlm_config = ocr::with_document_vlm_escalation_budget(config);
        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        let config = scoped_vlm_config.as_ref();

        let content = content.into_copied();
        let preopened_native = if config
            .security_limits
            .as_ref()
            .and_then(|limits| limits.max_pages)
            .is_some()
        {
            let blocking_content = content.to_shared();
            let blocking_config = config.clone();
            Some(
                spawn_pdf_blocking(move || open_native_document_with_page_limit(blocking_content, &blocking_config))
                    .await?,
            )
        } else {
            enforce_page_limit(&content, config)?;
            None
        };

        #[cfg(all(feature = "pdf", feature = "layout-detection"))]
        #[allow(unused_mut, unused_variables)]
        let (
            mut markdown_layout_images,
            markdown_layout_results,
            markdown_layout_hints,
            mut markdown_layout_detections,
            markdown_layout_gate_decisions,
            markdown_layout_warning,
            mut markdown_layout_acceleration_override,
            markdown_layout_glyph_drop_warnings,
            mut markdown_rendered_pages,
            markdown_degraded_pages,
        ) = layout_runner::maybe_run_layout_for_markdown_with_pages(content.to_shared(), config, layout_pages).await;

        let blocking_content = content.to_shared();
        // ~keep Boxed so the ~10 KiB config is not copied with the closure through spawn_blocking's frames.
        let blocking_config = Box::new(config.clone());
        #[cfg(feature = "layout-detection")]
        let region_text_layout = layout_pages
            .filter(|pages| pages.region_text.is_some() && crate::engine::layout_region_text::capture_allowed(config))
            .zip(markdown_layout_detections.as_deref())
            .map(
                |(selection, detections)| crate::engine::layout_region_text::RegionTextLayout {
                    selection: selection.clone(),
                    detector_classes: detections
                        .iter()
                        .map(|page| page.detections.iter().map(|detection| detection.class_name).collect())
                        .collect(),
                },
            );
        let native_output = spawn_pdf_blocking(move || {
            extract_native_blocking(NativeBlockingInput {
                content: blocking_content,
                config: *blocking_config,
                #[cfg(feature = "layout-detection")]
                layout_images: markdown_layout_images,
                #[cfg(feature = "layout-detection")]
                layout_results: markdown_layout_results,
                #[cfg(feature = "layout-detection")]
                layout_hints: markdown_layout_hints,
                #[cfg(feature = "layout-detection")]
                layout_acceleration_override: markdown_layout_acceleration_override,
                #[cfg(feature = "layout-detection")]
                region_text_layout,
                preopened_native,
            })
        })
        .await?;
        #[cfg_attr(not(any(feature = "ocr", feature = "ocr-pipeline")), allow(unused_variables))]
        let content = &native_output.source;
        let bookmark_uris = native_output.bookmark_uris;
        let pdf_revisions = native_output.pdf_revisions;
        let diagrams = native_output.diagrams;
        #[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-pipeline")))]
        let mut markdown_layout_images = native_output.layout_images;
        #[cfg(all(feature = "layout-detection", not(any(feature = "ocr", feature = "ocr-pipeline"))))]
        let _markdown_layout_images = native_output.layout_images;
        #[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-pipeline")))]
        let mut markdown_layout_hints = native_output.layout_hints;
        #[cfg(all(feature = "layout-detection", not(any(feature = "ocr", feature = "ocr-pipeline"))))]
        let _markdown_layout_hints = native_output.layout_hints;
        #[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-pipeline")))]
        let mut markdown_layout_acceleration_override = native_output.layout_acceleration_override;
        #[cfg(all(feature = "layout-detection", not(any(feature = "ocr", feature = "ocr-pipeline"))))]
        let _markdown_layout_acceleration_override = native_output.layout_acceleration_override;

        #[allow(unused_variables, unused_mut)]
        let (
            mut pdf_metadata,
            native_text,
            mut tables,
            mut page_contents,
            mut boundaries,
            mut pre_rendered_doc,
            _has_font_encoding_issues,
            annotation_text_fallback,
            pdf_annotations,
            mut extracted_images,
            pdf_form_fields,
            mut pdf_extraction_warnings,
            pdf_page_labels,
            pdf_page_coordinate_frames,
            mut outlined_ocr_pages,
            hidden_form_fields,
        ) = native_output.extraction;

        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        if inline_image_ocr_enabled(config)
            && let Some(ref mut imgs) = extracted_images
            && !imgs.is_empty()
        {
            apply_inline_image_ocr(imgs, config).await?;
        }

        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        let mut routing = native_routing::OcrRoutingState::default();

        // Only formula recognition and VLM regions read the rasters on the native path.
        #[cfg(all(
            feature = "pdf",
            feature = "layout-detection",
            any(feature = "ocr", feature = "ocr-pipeline"),
            any(feature = "formula-recognition", feature = "liter-llm")
        ))]
        let mut native_only_layout_inputs = None;
        #[cfg(all(
            feature = "pdf",
            feature = "layout-detection",
            any(feature = "ocr", feature = "ocr-pipeline")
        ))]
        native_routing::withhold_unreusable_layout(
            config,
            content,
            markdown_layout_gate_decisions.as_deref(),
            markdown_layout_hints.as_deref_mut(),
            native_routing::MarkdownLayoutInputs {
                images: &mut markdown_layout_images,
                detections: &mut markdown_layout_detections,
                acceleration_override: &mut markdown_layout_acceleration_override,
                rendered_pages: &mut markdown_rendered_pages,
                degraded_pages: &markdown_degraded_pages,
                #[cfg(any(feature = "formula-recognition", feature = "liter-llm"))]
                native_only: &mut native_only_layout_inputs,
            },
        );

        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        let (mut text, extraction_method) = native_routing::route_native_text(
            &mut native_routing::OcrRouteInputs {
                content,
                config,
                path: path.filter(|_| native_output.truncated_pages.is_none()),
                layout_pages,
                pdf_metadata: &pdf_metadata,
                boundaries: boundaries.as_deref(),
                page_contents: page_contents.as_deref(),
                has_pre_rendered_doc: pre_rendered_doc.is_some(),
                outlined_ocr_pages: &mut outlined_ocr_pages,
                #[cfg(feature = "layout-detection")]
                layout: native_routing::MarkdownLayoutInputs {
                    images: &mut markdown_layout_images,
                    detections: &mut markdown_layout_detections,
                    acceleration_override: &mut markdown_layout_acceleration_override,
                    rendered_pages: &mut markdown_rendered_pages,
                    degraded_pages: &markdown_degraded_pages,
                    #[cfg(any(feature = "formula-recognition", feature = "liter-llm"))]
                    native_only: &mut native_only_layout_inputs,
                },
                #[cfg(all(feature = "layout-detection", feature = "ocr", not(target_arch = "wasm32")))]
                probe_layout_inputs: None,
            },
            &mut routing,
            native_text,
        )
        .await?;

        #[cfg(not(any(feature = "ocr", feature = "ocr-pipeline")))]
        let (mut text, extraction_method) = (native_text, ExtractionMethod::Native);

        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        if let (Some(bounds), Some(replacements), Some(documents)) = (
            boundaries.as_deref(),
            routing.results_map.as_mut(),
            routing.structured_pages.as_ref(),
        ) {
            ocr::render_mixed_plain_pages(
                extraction_method,
                &mut text,
                bounds,
                replacements,
                documents,
                &config.output_format,
            );
        }

        native_finalize::strip_native_lost_glyphs(&mut page_contents, &mut tables, &mut pre_rendered_doc);

        #[cfg(all(
            feature = "pdf",
            feature = "layout-detection",
            any(feature = "ocr", feature = "ocr-pipeline"),
            any(feature = "formula-recognition", feature = "liter-llm")
        ))]
        if let Some((images, detections, acceleration)) = native_only_layout_inputs {
            markdown_layout_images = images;
            markdown_layout_detections = detections;
            #[cfg(feature = "formula-recognition")]
            {
                markdown_layout_acceleration_override = acceleration;
            }
            #[cfg(not(feature = "formula-recognition"))]
            let _ = acceleration;
        }

        #[cfg(all(
            test,
            feature = "layout-detection",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        let held_before_release = raster_pruning_tests::real_rasters(markdown_layout_images.as_deref());
        #[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-pipeline")))]
        if !layout_rasters_read_after_routing(config) {
            markdown_layout_images.take();
        }
        #[cfg(all(
            test,
            feature = "layout-detection",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        raster_pruning_tests::record_rasters_after_routing(held_before_release, markdown_layout_images.as_deref());

        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        // Full-document OCR is authoritative for tables when it produced
        // them. The structured OCR document already contains the same table
        // values, so later document assembly must not inject them a second
        // time. ~keep
        replace_tables_with_ocr_output(&mut tables, routing.tables);

        let (images, image_fallback_warning): (
            Option<Vec<crate::types::ExtractedImage>>,
            Option<crate::types::ProcessingWarning>,
        ) = (extracted_images, None);

        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        let ocr_text_pages = native_finalize::apply_ocr_to_page_contents(
            config,
            native_finalize::OcrPageSources {
                page_texts: routing.page_texts.as_deref(),
                document_page_texts: routing.document_page_texts.as_deref(),
                results_map: routing.results_map.as_ref(),
            },
            &mut page_contents,
            &mut pdf_metadata,
        );

        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        let image_preprocessing = attach_pdf_preprocessing_metadata(&mut page_contents, &routing.preprocessing_by_page);
        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        attach_pdf_ocr_confidence(&mut page_contents, &routing.confidence_by_page);
        #[cfg(not(any(feature = "ocr", feature = "ocr-pipeline")))]
        let image_preprocessing = None;

        #[cfg_attr(not(any(feature = "ocr", feature = "ocr-pipeline")), allow(unused_variables))]
        let annotation_fallback_applied = annotation_text_fallback.is_some();
        if let Some(annotation_text_fallback) = annotation_text_fallback.as_ref() {
            extraction::apply_annotation_text_fallback(
                annotation_text_fallback,
                #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
                routing.document_page_texts.as_deref().or(routing.page_texts.as_deref()),
                #[cfg(not(any(feature = "ocr", feature = "ocr-pipeline")))]
                None,
                #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
                routing.results_map.as_ref(),
                #[cfg(not(any(feature = "ocr", feature = "ocr-pipeline")))]
                None,
                #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
                (extraction_method == ExtractionMethod::Ocr),
                #[cfg(not(any(feature = "ocr", feature = "ocr-pipeline")))]
                false,
                extraction::AnnotationFallbackTarget {
                    text: &mut text,
                    page_contents: &mut page_contents,
                    boundaries: &mut boundaries,
                    pdf_metadata: &mut pdf_metadata,
                    page_config: config.pages.as_ref(),
                },
            );
        }

        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        if extraction_method == ExtractionMethod::Mixed
            && let Some(ref accepted_pages) = routing.structured_pages
        {
            merge_mixed_ocr_tables(&mut tables, accepted_pages);
        }

        let final_pages = assign_tables_and_images_to_pages(page_contents, &tables, images.as_deref().unwrap_or(&[]));

        let pre_formatted_output: Option<String> = None;

        let used_ocr = extraction_method.used_ocr();

        // `boundaries` index the NATIVE text; on the mixed path the OCR replacements have
        // already shifted every later offset, so re-map before handing them to the document
        // selector or page tagging would attribute content to the wrong page. ~keep
        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        let mut selector_boundaries = if annotation_fallback_applied {
            boundaries.clone()
        } else {
            boundaries_for_ocr_output(
                extraction_method,
                &text,
                boundaries.as_deref(),
                routing.results_map.as_ref(),
                routing.document_page_texts.as_deref().or(routing.page_texts.as_deref()),
                config,
            )
        };
        // The whole-document OCR route cleans and counts restored native fragments before joining them. ~keep
        let lost_glyphs = if extraction_method == ExtractionMethod::Ocr {
            0
        } else {
            #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
            let page_boundaries = selector_boundaries.as_mut();
            #[cfg(not(any(feature = "ocr", feature = "ocr-pipeline")))]
            let page_boundaries = boundaries.as_mut();
            #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
            let ocr_pages: Vec<u32> = routing
                .results_map
                .iter()
                .flat_map(|replaced| replaced.keys().copied())
                .collect();
            #[cfg(not(any(feature = "ocr", feature = "ocr-pipeline")))]
            let ocr_pages: Vec<u32> = Vec::new();
            unmapped_glyphs::strip_text(&mut text, page_boundaries, &ocr_pages)
        };
        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        if let Some(ref mut page_structure) = pdf_metadata.page_structure {
            page_structure.boundaries = selector_boundaries.clone();
        }
        #[cfg(not(any(feature = "ocr", feature = "ocr-pipeline")))]
        if lost_glyphs > 0
            && let Some(ref mut page_structure) = pdf_metadata.page_structure
        {
            page_structure.boundaries = boundaries.clone();
        }
        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        let selector_replacements = routing.results_map.as_ref();
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        let filtered_replacements;
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        let selector_replacements = if routing.picture_pages.is_empty() {
            selector_replacements
        } else {
            filtered_replacements = picture_layer::unapplied_replacements(
                pre_rendered_doc.as_mut(),
                &routing.picture_pages,
                selector_replacements,
            );
            if extraction_method == ExtractionMethod::Native
                && let (Some(document), Some(unapplied)) = (pre_rendered_doc.as_mut(), filtered_replacements.as_ref())
            {
                ocr::merge_ocr_pages_into_internal_document(document, unapplied);
            }
            filtered_replacements.as_ref()
        };
        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        let (mut doc, document_origin, document_is_structured) = select_pdf_document(
            extraction_method,
            &text,
            mime_type,
            pre_rendered_doc,
            routing.internal_doc.take(),
            selector_replacements,
            routing.structured_pages.as_ref(),
            selector_boundaries.as_deref(),
            &config.output_format,
        );
        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        if extraction_method == ExtractionMethod::Mixed
            && let Some(ref accepted_pages) = routing.structured_pages
        {
            routing.elements = accepted_mixed_ocr_elements(accepted_pages);
            routing.coordinate_frames = accepted_mixed_ocr_coordinate_frames(accepted_pages);
        }
        #[cfg(not(any(feature = "ocr", feature = "ocr-pipeline")))]
        let (mut doc, document_is_structured) =
            select_native_pdf_document(&text, mime_type, pre_rendered_doc, boundaries.as_deref());
        // #1575: `doc.metadata` is fully replaced by a fresh `Metadata { .. }` literal below
        // (native/mixed extraction never populates `doc.metadata` this early, so this is a
        // no-op for them), which would otherwise discard the OCR pipeline's `psm`/`language`/
        // `tesseract_dict_invalid_word_ratio` keys set on `routing.internal_doc.metadata.additional`
        // (`extract_with_ocr_for_page`) before they ever reached a caller. Taken here and
        // merged back in after that literal is built. ~keep
        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        let ocr_backend_additional_metadata = std::mem::take(&mut doc.metadata.additional);
        if let Some(annotation_text_fallback) = annotation_text_fallback.as_ref() {
            extraction::append_annotation_fallback_elements(annotation_text_fallback, &mut doc);
        }
        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        tracing::debug!(?document_origin, document_is_structured, "selected PDF document origin");

        native_finalize::merge_document_warnings(
            &mut doc,
            config,
            native_finalize::DocumentWarningSources {
                lost_glyphs,
                pdf_extraction_warnings: &mut pdf_extraction_warnings,
                #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
                ocr_fallback_warnings: &mut routing.fallback_warnings,
                #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
                ocr_page_failures: &mut routing.page_failures,
                #[cfg(all(feature = "pdf", feature = "layout-detection"))]
                markdown_layout_warning,
                #[cfg(all(feature = "pdf", feature = "layout-detection"))]
                markdown_layout_glyph_drop_warnings,
            },
        );

        native_finalize::record_layout_gate_audit(
            &mut pdf_metadata,
            #[cfg(feature = "layout-detection")]
            markdown_layout_gate_decisions.as_deref(),
            #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
            routing.layout_gate_audit,
        );

        native_finalize::apply_document_metadata(
            &mut doc,
            config,
            native_finalize::DocumentMetadataInputs {
                pdf_metadata,
                output_format: pre_formatted_output,
                image_preprocessing,
                used_ocr,
                extraction_method,
                pdf_page_labels,
                #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
                ocr_backend_additional_metadata,
                #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
                ocr_coordinate_frames: routing.coordinate_frames,
            },
        );

        // Issue #64: surface filled field values in rendered content for
        // output shapes (Markdown/HTML/Djot) that the plain-text widget
        // splice in `native::text` never touches.
        inject_unrepresented_form_field_elements(&mut doc, &pdf_form_fields, &hidden_form_fields);
        doc.form_fields = pdf_form_fields;

        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        let allow_table_injection = (!document_is_structured
            && (config.output_format != crate::core::config::OutputFormat::Plain
                || document_origin == PdfDocumentOrigin::Ocr))
            || (document_origin == PdfDocumentOrigin::Ocr && doc.tables.is_empty());
        #[cfg(not(any(feature = "ocr", feature = "ocr-pipeline")))]
        let allow_table_injection =
            document_is_structured || config.output_format != crate::core::config::OutputFormat::Plain;
        attach_unrepresented_tables(&mut doc, tables);
        inject_unrepresented_table_elements(&mut doc, allow_table_injection);

        if let Some(imgs) = images {
            native_finalize::inject_native_image_elements(
                &mut doc,
                imgs,
                config,
                #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
                extraction_method,
                #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
                routing.results_map.as_ref(),
            );
        }

        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        native_finalize::append_ocr_page_rasters(&mut doc, routing.page_rasters, config, used_ocr, extraction_method);

        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        native_finalize::inject_ocr_image_placeholders(&mut doc, config, used_ocr);

        if let Some(warning) = image_fallback_warning {
            doc.processing_warnings.push(warning);
        }
        doc.annotations = pdf_annotations;

        native_finalize::push_link_annotation_uris(&mut doc);

        #[cfg(feature = "pdf")]
        {
            for uri in bookmark_uris {
                doc.push_uri(uri);
            }
            doc.revisions = pdf_revisions;
        }

        #[cfg(all(feature = "pdf", feature = "tokio-runtime"))]
        if native_output.may_have_embedded_files {
            native_finalize::attach_embedded_files(&mut doc, content, config).await;
        }

        native_finalize::attach_prebuilt_pages(
            &mut doc,
            config,
            final_pages,
            pdf_page_coordinate_frames,
            extraction_method,
            #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
            &ocr_text_pages,
        );

        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        if !routing.elements.is_empty() {
            doc.prebuilt_ocr_elements = Some(routing.elements);
        }

        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        if !routing.formulas.is_empty() {
            doc.formulas = routing.formulas;
        }

        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        if !routing.llm_usage.is_empty() {
            doc.llm_usage.get_or_insert_with(Vec::new).extend(routing.llm_usage);
        }

        #[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
        native_finalize::recognize_native_formulas(
            &mut doc,
            config,
            content,
            markdown_layout_images
                .as_deref()
                .zip(markdown_layout_detections.as_deref()),
            &mut routing.mixed_formula_layout_inputs,
            markdown_layout_acceleration_override.clone(),
        )
        .await?;

        doc.diagrams = diagrams;

        tracing::debug!(
            elements = doc.elements.len(),
            tables = doc.tables.len(),
            has_pages = doc.prebuilt_pages.is_some(),
            diagrams = doc.diagrams.len(),
            "InternalDocument finalized (native path)"
        );

        #[cfg(all(feature = "liter-llm", feature = "layout-detection"))]
        if native_finalize::inject_vlm_region_results(
            &mut doc,
            config,
            markdown_layout_images.as_deref(),
            markdown_layout_hints.as_deref(),
            markdown_layout_detections.as_deref(),
        )
        .await
        {
            native_finalize::reconcile_region_answer_pages(
                &mut doc,
                extraction_method,
                #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
                &ocr_text_pages,
                #[cfg(not(any(feature = "ocr", feature = "ocr-pipeline")))]
                &[],
            );
        }

        if let Some(TruncatedPages { limit, total }) = native_output.truncated_pages {
            doc.set_source_page_count(total as u32);
            doc.processing_warnings.push(prefix_warning(limit, total));
            if let Some(pages) = doc.metadata.pages.as_mut() {
                pages.total_count = total as u32;
            }
            if let Some(crate::types::FormatMetadata::Pdf(pdf)) = doc.metadata.format.as_mut() {
                pdf.page_count = Some(total as u32);
            }
        }
        native_finalize::account_document_text(&doc, config)?;
        if let Some(filter) = config.content_filter.as_ref() {
            doc.mark_retained_furniture_for_render(filter.include_headers, filter.include_footers);
        }

        #[cfg(all(
            feature = "pdf",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        {
            // A page of a mixed document that OCR did not read still prints its layer beside its
            // pictures, so the layer words go out for that document too. ~keep
            let published = match extraction_method {
                ExtractionMethod::Native => native_output.image_gap,
                _ => crate::extraction::image_ocr::pdf_gap::Published {
                    layer_words: native_output.image_gap.layer_words,
                    ..Default::default()
                },
            };
            crate::extraction::image_ocr::pdf_gap::publish(published);
        }
        Ok(doc)
    }

    /// Fallback extraction path when pdf feature is not enabled.
    #[cfg(not(feature = "pdf"))]
    async fn extract_core_native(
        &self,
        _content: PdfSource<'_>,
        mime_type: &str,
        _config: &ExtractionConfig,
        _path: Option<&std::path::Path>,
    ) -> Result<InternalDocument> {
        let doc = InternalDocument::new(mime_type);
        Ok(doc)
    }
}

#[cfg(all(
    test,
    feature = "pdf",
    feature = "ocr",
    feature = "ocr-pipeline",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]
mod inline_background_tests;
#[cfg(all(test, feature = "pdf", feature = "tokio-runtime"))]
mod source_mapping_tests;
#[cfg(all(test, feature = "pdf", feature = "tokio-runtime"))]
mod style_reading_tests;
#[cfg(test)]
mod tests;
#[cfg(all(test, feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
mod thin_layer_scan_tests;

#[cfg(all(
    test,
    feature = "pdf",
    any(feature = "ocr", feature = "ocr-pipeline", feature = "layout-detection")
))]
#[test]
fn a_reopen_of_the_source_keeps_the_limits_of_the_extraction() {
    let token = crate::cancellation::CancellationToken::new();
    token.cancel();
    let config = ExtractionConfig {
        runtime: crate::core::config::ExtractionRuntime {
            cancel_token: Some(token),
            ..Default::default()
        },
        security_limits: Some(crate::extractors::security::SecurityLimits {
            max_content_size: 1024,
            ..Default::default()
        }),
        ..Default::default()
    };

    let limits = pdf_reopen(&config).limits;

    assert_eq!(limits.max_decompressed_size, 1024);
    assert!(limits.interrupt.expect("a token installs an interrupt")());
}

#[cfg(all(test, feature = "pdf", feature = "tokio-runtime"))]
#[test]
fn recovered_catalog_without_names_keeps_attachment_compatibility() {
    use xberg_native_pdf::PdfDocument;

    let mut pdf = lopdf::Document::with_version("1.7");
    let pages =
        pdf.add_object(lopdf::dictionary! { "Type" => "Pages", "Count" => 0, "Kids" => Vec::<lopdf::Object>::new() });
    let root = pdf.add_object(lopdf::dictionary! { "Type" => "Catalog", "Pages" => pages });
    pdf.trailer.set("Root", root);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    let clean = PdfDocument::from_bytes(bytes.clone()).unwrap();
    assert!(clean.has_unrecovered_catalog());
    assert!(!may_have_embedded_files(&clean));

    let startxref = bytes
        .windows(b"startxref".len())
        .rposition(|window| window == b"startxref")
        .unwrap();
    bytes.truncate(startxref);
    let recovered = PdfDocument::from_bytes(bytes).unwrap();
    let catalog = recovered.catalog().unwrap();
    assert!(!catalog.as_dict().unwrap().contains_key("Names"));
    assert!(!recovered.has_unrecovered_catalog());
    assert!(may_have_embedded_files(&recovered));
}

#[cfg(all(test, feature = "pdf", feature = "tokio-runtime"))]
#[test]
fn name_tree_without_embedded_files_skips_attachment_parsing() {
    use lopdf::{Object, dictionary};
    use xberg_native_pdf::PdfDocument;

    let with_names = |names: Object| {
        let mut pdf = lopdf::Document::with_version("1.7");
        let pages = pdf.add_object(dictionary! { "Type" => "Pages", "Count" => 0, "Kids" => Vec::<Object>::new() });
        let names = pdf.add_object(names);
        let root = pdf.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages, "Names" => names });
        pdf.trailer.set("Root", root);
        let mut bytes = Vec::new();
        pdf.save_to(&mut bytes).unwrap();
        PdfDocument::from_bytes(bytes).unwrap()
    };

    let dests_only = with_names(Object::Dictionary(dictionary! { "Dests" => dictionary! {} }));
    assert!(dests_only.has_unrecovered_catalog());
    assert!(!may_have_embedded_files(&dests_only));

    let attachments = with_names(Object::Dictionary(dictionary! { "EmbeddedFiles" => dictionary! {} }));
    assert!(may_have_embedded_files(&attachments));

    let unreadable = with_names(Object::Integer(7));
    assert!(may_have_embedded_files(&unreadable));
}

/// One page of text whose catalog carries `/Outlines`, which sends it through the outline
/// pass, and optionally a `/Names` → `/EmbeddedFiles` tree holding `attachment`.
#[cfg(all(test, feature = "pdf", feature = "tokio-runtime"))]
fn outlined_pdf_with_attachment(attachment: Option<&[u8]>) -> Vec<u8> {
    use lopdf::{Object, Stream, dictionary};

    let mut pdf = lopdf::Document::with_version("1.7");
    let font = pdf.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" });
    let contents = pdf.add_object(Stream::new(
        dictionary! {},
        b"BT /F1 24 Tf 72 720 Td (Outlined body) Tj ET".to_vec(),
    ));
    let pages = pdf.new_object_id();
    let page = pdf.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        "Contents" => contents,
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
    });
    pdf.objects.insert(
        pages,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }),
    );
    let outlines = pdf.add_object(dictionary! { "Type" => "Outlines", "Count" => 0 });
    let mut catalog = dictionary! { "Type" => "Catalog", "Pages" => pages, "Outlines" => outlines };
    if let Some(payload) = attachment {
        let data = pdf.add_object(Stream::new(dictionary! {}, payload.to_vec()));
        let filespec = pdf.add_object(dictionary! { "EF" => dictionary! { "F" => data } });
        catalog.set(
            "Names",
            dictionary! {
                "EmbeddedFiles" => dictionary! {
                    "Names" => vec![Object::string_literal("attachment.txt"), filespec.into()],
                },
            },
        );
    }
    let root = pdf.add_object(catalog);
    pdf.trailer.set("Root", root);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    bytes
}

#[cfg(all(test, feature = "pdf", feature = "tokio-runtime"))]
#[test]
fn outlined_pdf_reports_whether_an_attachment_tree_exists() {
    let without = outlined_pdf_with_attachment(None);
    let with = outlined_pdf_with_attachment(Some(b"Attachment text"));

    let open = |bytes: Vec<u8>| xberg_native_pdf::PdfDocument::from_bytes(bytes).expect("open");
    assert!(!may_have_embedded_files(&open(without)));
    assert!(may_have_embedded_files(&open(with)));
}

#[cfg(all(test, feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[tokio::test]
async fn outlined_pdf_keeps_its_attachment_after_the_outline_pass() {
    let config = ExtractionConfig {
        use_cache: false,
        ocr_mode: crate::OcrMode::Disabled,
        ..Default::default()
    };
    let extractor = PdfExtractor::new();

    let document = extractor
        .extract_content(
            &outlined_pdf_with_attachment(Some(b"Attachment text")),
            "application/pdf",
            &config,
        )
        .await
        .unwrap();
    let [child] = document.children.as_deref().expect("the attachment must be extracted") else {
        panic!("expected one attachment, got {:?}", document.children);
    };
    assert_eq!(child.path, "attachment.txt");
    assert_eq!(child.result.content.trim(), "Attachment text");

    let document = extractor
        .extract_content(&outlined_pdf_with_attachment(None), "application/pdf", &config)
        .await
        .unwrap();
    assert!(document.children.is_none(), "{:?}", document.children);
}

/// A catalog without `/Outlines` whose only incremental update links back through `/Prev`:
/// the case the removed raw `/Prev` scan existed for, so its revision must still be reported.
#[cfg(all(test, feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[tokio::test]
async fn incremental_update_without_outline_still_reports_its_revision() {
    use lopdf::{Object, Stream, dictionary};

    let mut pdf = lopdf::Document::with_version("1.4");
    let font = pdf.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" });
    let contents = pdf.add_object(Stream::new(
        dictionary! {},
        b"BT /F1 24 Tf 72 720 Td (Revised body) Tj ET".to_vec(),
    ));
    let pages = pdf.new_object_id();
    let page = pdf.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        "Contents" => contents,
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
    });
    pdf.objects.insert(
        pages,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }),
    );
    let root = pdf.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    pdf.trailer.set("Root", root);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    assert!(memchr::memmem::find(&bytes, b"/Outlines").is_none());

    let tail = &bytes[bytes.len().saturating_sub(64)..];
    let keyword = memchr::memmem::rfind(tail, b"startxref").expect("base startxref");
    let base_xref: usize = std::str::from_utf8(&tail[keyword + b"startxref".len()..])
        .unwrap()
        .split_whitespace()
        .next()
        .and_then(|offset| offset.parse().ok())
        .expect("base xref offset");
    let added = pdf.max_id + 1;
    let added_offset = bytes.len();
    bytes.extend_from_slice(format!("{added} 0 obj\n<</Update true>>\nendobj\n").as_bytes());
    let update_xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n{added} 1\n{added_offset:010} 00000 n \n").as_bytes());
    bytes.extend_from_slice(
        format!(
            "trailer\n<</Size {} /Root {} {} R /Prev {base_xref}>>\nstartxref\n{update_xref}\n%%EOF\n",
            added + 1,
            root.0,
            root.1
        )
        .as_bytes(),
    );

    let config = ExtractionConfig {
        use_cache: false,
        ocr_mode: crate::OcrMode::Disabled,
        ..Default::default()
    };
    let document = PdfExtractor::new()
        .extract_content(&bytes, "application/pdf", &config)
        .await
        .unwrap();
    let revisions = document.revisions.expect("the incremental update must be reported");
    assert_eq!(revisions.len(), 1);
    assert_eq!(revisions[0].revision_id, format!("xref-offset-{base_xref}"));
}

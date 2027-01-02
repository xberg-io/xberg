//! PDF text extraction using the xberg_native_pdf backend.

use super::NativeDocument;
use super::span_geometry::{
    has_same_rotation, is_beside_cjk, is_horizontal_ltr, is_ltr_writing_mode, is_script_of, is_unrotated,
    script_pair_horizontally_near, upright_advance_extent, upright_cross_extent, upright_origin,
};
use crate::core::config::{ExtractionConfig, PageConfig};
use crate::pdf::error::{PdfError, Result};
use crate::pdf::metadata::PdfExtractionMetadata;
use crate::pdf::scan_detect::INVISIBLE_TEXT_MIN;
use crate::pdf::structure::constants::{COALESCE_THRESHOLD, MAX_GLYPH_JITTER_PT, MIN_DISORDER_COUNT};
use crate::pdf::structure::lines::numbers_cover_each_other;
#[cfg(feature = "html")]
use crate::pdf::text::contains_html_markup;
use crate::pdf::text::fix_pdf_control_chars;
use crate::types::{PageBoundary, PageContent, ProcessingWarning};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use xberg_native_pdf::document::{PageRotation, RawPageSpans, ReadingOrder};
use xberg_native_pdf::layout::column_tail::{
    ColumnLine, LINE_Y_TOLERANCE_PTS, closes_column_set, column_line_of, group_into_lines, line_type_size,
    spans_sorted_top_to_bottom, upright_column_extents,
};
use xberg_native_pdf::layout::{RegionClass, TextSpan, classify_region};
use xberg_native_pdf::structure::McidScope;
use xberg_native_pdf::text::complex_script_detector::{has_spaceless_script, starts_with_combining_mark};

/// Per-page fabricated-mapping character counts `(fabricated, total)`, indexed by zero-based
/// page number, gathered while the main text pass reads each page's raw `ColumnAware` spans.
///
/// `None` when the document has default-off optional-content (OCG) layers: the text pass then
/// reads layer-*filtered* spans for content assembly, which is not the same span set
/// `scan_detect::page_has_fabricated_text` grades, so provenance falls back to reading each
/// page separately for such documents rather than reporting counts that would silently change
/// `fabricated_text_pages` (issue #1744).
type PageProvenanceCounts = Option<Vec<(usize, usize)>>;

/// Complete financial body cells retained from the same raw spans used to build the page text.
pub(crate) type NativeFinancialRows = std::collections::HashMap<u32, Vec<Vec<String>>>;

#[derive(Default)]
#[cfg_attr(test, derive(Debug))]
pub(crate) struct NativeTextEvidence {
    provenance_counts: PageProvenanceCounts,
    pub(crate) financial_rows: NativeFinancialRows,
    /// What the text pass left out of the pages it read.
    pub(crate) warnings: Vec<ProcessingWarning>,
}

/// Result type for PDF text extraction with optional page tracking.
type PdfTextExtractionResult = (
    String,
    Option<Vec<PageBoundary>>,
    Option<Vec<PageContent>>,
    NativeTextEvidence,
);

// #1574: these were 0.06/0.05 through 1.1.0. `top_margin_fraction`/`bottom_margin_fraction`
// went from a dead config knob (unread before commit ddba546dca5) to an active OCR-paragraph
// filter in 1.1.0 without a changelog entry, so a default-config scan lost every page title
// that happened to sit in the top 6% band with no warning at all. Restoring 0.0 makes the
// filter opt-in: it now only runs when a caller sets a margin explicitly. ~keep
const DEFAULT_TOP_MARGIN_FRACTION: f32 = 0.0;
const DEFAULT_BOTTOM_MARGIN_FRACTION: f32 = 0.0;

/// The most characters of a piece of a word: a string that a producer placed on its own inside a word.
const MAX_PIECE_CHARS: usize = 3;
/// A page's strings are words when at least one part in this many of its characters stands in tokens
/// longer than a piece.
const MIN_LONG_TOKEN_SHARE_DIVISOR: usize = 4;

/// The furthest below the highest piece of its line that a piece can stand, in font sizes. Printed lines
/// stand at least one size apart.
const MAX_PIECE_DRIFT_IN_EM: f32 = 0.5;

/// The widest gap or overlap, in font sizes, between two pieces of one word.
const MAX_WORD_SEAM_IN_EM: f32 = 0.15;

#[derive(Debug, Clone, Copy)]
pub(crate) struct PageMarginFractions {
    pub(crate) top: f32,
    pub(crate) bottom: f32,
}

impl Default for PageMarginFractions {
    fn default() -> Self {
        Self {
            top: DEFAULT_TOP_MARGIN_FRACTION,
            bottom: DEFAULT_BOTTOM_MARGIN_FRACTION,
        }
    }
}

impl PageMarginFractions {
    pub(crate) fn from_extraction_config(config: Option<&ExtractionConfig>) -> Self {
        let defaults = Self::default();
        let top = config
            .and_then(|config| config.pdf_options.as_ref())
            .and_then(|pdf| pdf.top_margin_fraction)
            .unwrap_or(defaults.top);
        let bottom = config
            .and_then(|config| config.pdf_options.as_ref())
            .and_then(|pdf| pdf.bottom_margin_fraction)
            .unwrap_or(defaults.bottom);
        let include_headers = config
            .and_then(|config| config.content_filter.as_ref())
            .is_some_and(|filter| filter.include_headers);
        let include_footers = config
            .and_then(|config| config.content_filter.as_ref())
            .is_some_and(|filter| filter.include_footers);

        Self {
            top: if include_headers { 0.0 } else { top },
            bottom: if include_footers { 0.0 } else { bottom },
        }
    }
}

/// Result type for unified PDF text and metadata extraction.
///
/// Contains text, optional page boundaries, optional per-page content, and metadata.
pub(crate) type NativeUnifiedExtractionResult = (
    String,
    Option<Vec<PageBoundary>>,
    Option<Vec<PageContent>>,
    PdfExtractionMetadata,
    NativeTextEvidence,
);

/// The scan-grade threshold: the one a scanned-pages request names, even when a stronger
/// switch (`force_ocr`) shadows it, as the 1.x `ocr_strategy` threshold applied.
fn scan_grade_min_confidence(extraction_config: Option<&ExtractionConfig>) -> f64 {
    extraction_config
        .map(|c| c.requested_strategy_mode().effective_min_confidence())
        .unwrap_or(crate::core::config::DEFAULT_SCANNED_MIN_CONFIDENCE)
}

/// Extract text and metadata from a PDF document in a single pass.
///
/// This is the native equivalent of `extract_text_and_metadata_from_pdf_document`.
/// It extracts both text and metadata in one pass through the document.
pub(crate) fn extract_text_and_metadata(
    doc: &mut NativeDocument,
    extraction_config: Option<&ExtractionConfig>,
) -> Result<NativeUnifiedExtractionResult> {
    let page_config = extraction_config.and_then(|c| c.pages.as_ref());
    let margins = PageMarginFractions::from_extraction_config(extraction_config);
    let (text, boundaries, page_contents, evidence) = {
        let _span = tracing::debug_span!(target: "xberg::pdf", "xberg.pdf.text_pass").entered();
        extract_text_from_native_document(doc, page_config, extraction_config, margins)?
    };

    let scanned_min_confidence = scan_grade_min_confidence(extraction_config);
    let ocr_quality_thresholds = extraction_config
        .and_then(|c| c.ocr.as_ref())
        .and_then(|o| o.quality_thresholds.clone())
        .unwrap_or_default();
    let cut_short = extraction_config
        .and_then(|config| config.runtime.cancel_token.as_ref())
        .is_some_and(crate::cancellation::CancellationToken::cut_short_by_time_limit);
    // The grade feeds OCR routing and published PDF metadata. Avoid the extra page
    // pass when neither can use it, while retaining the basic metadata used internally.
    let can_route_ocr = cfg!(feature = "ocr-pipeline");
    let scan_grade_unused = extraction_config.is_some_and(|config| {
        (!can_route_ocr || config.effective_disable_ocr())
            && config.pdf_options.as_ref().is_some_and(|pdf| !pdf.extract_metadata)
    });
    let scan_grading = (!cut_short && !scan_grade_unused).then_some(super::metadata::ScanGrading {
        min_confidence: scanned_min_confidence,
        quality_thresholds: &ocr_quality_thresholds,
        provenance_counts: evidence.provenance_counts.as_deref(),
    });
    let metadata = {
        let _span = tracing::debug_span!(target: "xberg::pdf", "xberg.pdf.metadata_pass", scan_grading = scan_grading.is_some()).entered();
        super::metadata::extract_metadata_from_native_document(doc, boundaries.as_deref(), &text, scan_grading)?
    };

    Ok((text, boundaries, page_contents, metadata, evidence))
}

/// Orders one page's spans by the layout detected on it. It gets the spans after the page's
/// column repairs, told whether a repair moved any, and returns the page text with the spans in
/// the order the text holds them.
pub(crate) type LayoutOrder<'a> = dyn Fn(&[TextSpan], bool) -> (String, Vec<TextSpan>) + 'a;

/// One page read as the text pass reads it (excluded layers, repairs, captions and widget
/// values), with the spans ordered by `layout_order` when the page has one.
#[cfg(feature = "layout-detection")]
pub(crate) fn extract_layout_ordered_page_text(
    doc: &xberg_native_pdf::PdfDocument,
    page_index: usize,
    excluded_layers: &xberg_native_pdf::optional_content::ExcludedLayers,
    config: Option<&ExtractionConfig>,
    margins: PageMarginFractions,
    layout_order: Option<&LayoutOrder<'_>>,
) -> Result<String> {
    let options = NativePageTextOptions {
        config,
        margins,
        preserve_panel_rows: false,
        layout_order,
    };
    extract_one_page_text(doc, page_index, excluded_layers, options).map(|page| page.text)
}

/// Whether the text pass must hand out per-page byte offsets, independent of whether the
/// caller asked to collect `PageContent` itself.
///
/// Some OCR routes replace only *some* pages rather than the whole document, and those routes
/// need the boundaries this predicate gates:
///
/// - `force_ocr` needs the native page offsets to restore empty reads (GH#3013).
/// - `force_ocr_pages` non-empty and an `ocr` block both already required boundaries before
///   GH#1752.
/// - `ocr_near_empty_fallback == Some(true)` and `ocr_scanned_page_quality_gate == Some(true)`
///   now also require them, even without an `ocr` block. Before this widening, a caller who set
///   either flag alone got no boundaries at all: `extractors/pdf/mod.rs` skips
///   `extract_mixed_ocr_native` entirely without them, the per-page text-quality gate collapses
///   to one document-wide verdict, and a single flagged page escalates to whole-document OCR --
///   the cost inversion GH#1752 exists to fix.
///
/// Deliberately does *not* check `ocr_embedded_images` (irrelevant to page boundaries -- it
/// gates whether embedded image bytes are read, not page-text offsets) or whether an automatic
/// OCR backend is registered: being wrong in the "too eager" direction here just tracks
/// boundaries nobody ends up using, which is silent-safe, while being wrong "too narrow" is the
/// bug this function fixes. ~keep
pub(crate) fn page_boundaries_required(config: &ExtractionConfig) -> bool {
    (cfg!(feature = "ocr-pipeline") && config.ocr_mode.forces_all())
        || config.requests_ocr_pages()
        || config.ocr.is_some()
        || config.ocr_near_empty_fallback == Some(true)
        || config.ocr_scanned_page_quality_gate == Some(true)
}

#[derive(Clone, Copy, Default)]
struct NativePageTextOptions<'a> {
    /// The caller's configuration, which decides the pages that take captions.
    config: Option<&'a ExtractionConfig>,
    margins: PageMarginFractions,
    preserve_panel_rows: bool,
    layout_order: Option<&'a LayoutOrder<'a>>,
}

/// Extract text from a xberg_native_pdf document with optional page boundary tracking.
///
/// Mirrors the signature and behaviour of `extract_text_from_pdf_document`.
///
/// When `page_config` is `Some`, tracks byte offsets and optionally collects
/// per-page `PageContent` entries.
///
/// When `page_config` is `None` but `extraction_config` requires per-page boundaries, per
/// [`page_boundaries_required`], boundary tracking is enabled automatically with a default
/// `PageConfig` so that the mixed-OCR and quality-threshold codepaths receive the offsets they
/// need.
///
/// Otherwise the fast path is used (no per-page tracking).
fn extract_text_from_native_document(
    doc: &mut NativeDocument,
    page_config: Option<&PageConfig>,
    extraction_config: Option<&ExtractionConfig>,
    margins: PageMarginFractions,
) -> Result<PdfTextExtractionResult> {
    let needs_boundaries = extraction_config.is_some_and(page_boundaries_required);
    let cancel_token = extraction_config.and_then(|config| config.runtime.cancel_token.as_ref());
    let options = NativePageTextOptions {
        config: extraction_config,
        margins,
        preserve_panel_rows: extraction_config.is_some_and(|config| {
            config.output_format == crate::core::config::OutputFormat::Plain
                && !config.ocr_mode.forces_all()
                && !config.pdf_options.as_ref().is_some_and(|pdf| pdf.reading_order)
        }),
        layout_order: None,
    };

    if let Some(config) = page_config {
        extract_text_with_tracking(doc, config, options, cancel_token)
    } else if needs_boundaries {
        let default_config = PageConfig::default();
        extract_text_with_tracking(doc, &default_config, options, cancel_token)
    } else {
        extract_text_fast_path(doc, options, cancel_token)
    }
}

/// The blank line written between two pages when no page marker is configured.
///
/// `extractors::pdf::extraction::join_pages_with_boundaries` re-joins the same pages after
/// reading-order reordering and has to produce the same offsets, so it reads this rather
/// than repeating the literal. ~keep
pub(crate) const PAGE_SEPARATOR: &str = "\n\n";

struct NativePageText {
    text: String,
    provenance_counts: Option<(usize, usize)>,
    financial_rows: Option<Vec<Vec<String>>>,
    unread_form_fields: usize,
}

/// Extract and clean one page, retaining the evidence produced by the same span read.
fn extract_one_page_text(
    doc: &xberg_native_pdf::PdfDocument,
    page_index: usize,
    excluded_layers: &xberg_native_pdf::optional_content::ExcludedLayers,
    options: NativePageTextOptions,
) -> Result<NativePageText> {
    let mut page = extract_page_text_column_aware(doc, page_index, excluded_layers, options)?;
    if let std::borrow::Cow::Owned(cleaned) = apply_text_cleanup(&page.text) {
        page.text = cleaned;
    }
    Ok(page)
}

/// Extract every page's cleaned text, in page order.
///
/// Keep this pass ordered until parallel extraction is qualified across the PDF corpus.
/// GH#2429 reproduced order-dependent decoding through the shared font and Form caches.
/// The cache fixes have targeted regressions, and the parallel timing was mixed: the
/// text pass sped up on the MML book and slowed down on NIST SP 800-53r5. ~keep
///
/// Also returns each page's fabricated-mapping character counts (see [`PageProvenanceCounts`]),
/// captured from the same raw `ColumnAware` spans this loop already reads for content, so the
/// provenance pass in `pdf/scan_detect.rs` no longer has to read every page a second time
/// (issue #1744).
fn extract_all_page_texts(
    doc: &xberg_native_pdf::PdfDocument,
    options: NativePageTextOptions,
    cancel_token: Option<&crate::cancellation::CancellationToken>,
) -> Result<(Vec<String>, NativeTextEvidence)> {
    extract_page_texts_until(doc, options, cancel_token, |_| {
        cancel_token.is_some_and(crate::cancellation::CancellationToken::stop_requested)
    })
}

/// [`extract_all_page_texts`] with the stop decision injected: `stop(page_idx)` is asked before each
/// page, and a `true` ends the loop with the pages read so far.
fn extract_page_texts_until(
    doc: &xberg_native_pdf::PdfDocument,
    options: NativePageTextOptions,
    cancel_token: Option<&crate::cancellation::CancellationToken>,
    stop: impl Fn(usize) -> bool,
) -> Result<(Vec<String>, NativeTextEvidence)> {
    let page_count = doc.page_count().map_err(|e| {
        super::metadata::page_count_error(e, |e| {
            PdfError::TextExtractionFailed(format!("Failed to get page count: {}", e))
        })
    })?;

    // Issue #67: default-off optional-content (OCG/layer) groups per
    // `/OCProperties/D` (ISO 32000-1:2008 §8.11.4), matched by object identity.
    // Computed once per document; empty for the common case of no `/OCProperties`.
    let excluded_layers = xberg_native_pdf::optional_content::compute_default_off_layers(doc);
    let mut evidence = NativeTextEvidence {
        provenance_counts: excluded_layers.is_empty().then(|| Vec::with_capacity(page_count)),
        ..Default::default()
    };

    let _page_loop = cancel_token.map(crate::cancellation::CancellationToken::enter_page_loop);
    let mut texts = Vec::with_capacity(page_count);
    for page_idx in 0..page_count {
        if cancel_token.is_some_and(crate::cancellation::CancellationToken::is_cancelled) {
            return Err(PdfError::Cancelled);
        }
        // The extraction time limit asks for the pages read so far instead of a failure.
        if stop(page_idx) {
            if let Some(token) = cancel_token {
                token.note_unread_page((page_idx + 1) as u32);
            }
            // Every later stage indexes pages by the document's page count, so the unread pages
            // stay in place as empty pages; the stop warning names the first of them.
            texts.resize(page_count, String::new());
            if let Some(collected) = evidence.provenance_counts.as_mut() {
                collected.resize(page_count, (0, 0));
            }
            break;
        }
        let page = {
            let _span =
                tracing::trace_span!(target: "xberg::pdf", "xberg.pdf.text_pass_page", page_index = page_idx).entered();
            extract_one_page_text(doc, page_idx, &excluded_layers, options)?
        };
        #[cfg(test)]
        hold_after_marked_page(&page.text, cancel_token, || stop(page_idx + 1));
        texts.push(page.text);
        if let Some(collected) = evidence.provenance_counts.as_mut() {
            collected.push(
                page.provenance_counts
                    .expect("extract_one_page_text must report provenance counts when no layers are excluded"),
            );
        }
        if let Some(rows) = page.financial_rows {
            evidence.financial_rows.insert((page_idx + 1) as u32, rows);
        }
        if page.unread_form_fields > 0 {
            evidence.warnings.push(ProcessingWarning {
                source: Cow::Borrowed("pdf_forms"),
                message: Cow::Owned(format!(
                    "page {}: {} form field values past the limit of {} were left out of the page text",
                    page_idx + 1,
                    page.unread_form_fields,
                    widget_values::MAX_WIDGETS_PER_PAGE
                )),
            });
        }
    }

    Ok((texts, evidence))
}

/// A page carrying this token holds the text loop after it until the loop is asked to stop, so a
/// test can end the extraction time limit while the loop is still running.
#[cfg(test)]
const HOLD_PAGE_LOOP_MARKER: &str = "HOLDLOOP3029";

/// Set while a marked page holds the loop. The tests that read it run one at a time.
#[cfg(test)]
static PAGE_LOOP_HELD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
fn hold_after_marked_page(
    text: &str,
    cancel_token: Option<&crate::cancellation::CancellationToken>,
    stop_next: impl Fn() -> bool,
) {
    const FAILSAFE: std::time::Duration = std::time::Duration::from_secs(60);
    const POLL: std::time::Duration = std::time::Duration::from_millis(5);
    if !text.contains(HOLD_PAGE_LOOP_MARKER) {
        return;
    }
    PAGE_LOOP_HELD.store(true, std::sync::atomic::Ordering::SeqCst);
    let started = web_time::Instant::now();
    while !stop_next()
        && !cancel_token.is_some_and(crate::cancellation::CancellationToken::is_cancelled)
        && started.elapsed() < FAILSAFE
    {
        std::thread::sleep(POLL);
    }
}

/// Fast path: extract text without page tracking.
///
/// Extracts every page through [`extract_all_page_texts`], then concatenates the
/// pages in order into a single string.
fn extract_text_fast_path(
    doc: &NativeDocument,
    options: NativePageTextOptions,
    cancel_token: Option<&crate::cancellation::CancellationToken>,
) -> Result<PdfTextExtractionResult> {
    let (page_texts, evidence) = extract_all_page_texts(&doc.doc, options, cancel_token)?;

    let separators = page_texts.len().saturating_sub(1) * PAGE_SEPARATOR.len();
    let mut content = String::with_capacity(page_texts.iter().map(String::len).sum::<usize>() + separators);

    for (page_idx, page_text) in page_texts.iter().enumerate() {
        if page_idx > 0 {
            content.push_str(PAGE_SEPARATOR);
        }
        content.push_str(page_text);
    }

    Ok((content, None, None, evidence))
}

/// Extract text with page boundary and content tracking.
///
/// Mirrors `extract_text_lazy_with_tracking`: tracks byte
/// offsets for each page, optionally collects per-page `PageContent`, and inserts
/// page markers when configured.
fn extract_text_with_tracking(
    doc: &NativeDocument,
    config: &PageConfig,
    options: NativePageTextOptions,
    cancel_token: Option<&crate::cancellation::CancellationToken>,
) -> Result<PdfTextExtractionResult> {
    let (page_texts, evidence) = extract_all_page_texts(&doc.doc, options, cancel_token)?;
    let page_count = page_texts.len();
    let first_unread = cancel_token
        .and_then(crate::cancellation::CancellationToken::first_unread_page)
        .map(|page| page as usize);

    let markers: Vec<String> = if config.insert_page_markers {
        (1..=page_count)
            .map(|page_number| config.marker_format.replace("{page_num}", &page_number.to_string()))
            .collect()
    } else {
        Vec::new()
    };

    let separators: usize = if config.insert_page_markers {
        markers.iter().map(String::len).sum()
    } else {
        page_count.saturating_sub(1) * PAGE_SEPARATOR.len()
    };

    let mut content = String::with_capacity(page_texts.iter().map(String::len).sum::<usize>() + separators);
    let mut boundaries = Vec::with_capacity(page_count);
    let mut page_contents = if config.extract_pages {
        Some(Vec::with_capacity(page_count))
    } else {
        None
    };

    for (page_idx, cleaned) in page_texts.into_iter().enumerate() {
        let page_number = page_idx + 1;

        if config.insert_page_markers {
            content.push_str(&markers[page_idx]);
        } else if page_idx > 0 {
            content.push_str(PAGE_SEPARATOR);
        }

        let byte_start = content.len();
        content.push_str(&cleaned);
        let byte_end = content.len();

        boundaries.push(PageBoundary {
            byte_start,
            byte_end,
            page_number: page_number as u32,
        });

        if let Some(ref mut pages) = page_contents {
            let unread = first_unread.is_some_and(|first| page_number >= first);
            let is_blank = (!unread).then(|| crate::extraction::blank_detection::is_page_text_blank(&cleaned));
            pages.push(PageContent {
                page_number: page_number as u32,
                content: cleaned,
                tables: Vec::new(),
                image_indices: Vec::new(),
                image_preprocessing: None,
                hierarchy: None,
                is_blank,
                layout_regions: Vec::new(),
                speaker_notes: None,
                section_name: None,
                sheet_name: None,
                ocr_confidence: None,
                native_content: None,
                geometry: None,
                viewports: Vec::new(),
            });
        }
    }

    Ok((content, Some(boundaries), page_contents, evidence))
}

/// Collect Widget annotation field values for the given page, sorted top-to-bottom.
///
/// Returns `(mid_y_pdf, value_text)` pairs. `mid_y_pdf` is the vertical midpoint of
/// the Widget's bounding rectangle in PDF page coordinates (Y=0 at bottom of page,
/// higher values are higher on the page). The list is sorted descending by Y so that
/// entries nearer the top of the page come first, preserving visual reading order when
/// the values are appended to the assembled span text.
///
/// Empty values and annotations without a `/V` entry are excluded. This function is
/// intentionally infallible: a failed `get_annotations` call is logged at DEBUG level
/// and returns an empty list so that the rest of the extraction path is unaffected.
fn collect_widget_field_values(
    doc: &xberg_native_pdf::PdfDocument,
    page_index: usize,
    excluded_layers: &xberg_native_pdf::optional_content::ExcludedLayers,
) -> Vec<(f64, String)> {
    let annotations = match doc.get_annotations(page_index) {
        Ok(a) => a,
        Err(e) => {
            tracing::debug!(
                page = page_index,
                "xberg_native_pdf: could not read annotations for widget values: {e}"
            );
            return Vec::new();
        }
    };

    let mut widgets: Vec<(f64, String)> = annotations
        .into_iter()
        .filter(|a| a.subtype_enum == xberg_native_pdf::AnnotationSubtype::Widget)
        .filter(|a| {
            // A Widget is a standard annotation type, so `Invisible` does not hide it;
            // `Hidden` and `NoView` still do (ISO 32000-1 Table 165). ~keep
            !a.flags.is_hidden() && !a.flags.contains(xberg_native_pdf::AnnotationFlags::NO_VIEW)
        })
        .filter(|a| {
            !a.raw_dict.as_ref().and_then(|dict| dict.get("OC")).is_some_and(|oc| {
                xberg_native_pdf::optional_content::annotation_is_excluded_in(oc, doc, excluded_layers)
            })
        })
        .filter_map(|a| {
            let value = a.field_value?.trim().to_string();
            if value.is_empty() {
                return None;
            }
            let mid_y = a.rect.map_or(f64::NEG_INFINITY, |r| (r[1] + r[3]) / 2.0);
            Some((mid_y, value))
        })
        .collect();

    widgets.sort_by(|a, b| b.0.total_cmp(&a.0));
    widgets
}

/// Returns true when `spans` exhibits the glyph-fragmentation signature (issue #962).
///
/// See `crate::pdf::structure::constants` for the threshold values and their justification.
///
/// xberg_native_pdf's ColumnAware reading order groups all spans at one y-level before moving
/// to the next. For Word-exported PDFs where each glyph has its own BT…ET block with a
/// sinusoidal y-jitter, this produces groups ordered by y-level rather than by reading
/// order: "et" (y=703) appears before "H" (y=700) even though "H" comes first visually.
///
/// Two-part signature:
/// 1. Both spans are short (≤ 3 chars): per-glyph BT/ET always produces single-character
///    spans; multi-character spans are word-level and cannot be glyph artifacts.
/// 2. The spans are on the same visual line (y-gap ≤ MAX_GLYPH_JITTER_PT when heights
///    are zero, or < half the measured height otherwise) yet the x-coordinate resets
///    significantly leftward — indicating a new y-group started mid-reading-order.
///
/// ≥ MIN_DISORDER_COUNT such events means position-based reconstruction is needed, unless most of the
/// page is turned: see `is_mostly_turned`.
fn is_fragmented_span_list(spans: &[xberg_native_pdf::layout::TextSpan]) -> bool {
    if is_mostly_turned(spans) {
        return false;
    }

    let mut disorder_count = 0;
    for window in spans.windows(2) {
        let prev = &window[0];
        let cur = &window[1];

        if prev.text.chars().count() > MAX_PIECE_CHARS || cur.text.chars().count() > MAX_PIECE_CHARS {
            continue;
        }
        if !is_unrotated(prev)
            || !is_unrotated(cur)
            || (is_script_of(prev, cur) && script_pair_horizontally_near(prev, cur))
            || (is_script_of(cur, prev) && script_pair_horizontally_near(cur, prev))
        {
            continue;
        }

        let y_gap = (prev.reading_order_y() - cur.reading_order_y()).abs();

        let eff_height = prev.reading_order_height().max(cur.reading_order_height());
        let same_line = if eff_height > 0.0 {
            y_gap < eff_height * 0.5
        } else {
            y_gap <= MAX_GLYPH_JITTER_PT
        };

        if same_line && cur.bbox.x < prev.bbox.x - prev.font_size {
            disorder_count += 1;
            if disorder_count >= MIN_DISORDER_COUNT {
                return true;
            }
        }
    }
    false
}

/// Fewest turned strings that read as the labels of a map; a stamp in the margin is one or two.
const MIN_TURNED_LABELS: usize = 3;
/// Most level characters to one turned character on a map. The turned axis titles of the figures in an
/// article are a far smaller part of its page.
const MAX_LEVEL_TO_TURNED: usize = 5;

/// Whether more of the page's characters are turned than level. The disorder count reads level
/// pieces only: it says nothing about the turned strings, and a level text block beside several
/// turned labels is no evidence for it, so such a page keeps the order it was extracted in (#5117). ~keep
fn is_mostly_turned(spans: &[xberg_native_pdf::layout::TextSpan]) -> bool {
    let (mut level, mut level_pieces, mut turned, mut labels) = (0, 0, 0, 0);
    for span in spans {
        let ink = span.text.chars().filter(|c| !c.is_whitespace()).count();
        if !is_unrotated(span) {
            turned += ink;
            labels += usize::from(ink > 0);
        } else {
            level += ink;
            if span.text.chars().count() <= MAX_PIECE_CHARS {
                level_pieces += ink;
            }
        }
    }
    turned > level || (labels >= MIN_TURNED_LABELS && turned > level_pieces && turned * MAX_LEVEL_TO_TURNED >= level)
}

/// Whether the strings of a page are words. A producer that places each glyph or letter group on its
/// own writes pieces of words, and hardly any token of such a page is longer than a piece; in prose
/// most letters stand in longer words. The count is by token, because the span assembler joins level
/// pieces across a word space. ~keep
fn strings_are_words(spans: &[xberg_native_pdf::layout::TextSpan]) -> bool {
    let (mut long, mut all) = (0, 0);
    for token in spans.iter().flat_map(|span| span.text.split_whitespace()) {
        let length = token.chars().count();
        all += length;
        if length > MAX_PIECE_CHARS {
            long += length;
        }
    }
    long * MIN_LONG_TOKEN_SHARE_DIVISOR >= all
}

/// Puts the pieces of words of one printed line on one baseline, on a page that the plain pass rebuilds
/// from positions. A producer that places each piece on its own can leave them a few points apart, and
/// the structured path reads such a step as a new line. A page whose strings are words is left alone:
/// there the step tells two strings that touch apart. So is a line without a word whose own pieces step: two
/// rows of a formula or of two columns can stand a few points apart too. The line takes the baseline that holds most of its
/// characters: a raised run of the same size comes down to it and does not lift the line away from its
/// scripts. A script moves with its base, because its height above the base makes it a power or an index.
pub(super) fn level_uneven_pieces(spans: &mut [xberg_native_pdf::layout::TextSpan]) {
    if !is_fragmented_span_list(spans) || strings_are_words(spans) {
        return;
    }
    let bases = script_bases(spans);
    let heights: Vec<f32> = spans.iter().map(|span| span.bbox.y).collect();
    let mut order: Vec<usize> = (0..spans.len())
        .filter(|&index| spans[index].wmode == 0 && is_unrotated(&spans[index]) && bases[index].is_none())
        .collect();
    order.sort_by(|&a, &b| {
        let by_size = spans[a].font_size.total_cmp(&spans[b].font_size);
        by_size.then_with(|| spans[b].bbox.y.total_cmp(&spans[a].bbox.y))
    });
    let mut start = 0;
    while let Some(&highest) = order.get(start) {
        let (size, top) = (spans[highest].font_size, spans[highest].bbox.y);
        let length = order[start..]
            .iter()
            .take_while(|&&index| {
                spans[index].font_size == size && top - spans[index].bbox.y <= size * MAX_PIECE_DRIFT_IN_EM
            })
            .count()
            .max(1);
        let line = &order[start..start + length];
        start += length;
        if !has_a_stepped_word(spans, line) {
            continue;
        }
        let baseline = commonest_baseline(spans, line);
        for &index in line {
            spans[index].bbox.y = baseline;
        }
    }
    // Largest first, so that the script of a script follows a base that has already moved. ~keep
    let mut scripts: Vec<(usize, usize)> = (0..spans.len())
        .filter_map(|index| Some((index, bases[index]?)))
        .collect();
    scripts.sort_by(|a, b| spans[b.0].font_size.total_cmp(&spans[a.0].font_size));
    for (index, base) in scripts {
        spans[index].bbox.y += spans[base].bbox.y - heights[base];
    }
}

/// Whether two pieces of `line` that touch inside a word stand at different heights.
fn has_a_stepped_word(spans: &[xberg_native_pdf::layout::TextSpan], line: &[usize]) -> bool {
    let mut along: Vec<&TextSpan> = line.iter().map(|&index| &spans[index]).collect();
    along.sort_by(|a, b| a.bbox.x.total_cmp(&b.bbox.x));
    along.windows(2).any(|pair| {
        let gap = pair[1].bbox.x - pair[0].bbox.right();
        pair[0].bbox.y != pair[1].bbox.y
            && gap.abs() <= pair[1].font_size * MAX_WORD_SEAM_IN_EM
            && pair[0].text.ends_with(char::is_alphabetic)
            && pair[1].text.starts_with(char::is_alphabetic)
    })
}

/// For each level string that is set as a script beside a larger one on its line, that larger string: the
/// one nearest to it along the line.
fn script_bases(spans: &[xberg_native_pdf::layout::TextSpan]) -> Vec<Option<usize>> {
    let mut by_height: Vec<usize> = (0..spans.len())
        .filter(|&index| spans[index].wmode == 0 && is_unrotated(&spans[index]))
        .collect();
    by_height.sort_by(|&a, &b| spans[a].bbox.y.total_cmp(&spans[b].bbox.y));
    let mut nearest: Vec<Option<(f32, usize)>> = vec![None; spans.len()];
    for &position in &by_height {
        let base = &spans[position];
        let first = by_height.partition_point(|&index| spans[index].bbox.y <= base.bbox.y - base.font_size);
        for &index in by_height[first..]
            .iter()
            .take_while(|&&index| spans[index].bbox.y < base.bbox.y + base.font_size)
        {
            let script = &spans[index];
            if !is_script_of(base, script) || !script_pair_horizontally_near(base, script) {
                continue;
            }
            let after = (script.bbox.x - base.bbox.right()).abs();
            let before = (base.bbox.x - script.bbox.right()).abs();
            let distance = after.min(before);
            if nearest[index].is_none_or(|(least, _)| distance < least) {
                nearest[index] = Some((distance, position));
            }
        }
    }
    nearest.into_iter().map(|base| base.map(|(_, base)| base)).collect()
}

/// The baseline that holds most characters of `line`, whose runs are ordered from the highest down; the
/// highest of those that hold equally many.
fn commonest_baseline(spans: &[xberg_native_pdf::layout::TextSpan], line: &[usize]) -> f32 {
    let mut best = (0, spans[line[0]].bbox.y);
    for runs in line.chunk_by(|&a, &b| spans[a].bbox.y == spans[b].bbox.y) {
        let characters: usize = runs.iter().map(|&index| spans[index].text.chars().count()).sum();
        if characters > best.0 {
            best = (characters, spans[runs[0]].bbox.y);
        }
    }
    best.1
}

/// A glyph-fragmented page's text, rebuilt from span positions with its line-wrap hyphens
/// rejoined as every other plain page's are.
fn fragmented_page_text(spans: &[xberg_native_pdf::layout::TextSpan]) -> String {
    line_wrap_hyphens::rejoin_line_wrap_hyphens(rebuild_text_from_fragmented_spans(spans))
}

/// The text of a scan's invisible layer whose strings are words at boxes that an OCR engine measured.
/// The strings of one printed line stand on slightly different baselines, and each seam is a word
/// gap (#4803).
fn scan_layer_text(spans: &[xberg_native_pdf::layout::TextSpan]) -> String {
    line_wrap_hyphens::rejoin_line_wrap_hyphens(rebuild_lines(spans, true))
}

/// The text of a page whose lines [`scan_layer_text`] rebuilds, with the stacked cells of neighbouring rows
/// joined as they were before #6187; `None` for any other page. The thresholds that tell a junk layer from a
/// good one were measured on that text. ~keep
#[cfg(ocr_native)]
pub(crate) fn scan_layer_text_with_joined_cells(
    doc: &xberg_native_pdf::PdfDocument,
    page_index: usize,
) -> Option<String> {
    let spans = doc
        .extract_spans_with_reading_order(page_index, ReadingOrder::ColumnAware)
        .ok()?;
    is_scan_word_layer(doc, page_index, &spans)
        .then(|| line_wrap_hyphens::rejoin_line_wrap_hyphens(rebuild_lines_with(&spans, true, false)))
}

/// Whether the page's lines are rebuilt from the word strings of an invisible text layer. ~keep
fn is_scan_word_layer(doc: &xberg_native_pdf::PdfDocument, page_index: usize, spans: &[TextSpan]) -> bool {
    is_fragmented_span_list(spans)
        && strings_are_words(spans)
        && doc.text_layer_invisible_ratio(page_index) >= INVISIBLE_TEXT_MIN
}

/// Rebuild readable text from a glyph-fragmented span list (issue #962).
///
/// Algorithm:
/// 1. Sort spans by y-descending (top-of-page first in PDF coordinates).
/// 2. Group by chained y-proximity: consecutive spans within COALESCE_THRESHOLD pt
///    of the previous span belong to the same visual line.
/// 3. Within each group sort by x-ascending (left-to-right reading order).
/// 4. Concatenate. See `push_rebuild_seam` for the separator of each seam.
fn rebuild_text_from_fragmented_spans(spans: &[xberg_native_pdf::layout::TextSpan]) -> String {
    rebuild_lines(spans, false)
}

/// The rebuild with the kind of the page given: `between_words` puts a space at each seam that no
/// exception holds; without it every seam is judged by its gap. Page x and y are not the reading
/// order of a turned string, so those follow the level lines: see `append_turned_lines`.
fn rebuild_lines(spans: &[xberg_native_pdf::layout::TextSpan], between_words: bool) -> String {
    rebuild_lines_with(spans, between_words, true)
}

fn rebuild_lines_with(spans: &[TextSpan], between_words: bool, stacked_cells_apart: bool) -> String {
    if spans.is_empty() {
        return String::new();
    }

    let notes = numeric_notes(spans);
    let (mut sorted, turned): (Vec<&TextSpan>, Vec<&TextSpan>) = spans.iter().partition(|span| is_unrotated(span));
    xberg_native_pdf::layout::column_tail::sort_by_exact_y_reading_order(
        &mut sorted,
        |span| span.reading_order_y(),
        |span| span.bbox.x,
        |span| span.wmode != 0,
        |span| !span.text.trim().is_empty(),
    );

    let mut groups: Vec<Vec<&xberg_native_pdf::layout::TextSpan>> = Vec::new();
    for span in sorted {
        let belongs = groups.last().is_some_and(|g| {
            let prev_y = g.last().unwrap().reading_order_y();
            (span.reading_order_y() - prev_y).abs() <= COALESCE_THRESHOLD
        });
        if belongs {
            groups.last_mut().unwrap().push(span);
        } else {
            groups.push(vec![span]);
        }
    }

    let seams = SeamRules {
        between_words,
        stacked_cells_apart,
    };
    let mut result = String::new();
    let mut first_line = true;
    for group in &mut groups {
        xberg_native_pdf::layout::column_tail::sort_row_reading_order(
            group,
            |span| span.reading_order_y(),
            |span| span.bbox.x,
            |span| span.wmode != 0,
            |span| !span.text.trim().is_empty(),
        );
        let recovered = between_words.then(|| scan_grid_rows::repair_word_rows(group)).flatten();
        let lines = recovered.as_deref().unwrap_or_else(|| std::slice::from_ref(group));
        for line in lines {
            if !first_line {
                result.push('\n');
            }
            first_line = false;
            append_rebuilt_line(&mut result, line, &seams, recovered.is_some(), &notes);
        }
    }
    append_turned_lines(&mut result, turned, between_words);
    result
}

fn append_rebuilt_line(
    result: &mut String,
    line: &[&TextSpan],
    rules: &SeamRules,
    recovered_grid_row: bool,
    notes: &HashMap<&str, &TextSpan>,
) {
    let font_size = line.iter().map(|span| span.font_size).fold(0.0_f32, f32::max);
    let line_space_threshold = font_size * 0.5;
    let mut previous: Option<&TextSpan> = None;
    for (index, &span) in line.iter().enumerate() {
        if let Some(prev) = previous {
            let seam = Seam {
                gap: span.bbox.x - (prev.bbox.x + prev.bbox.width),
                line_space_threshold,
                script_boundary: needs_numeric_script_boundary(prev, span, notes, line.get(index + 1).copied()),
                between_words: rules.between_words,
                stacked_cells_apart: rules.stacked_cells_apart,
            };
            // The recovered row has already proved that these decimal cells are distinct.
            if recovered_grid_row && scan_decimal_literal(prev.text.trim()) && scan_decimal_literal(span.text.trim()) {
                if !prev.text.ends_with(char::is_whitespace) && !span.text.starts_with(char::is_whitespace) {
                    result.push(' ');
                }
            } else {
                push_rebuild_seam(result, prev, span, &seam);
            }
        }
        result.push_str(&span.text);
        previous = Some(span);
    }
}

/// Writes the turned strings of a rebuilt page. Strings share a line only when they have one
/// rotation and one baseline in their own frame, and stand within one font size of each other
/// along it, so two labels that are apart never run together.
fn append_turned_lines(result: &mut String, mut turned: Vec<&TextSpan>, between_words: bool) {
    turned.sort_by(|a, b| {
        let by_rotation = a.rotation_degrees.total_cmp(&b.rotation_degrees);
        by_rotation.then_with(|| upright_origin(b).1.total_cmp(&upright_origin(a).1))
    });
    let same_baseline = |a: &&TextSpan, b: &&TextSpan| {
        has_same_rotation(a, b) && (upright_origin(a).1 - upright_origin(b).1).abs() <= COALESCE_THRESHOLD
    };
    for line in turned.chunk_by_mut(same_baseline) {
        line.sort_by(|a, b| upright_origin(a).0.total_cmp(&upright_origin(b).0));
        let mut previous: Option<&TextSpan> = None;
        for &span in line.iter() {
            let font_size = previous.map_or(span.font_size, |prev| prev.font_size.max(span.font_size));
            let neighbour = previous
                .map(|prev| (prev, upright_advance_extent(span).0 - upright_advance_extent(prev).1))
                .filter(|(_, gap)| gap.abs() <= font_size);
            if let Some((prev, gap)) = neighbour {
                let seam = Seam {
                    gap,
                    line_space_threshold: font_size * 0.5,
                    script_boundary: false,
                    between_words,
                    stacked_cells_apart: true,
                };
                push_rebuild_seam(result, prev, span, &seam);
            } else if !result.is_empty() {
                result.push('\n');
            }
            result.push_str(&span.text);
            previous = Some(span);
        }
    }
}

/// How a rebuild treats every seam of its page.
struct SeamRules {
    between_words: bool,
    stacked_cells_apart: bool,
}

/// What one seam of the fragmented rebuild needs beside its two spans.
struct Seam {
    gap: f32,
    /// Half the largest font size of the line.
    line_space_threshold: f32,
    script_boundary: bool,
    /// The strings of the page are words, so a seam is a word gap unless an exception holds.
    between_words: bool,
    /// Two numbers that cover each other are two cells. Only the text that judges a layer joins them.
    stacked_cells_apart: bool,
}

/// Writes the separator of one seam of the fragmented rebuild.
///
/// Between pieces of words, a gap wider than the right span's own test is a space. A script on its
/// symbol needs a gap wider than the line's test.
///
/// Between words, the seam gets a space whatever the gap, except inside a number, in a script written
/// without spaces, before a combining mark and at a punctuation mark that attaches: there the right
/// span's test decides.
///
/// In both, a seam beside a vertical-writing span is a word space, a CJK seam needs a gap wider than
/// the line's test, and a space glyph at the seam already marks the gap. ~keep
fn push_rebuild_seam(result: &mut String, prev: &TextSpan, span: &TextSpan, seam: &Seam) {
    if prev.wmode != 0 || span.wmode != 0 {
        if !result.ends_with(char::is_whitespace) && !span.text.starts_with(char::is_whitespace) {
            result.push(' ');
        }
    } else if seam.script_boundary {
        result.push(' ');
    } else if is_beside_cjk(prev, span) || (!seam.between_words && is_script_of(prev, span)) {
        if seam.gap > seam.line_space_threshold {
            result.push(' ');
        }
    } else if !result.ends_with(char::is_whitespace) && !span.text.starts_with(char::is_whitespace) {
        if !seam.between_words
            || continues_a_word(prev, span)
            || ((continues_a_number(prev, span) || attaches_punctuation(prev, span))
                && !are_stacked_scan_numbers(prev, span, seam))
        {
            append_visual_word_gap(result, seam.gap, span.font_size);
        } else {
            result.push(' ');
        }
    }
}

/// Whether a seam has a closing mark on its right, an opening mark on its left, or a straight quote,
/// hyphen or slash on either side. An OCR layer can hold such a mark as a string of its own, which
/// stays on its word unless the gap is wide. ~keep
fn attaches_punctuation(prev: &TextSpan, span: &TextSpan) -> bool {
    const EITHER_SIDE: [char; 5] = ['"', '\'', '-', '\u{2010}', '/'];
    span.text.starts_with([
        ',', '.', ';', ':', '!', '?', ')', ']', '}', '\u{201D}', '\u{2019}', '\u{BB}',
    ]) || prev.text.ends_with(['(', '[', '{', '\u{201C}', '\u{2018}', '\u{AB}'])
        || span.text.starts_with(EITHER_SIDE)
        || prev.text.ends_with(EITHER_SIDE)
}

/// Whether the right span of a seam can continue the word of the left one: either side of the seam
/// is in a script written without spaces, such as Thai, or the right span starts with a combining
/// mark. ~keep
fn continues_a_word(prev: &TextSpan, span: &TextSpan) -> bool {
    let is_spaceless = |c: char| has_spaceless_script(c.encode_utf8(&mut [0; 4]));
    prev.text.chars().next_back().is_some_and(is_spaceless)
        || span.text.chars().next().is_some_and(is_spaceless)
        || starts_with_combining_mark(&span.text)
}

/// Neighbouring columns can link distinct physical baselines into one reconstructed OCR row. Two numbers
/// of one column then meet at a seam, and neither continues the other. Two plain decimals on distinct
/// baselines are two cells at any overlap; other numbers, such as `3. 562` and `3, 573`, must cover each
/// other ([`numbers_cover_each_other`]). ~keep
fn are_stacked_scan_numbers(left: &TextSpan, right: &TextSpan, seam: &Seam) -> bool {
    let gap = seam.gap;
    if gap >= 0.0 || !is_horizontal_ltr(left) || !is_horizontal_ltr(right) {
        return false;
    }
    let line_tolerance = COALESCE_THRESHOLD.max(left.reading_order_height().max(right.reading_order_height()) * 0.5);
    (seam.stacked_cells_apart
        && numbers_cover_each_other(&left.text, &right.text, -gap, left.bbox.width.min(right.bbox.width)))
        || ((left.reading_order_y() - right.reading_order_y()).abs() > line_tolerance
            && scan_decimal_literal(left.text.trim())
            && scan_decimal_literal(right.text.trim()))
}

fn scan_decimal_literal(text: &str) -> bool {
    text.split_once(['.', ',']).is_some_and(|(whole, fraction)| {
        !whole.is_empty()
            && !fraction.is_empty()
            && whole.bytes().chain(fraction.bytes()).all(|byte| byte.is_ascii_digit())
    })
}

/// Whether a seam can stand inside a number that a text layer holds as two strings. Both sides of the
/// seam are numbers, and either one of them is a single digit, or the only separator of the two stands
/// at the seam. Two numbers of two digits or more with no such separator are two cells of a row. ~keep
fn continues_a_number(prev: &TextSpan, span: &TextSpan) -> bool {
    const SEPARATORS: [char; 2] = ['.', ','];
    let part_of_a_number = |c: char| c.is_numeric() || SEPARATORS.contains(&c);
    let left = &prev.text[prev.text.trim_end_matches(part_of_a_number).len()..];
    let right = &span.text[..span.text.len() - span.text.trim_start_matches(part_of_a_number).len()];
    let (before, after) = (left.trim_end_matches(SEPARATORS), right.trim_start_matches(SEPARATORS));
    if !before.ends_with(char::is_numeric) || !after.starts_with(char::is_numeric) {
        return false;
    }
    let is_one_digit = |group: Option<&str>| group.is_some_and(|g| g.chars().count() == 1);
    let one_digit = is_one_digit(before.rsplit(SEPARATORS).next()) || is_one_digit(after.split(SEPARATORS).next());
    let at_separator = before.len() < left.len() || after.len() < right.len();
    one_digit || (at_separator && !before.contains(SEPARATORS) && !after.contains(SEPARATORS))
}

// A small digit beside another digit can be a footnote or a power. Require a
// matching, smaller note below the reference before changing an existing join.
// Inspect only nearby spans and keep one definition per number, so dense pages
// do not turn this into an all-pairs scan.
pub(super) fn numeric_notes(
    spans: &[xberg_native_pdf::layout::TextSpan],
) -> HashMap<&str, &xberg_native_pdf::layout::TextSpan> {
    let mut notes: HashMap<&str, &xberg_native_pdf::layout::TextSpan> = HashMap::new();
    for (index, marker) in spans.iter().enumerate() {
        let number = marker.text.trim();
        if number.is_empty()
            || number.len() > 3
            || !number.bytes().all(|c| c.is_ascii_digit())
            || !is_unrotated(marker)
            || !is_ltr_writing_mode(marker)
        {
            continue;
        }
        let Some(body) = spans
            .iter()
            .skip(index + 1)
            .take(4)
            .find(|span| !span.text.trim().is_empty())
        else {
            continue;
        };
        let gap = body.bbox.x - (marker.bbox.x + marker.bbox.width);
        if !is_unrotated(body)
            || !is_ltr_writing_mode(body)
            || !body.text.trim_start().starts_with(char::is_alphabetic)
            || body.text.split_whitespace().count() < 2
            || marker.font_size > body.font_size
            || gap < -0.1 * body.font_size
            || gap > body.font_size
            || (marker.bbox.y - body.bbox.y).abs() > body.font_size * 0.75
        {
            continue;
        }
        notes
            .entry(number)
            .and_modify(|previous| {
                if body.bbox.y < previous.bbox.y {
                    *previous = body;
                }
            })
            .or_insert(body);
    }
    notes
}

pub(super) fn needs_numeric_script_boundary(
    base: &xberg_native_pdf::layout::TextSpan,
    script: &xberg_native_pdf::layout::TextSpan,
    notes: &HashMap<&str, &xberg_native_pdf::layout::TextSpan>,
    following: Option<&xberg_native_pdf::layout::TextSpan>,
) -> bool {
    let Some((prose, number)) = base.text.trim_end().rsplit_once(char::is_whitespace) else {
        return false;
    };
    let Some(note) = notes.get(script.text.as_str()) else {
        return false;
    };
    if base.text.ends_with(char::is_whitespace)
        || !prose.chars().any(char::is_alphabetic)
        || !number.chars().all(|c| c.is_ascii_digit())
        || !is_unrotated(base)
        || !is_unrotated(script)
        || !is_ltr_writing_mode(base)
        || !is_ltr_writing_mode(script)
        || note.font_size >= base.font_size * 0.9
        || base.bbox.y - note.bbox.y < base.font_size * 1.5
        || (script.font_size >= base.font_size * 0.8 && script.text_rise.abs() < 0.10)
    {
        return false;
    }
    // A matching footnote number can also occur as a power on the same page.
    // An adjacent operator is evidence of an expression, not a note reference.
    if following.is_some_and(|next| {
        next.text.trim_start().starts_with(['+', '-', '−', '×', '÷', '=', '^'])
            && (next.bbox.y - base.bbox.y).abs() <= base.font_size * 0.5
            && (next.bbox.x - (script.bbox.x + script.bbox.width)).abs() <= base.font_size
    }) {
        return false;
    }
    let gap = script.bbox.x - (base.bbox.x + base.bbox.width);
    gap >= -0.1 * base.font_size
        && gap <= 0.25 * base.font_size
        && (base.bbox.y - script.bbox.y).abs() <= base.font_size * 0.5
}

const INLINE_FRAGMENT_GAP_RATIO: f32 = 0.1;
// Detached glyphs are stream-local; bounding the lookup avoids quadratic work on dense pages.
const MAX_INLINE_FRAGMENT_ANCHOR_LOOKBACK: usize = 256;
const ROW_RESET_MIN_BACKTRACK_EMS: f32 = 4.0;

#[derive(Clone, Copy)]
struct OrderedSpan<'a> {
    span: &'a xberg_native_pdf::layout::TextSpan,
    glue_to_previous: bool,
    following: Option<&'a xberg_native_pdf::layout::TextSpan>,
}

/// Do the two spans share a line?
///
/// Measured on each span's own cross axis so that a 90-degree rotated pair,
/// whose shared baseline is a page-x column rather than a page-y row, is still
/// recognised as one line. Identical to the previous page-y test for unrotated
/// spans. Only meaningful for spans of equal rotation; callers check that.
fn spans_overlap_on_cross_axis(
    first: &xberg_native_pdf::layout::TextSpan,
    second: &xberg_native_pdf::layout::TextSpan,
) -> bool {
    let (first_low, first_high) = upright_cross_extent(first);
    let (second_low, second_high) = upright_cross_extent(second);
    first_high.min(second_high) > first_low.max(second_low)
}

fn is_short_inline_fragment(span: &xberg_native_pdf::layout::TextSpan) -> bool {
    let mut chars = span.text.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let char_count = 1 + chars.count();
    if char_count > 3 || span.text.chars().all(char::is_whitespace) {
        return false;
    }
    !(char_count == 1 && matches!(first, 'a' | 'A' | 'I'))
}

fn has_rtl_or_bidi_content(text: &str) -> bool {
    text.chars()
        .any(|character| xberg_native_pdf::text::is_rtl_text(character as u32))
}

/// Find the parent word a short detached fragment should rejoin.
///
/// Gated on the writing mode only (`wmode` / `rtl_draw_logical`). Rotation is
/// deliberately *not* a reason to refuse the join: a rotated table header is
/// horizontal LTR text painted along a rotated baseline, and refusing to anchor
/// its fragments is what leaves rotated tables glued and word-reversed
/// (GitHub #1358). The candidate must still carry the *same* rotation as the
/// fragment, and all gap arithmetic runs in that rotation's upright frame.
fn find_inline_fragment_anchor(
    index: usize,
    spans: &[xberg_native_pdf::layout::TextSpan],
    anchors: &[Option<usize>],
) -> Option<usize> {
    let span = &spans[index];
    if span.split_boundary_before
        || !is_short_inline_fragment(span)
        || !is_ltr_writing_mode(span)
        || has_rtl_or_bidi_content(&span.text)
    {
        return None;
    }

    let (span_start, _) = upright_advance_extent(span);
    let search_start = index.saturating_sub(MAX_INLINE_FRAGMENT_ANCHOR_LOOKBACK);
    (search_start..index)
        .filter(|candidate_index| anchors[*candidate_index].is_none())
        .filter_map(|candidate_index| {
            let candidate = &spans[candidate_index];
            if !is_ltr_writing_mode(candidate)
                || !has_same_rotation(candidate, span)
                || !spans_overlap_on_cross_axis(candidate, span)
            {
                return None;
            }
            let (_, candidate_end) = upright_advance_extent(candidate);
            let gap = span_start - candidate_end;
            let tolerance = candidate.font_size.max(span.font_size) * INLINE_FRAGMENT_GAP_RATIO;
            // The text scan runs last: most candidates fail the geometric tests first. ~keep
            (gap >= -tolerance && gap <= tolerance && !has_rtl_or_bidi_content(&candidate.text))
                .then_some((candidate_index, gap.abs()))
        })
        .min_by(|(_, first_gap), (_, second_gap)| first_gap.total_cmp(second_gap))
        .map(|(candidate_index, _)| candidate_index)
}

fn inline_fragment_anchors(spans: &[xberg_native_pdf::layout::TextSpan]) -> Vec<Option<usize>> {
    let mut anchors = vec![None; spans.len()];
    for index in 0..spans.len() {
        anchors[index] = find_inline_fragment_anchor(index, spans, &anchors);
    }
    anchors
}

fn order_spans_with_inline_fragments<'a>(
    spans: &'a [xberg_native_pdf::layout::TextSpan],
    notes: &HashMap<&str, &xberg_native_pdf::layout::TextSpan>,
) -> Vec<OrderedSpan<'a>> {
    let anchors = inline_fragment_anchors(spans);

    let mut children = vec![Vec::new(); spans.len()];
    for (index, anchor) in anchors.iter().enumerate() {
        if let Some(anchor) = anchor {
            children[*anchor].push(index);
        }
    }
    for attached in &mut children {
        attached.sort_by(|first, second| {
            // Along each fragment's own advance axis, so rotated fragments are
            // re-inserted in reading order rather than page-x order.
            let (first_start, _) = upright_advance_extent(&spans[*first]);
            let (second_start, _) = upright_advance_extent(&spans[*second]);
            first_start.total_cmp(&second_start)
        });
    }

    let mut ordered = Vec::with_capacity(spans.len());
    for (index, span) in spans.iter().enumerate() {
        if anchors[index].is_some() {
            continue;
        }
        ordered.push(OrderedSpan {
            span,
            glue_to_previous: false,
            following: spans.get(index + 1),
        });
        ordered.extend(children[index].iter().map(|child| OrderedSpan {
            span: &spans[*child],
            glue_to_previous: !needs_numeric_script_boundary(span, &spans[*child], notes, spans.get(*child + 1)),
            following: spans.get(*child + 1),
        }));
    }
    ordered
}

fn is_ltr_pair(previous: &xberg_native_pdf::layout::TextSpan, span: &xberg_native_pdf::layout::TextSpan) -> bool {
    is_ltr_writing_mode(previous)
        && is_ltr_writing_mode(span)
        && !has_rtl_or_bidi_content(&previous.text)
        && !has_rtl_or_bidi_content(&span.text)
}

fn has_rtl_content(previous: &xberg_native_pdf::layout::TextSpan, span: &xberg_native_pdf::layout::TextSpan) -> bool {
    has_rtl_or_bidi_content(&previous.text)
        || has_rtl_or_bidi_content(&span.text)
        || previous.rtl_draw_logical
        || span.rtl_draw_logical
}

/// What one page fixes about its line and paragraph breaks.
#[derive(Clone, Copy)]
struct PageBreaks {
    paragraph_gap_threshold: f32,
    allow_ltr_row_resets: bool,
    body: column_change::LineType,
}

fn append_span_separator(
    text: &mut String,
    previous: &xberg_native_pdf::layout::TextSpan,
    current: OrderedSpan<'_>,
    breaks: PageBreaks,
    notes: &HashMap<&str, &xberg_native_pdf::layout::TextSpan>,
) {
    let PageBreaks {
        paragraph_gap_threshold,
        allow_ltr_row_resets,
        body,
    } = breaks;
    if current.glue_to_previous {
        return;
    }

    let span = current.span;

    // A change of text-matrix rotation is a hard block boundary. xberg_native_pdf lifts
    // rotated runs out of the horizontal flow and appends them as their own
    // blocks, and the two bboxes are flattened onto different axes, so no gap
    // arithmetic across the boundary is meaningful. This is also what keeps an
    // upright running footer readable on a page whose body is rotated.
    if !has_same_rotation(previous, span) {
        text.push_str("\n\n");
        return;
    }

    // Everything below runs in the pair's shared upright frame: identical to the
    // raw page axes when the pair is unrotated, axis-swapped when it is not.
    let (previous_start, _) = upright_advance_extent(previous);
    let (span_start, _) = upright_advance_extent(span);
    let previous_baseline = span_reading_order_y(previous);
    let span_baseline = span_reading_order_y(span);
    let baseline_gap = (previous_baseline - span_baseline).abs();

    let reset_threshold = previous.font_size.max(span.font_size) * ROW_RESET_MIN_BACKTRACK_EMS;
    if allow_ltr_row_resets && is_ltr_pair(previous, span) && span_start < previous_start - reset_threshold {
        if baseline_gap > paragraph_gap_threshold && !column_change::continues_into_next_column(previous, span, body) {
            text.push_str("\n\n");
        } else {
            text.push('\n');
        }
        return;
    }

    if needs_numeric_script_boundary(previous, span, notes, current.following) {
        text.push(' ');
        return;
    }

    if span.split_boundary_before {
        if !previous.text.ends_with(char::is_whitespace) && !span.text.starts_with(char::is_whitespace) {
            text.push(' ');
        }
        return;
    }

    let effective_height = span
        .reading_order_height()
        .max(previous.reading_order_height())
        .max(span.font_size * 0.5);
    if baseline_gap < effective_height * 0.5 {
        push_same_line_separator(text, previous, span);
    } else if baseline_gap > paragraph_gap_threshold && !column_change::continues_into_next_column(previous, span, body)
    {
        text.push_str("\n\n");
    } else {
        text.push('\n');
    }
}

/// Write the separator between two spans on one visual line.
fn push_same_line_separator(
    text: &mut String,
    previous: &xberg_native_pdf::layout::TextSpan,
    span: &xberg_native_pdf::layout::TextSpan,
) {
    // A vertical-writing span advances down its column, so the horizontal x-gap is the distance
    // between columns (or between a column and the text beside it). Never glue it to a neighbour
    // just because the x extents touch or overlap: a column boundary is a word/block boundary.
    if span.wmode != 0 || previous.wmode != 0 {
        push_word_space(text, previous, span);
        return;
    }
    let (previous_start, previous_end) = upright_advance_extent(previous);
    let (span_start, span_end) = upright_advance_extent(span);
    let visual_gap = if span_start < previous_start && has_rtl_content(previous, span) {
        previous_start - span_end
    } else {
        span_start - previous_end
    };
    // Two turned spans whose extents overlap past the kerning limit do not continue each other, in
    // either order: a script drawn beside a run (an exponent, an index) is its own word.
    let starts_inside =
        !is_unrotated(span) && is_ltr_pair(previous, span) && visual_gap < -span.font_size * VISUAL_WORD_GAP_RATIO;
    if starts_inside || are_two_numbers(previous, span, visual_gap) {
        text.push(' ');
    } else {
        append_visual_word_gap(text, visual_gap, span.font_size);
    }
}

/// Put a space between two spans unless one side already carries whitespace.
fn push_word_space(
    text: &mut String,
    previous: &xberg_native_pdf::layout::TextSpan,
    span: &xberg_native_pdf::layout::TextSpan,
) {
    if !previous.text.ends_with(char::is_whitespace) && !span.text.starts_with(char::is_whitespace) {
        text.push(' ');
    }
}

/// The cross-axis coordinate a span starts at in reading order: a vertical-writing span starts at
/// the top of its column, while a horizontal (possibly rotated) span keeps its upright baseline.
fn span_reading_order_y(span: &xberg_native_pdf::layout::TextSpan) -> f32 {
    if span.wmode != 0 {
        span.reading_order_y()
    } else {
        upright_cross_extent(span).0
    }
}

/// A gap wider than this share of the font size separates two words; a start inside the span before it by more than
/// this share is a new word too, when the pair is turned.
const VISUAL_WORD_GAP_RATIO: f32 = 0.15;

/// A gap wider than this share of the font size separates two numbers that are each a run of their own. Digits
/// are not kerned, so it can be narrower than [`VISUAL_WORD_GAP_RATIO`].
const SEPARATE_NUMBERS_GAP_RATIO: f32 = 0.1;

/// Whether two runs are each a whole number of several digits, set apart: the bit numbers `63 62 61` over the
/// cells of a register diagram.
fn are_two_numbers(
    previous: &xberg_native_pdf::layout::TextSpan,
    span: &xberg_native_pdf::layout::TextSpan,
    gap: f32,
) -> bool {
    let is_number = |text: &str| text.len() > 1 && text.bytes().all(|byte| byte.is_ascii_digit());
    gap > span.font_size * SEPARATE_NUMBERS_GAP_RATIO && is_number(&previous.text) && is_number(&span.text)
}

fn append_visual_word_gap(text: &mut String, gap: f32, font_size: f32) {
    if gap > font_size * VISUAL_WORD_GAP_RATIO {
        text.push(' ');
    }
}

pub(crate) fn assemble_page_text(spans: &[xberg_native_pdf::layout::TextSpan]) -> String {
    let notes = numeric_notes(spans);
    let ordered = order_spans_with_inline_fragments(spans, &notes);
    line_wrap_hyphens::rejoin_line_wrap_hyphens(assemble_ordered_page_text(spans, ordered, &notes, |_, _| {}))
}

/// Add native separators to the selected order without relocating inline fragments, with
/// the page's math as LaTeX and its line-wrap hyphens rejoined, as the column-aware path
/// writes them, so plain output does not depend on whether layout detection ran.
#[cfg(feature = "layout-detection")]
pub(crate) fn assemble_upright_layout_text(
    doc: &xberg_native_pdf::PdfDocument,
    page_index: usize,
    spans: &[xberg_native_pdf::layout::TextSpan],
    order: &[usize],
) -> String {
    assemble_upright_layout_text_observed(doc, page_index, spans, order, |_, _| {})
}

/// [`assemble_upright_layout_text`], reporting each in-range `order` position's byte range
/// in the returned text: an empty range, at the next written span, for a span a formula
/// absorbed.
#[cfg(feature = "layout-detection")]
pub(crate) fn assemble_upright_layout_text_observed(
    doc: &xberg_native_pdf::PdfDocument,
    page_index: usize,
    spans: &[xberg_native_pdf::layout::TextSpan],
    order: &[usize],
    observe: impl FnMut(usize, usize),
) -> String {
    let math = super::math_latex::rewrite_page_math_indexed(doc, page_index, spans);
    rewritten_layout_text(spans, order, math, observe)
}

#[cfg(feature = "layout-detection")]
fn rewritten_layout_text(
    spans: &[xberg_native_pdf::layout::TextSpan],
    order: &[usize],
    math: Option<super::math_latex::IndexedRewrite>,
    mut observe: impl FnMut(usize, usize),
) -> String {
    let (spans, order, written): (&[TextSpan], Cow<'_, [usize]>, Option<Vec<bool>>) = match &math {
        Some((rewritten, index_map)) => (
            rewritten.as_slice(),
            Cow::Owned(
                order
                    .iter()
                    .filter_map(|&index| index_map.get(index).copied().flatten())
                    .collect(),
            ),
            Some(
                order
                    .iter()
                    .filter_map(|&index| index_map.get(index).map(Option::is_some))
                    .collect(),
            ),
        ),
        None => (spans, Cow::Borrowed(order), None),
    };
    let mut ranges = Vec::with_capacity(order.len());
    let text = assemble_layout_order(spans, &order, |start, end| ranges.push((start, end)));
    let (text, offsets) = line_wrap_hyphens::rejoin_line_wrap_hyphens_mapped(text);
    let mut ranges = ranges
        .into_iter()
        .map(|(start, end)| (offsets.map(start), offsets.map(end)))
        .peekable();
    match written {
        None => ranges.for_each(|(start, end)| observe(start, end)),
        Some(written) => {
            for written in written {
                if written {
                    if let Some((start, end)) = ranges.next() {
                        observe(start, end);
                    }
                } else {
                    let at = ranges.peek().map_or(text.len(), |&(start, _)| start);
                    observe(at, at);
                }
            }
        }
    }
    text
}

#[cfg(feature = "layout-detection")]
fn assemble_layout_order(
    spans: &[xberg_native_pdf::layout::TextSpan],
    order: &[usize],
    observe: impl FnMut(usize, usize),
) -> String {
    let notes = numeric_notes(spans);
    let mut anchors = inline_fragment_anchors(spans);
    for (index, anchor) in anchors.iter_mut().enumerate() {
        *anchor = anchor
            .filter(|&base| !needs_numeric_script_boundary(&spans[base], &spans[index], &notes, spans.get(index + 1)));
    }

    let mut previous: Option<usize> = None;
    let ordered = order.iter().filter_map(|&index| {
        let span = spans.get(index)?;
        let anchor = anchors[index];
        let glue_to_previous = !span.split_boundary_before
            && previous.is_some_and(|prev| {
                let previous_anchor = anchors[prev];
                anchor == Some(prev)
                    || previous_anchor == Some(index)
                    || (anchor.is_some() && anchor == previous_anchor)
            });
        previous = Some(index);
        Some(OrderedSpan {
            span,
            glue_to_previous,
            following: spans.get(index + 1),
        })
    });
    assemble_ordered_page_text(spans, ordered, &notes, observe)
}

fn assemble_ordered_page_text<'a>(
    spans: &[xberg_native_pdf::layout::TextSpan],
    ordered: impl IntoIterator<Item = OrderedSpan<'a>>,
    notes: &HashMap<&str, &xberg_native_pdf::layout::TextSpan>,
    mut observe: impl FnMut(usize, usize),
) -> String {
    let mut heights: Vec<f32> = spans.iter().map(|span| span.reading_order_height()).collect();
    heights.sort_by(|a, b| a.total_cmp(b));
    let median_height = if heights.is_empty() {
        1.0
    } else {
        heights[heights.len() / 2]
    };
    let paragraph_gap_threshold = median_height * 1.5;
    let body = column_change::LineType::body_of(spans);

    tracing::debug!(
        span_count = spans.len(),
        median_height,
        paragraph_gap_threshold,
        "paragraph break detection initialized"
    );

    let allow_ltr_row_resets = !spans
        .iter()
        .any(|span| span.rtl_draw_logical || has_rtl_or_bidi_content(&span.text));
    let mut text = String::with_capacity(spans.len() * 20);
    let mut prev_span: Option<&xberg_native_pdf::layout::TextSpan> = None;

    for current in ordered {
        let span = current.span;
        if let Some(prev) = prev_span {
            append_span_separator(
                &mut text,
                prev,
                current,
                PageBreaks {
                    paragraph_gap_threshold,
                    allow_ltr_row_resets,
                    body,
                },
                notes,
            );
        }
        let start = text.len();
        text.push_str(&span.text);
        observe(start, text.len());
        prev_span = Some(span);
    }

    text
}

// xberg_native_pdf's XY-Cut does not split regions with fewer than five spans.
// These guards cover the issue #1345 four-span sentence without reclassifying
// sparse tables or forms as prose columns.
const MIN_SPARSE_COLUMN_GUTTER_FRACTION: f32 = 0.05;
const MIN_SPARSE_COLUMN_GUTTER_PTS: f32 = 15.0;
const MIN_SPARSE_COLUMN_CONTENT_WIDTH_PTS: f32 = 144.0;
const MIN_SPARSE_COLUMN_WORDS: usize = 2;
const MIN_SPARSE_COLUMN_WORDS_PER_SIDE: usize = 6;
const MIN_SPARSE_COLUMN_ALPHA_CHARS: usize = 8;
const MIN_SPARSE_COLUMN_ALPHA_RATIO: f32 = 0.55;
const MIN_SPARSE_COLUMN_VERTICAL_OVERLAP: f32 = 0.5;
const XY_CUT_MIN_SPANS_FOR_SPLIT: usize = 5;

fn is_sparse_column_prose(span: &xberg_native_pdf::layout::TextSpan) -> bool {
    let alpha_chars = span.text.chars().filter(|character| character.is_alphabetic()).count();
    let non_whitespace_chars = span.text.chars().filter(|character| !character.is_whitespace()).count();
    let word_count = span.text.split_whitespace().count();
    let geometry_is_valid = span.bbox.x.is_finite()
        && span.bbox.y.is_finite()
        && span.bbox.width.is_finite()
        && span.bbox.height.is_finite()
        && span.bbox.width > 0.0;

    geometry_is_valid
        && !span.is_monospace
        && is_horizontal_ltr(span)
        && !has_rtl_or_bidi_content(&span.text)
        && !span.text.contains(':')
        && word_count >= MIN_SPARSE_COLUMN_WORDS
        && alpha_chars >= MIN_SPARSE_COLUMN_ALPHA_CHARS
        && alpha_chars as f32 / non_whitespace_chars.max(1) as f32 >= MIN_SPARSE_COLUMN_ALPHA_RATIO
}

fn sparse_columns_overlap(
    left: &[&xberg_native_pdf::layout::TextSpan],
    right: &[&xberg_native_pdf::layout::TextSpan],
) -> bool {
    let extent = |side: &[&xberg_native_pdf::layout::TextSpan]| {
        side.iter()
            .map(|span| span.bbox.y)
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(low, high), y| {
                (low.min(y), high.max(y))
            })
    };
    let (left_low, left_high) = extent(left);
    let (right_low, right_high) = extent(right);
    let overlap = (left_high.min(right_high) - left_low.max(right_low)).max(0.0);
    let shorter_extent = (left_high - left_low).min(right_high - right_low);

    shorter_extent > 0.0 && overlap / shorter_extent >= MIN_SPARSE_COLUMN_VERTICAL_OVERLAP
}

fn sparse_columns_continue_one_sentence(
    left: &[&xberg_native_pdf::layout::TextSpan],
    right: &[&xberg_native_pdf::layout::TextSpan],
) -> bool {
    let mut left_by_y = left.to_vec();
    let mut right_by_y = right.to_vec();
    left_by_y.sort_by(|first, second| second.bbox.y.total_cmp(&first.bbox.y));
    right_by_y.sort_by(|first, second| second.bbox.y.total_cmp(&first.bbox.y));
    let starts_lowercase = |span: &&xberg_native_pdf::layout::TextSpan| {
        span.text
            .chars()
            .find(|character| character.is_alphabetic())
            .is_some_and(char::is_lowercase)
    };
    let starts_uppercase = |span: &&xberg_native_pdf::layout::TextSpan| {
        span.text
            .chars()
            .find(|character| character.is_alphabetic())
            .is_some_and(char::is_uppercase)
    };
    let has_terminal = |span: &&xberg_native_pdf::layout::TextSpan| span.text.trim_end().ends_with(['.', '!', '?']);
    let continuations = [&left_by_y[1], &right_by_y[0], &right_by_y[1]];
    let all_spans = left_by_y.iter().chain(&right_by_y);

    starts_uppercase(&left_by_y[0])
        && continuations.into_iter().all(starts_lowercase)
        && all_spans.clone().filter(|span| has_terminal(span)).count() == 1
        && has_terminal(&right_by_y[1])
}

fn sparse_column_min_gutter(page_width: f32) -> f32 {
    (page_width * MIN_SPARSE_COLUMN_GUTTER_FRACTION).max(MIN_SPARSE_COLUMN_GUTTER_PTS)
}

fn is_sparse_column_split(spans: &[xberg_native_pdf::layout::TextSpan], split_x: f32, min_gutter: f32) -> bool {
    let left: Vec<_> = spans.iter().filter(|span| span.bbox.x < split_x).collect();
    let right: Vec<_> = spans.iter().filter(|span| span.bbox.x >= split_x).collect();
    if left.len() != 2 || right.len() != 2 {
        return false;
    }
    let word_count = |side: &[&xberg_native_pdf::layout::TextSpan]| {
        side.iter()
            .map(|span| span.text.split_whitespace().count())
            .sum::<usize>()
    };
    if word_count(&left) < MIN_SPARSE_COLUMN_WORDS_PER_SIDE || word_count(&right) < MIN_SPARSE_COLUMN_WORDS_PER_SIDE {
        return false;
    }
    let left_right = left
        .iter()
        .map(|span| span.bbox.x + span.bbox.width)
        .fold(f32::NEG_INFINITY, f32::max);

    split_x - left_right >= min_gutter
        && sparse_columns_overlap(&left, &right)
        && sparse_columns_continue_one_sentence(&left, &right)
}

fn sparse_column_split(spans: &[xberg_native_pdf::layout::TextSpan], page_width: f32) -> Option<f32> {
    let has_sparse_prose_shape =
        spans.len() == XY_CUT_MIN_SPANS_FOR_SPLIT - 1 && spans.iter().all(is_sparse_column_prose);
    let content_left = spans.iter().map(|span| span.bbox.x).fold(f32::INFINITY, f32::min);
    let content_right = spans
        .iter()
        .map(|span| span.bbox.x + span.bbox.width)
        .fold(f32::NEG_INFINITY, f32::max);
    if !has_sparse_prose_shape || content_right - content_left < MIN_SPARSE_COLUMN_CONTENT_WIDTH_PTS {
        return None;
    }
    let min_gutter = sparse_column_min_gutter(page_width);
    let mut starts: Vec<f32> = spans.iter().map(|span| span.bbox.x).collect();
    starts.sort_by(f32::total_cmp);
    starts.dedup_by(|left, right| (*left - *right).abs() <= f32::EPSILON);

    starts
        .into_iter()
        .find(|&split_x| is_sparse_column_split(spans, split_x, min_gutter))
}

/// Reorder the guarded four-span, two-column sentence shape.
///
/// Returns `true` only when the sparse prose classifier matched and reordered
/// the spans. Callers use this signal to preserve the result across a broad
/// single layout hint.
pub(crate) fn reorder_sparse_two_column_page(
    spans: &mut [xberg_native_pdf::layout::TextSpan],
    page_width: f32,
) -> bool {
    let Some(split_x) = sparse_column_split(spans, page_width) else {
        return false;
    };
    spans.sort_by(|left, right| {
        let left_column = usize::from(left.bbox.x >= split_x);
        let right_column = usize::from(right.bbox.x >= split_x);
        left_column
            .cmp(&right_column)
            .then_with(|| right.reading_order_y().total_cmp(&left.reading_order_y()))
    });
    let mut start = 0;
    while start < spans.len() {
        let column = usize::from(spans[start].bbox.x >= split_x);
        let y = spans[start].reading_order_y();
        let mut end = start + 1;
        while end < spans.len()
            && usize::from(spans[end].bbox.x >= split_x) == column
            && spans[end].reading_order_y().total_cmp(&y) == std::cmp::Ordering::Equal
        {
            end += 1;
        }
        xberg_native_pdf::layout::column_tail::sort_row_reading_order(
            &mut spans[start..end],
            |span| span.reading_order_y(),
            |span| span.bbox.x,
            |span| span.wmode != 0,
            |span| !span.text.trim().is_empty(),
        );
        start = end;
    }
    true
}

// Issue #1397: a dense two-column body (a full page of prose, not the guarded
// four-span sentence above) is never split by xberg_native_pdf's own `ColumnAware`
// XY-Cut on some documents, so xberg's span-level assembler falls through to
// full-page-width Y order — welding left- and right-column lines at the same
// height into one interleaved element, mid-sentence, and welding distinct
// per-column headings (e.g. "Funding" + "References") into one heading
// element. No downstream reordering pass can repair (2): the interleaving is
// already baked into the element text by the time it is produced.
const MIN_DENSE_COLUMN_CONTENT_WIDTH_PTS: f32 = 200.0;
// 2%, not 3%. On the reporting document (A4, 595pt, columns at x=37.6 and
// x=306.6) symmetric margins put the left column's right edge at 288.4, so the
// real gutter is ~18.2pt — against a 3% threshold of 17.85pt that is a 0.35pt
// margin, and any page whose widest left-column line falls a point short of
// full justification would silently stop being repaired. 2% gives 11.9pt on
// A4, still far above the intra-line word spacing (~3-5pt at a 10pt font) that
// is the only thing this must not mistake for a column boundary.
const MIN_DENSE_COLUMN_GUTTER_FRACTION: f32 = 0.02;
const MIN_DENSE_COLUMN_GUTTER_PTS: f32 = 10.0;
/// A line narrower than this fraction of the page spans only one column (a pair of figure
/// labels, a caption set in two short sub-columns), so a gap inside it is not gutter evidence.
const MIN_DENSE_COLUMN_ROW_EXTENT_FRACTION: f32 = 0.5;
// GH#1655: a gutter has a maximum plausible width too, not just a minimum. Without a
// cap, `widest_gap_midpoint` accepts a producer-emitted blank line (two whitespace
// spans opening a 329.6pt gap) or a footer split across both page margins (a 374.1pt
// gap between a label and a page number) as legitimate per-line gutter evidence, and
// both then outvote the page's real content into a false two-column split. 0.25 reuses
// `MAX_REDIRECT_DISTANCE_FRACTION`'s bound and reasoning below (149pt on A4): the
// reporter's five genuine hanging-number tab gaps top out at 25.2pt (4.2% of the
// 595.28pt page), the two junk witnesses are at 55.4% and 62.8%, and this repo's own
// dense two-column fixtures put their true gutter at 9.8% of page width -- 25% sits
// with wide margin above every real gutter measured and well below both junk gaps. ~keep
const MAX_DENSE_COLUMN_GUTTER_FRACTION: f32 = 0.25;
const MIN_DENSE_COLUMN_SPANS_PER_SIDE: usize = 6;
// Hanging clause numbers and list labels occupy a narrow x-band beside the
// column body. If the median gutter estimate lands inside that band, snapping
// to its left edge restores the true gutter. Six percent covers the 18-23pt
// labels observed on A4/Letter pages while excluding body prose and wide furniture.
const MAX_DENSE_COLUMN_SPLIT_SNAP_SPAN_FRACTION: f32 = 0.06;
// Repeated hanging labels share a left edge modulo sub-point PDF transform and
// font-positioning noise. Requiring an aligned population prevents one-off
// narrow gutter-crossing furniture from moving the page-wide split.
const DENSE_COLUMN_SPLIT_SNAP_X_TOLERANCE_PTS: f32 = 1.0;
// A label can be emitted as overlapping fragments, where moving the split out
// of one fragment reveals another straddler immediately to its left. Bound the
// fixed-point search so malformed geometry cannot make this pass unbounded.
const MAX_DENSE_COLUMN_SPLIT_SNAP_PASSES: usize = 4;
// A full-width furniture span (running header/footer, page-wide rule,
// full-width title) spans nearly the entire printable width regardless of
// the two-column layout beneath it, whereas a genuine column is bounded by
// the page margins AND the gutter and can never reach much past ~45% of the
// page width even on a page with unusually narrow margins. On the reporting
// document from the worked example above (A4, 595pt wide, columns at
// x=37.6/x=306.6), each column is 250.8pt wide = 42.2% of page width, while
// a running header spanning x=37.6..557 is 519.4pt = 87.3% of page width.
// 0.55 sits 13 points above the column ceiling (headroom for
// justification/kerning noise on an unusually wide column line) and over 30
// points below a typical full-width furniture span, so it cleanly separates
// the two without needing per-document calibration. It remains ONE of two
// signals a line is furniture (see `line_is_boundary`) rather than the sole
// one: narrower furniture that still crosses the gutter is caught by the
// straddle test below instead of by widening this threshold, which would
// reclassify genuinely single-column pages as two columns (see the
// `single_column_page_with_wide_and_narrow_lines_is_not_split` regression
// guard in the tests below).
const FULL_WIDTH_FURNITURE_FRACTION: f32 = 0.55;

/// A furniture width no span reaches, for the checks that ask about a split already chosen.
///
/// GH#2109: once the split is known, a span that does not cross it lies inside one column
/// and cannot be furniture however wide it is; a line that does cross it is still a band
/// boundary through `line_is_boundary`'s straddle test. A justified main column of one
/// 375pt span per line beside a margin-note column is wider than
/// `FULL_WIDTH_FURNITURE_FRACTION` of the page, and treating each of its lines as furniture
/// cut the page into one-line bands that never reached the column quorum. ~keep
const NO_WIDTH_FURNITURE: f32 = f32::INFINITY;
// A single line with a coincidentally wide internal gap (heavy justification,
// a dotted table-of-contents leader) must not be read as a real column
// gutter on an otherwise single-column page. Requiring this many independent
// lines to agree on the same gutter position before trusting it applies the
// same density bar `MIN_DENSE_COLUMN_SPANS_PER_SIDE` applies to a column's
// population, to the evidence for the gutter's existence.
const MIN_DENSE_COLUMN_SPLIT_LINES: usize = MIN_DENSE_COLUMN_SPANS_PER_SIDE;
/// A page with more spans than this keeps its order: the gutter recovery passes compare every
/// candidate split with every line.
const MAX_DENSE_COLUMN_SPANS: usize = 5_000;
// GH#1603: a single outlier line (one long justified line, one stray word) can close
// the true gutter as a page-wide corridor while a same-shaped-but-irrelevant corridor
// sits elsewhere on the page -- on a hanging-number/list-label layout, that corridor
// is the number-to-text indent, present on *every* line, so it always wins
// `redirect_split_out_of_content`'s `max_by(width)` once the real gutter is narrower
// than `min_gutter` or closed by that one outlier. Bounding how far the widest
// corridor may move the split distinguishes a legitimate relocation from an
// illegitimate one without having to characterise the corridor's shape at all.
// Measured: GH#1545's misdetected table/prose median moves 61.6pt to the real
// table/prose gutter; the reporter's corpus records genuine `detect_split_x` misses
// relocated by up to 92.7pt (30.9pt and 38.3pt elsewhere in the same corpus). GH#1603
// itself relocates the split 230pt, straight into a clause's own hanging-number
// indent. 25% of page width (149pt on A4) sits with ~57pt of headroom above the
// largest legitimate move measured and ~80pt of margin below the smallest
// illegitimate one. ~keep
const MAX_REDIRECT_DISTANCE_FRACTION: f32 = 0.25;
// A page-wide corridor that exactly one non-furniture line runs through is still a
// gutter: a centred footer, a caption, or a heading set across both columns crosses
// the gutter on precisely one line, while a table row or a table-of-contents leader
// crosses it on every line. Measured on the reporter's 18-page carrier the true gutter
// (292.51..304.87 on A4) is crossed by no line on 16 pages and by exactly one on the
// other two -- so a tolerance of one restores exactly that gutter and opens nothing
// inside a table. Consulted only for a split that `MIN_DENSE_COLUMN_SPLIT_LINES` lines already
// run through, i.e. one that demonstrably sits inside a column. ~keep
const MAX_GUTTER_CROSSING_LINES: usize = 1;

// The step, in points, between the starting points of the gutter recovery on a page with a sheared
// span. It is the resolution of the scan. A start slides to the shared gap only from inside the
// stretch where six or more lines each hold a gap as wide as a gutter. A stretch narrower than the
// step can lie between two starts, and then the scan misses the shared gap. ~keep
const RECOVERY_START_STEP_PTS: f32 = 2.0;

// The most starting points the gutter recovery tries on one page. The widest page the PDF format allows in
// default user space, 14,400pt, needs 3,601 starts at `RECOVERY_START_STEP_PTS` across its reach. A page whose
// reach needs more starts keeps its split, so the work of the scan has a fixed ceiling. ~keep
const MAX_RECOVERY_STARTS: u32 = 4096;

/// The largest share of the lines *outside* the band the corridor search is scoped to that may
/// disagree with the incoming split and still leave it read as the page's own gutter.
///
/// GH#1801. Measured over the nine carriers this gate has to separate, as a fraction of the
/// non-furniture lines outside the band: the three pages whose split must be KEPT sit at 3.7%,
/// 2.2% and 1.4% (3 of 81, 1 of 46, 1 of 71), and the lowest page that must still be REDIRECTED
/// sits at 15.6% (15 of 96; the others are 34.7%, 46.6% and 40.0%). 0.08 is about a factor of two
/// clear of each side -- a real margin, not an order of magnitude, so re-measure it rather than
/// assume it if a new carrier lands near it. ~keep
const MAX_OUT_OF_BAND_SPLIT_DISAGREEMENT_FRACTION: f32 = 0.08;
// GH#1762 adversarial review: `redirect_survives_a_second_table_closing_the_band_from_below_gh1762`
// (text.rs tests) shows a second full-width table below the rescued band does NOT
// exceed this tolerance -- but only because the band's pre-existing boundary line
// happens to end exactly at the corridor's edge and contributes zero crossings there.
// A page where BOTH the pre-existing boundary and a second table's boundary
// genuinely cross the true gutter is not covered by any test and remains unproven,
// not proven safe. ~keep
// GH#1545: two regions with different leading (a table on 8.05pt beside prose on
// 10.45pt) are never grouped into a shared line by `group_into_lines`, so per-line
// gutter evidence only ever sees each region's *internal* gaps and the median lands
// inside one of them. A page-wide whitespace corridor does see the boundary between
// them. The per-line median stays authoritative whenever it already sits in such a
// corridor -- which is every ordinary two-column page, and every page whose corridor
// is closed by narrow gutter-crossing furniture (the case per-line evidence exists
// for) -- so the corridor is consulted only when the median demonstrably sits inside
// content rather than inside whitespace. ~keep
// Two sides of a gutter that pair up row-for-row are one table whose rows carry the
// meaning (label left, value right); reordering column-major would destroy them, which
// is what `dense_two_column_table_keeps_row_order` guards. Two sides that do NOT pair
// up are independent regions and may be separated. Measured on the two fixtures: the
// GH#1545 table/prose page pairs 3 of 47 lines (0.064) while the table guard pairs 8 of
// 8 (1.000), so 0.5 sits in open space with no fixture anywhere near it. ~keep
const MAX_CROSS_GUTTER_ROW_PAIRING_FRACTION: f32 = 0.5;
// A repeated label/value panel ("Sex % Sex %") welds its two halves per row when the
// region is emitted row-major. The panel boundary cannot be found by gutter width --
// measured on the GH#1545 page it is 3.28pt against a 1.95pt word space, a 1.3pt margin
// at a 6.475pt font -- but the columns' left edges repeat exactly, so the boundary is
// recoverable as "a text column immediately following a numeric one". The measured
// per-column numeric fractions there are 0.02 / 0.96 / 0.00 / 1.00, so these thresholds
// sit in a gap almost as wide as the range itself and a table that does not separate
// this cleanly declines instead of guessing. ~keep
const MIN_PANEL_VALUE_COLUMN_NUMERIC_FRACTION: f32 = 0.8;
const MAX_PANEL_LABEL_COLUMN_NUMERIC_FRACTION: f32 = 0.2;
// A panel needs a label column and a value column, so splitting is only meaningful
// from four columns up, and a boundary that would leave a one-column panel is rejected. ~keep
const MIN_PANEL_SPLIT_COLUMNS: usize = 4;
const MIN_COLUMNS_PER_PANEL: usize = 2;
// A caption or title inside the region runs across every column as ordinary prose, so
// its words land between the column edges rather than on them. Emitting it panel-major
// would tear it in half. Measured on the GH#1545 page the title aligns 0.20 of its
// spans to a column edge while all 30 real rows align 0.50 or more. ~keep
const MIN_GRID_ROW_COLUMN_ALIGNMENT_FRACTION: f32 = 0.4;

/// One visual line: span indices in left-to-right (`x` ascending) order.
type SpanLine = Vec<usize>;

fn dense_column_min_gutter(page_width: f32) -> f32 {
    (page_width * MIN_DENSE_COLUMN_GUTTER_FRACTION).max(MIN_DENSE_COLUMN_GUTTER_PTS)
}

/// Which spans of a line a gap walk reads, and in what order.
#[derive(Debug, Clone, Copy)]
enum GapFilter {
    /// Inked, unrotated spans, left to right.
    InkUnrotated,
    /// Every unrotated span, blank ones included, in the line's own order.
    UnrotatedInLineOrder,
    /// Every inked span, rotated ones included, left to right.
    Ink,
}

/// The painted `(left, right)` edges of the spans of `line` that `filter` reads.
fn line_edges(spans: &[xberg_native_pdf::layout::TextSpan], line: &SpanLine, filter: GapFilter) -> Vec<(f32, f32)> {
    let mut edges: Vec<(f32, f32)> = line
        .iter()
        .filter(|&&index| {
            let span = &spans[index];
            match filter {
                GapFilter::InkUnrotated => span_has_ink(span) && is_unrotated(span),
                GapFilter::UnrotatedInLineOrder => is_unrotated(span),
                GapFilter::Ink => span_has_ink(span),
            }
        })
        .map(|&index| {
            let painted = spans[index].page_bbox();
            (painted.left(), painted.right())
        })
        .collect();
    if matches!(filter, GapFilter::InkUnrotated | GapFilter::Ink) {
        edges.sort_by(|a, b| a.0.total_cmp(&b.0));
    }
    edges
}

/// For every edge after the first, the rightmost edge seen before it and its left edge.
///
/// The right edge runs over all earlier spans, so a span nested inside an earlier one never
/// starts a gap. A pair that overlaps is yielded too, with a negative width.
fn gaps(edges: impl IntoIterator<Item = (f32, f32)>) -> impl Iterator<Item = (f32, f32)> {
    let mut edges = edges.into_iter();
    let mut running_right = edges.next().map_or(f32::NEG_INFINITY, |(_, right)| right);
    edges.map(move |(left, right)| {
        let gap = (running_right, left);
        running_right = running_right.max(right);
        gap
    })
}

/// Widest gap at least `min_gutter` and at most `max_gutter` wide between
/// consecutive, left-to-right sorted `(left, right)` edges, or `None` if
/// nothing reaches it.
///
/// Shared by the per-line gutter check below, the only caller left after per-band
/// segmentation replaced the old single whole-page projection.
///
/// GH#1655: `max_gutter` (`MAX_DENSE_COLUMN_GUTTER_FRACTION`) rejects a gap wide
/// enough that it cannot be a gutter at all -- a blank line's two whitespace spans, or
/// a footer split across both page margins, each open a gap of several hundred points
/// on an ordinary page and would otherwise outvote genuine narrow gutters into a false
/// split. Note this rejects the *widest* candidate outright rather than falling back to
/// the next-widest one on the same line: a line whose only internal gap is that wide
/// has no real gutter evidence to offer either way. ~keep
pub(super) fn widest_gap_midpoint(
    edges: impl Iterator<Item = (f32, f32)>,
    min_gutter: f32,
    max_gutter: f32,
) -> Option<f32> {
    let mut best_gap = 0.0_f32;
    let mut best_split = None;
    for (gap_left, gap_right) in gaps(edges) {
        let gap = gap_right - gap_left;
        if gap > best_gap {
            best_gap = gap;
            best_split = Some((gap_left + gap_right) / 2.0);
        }
    }
    if best_gap < min_gutter || best_gap > max_gutter {
        None
    } else {
        best_split
    }
}

/// True if `span` carries visible text rather than only whitespace.
///
/// GH#1655: some PDF producers emit the tab between a hanging number and its heading
/// (or a blank line) as its own space-only span with its own font change, so it never
/// merges into a neighbouring span. Such a span occupies an x-range but carries no
/// content, and must not be treated as column population or as evidence that a line
/// runs through a gutter. ~keep
pub(super) fn span_has_ink(span: &xberg_native_pdf::layout::TextSpan) -> bool {
    !span.text.trim().is_empty()
}

/// True if any span on `line` is full-width furniture by
/// `FULL_WIDTH_FURNITURE_FRACTION` (the pre-existing, width-only signal).
fn line_has_width_furniture(
    spans: &[xberg_native_pdf::layout::TextSpan],
    line: &SpanLine,
    furniture_width: f32,
) -> bool {
    line.iter()
        .any(|&index| is_unrotated(&spans[index]) && spans[index].page_bbox().width >= furniture_width)
}

// GH#1742: a table row's own multiple internal cell gaps are not gutter evidence, but
// nothing before this excluded them from the vote. A two-column line with a hanging
// number on EACH margin -- both the GH#1484/#1603 fixtures and the reporter's own
// carrier construct rows shaped exactly this way -- already opens three internal gaps
// (the left number-to-text indent, the gutter itself, and the right number-to-text
// indent), so three is not a safe ceiling: `redirect_split_out_of_content_must_not_
// relocate_into_a_hanging_number_indent_gh1603` and `split_inside_a_column_is_moved_
// to_a_gutter_one_footer_line_crosses` both regress at three, because it excludes the
// very lines that carry the true gutter. A genuine table row does not stop at three:
// the reporter's own reproducer tables are five columns (four gaps) and the issue's
// own narrower three-column shape is called out as *not* covered by this rule at all.
// Four sits one above the two-hanging-number ceiling and at the four-gap floor the
// reproducer's own tables measure. ~keep
const MIN_GRID_ROW_GAP_COUNT: usize = 4;

/// True if `line`'s inked spans are separated by at least `MIN_GRID_ROW_GAP_COUNT`
/// internal gaps each at least `min_gutter` wide -- the shape of a multi-column table
/// row, never a hanging-number or ordinary prose line.
///
/// GH#1742: on a two-column page that also carries a table, a table row on its own
/// leading is never grouped into a shared line with the opposite column (see
/// `redirect_split_out_of_content`'s doc comment), so its own internal cell gaps are
/// the only gaps `widest_gap_midpoint` ever sees for that line -- and the widest of
/// them, deep inside the table, was being counted as if it were gutter evidence.
/// Excluding a line with this many internal gaps from the vote (in `detect_split_x`)
/// and from the hanging-label snap's candidate pool (in `aligned_hanging_label_left_edge`)
/// removes that pollution at its source, before any downstream redirect or guard has
/// to reason about it. ~keep
fn line_has_grid_row_gaps(spans: &[xberg_native_pdf::layout::TextSpan], line: &SpanLine, min_gutter: f32) -> bool {
    gaps(line_edges(spans, line, GapFilter::InkUnrotated))
        .filter(|&(gap_left, gap_right)| gap_right - gap_left >= min_gutter)
        .count()
        >= MIN_GRID_ROW_GAP_COUNT
}

// GH#1756: one shared left edge is a margin, not a grid. Two is the floor at which a
// set of column edges describes a table at all, and a row that `line_has_grid_row_gaps`
// accepts has five or more cells, so a genuine table's grid clears this with room to
// spare -- it only refuses the degenerate case where the excluded rows agree on a
// single x, where every line on the page that starts there would otherwise be read as
// a table line. ~keep
const MIN_GRID_COLUMNS_FOR_CELL_GAP_VOTES: usize = 2;

/// True if the gap at `midpoint` that `line` is about to vote for is a gap *between*
/// two of `columns` -- a table's own cell gap -- and `line` is itself a row of that
/// table rather than prose running across it.
///
/// GH#1756: `line_has_grid_row_gaps` removes a table's *full* rows from
/// `detect_split_x`'s vote, but a table typeset by a journal also carries sparse lines
/// -- the second and third line of a wrapped column header, a standard-deviation line
/// under its row, a row whose long label closes the gap to its first value, a group row
/// with empty cells, a units line. Each opens only one to three internal gaps, so each
/// keeps its vote, and each votes for a gap deep inside the table. With the full rows
/// gone those sparse lines are the *majority* of the vote: measured on the reporter's
/// carrier the vote fell from 38 midpoints to 11, the median moved from 383.3 to 449.1,
/// and the distance from the true gutter corridor grew from 84.5pt to 150.3pt -- 1.5pt
/// past `MAX_REDIRECT_DISTANCE_FRACTION` of the page width (148.8pt), so the redirect
/// that had been rescuing the page could no longer reach it.
///
/// The rows the gap-count filter already excluded are what identifies the rest of the
/// table: they establish its column grid (`strong_column_edges`, which still requires
/// `MIN_DENSE_COLUMN_SPLIT_LINES` independent rows to agree on an edge).
/// `row_follows_column_grid` -- the same predicate `order_region_by_panels` uses to
/// tell a table row from a caption running across one, reused rather than reinvented --
/// then recognises the sparse rows whatever their gap count.
///
/// The vote's own position is the second half of the test, and it is what keeps this
/// from throwing away real evidence: a table row's *last* gap, between its rightmost
/// cell and the opposite column, IS the page gutter and is the only per-line evidence
/// some pages have. Only a gap that falls between two of the table's own column edges
/// is a cell gap. Both halves are load-bearing in opposite directions: without the
/// alignment test, ordinary prose whose gap happens to fall across a table elsewhere on
/// the page loses its vote; without the position test, a table row whose widest gap is
/// the gutter loses its vote, which on the GH#1742 reproducer moves the median 5pt into
/// the left column's longest line. ~keep
fn vote_is_a_grid_cell_gap(
    spans: &[xberg_native_pdf::layout::TextSpan],
    line: &SpanLine,
    columns: &[f32],
    midpoint: f32,
) -> bool {
    if columns.len() < MIN_GRID_COLUMNS_FOR_CELL_GAP_VOTES {
        return false;
    }
    let (Some(&first), Some(&last)) = (columns.first(), columns.last()) else {
        return false;
    };
    midpoint > first && midpoint < last && row_follows_column_grid(spans, line, columns)
}

// GH#1742 (reproducer page 4): a three-column table row opens only two internal
// gaps, one short of `MIN_GRID_ROW_GAP_COUNT`, so it is never excluded from
// `detect_split_x`'s vote and can still make the median land inside the table. Once
// it has, that internal gap is real whitespace on every row that has it, so no span
// crosses the split there either -- `redirect_split_out_of_content`'s own
// `lines_crossing` count (spans literally straddling the split) stays far below
// `MIN_DENSE_COLUMN_SPLIT_LINES` and the widened corridor search that would find the
// true gutter never runs. Two is the floor for "this line has more than one
// internal boundary" -- an ordinary two-column body line (including a hanging
// clause number's own indent-to-gutter gap) has exactly one. It is deliberately
// lower than `MIN_GRID_ROW_GAP_COUNT`: unlike the vote exclusion, a false positive
// here only widens the search, and the redirect's existing downstream guards
// (`both_sides_are_columns`, `corridor_is_hanging_label_indent`, the redirect
// distance cap) still have to accept whatever candidate that search turns up. ~keep
const MIN_TABLE_ROW_INTERNAL_GAP_COUNT: usize = 2;

/// True if `line` has at least `MIN_TABLE_ROW_INTERNAL_GAP_COUNT` internal gaps each
/// at least `min_gutter` wide, and `x` falls inside one of them.
///
/// Unlike `line_has_grid_row_gaps`, this does not exclude the line from anything --
/// it is evidence for `redirect_split_out_of_content` that a split's freedom from
/// `lines_crossing` on this particular line came from sitting in a multi-column
/// row's own cell gap, not from genuinely clean whitespace.
fn line_has_internal_gap_at(
    spans: &[xberg_native_pdf::layout::TextSpan],
    line: &SpanLine,
    min_gutter: f32,
    x: f32,
) -> bool {
    let mut gap_count = 0usize;
    let mut x_in_a_gap = false;
    for (gap_left, gap_right) in gaps(line_edges(spans, line, GapFilter::InkUnrotated)) {
        if gap_right - gap_left >= min_gutter {
            gap_count += 1;
            if x >= gap_left && x <= gap_right {
                x_in_a_gap = true;
            }
        }
    }
    gap_count >= MIN_TABLE_ROW_INTERNAL_GAP_COUNT && x_in_a_gap
}

/// How many non-furniture lines have `x` inside one of their own multi-column
/// internal gaps (`line_has_internal_gap_at`).
fn lines_with_internal_gap_at(
    spans: &[xberg_native_pdf::layout::TextSpan],
    lines: &[SpanLine],
    furniture_width: f32,
    min_gutter: f32,
    x: f32,
) -> usize {
    lines
        .iter()
        .filter(|&line| !line_has_width_furniture(spans, line, furniture_width))
        .filter(|&line| line_has_internal_gap_at(spans, line, min_gutter, x))
        .count()
}

/// The lines of the one content band that carries the split's own inside-a-table-gap
/// population, or `None` when no single band carries `MIN_DENSE_COLUMN_SPLIT_LINES` of
/// them.
///
/// GH#1762: the corridor search `redirect_split_out_of_content` runs is page-wide, but
/// the split it rescues is applied *per band*. `build_bands` already sets a full-width
/// table apart -- every one of its rows straddles a split that sits inside a column
/// below it, so every one is a boundary line -- and yet those same rows still close the
/// gutter for the band beneath them, where nothing is written across it at all. On the
/// reporter's page a five-row table at the top of the page left `page_whitespace_
/// corridors` and `page_low_occupancy_corridors` both empty, so a split sitting between
/// two columns of a four-column table lower down had nowhere to be moved to and stayed
/// there; removing that table (their page 2) or moving its columns clear of the gutter
/// (their page 3) makes the same page-wide search find the corridor at once.
///
/// The band is chosen by the population that made the split wrong in the first place:
/// the lines with the split inside one of their own multi-column cell gaps
/// (`line_has_internal_gap_at`, the GH#1742 signal). Requiring one band to carry
/// `MIN_DENSE_COLUMN_SPLIT_LINES` of them applies the same bar the page-wide count
/// applies, to the band rather than to the page, so a page whose evidence is spread
/// thinly across several bands keeps the page-wide search it has always had. ~keep
fn band_lines_around_table_gap_split(
    spans: &[xberg_native_pdf::layout::TextSpan],
    lines: &[SpanLine],
    furniture_width: f32,
    min_gutter: f32,
    split_x: f32,
) -> Option<Vec<SpanLine>> {
    let mut bands: Vec<(usize, Vec<SpanLine>)> = vec![(0, Vec::new())];
    for line in lines {
        let (population, band) = bands.last_mut().expect("bands always holds the band being accumulated");
        if line_is_boundary(spans, line, furniture_width, split_x) {
            // A boundary line is emitted *between* the band above it and the band
            // below it, so it is context for both: the caption over a table, the
            // introductory line before it. Only a band separated from this one by such
            // a line is out of scope. ~keep
            band.push(line.clone());
            bands.push((0, vec![line.clone()]));
            continue;
        }
        *population += usize::from(line_has_internal_gap_at(spans, line, min_gutter, split_x));
        band.push(line.clone());
    }
    bands
        .into_iter()
        .max_by_key(|&(population, _)| population)
        .filter(|&(population, _)| population >= MIN_DENSE_COLUMN_SPLIT_LINES)
        .map(|(_, band)| band)
}

/// Fewest lines that must share both edges of a gap narrower than the dense gutter floor
/// before it counts as gutter evidence.
const MIN_ALIGNED_NARROW_GUTTER_LINES: usize = 3;
/// Shortest run of text, as a fraction of the page width, that must end at a narrow gap for
/// the gap to be a justified column's right margin.
const MIN_NARROW_GUTTER_COLUMN_FRACTION: f32 = 0.35;

/// The edges of `line`'s widest gap when it is narrower than `min_gutter` but at least
/// `MIN_DENSE_COLUMN_GUTTER_PTS` wide and closes a run of text at least
/// [`MIN_NARROW_GUTTER_COLUMN_FRACTION`] of the page wide: a justified column line ending at
/// a gutter below the page-relative floor.
fn narrow_justified_gutter(
    spans: &[xberg_native_pdf::layout::TextSpan],
    line: &SpanLine,
    min_gutter: f32,
    page_width: f32,
) -> Option<(f32, f32)> {
    let edges = line_edges(spans, line, GapFilter::UnrotatedInLineOrder);
    let &(line_left, _) = edges.first()?;
    let mut widest: Option<(f32, f32)> = None;
    for (left, right) in gaps(edges) {
        if widest.is_none_or(|(gap_left, gap_right)| right - left > gap_right - gap_left) {
            widest = Some((left, right));
        }
    }
    let (gap_left, gap_right) = widest?;
    let gap = gap_right - gap_left;
    (gap >= MIN_DENSE_COLUMN_GUTTER_PTS
        && gap < min_gutter
        && gap_left - line_left >= page_width * MIN_NARROW_GUTTER_COLUMN_FRACTION)
        .then_some((gap_left, gap_right))
}

/// Midpoints of the narrow gaps whose two edges at least
/// [`MIN_ALIGNED_NARROW_GUTTER_LINES`] gaps share within `DENSE_COLUMN_SPLIT_SNAP_X_TOLERANCE_PTS`.
///
/// 2303.08597: the IEEE Letter template sets its columns 0.17in apart, and justified glyphs
/// leave 11.96pt of it free of ink, just under the 2% (12.24pt) floor, so no line of its
/// first page voted and the abstract was read interleaved with the introduction. Lowering the
/// floor admits every 11-12pt gap on every page, among them table cell gaps (GH#1762). A
/// justified column instead ends every full line at one x and the next column starts every
/// line at one x, so the narrow gap repeats edge for edge; a word space or a table's cell gap
/// beside a short label does not. ~keep
fn aligned_narrow_gutter_votes(gaps: &[(f32, f32)]) -> impl Iterator<Item = f32> + '_ {
    let aligned = |a: &(f32, f32), b: &(f32, f32)| {
        (a.0 - b.0).abs() <= DENSE_COLUMN_SPLIT_SNAP_X_TOLERANCE_PTS
            && (a.1 - b.1).abs() <= DENSE_COLUMN_SPLIT_SNAP_X_TOLERANCE_PTS
    };
    gaps.iter()
        .filter(move |&gap| gaps.iter().filter(|&other| aligned(gap, other)).count() >= MIN_ALIGNED_NARROW_GUTTER_LINES)
        .map(|&(left, right)| (left + right) / 2.0)
}

/// Establish the page's gutter x-position from independent per-line evidence.
///
/// Each line is checked in isolation for an internal gap at least
/// `min_gutter` wide: a genuine two-column line always has exactly this shape
/// (one run of spans per side). Because the check is per line, a furniture
/// line elsewhere on the page — even one narrower than
/// `FULL_WIDTH_FURNITURE_FRACTION` that crosses the gutter without an
/// internal gap of its own — can never corrupt another line's evidence. That
/// is what a single whole-page projection could not guarantee, and is the fix
/// for furniture narrower than the width threshold that used to close the
/// projection and suppress the repair for the whole page.
///
/// Requires at least `MIN_DENSE_COLUMN_SPLIT_LINES` agreeing lines and
/// returns their median split point, robust to the rare line whose own gap
/// sits a little off from the rest (e.g. a heading whose two sides are
/// narrower than the body columns beneath it).
///
/// GH#1655: a line with no inked span at all -- a producer-emitted blank line made
/// of two whitespace spans -- is not gutter evidence: its "gap" separates nothing,
/// not two columns of real content. Filtered here in addition to
/// `MAX_DENSE_COLUMN_GUTTER_FRACTION` in `widest_gap_midpoint` below, which independently
/// rejects the same line's gap for being implausibly wide -- either fix alone
/// already removes it from the vote. ~keep
///
/// GH#1756: the lines `line_has_grid_row_gaps` rejects are not only removed from the
/// vote, they are read first, for the column grid they establish. A line that sits on
/// that grid and votes for a gap between two of its columns is a table row whatever
/// its own gap count, and is removed too (`vote_is_a_grid_cell_gap`). ~keep
fn detect_split_x(spans: &[xberg_native_pdf::layout::TextSpan], lines: &[SpanLine], page_width: f32) -> Option<f32> {
    let min_gutter = dense_column_min_gutter(page_width);
    let max_gutter = page_width * MAX_DENSE_COLUMN_GUTTER_FRACTION;
    let furniture_width = page_width * FULL_WIDTH_FURNITURE_FRACTION;

    let line_extent = |line: &SpanLine| -> f32 {
        let (mut left, mut right) = (f32::INFINITY, f32::NEG_INFINITY);
        for &index in line {
            if span_has_ink(&spans[index]) && is_unrotated(&spans[index]) {
                let painted = spans[index].page_bbox();
                left = left.min(painted.left());
                right = right.max(painted.right());
            }
        }
        if left.is_finite() && right.is_finite() {
            right - left
        } else {
            0.0
        }
    };
    let voting_lines = || {
        lines
            .iter()
            .filter(|&line| !line_has_width_furniture(spans, line, furniture_width))
            .filter(|&line| line.iter().any(|&index| span_has_ink(&spans[index])))
    };
    let wide_voting_lines =
        || voting_lines().filter(|&line| line_extent(line) >= page_width * MIN_DENSE_COLUMN_ROW_EXTENT_FRACTION);
    let grid_rows: Vec<SpanLine> = voting_lines()
        .filter(|&line| line_has_grid_row_gaps(spans, line, min_gutter))
        .cloned()
        .collect();
    let grid_columns = strong_column_edges(spans, &grid_rows);

    let collect_midpoints = |wide_only: bool| -> Vec<f32> {
        let candidates: Vec<&SpanLine> = if wide_only {
            wide_voting_lines().collect()
        } else {
            voting_lines().collect()
        };
        candidates
            .into_iter()
            .filter(|&line| !line_has_grid_row_gaps(spans, line, min_gutter))
            .filter_map(|line| {
                // A sideways span is not a run on the horizontal line it shares a y with; its
                // painted box would open a gap that is not on that line's reading axis.
                let edges = line_edges(spans, line, GapFilter::UnrotatedInLineOrder);
                let midpoint = widest_gap_midpoint(edges.into_iter(), min_gutter, max_gutter)?;
                (!vote_is_a_grid_cell_gap(spans, line, &grid_columns, midpoint)).then_some(midpoint)
            })
            .collect()
    };
    // A narrow row spans one column only (a caption in two short sub-columns, figure labels);
    // it votes for the gutter only when too few full-width rows agree.
    let median_of = |values: &[f32]| -> f32 {
        let mut sorted = values.to_vec();
        sorted.sort_by(f32::total_cmp);
        let mid = sorted.len() / 2;
        if sorted.len().is_multiple_of(2) {
            (sorted[mid - 1] + sorted[mid]) / 2.0
        } else {
            sorted[mid]
        }
    };
    let near_median = |values: &[f32]| -> usize {
        if values.is_empty() {
            return 0;
        }
        let median = median_of(values);
        let tolerance = dense_column_min_gutter(page_width);
        values
            .iter()
            .filter(|&&value| (value - median).abs() <= tolerance)
            .count()
    };
    // A narrow row spans one column only (a caption in two short sub-columns, figure labels);
    // on a page with rotated labels (sideways or tilted), prefer the full-width rows when they
    // agree on a gutter, and use every row otherwise.
    let has_rotated_labels = spans
        .iter()
        .any(|span| span.rotation_degrees != 0.0 && span_has_ink(span));
    let wide_midpoints = collect_midpoints(true);
    let mut midpoints: Vec<f32> = if has_rotated_labels
        && wide_midpoints.len() >= MIN_DENSE_COLUMN_SPLIT_LINES
        && near_median(&wide_midpoints) >= MIN_DENSE_COLUMN_SPLIT_LINES
    {
        wide_midpoints
    } else {
        collect_midpoints(false)
    };
    let narrow_gaps: Vec<(f32, f32)> = voting_lines()
        .filter(|&line| !line_has_grid_row_gaps(spans, line, min_gutter))
        .filter_map(|line| {
            let (left, right) = narrow_justified_gutter(spans, line, min_gutter, page_width)?;
            (!vote_is_a_grid_cell_gap(spans, line, &grid_columns, (left + right) / 2.0)).then_some((left, right))
        })
        .collect();
    midpoints.extend(aligned_narrow_gutter_votes(&narrow_gaps));
    if midpoints.len() < MIN_DENSE_COLUMN_SPLIT_LINES {
        return sole_whitespace_gutter(spans, lines, page_width);
    }
    midpoints.sort_by(f32::total_cmp);
    let mid = midpoints.len() / 2;
    let median = if midpoints.len().is_multiple_of(2) {
        (midpoints[mid - 1] + midpoints[mid]) / 2.0
    } else {
        midpoints[mid]
    };
    // A vote farther from the median than any split may be redirected is not evidence for
    // that gutter: a running head whose label and page number are split by a zero-width
    // ActualText separator votes 245pt from it (usgs-ofr20221090 p23) and made five lines
    // a quorum. It still counts toward the median, which a single outlier barely moves. ~keep
    let reach = page_width * MAX_REDIRECT_DISTANCE_FRACTION;
    let agreeing = midpoints.iter().filter(|&&vote| (vote - median).abs() <= reach).count();
    if agreeing < MIN_DENSE_COLUMN_SPLIT_LINES {
        return sole_whitespace_gutter(spans, lines, page_width);
    }
    Some(median)
}

/// Move a split that cuts a span to the stretch of its own gutter that the fewest lines cross.
///
/// The lines that vote for a split each hold a gap around it, and the split may sit anywhere
/// all of those gaps share. Their median midpoint is one point of that shared gap only: on
/// 2305.09790 page 1 the votes come from an abstract indented inside the left column, whose
/// lines end 20pt short of the column edge, so the midpoint fell inside the introduction lines
/// below it, each of them became a band boundary, and the foot of the page read row by row.
/// The split moves to the middle of the widest stretch of the shared gap that fewer lines cross
/// than cross it now, and stays where it is when no stretch does or fewer than
/// `MIN_DENSE_COLUMN_SPLIT_LINES` lines hold a gap around it. ~keep
fn slide_split_along_its_gutter(
    spans: &[xberg_native_pdf::layout::TextSpan],
    lines: &[SpanLine],
    furniture_width: f32,
    min_gutter: f32,
    split_x: f32,
) -> f32 {
    let body_lines: Vec<&SpanLine> = lines
        .iter()
        .filter(|line| !line_has_width_furniture(spans, line, furniture_width))
        .collect();
    let crossing = |x: f32| body_lines.iter().filter(|line| line_crosses(spans, line, x)).count();
    let crossing_now = crossing(split_x);
    if crossing_now == 0 {
        return split_x;
    }
    let (mut low, mut high) = (f32::NEG_INFINITY, f32::INFINITY);
    let mut holding = 0usize;
    for line in &body_lines {
        if let Some((gap_low, gap_high)) = gap_around(spans, line, min_gutter, split_x) {
            holding += 1;
            low = low.max(gap_low);
            high = high.min(gap_high);
        }
    }
    if holding < MIN_DENSE_COLUMN_SPLIT_LINES || high <= low {
        return split_x;
    }
    let mut edges: Vec<f32> = body_lines
        .iter()
        .flat_map(|line| line.iter())
        .filter(|&&index| span_has_ink(&spans[index]))
        .flat_map(|&index| {
            let painted = spans[index].page_bbox();
            [painted.left(), painted.right()]
        })
        .filter(|&edge| edge > low && edge < high)
        .chain([low, high])
        .collect();
    edges.sort_by(f32::total_cmp);
    edges.dedup();
    let mut best: Option<(usize, f32, f32)> = None;
    for pair in edges.windows(2) {
        let mid = (pair[0] + pair[1]) / 2.0;
        let (count, width) = (crossing(mid), pair[1] - pair[0]);
        if best
            .is_none_or(|(best_count, best_width, _)| count < best_count || (count == best_count && width > best_width))
        {
            best = Some((count, width, mid));
        }
    }
    match best {
        Some((count, _, mid)) if count < crossing_now => mid,
        _ => split_x,
    }
}

/// Recover the gutter on a page that holds a sheared span, when the split sits inside a column.
///
/// The width of a sheared span follows its advance, and a vote for the split can shift by a few
/// points as a result. A split that `MIN_DENSE_COLUMN_SPLIT_LINES` lines or more cross is then inside
/// a column, and `slide_split_along_its_gutter` moves it only when enough lines hold a gap around the
/// split itself. This pass starts the same slide from every point within the redirect reach and takes
/// the stretch that the fewest lines cross, nearest to the split first, among the stretches that at most
/// `MAX_GUTTER_CROSSING_LINES` lines cross and whose two sides read as columns. A page with no such
/// stretch keeps the split it had. A page with no sheared span keeps it too.
///
/// Each start is a whole number of steps from the first, and the scan tries at most `MAX_RECOVERY_STARTS`
/// of them. A page whose reach needs more starts, whose split or width is not finite, or whose coordinates
/// are too large for a step to move a start keeps the split. ~keep
fn recover_split_crossed_by_many_lines(
    spans: &[xberg_native_pdf::layout::TextSpan],
    lines: &[SpanLine],
    furniture_width: f32,
    min_gutter: f32,
    page_width: f32,
    split_x: f32,
) -> f32 {
    if !spans.iter().any(|span| span.sheared) {
        return split_x;
    }
    let body_lines: Vec<&SpanLine> = lines
        .iter()
        .filter(|line| !line_has_width_furniture(spans, line, furniture_width))
        .collect();
    let crossing = |x: f32| body_lines.iter().filter(|line| line_crosses(spans, line, x)).count();
    let crossing_now = crossing(split_x);
    if crossing_now < MIN_DENSE_COLUMN_SPLIT_LINES {
        return split_x;
    }
    let reach = page_width * MAX_REDIRECT_DISTANCE_FRACTION;
    let first = split_x - reach;
    let steps = ((split_x + reach - first) / RECOVERY_START_STEP_PTS).floor();
    // The comparison is false for NaN, so a split or a width that is not finite keeps the split too. ~keep
    if !(..MAX_RECOVERY_STARTS as f32).contains(&steps) {
        return split_x;
    }
    let mut best: Option<(usize, f32, f32)> = None;
    let mut previous = f32::NEG_INFINITY;
    for index in 0..=steps as u32 {
        let start = first + index as f32 * RECOVERY_START_STEP_PTS;
        if start <= previous {
            // At this coordinate an f32 is coarser than the step, so the starts no longer advance. ~keep
            return split_x;
        }
        previous = start;
        let slid = slide_split_along_its_gutter(spans, lines, furniture_width, min_gutter, start);
        if slid != start && (slid - split_x).abs() <= reach {
            let (count, distance) = (crossing(slid), (slid - split_x).abs());
            let ranks_better = best.is_none_or(|(best_count, best_distance, _)| {
                count < best_count || (count == best_count && distance < best_distance)
            });
            if ranks_better
                && count <= MAX_GUTTER_CROSSING_LINES
                && both_sides_are_columns(spans, lines, furniture_width, slid)
            {
                best = Some((count, distance, slid));
            }
        }
    }
    best.map_or(split_x, |(_, _, x)| x)
}

/// The internal gap of `line`, at least `min_gutter` wide, that holds `x`.
fn gap_around(
    spans: &[xberg_native_pdf::layout::TextSpan],
    line: &SpanLine,
    min_gutter: f32,
    x: f32,
) -> Option<(f32, f32)> {
    gaps(line_edges(spans, line, GapFilter::Ink))
        .find(|&(gap_left, gap_right)| gap_right - gap_left >= min_gutter && x >= gap_left && x <= gap_right)
}

/// Move a split that still cuts through a word after snapping to the page's own
/// whitespace corridor (GH#1545).
///
/// A split is only a gutter if nothing is written across it. `detect_split_x`'s
/// median can land inside content when the page's per-line evidence is drawn from
/// one region only — a table on 8.05pt leading beside prose on 10.45pt is never
/// grouped into shared lines, so every midpoint comes from the table's internal
/// gaps and the median sits between two of the table's own columns.
///
/// Deliberately applied *after* `snap_split_left_of_hanging_labels`, which is the
/// existing remedy for the one case where a split legitimately starts out inside a
/// span: a hanging clause number. On the GH#1484 fixture the median cuts six label
/// spans and snapping already resolves it, so this pass sees a clean split and
/// leaves it alone. Only a split that survives snapping still cutting a word is
/// redirected here.
///
/// GH#1603: the widest corridor is not always the right one. On a hanging-number
/// page the number-to-text indent is present on every line and is wider than a true
/// gutter narrower than `min_gutter` (or one closed by a single outlier line), so
/// `max_by` hands back the indent -- moving the split into a clause instead of onto
/// its gutter. `MAX_REDIRECT_DISTANCE_FRACTION` bounds how far this pass may move the
/// split from the incoming (detected/snapped) one; a move past that bound falls back
/// to `split_x` unchanged rather than relocating into unrelated content.
///
/// A corridor is whitespace, and `page_whitespace_corridors` reads whitespace as
/// "no span's bbox" -- so one line set across the gutter (a centred footer, a
/// heading spanning both columns) closes the gutter for the whole page, and a split
/// the per-line median has put *inside* a column then has nothing to be moved to.
/// That page is not left alone by the reorder: every line the split runs through
/// becomes a band boundary, and whatever is left between them is reordered against
/// a split that is not a gutter. So when the split is crossed by
/// `MIN_DENSE_COLUMN_SPLIT_LINES` lines or more, the search is widened to corridors
/// that at most `MAX_GUTTER_CROSSING_LINES` lines cross -- still bounded by the
/// same distance cap, and skipping the hanging-label indents that
/// `corridor_is_hanging_label_indent` recognises and bounded on both sides by a
/// column of running text (`both_sides_are_columns`). A split that sits in whitespace,
/// or that a single heading crosses, never reaches that second search.
///
/// GH#1742 (reproducer page 4): a split can sit inside a table column without a
/// single span crossing it at all, when the table's own leading never shares a line
/// with the opposite column (see `line_has_grid_row_gaps`'s doc comment) -- every
/// line that runs through the split does so through its own internal cell gap, never
/// through a span. `lines_crossing` alone then stays at whatever incidental furniture
/// or heading happens to cross, far below `MIN_DENSE_COLUMN_SPLIT_LINES`, and the
/// widened search that would find the true gutter never runs even though the split
/// is just as much inside a column as one that does cut a span on every line.
/// `lines_with_internal_gap_at` counts that population directly and, once it alone
/// clears the threshold, admits the split to the same widened search a literal
/// `lines_crossing` count would have. ~keep
fn redirect_split_out_of_content(
    spans: &[xberg_native_pdf::layout::TextSpan],
    lines: &[SpanLine],
    page_width: f32,
    split_x: f32,
) -> f32 {
    let furniture_width = page_width * FULL_WIDTH_FURNITURE_FRACTION;
    let min_gutter = dense_column_min_gutter(page_width);
    let split_x = slide_split_along_its_gutter(spans, lines, furniture_width, min_gutter, split_x);
    let split_x = recover_split_crossed_by_many_lines(spans, lines, furniture_width, min_gutter, page_width, split_x);
    let cuts_a_span = spans.iter().any(|span| {
        let painted = span.page_bbox();
        painted.left() < split_x && painted.right() > split_x
    });
    let split_inside_a_table_gap =
        lines_with_internal_gap_at(spans, lines, furniture_width, min_gutter, split_x) >= MIN_DENSE_COLUMN_SPLIT_LINES;
    if !cuts_a_span && !split_inside_a_table_gap {
        return split_x;
    }
    // GH#1762: ask the corridor question of the band the split is wrong in, not of the
    // whole page -- a table in another band, already set apart by its own boundary
    // lines, must not close this band's gutter. Falls back to the page when no single
    // band carries the evidence. ~keep
    let band = band_lines_around_table_gap_split(spans, lines, furniture_width, min_gutter, split_x);
    // GH#1801: only redirect a split the rest of the page disagrees with. A real out-of-band
    // population is required as well as a low disagreement rate inside it, because an empty or
    // tiny one reports agreement it never measured -- see `out_of_band_split_agreement`. ~keep
    if let Some(band_lines) = band.as_deref() {
        let (outside, disagreeing) =
            out_of_band_split_agreement(spans, lines, band_lines, furniture_width, min_gutter, split_x);
        if outside >= MIN_DENSE_COLUMN_SPLIT_LINES
            && disagreeing < MIN_DENSE_COLUMN_SPLIT_LINES
            && disagreeing as f32 <= outside as f32 * MAX_OUT_OF_BAND_SPLIT_DISAGREEMENT_FRACTION
        {
            return split_x;
        }
    }
    let search_lines: &[SpanLine] = band.as_deref().unwrap_or(lines);
    let max_redirect_distance = page_width * MAX_REDIRECT_DISTANCE_FRACTION;
    let max_label_width = page_width * MAX_DENSE_COLUMN_SPLIT_SNAP_SPAN_FRACTION;
    // GH#1800: the same two qualifications PATH 2 (below) already applies to a corridor a
    // split is inside a column, applied here too. Before this fix PATH 1 took the WIDEST
    // whitespace corridor with no qualification at all, and a sparse table's own cell gap
    // is routinely wider than the page's real gutter (53 vs 21pt, 37 vs 24, 24 vs 15 on the
    // reporter's pages) -- so a table beside prose always won the "widest" comparison before
    // either gate had a chance to run. Excluding a hanging-label indent and requiring both
    // flanks to read as columns are exactly the tests that already keep PATH 2 from doing
    // the same thing; the asymmetry, not a missing third gate, was the defect. ~keep
    let qualifies = |&corridor: &(f32, f32)| {
        !corridor_is_hanging_label_indent(spans, search_lines, max_label_width, corridor)
            && both_sides_are_columns(spans, search_lines, furniture_width, (corridor.0 + corridor.1) / 2.0)
    };
    let widest_within_reach = |corridors: Vec<(f32, f32)>| {
        corridors
            .into_iter()
            .max_by(|a, b| (a.1 - a.0).total_cmp(&(b.1 - b.0)))
            .map(|(left, right)| (left + right) / 2.0)
            .filter(|candidate| (candidate - split_x).abs() <= max_redirect_distance)
    };
    // A single crossing heading admits this search, so the split may already be the gutter.
    // Only a corridor with a column's worth of rows on each side may replace it. ~keep
    let whitespace_corridors: Vec<(f32, f32)> =
        page_whitespace_corridors(spans, search_lines, furniture_width, min_gutter)
            .into_iter()
            .filter(|corridor| {
                both_sides_fill_column_rows(spans, search_lines, furniture_width, (corridor.0 + corridor.1) / 2.0)
                    && qualifies(corridor)
            })
            .collect();
    if let Some(candidate) = widest_within_reach(whitespace_corridors) {
        return candidate;
    }

    // No empty corridor within reach. A split that a single line runs through (a
    // heading set across both columns) is left where the per-line evidence put it,
    // as before. A split that `MIN_DENSE_COLUMN_SPLIT_LINES` lines run through --
    // literally, or (GH#1742) through their own internal cell gap without a span
    // crossing at all -- is not in a gutter at all -- it is inside a column, and
    // every one of those lines is about to become a band boundary -- so the corridor
    // search is widened to bands that at most `MAX_GUTTER_CROSSING_LINES` lines
    // cross, minus the hanging-label indents that are wider than a real gutter on
    // every clause-numbered page (the GH#1603 shape, seen from the corridor's side).
    //
    // GH#1762 adversarial review: this admission gate must ask the question of the
    // same population the search below it (`page_low_occupancy_corridors`) is about
    // to run against -- `search_lines`, not the page-wide `lines`. Asking it of the
    // whole page let an unrelated table elsewhere inflate or deflate the crossing
    // count against a threshold guarding a search scoped to one band. ~keep
    if lines_crossing(spans, search_lines, furniture_width, split_x) < MIN_DENSE_COLUMN_SPLIT_LINES
        && !split_inside_a_table_gap
    {
        return split_x;
    }
    let corridors = page_low_occupancy_corridors(
        spans,
        search_lines,
        furniture_width,
        min_gutter,
        MAX_GUTTER_CROSSING_LINES,
    )
    .into_iter()
    .filter(qualifies)
    .collect();
    widest_within_reach(corridors).unwrap_or(split_x)
}

/// True if a split at `x` is one `reorder_band_columns` would actually accept once it
/// is handed one: both sides read as a column (`RegionClass::Prose` or `Reference`),
/// or one side does and the two sides do not pair up row for row.
///
/// This is the occupancy test a corridor has to pass before a split is moved into it
/// from inside a column: a gutter separates two columns of running text, whereas the
/// gap between a table's cells, between a legend's letters and their captions, or
/// between a narrative column and a chart, separates content the per-band reorder
/// gates would refuse -- and a split placed there still reorders whatever band those
/// gates happen to let through.
///
/// GH#1742: requiring literally *both* sides to classify as `Prose`/`Reference` was
/// stricter than the gate `reorder_band_columns` itself applies once a band is handed
/// a split -- that gate already accepts one `Table`/`Form`/`Mixed` side, provided the
/// two sides do not pair up row for row (`MAX_CROSS_GUTTER_ROW_PAIRING_FRACTION`, the
/// GH#1545 fix). A page whose left column is a table top to bottom and whose right
/// column is ordinary prose (reproducer p4) never passed the stricter gate, so the
/// widened search always discarded the true gutter and left the split inside the
/// table. Mirroring the same two-part test here closes that gap without weakening it:
/// a label/value table that pairs almost every row (`split_inside_a_table_column_is_
/// not_moved_to_the_cell_gap`) still fails on pairing fraction alone. ~keep
fn both_sides_are_columns(
    spans: &[xberg_native_pdf::layout::TextSpan],
    lines: &[SpanLine],
    furniture_width: f32,
    x: f32,
) -> bool {
    let indices: Vec<usize> = lines
        .iter()
        .filter(|&line| !line_has_width_furniture(spans, line, furniture_width))
        .flat_map(|line| line.iter().copied())
        .filter(|&index| span_has_ink(&spans[index]))
        .collect();
    let (left, right): (Vec<usize>, Vec<usize>) = indices
        .iter()
        .copied()
        .partition(|&index| spans[index].page_bbox().x < x);
    let left_reorderable = xberg_native_pdf::layout::classify_region(spans, &left).is_reorderable_column();
    let right_reorderable = xberg_native_pdf::layout::classify_region(spans, &right).is_reorderable_column();
    if left_reorderable && right_reorderable {
        return true;
    }
    if !left_reorderable && !right_reorderable {
        return false;
    }
    cross_gutter_row_pairing_fraction(spans, &indices, x) <= MAX_CROSS_GUTTER_ROW_PAIRING_FRACTION
}

/// True if both sides of `x` carry ink on `MIN_DENSE_COLUMN_SPANS_PER_SIDE` non-furniture
/// lines. A lone header label or page number is one line however many spans it is written in.
fn both_sides_fill_column_rows(
    spans: &[xberg_native_pdf::layout::TextSpan],
    lines: &[SpanLine],
    furniture_width: f32,
    x: f32,
) -> bool {
    let rows_on_side = |left_side: bool| {
        lines
            .iter()
            .filter(|&line| !line_has_width_furniture(spans, line, furniture_width))
            .filter(|line| {
                line.iter()
                    .any(|&index| span_has_ink(&spans[index]) && (spans[index].page_bbox().x < x) == left_side)
            })
            .count()
    };
    rows_on_side(true) >= MIN_DENSE_COLUMN_SPANS_PER_SIDE && rows_on_side(false) >= MIN_DENSE_COLUMN_SPANS_PER_SIDE
}

/// True if one of the line's inked spans is written across `x`.
fn line_crosses(spans: &[xberg_native_pdf::layout::TextSpan], line: &SpanLine, x: f32) -> bool {
    line.iter().any(|&index| {
        let span = &spans[index];
        let painted = span.page_bbox();
        span_has_ink(span) && painted.left() < x && painted.right() > x
    })
}

/// How many non-furniture lines have an inked span written across `x`.
fn lines_crossing(
    spans: &[xberg_native_pdf::layout::TextSpan],
    lines: &[SpanLine],
    furniture_width: f32,
    x: f32,
) -> usize {
    lines
        .iter()
        .filter(|&line| !line_has_width_furniture(spans, line, furniture_width))
        .filter(|&line| line_crosses(spans, line, x))
        .count()
}

/// `(lines outside `band`, how many of them disagree with a split at `x`)`, counting only
/// non-furniture lines. A line disagrees when one of its inked spans is written across the split,
/// or when the split falls inside one of its own multi-column internal gaps -- the same two
/// signals `lines_crossing` and `lines_with_internal_gap_at` count page-wide.
///
/// GH#1801: `band_lines_around_table_gap_split` exists so the corridor question is asked of the
/// band the split is wrong in rather than of the whole page (GH#1762). On a page whose table spans
/// the *full* width that scoping inverts. Inside such a table the gaps between its own columns are
/// the only corridors there are, so the search moves a split that was already the page's gutter
/// into one of them; every prose line below the table then straddles the new split and becomes a
/// band boundary, and the two columns come out interleaved line by line.
///
/// What separates those pages from the one the band scoping was written for is what the rest of the
/// page says about the split, which is why both halves of this pair are returned. The disagreement
/// count alone is not enough: on a page where the band *is* the page (a table whose rows interleave
/// in y with the prose beside it, so no boundary line ever separates them) there is no rest of the
/// page to consult, and a count of 0 means "nothing was examined", not "everything agrees" -- the
/// GH#1742 and GH#1545 carriers measure 0 and 7 lines outside the band against 46 to 81 on the
/// GH#1801 carriers. The caller therefore requires a real out-of-band population as well as a low
/// disagreement rate within it (`MAX_OUT_OF_BAND_SPLIT_DISAGREEMENT_FRACTION`). ~keep
fn out_of_band_split_agreement(
    spans: &[xberg_native_pdf::layout::TextSpan],
    lines: &[SpanLine],
    band: &[SpanLine],
    furniture_width: f32,
    min_gutter: f32,
    x: f32,
) -> (usize, usize) {
    let mut outside = 0usize;
    let mut disagreeing = 0usize;
    for line in lines
        .iter()
        .filter(|&line| !band.contains(line))
        .filter(|&line| !line_has_width_furniture(spans, line, furniture_width))
    {
        outside += 1;
        if line_crosses(spans, line, x) || line_has_internal_gap_at(spans, line, min_gutter, x) {
            disagreeing += 1;
        }
    }
    (outside, disagreeing)
}

/// Every maximal x-interval at least `min_gutter` wide that at most
/// `max_crossing_lines` non-furniture lines run through, counting only spans
/// that carry ink (a whitespace-only span occupies nothing).
///
/// `page_whitespace_corridors` below demands zero occupancy, so one gutter-
/// crossing line narrower than `furniture_width` -- a centred footer, a
/// caption, a heading set across both columns -- deletes the gutter from the
/// corridor list for the whole page. Tolerating a single crossing *line* (not
/// span: a line emitted as several fragments is still one line) restores
/// exactly that gutter and nothing else: a table row or a table-of-contents
/// leader crosses on every line, so a band inside a table never qualifies.
fn page_low_occupancy_corridors(
    spans: &[xberg_native_pdf::layout::TextSpan],
    lines: &[SpanLine],
    furniture_width: f32,
    min_gutter: f32,
    max_crossing_lines: usize,
) -> Vec<(f32, f32)> {
    // (left, right, line) of every inked span on a non-furniture line.
    let extents: Vec<(f32, f32, usize)> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| !line_has_width_furniture(spans, line, furniture_width))
        .flat_map(|(line_index, line)| line.iter().map(move |&index| (index, line_index)))
        .filter(|&(index, _)| span_has_ink(&spans[index]))
        .map(|(index, line_index)| {
            let painted = spans[index].page_bbox();
            (painted.left(), painted.right(), line_index)
        })
        .filter(|(left, right, _)| left.is_finite() && right.is_finite() && right > left)
        .collect();
    if extents.is_empty() {
        return Vec::new();
    }
    let mut edges: Vec<f32> = extents.iter().flat_map(|&(left, right, _)| [left, right]).collect();
    edges.sort_by(f32::total_cmp);
    edges.dedup();

    // Occupancy of each elementary interval between consecutive edges, as the
    // number of distinct lines with an inked span covering it; consecutive
    // low-occupancy intervals merge into one corridor.
    let mut corridors: Vec<(f32, f32)> = Vec::new();
    let mut open: Option<f32> = None;
    let mut crossing_lines: Vec<usize> = Vec::new();
    for window in edges.windows(2) {
        let (lo, hi) = (window[0], window[1]);
        crossing_lines.clear();
        for &(left, right, line) in &extents {
            if left < hi && right > lo && !crossing_lines.contains(&line) {
                crossing_lines.push(line);
                if crossing_lines.len() > max_crossing_lines {
                    break;
                }
            }
        }
        if crossing_lines.len() <= max_crossing_lines {
            open.get_or_insert(lo);
        } else if let Some(start) = open.take()
            && lo - start >= min_gutter
        {
            corridors.push((start, lo));
        }
    }
    if let Some(start) = open {
        let end = *edges.last().expect("edges is non-empty when extents is");
        if end - start >= min_gutter {
            corridors.push((start, end));
        }
    }
    corridors
}

/// True if `line` carries an inked span that starts on or after `far_wall` --
/// text following a label on the label's own line, rather than unrelated content
/// in a neighbouring column across the corridor.
///
/// GH#1742: a hanging label always has its clause text on the *same visual line*,
/// immediately after the label-to-text indent. A table's edge column has nothing
/// there -- the row's other cells sit on the label side of the corridor, and
/// whatever text appears past the corridor on that same `y` belongs to an
/// unrelated, unpaired line in the opposite column. ~keep
fn line_has_far_side_successor(spans: &[xberg_native_pdf::layout::TextSpan], line: &SpanLine, far_wall: f32) -> bool {
    line.iter()
        .any(|&index| span_has_ink(&spans[index]) && spans[index].page_bbox().left() >= far_wall)
}

/// True if `corridor` is a hanging-label indent rather than a column gutter:
/// its left wall is a stack of narrow spans (at most `max_label_width` wide)
/// that share a left edge, `MIN_DENSE_COLUMN_SPLIT_LINES` or more of them --
/// the population `aligned_hanging_label_left_edge` snaps a split away from,
/// seen from the corridor's side.
///
/// A gutter's left wall is the ragged right edge of the left column's body
/// lines: wide spans whose left edges sit at the column margin, not at the
/// wall. Only the left wall is examined, because a hanging label always
/// precedes the text it labels; the *right* wall of a real gutter is very
/// often the right column's own label stack, which must not disqualify it.
///
/// GH#1742: a narrow left-aligned stack alone is not enough -- a multi-column
/// table's edge column (the reporter's `ignotum` stack, reproducer p1's own last
/// column) is exactly that shape too, but labels *nothing*: no inked span
/// follows on the far side of the corridor on the same line, because the row's
/// remaining cells sit on the label side and whatever text starts past the
/// corridor belongs to an unrelated, unpaired line. `line_has_far_side_successor`
/// requires the label's own successor text to be present before a line counts
/// toward the population, which a table's edge cells never satisfy. ~keep
fn corridor_is_hanging_label_indent(
    spans: &[xberg_native_pdf::layout::TextSpan],
    lines: &[SpanLine],
    max_label_width: f32,
    corridor: (f32, f32),
) -> bool {
    let wall = corridor.0;
    let mut left_edges: Vec<f32> = lines
        .iter()
        .filter(|line| line_has_far_side_successor(spans, line, corridor.1))
        .filter_map(|line| {
            line.iter()
                .filter_map(|&index| {
                    let painted = spans[index].page_bbox();
                    (painted.width > 0.0
                        && painted.width <= max_label_width
                        && painted.right() <= wall + DENSE_COLUMN_SPLIT_SNAP_X_TOLERANCE_PTS
                        && painted.right() >= wall - max_label_width)
                        .then_some(painted.left())
                })
                .min_by(f32::total_cmp)
        })
        .collect();
    left_edges.sort_by(f32::total_cmp);
    left_edges.iter().enumerate().any(|(start, &left_edge)| {
        left_edges[start..]
            .iter()
            .take_while(|&&candidate| candidate - left_edge <= DENSE_COLUMN_SPLIT_SNAP_X_TOLERANCE_PTS)
            .count()
            >= MIN_DENSE_COLUMN_SPLIT_LINES
    })
}

/// Every maximal x-interval at least `min_gutter` wide that no inked, non-furniture
/// span occupies anywhere on the page.
///
/// This is the whole-page projection the per-line detector above deliberately
/// replaced, kept here as *corroboration* rather than as the primary signal. Its
/// known weakness is unchanged — furniture narrower than `furniture_width` that
/// crosses a gutter closes the corridor — but that only ever removes a candidate,
/// so a page it cannot read simply falls back to the per-line median.
///
/// GH#1655: a whitespace-only span (a tab-stop-as-space-span, a blank line) must not
/// be able to close a real gutter as "occupied" -- it occupies an x-range but carries
/// no content, so it is excluded here the same way `page_low_occupancy_corridors`
/// already excludes it. ~keep
fn page_whitespace_corridors(
    spans: &[xberg_native_pdf::layout::TextSpan],
    lines: &[SpanLine],
    furniture_width: f32,
    min_gutter: f32,
) -> Vec<(f32, f32)> {
    let mut extents: Vec<(f32, f32)> = lines
        .iter()
        .filter(|&line| !line_has_width_furniture(spans, line, furniture_width))
        .flat_map(|line| line.iter())
        .filter(|&&index| span_has_ink(&spans[index]))
        .map(|&index| {
            let painted = spans[index].page_bbox();
            (painted.left(), painted.right())
        })
        .filter(|(left, right)| left.is_finite() && right.is_finite())
        .collect();
    extents.sort_by(|a, b| a.0.total_cmp(&b.0));

    gaps(extents)
        .filter(|&(gap_left, gap_right)| gap_right - gap_left >= min_gutter)
        .collect()
}

/// The page's only whitespace corridor, when it is a gutter too narrow for the native
/// XY-cut to find and the lines never share a baseline across it.
///
/// GH#2102: `detect_split_x` votes line by line, so it needs `MIN_DENSE_COLUMN_SPLIT_LINES`
/// lines that each carry spans from BOTH columns. A column of margin notes set on its own
/// leading beside the main text never pairs with it (the notes sit 9.6pt apart, the body
/// 13pt), so the only lines that vote are the few that coincide -- and the table rows that
/// used to make up the quorum are excluded since GH#1742. The corridor between the columns
/// is still empty of ink from the top of the page to the bottom, which is the same
/// whole-page evidence `redirect_split_out_of_content` already trusts to move a wrong split.
///
/// It is accepted on the same terms that redirect applies to a corridor (a column's worth of
/// rows on each side, not a hanging-label indent, two sides that read as columns), and only
/// when it is the page's single qualifying corridor: more than one is a table or a
/// three-column page, which this two-column repair does not handle. It must also be narrower
/// than `XYCutStrategy::DEFAULT_MIN_VALLEY_WIDTH`. A wider corridor is one the native
/// `ColumnAware` order has already cut, and a page whose vote fell below quorum for that
/// reason is deliberately handed back to it (GH#1756) rather than repaired here.
///
/// GH#2109: a justified column is one span per line, and a column wider than
/// `FULL_WIDTH_FURNITURE_FRACTION` of the page (375pt of 595pt, beside a note column) has
/// every line discarded as furniture, so neither the corridor's edge nor the column quorum is
/// visible. The corridor is therefore first sought with no span treated as furniture, and only
/// when that finds none with the usual furniture exclusion, which still tolerates a header set
/// across the gutter. ~keep
///
/// When the whole page has no qualifying corridor at all, the lower half of its lines is asked alone, and
/// its single corridor is accepted whatever its width. 2209.05611 page 1 sets its two columns
/// on baselines 2.7pt apart under a centred title, author block and date that cross the
/// gutter, so no line votes and the page has no corridor; the native XY-cut then read the
/// columns line by line. The header sits at the top of a first page, so the lower half is all
/// column body, and the same gutter the document's other pages split at is empty there. ~keep
fn sole_whitespace_gutter(
    spans: &[xberg_native_pdf::layout::TextSpan],
    lines: &[SpanLine],
    page_width: f32,
) -> Option<f32> {
    let min_gutter = dense_column_min_gutter(page_width);
    let max_gutter = page_width * MAX_DENSE_COLUMN_GUTTER_FRACTION;
    let furniture_width = page_width * FULL_WIDTH_FURNITURE_FRACTION;
    let max_label_width = page_width * MAX_DENSE_COLUMN_SPLIT_SNAP_SPAN_FRACTION;
    let qualifying_corridors = |lines: &[SpanLine], corridor_furniture_width: f32| -> Vec<(f32, f32)> {
        page_whitespace_corridors(spans, lines, corridor_furniture_width, min_gutter)
            .into_iter()
            .filter(|&(left, right)| right - left <= max_gutter)
            .filter(|&corridor| {
                let mid = (corridor.0 + corridor.1) / 2.0;
                both_sides_fill_column_rows(spans, lines, NO_WIDTH_FURNITURE, mid)
                    && !corridor_is_hanging_label_indent(spans, lines, max_label_width, corridor)
                    && both_sides_are_columns(spans, lines, NO_WIDTH_FURNITURE, mid)
            })
            .collect()
    };
    let corridors_of = |lines: &[SpanLine]| {
        let corridors = qualifying_corridors(lines, NO_WIDTH_FURNITURE);
        if corridors.is_empty() {
            qualifying_corridors(lines, furniture_width)
        } else {
            corridors
        }
    };
    let corridors = corridors_of(lines);
    if let &[(left, right)] = corridors.as_slice() {
        return (right - left < xberg_native_pdf::XYCutStrategy::DEFAULT_MIN_VALLEY_WIDTH)
            .then_some((left + right) / 2.0);
    }
    if !corridors.is_empty() {
        return None;
    }
    let &[(left, right)] = corridors_of(&lines[lines.len() / 2..]).as_slice() else {
        return None;
    };
    Some((left + right) / 2.0)
}

/// Move a gutter estimate out of a repeated hanging-label band.
///
/// A single narrow straddler remains a boundary line. Snapping requires the
/// same independent evidence count used to trust the dense-column split, so a
/// one-off centred label or rule cannot erase a legitimate band boundary.
fn snap_split_left_of_hanging_labels(
    spans: &[xberg_native_pdf::layout::TextSpan],
    lines: &[SpanLine],
    page_width: f32,
    mut split_x: f32,
) -> f32 {
    let max_snap_width = page_width * MAX_DENSE_COLUMN_SPLIT_SNAP_SPAN_FRACTION;
    let min_gutter = dense_column_min_gutter(page_width);
    for _ in 0..MAX_DENSE_COLUMN_SPLIT_SNAP_PASSES {
        let Some(left_edge) = aligned_hanging_label_left_edge(spans, lines, max_snap_width, min_gutter, split_x) else {
            break;
        };
        split_x = left_edge;
    }
    split_x
}

/// GH#1742: `min_gutter` excludes a table's own grid rows from the candidate pool the
/// same way `detect_split_x` does (`line_has_grid_row_gaps`) -- a numeric table column
/// whose cells straddle the split is otherwise indistinguishable from a stack of
/// hanging clause numbers, and was being snapped to as if it were one.
fn aligned_hanging_label_left_edge(
    spans: &[xberg_native_pdf::layout::TextSpan],
    lines: &[SpanLine],
    max_snap_width: f32,
    min_gutter: f32,
    split_x: f32,
) -> Option<f32> {
    let mut left_edges = lines
        .iter()
        .filter(|&line| !line_has_grid_row_gaps(spans, line, min_gutter))
        .filter_map(|line| {
            line.iter()
                .filter_map(|&index| {
                    let painted = spans[index].page_bbox();
                    (painted.width > 0.0
                        && painted.width <= max_snap_width
                        && painted.left() < split_x
                        && painted.right() > split_x)
                        .then_some(painted.left())
                })
                .min_by(f32::total_cmp)
        })
        .collect::<Vec<_>>();
    left_edges.sort_by(f32::total_cmp);

    for (start, &left_edge) in left_edges.iter().enumerate() {
        let aligned_count = left_edges[start..]
            .iter()
            .take_while(|&&candidate| candidate - left_edge <= DENSE_COLUMN_SPLIT_SNAP_X_TOLERANCE_PTS)
            .count();
        if aligned_count >= MIN_DENSE_COLUMN_SPLIT_LINES {
            return Some(left_edge);
        }
    }
    None
}

/// A page region between two consecutive boundary (furniture) lines, in
/// document order.
enum Band {
    /// Ordinary column content: span indices in their existing top-to-bottom,
    /// left-to-right order, offered to `reorder_band_columns` below.
    Content(Vec<usize>),
    /// A single boundary line, emitted where it already sits and never
    /// folded into either column.
    Boundary(SpanLine),
}

/// True if `line` is furniture that separates two bands rather than column
/// content: full-width by `FULL_WIDTH_FURNITURE_FRACTION` (the pre-existing
/// signal), or straddling the page's gutter (`left < split_x < right` for one
/// of its spans). The straddle test is what per-line segmentation adds: it
/// catches furniture narrower than the width threshold that a single
/// whole-page projection could not tell apart from real column content.
fn line_is_boundary(
    spans: &[xberg_native_pdf::layout::TextSpan],
    line: &SpanLine,
    furniture_width: f32,
    split_x: f32,
) -> bool {
    line.iter().any(|&index| {
        let painted = spans[index].page_bbox();
        painted.width >= furniture_width || (painted.left() < split_x && painted.right() > split_x)
    })
}

/// Smallest baseline step, in ems of the larger type on either side, between two inked page
/// lines that makes the empty band between them a story break. Lines step about 1.2 em and a
/// section heading opens about 2.5 em below the text above it; 2209.05611 page 9 leaves 5.4 em
/// between its two-column text and its two-column references.
const STORY_BREAK_MIN_STEP_EM: f32 = 4.0;

/// Split the page's lines into bands at boundary lines (the band-splitting
/// step). Consecutive non-boundary lines accumulate into one `Content` band;
/// each boundary line becomes its own single-line `Boundary` band in place,
/// so it stays between the band above it and the band below it.
///
/// A content band also ends at a story break (`opens_story`): an empty band across both
/// columns, which both end above and resume below, between two blocks of columns, each read column by
/// column before the next. Read as one band, the columns ran down the whole page,
/// so 2209.05611's references opened inside its conclusion and its acknowledgments
/// followed the first column of references. A story too small to reorder on its own
/// (`MIN_DENSE_COLUMN_SPANS_PER_SIDE` inked spans a side) stays joined to its neighbour.
///
/// A line that closes the column set (`closes_band`) is a boundary too: a short line set under
/// one column read as that column's last line, between the two halves of the set.
fn build_bands(
    spans: &[xberg_native_pdf::layout::TextSpan],
    lines: &[SpanLine],
    furniture_width: f32,
    split_x: f32,
) -> Vec<Band> {
    let mut bands = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    let mut last_inked_line: Option<usize> = None;
    let mut band_start = 0usize;
    for (line_index, line) in lines.iter().enumerate() {
        let inked = line.iter().any(|&index| span_has_ink(&spans[index]));
        let boundary = line_is_boundary(spans, line, furniture_width, split_x)
            || (inked && closes_band(spans, lines, band_start, line_index, furniture_width, split_x));
        if !boundary {
            if inked
                && last_inked_line.is_some_and(|above| opens_story(spans, lines, above, line_index, split_x))
                && can_reorder_alone(spans, &current, split_x)
            {
                bands.push(Band::Content(std::mem::take(&mut current)));
                band_start = line_index;
            }
            current.extend(line.iter().copied());
        } else {
            if !current.is_empty() {
                bands.push(Band::Content(std::mem::take(&mut current)));
            }
            band_start = line_index + 1;
            bands.push(Band::Boundary(line.clone()));
        }
        if inked {
            last_inked_line = Some(line_index);
        }
    }
    if !current.is_empty() {
        bands.push(Band::Content(current));
    }
    merge_starved_stories(spans, bands, split_x)
}

/// Whether `lines[index]`, a line of the band that starts at `lines[band_start]`, closes the
/// column set (`closes_column_set`): no column text follows it in the band, and it is set below
/// the columns above it.
fn closes_band(
    spans: &[xberg_native_pdf::layout::TextSpan],
    lines: &[SpanLine],
    band_start: usize,
    index: usize,
    furniture_width: f32,
    split_x: f32,
) -> bool {
    let inked = |line: &SpanLine| line.iter().any(|&span| span_has_ink(&spans[span]));
    if lines[index + 1..]
        .iter()
        .take_while(|line| !line_is_boundary(spans, line, furniture_width, split_x))
        .any(inked)
    {
        return false;
    }
    let Some(tail) = column_line_of(spans, &lines[index], split_x) else {
        return false;
    };
    let above: Vec<ColumnLine> = lines[band_start..index]
        .iter()
        .filter_map(|line| column_line_of(spans, line, split_x))
        .collect();
    closes_column_set(&above, &tail)
}

/// Largest distance, in ems, from a story break at which both columns must show text on each
/// side of it.
const STORY_EDGE_EM: f32 = 2.0;

/// Whether `lines[below]` opens a story under `lines[above]`, the inked line before it: the
/// baseline step is at least [`STORY_BREAK_MIN_STEP_EM`], and both columns end within
/// [`STORY_EDGE_EM`] above the break and resume within it below. A column that only pauses
/// beside a figure on the other side (2303.08597's abstract beside its Fig. 1) leaves one side
/// empty at the break, and its column keeps reading down.
fn opens_story(
    spans: &[xberg_native_pdf::layout::TextSpan],
    lines: &[SpanLine],
    above: usize,
    below: usize,
    split_x: f32,
) -> bool {
    let (Some(above_y), Some(below_y)) = (line_y_of(spans, &lines[above]), line_y_of(spans, &lines[below])) else {
        return false;
    };
    let em = line_type_size(spans, &lines[above]).max(line_type_size(spans, &lines[below]));
    let step = above_y - below_y;
    if !(em > 0.0 && step.is_finite() && step >= STORY_BREAK_MIN_STEP_EM * em) {
        return false;
    }
    let window = STORY_EDGE_EM * em;
    let ends_above = lines[..=above]
        .iter()
        .rev()
        .take_while(|line| line_y_of(spans, line).is_some_and(|y| y - above_y <= window));
    let resumes_below = lines[below..]
        .iter()
        .take_while(|line| line_y_of(spans, line).is_some_and(|y| below_y - y <= window));
    fills_both_columns(spans, ends_above, split_x) && fills_both_columns(spans, resumes_below, split_x)
}

fn line_y_of(spans: &[xberg_native_pdf::layout::TextSpan], line: &SpanLine) -> Option<f32> {
    line.first().map(|&index| spans[index].reading_order_y())
}

/// Whether `lines` hold inked spans on both sides of `split_x`.
fn fills_both_columns<'a>(
    spans: &[xberg_native_pdf::layout::TextSpan],
    lines: impl Iterator<Item = &'a SpanLine>,
    split_x: f32,
) -> bool {
    let (mut left, mut right) = (false, false);
    for &index in lines.flatten() {
        if span_has_ink(&spans[index]) {
            if spans[index].page_bbox().x < split_x {
                left = true;
            } else {
                right = true;
            }
        }
    }
    left && right
}

/// Whether `band` holds enough inked spans on each side of `split_x` for
/// [`reorder_band_columns`] to consider it.
fn can_reorder_alone(spans: &[xberg_native_pdf::layout::TextSpan], band: &[usize], split_x: f32) -> bool {
    let inked = |left: bool| {
        band.iter()
            .filter(|&&index| span_has_ink(&spans[index]) && (spans[index].page_bbox().x < split_x) == left)
            .count()
    };
    inked(true) >= MIN_DENSE_COLUMN_SPANS_PER_SIDE && inked(false) >= MIN_DENSE_COLUMN_SPANS_PER_SIDE
}

/// Fold a content band that followed another content band at a story break back into it when
/// it is too small to reorder alone. Only a story break puts two content bands side by side.
fn merge_starved_stories(spans: &[xberg_native_pdf::layout::TextSpan], bands: Vec<Band>, split_x: f32) -> Vec<Band> {
    let mut merged: Vec<Band> = Vec::with_capacity(bands.len());
    for band in bands {
        if let Band::Content(mut indices) = band {
            if let Some(Band::Content(above)) = merged.last_mut()
                && !can_reorder_alone(spans, &indices, split_x)
            {
                above.append(&mut indices);
                continue;
            }
            merged.push(Band::Content(indices));
        } else {
            merged.push(band);
        }
    }
    merged
}

/// Try to reorder one content band column-major (per-band column detection).
///
/// Splits the band's spans on `split_x`, then applies the same density
/// (`MIN_DENSE_COLUMN_SPANS_PER_SIDE`) and `classify_region` gates the
/// original whole-page repair used, scoped to this band alone. A band with
/// too few spans on either side, or that fails the prose/reference
/// classification, stays in its existing order — a table or form band is not
/// corrupted by a prose band elsewhere on the same page.
///
/// GH#1655: the density gate counts only inked spans, not raw indices -- a stack of
/// hanging-number tab spaces or blank-line spans on one side must not be able to
/// manufacture a false quorum. `left`/`right` themselves still carry every span,
/// whitespace included, into `classify_region` and the emitted order below: only
/// what gets *counted* changes, not what gets *emitted*, or content would be dropped. ~keep
fn reorder_band_columns(
    spans: &[xberg_native_pdf::layout::TextSpan],
    band: &[usize],
    split_x: f32,
) -> Option<Vec<usize>> {
    let (left, right): (Vec<usize>, Vec<usize>) = band
        .iter()
        .copied()
        .partition(|&index| spans[index].page_bbox().x < split_x);
    let left_ink = left.iter().filter(|&&index| span_has_ink(&spans[index])).count();
    let right_ink = right.iter().filter(|&&index| span_has_ink(&spans[index])).count();
    if left_ink < MIN_DENSE_COLUMN_SPANS_PER_SIDE || right_ink < MIN_DENSE_COLUMN_SPANS_PER_SIDE {
        return None;
    }
    let left_reorderable = xberg_native_pdf::layout::classify_region(spans, &left).is_reorderable_column();
    let right_reorderable = xberg_native_pdf::layout::classify_region(spans, &right).is_reorderable_column();
    if !left_reorderable && !right_reorderable {
        return None;
    }
    if !(left_reorderable && right_reorderable)
        && cross_gutter_row_pairing_fraction(spans, band, split_x) > MAX_CROSS_GUTTER_ROW_PAIRING_FRACTION
    {
        return None;
    }
    let left = if left_reorderable {
        left
    } else {
        order_region_by_panels(spans, left)
    };
    let right = if right_reorderable {
        right
    } else {
        order_region_by_panels(spans, right)
    };
    // Right-to-left columns read the right one first; the band's own letters decide. ~keep
    let (first, second) = if xberg_native_pdf::text::region_reads_right_to_left(
        band.iter().map(|&index| spans[index].text.as_str()),
        spans.iter().map(|span| span.text.as_str()),
    ) {
        (right, left)
    } else {
        (left, right)
    };
    Some(first.into_iter().chain(second).collect())
}

/// Group one region's spans into visual rows, top-to-bottom then left-to-right.
fn region_rows(spans: &[xberg_native_pdf::layout::TextSpan], region: &[usize]) -> Vec<SpanLine> {
    let mut order = region.to_vec();
    xberg_native_pdf::layout::column_tail::sort_by_exact_y_reading_order(
        &mut order,
        |&index| spans[index].reading_order_y(),
        |&index| spans[index].bbox.x,
        |&index| spans[index].wmode != 0,
        |&index| !spans[index].text.trim().is_empty(),
    );
    group_into_lines(spans, &order)
}

/// Fraction of the band's rows that place spans on both sides of `split_x`.
///
/// One table with a label column and a value column pairs every row across the
/// gutter; two regions that merely sit side by side (a table beside a prose
/// column, each on its own leading) pair almost none. That is the difference
/// between a page whose rows carry the meaning and a page whose regions do.
///
/// GH#1655: only inked spans count as pairing evidence -- a whitespace span on the
/// far side of `split_x` (the number-to-title tab of a hanging-number heading) must
/// not be able to fake a row pairing and suppress a legitimate reorder. ~keep
pub(super) fn cross_gutter_row_pairing_fraction(
    spans: &[xberg_native_pdf::layout::TextSpan],
    band: &[usize],
    split_x: f32,
) -> f32 {
    let rows = region_rows(spans, band);
    if rows.is_empty() {
        return 0.0;
    }
    let paired = rows
        .iter()
        .filter(|row| {
            row.iter()
                .any(|&index| span_has_ink(&spans[index]) && spans[index].page_bbox().x < split_x)
                && row
                    .iter()
                    .any(|&index| span_has_ink(&spans[index]) && spans[index].page_bbox().x >= split_x)
        })
        .count();
    paired as f32 / rows.len() as f32
}

/// True when `text` is a bare numeric cell rather than a label.
///
/// `-` is deliberately excluded: a range label such as `18-24` is a row label,
/// not a value, and admitting it would make a label column read as numeric.
fn is_numeric_cell(text: &str) -> bool {
    let trimmed = text.trim();
    !trimmed.is_empty()
        && trimmed
            .chars()
            .all(|character| character.is_ascii_digit() || matches!(character, '.' | ',' | '%'))
}

/// Fewest rows with a number on each side of a split that make it a table's cell gap.
const MIN_NUMERIC_TABLE_ROWS_AT_SPLIT: usize = 3;
/// Widest left cell, in ems of its own type, that is a row label rather than prose.
const MAX_TABLE_LABEL_CELL_EM: f32 = 8.0;

/// True when every word of `text` is a table number: digits with separators, a sign, a
/// percent sign, enclosing parentheses or brackets, or an exponent (`(5.2E-4)`).
fn is_table_number(text: &str) -> bool {
    let mut words = text.split_whitespace().peekable();
    words.peek().is_some()
        && words.all(|word| {
            let bare = word
                .trim_matches(|character| matches!(character, '(' | ')' | '[' | ']' | '%' | '+' | '±'))
                .replace(',', "")
                .replace('\u{2212}', "-");
            bare.chars().any(|character| character.is_ascii_digit()) && bare.parse::<f64>().is_ok()
        })
}

/// Most lines with a word, as a share of the lines down to a table's last row, on a page that starts
/// with its table: the title and the column heads.
const MAX_PROSE_LINES_IN_TABLE: f32 = 0.1;

/// The index of the last line of a numeric table whose value cells the split at `split_x` runs
/// between, or `None` when it does not run between such cells: at least
/// [`MIN_NUMERIC_TABLE_ROWS_AT_SPLIT`] lines have a number just right of it and a number or a
/// short label just left of it, and they are at least three in five of the lines with ink on
/// both sides of it.
///
/// 1602.03238 page 22 is a single column page with two centred four-column price tables. Every
/// row's widest gap is the one before its last value column, so the rows out-voted the page
/// and the tables were read as a block of three columns followed by the fourth. A prose column
/// beside the gutter is never a number, so a two-column page keeps its split even when a table
/// sits in one of its columns. The XY-cut refuses the same cut (`cuts_numeric_table_rows` in
/// xberg-native-pdf's reading order).
///
/// A lone bullet is no cell. The text layer of a scan reads a decimal point as one, so the value after
/// it stands behind that mark (#5009). ~keep
fn numeric_table_cut_by_split(
    spans: &[xberg_native_pdf::layout::TextSpan],
    lines: &[SpanLine],
    split_x: f32,
) -> Option<usize> {
    let mut paired = 0usize;
    let mut numeric = 0usize;
    let mut last_row = None;
    for (line_index, line) in lines.iter().enumerate() {
        let mut left: Option<&TextSpan> = None;
        let mut right: Option<&TextSpan> = None;
        let mut crossed = false;
        for span in line
            .iter()
            .map(|&index| &spans[index])
            .filter(|span| span_has_ink(span))
        {
            let painted = span.page_bbox();
            let is_misread_point = span.text.trim().chars().all(|character| character == '\u{2022}');
            if is_misread_point && (painted.right() <= split_x || painted.left() >= split_x) {
                continue;
            }
            if painted.right() <= split_x {
                if left.is_none_or(|nearest| painted.right() > nearest.page_bbox().right()) {
                    left = Some(span);
                }
            } else if painted.left() >= split_x {
                if right.is_none_or(|nearest| painted.left() < nearest.page_bbox().left()) {
                    right = Some(span);
                }
            } else {
                crossed = true;
            }
        }
        let (false, Some(left), Some(right)) = (crossed, left, right) else {
            continue;
        };
        paired += 1;
        let left_is_cell =
            is_table_number(&left.text) || left.page_bbox().width < MAX_TABLE_LABEL_CELL_EM * left.font_size;
        if left_is_cell && is_table_number(right.text.trim_start_matches('\u{2022}')) {
            numeric += 1;
            last_row = Some(line_index);
        }
    }
    last_row.filter(|_| numeric >= MIN_NUMERIC_TABLE_ROWS_AT_SPLIT && numeric * 5 >= paired * 3)
}

/// Left-edge x positions that at least `MIN_DENSE_COLUMN_SPLIT_LINES` distinct
/// rows agree on — the region's column grid.
fn strong_column_edges(spans: &[xberg_native_pdf::layout::TextSpan], rows: &[SpanLine]) -> Vec<f32> {
    let mut edges: Vec<(f32, usize)> = rows
        .iter()
        .enumerate()
        .flat_map(|(row_index, row)| {
            row.iter()
                .filter(|&&index| is_unrotated(&spans[index]))
                .map(move |&index| (index, row_index))
        })
        .map(|(index, row_index)| (spans[index].page_bbox().left(), row_index))
        .collect();
    edges.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut columns = Vec::new();
    let mut cluster: Vec<(f32, usize)> = Vec::new();
    for edge in edges {
        let split = cluster
            .first()
            .is_some_and(|&(first, _)| edge.0 - first > DENSE_COLUMN_SPLIT_SNAP_X_TOLERANCE_PTS);
        if split {
            push_supported_column(&mut columns, &cluster);
            cluster.clear();
        }
        cluster.push(edge);
    }
    push_supported_column(&mut columns, &cluster);
    columns
}

fn push_supported_column(columns: &mut Vec<f32>, cluster: &[(f32, usize)]) {
    let Some(&(first, _)) = cluster.first() else {
        return;
    };
    let mut supporting: Vec<usize> = cluster.iter().map(|&(_, row)| row).collect();
    supporting.sort_unstable();
    supporting.dedup();
    if supporting.len() >= MIN_DENSE_COLUMN_SPLIT_LINES {
        columns.push(first);
    }
}

/// Index of the rightmost column whose left edge is at or left of `x`.
fn column_index_for_x(columns: &[f32], x: f32) -> Option<usize> {
    columns
        .iter()
        .rposition(|&column| x >= column - DENSE_COLUMN_SPLIT_SNAP_X_TOLERANCE_PTS)
}

/// Column indices at which a repeated label/value panel restarts, i.e. a
/// predominantly textual column immediately following a predominantly numeric one.
fn panel_boundary_columns(
    spans: &[xberg_native_pdf::layout::TextSpan],
    rows: &[SpanLine],
    columns: &[f32],
) -> Vec<usize> {
    let mut totals = vec![0usize; columns.len()];
    let mut numeric = vec![0usize; columns.len()];
    for &index in rows.iter().flatten() {
        if let Some(column) = column_index_for_x(columns, spans[index].page_bbox().left()) {
            totals[column] += 1;
            numeric[column] += usize::from(is_numeric_cell(&spans[index].text));
        }
    }
    let fraction = |column: usize| {
        if totals[column] == 0 {
            return None;
        }
        Some(numeric[column] as f32 / totals[column] as f32)
    };
    (0..columns.len().saturating_sub(1))
        .filter(|&column| {
            let (Some(value), Some(label)) = (fraction(column), fraction(column + 1)) else {
                return false;
            };
            value >= MIN_PANEL_VALUE_COLUMN_NUMERIC_FRACTION && label <= MAX_PANEL_LABEL_COLUMN_NUMERIC_FRACTION
        })
        .map(|column| column + 1)
        .collect()
}

fn panels_are_wide_enough(boundaries: &[usize], column_count: usize) -> bool {
    let mut start = 0usize;
    for &boundary in boundaries {
        if boundary.saturating_sub(start) < MIN_COLUMNS_PER_PANEL {
            return false;
        }
        start = boundary;
    }
    column_count.saturating_sub(start) >= MIN_COLUMNS_PER_PANEL
}

/// True when `row`'s spans sit on the column grid rather than running across it.
///
/// A caption or title inside the region is ordinary prose: its words land between
/// the column edges, not on them.
fn row_follows_column_grid(spans: &[xberg_native_pdf::layout::TextSpan], row: &SpanLine, columns: &[f32]) -> bool {
    if row.is_empty() {
        return false;
    }
    let aligned = row
        .iter()
        .filter(|&&index| {
            let left = spans[index].page_bbox().left();
            columns
                .iter()
                .any(|&column| (left - column).abs() <= DENSE_COLUMN_SPLIT_SNAP_X_TOLERANCE_PTS)
        })
        .count();
    aligned as f32 / row.len() as f32 >= MIN_GRID_ROW_COLUMN_ALIGNMENT_FRACTION
}

/// Reorder a non-prose region panel-major (GH#1545's second symptom).
///
/// A statistics table that repeats the same label/value pair across the page
/// ("Sex % Sex %") welds its two halves on every row when the region is emitted
/// row-major. The panel boundary is not findable by gutter width — it is a few
/// tenths of a point wider than a word space — so it is recovered from the column
/// grid instead. Returns `region` unchanged whenever the grid does not clearly
/// support a split, so an ordinary table is never rearranged on a guess.
fn order_region_by_panels(spans: &[xberg_native_pdf::layout::TextSpan], region: Vec<usize>) -> Vec<usize> {
    let rows = region_rows(spans, &region);
    let columns = strong_column_edges(spans, &rows);
    if columns.len() < MIN_PANEL_SPLIT_COLUMNS {
        return region;
    }
    let boundaries = panel_boundary_columns(spans, &rows, &columns);
    if boundaries.is_empty() || !panels_are_wide_enough(&boundaries, columns.len()) {
        return region;
    }

    let leading = rows
        .iter()
        .take_while(|row| !row_follows_column_grid(spans, row, &columns))
        .count();
    if rows[leading..]
        .iter()
        .any(|row| !row_follows_column_grid(spans, row, &columns))
    {
        return region;
    }

    let panel_of = |index: usize| {
        let column = column_index_for_x(&columns, spans[index].page_bbox().left());
        boundaries
            .iter()
            .filter(|&&boundary| column.is_some_and(|column| column >= boundary))
            .count()
    };
    let mut ordered: Vec<usize> = rows[..leading].iter().flatten().copied().collect();
    for panel in 0..=boundaries.len() {
        for row in &rows[leading..] {
            ordered.extend(row.iter().copied().filter(|&index| panel_of(index) == panel));
        }
    }
    ordered
}

/// Concatenate bands into the final emission order (the emission-ordering
/// step).
///
/// Each boundary line is emitted between the band above it and the band
/// below it, in true document order — solving the mid-column-furniture
/// placement a single global sort key could not, as a direct consequence of
/// segmenting by band instead of assigning every span one global column
/// position. Returns `None` if not a single band qualified for the column
/// reorder, so the caller can leave `spans` completely untouched rather than
/// apply a no-op permutation.
fn emit_band_order(spans: &[xberg_native_pdf::layout::TextSpan], bands: Vec<Band>, split_x: f32) -> Option<Vec<usize>> {
    let mut any_reordered = false;
    let mut order = Vec::new();
    for band in bands {
        match band {
            Band::Boundary(line) => order.extend(line),
            Band::Content(indices) => match reorder_band_columns(spans, &indices, split_x) {
                Some(reordered) => {
                    any_reordered = true;
                    order.extend(reordered);
                }
                None => order.extend(indices),
            },
        }
    }
    any_reordered.then_some(order)
}

/// Reorder `spans` in place to match `order`, a permutation of
/// `0..spans.len()`.
fn apply_span_order(spans: &mut [xberg_native_pdf::layout::TextSpan], order: &[usize]) {
    let mut taken: Vec<Option<xberg_native_pdf::layout::TextSpan>> =
        spans.iter_mut().map(|span| Some(std::mem::take(span))).collect();
    for (slot, &source) in spans.iter_mut().zip(order) {
        *slot = taken[source].take().expect("each source index is used exactly once");
    }
}

/// Reorder a dense two-column page (issue #1397) that xberg_native_pdf's own
/// `ColumnAware` reading order fails to split.
///
/// Unlike `reorder_sparse_two_column_page` above (which repairs a single
/// guarded four-span sentence), this targets the common case of a full page
/// of two-column body text. GH#1397 follow-up: rather than one global
/// left/right partition, the page is first segmented into horizontal bands at
/// gutter-crossing ("boundary") lines (`build_bands`), and column detection —
/// gutter position via `detect_split_x`, split gate and `classify_region` via
/// `reorder_band_columns` — runs independently per band. A band with a clean
/// gutter splits into two columns; a band without one (or one that fails the
/// prose/reference gate) stays in its existing order; a boundary line is
/// simply emitted where it already sits, between the bands on either side of
/// it.
///
/// This resolves both gaps the earlier single-projection approach left open:
/// furniture narrower than `FULL_WIDTH_FURNITURE_FRACTION` that still crosses
/// the gutter no longer corrupts the *other* lines' gutter evidence (each
/// line's internal gap is checked in isolation), and furniture strictly
/// between the columns' vertical extent lands at its true interleaved
/// position (its own band boundary) instead of a global "after the left
/// column, before the right column" placeholder.
///
/// KNOWN LIMITATIONS (still unhandled): the gutter x-position itself
/// (`split_x`) is detected once for the whole page and reused for every
/// band's left/right partition and for the boundary straddle test — a
/// document whose true gutter shifts between bands (e.g. a differently
/// laid-out region after a full-width figure) is not re-detected per band.
/// Splitting the page into many small bands (frequent short furniture between
/// brief paragraphs) can also starve individual bands of the
/// `MIN_DENSE_COLUMN_SPANS_PER_SIDE` spans-per-side the reorder gate requires,
/// even though the page as a whole is clearly two columns. And columns whose
/// body lines are not row-aligned at all (no line ever has spans from both
/// sides within `LINE_Y_TOLERANCE_PTS`) can starve `detect_split_x` of the
/// per-line evidence it needs.
pub(crate) fn reorder_dense_two_column_page(spans: &mut [xberg_native_pdf::layout::TextSpan], page_width: f32) -> bool {
    let Some(final_order) = dense_two_column_order(spans, page_width) else {
        return false;
    };
    apply_span_order(spans, &final_order);
    true
}

/// Rotated spans whose painted page-space box is not inside one of the two upright columns.
/// Their flattened box is not column content: a sideways line in the gutter or a margin stamp
/// would otherwise be assigned to a column or split the bands beside it.
fn rotated_spans_off_columns(spans: &[xberg_native_pdf::layout::TextSpan], split_x: f32) -> Vec<usize> {
    let Some((left, right)) = upright_column_extents(spans, split_x) else {
        return Vec::new();
    };
    spans
        .iter()
        .enumerate()
        .filter(|(_, span)| {
            if is_unrotated(span) || span.text.trim().is_empty() {
                return false;
            }
            let box_ = span.page_bbox();
            let overlaps = |(lo, hi): (f32, f32)| box_.x < hi && box_.right() > lo;
            overlaps(left) == overlaps(right)
        })
        .map(|(index, _)| index)
        .collect()
}

/// Put the rotated spans held out of the band order around the columns: a line in the gutter
/// above the columns reads first, every other held-out run last, each in top-to-bottom order.
fn place_separate_rotated_spans(
    spans: &[xberg_native_pdf::layout::TextSpan],
    order: Vec<usize>,
    separate: Vec<usize>,
    split_x: f32,
) -> Vec<usize> {
    let mut ys: Vec<f32> = spans
        .iter()
        .filter(|span| is_unrotated(span) && !span.text.trim().is_empty())
        .map(|span| span.reading_order_y())
        .collect();
    ys.sort_by(f32::total_cmp);
    let midpoint = if ys.is_empty() {
        f32::NAN
    } else {
        (ys[0] + ys[ys.len() - 1]) * 0.5
    };
    let column_extents = upright_column_extents(spans, split_x);
    let mut separate = separate;
    separate.sort_by(|&a, &b| {
        let (sa, sb) = (&spans[a], &spans[b]);
        xberg_native_pdf::layout::column_tail::page_vertical_anchor(sb)
            .total_cmp(&xberg_native_pdf::layout::column_tail::page_vertical_anchor(sa))
    });
    let mut start = 0;
    while start < separate.len() {
        let anchor = xberg_native_pdf::layout::column_tail::page_vertical_anchor(&spans[separate[start]]);
        let mut end = start + 1;
        while end < separate.len()
            && xberg_native_pdf::layout::column_tail::page_vertical_anchor(&spans[separate[end]]).total_cmp(&anchor)
                == std::cmp::Ordering::Equal
        {
            end += 1;
        }
        xberg_native_pdf::layout::column_tail::sort_row_reading_order(
            &mut separate[start..end],
            |&index| spans[index].reading_order_y(),
            |&index| spans[index].bbox.x,
            |&index| spans[index].wmode != 0,
            |&index| !spans[index].text.trim().is_empty(),
        );
        start = end;
    }
    let mut leading = Vec::new();
    let mut trailing = Vec::new();
    for index in separate {
        let span = &spans[index];
        let painted = span.page_bbox();
        let in_gutter = column_extents.is_some_and(|(left, right)| painted.x >= left.1 && painted.right() <= right.0);
        let anchor = xberg_native_pdf::layout::column_tail::page_vertical_anchor(span);
        if in_gutter && anchor.is_finite() && midpoint.is_finite() && anchor >= midpoint {
            leading.push(index);
        } else {
            trailing.push(index);
        }
    }
    leading.into_iter().chain(order).chain(trailing).collect()
}

/// Fewest letters in a row that make a word of prose. A misread table cell holds one or two.
const MIN_PROSE_WORD_LETTERS: usize = 3;

/// Whether `line` holds a word of prose rather than the cells of a table row.
fn line_holds_a_word(spans: &[TextSpan], line: &SpanLine) -> bool {
    line.iter().any(|&index| {
        spans[index]
            .text
            .split(|character: char| !character.is_alphabetic())
            .any(|word| word.chars().count() >= MIN_PROSE_WORD_LETTERS)
    })
}

/// Farthest a heading's centre stands from the centre of the text below it, as a share of the width.
const MAX_HEADING_OFFSET_FRACTION: f32 = 0.05;
/// Nearest a centred heading starts to the left edge of that text, as a share of the width. A line of
/// two columns starts at the edge of the left one, or in the right one.
const MIN_HEADING_INDENT_FRACTION: f32 = 0.2;

/// Whether `line` is a heading centred on the text between `left` and `right`. The gaps between its
/// words prove nothing: a scan's text layer can draw a word narrower than it is printed. ~keep
fn line_is_centred_heading(spans: &[TextSpan], line: &[usize], left: f32, right: f32) -> bool {
    let inked = || {
        line.iter()
            .map(|&index| &spans[index])
            .filter(|span| span_has_ink(span))
    };
    let start = inked()
        .map(|span| span.page_bbox().left())
        .fold(f32::INFINITY, f32::min);
    let end = inked()
        .map(|span| span.page_bbox().right())
        .fold(f32::NEG_INFINITY, f32::max);
    let width = right - left;
    start - left > MIN_HEADING_INDENT_FRACTION * width
        && ((start + end) - (left + right)).abs() * 0.5 <= MAX_HEADING_OFFSET_FRACTION * width
}

/// The end of the printed row that starts at `lines[start]`. A scan's text layer can draw the words of
/// one row a point apart, which makes two lines of it. ~keep
fn printed_row_end(spans: &[TextSpan], lines: &[SpanLine], start: usize) -> usize {
    let extent = |line: &SpanLine| {
        line.iter()
            .map(|&index| spans[index].page_bbox())
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(bottom, top), painted| {
                (bottom.min(painted.y), top.max(painted.y + painted.height))
            })
    };
    let (bottom, top) = extent(&lines[start]);
    let same_row = |line: &&SpanLine| {
        let (next_bottom, next_top) = extent(line);
        let shared = top.min(next_top) - bottom.max(next_bottom);
        shared > 0.5 * (top - bottom).min(next_top - next_bottom)
    };
    start + 1 + lines[start + 1..].iter().take_while(same_row).count()
}

/// The order of a page whose text below a numeric table stands in two columns: the page as it is down
/// to the table's last row and the heading below it, then the columns with the gutter of the
/// remaining lines alone. `None` when those lines have no columns to reorder. ~keep
fn order_columns_below_table(spans: &[TextSpan], lines_below: &[SpanLine], page_width: f32) -> Option<Vec<usize>> {
    let mut first_prose = 0;
    loop {
        if first_prose == lines_below.len() {
            return None;
        }
        let end = printed_row_end(spans, lines_below, first_prose);
        if lines_below[first_prose..end]
            .iter()
            .any(|line| line_holds_a_word(spans, line))
        {
            break;
        }
        first_prose = end;
    }
    let lines = &lines_below[first_prose..];
    let boxes = || lines.iter().flatten().map(|&index| spans[index].page_bbox());
    let left = boxes().map(|painted| painted.left()).fold(f32::INFINITY, f32::min);
    let right = boxes().map(|painted| painted.right()).fold(f32::NEG_INFINITY, f32::max);
    let mut heading: Vec<usize> = Vec::new();
    let mut headings = 0;
    while headings < lines.len() {
        let end = printed_row_end(spans, lines, headings);
        let mut row: Vec<usize> = lines[headings..end].iter().flatten().copied().collect();
        if !line_is_centred_heading(spans, &row, left, right) {
            break;
        }
        row.sort_by(|&a, &b| spans[a].page_bbox().left().total_cmp(&spans[b].page_bbox().left()));
        heading.extend(row);
        headings = end;
    }
    let mut below: Vec<usize> = lines[headings..].iter().flatten().copied().collect();
    below.sort_unstable();
    let columns: Vec<TextSpan> = below.iter().map(|&index| spans[index].clone()).collect();
    let columns = dense_two_column_order(&columns, page_width)?;
    let mut order: Vec<usize> = (0..spans.len())
        .filter(|index| below.binary_search(index).is_err() && !heading.contains(index))
        .collect();
    order.extend(heading);
    order.extend(columns.into_iter().map(|position| below[position]));
    Some(order)
}

fn dense_two_column_order(spans: &[xberg_native_pdf::layout::TextSpan], page_width: f32) -> Option<Vec<usize>> {
    if spans.len() > MAX_DENSE_COLUMN_SPANS {
        tracing::debug!(
            target: "xberg::pdf::column_split",
            span_count = spans.len(),
            limit = MAX_DENSE_COLUMN_SPANS,
            "dense two-column reorder skipped on a page above the span budget"
        );
        return None;
    }
    let content_left = spans
        .iter()
        .map(|span| span.page_bbox().x)
        .fold(f32::INFINITY, f32::min);
    let content_right = spans
        .iter()
        .map(|span| span.page_bbox().right())
        .fold(f32::NEG_INFINITY, f32::max);
    if spans.len() < 2 || content_right - content_left < MIN_DENSE_COLUMN_CONTENT_WIDTH_PTS {
        return None;
    }

    let order = spans_sorted_top_to_bottom(spans);
    let lines = group_into_lines(spans, &order);
    let detected_split_x = detect_split_x(spans, &lines, page_width)?;
    let split_x = snap_split_left_of_hanging_labels(spans, &lines, page_width, detected_split_x);
    let split_x = redirect_split_out_of_content(spans, &lines, page_width, split_x);
    if let Some(last_row) = numeric_table_cut_by_split(spans, &lines, split_x) {
        tracing::debug!(
            target: "xberg::pdf::column_split",
            split_x,
            "dense two-column split refused between a numeric table's value cells"
        );
        // A page with prose beside or above its table is left to the other ordering rules. ~keep
        let (above, below) = lines.split_at(last_row + 1);
        let prose = above.iter().filter(|line| line_holds_a_word(spans, line)).count();
        return (prose as f32 <= MAX_PROSE_LINES_IN_TABLE * above.len() as f32)
            .then(|| order_columns_below_table(spans, below, page_width))
            .flatten();
    }

    let separate = rotated_spans_off_columns(spans, split_x);
    let order: Vec<usize> = if separate.is_empty() {
        order
    } else {
        let separate_set: HashSet<usize> = separate.iter().copied().collect();
        order
            .into_iter()
            .filter(|index| !separate_set.contains(index))
            .collect()
    };
    let lines = if separate.is_empty() {
        lines
    } else {
        group_into_lines(spans, &order)
    };
    let bands = build_bands(spans, &lines, NO_WIDTH_FURNITURE, split_x);
    let mut final_order = emit_band_order(spans, bands, split_x)?;
    if !separate.is_empty() {
        final_order = place_separate_rotated_spans(spans, final_order, separate, split_x);
    }
    margin_notes::gather_interleaved_margin_notes(spans, page_width, &mut final_order);

    tracing::debug!(
        target: "xberg::pdf::column_split",
        detected_split_x,
        final_split_x = split_x,
        page_width,
        span_count = spans.len(),
        "dense two-column page reordered"
    );
    Some(final_order)
}

fn is_paired_table_cell(span: &TextSpan, first: &TextSpan) -> bool {
    is_horizontal_ltr(span)
        && span.page_rotation_applied == 0
        && span.text_rise == 0.0
        && span.mcid.is_none()
        && span.mcid_scope == first.mcid_scope
        && span.artifact_type.is_none()
        && span.heading_level.is_none()
        && !span.split_boundary_before
        && !span.offset_semantic
        && span.font_size == first.font_size
        && span.font_name == first.font_name
        && span.font_weight == first.font_weight
        && span.is_italic == first.is_italic
        && !span.text.trim().is_empty()
        && !span.text.contains(['\r', '\n'])
        && !has_rtl_or_bidi_content(&span.text)
        && span.bbox.width > 0.0
        && span.bbox.height > 0.0
        && [span.bbox.x, span.bbox.y, span.bbox.right(), span.bbox.bottom()]
            .into_iter()
            .all(f32::is_finite)
}

fn paired_table_columns(
    spans: &[TextSpan],
    lines: &[SpanLine],
    left_x: f32,
    right_x: f32,
) -> Option<(Vec<usize>, Vec<usize>)> {
    let mut left = Vec::<usize>::new();
    let mut right = Vec::<usize>::new();
    for line in lines {
        let [label_index, tail @ ..] = line.as_slice() else {
            return None;
        };
        let label = &spans[*label_index];
        let above = left.last().map(|&index| &spans[index]);
        if label.bbox.x != left_x
            || above.is_some_and(|above| above.sequence >= label.sequence || above.bbox.y < label.bbox.bottom())
        {
            return None;
        }
        left.push(*label_index);
        match tail {
            [] => {}
            [value_index] => {
                let value = &spans[*value_index];
                // A producer may paint a wrapped left continuation before the value on
                // the label's baseline. It must finish that pair before the next pair starts. ~keep
                if value.bbox.x != right_x
                    || value.bbox.y != label.bbox.y
                    || above.is_some_and(|above| above.bbox.y < value.bbox.bottom())
                    || value.sequence <= label.sequence
                    || right
                        .last()
                        .is_some_and(|&index| spans[index].sequence >= label.sequence)
                {
                    return None;
                }
                right.push(*value_index);
            }
            _ => return None,
        }
    }
    Some((left, right))
}

/// Recover aligned label/value rows across a corridor too wide for the legacy
/// dense split. Both table-like columns and the top-level producer order must
/// agree on the pairs. The caller leaves structured and partial-page reads alone. ~keep
fn producer_paired_table_order(spans: &[TextSpan], page_index: usize, page_width: f32) -> Option<Vec<usize>> {
    let first = spans.first()?;
    if spans.len() < 2 * MIN_DENSE_COLUMN_SPLIT_LINES
        || !page_width.is_finite()
        || page_width <= 0.0
        || !first.font_size.is_finite()
        || first.font_size <= 0.0
        || first.mcid_scope != Some(McidScope::Page(u32::try_from(page_index).ok()?))
    {
        return None;
    }

    let other_x = spans.iter().find(|span| span.bbox.x != first.bbox.x)?.bbox.x;
    let left_x = first.bbox.x.min(other_x);
    let right_x = first.bbox.x.max(other_x);
    let legacy_max_gutter = page_width * MAX_DENSE_COLUMN_GUTTER_FRACTION;
    let mut sequences = HashSet::new();
    if !spans.iter().all(|span| {
        (span.bbox.x == right_x || (span.bbox.x == left_x && right_x - span.bbox.right() > legacy_max_gutter))
            && is_paired_table_cell(span, first)
            && sequences.insert(span.sequence)
    }) {
        return None;
    }

    let lines = group_into_lines(spans, &spans_sorted_top_to_bottom(spans));
    let (left, right) = paired_table_columns(spans, &lines, left_x, right_x)?;
    if right.len() < MIN_DENSE_COLUMN_SPLIT_LINES
        || right.len() == left.len()
        || right.len() as f32 / left.len() as f32 <= MAX_CROSS_GUTTER_ROW_PAIRING_FRACTION
        || lines.iter().flatten().copied().eq(0..spans.len())
        || classify_region(spans, &left) != RegionClass::Table
        || classify_region(spans, &right) != RegionClass::Table
    {
        return None;
    }
    Some(lines.into_iter().flatten().collect())
}

fn is_grouped_financial_amount(text: &str) -> bool {
    let Some((leading, groups)) = text.trim().split_once(',') else {
        return false;
    };
    (1..=3).contains(&leading.len())
        && leading.bytes().all(|byte| byte.is_ascii_digit())
        && groups
            .split(',')
            .all(|group| group.len() == 3 && group.bytes().all(|byte| byte.is_ascii_digit()))
}

fn matches_financial_row(spans: &[TextSpan], row: &[usize], first: &[usize]) -> bool {
    let label = &spans[row[0]];
    row.len() == first.len()
        && label.bbox.x == spans[first[0]].bbox.x
        && label.text.bytes().any(|byte| byte.is_ascii_alphabetic())
        && row[1..].iter().zip(&first[1..]).all(|(&index, &anchor)| {
            let span = &spans[index];
            span.bbox.y == label.bbox.y
                && (span.bbox.right() - spans[anchor].bbox.right()).abs() <= LINE_Y_TOLERANCE_PTS
                && is_grouped_financial_amount(&span.text)
        })
        && row
            .windows(2)
            .all(|pair| spans[pair[0]].bbox.right() < spans[pair[1]].bbox.x)
}

/// Recover only complete financial rectangles whose visual rows agree with the source paint order.
fn producer_financial_row_order(spans: &[TextSpan], page_index: usize) -> Option<(Vec<usize>, usize)> {
    let min_arity = super::table::DENSE_NUMERIC_MIN_RECURRING_TRACKS + 1;
    let first = spans.first()?;
    if spans.len() < min_arity * MIN_DENSE_COLUMN_SPLIT_LINES
        || !first.font_size.is_finite()
        || first.font_size <= 0.0
        || first.mcid_scope != Some(McidScope::Page(u32::try_from(page_index).ok()?))
        || !spans
            .iter()
            .all(|span| is_paired_table_cell(span, first) && span.color == first.color)
    {
        return None;
    }

    let order = spans_sorted_top_to_bottom(spans);
    if !order
        .windows(2)
        .all(|pair| spans[pair[0]].sequence < spans[pair[1]].sequence)
    {
        return None;
    }
    let lines = group_into_lines(spans, &order);
    let first_line = lines.first()?;
    if lines.len() < MIN_DENSE_COLUMN_SPLIT_LINES
        || first_line.len() < min_arity
        || !lines.iter().all(|row| matches_financial_row(spans, row, first_line))
        || !lines.windows(2).all(|pair| {
            let upper_baseline = spans[pair[0][0]].bbox.y;
            pair[1]
                .iter()
                .all(|&index| spans[index].bbox.bottom() <= upper_baseline)
        })
    {
        return None;
    }
    Some((order, first_line.len()))
}

const MIN_PROSE_PANEL_ROWS: usize = 3;
const PROSE_PANEL_START_TOLERANCE_EM: f32 = 0.5;

pub(super) fn certified_stepped_panel_rows(spans: &[TextSpan]) -> Option<Vec<Vec<usize>>> {
    let rows = xberg_native_pdf::pipeline::reading_order::xycut::certified_stepped_prose_rows(spans)?;
    let first = &spans[rows[0][0]];
    let tolerance = first.font_size * PROSE_PANEL_START_TOLERANCE_EM;
    let left = rows
        .iter()
        .filter(|row| (spans[row[0]].bbox.x - first.bbox.x).abs() < tolerance)
        .count();
    (left >= MIN_PROSE_PANEL_ROWS && rows.len() - left >= MIN_PROSE_PANEL_ROWS).then_some(rows)
}

fn render_stepped_panel_text(
    doc: &xberg_native_pdf::PdfDocument,
    page_index: usize,
    spans: &[TextSpan],
) -> Option<String> {
    let rows = certified_stepped_panel_rows(spans)?;
    if !untagged_upright_page(doc, page_index)
        || !doc
            .get_annotations(page_index)
            .is_ok_and(|annotations| annotations.is_empty())
    {
        return None;
    }

    let mut output = String::new();
    for (index, row) in rows.into_iter().enumerate() {
        if index > 0 {
            output.push('\n');
        }
        let mut spans = row.into_iter().map(|index| &spans[index]);
        let mut previous = spans.next()?;
        output.push_str(&previous.text);
        for span in spans {
            append_visual_word_gap(&mut output, span.bbox.x - previous.bbox.right(), span.font_size);
            output.push_str(&span.text);
            previous = span;
        }
    }
    Some(output)
}

pub(super) fn untagged_upright_page(doc: &xberg_native_pdf::PdfDocument, page_index: usize) -> bool {
    matches!(
        doc.get_page_rotation_status(page_index),
        Ok(PageRotation::Absent | PageRotation::Valid(0))
    ) && doc.catalog().is_ok_and(|catalog| {
        catalog
            .as_dict()
            .is_some_and(|dict| !dict.contains_key("StructTreeRoot") && !dict.contains_key("MarkInfo"))
    })
}

/// Positioned spans and page width consumed by the core text path. Native `PageText` also
/// derives a per-character vector, which this path never reads. ~keep
struct NativeSpanPage {
    spans: Vec<TextSpan>,
    page_width: f32,
    structure_ordered: bool,
    /// The read of a page with excluded layers, which bypasses the page-pass cache, kept so the
    /// structured path orders it again instead of interpreting the page a second time. ~keep
    raw: Option<RawPageSpans>,
}

/// Keep the existing optional-content filtering and coordinate conventions while reading
/// the same ordered native spans without synthesizing unused character records. ~keep
fn page_text_with_options_excluding_layers(
    doc: &xberg_native_pdf::PdfDocument,
    page_index: usize,
    excluded_layers: &xberg_native_pdf::optional_content::ExcludedLayers,
) -> xberg_native_pdf::error::Result<NativeSpanPage> {
    let (spans, raw) = if excluded_layers.is_empty() {
        (
            doc.extract_spans_with_reading_order(page_index, ReadingOrder::ColumnAware)?,
            None,
        )
    } else {
        let raw = doc.raw_page_spans_with_layers(page_index, excluded_layers.clone(), Default::default())?;
        (doc.order_raw_page_spans(&raw, ReadingOrder::ColumnAware)?, Some(raw))
    };
    let (left, _, right, _) = doc.get_page_media_box(page_index)?;
    // The filtered path historically reports upper-right coordinates, while the unfiltered
    // native PageText API reports extents. Preserve both contracts in this allocation change. ~keep
    let page_width = if excluded_layers.is_empty() {
        right - left
    } else {
        right
    };
    let mut page = NativeSpanPage {
        spans,
        page_width,
        structure_ordered: false,
        raw,
    };
    prefer_tagged_rtl_structure_order(doc, page_index, &mut page);
    Ok(page)
}

/// The page's spans in the order the structured (markdown) path reads them: top to bottom,
/// then `hierarchy::reorder_text_flow_reading_order` and the key/value row pass, as
/// `hierarchy::extract_final_spans_from_page_with_primes` applies them except that a page of
/// two side-by-side table halves under a repeated header reads one half after the other.
///
/// `ReadingOrder::ColumnAware` XY-cuts every page, which reads a table column by column and
/// interleaves the columns of a page whose gutter the cut misses; the structured path cuts
/// only pages `select_reading_order` judges balanced prose columns. Plain and Markdown output
/// must share one reading order. A failed read returns `None` and keeps the caller's order. ~keep
fn structured_path_page_spans(
    doc: &xberg_native_pdf::PdfDocument,
    page_index: usize,
    excluded_layers: &xberg_native_pdf::optional_content::ExcludedLayers,
    margins: PageMarginFractions,
    raw: Option<&RawPageSpans>,
) -> Option<Vec<TextSpan>> {
    let read = || -> std::result::Result<Vec<TextSpan>, String> {
        let mut spans = match raw {
            Some(raw) => doc.order_raw_page_spans(raw, ReadingOrder::TopToBottom),
            None if excluded_layers.is_empty() => {
                doc.extract_spans_with_reading_order(page_index, ReadingOrder::TopToBottom)
            }
            None => doc.extract_spans_filtered_with_reading_order_with_layers(
                page_index,
                ReadingOrder::TopToBottom,
                excluded_layers.clone(),
                Default::default(),
            ),
        }
        .map_err(|error| error.to_string())?;
        let (left, lower, right, upper) = doc.get_page_media_box(page_index).map_err(|error| error.to_string())?;
        let (page_bottom, page_top) = (lower.min(upper), lower.max(upper));
        retain_spans_inside_page_margins(&mut spans, page_bottom, page_top, margins);
        super::hierarchy::reorder_text_flow_reading_order(&mut spans, right - left, page_top - page_bottom, page_index);
        xberg_native_pdf::document::reorder_ltr_key_value_rows(&mut spans);
        Ok(spans)
    };
    let mut panicked = false;
    let result = super::guard_native_panic(read, |panic| {
        panicked = true;
        panic
    });
    match result {
        Ok(spans) => Some(spans),
        Err(error) if panicked => {
            tracing::warn!(
                page = page_index,
                "structured-path span order panicked; keeping column-aware order: {error}"
            );
            None
        }
        Err(error) => {
            tracing::debug!(
                page = page_index,
                "structured-path span order unavailable; keeping column-aware order: {error}"
            );
            None
        }
    }
}

fn prefer_tagged_rtl_structure_order(
    doc: &xberg_native_pdf::PdfDocument,
    page_index: usize,
    page: &mut NativeSpanPage,
) {
    let has_rtl = page.spans.iter().any(|span| {
        span.text
            .chars()
            .any(|character| xberg_native_pdf::text::is_rtl_text(character as u32))
    });
    if !has_rtl {
        return;
    }
    let Ok(ordered) = xberg_native_pdf::pipeline::order_page_spans(doc, page_index, page.spans.clone()) else {
        return;
    };
    if ordered.iter().any(|span| {
        span.order_info.source == xberg_native_pdf::pipeline::ordered_span::ReadingOrderSource::StructureTree
    }) {
        page.spans = ordered.into_iter().map(|span| span.span).collect();
        page.structure_ordered = true;
    }
}

pub(crate) fn page_vertical_bounds(doc: &xberg_native_pdf::PdfDocument, page_index: usize) -> Result<(f32, f32)> {
    let (_, lower_y, _, upper_y) = doc.get_page_media_box(page_index).map_err(|error| {
        PdfError::TextExtractionFailed(format!(
            "Failed to read page {} media box for margin filtering: {error}",
            page_index + 1
        ))
    })?;
    Ok((lower_y.min(upper_y), lower_y.max(upper_y)))
}

pub(crate) fn baseline_is_inside_page_margins(
    baseline_y: f32,
    page_bottom: f32,
    page_top: f32,
    margins: PageMarginFractions,
) -> bool {
    let page_height = page_top - page_bottom;
    if !page_height.is_finite() || page_height <= 0.0 {
        return true;
    }

    let bottom_cutoff = page_bottom + page_height * margins.bottom;
    let top_cutoff = page_top - page_height * margins.top;
    baseline_y >= bottom_cutoff && baseline_y <= top_cutoff
}

/// Whether a span escapes the header/footer furniture bands.
///
/// Unrotated horizontal spans keep the original single-baseline test
/// byte-for-byte: their origin y is representative of a shallow horizontal line
/// of text. A rotated run's origin is not — a side stamp anchored in the footer
/// band can extend most of the way up the page, and testing only its origin
/// deleted the whole run as furniture (`rotated_text_repair.rs`). An upright
/// vertical-writing span's box starts at the lower end of its column, which is
/// not a baseline either: testing it dropped a whole column that ran past the
/// page bottom or ended inside the bottom margin (#4908). Both use the midpoint
/// of their page-y extent as the representative interior point, so a run
/// genuinely confined to the band is still dropped. ~keep
fn span_is_inside_page_margins(
    span: &xberg_native_pdf::layout::TextSpan,
    page_bottom: f32,
    page_top: f32,
    margins: PageMarginFractions,
) -> bool {
    if is_unrotated(span) && span.wmode == 0 {
        return baseline_is_inside_page_margins(span.bbox.y, page_bottom, page_top, margins);
    }
    let (low, high) = span.page_y_extent();
    baseline_is_inside_page_margins((low + high) / 2.0, page_bottom, page_top, margins)
}

pub(crate) fn retain_spans_inside_page_margins(
    spans: &mut Vec<xberg_native_pdf::layout::TextSpan>,
    page_bottom: f32,
    page_top: f32,
    margins: PageMarginFractions,
) {
    spans.retain(|span| span_is_inside_page_margins(span, page_bottom, page_top, margins));
}

/// Extract text from one page with column-aware ordering and guarded repairs.
///
/// Applies sparse-column and glyph-fragmentation repairs before assembling the
/// page text. Pages none of the producer, panel, rotation or fragmentation paths claim are
/// assembled from a second, top-to-bottom read in the structured path's order
/// (`structured_path_page_spans`).
///
/// Also returns the page's fabricated-mapping character counts, captured from the raw spans
/// before margin filtering or reordering mutate them — `Some` only when `excluded_layers` is
/// empty: `page_text_with_options_excluding_layers` then reads the same ordered spans as
/// `extract_page_text_with_options(.., ColumnAware)`, which
/// `scan_detect::page_has_fabricated_text` used to call separately for every page (issue
/// #1744). When layers are excluded the two callers would otherwise read different span sets,
/// so provenance is left to its own separate read for such documents; see
/// [`PageProvenanceCounts`]. ~keep
fn extract_page_text_column_aware(
    doc: &xberg_native_pdf::PdfDocument,
    page_index: usize,
    excluded_layers: &xberg_native_pdf::optional_content::ExcludedLayers,
    options: NativePageTextOptions,
) -> Result<NativePageText> {
    let (page_bottom, page_top) = page_vertical_bounds(doc, page_index)?;
    let mut widgets = collect_widget_field_values(doc, page_index, excluded_layers);
    widgets.retain(|(baseline_y, _)| {
        baseline_is_inside_page_margins(*baseline_y as f32, page_bottom, page_top, options.margins)
    });

    let mut page_text_data = super::guard_native_panic(
        || {
            page_text_with_options_excluding_layers(doc, page_index, excluded_layers).map_err(|e| {
                PdfError::TextExtractionFailed(format!("Page {} text extraction failed: {}", page_index + 1, e))
            })
        },
        |panic| {
            PdfError::TextExtractionFailed(format!(
                "Page {} text extraction panicked in xberg_native_pdf: {}",
                page_index + 1,
                panic
            ))
        },
    )?;

    let provenance_counts = excluded_layers
        .is_empty()
        .then(|| crate::pdf::scan_detect::fabricated_char_counts(&page_text_data.spans));

    let span_count = page_text_data.spans.len();
    retain_spans_inside_page_margins(&mut page_text_data.spans, page_bottom, page_top, options.margins);

    let complete_page = excluded_layers.is_empty() && widgets.is_empty() && span_count == page_text_data.spans.len();
    let mut producer_order_applied = false;
    let mut columns_reordered = false;
    let financial_rows = if complete_page
        && let Some((order, arity)) = producer_financial_row_order(&page_text_data.spans, page_index)
        && untagged_upright_page(doc, page_index)
    {
        apply_span_order(&mut page_text_data.spans, &order);
        Some(
            page_text_data
                .spans
                .chunks_exact(arity)
                .map(|row| row.iter().map(|span| span.text.trim().to_owned()).collect())
                .collect(),
        )
    } else {
        let sparse_reordered = reorder_sparse_two_column_page(&mut page_text_data.spans, page_text_data.page_width);
        let dense_reordered = reorder_dense_two_column_page(&mut page_text_data.spans, page_text_data.page_width);
        columns_reordered = sparse_reordered || dense_reordered;
        if !sparse_reordered
            && !dense_reordered
            && complete_page
            && let Some(order) =
                producer_paired_table_order(&page_text_data.spans, page_index, page_text_data.page_width)
            && untagged_upright_page(doc, page_index)
        {
            apply_span_order(&mut page_text_data.spans, &order);
            producer_order_applied = true;
        }
        None
    };

    let bounds = (page_bottom, page_top);
    let printed = || page_text_data.spans.as_slice();
    let captions = super::captions::page_captions(doc, page_index, bounds, options.margins, excluded_layers, printed);
    // Each branch hands over the spans its text was built from, to place the captions among. ~keep
    let captioned = |mut text: String, read: &[TextSpan]| {
        super::captions::insert_into_text(&mut text, &captions, read, options.config);
        text
    };

    let panel_text = (options.preserve_panel_rows && complete_page && financial_rows.is_none())
        .then(|| render_stepped_panel_text(doc, page_index, &page_text_data.spans))
        .flatten();
    let fragmented = is_fragmented_span_list(&page_text_data.spans);
    let mut text = if let Some(repaired) = panel_text {
        captioned(repaired, &page_text_data.spans)
    } else if let Some(layout_order) = options.layout_order.filter(|_| !fragmented) {
        // Ordering glyph fragments by region would split words, so those pages are rebuilt below.
        // The assembly writes the math itself, so it takes the source spans. ~keep
        let (ordered_text, ordered) = layout_order(&page_text_data.spans, columns_reordered);
        captioned(ordered_text, &ordered)
    } else if let Some(repaired) = repair_rotated_spans(&page_text_data.spans) {
        captioned(repaired, &page_text_data.spans)
    } else if fragmented {
        tracing::debug!(
            span_count = page_text_data.spans.len(),
            "glyph fragmentation detected — rebuilding text from span positions (#962)"
        );
        let scan_layer = is_scan_word_layer(doc, page_index, &page_text_data.spans);
        let read = with_math_as_latex(doc, page_index, &page_text_data.spans);
        let rebuilt = if scan_layer {
            scan_layer_text(&read)
        } else {
            fragmented_page_text(&read)
        };
        captioned(rebuilt, &read)
    } else if financial_rows.is_none()
        && !producer_order_applied
        && !page_text_data.structure_ordered
        && let Some(spans) = structured_path_page_spans(
            doc,
            page_index,
            excluded_layers,
            options.margins,
            page_text_data.raw.as_ref(),
        )
    {
        let read = with_math_as_latex(doc, page_index, &spans);
        captioned(assemble_page_text(&read), &read)
    } else {
        let read = with_math_as_latex(doc, page_index, &page_text_data.spans);
        captioned(assemble_page_text(&read), &read)
    };

    let unread_form_fields = widget_values::append_missing_widget_values(&mut text, &widgets);

    Ok(NativePageText {
        text,
        provenance_counts,
        financial_rows,
        unread_form_fields,
    })
}

/// The page's spans with each formula rewritten as LaTeX; the spans themselves when the page
/// sets no math. Applied after every ordering and layout decision, so those see the source
/// spans and only the formula text changes.
fn with_math_as_latex<'s>(
    doc: &xberg_native_pdf::PdfDocument,
    page_index: usize,
    spans: &'s [TextSpan],
) -> Cow<'s, [TextSpan]> {
    super::math_latex::rewrite_page_math(doc, page_index, spans).map_or(Cow::Borrowed(spans), Cow::Owned)
}

/// `rotation::repair_rotated_page_text` over the page's spans, without copying them when no
/// span is rotated.
///
/// The repair returns `None` for a page with no rotated span, and `is_unrotated` here is
/// stricter than the repair's own tolerance, so every span it treats as rotated reaches it. ~keep
fn repair_rotated_spans(spans: &[TextSpan]) -> Option<String> {
    if spans.iter().all(is_unrotated) {
        return None;
    }
    let rotation_spans = spans.iter().map(rotation_span).collect::<Vec<_>>();
    crate::pdf::rotation::repair_rotated_page_text(&rotation_spans)
}

pub(crate) fn rotation_span(span: &xberg_native_pdf::layout::TextSpan) -> crate::pdf::rotation::TextSpan {
    crate::pdf::rotation::TextSpan {
        text: span.text.clone(),
        x: span.bbox.x,
        y: span.bbox.y,
        width: span.bbox.width,
        height: span.bbox.height,
        rotation_degrees: span.rotation_degrees,
    }
}

/// Apply common text cleanup: fix control chars and optionally convert HTML.
///
/// Returns a `Cow` to avoid allocation when the text is already clean.
fn apply_text_cleanup(text: &str) -> Cow<'_, str> {
    let cleaned = fix_pdf_control_chars(text);

    #[cfg(feature = "html")]
    if contains_html_markup(&cleaned) {
        return Cow::Owned(crate::pdf::text::convert_html_page_text(&cleaned));
    }

    cleaned
}

#[path = "text/column_change.rs"]
pub(crate) mod column_change;

#[path = "text/line_wrap_hyphens.rs"]
pub(crate) mod line_wrap_hyphens;

#[path = "text/margin_notes.rs"]
mod margin_notes;

#[path = "text/scan_grid_rows.rs"]
mod scan_grid_rows;

#[path = "text/widget_values.rs"]
mod widget_values;

#[cfg(test)]
#[path = "text/span_carrier_tests.rs"]
mod span_carrier_tests;

#[cfg(test)]
#[path = "text/script_break_tests.rs"]
mod script_break_tests;

#[cfg(test)]
#[path = "text/sheared_gutter_tests.rs"]
mod sheared_gutter_tests;

#[cfg(test)]
#[path = "text/dense_column_limit_tests.rs"]
mod dense_column_limit_tests;

#[cfg(all(test, feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[path = "text/time_limit_tests.rs"]
mod time_limit_tests;

#[cfg(test)]
mod tests;

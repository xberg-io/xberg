//! Disjoint source-image OCR strips for strictly certified, unrotated scans.

use super::hidden_layer::{decode_probe_stream, page_frame_and_contents, stream_filters};
use super::orientation_retry::wait_for_cancel;
use super::pipeline::ocr_config_with_page_rotation_hint;
use super::tall_geometry::{StripLimits, plan_strips};
use crate::cancellation::CancellationToken;
use crate::core::config::{ExtractionConfig, OcrConfig};
use crate::extractors::image::optional_read_failed;
use crate::extractors::pdf::reconcile::span_edit::{OcrSourceAnnotation, SpanEdit};
use crate::ocr_receipt::psm_value;
use crate::plugins::{OcrBackend, OcrPageRead, set::PluginSet};
use crate::types::{ExtractedDocument, ProcessingWarning};
use image::ImageEncoder;
use std::borrow::Cow;
use std::ops::Range;
use std::sync::Arc;
use xberg_native_pdf::PdfDocument;
use xberg_native_pdf::content::Operator;
use xberg_native_pdf::content::parser::visit_complete_content_stream;
use xberg_native_pdf::geometry::Rect;
use xberg_native_pdf::object::Object;

pub(super) mod augmentation;
mod policy;
// The pipeline budget-retry test reads the config-only verdict; that module is excluded
// under `paddle_ocr`, which is when this re-export has no user. ~keep
#[cfg(all(test, not(paddle_ocr)))]
pub(super) use policy::unsupported_reason;
pub(super) use policy::{
    LAYOUT_IN_USE, Unrecovered, note_flat_structure, note_unrecovered, supports_for, unsupported_reason_for,
};
#[cfg(test)]
#[path = "tall_source/geometry_tests.rs"]
mod geometry_tests;
mod gray_jpeg;
mod indexed;
#[cfg(test)]
#[path = "tall_source/neutral_rgb_tests.rs"]
mod neutral_rgb_tests;
mod ordered;
mod read_geometry;
mod region_probe;
mod region_reconciliation;
#[cfg(test)]
pub(super) mod region_replay;
mod row_reread;
mod samples;
mod standalone;
pub(crate) use standalone::try_replace_standalone;
#[cfg(test)]
#[path = "tall_source/strip_certificate_tests.rs"]
mod strip_certificate_tests;
#[cfg(test)]
mod strip_fixture;
pub(super) use gray_jpeg::{recover_after_jpeg_render_failure, try_replace_after_source_budget_retry};
use samples::{
    GrayPacking, decode_source_gray, flate_packing, retained_gray_bytes, source_density_allowed, source_frame,
};

const MAX_TILE_SIDE: u32 = 4096;
const MIN_STANDARD_SOURCE_DPI: f64 = 150.0;
const MAX_SOURCE_PIXELS: usize = 24_000_000;
const MAX_STRIPS: usize = 16;
const MIN_BLANK_ROWS: u32 = 20;
const MIN_LIGHT_SAMPLE: u8 = 210;
const MIN_STRIP_MEAN_CONFIDENCE: f64 = 85.0;
const MAX_CONFIDENT_STRIP_DICTIONARY_INVALID: f64 = 0.10;
const MAX_LINE_ROWS: u32 = 80;
const MAX_COLUMN_GAP: usize = 48;
const MAX_CERTIFIED_SOURCE_LINES: usize = 256;
const MAX_OUTPUT_BYTES: usize = 128 * 1024;
// Reserve input encoding, decoded pixels and preprocessing work for one tile.
const TILE_BYTES_PER_PIXEL: usize = 24;
const FIXED_WORK_BYTES: usize = 1024 * 1024;
static STRIP_OCR: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

struct Source {
    width: u32,
    height: u32,
    dpi: f64,
    samples: Vec<u8>,
    retained_bytes: usize,
    certify_rows: bool,
    reread_split_row: bool,
}

struct StripPlan {
    source: Source,
    rows: Vec<Range<u32>>,
    ink_rows: Vec<Range<u32>>,
}

struct Attempt<'a> {
    plugins: &'a crate::plugins::set::PluginSet,
    document: &'a PdfDocument,
    page: usize,
    /// Render `(width, height, encoded bytes)`. Decoded pixels are charged as `width * height * 4`;
    /// this third value is only the encoded form kept beside them. ~keep
    raster: Option<(u32, u32, usize)>,
    read_width: Option<u32>,
    byte_limit: usize,
    max_strips: usize,
    cancel: Option<&'a CancellationToken>,
    /// The error of a source read that failed, for the caller that owns the page's warnings.
    read_error: std::sync::OnceLock<crate::XbergError>,
}

impl<'a> Attempt<'a> {
    fn new(
        document: &'a PdfDocument,
        page: usize,
        raster: Option<(u32, u32, usize)>,
        config: &'a ExtractionConfig,
        ocr: &OcrConfig,
    ) -> Self {
        let defaults = crate::security::SecurityLimits::default();
        let limits = config.security_limits.as_ref().unwrap_or(&defaults);
        let ocr_limits = ocr.security_limits.as_ref();
        let byte_limit = ocr_limits.map_or(limits.max_content_size, |ocr| {
            limits.max_content_size.min(ocr.max_content_size)
        });
        let max_strips = ocr_limits
            .map_or(limits.max_iterations, |ocr| {
                limits.max_iterations.min(ocr.max_iterations)
            })
            .min(MAX_STRIPS);
        Self {
            plugins: config.plugins(),
            document,
            page,
            raster,
            read_width: raster.map(|raster| raster.0),
            byte_limit,
            max_strips,
            cancel: config.runtime.cancel_token.as_ref(),
            read_error: Default::default(),
        }
    }
}

pub(super) async fn try_replace(
    original: &mut ExtractedDocument,
    backend: &Arc<dyn OcrBackend>,
    config: &ExtractionConfig,
    ocr: &OcrConfig,
    (document, page): (&PdfDocument, usize),
    (_, png, width, height): &super::rendering::EncodedPage,
) -> crate::Result<bool> {
    let source = (document, page);
    let raster = (*width, *height);
    // A table or formula detected in a render too small to read reliably is not evidence the page
    // has one: the grid it classified came from an illegible raster, and the source strips carry
    // the page's real text. A legible read keeps the veto, so its tables survive. ~keep
    let read_is_illegible = original
        .metadata
        .image_preprocessing
        .as_ref()
        .is_some_and(super::rendering::read_is_from_an_illegible_render);
    if (!original.tables.is_empty() || !original.formulas.is_empty()) && !read_is_illegible {
        note_unrecovered(original, ocr, source, raster, Unrecovered::TablesOrFormulas);
        return Ok(false);
    }
    let (Some(quality), Some(read_width)) = (
        RecognitionQuality::from_result(original),
        read_geometry::select_read_width(original, raster),
    ) else {
        note_unrecovered(original, ocr, source, raster, Unrecovered::InsufficientReadEvidence);
        return Ok(false);
    };
    let mut attempt = Attempt::new(
        document,
        page,
        Some((*width, *height, png.retained_encoded_bytes())),
        config,
        ocr,
    );
    attempt.read_width = Some(read_width);
    let thresholds = ocr.quality_thresholds.clone().unwrap_or_default();
    let mut source_refusal = None;
    let recovered = recover(&attempt, backend, ocr, &mut source_refusal).await?;
    if let Some(error) = attempt.read_error.get() {
        optional_read_failed(&mut original.processing_warnings, "source strips", error);
    }
    let why = match recovered {
        Some((recovered, strips)) => {
            let candidate = ReplacementCandidate {
                recovered,
                page,
                strips,
                pdf_frame: Some(PdfReplacementFrame {
                    raster,
                    clear_tables_and_formulas: read_is_illegible,
                }),
            };
            if let Some(accepted) =
                candidate.certify(original, quality, &thresholds, dictionary_ratio_is_diagnostic(ocr))
            {
                accepted.apply(original, config);
                return Ok(true);
            }
            Unrecovered::Rejected
        }
        None if indexed::is_indexed_rgb_scan(&attempt) => Unrecovered::IndexedRgb,
        None => source_refusal.unwrap_or(Unrecovered::Uncertified),
    };
    note_unrecovered(original, ocr, source, raster, why);
    Ok(false)
}

pub(in crate::extractors::pdf) fn with_document_region_ocr_budget(
    config: &ExtractionConfig,
) -> Cow<'_, ExtractionConfig> {
    let Some(ocr) = config.ocr.as_ref() else {
        return Cow::Borrowed(config);
    };
    let enabled = |options: Option<&serde_json::Value>| {
        options
            .and_then(|options| options.get("source_region_recovery"))
            .and_then(serde_json::Value::as_bool)
            == Some(true)
    };
    let stage_enabled = ocr.pipeline.as_ref().is_some_and(|pipeline| {
        pipeline
            .stages
            .iter()
            .any(|stage| enabled(stage.backend_options.as_ref()))
    });
    if !enabled(ocr.backend_options.as_ref()) && !stage_enabled {
        return Cow::Borrowed(config);
    }
    let requested = ocr
        .backend_options
        .as_ref()
        .and_then(|options| options.get("source_region_max_calls"))
        .map_or(MAX_STRIPS, |value| {
            value
                .as_u64()
                .and_then(|limit| usize::try_from(limit).ok())
                .unwrap_or(0)
        });
    let limit = requested
        .min(MAX_STRIPS)
        .min(
            config
                .security_limits
                .as_ref()
                .map_or(MAX_STRIPS, |limits| limits.max_iterations),
        )
        .min(
            ocr.security_limits
                .as_ref()
                .map_or(MAX_STRIPS, |limits| limits.max_iterations),
        );
    let mut scoped = config.clone();
    scoped.runtime.pdf_region_ocr_calls = Some(Arc::new(std::sync::atomic::AtomicUsize::new(limit)));
    Cow::Owned(scoped)
}

/// Source-strip annotations are attached to existing OCR owners without changing
/// the page text or the ownership inventory used by later reconciliation.
#[derive(Default)]
pub(super) struct AnchoredPlan {
    pub(super) edits: Vec<SpanEdit>,
    pub(super) read_error: Option<crate::XbergError>,
}

pub(super) async fn plan_anchored_occurrences(
    selected: &ExtractedDocument,
    backend: &Arc<dyn OcrBackend>,
    config: &ExtractionConfig,
    ocr: &OcrConfig,
    (pdf, page): (&PdfDocument, usize),
    (_, png, width, height): &super::rendering::EncodedPage,
) -> crate::Result<AnchoredPlan> {
    if ocr
        .backend_options
        .as_ref()
        .and_then(|options| options.get("source_region_recovery"))
        .and_then(serde_json::Value::as_bool)
        != Some(true)
    {
        return Ok(AnchoredPlan::default());
    }
    let Some(budget) = config.runtime.pdf_region_ocr_calls.as_deref() else {
        return Ok(AnchoredPlan::default());
    };
    let Some(read) = selected.retained_hocr_read.as_ref() else {
        return Ok(AnchoredPlan::default());
    };
    use crate::core::config::OutputFormat;
    // Word edits reach plain output on its final text, and Markdown, HTML, Djot and DocTags on the
    // element that holds the word. No other format applies an element edit, so it takes headings only.
    // A line inserted between two paragraphs and two side panels put in reading order are written on
    // the final plain text alone: a new element moves the index of each element that a relationship
    // names, and the order proof reads the rendered paragraph seams. ~keep
    let plain = config.output_format == OutputFormat::Plain;
    let heading_only = !(plain
        || matches!(
            config.output_format,
            OutputFormat::Markdown | OutputFormat::Html | OutputFormat::Djot | OutputFormat::DocTags
        ));
    if selected.raw_ocr_source_frame.is_some()
        || !config.plugins().ocr().read().is_builtin_tesseract(backend)
        || !ocr.preprocessing.as_ref().is_some_and(|p| !p.deskew)
        || super::document::resolved_ocr_correction_degrees(&selected.metadata).is_some_and(|angle| angle != 0)
        || !read_geometry::scale_only(
            (*width, *height),
            read.dimensions,
            selected.metadata.image_preprocessing.as_ref(),
        )
    {
        tracing::trace!("anchored OCR discovery declined selected raster geometry");
        return Ok(AnchoredPlan::default());
    }
    let attempt = Attempt::new(
        pdf,
        page,
        Some((*width, *height, png.retained_encoded_bytes())),
        config,
        ocr,
    );
    let (source, collapsed_only) = if let Some(source) = indexed::IndexedSource::load(&attempt) {
        (source, false)
    } else {
        if !selected.tables.is_empty() || !selected.formulas.is_empty() || read.dimensions.0 >= *width {
            return Ok(AnchoredPlan::default());
        }
        // The checked scale-only hOCR frame determines lost detail. The render still owns its allocation. ~keep
        let Some(source) = indexed::IndexedSource::load_with_selected_width(&attempt, Some(read.dimensions.0)) else {
            return Ok(AnchoredPlan::default());
        };
        (source, true)
    };
    let edits = if collapsed_only {
        region_probe::scan_collapsed_line(&attempt, &source, (backend, ocr), read, budget)
            .await?
            .map(|edit| vec![edit])
    } else {
        region_probe::scan_selected_inventory(&attempt, &source, backend, ocr, selected, (read, budget), heading_only)
            .await?
    };
    if !plain {
        tracing::trace!(
            edits = edits.as_ref().map_or(0, Vec::len),
            public_structure = selected.document.is_some(),
            private_structure = selected.ocr_internal_document.is_some(),
            "structured OCR selected heading receipt"
        );
    }
    let insertion = if !collapsed_only && plain && edits.is_none() {
        region_probe::scan_owned_gap(&attempt, &source, backend, ocr, selected, read, budget).await?
    } else {
        None
    };
    let panel_order = if plain && selected.tables.is_empty() && selected.formulas.is_empty() {
        if let Some([first, last]) = edits.as_deref() {
            region_probe::page_panel_order(&source, read, [first.0, last.0])
        } else {
            None
        }
    } else {
        None
    };
    Ok(AnchoredPlan {
        edits: selected
            .ocr_internal_document
            .as_ref()
            .map_or_else(Vec::new, |document| {
                anchored_span_edits(document, insertion, panel_order, edits)
            }),
        read_error: attempt.read_error.into_inner(),
    })
}

fn unique_source_span(document: &crate::types::internal::InternalDocument, id: usize) -> Option<(usize, usize)> {
    let mut owners = document.elements.iter().enumerate().flat_map(|(element, value)| {
        value
            .ocr_source_spans
            .iter()
            .enumerate()
            .filter_map(move |(span, value)| (value.occurrence == id).then_some((element, span)))
    });
    let owner = owners.next()?;
    owners.next().is_none().then_some(owner)
}

fn anchored_span_edits(
    document: &crate::types::internal::InternalDocument,
    insertion: Option<crate::types::internal::OcrGapInsertion>,
    panel_order: Option<crate::types::internal::OcrPanelOrder>,
    replacements: Option<Vec<(usize, String, String)>>,
) -> Vec<SpanEdit> {
    let mut edits = Vec::new();
    if let Some(insertion) = insertion
        && let Some((element, span)) = unique_source_span(document, insertion.anchors[1][0])
    {
        edits.push(SpanEdit::AnnotateSourceSpan {
            element,
            span,
            annotation: OcrSourceAnnotation::Gap(insertion),
        });
    }
    if let Some(order) = panel_order
        && let Some((element, span)) = unique_source_span(document, order.panel[2])
    {
        edits.push(SpanEdit::AnnotateSourceSpan {
            element,
            span,
            annotation: OcrSourceAnnotation::PanelOrder(order),
        });
    }
    if let Some(replacements) = replacements {
        let count = replacements.len();
        let replacement_edits: Option<Vec<_>> = replacements
            .into_iter()
            .map(|(id, expected, replacement)| {
                let (element, span) = unique_source_span(document, id)?;
                Some(SpanEdit::AnnotateSourceSpan {
                    element,
                    span,
                    annotation: OcrSourceAnnotation::Replacement {
                        expected,
                        replacement,
                        count,
                    },
                })
            })
            .collect();
        edits.extend(replacement_edits.into_iter().flatten());
    }
    edits
}

#[cfg(test)]
fn should_replace(original_text: &str, quality: RecognitionQuality, recovered: &TextAccumulator) -> bool {
    should_replace_with_source_evidence(original_text, quality, recovered, &Default::default(), true)
}

/// Whether the dictionary-invalid ratio can judge this read at all.
///
/// The ratio looks words up in the DAWG of the loaded language. That separates a clean read
/// from garbage only when every requested language is English: a correct German read scores as
/// mostly invalid against a German word list that carries the same English tag nouns, while the
/// garbled downscaled read scores better because its short tokens are skipped. Comparing the two
/// ratios then rejects the better read. ~keep
fn dictionary_ratio_is_diagnostic(ocr: &OcrConfig) -> bool {
    ocr.tesseract_languages().iter().all(|language| language == "eng")
}

fn should_replace_with_source_evidence(
    original_text: &str,
    quality: RecognitionQuality,
    recovered: &TextAccumulator,
    thresholds: &crate::core::config::OcrQualityThresholds,
    dictionary_diagnostic: bool,
) -> bool {
    recovered.psm == Some(quality.psm)
        && recovered.words > quality.words
        && recovered.confidence_sum > quality.mean_confidence * f64::from(recovered.words)
        && (!dictionary_diagnostic
            || recovered.worst_dictionary_invalid <= quality.dictionary_invalid
            || recovered_bilevel_lines_are_clean(original_text, &quality, recovered, thresholds)
            || confident_strips_replace_low_confidence_read(&quality, recovered, thresholds))
        && u64::from(recovered.low_confidence_words) * u64::from(quality.words)
            <= u64::from(quality.low_confidence_words) * u64::from(recovered.words)
}

/// A read below the confidence floor for recognition noise is replaced by complete strips
/// whose every strip is confidently legible, even when the dictionary-invalid ratio of the
/// clean text is above the uncalibrated strip ceiling, within a bounded ceiling and the
/// configured threshold. The scaled-down read's text may carry words merged from an extra
/// read without raising its counted word count, so the counted words, not the text length,
/// compare the reads. ~keep
fn confident_strips_replace_low_confidence_read(
    quality: &RecognitionQuality,
    recovered: &TextAccumulator,
    thresholds: &crate::core::config::OcrQualityThresholds,
) -> bool {
    recovered.complete_source_rows
        && quality.mean_confidence < thresholds.min_ocr_mean_confidence
        && recovered.lowest_strip_confidence >= MIN_STRIP_MEAN_CONFIDENCE.max(thresholds.min_ocr_mean_confidence)
        && !super::scoring::is_ocr_recognition_noise(&recovered.text, thresholds)
        && recovered.worst_dictionary_invalid <= MAX_CONFIDENT_STRIP_DICTIONARY_INVALID
        && recovered.worst_dictionary_invalid <= thresholds.max_ocr_output_dict_invalid_word_ratio
}

fn recovered_bilevel_lines_are_clean(
    original_text: &str,
    quality: &RecognitionQuality,
    recovered: &TextAccumulator,
    thresholds: &crate::core::config::OcrQualityThresholds,
) -> bool {
    const MAX_STRIP_DICTIONARY_INVALID: f64 = 0.05;
    recovered.complete_source_rows
        && quality.mean_confidence < thresholds.min_ocr_mean_confidence
        && super::scoring::is_ocr_recognition_noise(original_text, thresholds)
        && !super::scoring::is_ocr_recognition_noise(&recovered.text, thresholds)
        && recovered.lowest_strip_confidence >= MIN_STRIP_MEAN_CONFIDENCE.max(thresholds.min_ocr_mean_confidence)
        && recovered.worst_dictionary_invalid <= MAX_STRIP_DICTIONARY_INVALID
        && recovered.worst_dictionary_invalid <= thresholds.max_ocr_output_dict_invalid_word_ratio
}

/// A strip read and its proposed publication frame, before acceptance.
struct ReplacementCandidate {
    recovered: TextAccumulator,
    page: usize,
    strips: usize,
    pdf_frame: Option<PdfReplacementFrame>,
}

struct PdfReplacementFrame {
    raster: (u32, u32),
    clear_tables_and_formulas: bool,
}

/// A certified strip read. The PDF frame is recorded before replacing the read,
/// while its processed dimensions are still available.
struct AcceptedReplacement(ReplacementCandidate);

impl ReplacementCandidate {
    fn certify(
        self,
        original: &ExtractedDocument,
        quality: RecognitionQuality,
        thresholds: &crate::core::config::OcrQualityThresholds,
        dictionary_diagnostic: bool,
    ) -> Option<AcceptedReplacement> {
        should_replace_with_source_evidence(
            &original.content,
            quality,
            &self.recovered,
            thresholds,
            dictionary_diagnostic,
        )
        .then_some(AcceptedReplacement(self))
    }

    fn certify_fresh_jpeg(
        self,
        thresholds: &crate::core::config::OcrQualityThresholds,
    ) -> Option<(AcceptedReplacement, i32)> {
        if !self.recovered.complete_source_rows
            || self.recovered.lowest_strip_confidence < thresholds.min_ocr_mean_confidence
            || self.recovered.worst_dictionary_invalid > thresholds.max_ocr_output_dict_invalid_word_ratio
            || super::scoring::is_ocr_recognition_noise(&self.recovered.text, thresholds)
        {
            return None;
        }
        let psm = self.recovered.psm?;
        Some((AcceptedReplacement(self), psm))
    }
}

impl AcceptedReplacement {
    fn apply(self, original: &mut ExtractedDocument, config: &ExtractionConfig) {
        let ReplacementCandidate {
            recovered,
            page,
            strips,
            pdf_frame,
        } = self.0;
        if let Some(frame) = pdf_frame {
            read_geometry::record_original_frame(original, frame.raster, page);
            if frame.clear_tables_and_formulas {
                // The table or formula was classified from the illegible raster. ~keep
                original.tables.clear();
                original.formulas.clear();
            }
        }
        apply_recovery(original, recovered, page, strips);
        note_flat_structure(original, config, page);
    }
}

fn apply_recovery(original: &mut ExtractedDocument, recovered: TextAccumulator, page: usize, strips: usize) {
    original.content = recovered.text;
    original.ocr_elements = Vec::new();
    crate::types::tables::forget_ocr_cell_words(&mut original.tables);
    let mut document = super::document::flat_ocr_page_document(&original.content);
    super::document::copy_source_strip_frames(&original.metadata, &mut document.metadata);
    original.ocr_internal_document = Some(document);
    original.metadata.image_preprocessing = None;
    // The recovered text no longer has the native read's geometry. Keep native provenance so stale
    // compatibility fields cannot promote it back into the old frame. ~keep
    original.ocr_read_receipt = original.ocr_read_receipt.map(|_| Default::default());
    crate::ocr_receipt::clear_processed_size(&mut original.metadata);
    let additional = &mut original.metadata.additional;
    // Neither the old raster frame nor the old word percentiles describe the recovered text. ~keep
    for key in [
        "median_word_conf",
        "p10_word_conf",
        "word_iterator_skipped_count",
        "dictionary_filtered_line_count",
        "dictionary_kept_numeral_line_count",
        "non_text_block_word_count",
    ] {
        additional.remove(key);
    }
    let words = f64::from(recovered.words);
    additional.extend([
        (Cow::Borrowed("word_count"), recovered.words.into()),
        (
            Cow::Borrowed("mean_text_conf"),
            (recovered.confidence_sum / words).into(),
        ),
        (
            Cow::Borrowed("low_conf_word_count"),
            recovered.low_confidence_words.into(),
        ),
        (
            Cow::Borrowed(DICTIONARY_INVALID),
            (recovered.dictionary_invalid_sum / words).into(),
        ),
    ]);
    original.processing_warnings.push(ProcessingWarning {
        source: Cow::Borrowed("ocr"),
        message: Cow::Owned(format!("Page {} OCR used {strips} source-image strips.", page + 1)),
    });
}

struct StripReader<'a> {
    backend: &'a dyn OcrBackend,
    builtin_tesseract: bool,
}

impl<'a> StripReader<'a> {
    fn new(backend: &'a Arc<dyn OcrBackend>, plugins: &PluginSet) -> Self {
        Self {
            backend: backend.as_ref(),
            builtin_tesseract: plugins.ocr().read().is_builtin_tesseract(backend),
        }
    }

    async fn read(&self, png: Vec<u8>, config: &OcrConfig) -> crate::Result<OcrPageRead> {
        let bytes = bytes::Bytes::from(png);
        if self.builtin_tesseract {
            self.backend.process_page(bytes, config).await
        } else {
            self.backend
                .process_image_owned(bytes, config)
                .await
                .map(OcrPageRead::from)
        }
    }
}

async fn recover(
    attempt: &Attempt<'_>,
    backend: &Arc<dyn OcrBackend>,
    config: &OcrConfig,
    source_refusal: &mut Option<Unrecovered>,
) -> crate::Result<Option<(TextAccumulator, usize)>> {
    let proof = attempt.read_width.is_none()
        && attempt.raster.is_some()
        && std::env::var_os("XBERG_PROOF_6257_PRODUCT").is_some();
    let cancelled = || attempt.cancel.is_some_and(CancellationToken::is_cancelled);
    if cancelled() {
        return Err(crate::XbergError::Cancelled);
    }
    let (_, page_height) = super::rendering::page_dimensions_pt(attempt.document, attempt.page);
    // A page whose render was refused has no normal raster; any page whose source is too large for
    // it still qualifies for strips. A rendered page keeps the tall-page gate. ~keep
    if attempt.raster.is_some() && page_height <= MAX_TILE_SIDE as f32 * 72.0 / MIN_STANDARD_SOURCE_DPI as f32 {
        return Ok(None);
    }
    // Admit one source allocation process-wide. Waiting owns only the normal raster. ~keep
    let _permit = tokio::select! {
        permit = STRIP_OCR.acquire() => permit.expect("strip semaphore never closes"),
        () = wait_for_cancel(attempt.cancel) => return Err(crate::XbergError::Cancelled),
    };
    if cancelled() {
        return Err(crate::XbergError::Cancelled);
    }
    let Some(StripPlan { source, rows, ink_rows }) = prepare(attempt, cancelled, source_refusal) else {
        if proof {
            eprintln!("proof6257-product phase=plan accepted=false cancelled={}", cancelled());
        }
        return if cancelled() {
            Err(crate::XbergError::Cancelled)
        } else {
            Ok(None)
        };
    };
    if proof {
        eprintln!("proof6257-product phase=plan accepted=true strips={} ink_rows={} width={} height={}",
            rows.len(), ink_rows.len(), source.width, source.height);
    }
    let mut config =
        ocr_config_with_page_rotation_hint(attempt.plugins, config, 0, Some(source.dpi), true, false, false)
            .into_owned();
    // A strip is a slice of an unturned scan and is never oriented on its own. ~keep
    config.auto_rotate = config.auto_rotate.map(|_| false);
    crate::core::config::ocr::stamp_page_number_hint(
        attempt.plugins,
        &mut config,
        u32::try_from(attempt.page + 1).unwrap_or(u32::MAX),
    );
    config.element_config = (!ink_rows.is_empty()).then_some(crate::types::OcrElementConfig {
        include_elements: true,
        min_level: crate::types::OcrElementLevel::Line,
        ..Default::default()
    });
    if config.tesseract_config.is_some() || config.preprocessing.is_some() {
        let mut preprocessing = crate::types::ImagePreprocessingConfig {
            target_dpi: source.dpi.round() as i32,
            ..Default::default()
        };
        if source.reread_split_row {
            preprocessing.deskew = false;
            preprocessing.binarization_method = "none".to_owned();
        }
        config.preprocessing = Some(preprocessing);
    }
    let options = config.backend_options.get_or_insert_with(|| serde_json::json!({}));
    if let Some(options) = options.as_object_mut() {
        options.insert("use_cache".into(), false.into());
    }
    // A source without a line certificate has no ink rows to lose: the strip plan's blank-band
    // cuts define its coverage, and the read is accepted on its own evidence below. ~keep
    let mut output = TextAccumulator {
        complete_source_rows: true,
        lowest_strip_confidence: 100.0,
        ..Default::default()
    };
    let strip_count = rows.len();
    let reader = StripReader::new(backend, attempt.plugins);
    let mut may_reread = source.reread_split_row && strip_count + row_reread::EXTRA_CALLS <= attempt.max_strips;
    for rows in rows {
        if cancelled() {
            return Err(crate::XbergError::Cancelled);
        }
        let Some(png) = source.encode_rows(rows.clone()) else {
            return Ok(None);
        };
        if !config.admit_optional_read() {
            if proof {
                eprintln!("proof6257-product phase=strip_blocked reason=call_allowance");
            }
            return Ok(None);
        }
        let result = reader.read(png, &config).await;
        if cancelled() {
            return Err(crate::XbergError::Cancelled);
        }
        let result = match result {
            Ok(result) => result,
            Err(error @ crate::XbergError::Cancelled) => return Err(error),
            Err(error) => {
                let _ = attempt.read_error.set(error);
                if proof {
                    eprintln!("proof6257-product phase=strip_blocked reason=backend_error");
                }
                return Ok(None);
            }
        };
        let certified =
            certified_strip_lines_in_frame(&result.document, result.processed_size, source.width, &rows, &ink_rows);
        if proof {
            let (width, height) = result.processed_size.unwrap_or_default();
            eprintln!("proof6257-product phase=row_certificate pass={} width={} height={} expected_width={} expected_height={}",
                certified, width, height, source.width, rows.end - rows.start);
        }
        if source.dpi < MIN_STANDARD_SOURCE_DPI && !certified {
            if !std::mem::take(&mut may_reread) {
                return Ok(None);
            }
            let Some(replacement) = row_reread::reread(
                &source,
                &rows,
                &ink_rows,
                &result,
                (&reader, &config),
                cancelled,
                &attempt.read_error,
            )
            .await?
            else {
                return Ok(None);
            };
            if !replacement
                .into_iter()
                .all(|part| output.add(part, reader.builtin_tesseract))
            {
                return Ok(None);
            }
            continue;
        }
        if !ink_rows.is_empty() {
            output.complete_source_rows &= certified;
        }
        if !output.add(result, reader.builtin_tesseract) {
            if proof {
                eprintln!("proof6257-product phase=strip_blocked reason=accumulator");
            }
            return Ok(None);
        }
    }
    Ok(Some((output, strip_count)))
}

fn certified_strip_lines_in_frame(
    result: &ExtractedDocument,
    processed_size: Option<(u32, u32)>,
    width: u32,
    strip: &Range<u32>,
    ink: &[Range<u32>],
) -> bool {
    use crate::types::{OcrBoundingGeometry, OcrElementLevel};

    let height = strip.end - strip.start;
    if processed_size != Some((width, height)) {
        return false;
    }
    let elements = &result.ocr_elements;
    if elements.is_empty() {
        return false;
    }
    let mut returned = result.content.lines().filter(|line| !line.trim().is_empty());
    let mut expected = ink
        .iter()
        .filter(|band| strip.start <= band.start && band.end <= strip.end)
        .peekable();
    if expected.peek().is_none() {
        return false;
    }
    for line in elements.iter().filter(|element| element.level == OcrElementLevel::Line) {
        let (Some(band), Some(text)) = (expected.next(), returned.next()) else {
            return false;
        };
        let OcrBoundingGeometry::Rectangle {
            left,
            top,
            width: line_width,
            height: line_height,
        } = line.geometry
        else {
            return false;
        };
        let (Some(right), Some(bottom)) = (left.checked_add(line_width), top.checked_add(line_height)) else {
            return false;
        };
        if line_width == 0
            || line_height == 0
            || right > width
            || bottom > height
            || !line.text.split_whitespace().eq(text.split_whitespace())
        {
            return false;
        }
        let overlaps = |other: &Range<u32>| top + strip.start < other.end && bottom + strip.start > other.start;
        if !overlaps(band) || ink.iter().any(|other| other != band && overlaps(other)) {
            return false;
        }
    }
    expected.next().is_none() && returned.next().is_none()
}

fn prepare(
    attempt: &Attempt<'_>,
    cancelled: impl Fn() -> bool,
    source_refusal: &mut Option<Unrecovered>,
) -> Option<StripPlan> {
    let proof = attempt.read_width.is_none()
        && attempt.raster.is_some()
        && std::env::var_os("XBERG_PROOF_6257_PRODUCT").is_some();
    if proof {
        eprintln!("proof6257-product phase=strip_limit maximum={}", attempt.max_strips);
    }
    if attempt.max_strips < 2 {
        return None;
    }
    let normal_bytes = if let Some((width, height, encoded_bytes)) = attempt.raster {
        // The decoded frame's work allowance covers a raw raster's own RGB8 pixels; only its
        // encoded bytes (a stored PNG or a lazy PNG copy) are charged beside it. ~keep
        (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?
            .checked_add(encoded_bytes)?
    } else {
        0
    };
    let available = attempt.byte_limit.checked_sub(normal_bytes).and_then(|left| left.checked_sub(FIXED_WORK_BYTES));
    if proof {
        eprintln!("proof6257-product phase=bytes limit={} raster={} fixed={} available={}",
            attempt.byte_limit, normal_bytes, FIXED_WORK_BYTES, available.unwrap_or(0));
    }
    let available = available?;
    let read = match (attempt.read_width, attempt.raster) {
        (Some(width), _) => SourceImageRead::Rendered(width),
        (None, Some(_)) => SourceImageRead::ReducedGrayJpeg,
        (None, None) => SourceImageRead::RefusedRender,
    };
    let source = certify_source(attempt.document, attempt.page, read, available, source_refusal);
    if proof {
        eprintln!("proof6257-product phase=source_certificate pass={} source_bytes={}",
            source.is_some(), source.as_ref().map_or(0, |source| source.retained_bytes));
    }
    let source = source?;
    let max_tile_pixels = available.checked_sub(source.retained_bytes)? / TILE_BYTES_PER_PIXEL;
    let mut bands = source.blank_bands(&cancelled, if source.certify_rows { 1 } else { MIN_BLANK_ROWS })?;
    let ink_rows = if source.certify_rows
        && bands.len() <= MAX_CERTIFIED_SOURCE_LINES + 1
        && bands.first().is_some_and(|band| band.start == 0)
        && bands.last().is_some_and(|band| band.end == source.height)
    {
        bands.windows(2).map(|pair| pair[0].end..pair[1].start).collect()
    } else {
        Vec::new()
    };
    if proof {
        eprintln!("proof6257-product phase=blank_bands bands={} ink_rows={} tile_pixels={}",
            bands.len(), ink_rows.len(), max_tile_pixels);
    }
    if (attempt.read_width.is_none() || source.dpi < MIN_STANDARD_SOURCE_DPI) && ink_rows.is_empty() {
        return None;
    }
    bands.retain(|band| band.end - band.start >= MIN_BLANK_ROWS);
    let mut plan = plan_strips(
        source.width,
        source.height,
        StripLimits {
            max_dimension: MAX_TILE_SIDE,
            max_lookback: 1024,
            max_tiles: attempt.max_strips,
            max_tile_pixels: max_tile_pixels as u64,
            max_total_pixels: MAX_SOURCE_PIXELS as u64,
        },
        &bands,
        cancelled,
    )
    .ok()?;
    // A tile boundary can leave a final strip containing only certified blank rows. ~keep
    plan.rows.retain(|rows| {
        !bands
            .iter()
            .any(|band| band.start <= rows.start && rows.end <= band.end)
    });
    (plan.rows.len() >= 2).then_some(StripPlan {
        source,
        rows: plan.rows,
        ink_rows,
    })
}

#[derive(Clone, Copy)]
enum SourceImageRead {
    Rendered(u32),
    RefusedRender,
    ReducedGrayJpeg,
}

#[cfg(test)]
fn certify(
    doc: &PdfDocument,
    page: usize,
    rendered_width: Option<u32>,
    byte_limit: usize,
    source_refusal: &mut Option<Unrecovered>,
) -> Option<Source> {
    let read = rendered_width.map_or(SourceImageRead::RefusedRender, SourceImageRead::Rendered);
    certify_source(doc, page, read, byte_limit, source_refusal)
}

fn certify_source(
    doc: &PdfDocument,
    page: usize,
    read: SourceImageRead,
    byte_limit: usize,
    source_refusal: &mut Option<Unrecovered>,
) -> Option<Source> {
    let rendered_width = match read {
        SourceImageRead::Rendered(width) => Some(width),
        SourceImageRead::RefusedRender | SourceImageRead::ReducedGrayJpeg => None,
    };
    let (frame, content) = page_frame_and_contents(doc, page)?;
    let Object::Stream { dict, data } = content else {
        return None;
    };
    if dict.contains_key("DecodeParms") {
        return None;
    }
    let filters = stream_filters(dict.get("Filter"))?;
    let paint = decode_probe_stream(&data, filters, 4096, byte_limit)?;
    let name = image_name(&paint, frame)?;
    let resources = doc.get_page_resources(page).ok()?;
    let resources = resources.as_dict()?;
    if resources.contains_key("ColorSpace") {
        return None;
    }
    let xobjects = doc.resolve_object(resources.get("XObject")?).ok()?;
    let Object::Stream { dict, data } = doc.resolve_object(xobjects.as_dict()?.get(&name)?).ok()? else {
        return None;
    };
    if dict.get("Subtype")?.as_name()? != "Image"
        || [
            "Mask",
            "SMask",
            "SMaskInData",
            "Decode",
            "ImageMask",
            "Alternates",
            "OC",
        ]
        .iter()
        .any(|key| dict.contains_key(*key))
    {
        return None;
    }
    let (width, height, dpi) = source_frame(&dict, frame, rendered_width)?;
    // Keep this image certificate's scalar-only filter grammar unchanged; shared content probes
    // and Indexed image certification admit singleton Flate arrays. ~keep
    let (packing, jpeg_components) = match (read, dict.get("Filter")?.as_name()?) {
        (SourceImageRead::RefusedRender | SourceImageRead::ReducedGrayJpeg, "DCTDecode") => {
            let components = match dict.get("ColorSpace")?.as_name()? {
                "DeviceGray" => 1,
                "DeviceRGB" if matches!(read, SourceImageRead::RefusedRender) => 3,
                _ => return None,
            };
            if dict.get("BitsPerComponent")?.as_integer()? != 8 || dict.contains_key("DecodeParms") {
                return None;
            }
            (None, Some(components))
        }
        (SourceImageRead::Rendered(_), "FlateDecode") => (
            Some(flate_packing_or_refusal(
                &dict,
                (width, height, dpi),
                (data.len(), byte_limit),
                source_refusal,
            )?),
            None,
        ),
        _ => return None,
    };
    source_density_or_refusal(packing, (width, height, dpi), (data.len(), byte_limit), source_refusal)?;
    let (samples, retained_bytes) = if let Some(packing) = packing {
        decode_source_gray(&data, width as usize, height as usize, packing, byte_limit)?
    } else {
        let samples = crate::extraction::image::decode_sequential_luma_jpeg(
            &data,
            (width, height),
            jpeg_components?,
            byte_limit,
        )?;
        let retained_bytes = samples.capacity().checked_add(data.len())?;
        (samples, retained_bytes)
    };
    Some(Source {
        width,
        height,
        dpi,
        samples,
        retained_bytes,
        certify_rows: dpi < MIN_STANDARD_SOURCE_DPI || packing.is_none_or(GrayPacking::requires_line_certificate),
        reread_split_row: dpi < MIN_STANDARD_SOURCE_DPI && packing == Some(GrayPacking::NeutralRgb),
    })
}

fn source_density_or_refusal(
    packing: Option<GrayPacking>,
    (width, height, dpi): (u32, u32, f64),
    (compressed_len, byte_limit): (usize, usize),
    source_refusal: &mut Option<Unrecovered>,
) -> Option<()> {
    if source_density_allowed(dpi, packing) {
        return Some(());
    }
    let (width, height) = (width as usize, height as usize);
    if packing == Some(GrayPacking::Bilevel)
        && dpi < MIN_STANDARD_SOURCE_DPI
        && packed_gray_peak_bytes(compressed_len, width, height, width.div_ceil(8))
            .is_some_and(|peak| peak <= byte_limit)
    {
        *source_refusal = Some(Unrecovered::BilevelBelowDensity(dpi));
    }
    None
}

fn flate_packing_or_refusal(
    dict: &std::collections::HashMap<String, Object>,
    frame: (u32, u32, f64),
    (compressed_len, byte_limit): (usize, usize),
    source_refusal: &mut Option<Unrecovered>,
) -> Option<GrayPacking> {
    let Some(packing) = flate_packing(dict, frame.0) else {
        *source_refusal = flate_refusal(dict, frame, compressed_len, byte_limit);
        return None;
    };
    Some(packing)
}

fn flate_refusal(
    dict: &std::collections::HashMap<String, Object>,
    (width, height, dpi): (u32, u32, f64),
    compressed_len: usize,
    byte_limit: usize,
) -> Option<Unrecovered> {
    let (width, height) = (width as usize, height as usize);
    let peak_bytes = packed_gray_peak_bytes(compressed_len, width, height, width.div_ceil(2))?;
    (dict.get("ColorSpace").and_then(Object::as_name) == Some("DeviceGray")
        && dict.get("BitsPerComponent").and_then(Object::as_integer) == Some(4)
        && !dict.contains_key("DecodeParms")
        && source_density_allowed(dpi, Some(GrayPacking::Byte))
        && peak_bytes <= byte_limit)
        .then_some(Unrecovered::FourBitGrayFlate)
}

fn packed_gray_peak_bytes(compressed: usize, width: usize, height: usize, stride: usize) -> Option<usize> {
    let packed = stride.checked_mul(height)?;
    retained_gray_bytes(compressed, width.checked_mul(height)?)?.checked_add(packed)
}

pub(super) fn image_name(paint: &[u8], frame: Rect) -> Option<String> {
    let mut index = 0;
    let mut image = None;
    let complete = visit_complete_content_stream(paint, 4, |operator| {
        match (index, operator) {
            (0, Operator::SaveState) | (3, Operator::RestoreState) => {}
            (1, Operator::Cm { a, b, c, d, e, f })
                if (a, b, c, d, e, f) == (frame.width, 0.0, 0.0, frame.height, frame.x, frame.y) => {}
            (2, Operator::Do { name }) => image = Some(name),
            _ => return false,
        }
        index += 1;
        true
    })
    .ok()?;
    if complete && index == 4 { image } else { None }
}

impl Source {
    fn encode_rows(&self, rows: Range<u32>) -> Option<Vec<u8>> {
        let width = self.width as usize;
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(
                &self.samples[rows.start as usize * width..rows.end as usize * width],
                self.width,
                rows.end - rows.start,
                image::ExtendedColorType::L8,
            )
            .ok()?;
        Some(bytes)
    }

    fn blank_bands(&self, cancelled: impl Fn() -> bool, min_rows: u32) -> Option<Vec<Range<u32>>> {
        let mut bands = Vec::new();
        let mut start = None;
        let mut line = LineFootprint::new(self.width as usize, self.dpi);
        for (y, row) in self.samples.chunks_exact(self.width as usize).enumerate() {
            if cancelled() {
                return None;
            }
            let y = y as u32;
            if row[0] >= MIN_LIGHT_SAMPLE && row.iter().all(|&sample| sample == row[0]) {
                line.finish()?;
                start.get_or_insert(y);
            } else {
                line.add(row)?;
                if let Some(first) = start.take()
                    && y - first >= min_rows
                {
                    bands.push(first..y);
                }
            }
        }
        line.finish()?;
        if let Some(first) = start
            && self.height - first >= min_rows
        {
            bands.push(first..self.height);
        }
        Some(bands)
    }
}

// A consistent narrow line start and no wide internal gaps exclude common
// multi-column or non-text strips before top-to-bottom concatenation. ~keep
struct LineFootprint {
    columns: Vec<bool>,
    first_ink: Option<usize>,
    rows: u32,
    max_rows: u32,
    max_gap: usize,
}

impl LineFootprint {
    fn new(width: usize, dpi: f64) -> Self {
        // Retain the existing low-density certificate bounds instead of tightening them. ~keep
        let scale = (dpi / MIN_STANDARD_SOURCE_DPI).max(1.0);
        Self {
            max_rows: (f64::from(MAX_LINE_ROWS) * scale).floor() as u32,
            max_gap: (MAX_COLUMN_GAP as f64 * scale).ceil() as usize,
            columns: vec![false; width],
            first_ink: None,
            rows: 0,
        }
    }

    fn add(&mut self, row: &[u8]) -> Option<()> {
        self.rows += 1;
        if self.rows > self.max_rows {
            return None;
        }
        for (column, &sample) in self.columns.iter_mut().zip(row) {
            *column |= sample < MIN_LIGHT_SAMPLE;
        }
        Some(())
    }

    fn finish(&mut self) -> Option<()> {
        if self.rows == 0 {
            return Some(());
        }
        let left = self.columns.iter().position(|&ink| ink)?;
        let right = self.columns.iter().rposition(|&ink| ink)?;
        let first = *self.first_ink.get_or_insert(left);
        if left.abs_diff(first) >= self.max_gap
            || self.columns[left..=right]
                .split(|&ink| ink)
                .any(|gap| gap.len() >= self.max_gap)
        {
            return None;
        }
        self.columns.fill(false);
        self.rows = 0;
        Some(())
    }
}

const DICTIONARY_INVALID: &str = crate::ocr_metadata_keys::OCR_TESSERACT_DICT_INVALID_WORD_RATIO_METADATA_KEY;

struct RecognitionQuality {
    psm: i32,
    words: u32,
    mean_confidence: f64,
    low_confidence_words: u32,
    dictionary_invalid: f64,
}

impl RecognitionQuality {
    fn from_result(result: &ExtractedDocument) -> Option<Self> {
        Self::from_result_with_psm(result, None)
    }

    fn from_result_with_psm(result: &ExtractedDocument, native_psm: Option<i32>) -> Option<Self> {
        let metadata = &result.metadata.additional;
        let words = super::word_count_of(metadata)?;
        // A standalone picture keeps an `Image` format record and reports the OCR PSM in
        // its additional metadata; a PDF page carries it in `FormatMetadata::Ocr`. ~keep
        let additional_psm = || {
            psm_value(&result.metadata).and_then(|value| {
                value
                    .as_str()
                    .and_then(|text| text.parse().ok())
                    .or_else(|| value.as_i64().and_then(|number| i32::try_from(number).ok()))
            })
        };
        let psm = match result.metadata.format.as_ref() {
            Some(crate::types::FormatMetadata::Ocr(format)) => native_psm.unwrap_or(format.psm),
            // A standalone picture records its format after the OCR read and keeps the
            // PSM in additional metadata. ~keep
            Some(crate::types::FormatMetadata::Image(_)) | None => native_psm.or_else(additional_psm)?,
            _ => return None,
        };
        // A page read may return no words at all. The strips still need its PSM, and an
        // empty baseline cannot be beaten on confidence, dictionary or low-confidence
        // ratios, so only a clean strip read can replace it. ~keep
        if words == 0 {
            return Some(Self {
                psm,
                words: 0,
                mean_confidence: 0.0,
                low_confidence_words: 0,
                dictionary_invalid: 1.0,
            });
        }
        Some(Self {
            psm,
            words,
            mean_confidence: super::mean_text_conf_of(metadata).filter(|mean| (0.0..=100.0).contains(mean))?,
            low_confidence_words: metadata
                .get("low_conf_word_count")?
                .as_u64()
                .and_then(|count| u32::try_from(count).ok())
                .filter(|&count| count <= words)?,
            dictionary_invalid: metadata
                .get(DICTIONARY_INVALID)?
                .as_f64()
                .filter(|ratio| (0.0..=1.0).contains(ratio))?,
        })
    }
}

#[derive(Default)]
struct TextAccumulator {
    psm: Option<i32>,
    text: String,
    words: u32,
    low_confidence_words: u32,
    confidence_sum: f64,
    dictionary_invalid_sum: f64,
    worst_dictionary_invalid: f64,
    lowest_strip_confidence: f64,
    complete_source_rows: bool,
}

impl TextAccumulator {
    fn add(&mut self, read: OcrPageRead, builtin_tesseract: bool) -> bool {
        // Only the built-in backend supplies the effective engine mode. Custom reads keep their
        // format-metadata contract even when the adapter parsed a PSM from additional metadata.
        let native_psm = if builtin_tesseract { read.psm } else { None };
        let result = read.document;
        let text = result.content.trim();
        if text.is_empty()
            || !result.tables.is_empty()
            || !result.formulas.is_empty()
            || !result.processing_warnings.is_empty()
            || result
                .metadata
                .image_preprocessing
                .as_ref()
                .is_some_and(|metadata| metadata.resize_error.is_some())
            || [
                "word_iterator_skipped_count",
                "dictionary_filtered_line_count",
                "non_text_block_word_count",
            ]
            .iter()
            .any(|key| {
                result
                    .metadata
                    .additional
                    .get(*key)
                    .is_some_and(|count| count.as_u64() != Some(0))
            })
            || self.text.len().saturating_add(text.len()).saturating_add(1) > MAX_OUTPUT_BYTES
        {
            return false;
        }
        let Some(quality) = RecognitionQuality::from_result_with_psm(&result, native_psm) else {
            return false;
        };
        let Some(total_words) = self.words.checked_add(quality.words) else {
            return false;
        };
        if self.psm.is_some_and(|psm| psm != quality.psm) {
            return false;
        }
        self.psm = Some(quality.psm);
        // A strip boundary is a blank band, so the blocks on either side stay separate paragraphs. ~keep
        if !self.text.is_empty() {
            self.text.push_str("\n\n");
        }
        self.text.push_str(text);
        self.words = total_words;
        self.low_confidence_words += quality.low_confidence_words;
        self.confidence_sum += quality.mean_confidence * f64::from(quality.words);
        // Use the worst strip for acceptance. The reported ratio weights by retained word count,
        // because the backend does not expose the dictionary-specific denominator. ~keep
        self.worst_dictionary_invalid = self.worst_dictionary_invalid.max(quality.dictionary_invalid);
        self.lowest_strip_confidence = self.lowest_strip_confidence.min(quality.mean_confidence);
        self.dictionary_invalid_sum += quality.dictionary_invalid * f64::from(quality.words);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::hidden_layer::decode_exact_flate;
    use super::*;
    use crate::core::config::OcrQualityThresholds;
    use crate::extractors::pdf::ocr::rendering::PageSource;
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use std::io::Write;

    /// The recovered text of a tall scan comes from other reads than the tables of the page. The
    /// record of a table stays and loses the places of its words.
    #[test]
    fn a_table_of_a_recovered_tall_scan_forgets_the_places_of_its_words() {
        use crate::types::{OcrCellWord, OcrTableRead, Table, TableOcrRead};
        let table = Table {
            cells: vec![vec!["Subtotal".to_string()]],
            page_number: 1,
            ocr_read: TableOcrRead(Some(std::sync::Arc::new(OcrTableRead {
                cell_words: vec![OcrCellWord {
                    text: "Subtotal".to_string(),
                    bounds: [6553, 13107, 16383, 19660],
                }],
                cell_words_complete: true,
                ..Default::default()
            }))),
            ..Default::default()
        };
        let mut original = ExtractedDocument {
            tables: vec![std::sync::Arc::new(table)],
            ..Default::default()
        };
        let recovered = TextAccumulator {
            text: "Subtotal 60,000".to_string(),
            ..Default::default()
        };

        apply_recovery(&mut original, recovered, 0, 2);

        let record = original.tables[0].ocr_read.0.as_deref().expect("the record stays");
        assert!(record.cell_words.is_empty() && !record.cell_words_complete);
    }

    #[test]
    fn anchored_plan_requires_unique_owners_before_attaching_replacements() {
        use crate::types::internal::{ElementKind, InternalDocument, InternalElement, OcrSourceSpan};

        let mut element = InternalElement::text(ElementKind::Paragraph, "unchanged", 0);
        let span = |occurrence| OcrSourceSpan {
            owner: element.id.clone(),
            occurrence,
            replacement: None,
            insertion: None,
            panel_order: None,
            source: 0..1,
            destination: 0,
        };
        let spans = vec![span(1), span(2), span(2)];
        element.ocr_source_spans = spans;
        let mut read = ExtractedDocument {
            ocr_internal_document: Some(InternalDocument {
                elements: vec![element],
                ..Default::default()
            }),
            ..Default::default()
        };
        let plan = |read: &ExtractedDocument| {
            anchored_span_edits(
                read.ocr_internal_document.as_ref().expect("internal document"),
                None,
                None,
                Some(vec![(1, "a".into(), "A".into()), (2, "b".into(), "B".into())]),
            )
        };
        assert!(plan(&read).is_empty());
        let document = read.ocr_internal_document.as_mut().expect("internal document");
        assert!(
            document.elements[0]
                .ocr_source_spans
                .iter()
                .all(|span| span.replacement.is_none())
        );
        document.elements[0].ocr_source_spans.pop();
        let edits = plan(&read);
        assert!(matches!(
            edits.as_slice(),
            [
                SpanEdit::AnnotateSourceSpan {
                    element: 0,
                    span: 0,
                    ..
                },
                SpanEdit::AnnotateSourceSpan {
                    element: 0,
                    span: 1,
                    ..
                }
            ]
        ));
        use crate::extractors::pdf::reconcile::span_edit::{ReadSurfaces, apply};
        apply(ReadSurfaces::of(&mut read), edits);
        let element = &read.ocr_internal_document.as_ref().expect("internal document").elements[0];
        assert_eq!(element.text, "unchanged");
        assert_eq!(
            element.ocr_source_spans[0].replacement,
            Some(("a".into(), "A".into(), 2))
        );
        assert_eq!(
            element.ocr_source_spans[1].replacement,
            Some(("b".into(), "B".into(), 2))
        );
    }

    #[test]
    fn anchored_span_edits_preserve_all_annotations_on_one_owner() {
        use crate::extractors::pdf::reconcile::span_edit::{ReadSurfaces, apply};
        use crate::types::internal::{
            ElementKind, InternalDocument, InternalElement, OcrGapInsertion, OcrPanelOrder, OcrSourceSpan,
        };

        let mut element = InternalElement::text(ElementKind::Paragraph, "body", 0);
        element.ocr_source_spans.push(OcrSourceSpan {
            owner: element.id.clone(),
            occurrence: 3,
            replacement: None,
            insertion: None,
            panel_order: None,
            source: 0..4,
            destination: 0,
        });
        let document = InternalDocument {
            elements: vec![element],
            ..Default::default()
        };
        let gap = OcrGapInsertion {
            anchors: [[1, 2], [3, 4]],
            text: "gap".into(),
        };
        let order = OcrPanelOrder {
            heading: [5, 6],
            panel: [1, 2, 3, 4, 7],
        };
        let edits = anchored_span_edits(
            &document,
            Some(gap.clone()),
            Some(order.clone()),
            Some(vec![(3, "body".into(), "replacement".into())]),
        );
        assert_eq!(edits.len(), 3);
        let mut read = ExtractedDocument {
            content: "body".into(),
            ocr_internal_document: Some(document),
            ..Default::default()
        };
        apply(ReadSurfaces::of(&mut read), edits);
        let element = &read.ocr_internal_document.as_ref().expect("internal document").elements[0];
        let owner = &element.ocr_source_spans[0];
        assert_eq!(owner.insertion.as_ref(), Some(&gap));
        assert_eq!(owner.panel_order.as_ref(), Some(&order));
        assert_eq!(owner.replacement, Some(("body".into(), "replacement".into(), 1)));
        assert_eq!(owner.source, 0..4);
        assert_eq!(element.text, "body");
        assert_eq!(read.content, "body");
    }

    const TALL_FIXTURE: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/repros/tall-scan-strips/strict-tall.pdf"
    ));

    fn repeated_words(prefix: &str, count: usize) -> String {
        (0..count)
            .map(|index| format!("{prefix}{index}"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn confident_recovered(content: &str, invalid: f64, words: u32) -> TextAccumulator {
        let mut recovered = TextAccumulator {
            lowest_strip_confidence: 100.0,
            complete_source_rows: true,
            ..Default::default()
        };
        assert!(recovered.add(recognized(content, 95.0, invalid, words).into(), false));
        recovered
    }

    struct StripBackend;

    impl Plugin for StripBackend {
        fn name(&self) -> &str {
            "tall-source-strip-test"
        }
        fn version(&self) -> String {
            "1.0.0".to_owned()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    #[async_trait::async_trait]
    impl OcrBackend for StripBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_page(&self, _: bytes::Bytes, _: &OcrConfig) -> crate::Result<OcrPageRead> {
            panic!("custom primary strips must use owned-byte dispatch");
        }
        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            Ok(recognized(
                "alpha bravo charlie delta echo foxtrot golf hotel india juliet \
                 kilo lima mike november oscar papa quebec romeo sierra tango",
                95.0,
                0.0,
                20,
            ))
        }
    }

    fn recognized(content: &str, mean: f64, invalid: f64, words: u32) -> ExtractedDocument {
        let mut result = ExtractedDocument {
            content: content.into(),
            ..Default::default()
        };
        result.metadata.format = Some(crate::types::FormatMetadata::Ocr(crate::types::OcrMetadata {
            language: "eng".into(),
            psm: 11,
            output_format: "markdown".into(),
            table_count: 0,
            table_rows: None,
            table_cols: None,
        }));
        result.metadata.additional.extend([
            (Cow::Borrowed("mean_text_conf"), mean.into()),
            (Cow::Borrowed("word_count"), words.into()),
            (Cow::Borrowed("low_conf_word_count"), 0.into()),
            (
                Cow::Borrowed(crate::ocr_metadata_keys::OCR_TESSERACT_DICT_INVALID_WORD_RATIO_METADATA_KEY),
                invalid.into(),
            ),
        ]);
        result
    }

    #[test]
    fn more_low_confidence_or_dictionary_invalid_words_do_not_replace_original() {
        let original = recognized("The clean original", 96.0, 0.0, 3);
        let low_confidence = recognized("The clean original has more words", 72.0, 0.0, 6);
        let invalid_words = recognized("The clean original xzzz yyzz", 98.0, 0.4, 5);
        for candidate in [low_confidence, invalid_words] {
            let mut recovered = TextAccumulator::default();
            assert!(recovered.add(candidate.into(), false));
            assert!(!should_replace(
                &original.content,
                RecognitionQuality::from_result(&original).unwrap(),
                &recovered
            ));
        }
    }

    #[test]
    fn strip_accumulation_uses_native_mode_and_preserves_legacy_mode() {
        let strip = |text, psm| OcrPageRead {
            document: recognized(text, 95.0, 0.0, 2),
            processed_size: None,
            psm,
        };
        let mut native = TextAccumulator::default();
        assert!(native.add(strip("first strip", Some(6)), true));
        assert!(!native.add(strip("different mode", Some(11)), true));
        assert!(native.add(strip("second strip", Some(6)), true));
        assert_eq!(native.text, "first strip\n\nsecond strip");
        assert_eq!(native.psm, Some(6));

        let mut legacy = TextAccumulator::default();
        assert!(legacy.add(strip("first strip", Some(6)), false));
        assert!(legacy.add(strip("second strip", Some(11)), false));
        assert_eq!(legacy.text, native.text);
        assert_eq!(legacy.psm, Some(11));

        let mut without_receipt = TextAccumulator::default();
        assert!(without_receipt.add(strip("first strip", None), true));
        assert_eq!(without_receipt.psm, Some(11));
    }

    #[test]
    fn strip_reports_incomplete_word_iteration_and_is_rejected() {
        let mut result = recognized("The clean original has more words", 98.0, 0.0, 6);
        result
            .metadata
            .additional
            .insert(Cow::Borrowed("word_iterator_skipped_count"), 1.into());
        let mut recovered = TextAccumulator::default();
        assert!(!recovered.add(result.into(), false));
        assert!(recovered.text.is_empty());
    }

    #[test]
    fn uncounted_extra_words_in_downscaled_text_do_not_veto_better_strips() {
        let original = recognized(&repeated_words("garbage", 728), 39.0, 0.0, 347);
        let mut recovered = TextAccumulator::default();
        assert!(recovered.add(recognized(&repeated_words("source", 440), 95.0, 0.0, 440).into(), false));
        assert!(
            should_replace(
                &original.content,
                RecognitionQuality::from_result(&original).unwrap(),
                &recovered
            ),
            "strips with more counted words win even when merged extra reads lengthen the original text"
        );
    }

    #[test]
    fn confident_complete_strips_replace_a_low_confidence_dictionary_noisy_read() {
        let original = recognized(&repeated_words("ab", 728), 39.0, 0.0, 347);
        let candidate_text = repeated_words("Source", 440);
        let mut accepted = TextAccumulator {
            lowest_strip_confidence: 100.0,
            complete_source_rows: true,
            ..Default::default()
        };
        assert!(accepted.add(recognized(&candidate_text, 95.0, 0.061, 440).into(), false));
        assert!(should_replace(
            &original.content,
            RecognitionQuality::from_result(&original).unwrap(),
            &accepted
        ));
        accepted.complete_source_rows = false;
        assert!(
            !should_replace(
                &original.content,
                RecognitionQuality::from_result(&original).unwrap(),
                &accepted
            ),
            "an incomplete strip certificate must not replace the downscaled read"
        );
        let mut low_confidence = TextAccumulator {
            lowest_strip_confidence: 100.0,
            complete_source_rows: true,
            ..Default::default()
        };
        assert!(low_confidence.add(recognized(&candidate_text, 84.0, 0.061, 440).into(), false));
        assert!(
            !should_replace(
                &original.content,
                RecognitionQuality::from_result(&original).unwrap(),
                &low_confidence
            ),
            "strips below the per-strip confidence floor must not replace the downscaled read"
        );
    }

    #[test]
    fn confident_strips_respect_a_lowered_dictionary_threshold_and_bounded_ceiling() {
        let original = recognized(&repeated_words("ab", 728), 39.0, 0.0, 347);
        let content = repeated_words("Source", 440);
        let recovered = confident_recovered(&content, 0.061, 440);
        let lowered = OcrQualityThresholds {
            max_ocr_output_dict_invalid_word_ratio: 0.05,
            ..Default::default()
        };
        assert!(
            !should_replace_with_source_evidence(
                &original.content,
                RecognitionQuality::from_result(&original).unwrap(),
                &recovered,
                &lowered,
                true,
            ),
            "a lowered configured dictionary threshold must reject confident strips"
        );
        let garbage = confident_recovered(&content, MAX_CONFIDENT_STRIP_DICTIONARY_INVALID + 0.01, 440);
        assert!(
            !should_replace_with_source_evidence(
                &original.content,
                RecognitionQuality::from_result(&original).unwrap(),
                &garbage,
                &OcrQualityThresholds::default(),
                true,
            ),
            "dictionary-garbage strips must not bypass the bounded strip ceiling"
        );
    }

    #[test]
    fn a_legible_downscaled_read_keeps_the_fallback_against_confident_strips() {
        let original = recognized(&repeated_words("clean", 728), 75.0, 0.0, 347);
        let recovered = confident_recovered(&repeated_words("Source", 440), 0.061, 440);
        assert!(
            !should_replace_with_source_evidence(
                &original.content,
                RecognitionQuality::from_result(&original).unwrap(),
                &recovered,
                &OcrQualityThresholds::default(),
                true,
            ),
            "a downscaled read at the confidence floor must keep the fallback"
        );
    }

    #[test]
    fn fragmented_confident_strip_text_does_not_replace_a_low_confidence_read() {
        let original = recognized(&repeated_words("ab", 728), 39.0, 0.0, 347);
        let fragmented = "ab ".repeat(440);
        let recovered = confident_recovered(&fragmented, 0.061, 440);
        let thresholds = OcrQualityThresholds::default();
        assert!(
            super::super::scoring::is_ocr_recognition_noise(&recovered.text, &thresholds),
            "the fixture candidate must be fragmented recognition noise"
        );
        assert!(
            !should_replace_with_source_evidence(
                &original.content,
                RecognitionQuality::from_result(&original).unwrap(),
                &recovered,
                &thresholds,
                true,
            ),
            "fragmented confident candidates must not replace the downscaled read"
        );
    }

    #[test]
    fn strip_candidate_rejection_leaves_the_original_untouched() {
        let original = recognized("The original read", 90.0, 0.0, 3);
        let candidate = ReplacementCandidate {
            recovered: confident_recovered("The original read", 0.0, 3),
            page: 1,
            strips: 1,
            pdf_frame: Some(PdfReplacementFrame {
                raster: (450, 12000),
                clear_tables_and_formulas: true,
            }),
        };
        assert!(
            candidate
                .certify(
                    &original,
                    RecognitionQuality::from_result(&original).unwrap(),
                    &Default::default(),
                    true,
                )
                .is_none()
        );
        assert_eq!(original.content, "The original read");
        assert!(
            !original
                .metadata
                .additional
                .contains_key(crate::ocr_metadata_keys::OCR_SOURCE_STRIP_ORIGINAL_FRAME_METADATA_KEY)
        );
    }

    #[test]
    fn accepted_pdf_candidate_records_frame_before_clearing_processed_size() {
        use crate::ocr_metadata_keys::{
            OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY, OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY,
            OCR_SOURCE_STRIP_ORIGINAL_FRAME_METADATA_KEY,
        };

        let mut original = recognized("The original read", 50.0, 0.0, 3);
        original
            .metadata
            .additional
            .insert(OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY.into(), 154.into());
        original
            .metadata
            .additional
            .insert(OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY.into(), 4096.into());
        let candidate = ReplacementCandidate {
            recovered: confident_recovered("The source read has more words", 0.0, 6),
            page: 1,
            strips: 2,
            pdf_frame: Some(PdfReplacementFrame {
                raster: (450, 12000),
                clear_tables_and_formulas: true,
            }),
        };
        candidate
            .certify(
                &original,
                RecognitionQuality::from_result(&original).unwrap(),
                &Default::default(),
                true,
            )
            .expect("better strip read")
            .apply(&mut original, &ExtractionConfig::default());
        assert_eq!(
            original.metadata.additional[OCR_SOURCE_STRIP_ORIGINAL_FRAME_METADATA_KEY],
            serde_json::json!({
                "page_number": 2, "rendered_width": 450, "rendered_height": 12000,
                "processed_width": 154, "processed_height": 4096,
            })
        );
        assert!(
            !original
                .metadata
                .additional
                .contains_key(OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY)
        );
        assert_eq!(original.content, "The source read has more words");
    }

    #[test]
    fn fresh_jpeg_candidate_requires_complete_confident_clean_read_and_psm() {
        let thresholds = OcrQualityThresholds::default();
        let candidate = |recovered| ReplacementCandidate {
            recovered,
            page: 0,
            strips: 1,
            pdf_frame: None,
        };
        let good = || confident_recovered("The source text is clearly readable", 0.0, 6);
        assert!(candidate(good()).certify_fresh_jpeg(&thresholds).is_some());
        let mut incomplete = good();
        incomplete.complete_source_rows = false;
        assert!(candidate(incomplete).certify_fresh_jpeg(&thresholds).is_none());
        let mut low = good();
        low.lowest_strip_confidence = thresholds.min_ocr_mean_confidence - 1.0;
        assert!(candidate(low).certify_fresh_jpeg(&thresholds).is_none());
        let mut invalid = good();
        invalid.worst_dictionary_invalid = thresholds.max_ocr_output_dict_invalid_word_ratio + 0.01;
        assert!(candidate(invalid).certify_fresh_jpeg(&thresholds).is_none());
        let mut no_psm = good();
        no_psm.psm = None;
        assert!(candidate(no_psm).certify_fresh_jpeg(&thresholds).is_none());
    }

    #[test]
    fn accepted_recovery_updates_text_metrics_and_keeps_page_diagnostics() {
        let mut original = recognized("The clean original", 90.0, 0.1, 3);
        original.mime_type = Cow::Borrowed("application/pdf");
        original.metadata.extraction_duration_ms = Some(21);
        original.metadata.additional.insert(Cow::Borrowed("psm"), "11".into());
        original
            .metadata
            .additional
            .insert(Cow::Borrowed("median_word_conf"), 88.into());
        for key in ["dictionary_filtered_line_count", "dictionary_kept_numeral_line_count"] {
            original.metadata.additional.insert(Cow::Borrowed(key), 1.into());
        }
        original.processing_warnings.push(ProcessingWarning {
            source: Cow::Borrowed("ocr"),
            message: Cow::Borrowed("original diagnostic"),
        });
        let mut recovered = TextAccumulator::default();
        assert!(recovered.add(recognized("The clean original", 94.0, 0.0, 3).into(), false));
        assert!(recovered.add(recognized("has more words", 96.0, 0.0, 3).into(), false));
        assert!(should_replace(
            &original.content,
            RecognitionQuality::from_result(&original).unwrap(),
            &recovered
        ));
        ReplacementCandidate {
            recovered,
            page: 1,
            strips: 2,
            pdf_frame: None,
        }
        .certify(
            &original,
            RecognitionQuality::from_result(&original).unwrap(),
            &Default::default(),
            true,
        )
        .expect("better strip read")
        .apply(
            &mut original,
            &ExtractionConfig {
                output_format: crate::core::config::OutputFormat::Plain,
                ..Default::default()
            },
        );

        assert_eq!(original.content, "The clean original\n\nhas more words");
        assert_eq!(original.mime_type, "application/pdf");
        assert_eq!(original.metadata.extraction_duration_ms, Some(21));
        assert_eq!(original.metadata.additional["psm"], "11");
        assert!(matches!(
            original.metadata.format,
            Some(crate::types::FormatMetadata::Ocr(format)) if format.psm == 11
        ));
        assert_eq!(original.metadata.additional["word_count"], 6);
        assert_eq!(original.metadata.additional["mean_text_conf"], 95.0);
        assert_eq!(original.metadata.additional["low_conf_word_count"], 0);
        assert!(!original.metadata.additional.contains_key("median_word_conf"));
        assert!(
            !original
                .metadata
                .additional
                .contains_key("dictionary_filtered_line_count")
        );
        assert!(
            !original
                .metadata
                .additional
                .contains_key("dictionary_kept_numeral_line_count")
        );
        assert_eq!(original.processing_warnings[0].message, "original diagnostic");
        assert_eq!(
            original.processing_warnings[1].message,
            "Page 2 OCR used 2 source-image strips."
        );
    }

    #[test]
    fn gray_source_requires_exact_stream_end_and_size() {
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(&[0, 1, 254, 255]).unwrap();
        let mut compressed = encoder.finish().unwrap();
        assert_eq!(decode_exact_flate(&compressed, 4), Some(vec![0, 1, 254, 255]));
        assert_eq!(decode_exact_flate(&compressed, 3), None);
        assert_eq!(decode_exact_flate(&compressed, 5), None);
        assert_eq!(decode_exact_flate(&compressed[..compressed.len() - 1], 4), None);
        compressed.push(0);
        assert_eq!(decode_exact_flate(&compressed, 4), None);
    }

    #[test]
    fn bilevel_source_ignores_padding_and_budgets_packed_and_expanded_rows() {
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder
            .write_all(&[0b1010_0101, 0b0111_1111, 0b0101_1010, 0b1000_0000])
            .unwrap();
        let compressed = encoder.finish().unwrap();
        let retained = compressed.len() + 18 + 1;
        let peak = retained + 4;
        let expected = vec![255, 0, 255, 0, 0, 255, 0, 255, 0, 0, 255, 0, 255, 255, 0, 255, 0, 255];
        assert_eq!(
            decode_source_gray(&compressed, 9, 2, GrayPacking::Bilevel, peak),
            Some((expected, retained))
        );
        assert_eq!(
            decode_source_gray(&compressed, 9, 2, GrayPacking::Bilevel, peak - 1),
            None
        );
        assert_eq!(decode_source_gray(&compressed, 9, 1, GrayPacking::Bilevel, peak), None);
    }

    #[test]
    fn neutral_rgb_source_requires_equal_channels_and_simultaneous_buffers() {
        let compress = |samples: &[u8]| {
            let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
            encoder.write_all(samples).unwrap();
            encoder.finish().unwrap()
        };
        let neutral = compress(&[10, 10, 10, 205, 205, 205]);
        let coloured = compress(&[10, 10, 10, 205, 206, 205]);
        let retained = neutral.len() + 2 + 1;
        let peak = retained + 6;
        assert_eq!(
            decode_source_gray(&neutral, 2, 1, GrayPacking::NeutralRgb, peak),
            Some((vec![10, 205], retained))
        );
        assert_eq!(
            decode_source_gray(&neutral, 2, 1, GrayPacking::NeutralRgb, peak - 1),
            None
        );
        assert_eq!(
            decode_source_gray(&coloured, 2, 1, GrayPacking::NeutralRgb, usize::MAX),
            None
        );
    }

    #[test]
    fn source_line_proof_rejects_a_split_or_omission_of_an_ink_row() {
        use crate::ocr_metadata_keys::{
            OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY, OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY,
        };
        use crate::types::{OcrBoundingGeometry, OcrElement, OcrElementLevel};
        let line = |text: &str, top| OcrElement {
            text: text.to_owned(),
            level: OcrElementLevel::Line,
            geometry: OcrBoundingGeometry::Rectangle {
                left: 20,
                top,
                width: 100,
                height: 5,
            },
            ..Default::default()
        };
        let mut result = ExtractedDocument {
            content: "one\ntwo".to_owned(),
            ocr_elements: vec![line("one", 11), line("two", 30)],
            ..Default::default()
        };
        result
            .metadata
            .additional
            .insert(Cow::Borrowed(OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY), 200.into());
        result
            .metadata
            .additional
            .insert(Cow::Borrowed(OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY), 60.into());
        let ink = [110..117, 130..137];
        let frame = crate::ocr_receipt::processed_sides(&result.metadata);
        let frame = frame.0.zip(frame.1);
        result.metadata.additional.clear();
        assert!(certified_strip_lines_in_frame(&result, frame, 200, &(100..160), &ink));
        result.ocr_elements[1] = line("two", 12);
        assert!(!certified_strip_lines_in_frame(&result, frame, 200, &(100..160), &ink));
        result.ocr_elements.pop();
        result.content = "one".to_owned();
        assert!(!certified_strip_lines_in_frame(&result, frame, 200, &(100..160), &ink));
    }

    fn source_with_filter_spellings(singleton_content: bool, singleton_image: bool) -> PdfDocument {
        let mut pdf = lopdf::Document::load_mem(TALL_FIXTURE).unwrap();
        let mut images = 0;
        let mut contents = 0;
        for stream in pdf
            .objects
            .values_mut()
            .filter_map(|object| object.as_stream_mut().ok())
        {
            if stream.dict.get(b"Subtype").and_then(lopdf::Object::as_name).ok() == Some(b"Image") {
                assert_eq!(stream.dict.get(b"Filter").unwrap().as_name().unwrap(), b"FlateDecode");
                if singleton_image {
                    stream
                        .dict
                        .set("Filter", vec![lopdf::Object::Name(b"FlateDecode".to_vec())]);
                }
                images += 1;
            } else {
                if singleton_content {
                    let paint = stream.decompressed_content().unwrap();
                    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
                    encoder.write_all(&paint).unwrap();
                    stream.set_content(encoder.finish().unwrap());
                    stream
                        .dict
                        .set("Filter", vec![lopdf::Object::Name(b"FlateDecode".to_vec())]);
                    assert_eq!(stream.decompressed_content().unwrap(), paint);
                }
                contents += 1;
            }
        }
        assert_eq!((images, contents), (1, 1));
        let mut bytes = Vec::new();
        pdf.save_to(&mut bytes).unwrap();
        PdfDocument::from_bytes(bytes).unwrap()
    }

    #[test]
    fn non_indexed_image_certificate_keeps_scalar_filters_while_content_probes_accept_singletons() {
        for (content, image, admitted) in [(false, false, true), (true, false, true), (true, true, false)] {
            let document = source_with_filter_spellings(content, image);
            assert_eq!(
                certify(&document, 0, Some(1100), 100 * 1024 * 1024, &mut None).is_some(),
                admitted
            );
        }
    }

    fn four_bit_gray_source(extra_paint: bool) -> PdfDocument {
        let mut pdf = lopdf::Document::load_mem(TALL_FIXTURE).expect("ordinary grayscale text fixture");
        let image = pdf.get_object_mut((5, 0)).unwrap().as_stream_mut().unwrap();
        let width = image.dict.get(b"Width").unwrap().as_i64().unwrap() as usize;
        let height = image.dict.get(b"Height").unwrap().as_i64().unwrap() as usize;
        assert_eq!((width, height), (1275, 9000));
        let samples = image.get_plain_content_with_limit(width * height).unwrap();
        assert_eq!(samples.len(), width * height);
        let mut packed = Vec::with_capacity(width.div_ceil(2) * height);
        for row in samples.chunks_exact(width) {
            packed.extend(
                row.chunks(2)
                    .map(|pair| (pair[0] & 0xf0) | (pair.get(1).copied().unwrap_or(255) >> 4)),
            );
        }
        assert_eq!(packed.len(), width.div_ceil(2) * height);
        image.set_plain_content(packed);
        image.dict.set("BitsPerComponent", 4i64);
        image.compress().expect("compress the valid four-bit scan");
        assert_eq!(image.dict.get(b"Filter").unwrap().as_name().unwrap(), b"FlateDecode");

        if extra_paint {
            let content = pdf.get_object_mut((4, 0)).unwrap().as_stream_mut().unwrap();
            let mut paint = content.decompressed_content().unwrap();
            paint.extend_from_slice(b"\n0 0 2 2 re f\n");
            content.set_plain_content(paint);
        }
        let mut bytes = Vec::new();
        pdf.save_to(&mut bytes).unwrap();
        PdfDocument::from_bytes(bytes).expect("read valid synthetic PDF")
    }

    #[test]
    fn existing_bilevel_scans_reach_the_source_density_gate() {
        let low = include_bytes!("../../../../../../fixtures/repros/tall-scan-strips/bilevel-120.pdf");
        let standard = include_bytes!("../../../../../../fixtures/repros/tall-scan-strips/bilevel-tall.pdf");
        const BUDGET: usize = 32 * 1024 * 1024;
        const READ_WIDTH: Option<u32> = Some(435);
        for (bytes, expected_dpi, allowed) in [(low.as_slice(), 120.0, false), (standard.as_slice(), 150.0, true)] {
            let document = PdfDocument::from_bytes(bytes.to_vec()).expect("open tagged bilevel scan");
            let (frame, Object::Stream { dict, data }) =
                page_frame_and_contents(&document, 0).expect("single page content")
            else {
                panic!("expected the page's content stream");
            };
            assert!(!dict.contains_key("DecodeParms"));
            let filters = stream_filters(dict.get("Filter")).expect("page stream filter");
            let paint = decode_probe_stream(&data, filters, 4096, BUDGET).expect("certified page paint");
            let name = image_name(&paint, frame).expect("full-page scan paint");
            let resources = document.get_page_resources(0).unwrap();
            let xobjects = document
                .resolve_object(&resources.as_dict().unwrap()["XObject"])
                .unwrap();
            let image = document.resolve_object(&xobjects.as_dict().unwrap()[&name]).unwrap();
            let Object::Stream { dict, data } = image else {
                panic!("expected the painted image stream");
            };
            assert_eq!(dict.get("Filter").and_then(Object::as_name), Some("FlateDecode"));
            let (width, height, dpi) = source_frame(&dict, frame, READ_WIDTH).expect("eligible source frame");
            assert!((dpi - expected_dpi).abs() < 0.01);
            assert!(flate_packing(&dict, width) == Some(GrayPacking::Bilevel));
            let expanded = width as usize * height as usize;
            let packed = (width as usize).div_ceil(8) * height as usize;
            let peak = retained_gray_bytes(data.len(), expanded).unwrap() + packed;
            assert!(peak < BUDGET);
            assert_eq!(source_density_allowed(dpi, Some(GrayPacking::Bilevel)), allowed);
            let mut refusal = None;
            let accepted = certify(&document, 0, READ_WIDTH, BUDGET, &mut refusal).is_some();
            assert_eq!(accepted, allowed);
            if allowed {
                assert!(refusal.is_none());
            } else {
                assert!(matches!(refusal, Some(Unrecovered::BilevelBelowDensity(dpi)) if dpi == expected_dpi));
                for (budget, specific) in [(peak - 1, false), (peak, true)] {
                    let mut refusal = None;
                    assert!(certify(&document, 0, READ_WIDTH, budget, &mut refusal).is_none());
                    assert_eq!(matches!(refusal, Some(Unrecovered::BilevelBelowDensity(_))), specific);
                    if !specific {
                        assert!(refusal.is_none());
                    }
                }
            }
        }
    }

    #[test]
    fn bilevel_above_maximum_density_is_not_reported_as_below_minimum() {
        let mut refusal = None;
        let accepted = source_density_or_refusal(
            Some(GrayPacking::Bilevel),
            (1275, 12000, 300.01),
            (1, 32 * 1024 * 1024),
            &mut refusal,
        );
        assert!(accepted.is_none());
        assert!(refusal.is_none());
    }

    const SMALL_GRAY_SCAN: (u32, u32) = (257, 4100);

    fn four_bit_gray_refusal_requires_the_full_memory_budget() {
        let (width, height) = SMALL_GRAY_SCAN;
        let packed = width.div_ceil(2) as usize * height as usize;
        let compressed = strip_fixture::flate(&vec![0xff; packed]);
        let document = strip_fixture::scan_flate_pdf_at(
            SMALL_GRAY_SCAN,
            "/ColorSpace /DeviceGray /BitsPerComponent 4",
            &compressed,
            144.0,
        );
        let peak = compressed.len() + width as usize * height as usize + 1 + packed;
        for (budget, specific) in [(peak - 1, false), (peak, true)] {
            let mut refusal = None;
            assert!(certify(&document, 0, Some(128), budget, &mut refusal).is_none());
            assert_eq!(matches!(refusal, Some(Unrecovered::FourBitGrayFlate)), specific);
            if !specific {
                assert!(refusal.is_none());
            }
        }
    }

    async fn supported_blank_gray_flate_keeps_generic_warning(
        backend: &Arc<dyn OcrBackend>,
        config: &ExtractionConfig,
        ocr: &OcrConfig,
    ) {
        let (width, height) = SMALL_GRAY_SCAN;
        let compressed = strip_fixture::flate(&vec![255; width as usize * height as usize]);
        let document = strip_fixture::scan_flate_pdf_at(SMALL_GRAY_SCAN, strip_fixture::GRAY, &compressed, 144.0);
        let mut refusal = None;
        assert!(certify(&document, 0, Some(128), 2 * 1024 * 1024, &mut refusal).is_some());
        assert!(refusal.is_none());
        let raster = (
            0,
            crate::extractors::pdf::ocr::rendering::PageSource::Png(Arc::new(Vec::new())),
            128,
            2050,
        );
        let mut original = recognized("The clean original", 1.0, 0.0, 3);
        assert!(
            !try_replace(&mut original, backend, config, ocr, (&document, 0), &raster)
                .await
                .unwrap()
        );
        assert_eq!(original.content, "The clean original");
        assert_eq!(original.processing_warnings.len(), 1);
        assert_eq!(
            original.processing_warnings[0].message,
            "Page 1 was read from a render downscaled to 72 DPI and its source-image strips were not used: \
             the page is not one scan image in a supported encoding and density within the memory limit, \
             or a strip did not read as its source lines. The text may be incomplete."
        );
    }

    #[tokio::test]
    async fn tall_scan_reports_four_bit_gray_only_after_source_certification() {
        crate::plugins::ensure_ocr_backends_initialized(crate::plugins::set::default_plugin_set());
        let backend = crate::plugins::registry::get_ocr_backend_registry()
            .read()
            .get("tesseract")
            .unwrap();
        let config = ExtractionConfig::default();
        let ocr = OcrConfig::default();
        four_bit_gray_refusal_requires_the_full_memory_budget();
        supported_blank_gray_flate_keeps_generic_warning(&backend, &config, &ocr).await;
        let raster = (
            0,
            crate::extractors::pdf::ocr::rendering::PageSource::Png(Arc::new(Vec::new())),
            850,
            6000,
        );
        let reason = "the painted scan uses 4-bit DeviceGray with Flate, which source-image strips do not support";

        for (extra_paint, confidence, specific_warning, total_warnings) in
            [(false, 1.0, 1, 1), (true, 1.0, 0, 1), (false, 99.0, 0, 0)]
        {
            let document = four_bit_gray_source(extra_paint);
            let mut original = recognized("The clean original", confidence, 0.0, 3);
            assert!(
                !try_replace(&mut original, &backend, &config, &ocr, (&document, 0), &raster)
                    .await
                    .unwrap()
            );
            assert_eq!(original.content, "The clean original");
            assert_eq!(original.processing_warnings.len(), total_warnings);
            assert_eq!(
                original
                    .processing_warnings
                    .iter()
                    .filter(|warning| warning.message.contains(reason))
                    .count(),
                specific_warning
            );
            if specific_warning == 1 {
                assert_eq!(
                    original.processing_warnings[0].message,
                    format!(
                        "Page 1 was read from a render downscaled to 100 DPI and its source-image strips were not used: {reason}. The text may be incomplete."
                    )
                );
            }
        }
    }

    #[test]
    fn source_and_normal_raster_are_charged_before_strip_buffers() {
        let document = PdfDocument::from_bytes(TALL_FIXTURE.to_vec()).expect("real source image fixture");
        let mut attempt = Attempt {
            plugins: crate::plugins::set::default_plugin_set(),
            document: &document,
            page: 0,
            raster: Some((1100, 7765, 128_000)),
            read_width: Some(1100),
            byte_limit: 100 * 1024 * 1024,
            max_strips: MAX_STRIPS,
            cancel: None,
            read_error: Default::default(),
        };
        let StripPlan {
            source, rows: strips, ..
        } = prepare(&attempt, || false, &mut None).expect("admitted bounded strips");
        assert_eq!(source.height, 9000);
        assert_eq!(strips.first().unwrap().start, 0);
        assert_eq!(strips.last().unwrap().end, 8812);
        let bands = source.blank_bands(|| false, MIN_BLANK_ROWS).unwrap();
        assert!(bands.iter().any(|band| band.start <= 8812 && band.end == source.height));
        let peak = 1100 * 7765 * 4
            + 128_000
            + FIXED_WORK_BYTES
            + source.retained_bytes
            + strips.iter().map(|rows| rows.len()).max().unwrap() * source.width as usize * TILE_BYTES_PER_PIXEL;
        assert!(peak <= attempt.byte_limit);
        attempt.byte_limit = 32 * 1024 * 1024;
        assert!(prepare(&attempt, || false, &mut None).is_none());
    }

    fn synthetic_neutral_rgb_scan(width: u32, height: u32, dpi: f64) -> (PdfDocument, usize) {
        let mut samples = vec![255_u8; width as usize * height as usize * 3];
        for y in 0..height {
            if (10..20).contains(&(y % 40)) {
                let row = y as usize * width as usize * 3;
                for x in 32..width - 32 {
                    samples[row + x as usize * 3..row + x as usize * 3 + 3].fill(0);
                }
            }
        }
        let compressed = strip_fixture::flate(&samples);
        let compressed_len = compressed.len();
        let document = strip_fixture::scan_flate_pdf_at(
            (width, height),
            "/ColorSpace /DeviceRGB /BitsPerComponent 8",
            &compressed,
            dpi,
        );
        (document, compressed_len)
    }

    #[tokio::test]
    async fn raw_raster_try_replace_admits_strips_at_the_decode_boundary_and_charges_encoded_copies() {
        const WIDTH: u32 = 300;
        const HEIGHT: u32 = 4400;
        const RENDER: (u32, u32) = (260, 3850);
        const DPI: f64 = 150.0;
        let (document, compressed_len) = synthetic_neutral_rgb_scan(WIDTH, HEIGHT, DPI);
        let pixels = WIDTH as usize * HEIGHT as usize;
        let packed_bytes = pixels * 3;
        let retained = compressed_len + pixels + 1;
        let decoded_peak = retained + packed_bytes;
        let render_work = RENDER.0 as usize * RENDER.1 as usize * 4;
        let byte_limit = FIXED_WORK_BYTES + render_work + decoded_peak;
        let config = ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Plain,
            security_limits: Some(crate::security::SecurityLimits {
                max_content_size: byte_limit,
                ..Default::default()
            }),
            ..Default::default()
        };
        let ocr = OcrConfig::default();
        let backend: Arc<dyn OcrBackend> = Arc::new(StripBackend);
        let raster_len = RENDER.0 as usize * RENDER.1 as usize * 3;
        let encoded_page = |page: PageSource| (0, page, RENDER.0, RENDER.1);

        let fresh = PageSource::from_rgb8(vec![0; raster_len], RENDER.0, RENDER.1).unwrap();
        assert_eq!(fresh.retained_encoded_bytes(), 0);
        let mut original = recognized("one two three", 39.0, 0.0, 3);
        let replaced = try_replace(
            &mut original,
            &backend,
            &config,
            &ocr,
            (&document, 0),
            &encoded_page(fresh.clone()),
        )
        .await
        .unwrap();
        assert!(
            replaced,
            "a raw raster must leave its pixels charged once and recover the strips: warnings={:?} content={:?}",
            original.processing_warnings, original.content
        );
        assert!(original.content.starts_with("alpha bravo"));
        assert!(
            original
                .processing_warnings
                .iter()
                .any(|warning| warning.message.contains("source-image strips.")),
            "{:?}",
            original.processing_warnings
        );

        let lazy = PageSource::from_rgb8(vec![0; raster_len], RENDER.0, RENDER.1).unwrap();
        let encoded = lazy.png().unwrap();
        assert!(!encoded.is_empty());
        assert_eq!(lazy.retained_encoded_bytes(), encoded.capacity());
        let mut stored_read = recognized("one two three", 39.0, 0.0, 3);
        assert!(
            !try_replace(
                &mut stored_read,
                &backend,
                &config,
                &ocr,
                (&document, 0),
                &encoded_page(PageSource::Png(encoded)),
            )
            .await
            .unwrap(),
            "a stored PNG's encoded bytes must exceed the exact decode boundary"
        );
        let mut lazy_read = recognized("one two three", 39.0, 0.0, 3);
        assert!(
            !try_replace(
                &mut lazy_read,
                &backend,
                &config,
                &ocr,
                (&document, 0),
                &encoded_page(lazy),
            )
            .await
            .unwrap(),
            "a raster's lazily encoded PNG copy must also exceed the exact decode boundary"
        );
    }

    #[tokio::test]
    async fn waiting_for_the_source_slot_honors_cancellation() {
        let _held = STRIP_OCR.acquire().await.unwrap();
        let doc = PdfDocument::from_bytes(TALL_FIXTURE.to_vec()).expect("real source image fixture");
        let token = CancellationToken::new();
        crate::plugins::ensure_ocr_backends_initialized(crate::plugins::set::default_plugin_set());
        let backend = crate::plugins::registry::get_ocr_backend_registry()
            .read()
            .get("tesseract")
            .unwrap();
        let attempt = Attempt {
            plugins: crate::plugins::set::default_plugin_set(),
            document: &doc,
            page: 0,
            raster: Some((1100, 7765, 128_000)),
            read_width: Some(1100),
            byte_limit: 100 * 1024 * 1024,
            max_strips: MAX_STRIPS,
            cancel: Some(&token),
            read_error: Default::default(),
        };
        let config = OcrConfig::default();
        let cancel = async {
            tokio::task::yield_now().await;
            token.cancel();
        };
        let mut source_refusal = None;
        let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            tokio::join!(recover(&attempt, &backend, &config, &mut source_refusal), cancel)
        })
        .await
        .expect("waiting caller observes cancellation");
        assert!(matches!(result, Err(crate::XbergError::Cancelled)));
    }
}

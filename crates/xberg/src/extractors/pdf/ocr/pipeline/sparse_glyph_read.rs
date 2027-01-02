use super::super::document::{LineBox, page_read_dimensions};
use super::super::native_word_coverage::{is_iterator_word, native_box, ocr_word_in_page_points, upright_media_box};
use crate::core::config::{ExtractionConfig, ImageExtractionConfig, OcrConfig};
use crate::extractors::pdf::unmapped_glyphs::{LOST_GLYPH_MARKER, is_lost_glyph};
use crate::plugins::OcrBackend;
use crate::types::ExtractedDocument;
use std::sync::Arc;
use xberg_native_pdf::PdfDocument;

// At 120 DPI, 10 pt text has a roughly 17 pixel em before OCR. ~keep
const READ_DPI: i32 = 120;
const MIN_WORDS: usize = 100;
const MAX_GLYPH_LOSS: usize = 16;
const MIN_WORDS_PER_LOST_GLYPH: usize = 20;
const MIN_FONT_SIZE_PT: f32 = 10.0;
const MAX_FONT_SIZE_RATIO: f32 = 1.5;
const MAX_READ_ELEMENTS: usize = 4096;
// Four source pixels at 120 DPI leave room for the marked glyph itself. ~keep
const MIN_MARKED_WIDTH_PT: f32 = 2.4;

#[derive(Clone)]
pub(crate) struct MarkedWords {
    media: xberg_native_pdf::geometry::Rect,
    words: Vec<(String, LineBox)>,
}

pub(super) fn eligible_pages(
    config: &ExtractionConfig,
    pdf: &PdfDocument,
    layers: Option<&ahash::AHashMap<u32, String>>,
    backend: Option<&Arc<dyn OcrBackend>>,
) -> ahash::AHashMap<usize, MarkedWords> {
    let (Some(layers), Some(backend), Some(ocr)) = (layers, backend, config.ocr.as_ref()) else {
        return Default::default();
    };
    if crate::image::dpi::images_block_is_set(config.images.as_ref())
        || margin_filtering_active(config)
        || config.include_document_structure
        || config.result_format == crate::types::ResultFormat::ElementBased
        || ocr.preprocessing.is_some()
        || ocr.tesseract_languages().as_slice() != ["eng"]
        || !config.plugins().ocr().read().is_builtin_tesseract(backend)
    {
        return Default::default();
    }
    // The retries of these reads render the page again. A page that OCR alone adds has work for one read. ~keep
    let added = |page: u32| {
        let work = config.runtime.added_page_work.as_ref();
        work.is_some_and(|work| page.checked_sub(1).is_some_and(|index| work.limits(index as usize)))
    };
    layers
        .iter()
        .filter(|&(page, layer)| {
            super::super::document::native_preservation_is_automatic(config, *page)
                && sparse_loss(layer)
                && !added(*page)
        })
        .filter_map(|(&page, layer)| {
            let index = page.checked_sub(1)? as usize;
            marked_words(pdf, index, layer).map(|words| (index, words))
        })
        .collect()
}

#[cfg(paddle_ocr)]
pub(super) fn implicit_pipeline_pages(
    config: &ExtractionConfig,
    ocr: &OcrConfig,
    pipeline: Option<&crate::core::config::OcrPipelineConfig>,
    pdf: &PdfDocument,
    layers: Option<&ahash::AHashMap<u32, String>>,
    allowed: bool,
) -> ahash::AHashMap<usize, MarkedWords> {
    if !allowed || !allows_implicit_trial(config, ocr, pipeline) {
        return Default::default();
    }
    #[cfg(all(test, feature = "ocr-tesseract-bundled-eng"))]
    if config
        .security_limits
        .as_ref()
        .is_some_and(|limits| limits.max_archive_size == IMPLICIT_NORMAL_CASE)
    {
        return Default::default();
    }
    crate::plugins::ensure_ocr_backends_initialized(config.plugins());
    let backend = config.plugins().ocr().read().get(&ocr.backend).ok();
    eligible_pages(config, pdf, layers, backend.as_ref())
}

/// `auto_rotate: false` is a caller override that keeps the single normal read. `true` does not:
/// `accepted_pipeline_read` refuses a trial that turned the page.
#[cfg(paddle_ocr)]
fn allows_implicit_trial(
    config: &ExtractionConfig,
    ocr: &OcrConfig,
    pipeline: Option<&crate::core::config::OcrPipelineConfig>,
) -> bool {
    !config.ocr_mode.forces_all()
        && config.requested_ocr_pages().is_none()
        && ocr.auto_rotate != Some(false)
        && !config.requests_scanned_pages()
        && super::uses_default_ocr_pipeline(ocr)
        // ~keep Names, not capabilities: the trial belongs to the synthesized Tesseract-to-Paddle pair.
        && pipeline.is_some_and(|pipeline| {
            matches!(pipeline.stages.as_slice(), [first, second]
                if crate::plugins::registry::backend_is(&first.backend, crate::plugins::registry::TESSERACT)
                    && crate::plugins::registry::backend_is(&second.backend, crate::plugins::registry::PADDLE_OCR))
        })
}

// Khmer number recovery claims each page once per run, so a trial declined after its claim
// would leave the normal-density read without that recovery. ~keep
#[cfg(paddle_ocr)]
pub(super) fn without_number_recovery_pages(
    mut pages: ahash::AHashMap<usize, MarkedWords>,
    number_layers: Option<&ahash::AHashMap<u32, String>>,
) -> ahash::AHashMap<usize, MarkedWords> {
    pages.retain(|&index, _| {
        !u32::try_from(index + 1)
            .ok()
            .and_then(|page| number_layers?.get(&page))
            .is_some_and(|layer| super::super::number_recovery::has_bounded_numbers(layer))
    });
    pages
}

#[cfg(paddle_ocr)]
struct PipelineTrial {
    pdf: Arc<PdfDocument>,
    index: usize,
    config: ExtractionConfig,
    pipeline: crate::core::config::OcrPipelineConfig,
    page: TrialPage,
    words: MarkedWords,
    page_hold: super::super::page_permits::PageHold,
}

#[cfg(paddle_ocr)]
#[path = "sparse_glyph_read_trial_tasks.rs"]
mod trial_tasks;
#[cfg(paddle_ocr)]
pub(super) use trial_tasks::{
    PanickedTrials, RetryRenderOutcome, RetryRenderRequest, TrialContext, spawn_retry_render, spawn_trials,
};

#[cfg(paddle_ocr)]
pub(super) struct TrialPage {
    pub(super) rotation: u32,
    pub(super) hints: super::PageOcrHints,
    pub(super) orientation_retry: Option<Arc<super::super::orientation_retry::OrientationRetry>>,
}

#[cfg(paddle_ocr)]
type Dpi = crate::pdf::render::OcrRasterDpi;

#[cfg(paddle_ocr)]
type Warnings = Vec<crate::types::ProcessingWarning>;

#[cfg(paddle_ocr)]
pub(super) struct AcceptedTrial {
    pub output: Box<super::OcrPipelineOutput>,
    pub dimensions: (u32, u32),
    pub dpi: Dpi,
}

#[cfg(paddle_ocr)]
pub(super) fn declined() -> super::FailedOcrRun {
    crate::XbergError::Ocr {
        message: "Sparse glyph OCR trial did not recover reliable text".to_owned(),
        source: None,
    }
    .into()
}

#[cfg(paddle_ocr)]
impl PipelineTrial {
    async fn render(&self) -> crate::Result<(image::DynamicImage, Dpi, Warnings)> {
        self.check_stop()?;
        let pdf = Arc::clone(&self.pdf);
        let limits = self.config.security_limits.clone().unwrap_or_default();
        let idx = self.index;
        let rotation = self.page.rotation;
        let hold = self.page_hold.clone();
        let (((_, image), dpi), warnings, _hold) = crate::extractors::pdf::spawn_pdf_blocking_until_stopped(
            self.config.runtime.cancel_token.as_ref(),
            move || {
                let mut warnings = Vec::new();
                super::super::rendering::render_one_selected_page(
                    &pdf,
                    rotation,
                    idx,
                    &limits,
                    Some(&images_config()),
                    None,
                    &mut warnings,
                )
                .map(|rendered| (rendered, warnings, hold))
            },
        )
        .await?;
        self.check_stop()?;
        Ok((image, dpi, warnings))
    }

    fn check_stop(&self) -> crate::Result<()> {
        super::super::super::ensure_pdf_not_cancelled(&self.config)?;
        if self
            .config
            .runtime
            .cancel_token
            .as_ref()
            .is_some_and(|token| token.time_limit_reached())
        {
            return Err(declined().into());
        }
        Ok(())
    }

    fn read_inputs(&self, width: u32, dpi: Dpi) -> (super::PageOcrHints, super::DetachedOcrPage<'_>) {
        let mut hints = self.page.hints.clone();
        hints.sparse_glyph_trial = Some(self.words.clone());
        hints.source_dpi = super::rendered_page_source_dpi(&self.pdf, self.index, width);
        if let Some(source) = &mut hints.number_source {
            source.raster = Some(dpi);
        }
        let detached = super::DetachedOcrPage {
            document: &self.pdf,
            stored_scan: None,
            orientation_retry: self.page.orientation_retry.as_ref(),
        };
        (hints, detached)
    }

    async fn read(&self, image: &image::DynamicImage, dpi: Dpi) -> super::OcrRunResult<super::OcrPipelineOutput> {
        let (hints, detached) = self.read_inputs(image.width(), dpi);
        let (_, height_pt) = super::page_dimensions_pt(&self.pdf, self.index);
        let points_per_pixel = (image.height() > 0).then(|| height_pt / image.height() as f32);
        Box::pin(super::run_ocr_pipeline_for_page(
            None,
            Some(std::slice::from_ref(image)),
            #[cfg(feature = "layout-detection")]
            None,
            &self.config,
            &self.pipeline,
            None,
            self.page.rotation,
            true,
            points_per_pixel,
            Some(hints),
            self.index,
            Some(detached),
        ))
        .await
    }

    async fn run(self) -> crate::Result<Option<AcceptedTrial>> {
        #[cfg(all(test, feature = "ocr-tesseract-bundled-eng"))]
        parallel_tests::hold_until_another_page_starts(&self.config, self.index).await;
        if let Ok((image, dpi, warnings)) = self.render().await
            // Failed and warning-bearing trials are retried by the ordinary renderer, so the
            // result only reports warnings from the selected normal render in batch order.
            && warnings.is_empty()
            && super::rendered_page_source_dpi(&self.pdf, self.index, image.width())
                .is_some_and(|source| (source - f64::from(READ_DPI)).abs() < 1.0)
        {
            let dimensions = (image.width(), image.height());
            match self.read(&image, dpi).await {
                Ok(result)
                    if result
                        .9
                        .get(&((self.index + 1) as u32))
                        .is_some_and(|metadata| matches_trial_raster(metadata, dimensions)) =>
                {
                    super::super::super::ensure_pdf_not_cancelled(&self.config)?;
                    return Ok(Some(AcceptedTrial {
                        output: Box::new(result),
                        dimensions,
                        dpi,
                    }));
                }
                Err(error) if matches!(error.error, crate::XbergError::Cancelled) => {
                    return Err(crate::XbergError::Cancelled);
                }
                Ok(_) | Err(_) => tracing::debug!(page = self.index + 1, "Retrying sparse glyph OCR at normal density"),
            }
        }
        super::super::super::ensure_pdf_not_cancelled(&self.config)?;
        Ok(None)
    }
}

fn margin_filtering_active(config: &ExtractionConfig) -> bool {
    let margins = crate::pdf::native::text::PageMarginFractions::from_extraction_config(Some(config));
    margins.top != 0.0 || margins.bottom != 0.0
}

fn sparse_loss(layer: &str) -> bool {
    let lost = layer.matches(LOST_GLYPH_MARKER).take(MAX_GLYPH_LOSS + 1).count();
    lost > 0
        && lost <= MAX_GLYPH_LOSS
        && !layer
            .chars()
            .any(|character| character != LOST_GLYPH_MARKER && is_lost_glyph(character))
        && layer.split_whitespace().count() >= MIN_WORDS.max(lost * MIN_WORDS_PER_LOST_GLYPH)
}

fn marked_words(pdf: &PdfDocument, index: usize, layer: &str) -> Option<MarkedWords> {
    let media = upright_media_box(pdf, index)?;
    let page = pdf.get_page(index).ok()?;
    let resources = pdf.get_page_resources(index).ok()?;
    if page.as_dict()?.contains_key("Annots")
        || ["XObject", "Pattern", "Shading"]
            .iter()
            .any(|key| resources.as_dict().is_none_or(|dict| dict.contains_key(*key)))
    {
        return None;
    }
    let lines = pdf.extract_text_lines(index).ok()?;
    let words = lines.iter().flat_map(|line| &line.words);
    let sizes = words.clone().flat_map(|word| &word.chars).map(|glyph| glyph.font_size);
    let min = sizes.clone().fold(f32::INFINITY, f32::min);
    let max = sizes.fold(f32::NEG_INFINITY, f32::max);
    if max > min * MAX_FONT_SIZE_RATIO {
        return None;
    }
    if !words
        .clone()
        .all(|word| !word.chars.is_empty() && word.chars.iter().all(readable_glyph_geometry))
    {
        return None;
    }
    let words: Vec<_> = words
        .filter(|word| word.text.contains(LOST_GLYPH_MARKER))
        .map(|word| (word.text.clone(), native_box(word.bbox)))
        .collect();
    let observed: usize = words
        .iter()
        .map(|(word, _)| word.matches(LOST_GLYPH_MARKER).count())
        .sum();
    (observed > 0 && observed == layer.matches(LOST_GLYPH_MARKER).count()).then_some(MarkedWords { media, words })
}

fn readable_glyph_geometry(glyph: &xberg_native_pdf::layout::TextChar) -> bool {
    glyph.font_size >= MIN_FONT_SIZE_PT
        && glyph.rotation_degrees.abs() < 1.0
        && (glyph.char != LOST_GLYPH_MARKER || glyph.bbox.width >= MIN_MARKED_WIDTH_PT)
        && !["thin", "hairline", "light", "condensed", "narrow"]
            .iter()
            .any(|weight| glyph.font_name.to_ascii_lowercase().contains(weight))
}

impl MarkedWords {
    pub(super) fn accounted_for(&self, read: &ExtractedDocument) -> bool {
        let (Some(raster), Some(elements)) = (
            page_read_dimensions(read),
            Some(read.ocr_elements.as_slice()).filter(|items| !items.is_empty()),
        ) else {
            return false;
        };
        if elements.len() > MAX_READ_ELEMENTS {
            return false;
        }
        self.words.iter().all(|(native, bounds)| {
            let mut matches = elements.iter().filter(|word| {
                word.level == crate::types::OcrElementLevel::Word
                    && is_iterator_word(word)
                    && ocr_word_in_page_points(word, raster, self.media).is_some_and(|placed| bounds.owns(&placed))
                    && matches_marked_word(native, &word.text)
            });
            matches.next().is_some() && matches.next().is_none()
        })
    }
}

pub(super) fn rejected_by_page_quality(
    read: &ExtractedDocument,
    thresholds: &crate::core::config::OcrQualityThresholds,
    semantics: crate::plugins::ConfidenceSemantics,
) -> bool {
    if read.content.trim().is_empty() {
        return true;
    }
    if !thresholds.discard_suspected_ocr_noise {
        return false;
    }
    use super::super::scoring::{is_dictionary_invalid_noise, mean_text_conf_of, ocr_recognition_noise_decision};
    let metadata = &read.metadata.additional;
    let dictionary_ratio = metadata
        .get(crate::ocr_metadata_keys::OCR_TESSERACT_DICT_INVALID_WORD_RATIO_METADATA_KEY)
        .and_then(serde_json::Value::as_f64);
    ocr_recognition_noise_decision(&read.content, thresholds, semantics, mean_text_conf_of(metadata)).suspected()
        || is_dictionary_invalid_noise(dictionary_ratio, thresholds)
}

#[cfg(paddle_ocr)]
pub(super) fn accepted_pipeline_read(
    words: &MarkedWords,
    read: &ExtractedDocument,
    dimensions: (u32, u32),
    thresholds: &crate::core::config::OcrQualityThresholds,
    semantics: crate::plugins::ConfidenceSemantics,
) -> bool {
    use crate::ocr_receipt::OcrBackendRotation::{
        Clockwise90, Clockwise270, HalfTurn, Undone, Unmapped, Unrecorded, Unturned,
    };

    // This trial certifies an unturned read of the original raster, even if a later phase could
    // restore its geometry. Only old receipts use the public rotation keys. ~keep
    let unturned = match read.ocr_read_receipt.map(|receipt| receipt.backend_rotation) {
        Some(Unturned) => true,
        Some(Clockwise90 | HalfTurn | Clockwise270 | Undone | Unmapped) => false,
        Some(Unrecorded) | None => {
            super::super::document::resolved_ocr_correction_degrees(&read.metadata).unwrap_or(0) == 0
        }
    };
    unturned
        && read
            .metadata
            .image_preprocessing
            .as_ref()
            .is_some_and(|metadata| matches_trial_raster(metadata, dimensions))
        && words.accounted_for(read)
        && !rejected_by_page_quality(read, thresholds, semantics)
}

#[cfg(paddle_ocr)]
fn matches_trial_raster(metadata: &crate::types::ImagePreprocessingMetadata, dimensions: (u32, u32)) -> bool {
    metadata.target_dpi == READ_DPI
        && (metadata.original_dimensions.width, metadata.original_dimensions.height)
            == (dimensions.0 as usize, dimensions.1 as usize)
        && metadata.new_dimensions.is_none()
}

fn matches_marked_word(native: &str, recognized: &str) -> bool {
    let trim = |character: char| !character.is_alphanumeric() && character != LOST_GLYPH_MARKER;
    let native = native.trim_matches(trim).to_lowercase();
    let recognized = recognized.trim_matches(trim).to_lowercase();
    native.chars().count() == recognized.chars().count()
        && native
            .chars()
            .zip(recognized.chars())
            .all(|(expected, actual)| expected == actual || (expected == LOST_GLYPH_MARKER && actual.is_alphanumeric()))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn retry(
    plugins: &crate::plugins::set::PluginSet,
    pdf: Arc<PdfDocument>,
    index: usize,
    backend: &Arc<dyn OcrBackend>,
    (original, mut effective): (&OcrConfig, OcrConfig),
    limits: crate::security::SecurityLimits,
    cancel: Option<&crate::cancellation::CancellationToken>,
    page_hold: super::super::page_permits::PageHold,
) -> crate::Result<(ExtractedDocument, u32, u32, crate::pdf::render::OcrRasterDpi)> {
    if cancel.is_some_and(|token| token.stop_requested()) {
        return Err(crate::XbergError::Cancelled);
    }
    let render_doc = Arc::clone(&pdf);
    let (((_, bytes, width, height), raster_dpi), warnings, _hold) =
        crate::extractors::pdf::spawn_pdf_blocking_until_stopped(cancel, move || {
            let mut warnings = Vec::new();
            super::super::rendering::render_one_full_pdf_ocr_page_with_dpi(
                &render_doc,
                &[],
                index,
                &limits,
                None,
                None,
                &mut warnings,
            )
            .map(|rendered| (rendered, warnings, page_hold))
        })
        .await
        .map_err(|error| {
            let stopped_without_deadline =
                cancel.is_some_and(|token| token.stop_requested() && !token.deadline_elapsed());
            match error {
                crate::XbergError::Timeout { .. } if stopped_without_deadline => crate::XbergError::Cancelled,
                error => error,
            }
        })?;
    if cancel.is_some_and(|token| token.stop_requested()) {
        return Err(crate::XbergError::Cancelled);
    }
    let dpi = super::rendered_page_source_dpi(&pdf, index, width);
    if let Some(dpi) = dpi {
        effective.call_context.source_dpi = Some(dpi);
        effective.publish_call_hint(plugins, crate::core::config::ocr::SOURCE_DPI_BACKEND_OPTION, dpi.into());
    }
    // An encoded page is charged by its bytes. A raster page is not charged beside the backend's
    // working copy (see `retained_ocr_source_bytes`). ~keep
    let held = match &bytes {
        super::super::rendering::PageSource::Png(png) => png.len(),
        super::super::rendering::PageSource::Raster(_) => 0,
    };
    let (original, effective) =
        crate::extractors::image::reserve_retained_ocr_raster(plugins, backend, (original.clone(), effective), held)?;
    let result = crate::extractors::image::process_whole_page_ocr_with_sparse_retry(
        plugins,
        backend,
        bytes.ocr_page(),
        &original,
        &effective,
        crate::extractors::image::SparseRetryPolicy {
            whole_page_raster: false,
            allow_standard_retry: false,
        },
        cancel,
    )
    .await;
    #[cfg(all(test, feature = "ocr-tesseract-bundled-eng"))]
    let result = test_attempt(result, &original, width, height, None);
    let mut result = result?;
    crate::core::diagnostics::dedup_extend_warnings(&mut result.processing_warnings, warnings);
    Ok((result, width, height, raster_dpi))
}

pub(super) fn images_config() -> ImageExtractionConfig {
    ImageExtractionConfig {
        target_dpi: Some(READ_DPI),
        auto_adjust_dpi: Some(false),
        ..Default::default()
    }
}

pub(super) fn ocr_config(mut config: OcrConfig, eligible: bool) -> OcrConfig {
    if eligible {
        config.tesseract_config.get_or_insert_with(Default::default);
        config.preprocessing = Some(crate::types::ImagePreprocessingConfig {
            target_dpi: READ_DPI,
            deskew: false,
            binarization_method: "none".into(),
            ..Default::default()
        });
    }
    config
}

#[cfg(test)]
mod tests {
    use super::{LineBox, MarkedWords, matches_marked_word};
    use crate::ocr_metadata_keys::{OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY, OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY};
    use crate::ocr_receipt::{OcrReadReceipt, set_processed_size};
    use crate::types::{ExtractedDocument, OcrBoundingGeometry, OcrElement, OcrElementLevel};
    use xberg_native_pdf::geometry::Rect;

    fn positioned_marked_word() -> (MarkedWords, ExtractedDocument) {
        let words = MarkedWords {
            media: Rect::new(0.0, 0.0, 100.0, 100.0),
            words: vec![(
                "�uiet".to_owned(),
                LineBox {
                    left: 20.0,
                    top: 40.0,
                    right: 40.0,
                    bottom: 60.0,
                },
            )],
        };
        let read = ExtractedDocument {
            ocr_elements: vec![OcrElement {
                text: "quiet".to_owned(),
                level: OcrElementLevel::Word,
                geometry: OcrBoundingGeometry::Rectangle {
                    left: 40,
                    top: 80,
                    width: 40,
                    height: 40,
                },
                backend_metadata: [("backend".into(), "tesseract-iterator".into())].into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        (words, read)
    }

    #[test]
    fn marked_word_uses_the_selected_native_raster_over_stale_dimensions() {
        let (words, mut read) = positioned_marked_word();
        set_processed_size(&mut read.metadata.additional, 400, 400);
        assert!(!words.accounted_for(&read), "the old raster does not own this word");

        read.ocr_read_receipt = Some(OcrReadReceipt {
            processed_size: Some((200, 200)),
            ..Default::default()
        });
        assert!(words.accounted_for(&read), "the selected raster owns this word");
        read.ocr_elements.push(read.ocr_elements[0].clone());
        assert!(
            !words.accounted_for(&read),
            "the selected raster does not resolve a duplicate word"
        );
    }

    #[test]
    fn marked_word_legacy_dimensions_never_replace_a_missing_native_raster() {
        let (words, mut read) = positioned_marked_word();
        for key in [
            OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY,
            OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY,
        ] {
            read.metadata.additional.insert(key.into(), 200.0.into());
        }
        assert!(words.accounted_for(&read), "legacy integer-valued floats are valid");
        read.metadata
            .additional
            .insert(OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY.into(), 200.5.into());
        assert!(!words.accounted_for(&read), "fractional legacy dimensions are invalid");
        read.metadata
            .additional
            .insert(OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY.into(), 200.0.into());

        for processed_size in [None, Some((0, 200))] {
            read.ocr_read_receipt = Some(OcrReadReceipt {
                processed_size,
                ..Default::default()
            });
            assert!(!words.accounted_for(&read), "an invalid native frame is authoritative");
        }
    }

    #[cfg(paddle_ocr)]
    #[test]
    fn implicit_sparse_trial_uses_selected_rotation_over_legacy_metadata() {
        use super::{READ_DPI, accepted_pipeline_read};
        use crate::core::config::OcrQualityThresholds;
        use crate::ocr_metadata_keys::{
            OCR_AUTO_ROTATED_METADATA_KEY, OCR_BACKEND_ROTATION_UNDONE_METADATA_KEY,
            OCR_ORIENTATION_DEGREES_METADATA_KEY,
        };
        use crate::ocr_receipt::OcrBackendRotation::{
            Clockwise90, Clockwise270, HalfTurn, Undone, Unmapped, Unrecorded, Unturned,
        };
        use crate::plugins::ConfidenceSemantics;
        use crate::types::ImagePreprocessingMetadata;

        let (words, mut read) = positioned_marked_word();
        let size = (200, 200);
        let thresholds = OcrQualityThresholds {
            discard_suspected_ocr_noise: false,
            ..Default::default()
        };
        let accepts = |read: &ExtractedDocument| {
            accepted_pipeline_read(&words, read, size, &thresholds, ConfidenceSemantics::None)
        };
        read.content = "quiet".into();
        set_processed_size(&mut read.metadata.additional, size.0, size.1);
        read.metadata.image_preprocessing = Some(ImagePreprocessingMetadata {
            original_dimensions: (200, 200).into(),
            original_dpi: (120., 120.).into(),
            target_dpi: READ_DPI,
            scale_factor: 1.0,
            auto_adjusted: false,
            final_dpi: READ_DPI,
            new_dimensions: None,
            resample_method: "test".into(),
            dimension_clamped: false,
            calculated_dpi: None,
            skipped_resize: true,
            resize_error: None,
        });
        for (rotation, orientation, public_undone, expected) in [
            (Some(Unturned), 90, false, true),
            (Some(Clockwise90), 0, true, false),
            (Some(HalfTurn), 0, false, false),
            (Some(Clockwise270), 0, false, false),
            (Some(Unmapped), 0, false, false),
            (Some(Undone), 90, true, false),
            (Some(Unrecorded), 90, false, false),
            (Some(Unrecorded), 90, true, true),
            (None, 90, false, false),
            (None, 90, true, true),
        ] {
            read.ocr_read_receipt = rotation.map(|backend_rotation| OcrReadReceipt {
                processed_size: Some(size),
                backend_rotation,
                ..Default::default()
            });
            let metadata = &mut read.metadata.additional;
            metadata.insert(OCR_AUTO_ROTATED_METADATA_KEY.into(), true.into());
            metadata.insert(OCR_ORIENTATION_DEGREES_METADATA_KEY.into(), orientation.into());
            metadata.insert(OCR_BACKEND_ROTATION_UNDONE_METADATA_KEY.into(), public_undone.into());
            assert!(words.accounted_for(&read));
            assert_eq!(accepts(&read), expected, "{rotation:?} {orientation} {public_undone}");
        }
        read.ocr_read_receipt = Some(OcrReadReceipt {
            processed_size: Some(size),
            ..Default::default()
        });
        read.metadata.image_preprocessing.as_mut().unwrap().new_dimensions = Some((200, 200).into());
        assert!(!accepts(&read), "a resized trial cannot claim the original raster");
        let preprocessing = read.metadata.image_preprocessing.as_mut().unwrap();
        preprocessing.new_dimensions = None;
        preprocessing.original_dimensions = (199, 200).into();
        assert!(!accepts(&read), "the input raster must be the trial raster");
        read.metadata.image_preprocessing.as_mut().unwrap().original_dimensions = (200, 200).into();
        read.ocr_read_receipt.as_mut().unwrap().processed_size = None;
        assert!(!accepts(&read), "legacy metadata cannot replace a missing typed frame");
    }

    #[cfg(paddle_ocr)]
    #[test]
    fn only_an_explicit_refusal_to_rotate_overrides_the_implicit_trial() {
        let config = crate::core::config::ExtractionConfig::default();
        let pipeline = crate::core::config::OcrConfig::default().effective_pipeline();
        for (auto_rotate, allowed) in [(None, true), (Some(true), true), (Some(false), false)] {
            let ocr = crate::core::config::OcrConfig {
                auto_rotate,
                ..Default::default()
            };
            assert_eq!(
                super::allows_implicit_trial(&config, &ocr, pipeline.as_ref()),
                allowed,
                "{auto_rotate:?}"
            );
        }
    }

    #[test]
    fn a_marked_word_requires_a_letter_or_digit_at_each_missing_position() {
        assert!(matches_marked_word("�uiet", "quiet"));
        assert!(matches_marked_word("�ue�e!", "queue!"));
        assert!(!matches_marked_word("�uiet", "uiet"));
        assert!(!matches_marked_word("�ue�e", "queueing"));
        assert!(!matches_marked_word("�uiet", "?uiet"));
        assert!(!matches_marked_word("�uiet", "quite"));
    }
}

#[cfg(all(test, feature = "ocr-tesseract-bundled-eng"))]
type Attempt = (bool, u32, u32, Option<i32>);

#[cfg(all(test, feature = "ocr-tesseract-bundled-eng"))]
const QUALITY_CASE: usize = 0x3150_5101;
#[cfg(all(test, feature = "ocr-tesseract-bundled-eng"))]
const MISSING_WORD_CASE: usize = 0x3150_5102;
#[cfg(all(test, feature = "ocr-tesseract-bundled-eng"))]
const MARGIN_CASE: usize = 0x3150_5103;
#[cfg(all(test, feature = "ocr-tesseract-bundled-eng"))]
const NORMAL_CONTROL_CASE: usize = 0x3150_5104;
#[cfg(all(test, feature = "ocr-tesseract-bundled-eng"))]
const IMPLICIT_MISSING_WORD_CASE: usize = 0x3238_5101;
#[cfg(all(test, feature = "ocr-tesseract-bundled-eng", paddle_ocr))]
const IMPLICIT_NORMAL_CASE: usize = 0x3238_5102;
#[cfg(all(test, feature = "ocr-tesseract-bundled-eng"))]
const IMPLICIT_ROTATED_CASE: usize = 0x3238_5103;
#[cfg(all(test, feature = "ocr-tesseract-bundled-eng"))]
const IMPLICIT_PANIC_CASE: usize = 0x3238_5104;
#[cfg(all(test, feature = "ocr-tesseract-bundled-eng"))]
const IMPLICIT_OVERRIDE_CASE: usize = 0x3238_5105;
#[cfg(all(test, feature = "ocr-tesseract-bundled-eng"))]
const IMPLICIT_PARALLEL_CASE: usize = 0x3238_5106;

#[cfg(all(test, feature = "ocr-tesseract-bundled-eng"))]
pub(super) fn test_uses_single_backend(config: &OcrConfig) -> bool {
    test_case(config).is_some_and(|case| !implicit_pipeline_case(case))
        || config
            .security_limits
            .as_ref()
            .is_some_and(|limits| limits.max_archive_size == NORMAL_CONTROL_CASE)
}

#[cfg(all(test, feature = "ocr-tesseract-bundled-eng"))]
static ATTEMPTS: std::sync::Mutex<std::collections::BTreeMap<usize, Vec<Attempt>>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

#[cfg(all(test, feature = "ocr-tesseract-bundled-eng"))]
fn test_case(config: &OcrConfig) -> Option<usize> {
    config
        .security_limits
        .as_ref()
        .map(|limits| limits.max_archive_size)
        .filter(|case| matches!(*case, QUALITY_CASE | MISSING_WORD_CASE | MARGIN_CASE) || implicit_pipeline_case(*case))
}

#[cfg(all(test, feature = "ocr-tesseract-bundled-eng"))]
fn implicit_pipeline_case(case: usize) -> bool {
    cfg!(paddle_ocr)
        && matches!(
            case,
            IMPLICIT_MISSING_WORD_CASE
                | IMPLICIT_ROTATED_CASE
                | IMPLICIT_PANIC_CASE
                | IMPLICIT_OVERRIDE_CASE
                | IMPLICIT_PARALLEL_CASE
        )
}

#[cfg(all(test, feature = "ocr-tesseract-bundled-eng", paddle_ocr))]
pub(super) fn test_implicit_attempt(
    result: ExtractedDocument,
    config: &OcrConfig,
    width: u32,
    height: u32,
    words: Option<&MarkedWords>,
) -> ExtractedDocument {
    if let Some(case) = test_case(config).filter(|case| implicit_pipeline_case(*case)) {
        let mut result = test_attempt(Ok(result), config, width, height, words).unwrap();
        if let Some(words) = words {
            control_pipeline_attempt(case, words, &mut result, (width, height), config);
        }
        return result;
    }
    result
}

#[cfg(all(test, feature = "ocr-tesseract-bundled-eng", paddle_ocr))]
static ROTATION_PROOF: std::sync::Mutex<Option<(bool, bool, bool)>> = std::sync::Mutex::new(None);

#[cfg(all(test, feature = "ocr-tesseract-bundled-eng", paddle_ocr))]
fn control_pipeline_attempt(
    case: usize,
    words: &MarkedWords,
    result: &mut ExtractedDocument,
    dimensions: (u32, u32),
    config: &OcrConfig,
) {
    if case == IMPLICIT_PANIC_CASE {
        panic!("intentional panic after the recorded sparse trial");
    }
    if case != IMPLICIT_ROTATED_CASE {
        return;
    }
    let thresholds = config.effective_thresholds();
    let semantics = crate::plugins::ConfidenceSemantics::None;
    let accepted_before_rotation = accepted_pipeline_read(words, result, dimensions, &thresholds, semantics);
    let receipt = result
        .ocr_read_receipt
        .as_mut()
        .expect("the built-in trial has a typed receipt");
    receipt.backend_rotation = crate::ocr_receipt::OcrBackendRotation::HalfTurn;
    let accepted_after_rotation = accepted_pipeline_read(words, result, dimensions, &thresholds, semantics);
    *ROTATION_PROOF.lock().unwrap() = Some((
        accepted_before_rotation,
        words.accounted_for(result),
        accepted_after_rotation,
    ));
}

#[cfg(all(test, feature = "ocr-tesseract-bundled-eng"))]
pub(super) fn test_attempt(
    mut result: crate::Result<ExtractedDocument>,
    config: &OcrConfig,
    width: u32,
    height: u32,
    marked_words: Option<&MarkedWords>,
) -> crate::Result<ExtractedDocument> {
    if let Some(case) = test_case(config) {
        let read = result.as_mut().expect("sparse glyph test OCR read failed");
        let retry = marked_words.is_none() && case != MARGIN_CASE;
        if let Some(words) = marked_words {
            assert!(
                words.accounted_for(read),
                "unmodified read must account for the marked words"
            );
            if matches!(
                case,
                MISSING_WORD_CASE | IMPLICIT_MISSING_WORD_CASE | IMPLICIT_PARALLEL_CASE
            ) {
                remove_marked_word(read, words);
                assert!(!words.accounted_for(read));
            }
        }
        let target = read
            .metadata
            .image_preprocessing
            .as_ref()
            .map(|metadata| metadata.target_dpi);
        ATTEMPTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(case)
            .or_default()
            .push((retry, width, height, target));
        // Exercise each trigger independently of Tesseract model confidence drift. ~keep
        if !implicit_pipeline_case(case) {
            let confidence = if case == QUALITY_CASE && !retry { 0 } else { 100 };
            read.metadata
                .additional
                .insert("mean_text_conf".into(), serde_json::json!(confidence));
        }
    }
    result
}

#[cfg(all(test, feature = "ocr-tesseract-bundled-eng"))]
fn remove_marked_word(read: &mut ExtractedDocument, words: &MarkedWords) {
    let raster = page_read_dimensions(read).unwrap();
    let (native, bounds) = &words.words[0];
    let elements = &mut read.ocr_elements;
    let index = elements
        .iter()
        .position(|word| {
            word.level == crate::types::OcrElementLevel::Word
                && is_iterator_word(word)
                && ocr_word_in_page_points(word, raster, words.media).is_some_and(|placed| bounds.owns(&placed))
                && matches_marked_word(native, &word.text)
        })
        .expect("iterator word at the first marked position");
    elements.remove(index);
}

// The extraction tests here and in the review tests read the global "tesseract" and "paddleocr"
// backends, which `#[serial]` tests clear and replace with recording stand-ins, so they are
// `#[serial]` too. ~keep
#[cfg(all(test, feature = "ocr-tesseract-bundled-eng"))]
const SPARSE_GLYPH_TEST_STACK_BYTES: usize = 32 * 1024 * 1024;

#[cfg(all(test, feature = "ocr-tesseract-bundled-eng"))]
#[test]
#[serial_test::serial]
fn page_quality_rejection_retries_sparse_glyphs_with_normal_raster_and_preprocessing() {
    super::super::run_on_ocr_test_stack(SPARSE_GLYPH_TEST_STACK_BYTES, || {
        assert_sparse_glyph_attempts(QUALITY_CASE)
    });
}

#[cfg(all(test, feature = "ocr-tesseract-bundled-eng"))]
#[test]
#[serial_test::serial]
fn missing_marked_word_retries_sparse_glyphs_with_normal_raster_and_preprocessing() {
    super::super::run_on_ocr_test_stack(SPARSE_GLYPH_TEST_STACK_BYTES, || {
        assert_sparse_glyph_attempts(MISSING_WORD_CASE)
    });
}

#[cfg(all(test, feature = "ocr-tesseract-bundled-eng"))]
#[test]
#[serial_test::serial]
fn active_pdf_margin_uses_one_normal_density_read() {
    super::super::run_on_ocr_test_stack(SPARSE_GLYPH_TEST_STACK_BYTES, || {
        assert_sparse_glyph_attempts(MARGIN_CASE)
    });
}

#[cfg(all(test, feature = "ocr-tesseract-bundled-eng", paddle_ocr))]
#[test]
#[serial_test::serial]
fn implicit_pipeline_retries_missing_marked_words_at_normal_density() {
    super::super::run_on_ocr_test_stack(SPARSE_GLYPH_TEST_STACK_BYTES, || {
        assert_sparse_glyph_attempts(IMPLICIT_MISSING_WORD_CASE)
    });
}

#[cfg(all(test, feature = "ocr-tesseract-bundled-eng", paddle_ocr))]
#[test]
#[serial_test::serial]
fn implicit_pipeline_preserves_normal_render_on_rotated_or_failed_trials() {
    for case in [IMPLICIT_ROTATED_CASE, IMPLICIT_PANIC_CASE, IMPLICIT_OVERRIDE_CASE] {
        super::super::run_on_ocr_test_stack(SPARSE_GLYPH_TEST_STACK_BYTES, move || {
            assert_sparse_glyph_attempts(case)
        });
    }
    assert_eq!(
        ROTATION_PROOF.lock().unwrap().take(),
        Some((true, true, false)),
        "an untransformed read must qualify, and adding same-size 180-degree correction must be the deciding change"
    );
}

#[cfg(all(test, feature = "ocr-tesseract-bundled-eng"))]
async fn assert_sparse_glyph_attempts(case: usize) {
    const FIXTURE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/pdf/separation-overprint-2817/"
    );
    let pdf = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/pdf/separation-overprint-2817/folio-black.pdf"
    ));
    let expected = std::fs::read_to_string(format!("{FIXTURE}sepop.ocr.txt")).unwrap();
    let expected = expected
        .split_whitespace()
        .skip(3)
        .chain(["Page", "12"])
        .collect::<Vec<_>>();
    let models = tempfile::tempdir().unwrap();
    std::fs::write(
        models.path().join("eng.traineddata"),
        xberg_tesseract::bundled_eng_traineddata().unwrap(),
    )
    .unwrap();
    let config = ExtractionConfig {
        use_cache: false,
        // Plain, so that the text compares word for word with the expected words. ~keep
        output_format: crate::core::config::OutputFormat::Plain,
        security_limits: Some(crate::security::SecurityLimits {
            max_archive_size: case,
            ..Default::default()
        }),
        pages: Some(crate::core::config::PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        pdf_options: (case == MARGIN_CASE).then(|| crate::core::config::PdfConfig {
            top_margin_fraction: Some(0.01),
            ..Default::default()
        }),
        ocr: Some(OcrConfig {
            tessdata_path: Some(models.path().to_path_buf()),
            auto_rotate: (case == IMPLICIT_OVERRIDE_CASE).then_some(false),
            quality_thresholds: Some(crate::core::config::OcrQualityThresholds {
                discard_suspected_ocr_noise: case != MISSING_WORD_CASE && !implicit_pipeline_case(case),
                min_ocr_mean_confidence: 50.0,
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    };
    let result = crate::core::extractor::extract_bytes(pdf, "application/pdf", &config)
        .await
        .unwrap();
    let attempts = ATTEMPTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&case);
    let attempts = attempts.unwrap_or_else(|| {
        panic!(
            "expected an OCR attempt for case {case:#x}, got {:?} with warnings {:?}",
            result.extraction_method, result.processing_warnings
        )
    });
    let normal = normal_density_control(pdf, &config).await;
    assert_retry_equivalent(&result, &normal, &attempts, case, expected);
}

#[cfg(all(test, feature = "ocr-tesseract-bundled-eng"))]
fn assert_retry_equivalent(
    result: &ExtractedDocument,
    normal: &ExtractedDocument,
    attempts: &[Attempt],
    case: usize,
    expected: Vec<&str>,
) {
    let normal_page = &normal.pages[0];
    let normal_target = normal_page
        .image_preprocessing
        .as_ref()
        .map(|metadata| metadata.target_dpi);
    if case == MARGIN_CASE {
        assert_eq!(attempts, [(false, 1275, 1650, normal_target)]);
    } else if case == IMPLICIT_OVERRIDE_CASE {
        assert_eq!(attempts, [(true, 1275, 1650, normal_target)]);
    } else {
        assert_eq!(
            attempts,
            [(false, 1020, 1320, Some(120)), (true, 1275, 1650, normal_target)]
        );
    }
    let [page] = result.pages.as_slice() else {
        panic!("expected one page");
    };
    for content in [&page.content, &result.content] {
        assert_eq!(content.split_whitespace().collect::<Vec<_>>(), expected);
    }
    assert_eq!(
        serde_json::to_value(&page.image_preprocessing).unwrap(),
        serde_json::to_value(&normal_page.image_preprocessing).unwrap(),
    );
    if implicit_pipeline_case(case) {
        assert_eq!(
            serde_json::to_value(&page.ocr_confidence).unwrap(),
            serde_json::to_value(&normal_page.ocr_confidence).unwrap()
        );
        assert_eq!(
            serde_json::to_value(&result.processing_warnings).unwrap(),
            serde_json::to_value(&normal.processing_warnings).unwrap()
        );
    } else {
        assert_eq!(page.ocr_confidence.as_ref().unwrap().score, Some(1.0));
    }
    assert!(
        result
            .processing_warnings
            .iter()
            .all(|warning| !warning.message.contains("suspected OCR recognition noise"))
    );
}

#[cfg(all(test, feature = "ocr-tesseract-bundled-eng"))]
async fn normal_density_control(pdf: &[u8], config: &ExtractionConfig) -> ExtractedDocument {
    let mut normal_config = config.clone();
    #[cfg(paddle_ocr)]
    if config
        .security_limits
        .as_ref()
        .is_some_and(|limits| implicit_pipeline_case(limits.max_archive_size))
    {
        normal_config.security_limits.as_mut().unwrap().max_archive_size = IMPLICIT_NORMAL_CASE;
        return crate::core::extractor::extract_bytes(pdf, "application/pdf", &normal_config)
            .await
            .unwrap();
    }
    normal_config.security_limits.as_mut().unwrap().max_archive_size = NORMAL_CONTROL_CASE;
    normal_config.images = Some(ImageExtractionConfig {
        target_dpi: Some(crate::image::dpi::DEFAULT_PDF_RENDER_DPI),
        auto_adjust_dpi: Some(false),
        extract_images: false,
        ..Default::default()
    });
    crate::core::extractor::extract_bytes(pdf, "application/pdf", &normal_config)
        .await
        .unwrap()
}

#[cfg(all(test, paddle_ocr))]
#[test]
fn implicit_trial_renderer_uses_the_resolved_page_rotation() {
    super::super::run_on_ocr_test_stack(32 * 1024 * 1024, || async {
        let source = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/pdf/separation-overprint-2817/folio-black.pdf"
        ));
        let mut rotated = lopdf::Document::load_mem(source).unwrap();
        let page_id = rotated.get_pages()[&1];
        rotated
            .get_object_mut(page_id)
            .unwrap()
            .as_dict_mut()
            .unwrap()
            .set("Rotate", 90);
        let mut bytes = Vec::new();
        rotated.save_to(&mut bytes).unwrap();
        let (pdf, _, rotations) =
            super::super::rendering::open_pdf_for_page_ocr(&bytes::Bytes::copy_from_slice(&bytes)).unwrap();
        assert_eq!(rotations, [90]);
        let words = MarkedWords {
            media: pdf.get_page_info(0).unwrap().media_box,
            words: Vec::new(),
        };
        let config = ExtractionConfig::default();
        let ((_, expected), _) = super::super::rendering::render_one_selected_page(
            &pdf,
            rotations[0],
            0,
            &Default::default(),
            Some(&images_config()),
            None,
            &mut Vec::new(),
        )
        .unwrap();
        let trial = PipelineTrial {
            pdf,
            index: 0,
            config,
            pipeline: OcrConfig::default().effective_pipeline().unwrap(),
            page: TrialPage {
                rotation: rotations[0],
                hints: super::PageOcrHints::default(),
                orientation_retry: None,
            },
            words,
            page_hold: None,
        };
        let (actual, _, warnings) = trial.render().await.unwrap();
        assert!(warnings.is_empty());
        assert_eq!((actual.width(), actual.height()), (expected.width(), expected.height()));
        assert!(
            actual.as_bytes() == expected.as_bytes(),
            "trial and normal OCR must normalize rotation identically"
        );
    });
}

#[cfg(all(test, paddle_ocr))]
#[test]
fn implicit_trial_skips_pages_that_khmer_number_recovery_may_claim() {
    let words = || MarkedWords {
        media: Default::default(),
        words: Vec::new(),
    };
    let pages = ahash::AHashMap::from_iter([(0, words()), (1, words()), (2, words())]);
    let layers = ahash::AHashMap::from_iter([
        (1, "Chapter \u{17E1}\u{17E2} quiet queue".to_owned()),
        (2, "Chapter 12 quiet queue".to_owned()),
    ]);
    let mut kept: Vec<_> = without_number_recovery_pages(pages, Some(&layers))
        .into_keys()
        .collect();
    kept.sort_unstable();
    assert_eq!(kept, [1, 2]);
}

#[cfg(all(test, feature = "ocr-tesseract-bundled-eng", paddle_ocr))]
#[path = "sparse_glyph_read_review_tests.rs"]
mod review_tests;

#[cfg(all(test, feature = "ocr-tesseract-bundled-eng", paddle_ocr))]
#[path = "sparse_glyph_read_parallel_tests.rs"]
pub(super) mod parallel_tests;

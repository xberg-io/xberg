use crate::cancellation::check_cancelled;
use crate::core::config::{ExtractionConfig, OcrConfig, OutputFormat, VlmFallbackPolicy};
use crate::security::SecurityLimits;
use crate::plugins::OcrBackend;
use crate::types::{ExtractedImage, ImageDpiConfig, ImagePreprocessingConfig, TesseractConfig};
use std::cell::RefCell;
use std::future::Future;
use xberg_tesseract::TessPageSegMode;

#[path = "pdf_gap/occurrences.rs"]
mod occurrences;

tokio::task_local! {
    static PLACEMENT: RefCell<Capture>;
}

enum Capture {
    Empty,
    One(Box<Published>),
    Disabled,
}

/// What the extraction of a PDF hands to the embedded-picture OCR read that follows it.
#[derive(Default)]
pub(crate) struct Published {
    /// The one picture of the document whose read recovers the text around it.
    pub(crate) placement: Option<Placement>,
    /// The resolution that the placement of each picture gives it, by `image_index`. A picture with
    /// no entry has no known placement.
    pub(crate) dpis: std::collections::HashMap<u32, f64>,
    /// The matrix that paints each picture in the user space of its page, by `image_index`.
    pub(crate) matrices: std::collections::HashMap<u32, [f64; 6]>,
    /// The words of the text layer under each picture, by `image_index`.
    pub(crate) layer_words: std::collections::HashMap<u32, super::layer_words::LayerWords>,
}

const MAX_NATIVE_TEXT_BYTES: usize = 64 * 1024;
const MAX_RESAMPLED_PIXELS: u64 = 8 * 1024 * 1024;

/// Effective resolution the private recovery read renders the embedded picture at.
///
/// Tesseract 5.5.5 loses the panel's 8 px mid-grey line at the 300 DPI OCR normalization
/// target: with no binarization the grey ink reads as "Relsy" at 0.758 line confidence, and
/// even with contrast enhancement and Otsu the right words read at 0.839, under the 0.85
/// line-confidence gate `occurrences::read` enforces, so the recovery adds nothing. 320 DPI
/// (4.4x the 72 DPI panel of #2327) reads the line at 0.938 and 340 DPI at 0.918. A picture
/// whose raster would exceed the 4096 px maximum at this density is refused by
/// [`recovery_scaled_dimensions`] rather than read below the floor. ~keep
const RECOVERY_DPI: i32 = 320;

/// The DPI plan every recovery render must use: [`Placement`] sizes the retry raster with it
/// and `retry` asks the OCR preprocessor for the same target, so the two never disagree.
///
/// Auto-adjust is off so the plan can never dilute the density to fit `max_image_dimension`:
/// the preprocessor's own auto-adjust would do exactly that, reading the retry below the
/// measured floor while reporting an unclamped raster. A picture that does not fit is refused
/// by [`recovery_scaled_dimensions`] instead.
fn recovery_dpi_config() -> ImageDpiConfig {
    ImageDpiConfig {
        target_dpi: RECOVERY_DPI,
        auto_adjust_dpi: false,
        ..Default::default()
    }
}

/// The raster the recovery read renders a picture at, or `None` when [`RECOVERY_DPI`] would
/// need more than the configured maximum dimension.
///
/// Such a picture is not recovered at a lower density: the OCR preprocessor's auto-adjust (it
/// always runs with its own default plan, which the retry cannot override) would lower the
/// target to the clamp, and a read below the measured floor cannot clear the 0.85 proof gate.
fn recovery_scaled_dimensions(dimensions: (u32, u32), dpi: f64) -> Option<(u32, u32)> {
    let config = recovery_dpi_config();
    let scale = f64::from(RECOVERY_DPI) / dpi;
    let longest = f64::from(dimensions.0.max(dimensions.1)) * scale;
    if longest.round() > f64::from(config.max_image_dimension) {
        return None;
    }
    Some(crate::image::preprocessing::normalized_image_dimensions(
        dimensions.0,
        dimensions.1,
        &config,
        Some(dpi),
    ))
}

pub(crate) struct Placement {
    page: u32,
    bytes: bytes::Bytes,
    dimensions: (u32, u32),
    scaled: (u32, u32),
    dpi: f64,
}

impl Placement {
    pub(crate) fn new(
        image: &ExtractedImage,
        page: u32,
        dimensions: (u32, u32),
        dpi: f64,
        limits: &SecurityLimits,
    ) -> Option<Self> {
        let scaled = recovery_scaled_dimensions(dimensions, dpi)?;
        let pixels = u64::from(scaled.0) * u64::from(scaled.1);
        if scaled.0 <= dimensions.0 || scaled.1 <= dimensions.1 || pixels > MAX_RESAMPLED_PIXELS {
            return None;
        }
        let stored = u64::try_from(image.data.len()).ok()?.checked_mul(2)?;
        let source = u64::from(dimensions.0)
            .checked_mul(u64::from(dimensions.1))?
            .checked_mul(3)?;
        let retained = stored.checked_add(source)?;
        // Charge scaled RGB, resize scratch and a 32-bit Pix. The processor applies its
        // own phase admission to the actual decode and resize. ~keep
        const RETRY_WORKSPACE_BYTES_PER_PIXEL: u64 = 3 + 3 + 4;
        let workspace = pixels.checked_mul(RETRY_WORKSPACE_BYTES_PER_PIXEL)?;
        crate::extraction::image_decode::validate_image_live_bytes(scaled.0, scaled.1, retained, workspace, limits)
            .ok()?;
        Some(Self {
            page,
            bytes: image.data.clone(),
            dimensions,
            scaled,
            dpi,
        })
    }

    pub(crate) fn page(&self) -> u32 {
        self.page
    }

    pub(crate) fn matches(&self, image: &ExtractedImage) -> bool {
        image.page_number == Some(self.page)
            && image.image_index == 0
            && image.data.len() == self.bytes.len()
            && image.data.as_ptr() == self.bytes.as_ptr()
    }
}

pub(crate) async fn capture<F: Future>(enabled: bool, future: F) -> (F::Output, Published) {
    if !enabled && PLACEMENT.try_with(|_| ()).is_err() {
        return (future.await, Published::default());
    }
    let initial = if enabled { Capture::Empty } else { Capture::Disabled };
    Box::pin(PLACEMENT.scope(RefCell::new(initial), async {
        let result = future.await;
        let captured = PLACEMENT.with(|slot| slot.replace(Capture::Disabled));
        let placement = match captured {
            Capture::One(published) => *published,
            _ => Published::default(),
        };
        (result, placement)
    }))
    .await
}

pub(crate) fn publish(placement: Published) {
    let _ = PLACEMENT.try_with(|slot| {
        let previous = slot.replace(Capture::Disabled);
        if matches!(previous, Capture::Empty) {
            slot.replace(Capture::One(Box::new(placement)));
        }
    });
}

pub(crate) fn eligible(config: &ExtractionConfig) -> bool {
    #[cfg(feature = "layout-types")]
    if config.layout.is_some() {
        return false;
    }
    #[cfg(feature = "redaction")]
    if crate::text::redaction::external::external_redaction_is_scoped() {
        return false;
    }
    config.redaction.is_none()
        && matches!(
            config.output_format,
            OutputFormat::Plain | OutputFormat::Markdown | OutputFormat::Html | OutputFormat::Djot
        )
        && !config.requests_scanned_pages()
        && !config.ocr_mode.forces_all()
        && config.requested_ocr_pages().is_none()
        && !config.ocr_mode.is_disabled()
        && !config.include_document_structure
        && config.content_filter.is_none()
        && config.runs_ocr_on_embedded_images()
        && config.images.as_ref().is_none_or(|images| {
            !images.include_page_rasters && !images.inject_placeholders && images.max_images_per_page.is_none()
        })
        && config.pdf_options.as_ref().is_none_or(|pdf| {
            pdf.backend == crate::core::config::PdfBackend::Native
                && !pdf.ocr_inline_images
                && !pdf.reading_order
                && pdf.hierarchy.is_none()
                && !pdf.has_nonzero_raw_margins()
        })
        && config
            .ocr
            .as_ref()
            .is_some_and(|ocr| eligible_tesseract(config.plugins(), ocr))
}

fn eligible_tesseract(plugins: &crate::plugins::set::PluginSet, ocr: &OcrConfig) -> bool {
    crate::plugins::registry::uses_stock_tesseract_profile(plugins, &ocr.backend)
        && ocr.tesseract_languages() == ["eng"]
        && ocr.element_config.is_none()
        && certified_psm(ocr.tesseract_config.as_ref()).is_some()
        && ocr.preprocessing.is_none()
        && !ocr.has_tuning_backend_options()
        && ocr.pipeline.is_none()
        && ocr.quality_thresholds.is_none()
        && ocr.tessdata_bytes.is_none()
        && ocr.tessdata_path.is_none()
        && ocr.output_format.is_none()
        && !ocr.numeric_repair
        && ocr.vlm_fallback == VlmFallbackPolicy::Disabled
}

fn certified_psm(config: Option<&TesseractConfig>) -> Option<i32> {
    match config.and_then(|config| config.psm) {
        None => Some(TessPageSegMode::PSM_AUTO as i32),
        Some(psm) if psm == TessPageSegMode::PSM_SINGLE_BLOCK as i32 => Some(psm),
        _ => None,
    }
}

/// The config's backend, resolved once, when it is the built-in Tesseract backend.
pub(crate) fn stock_backend(config: &ExtractionConfig) -> Option<super::ResolvedOcrBackend> {
    let backend = super::resolve_ocr_backend(config.plugins(), config.ocr.as_ref()?);
    backend.is_builtin_tesseract().then_some(backend)
}

pub(crate) async fn process(
    image: ExtractedImage,
    placement: Placement,
    backend: super::ResolvedOcrBackend,
    config: &ExtractionConfig,
    native: &str,
    word_boxes: &mut super::WordBoxes,
    warnings: &mut Vec<crate::types::ProcessingWarning>,
) -> crate::Result<(ExtractedImage, Option<String>)> {
    check_cancelled(config.runtime.cancel_token.as_ref())?;
    let ocr = config.ocr.as_ref().expect("eligible explicit OCR configuration");
    let mut images = [image];
    let task =
        super::build_pending_ocr_tasks(&images, &std::collections::HashMap::new(), ocr, config, &backend).pop_front();
    let Some(super::PendingOcrTask {
        indices: index,
        page,
        data: bytes,
        config: mut primary_config,
        second_read: _,
        backend,
    }) = task
    else {
        let [image] = images;
        return Ok((image, None));
    };
    let backend = backend.backend()?;
    super::backgrounds::ask_for_words(&mut primary_config);
    let limits = primary_config.security_limits.clone().unwrap_or_default();
    let reads = super::backgrounds::PictureReads::new(&bytes, &limits);
    let read = |bytes: bytes::Bytes| {
        let (backend, primary_config) = (backend.as_ref(), &primary_config);
        async move { backend.process_image(&bytes, primary_config).await }
    };
    let mut primary = reads.first(page, read).await;
    check_cancelled(config.runtime.cancel_token.as_ref())?;
    let addition = if let Ok(primary) = &primary {
        Box::pin(retry(
            &placement,
            backend.as_ref(),
            primary_config.clone(),
            primary,
            native,
            config,
            warnings,
        ))
        .await?
    } else {
        crate::core::extractor::cacheability::invalidate_current();
        None
    };
    reads.add_others(&mut primary, read).await;
    super::apply_ocr_result(&mut images, &index, primary, ocr, word_boxes, warnings);
    let [image] = images;
    Ok((image, addition))
}

/// Recover the proven missing prose line against an OCR result the caller already read for the
/// placed picture (the structured-output path keeps its placed-DPI, second-read and row-assembly
/// work), returning the rewritten picture text when the retry proves a new line.
pub(crate) async fn recover_addition(
    primary: &crate::types::ExtractedDocument,
    placement: &Placement,
    backend: &super::ResolvedOcrBackend,
    config: &ExtractionConfig,
    native: &str,
    warnings: &mut Vec<crate::types::ProcessingWarning>,
) -> crate::Result<Option<String>> {
    check_cancelled(config.runtime.cancel_token.as_ref())?;
    let ocr = config.ocr.as_ref().expect("eligible explicit OCR configuration");
    let mut retry_config = ocr.clone();
    if let Some(limits) = config.security_limits.clone() {
        retry_config.security_limits = Some(limits);
    }
    retry_config.inherit_output_format(&config.output_format);
    retry_config.element_config = Some(super::word_elements());
    let backend = backend.backend()?;
    retry(
        placement,
        backend.as_ref(),
        retry_config,
        primary,
        native,
        config,
        warnings,
    )
    .await
}

async fn retry(
    placement: &Placement,
    backend: &dyn OcrBackend,
    mut config: OcrConfig,
    primary: &crate::types::ExtractedDocument,
    native: &str,
    extraction: &ExtractionConfig,
    warnings: &mut Vec<crate::types::ProcessingWarning>,
) -> crate::Result<Option<String>> {
    let Some(psm) = certified_psm(config.tesseract_config.as_ref()) else {
        return Ok(None);
    };
    // The line is placed from the unturned picture, which a turned read no longer matches. ~keep
    let turned = primary
        .metadata
        .additional
        .get(crate::ocr_metadata_keys::OCR_AUTO_ROTATED_METADATA_KEY)
        .and_then(serde_json::Value::as_bool)
        == Some(true);
    if turned || !occurrences::has_primary(primary, placement.dimensions, psm) {
        return Ok(None);
    }
    config.auto_rotate = Some(false);
    config.backend_options = Some(serde_json::json!({"source_dpi": placement.dpi, "use_cache": false}));
    config.call_context = Default::default();
    // The panel's faint line survives at a size Tesseract can lay out only with a local
    // threshold: at the 300 DPI default the exact words read at 0.839 line confidence, and
    // with no binarization the grey ink reads as "Relsy" at 0.758. Contrast enhancement
    // (background normalization and sharpening) plus Otsu at the recovery density reads the
    // line exactly at 0.938. ~keep
    config.tesseract_config.get_or_insert_with(TesseractConfig::default);
    config.preprocessing = Some(ImagePreprocessingConfig {
        target_dpi: RECOVERY_DPI,
        deskew: false,
        contrast_enhance: true,
        ..Default::default()
    });
    let limits = config.security_limits.clone().unwrap_or_default();
    let bytes = crate::extraction::image_decode::flatten_alpha_for_ocr(&placement.bytes, &limits);
    let result = backend.process_image(&bytes, &config).await;
    check_cancelled(extraction.runtime.cancel_token.as_ref())?;
    match result {
        Ok(result) => Ok(occurrences::insert(primary, &result, placement, native, psm)),
        Err(crate::XbergError::Cancelled) => {
            crate::core::extractor::cacheability::invalidate_current();
            Ok(None)
        }
        Err(error) => {
            tracing::debug!(%error, "optional embedded image line OCR failed");
            crate::extractors::image::optional_read_failed(warnings, "embedded line", &error);
            Ok(None)
        }
    }
}

pub(crate) fn native_anchor_text(
    doc: &crate::types::internal::InternalDocument,
    placement: &Placement,
) -> Option<String> {
    let [image] = doc.images.as_slice() else { return None };
    if !placement.matches(image) || image.ocr_result.is_some() {
        return None;
    }
    let mut anchors = doc
        .elements
        .iter()
        .filter(|element| element.image_ocr_text_anchor_index() == Some(0));
    if anchors.next()?.page != Some(placement.page) || anchors.next().is_some() {
        return None;
    }
    doc.elements
        .iter()
        .filter(|element| element.page.is_none_or(|page| page == placement.page))
        .try_fold(String::new(), |mut native, element| {
            if native.len().checked_add(element.text.len())?.checked_add(1)? > MAX_NATIVE_TEXT_BYTES {
                return None;
            }
            native.push_str(&element.text);
            native.push('\n');
            Some(native)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn evidence(bytes: &'static [u8]) -> Published {
        Published {
            placement: Some(Placement {
                page: 1,
                bytes: bytes::Bytes::from_static(bytes),
                dimensions: (1, 1),
                scaled: (2, 2),
                dpi: 72.0,
            }),
            ..Default::default()
        }
    }

    /// The #2327 panel is 612x396 px painted at 612x396 pt, so 72 DPI: the recovery render must
    /// lift its 8 px line to the effective density measured in [`RECOVERY_DPI`].
    #[test]
    fn recovery_render_scales_the_panel_to_the_measured_density() {
        assert_eq!(recovery_scaled_dimensions((612, 396), 72.0), Some((2720, 1760)));
    }

    /// A picture whose [`RECOVERY_DPI`] raster is wider than the 4096 px limit is skipped, not
    /// silently read at whatever density auto-adjust lowers it to; the same width at a higher
    /// source density still fits and is recovered.
    #[test]
    fn recovery_is_refused_when_the_measured_density_would_be_clamped() {
        // 950 pt at 72 DPI needs 4222 px at 320 DPI.
        assert_eq!(recovery_scaled_dimensions((950, 396), 72.0), None);
        // The same width at 100 DPI needs 3040 px and is read at the full 320 DPI.
        assert_eq!(recovery_scaled_dimensions((950, 396), 100.0), Some((3040, 1267)));
    }

    #[tokio::test]
    async fn placement_is_operation_local_and_ambiguous_writes_are_discarded() {
        let first = capture(true, async {
            publish(evidence(b"first"));
            let (_, disabled) = capture(false, async {
                publish(evidence(b"nested"));
            })
            .await;
            assert!(disabled.placement.is_none());
            tokio::task::yield_now().await;
        });
        let second = capture(true, async {
            publish(evidence(b"other"));
            tokio::task::yield_now().await;
            publish(evidence(b"duplicate"));
        });
        let (((), first), ((), second)) = tokio::join!(first, second);
        assert_eq!(&first.placement.expect("first scoped proof").bytes[..], b"first");
        assert!(second.placement.is_none());
        let (_, absent) = capture(false, async {
            publish(evidence(b"outside"));
        })
        .await;
        assert!(absent.placement.is_none());
    }

    #[test]
    fn addition_path_output_formats_are_eligible_for_pdf_gap() {
        for output_format in [
            OutputFormat::Plain,
            OutputFormat::Markdown,
            OutputFormat::Html,
            OutputFormat::Djot,
        ] {
            let config = ExtractionConfig {
                output_format: output_format.clone(),
                ocr: Some(OcrConfig::default()),
                ..Default::default()
            };
            assert!(eligible(&config), "{output_format:?} must run the faint-line recovery");
        }
        for output_format in [
            OutputFormat::Json,
            OutputFormat::DocTags,
            OutputFormat::Custom("renderer".to_string()),
        ] {
            let config = ExtractionConfig {
                output_format: output_format.clone(),
                ocr: Some(OcrConfig::default()),
                ..Default::default()
            };
            assert!(!eligible(&config), "{output_format:?} has no addition path");
        }
    }

    #[test]
    fn omitted_and_explicit_zero_margins_are_eligible_for_pdf_gap() {
        let mut config = ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Plain,
            ocr: Some(OcrConfig::default()),
            ..Default::default()
        };
        assert!(eligible(&config));

        for (top, bottom, expected) in [
            (None, None, true),
            (Some(0.0), None, true),
            (None, Some(0.0), true),
            (Some(-0.0), Some(0.0), true),
            (Some(f32::EPSILON), None, false),
            (None, Some(0.10), false),
        ] {
            config.pdf_options = Some(crate::PdfConfig {
                top_margin_fraction: top,
                bottom_margin_fraction: bottom,
                ..Default::default()
            });
            assert_eq!(eligible(&config), expected, "margins: {top:?}, {bottom:?}");
        }
    }

    #[test]
    fn forced_page_and_document_ocr_are_ineligible() {
        let mut config = ExtractionConfig {
            use_cache: false,
            output_format: crate::core::config::OutputFormat::Plain,
            ocr: Some(OcrConfig {
                tesseract_config: Some(crate::types::TesseractConfig {
                    psm: Some(6),
                    ..Default::default()
                }),
                backend_options: Some(serde_json::json!({ "use_cache": false })),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(eligible(&config));
        config.ocr_mode = crate::OcrMode::Force;
        assert!(!eligible(&config));
        config.ocr_mode = crate::OcrMode::Auto;
        config.ocr_mode = crate::OcrMode::ForcePages { pages: vec![1] };
        assert!(!eligible(&config));
    }

    use crate::extraction::image_ocr::test_support::{PixelsBackend, SHAPED_PIXELS_FLATTENED, shaped_png};
    use crate::types::{
        ExtractedDocument, FormatMetadata, OcrBoundingGeometry, OcrConfidence, OcrElement, OcrElementLevel, OcrMetadata,
    };

    fn flattened_pixels() -> Vec<u8> {
        vec![0, 0, 0, 255, 255, 255]
    }

    fn rectangle(left: u32, top: u32, width: u32, height: u32) -> OcrBoundingGeometry {
        OcrBoundingGeometry::Rectangle {
            left,
            top,
            width,
            height,
        }
    }

    fn tesseract_element(text: &str, level: OcrElementLevel, geometry: OcrBoundingGeometry) -> OcrElement {
        OcrElement {
            text: text.to_string(),
            geometry,
            confidence: OcrConfidence {
                detection: None,
                recognition: 0.99,
            },
            level,
            page_number: 1,
            backend_metadata: [("backend".to_string(), serde_json::json!("tesseract-iterator"))].into(),
            ..Default::default()
        }
    }

    /// A two-line primary read of a 10x10 frame that `occurrences::has_primary` accepts.
    fn two_line_primary() -> ExtractedDocument {
        let mut doc = ExtractedDocument {
            content: "a\nb\n".to_string(),
            ocr_elements: vec![
                tesseract_element("a", OcrElementLevel::Line, rectangle(0, 0, 10, 2)),
                tesseract_element("a", OcrElementLevel::Word, rectangle(0, 0, 4, 2)),
                tesseract_element("b", OcrElementLevel::Line, rectangle(0, 5, 10, 2)),
                tesseract_element("b", OcrElementLevel::Word, rectangle(0, 5, 4, 2)),
            ],
            ..Default::default()
        };
        doc.metadata.format = Some(FormatMetadata::Ocr(OcrMetadata {
            language: "eng".to_string(),
            psm: TessPageSegMode::PSM_AUTO as i32,
            output_format: "text".to_string(),
            table_count: 0,
            table_rows: None,
            table_cols: None,
        }));
        for (key, value) in [
            (crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY, 10),
            (crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY, 10),
            ("word_count", 2),
        ] {
            doc.metadata.additional.insert(key.into(), serde_json::json!(value));
        }
        doc
    }

    fn shaped_placement() -> Placement {
        Placement {
            page: 1,
            bytes: bytes::Bytes::from(shaped_png()),
            dimensions: (10, 10),
            scaled: (20, 20),
            dpi: 72.0,
        }
    }

    #[test]
    fn an_auto_rotate_request_keeps_the_faint_line_recovery() {
        let config = ExtractionConfig {
            ocr: Some(OcrConfig {
                auto_rotate: Some(true),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(eligible(&config));
    }

    #[tokio::test]
    async fn a_turned_primary_read_is_not_read_again() {
        let backend = PixelsBackend::default();
        let mut primary = two_line_primary();
        primary.metadata.additional.insert(
            crate::ocr_metadata_keys::OCR_AUTO_ROTATED_METADATA_KEY.into(),
            true.into(),
        );

        let addition = retry(
            &shaped_placement(),
            &backend,
            OcrConfig::default(),
            &primary,
            "",
            &ExtractionConfig::default(),
            &mut Vec::new(),
        )
        .await
        .expect("a turned read is skipped");

        assert_eq!(addition, None);
        assert!(backend.seen.lock().unwrap().is_empty());
    }

    /// The primary gap-recovery read hands the backend the transparent image composited onto a
    /// background, not the raw RGBA a backend reads without its alpha.
    #[tokio::test]
    async fn primary_read_gets_the_transparent_image_composited() {
        let backend = std::sync::Arc::new(PixelsBackend::default());
        let resolved = super::super::ResolvedOcrBackend {
            backend: Ok(backend.clone() as std::sync::Arc<dyn OcrBackend>),
            #[cfg(not(target_arch = "wasm32"))]
            builtin_tesseract: None,
        };
        let config = ExtractionConfig {
            ocr: Some(OcrConfig::default()),
            ..Default::default()
        };
        let image = ExtractedImage {
            data: bytes::Bytes::from(shaped_png()),
            format: std::borrow::Cow::Borrowed("png"),
            ..Default::default()
        };

        let (image, _) = process(
            image,
            shaped_placement(),
            resolved,
            &config,
            "",
            &mut Default::default(),
            &mut Vec::new(),
        )
        .await
        .expect("primary read");

        assert_eq!(*backend.seen.lock().unwrap(), [flattened_pixels()]);
        assert_eq!(image.ocr_result.expect("ocr result").content, SHAPED_PIXELS_FLATTENED);
    }

    /// The recovery retry hands the backend the transparent placement composited onto a background.
    #[tokio::test]
    async fn retry_read_gets_the_transparent_image_composited() {
        let backend = PixelsBackend::default();
        let primary = two_line_primary();
        let placement = shaped_placement();
        assert!(
            occurrences::has_primary(&primary, placement.dimensions, TessPageSegMode::PSM_AUTO as i32),
            "the primary read must reach the retry"
        );

        retry(
            &placement,
            &backend,
            OcrConfig::default(),
            &primary,
            "",
            &ExtractionConfig::default(),
            &mut Vec::new(),
        )
        .await
        .expect("retry read");

        assert_eq!(*backend.seen.lock().unwrap(), [flattened_pixels()]);
    }

    struct FailingLineBackend;

    impl crate::plugins::Plugin for FailingLineBackend {
        fn name(&self) -> &str {
            "failing-line-test-backend"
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

    #[async_trait::async_trait]
    impl OcrBackend for FailingLineBackend {
        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            Err(crate::XbergError::Ocr {
                message: "line read failed".to_string(),
                source: None,
            })
        }

        fn supports_language(&self, _: &str) -> bool {
            true
        }

        fn backend_type(&self) -> crate::plugins::OcrBackendType {
            crate::plugins::OcrBackendType::Custom
        }
    }

    #[tokio::test]
    async fn a_failed_optional_retry_of_an_embedded_line_is_warned_about() {
        let mut warnings = Vec::new();

        let addition = retry(
            &shaped_placement(),
            &FailingLineBackend,
            OcrConfig::default(),
            &two_line_primary(),
            "",
            &ExtractionConfig::default(),
            &mut warnings,
        )
        .await
        .expect("a failed line read keeps the first read");

        assert_eq!(addition, None);
        let messages: Vec<&str> = warnings.iter().map(|warning| warning.message.as_ref()).collect();
        assert_eq!(
            messages,
            ["Optional OCR retry (embedded line) failed (ocr); kept the first read."]
        );
    }
}

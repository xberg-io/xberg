//! TrOCR backend plugin for the Xberg OCR pipeline.
//!
//! This module wraps the candle-based TrOCR engine in the `OcrBackend` trait,
//! making it available to the extraction pipeline.

use async_trait::async_trait;
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use crate::Result;
use crate::candle_ocr::config::{
    CandleTrocrVariant, TrocrBackendOptions, parse_backend_options, validate_optional_non_empty,
};
use crate::candle_ocr::trocr_segmentation::{LineRegion, crop_line, segment_lines};
use crate::core::config::OcrConfig;
use crate::extraction::image_decode::{ImageDecodeBudget, PreparedCandleImageDecode};
use crate::extractors::security::SecurityLimits;
use crate::models::engine_cache::{DEFAULT_RESIDENT_ENGINES, EngineCache};
use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
use crate::types::{ExtractedDocument, OcrBoundingGeometry, OcrConfidence, OcrElement, OcrElementLevel};
use xberg_candle_ocr::models::image_processor::ImageProcessor;
use xberg_candle_ocr::models::{TrocrEngine, TrocrVariant};
use xberg_candle_ocr::{CandleOcrOutput, DevicePreference};

/// Parse and check the TrOCR `backend_options`.
///
/// Configuration validation and every page both call this, so an invalid option
/// fails before any page runs. ~keep
pub(crate) fn check_backend_options(value: Option<&serde_json::Value>) -> Result<TrocrBackendOptions> {
    let options: TrocrBackendOptions = parse_backend_options(value, "candle-trocr")?;
    validate_optional_non_empty(options.cache_dir.as_deref(), "candle-trocr", "cache_dir")?;
    validate_optional_non_empty(options.hf_revision.as_deref(), "candle-trocr", "hf_revision")?;
    Ok(options)
}

/// `TrocrVariant` is `PartialEq + Eq + Copy` but does not derive `Hash`.
/// We map it to a `u8` discriminant to form a hashable pool key.
fn variant_discriminant(v: TrocrVariant) -> u8 {
    match v {
        TrocrVariant::BasePrinted => 0,
        TrocrVariant::LargePrinted => 1,
        TrocrVariant::BaseHandwritten => 2,
        TrocrVariant::LargeHandwritten => 3,
        TrocrVariant::LargeHandwrittenGerman => 4,
    }
}

/// Key for the engine cache: `(variant_discriminant, device_preference, cache_dir, revision)`.
type EngineKey = (u8, DevicePreference, PathBuf, String);

/// Tallest a single cropped text-line image is expected to be, in pixels.
///
/// TrOCR is trained on single-line crops (see `TrocrBackend` docs). A raster this
/// tall is far more likely to be a whole page handed to the backend by mistake than
/// an unusually large line crop: at the pipeline's 150 DPI page render, even a large
/// heading line is well under this, while a full US Letter or A4 page renders to
/// roughly 1650-2550px tall. Chosen with headroom above the `test_hello_world.png`
/// fixture (200px) used in `xberg-candle-ocr`'s own integration test.
pub(super) const MAX_LINE_CROP_HEIGHT_PX: u32 = 300;

/// Reject image dimensions that look like a full page rather than a single
/// cropped text line, before it is handed to a model trained only on the latter.
///
/// TrOCR's [`ImageProcessor`](xberg_candle_ocr::models::image_processor::ImageProcessor)
/// force-resizes any input to a fixed 384x384 square, discarding the original aspect
/// ratio. Handed a whole-page raster, it does not error — it decodes, resizes, and runs
/// inference to completion, producing confident-looking but fabricated text (the model
/// decodes whatever line-shaped pattern the squashed page most resembles). Returning
/// `Ok` with hallucinated content is worse than failing loudly here: a caller checking
/// only the exit code has no way to tell the two apart otherwise.
fn reject_whole_page_input((width, height): (u32, u32)) -> Result<()> {
    if height > MAX_LINE_CROP_HEIGHT_PX {
        return Err(crate::XbergError::Validation {
            message: format!(
                "candle-trocr received a {width}x{height} image that looks like a full page, not a \
                 single cropped text line. TrOCR is trained on line-level crops and will silently \
                 hallucinate text on whole-page input instead of failing (the pipeline force-resizes \
                 any input to a 384x384 square, destroying page layout). Either: (1) crop the page \
                 into individual text lines/regions before calling this backend (e.g. via a text \
                 detector or layout model), (2) set `backend_options.full_page` to `true` so this \
                 backend segments the page into lines and recognizes each crop, or (3) use a \
                 full-page backend instead, such as `candle-paddleocr-vl`, `candle-glm-ocr`, \
                 `candle-deepseek-ocr`, `tesseract`, `paddle-ocr`, or `sceptre`."
            ),
            source: None,
        });
    }

    Ok(())
}

fn admit_trocr_preprocessing(
    decode: &PreparedCandleImageDecode<'_>,
    limits: &SecurityLimits,
    full_page: bool,
) -> Result<()> {
    if !full_page {
        reject_whole_page_input(decode.dimensions())?;
    }
    let processor = ImageProcessor::default();
    decode.validate_preprocessing_peak(limits, |width, height, bpp| {
        processor.resize_working_bytes(width, height, bpp)
    })
}

/// One recognized line of a segmented full page, with its source-page geometry.
struct RecognizedLine {
    region: LineRegion,
    text: String,
}

/// Outcome of segmenting and recognizing a full-page raster.
struct SegmentedPage {
    detected_lines: usize,
    /// Regions too tall to be one line, which were not recognized.
    skipped_regions: usize,
    lines: Vec<RecognizedLine>,
}

/// Recognition result returned from the blocking worker for one page.
enum PageRecognition {
    SingleLine { content: String, truncated: bool },
    FullPage { page: SegmentedPage, truncated: bool },
}

/// The text of one recognized line; `truncated` stays set once any line was cut off.
fn take_line(output: CandleOcrOutput, truncated: &mut bool) -> String {
    *truncated |= output.truncated;
    output.content
}

/// Segment `image` into text lines and recognize each crop with `recognize_line`.
///
/// Lines are processed top-to-bottom and their recognized text is trimmed; lines whose
/// recognition is empty are dropped from the content and geometry. `detected_lines`
/// keeps the count of segmented regions so a blank page can be reported explicitly.
fn recognize_segmented_page(
    image: &image::DynamicImage,
    mut recognize_line: impl FnMut(&image::DynamicImage) -> Result<String>,
) -> Result<SegmentedPage> {
    let regions = segment_lines(image);
    let detected_lines = regions.len();
    let mut lines = Vec::with_capacity(detected_lines);
    let mut skipped_regions = 0;
    for region in regions {
        if super::ocr_stop_requested() {
            return Err(crate::XbergError::Cancelled);
        }
        // Squashed to the model's input size, a tall region yields invented text. ~keep
        if region.height > MAX_LINE_CROP_HEIGHT_PX {
            skipped_regions += 1;
            continue;
        }
        let crop = crop_line(image, region);
        let text = recognize_line(&crop)?.trim().to_string();
        if !text.is_empty() {
            lines.push(RecognizedLine { region, text });
        }
    }
    Ok(SegmentedPage {
        detected_lines,
        skipped_regions,
        lines,
    })
}

fn line_to_element(line: &RecognizedLine) -> OcrElement {
    let mut element = OcrElement {
        text: line.text.clone(),
        geometry: OcrBoundingGeometry::Rectangle {
            left: line.region.left,
            top: line.region.top,
            width: line.region.width,
            height: line.region.height,
        },
        confidence: OcrConfidence {
            detection: None,
            recognition: 0.0,
        },
        level: OcrElementLevel::Line,
        rotation: None,
        page_number: 1,
        parent_id: None,
        backend_metadata: std::collections::HashMap::new(),
    };
    // TrOCR reports no per-line confidence. ~keep
    element.mark_recognition_confidence_unavailable();
    element
}

/// Build the document for a segmented full page, combining line text and geometry.
fn build_full_page_document(
    segmented: SegmentedPage,
    image_bytes: &[u8],
    config: &OcrConfig,
) -> Result<ExtractedDocument> {
    let content = segmented
        .lines
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let mut document = super::ocr_result::build_ocr_document(
        content,
        Vec::new(),
        image_bytes,
        config,
        super::ocr_result::OcrDocumentContext {
            mime_type: Cow::Borrowed("text/plain"),
            backend_name: "candle-trocr",
            // TrOCR has no task selection; every call is plain-text OCR. ~keep
            plain_text_task: true,
        },
    )?;
    if !segmented.lines.is_empty() {
        document.ocr_elements = segmented.lines.iter().map(line_to_element).collect();
    }
    if segmented.skipped_regions > 0 {
        document.processing_warnings.push(crate::core::diagnostics::warning(
            "candle-trocr",
            format!(
                "full-page segmentation left {} region(s) unread that are too tall to be one text line",
                segmented.skipped_regions
            ),
        ));
    }
    if segmented.detected_lines == 0 {
        document.processing_warnings.push(crate::core::diagnostics::warning(
            "candle-trocr",
            "full-page segmentation found no text lines; the page may be blank or the input may not be \
             dark ink on a light background",
        ));
    }
    Ok(document)
}

fn variant_languages(variant: TrocrVariant) -> &'static [&'static str] {
    match variant {
        TrocrVariant::LargeHandwrittenGerman => &["deu", "de"],
        TrocrVariant::BasePrinted
        | TrocrVariant::LargePrinted
        | TrocrVariant::BaseHandwritten
        | TrocrVariant::LargeHandwritten => &["eng", "en"],
    }
}

/// Process-wide engine cache keyed by `(variant_discriminant, device_preference, cache_dir, revision)`.
///
/// `TrocrEngine` initialisation downloads and parses safetensors weights from HF Hub
/// and is expensive (~400 MB per variant). The cache ensures each
/// `(variant, device, cache_dir, revision)` combination is loaded at most once per process.
static ENGINE_POOL: LazyLock<EngineCache<EngineKey, TrocrEngine>> =
    LazyLock::new(|| EngineCache::bounded(DEFAULT_RESIDENT_ENGINES));

/// Return a cached engine for `(variant, preference)`, initialising one on first use.
///
/// Delegates to [`EngineCache::get_or_try_init`], which stays locked across the
/// load, so a second caller for the same key waits for the first engine
/// instead of building another.
fn get_or_init_engine(
    variant: TrocrVariant,
    preference: DevicePreference,
    cache_dir: PathBuf,
    revision: String,
) -> crate::Result<Arc<TrocrEngine>> {
    let key = (
        variant_discriminant(variant),
        preference,
        cache_dir.clone(),
        revision.clone(),
    );

    ENGINE_POOL.get_or_try_init(key, || {
        let device = preference.select().map_err(|e| crate::XbergError::Ocr {
            message: format!("Failed to select compute device: {e}"),
            source: Some(Box::new(e)),
        })?;

        tracing::info!(variant = ?variant, preference = ?preference, "Initialising TrOCR engine (cold start)");
        TrocrEngine::load(variant, device, Some(&revision), &|request| {
            crate::models::download::resolve_candle_artifact(&cache_dir, request).map_err(Into::into)
        })
        .map_err(|e| crate::XbergError::Ocr {
            message: format!("TrOCR engine initialisation failed: {e}"),
            source: Some(Box::new(e)),
        })
    })
}

/// TrOCR backend using candle transformers.
///
/// Recognizes text in images via Microsoft's TrOCR model. Supports printed
/// and handwritten text with five model variants (base/large × printed/handwritten,
/// plus a German handwritten fine-tune).
///
/// # Important: line-level input by default
///
/// TrOCR is trained to recognise a single line of text per image. When given a
/// full-page document by default the backend rejects tall inputs instead of letting
/// the model decode only the most prominent region and invent text. Set
/// `backend_options.full_page` to `true` to segment a page into horizontal text
/// lines and run TrOCR on each line crop; output lines keep their page geometry.
/// Full-page segmentation assumes dark ink on a light background in single-column
/// reading order. For full-page VLM OCR use
/// [`PaddleOcrVlBackend`](super::PaddleOcrVlBackend) instead.
///
/// # Configuration
///
/// TrOCR accepts backend options for runtime tuning:
/// ```json
/// {
///   "variant": "base-printed",
///   "device": "auto",
///   "cache_dir": "/path/to/huggingface/cache",
///   "hf_revision": "immutable-commit",
///   "full_page": false
/// }
/// ```
///
/// - `variant` (string): `"base-printed"` (default), `"large-printed"`, `"base-handwritten"`,
///   `"large-handwritten"`, `"large-handwritten-german"` (German, AFL-3.0)
/// - `device` (string): `"auto"`, `"cpu"`, `"cuda"`, `"metal"`
/// - `cache_dir` (string, optional): explicit Hugging Face Hub cache root
/// - `hf_revision` (string, optional): immutable model revision
/// - `full_page` (boolean, optional): segment a full page into text lines and recognize
///   each line crop; defaults to `false`
#[cfg_attr(alef, alef(skip))]
pub struct TrocrBackend {
    variant: TrocrVariant,
    #[cfg(test)]
    stop_before_model: bool,
}

struct TrocrOptions {
    variant: Option<TrocrVariant>,
    device: DevicePreference,
    cache_dir: Option<PathBuf>,
    hf_revision: Option<String>,
    full_page: bool,
}

impl TrocrBackend {
    /// Create a new TrOCR backend with the specified variant.
    pub fn new(variant: TrocrVariant) -> Self {
        Self {
            variant,
            #[cfg(test)]
            stop_before_model: false,
        }
    }

    /// Create a TrOCR backend with the default variant (base-printed).
    pub fn default_variant() -> Self {
        Self::new(TrocrVariant::default())
    }

    /// Parse backend options to extract TrOCR-specific configuration.
    ///
    /// Returns `(Some(variant), device)` only when `backend_options` contains an explicit
    /// `"variant"` key. Returns `None` for the variant when the key is absent, so the
    /// caller can fall back to the constructor-time default stored in `self.variant`.
    ///
    /// Device selection is delegated to [`crate::candle_ocr::resolve_device_preference`]
    /// so the central `AccelerationConfig` is honoured.
    fn parse_options(config: &OcrConfig) -> Result<TrocrOptions> {
        let options = check_backend_options(config.backend_options.as_ref())?;
        let variant = options.variant.map(|variant| match variant {
            CandleTrocrVariant::BasePrinted => TrocrVariant::BasePrinted,
            CandleTrocrVariant::LargePrinted => TrocrVariant::LargePrinted,
            CandleTrocrVariant::BaseHandwritten => TrocrVariant::BaseHandwritten,
            CandleTrocrVariant::LargeHandwritten => TrocrVariant::LargeHandwritten,
            CandleTrocrVariant::LargeHandwrittenGerman => TrocrVariant::LargeHandwrittenGerman,
        });
        Ok(TrocrOptions {
            variant,
            device: super::resolve_device_preference(config, options.device),
            cache_dir: options.cache_dir.map(PathBuf::from),
            hf_revision: options.hf_revision,
            full_page: options.full_page.unwrap_or(false),
        })
    }
}

impl Plugin for TrocrBackend {
    fn name(&self) -> &str {
        "candle-trocr"
    }

    fn version(&self) -> String {
        "0.1.0".to_string()
    }

    fn initialize(&self) -> Result<()> {
        tracing::debug!("Initializing TrOCR backend: {}", self.variant.description());
        Ok(())
    }

    fn shutdown(&self) -> Result<()> {
        Ok(())
    }
}

/// Inherits the `RequiresUpright` default for `page_orientation_handling` — unmeasured, not validated (#657).
#[async_trait]
impl OcrBackend for TrocrBackend {
    /// Recognize text in `image_bytes` via the configured TrOCR variant and device.
    ///
    /// The variant is resolved by taking any explicit `"variant"` key from
    /// `config.backend_options`, falling back to the constructor-time variant stored
    /// in `self.variant`. Inference runs inside `tokio::task::spawn_blocking` so the
    /// async runtime is never blocked.
    async fn process_image(&self, image_bytes: &[u8], config: &OcrConfig) -> Result<ExtractedDocument> {
        let limits = config.security_limits.clone().unwrap_or_default();
        ImageDecodeBudget::from_security_limits(&limits).validate(
            1,
            1,
            u64::try_from(image_bytes.len()).unwrap_or(u64::MAX),
        )?;
        self.process_image_owned(bytes::Bytes::copy_from_slice(image_bytes), config)
            .await
    }

    async fn process_image_owned(&self, image_bytes: bytes::Bytes, config: &OcrConfig) -> Result<ExtractedDocument> {
        let limits = config.security_limits.clone().unwrap_or_default();
        let options = Self::parse_options(config)?;
        let variant = options.variant.unwrap_or(self.variant);
        let full_page = options.full_page;
        let cache_dir = options.cache_dir.unwrap_or_else(hf_hub::resolve_cache_dir);
        let revision = options.hf_revision.unwrap_or_else(|| variant.revision().to_string());

        if image_bytes.is_empty() {
            return Err(crate::XbergError::Validation {
                message: "Empty image data provided to TrOCR".to_string(),
                source: None,
            });
        }

        let decode_error = |error| match error {
            error @ crate::XbergError::Validation { .. } => error,
            error => crate::XbergError::Ocr {
                message: format!("TrOCR image decode failed: {error}"),
                source: Some(Box::new(error)),
            },
        };
        #[cfg(test)]
        let stop_before_model = self.stop_before_model;
        let (recognition, image_bytes) = tokio::task::spawn_blocking(super::inherit_ocr_context(move || {
            let decode = PreparedCandleImageDecode::new(&image_bytes, &limits, false).map_err(decode_error)?;
            admit_trocr_preprocessing(&decode, &limits, full_page)?;
            let img = decode.decode().map_err(decode_error)?;
            #[cfg(test)]
            if stop_before_model {
                return Err(crate::XbergError::Ocr {
                    message: "TrOCR reached model initialization".to_owned(),
                    source: None,
                });
            }
            let engine = get_or_init_engine(variant, options.device, cache_dir, revision)?;
            let budget = u64::try_from(limits.max_content_size).unwrap_or(u64::MAX);

            let recognition = if full_page {
                let mut truncated = false;
                let page = recognize_segmented_page(&img, |crop| {
                    let output = engine
                        .process_decoded_image_with_budget(crop, budget, &super::ocr_stop_requested)
                        .map_err(|e| super::engine_error("TrOCR inference failed", e))?;
                    Ok(take_line(output, &mut truncated))
                })?;
                PageRecognition::FullPage { page, truncated }
            } else {
                let output = engine
                    .process_decoded_image_with_budget(&img, budget, &super::ocr_stop_requested)
                    .map_err(|e| super::engine_error("TrOCR inference failed", e))?;
                PageRecognition::SingleLine {
                    content: output.content,
                    truncated: output.truncated,
                }
            };

            Ok::<_, crate::XbergError>((recognition, image_bytes))
        }))
        .await
        .map_err(crate::core::runtime::join_error)??;

        let (mut document, truncated) = match recognition {
            PageRecognition::SingleLine { content, truncated } => {
                let document = super::ocr_result::build_ocr_document(
                    content,
                    Vec::new(),
                    &image_bytes,
                    config,
                    super::ocr_result::OcrDocumentContext {
                        mime_type: Cow::Borrowed("text/plain"),
                        backend_name: "candle-trocr",
                        // TrOCR has no task selection; every call is plain-text OCR. ~keep
                        plain_text_task: true,
                    },
                )?;
                (document, truncated)
            }
            PageRecognition::FullPage { page, truncated } => {
                (build_full_page_document(page, &image_bytes, config)?, truncated)
            }
        };
        super::push_truncation_warning(&mut document.processing_warnings, "candle-trocr", truncated);
        Ok(document)
    }

    async fn process_image_file(&self, path: &Path, config: &OcrConfig) -> Result<ExtractedDocument> {
        let limits = config.security_limits.clone().unwrap_or_default();
        let bytes = super::read_image_file(path, &limits).await?;
        self.process_image_owned(bytes::Bytes::from(bytes), config).await
    }

    #[cfg_attr(alef, alef(skip))]
    fn probe(&self, config: &OcrConfig) -> crate::doctor::DoctorCheck {
        let cached = Self::parse_options(config)
            .map_err(|error| error.to_string())
            .and_then(|options| {
                let variant = options.variant.unwrap_or(self.variant);
                if options
                    .hf_revision
                    .is_some_and(|revision| revision != variant.revision())
                {
                    return Err(format!("{variant} is pinned to revision {}", variant.revision()));
                }
                super::hub_files_cached(&variant.hub_files(), options.cache_dir.as_deref())
            });
        crate::doctor::ocr_backend_check("ocr.candle-trocr", cached)
    }

    fn supports_language(&self, lang: &str) -> bool {
        variant_languages(self.variant).contains(&lang)
    }

    fn supported_languages(&self) -> Vec<String> {
        variant_languages(self.variant)
            .iter()
            .map(|language| (*language).to_string())
            .collect()
    }

    fn supports_language_for(&self, config: &OcrConfig, language: &str) -> bool {
        let variant = Self::parse_options(config)
            .ok()
            .and_then(|options| options.variant)
            .unwrap_or(self.variant);
        variant_languages(variant).contains(&language)
    }

    fn supported_languages_for(&self, config: &OcrConfig) -> Vec<String> {
        let variant = Self::parse_options(config)
            .ok()
            .and_then(|options| options.variant)
            .unwrap_or(self.variant);
        variant_languages(variant)
            .iter()
            .map(|language| (*language).to_string())
            .collect()
    }

    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Candle
    }

    fn capabilities(&self) -> crate::plugins::OcrCapabilities {
        crate::plugins::OcrCapabilities {
            // TrOCR reports no page-level confidence.
            confidence_semantics: crate::plugins::ConfidenceSemantics::None,
            ..Default::default()
        }
    }

    // Rotation handling has not been measured for this backend; it stays on the trait's
    // `RequiresUpright` default.
}

/// Bound the resident engines of this module's cache, or lift the bound with `None`.
pub(crate) fn set_resident_limit(max_resident: Option<std::num::NonZeroUsize>) {
    ENGINE_POOL.set_limit(max_resident);
}

#[cfg(test)]
pub(crate) fn resident_limit() -> std::num::NonZeroUsize {
    ENGINE_POOL.limit()
}

#[cfg(test)]
mod tests;

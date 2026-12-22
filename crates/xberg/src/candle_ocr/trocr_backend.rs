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
use crate::engine_cache::{DEFAULT_RESIDENT_ENGINES, EngineCache};
use crate::extraction::image_decode::{ImageDecodeBudget, PreparedCandleImageDecode};
use crate::extractors::security::SecurityLimits;
use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
use crate::types::{ExtractedDocument, OcrBoundingGeometry, OcrConfidence, OcrElement, OcrElementLevel};
use xberg_candle_ocr::DevicePreference;
use xberg_candle_ocr::models::image_processor::ImageProcessor;
use xberg_candle_ocr::models::{TrocrEngine, TrocrVariant};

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
const MAX_LINE_CROP_HEIGHT_PX: u32 = 300;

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
    lines: Vec<RecognizedLine>,
}

/// Recognition result returned from the blocking worker for one page.
enum PageRecognition {
    SingleLine(String),
    FullPage(SegmentedPage),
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
    for region in regions {
        if super::ocr_stop_requested() {
            return Err(crate::XbergError::Cancelled);
        }
        let crop = crop_line(image, region);
        let text = recognize_line(&crop)?.trim().to_string();
        if !text.is_empty() {
            lines.push(RecognizedLine { region, text });
        }
    }
    Ok(SegmentedPage { detected_lines, lines })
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
        document.ocr_elements = Some(segmented.lines.iter().map(line_to_element).collect());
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
        TrocrEngine::new_with_hf(variant, device, Some(&cache_dir), Some(&revision)).map_err(|e| {
            crate::XbergError::Ocr {
                message: format!("TrOCR engine initialisation failed: {e}"),
                source: Some(Box::new(e)),
            }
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
                let segmented = recognize_segmented_page(&img, |crop| {
                    let output = engine
                        .process_decoded_image_with_budget(crop, budget, &super::ocr_stop_requested)
                        .map_err(|e| super::engine_error("TrOCR inference failed", e))?;
                    Ok(output.content)
                })?;
                PageRecognition::FullPage(segmented)
            } else {
                let output = engine
                    .process_decoded_image_with_budget(&img, budget, &super::ocr_stop_requested)
                    .map_err(|e| super::engine_error("TrOCR inference failed", e))?;
                PageRecognition::SingleLine(output.content)
            };

            Ok::<_, crate::XbergError>((recognition, image_bytes))
        }))
        .await
        .map_err(|e| crate::XbergError::Ocr {
            message: format!("TrOCR task execution failed: {}", e),
            source: None,
        })??;

        match recognition {
            PageRecognition::SingleLine(content) => super::ocr_result::build_ocr_document(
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
            ),
            PageRecognition::FullPage(segmented) => build_full_page_document(segmented, &image_bytes, config),
        }
    }

    async fn process_image_file(&self, path: &Path, config: &OcrConfig) -> Result<ExtractedDocument> {
        let limits = config.security_limits.clone().unwrap_or_default();
        let bytes = super::read_image_file(path, &limits).await?;
        self.process_image_owned(bytes::Bytes::from(bytes), config).await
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
mod tests {
    use super::*;

    #[test]
    fn test_trocr_backend_creation() {
        let backend = TrocrBackend::default_variant();
        assert_eq!(backend.name(), "candle-trocr");
        assert_eq!(backend.backend_type(), OcrBackendType::Candle);
    }

    #[test]
    fn test_trocr_language_support() {
        let backend = TrocrBackend::default_variant();
        assert!(backend.supports_language("eng"));
        assert!(backend.supports_language("en"));
        assert!(!backend.supports_language("deu"));
        assert!(!backend.supports_language("fra"));
    }

    #[test]
    fn test_trocr_supported_languages() {
        let backend = TrocrBackend::default_variant();
        let langs = backend.supported_languages();
        assert!(langs.contains(&"eng".to_string()));
        assert!(langs.contains(&"en".to_string()));
    }

    #[test]
    fn test_trocr_german_variant_language_support() {
        let config = OcrConfig {
            backend_options: Some(serde_json::json!({"variant": "large-handwritten-german"})),
            ..Default::default()
        };
        let backend = TrocrBackend::default_variant();
        assert!(backend.supports_language_for(&config, "deu"));
        assert!(backend.supports_language_for(&config, "de"));
        assert!(!backend.supports_language_for(&config, "eng"));
        assert_eq!(backend.supported_languages_for(&config), vec!["deu", "de"]);

        let german_backend = TrocrBackend::new(TrocrVariant::LargeHandwrittenGerman);
        assert!(german_backend.supports_language("deu"));
        assert!(!german_backend.supports_language("eng"));
    }

    #[test]
    fn test_parse_options_defaults() {
        let config = OcrConfig::default();
        let options = TrocrBackend::parse_options(&config).unwrap();
        assert_eq!(options.variant, None);
        assert_eq!(options.device, DevicePreference::Auto);
        assert!(!options.full_page);
    }

    #[test]
    fn test_parse_options_full_page_and_german_variant() {
        let config = OcrConfig {
            backend_options: Some(serde_json::json!({
                "variant": "large-handwritten-german",
                "full_page": true
            })),
            ..Default::default()
        };
        let options = TrocrBackend::parse_options(&config).unwrap();
        assert_eq!(options.variant, Some(TrocrVariant::LargeHandwrittenGerman));
        assert!(options.full_page);
    }

    #[test]
    fn test_parse_options_custom_variant() {
        let config = OcrConfig {
            backend_options: Some(serde_json::json!({
                "variant": "large-printed"
            })),
            ..Default::default()
        };
        let options = TrocrBackend::parse_options(&config).unwrap();
        assert_eq!(options.variant, Some(TrocrVariant::LargePrinted));
    }

    #[test]
    fn test_parse_options_custom_device() {
        let config = OcrConfig {
            backend_options: Some(serde_json::json!({
                "device": "cpu"
            })),
            ..Default::default()
        };
        let options = TrocrBackend::parse_options(&config).unwrap();
        assert_eq!(options.device, DevicePreference::Cpu);
    }

    #[test]
    fn test_parse_options_hf_cache_and_revision() {
        let config = OcrConfig {
            backend_options: Some(serde_json::json!({
                "cache_dir": "/tmp/trocr-cache",
                "hf_revision": "trocr-revision"
            })),
            ..Default::default()
        };
        let options = TrocrBackend::parse_options(&config).unwrap();
        assert_eq!(options.cache_dir.as_deref(), Some(Path::new("/tmp/trocr-cache")));
        assert_eq!(options.hf_revision.as_deref(), Some("trocr-revision"));
    }

    #[test]
    fn test_initialize_and_shutdown() {
        let backend = TrocrBackend::default_variant();
        assert!(backend.initialize().is_ok());
        assert!(backend.shutdown().is_ok());
    }

    #[test]
    fn test_engine_pool_key_mapping() {
        let base_printed = variant_discriminant(TrocrVariant::BasePrinted);
        let large_printed = variant_discriminant(TrocrVariant::LargePrinted);
        let base_handwritten = variant_discriminant(TrocrVariant::BaseHandwritten);
        let large_handwritten = variant_discriminant(TrocrVariant::LargeHandwritten);
        let german_handwritten = variant_discriminant(TrocrVariant::LargeHandwrittenGerman);

        assert_eq!(base_printed, 0);
        assert_eq!(large_printed, 1);
        assert_eq!(base_handwritten, 2);
        assert_eq!(large_handwritten, 3);
        assert_eq!(german_handwritten, 4);

        let discriminants = [
            base_printed,
            large_printed,
            base_handwritten,
            large_handwritten,
            german_handwritten,
        ];
        for (i, &d1) in discriminants.iter().enumerate() {
            for (j, &d2) in discriminants.iter().enumerate() {
                if i != j {
                    assert_ne!(d1, d2, "Discriminants for variants {} and {} must be unique", i, j);
                }
            }
        }
    }

    #[tokio::test]
    async fn configured_resize_budget_rejects_png_before_model_initialization() {
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(64, 16)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let backend = TrocrBackend {
            stop_before_model: true,
            ..TrocrBackend::default_variant()
        };
        let mut config = OcrConfig {
            security_limits: Some(SecurityLimits {
                max_content_size: 1 << 20,
                ..Default::default()
            }),
            ..Default::default()
        };
        let error = backend.process_image(png.get_ref(), &config).await.unwrap_err();
        assert!(
            matches!(&error, crate::XbergError::Validation { message, .. }
                if message.contains("64x16") && message.contains("security_limits.max_content_size")),
            "a small valid line must fail the configured resize budget: {error}"
        );

        config.security_limits.as_mut().unwrap().max_content_size = 16 << 20;
        let error = backend.process_image(png.get_ref(), &config).await.unwrap_err();
        assert!(
            matches!(&error, crate::XbergError::Ocr { message, source: None }
                if message == "TrOCR reached model initialization"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn configured_raster_budget_is_checked_before_truncated_pixels() {
        let bmp = crate::extraction::image_decode::bmp_with_declared_dimensions(32, 32);
        let backend = TrocrBackend::new(TrocrVariant::BasePrinted);
        let limit = 1024;
        assert!(bmp.len() < limit);
        let config = OcrConfig {
            security_limits: Some(crate::extractors::security::SecurityLimits {
                max_content_size: limit,
                ..Default::default()
            }),
            ..Default::default()
        };
        let error = backend
            .process_image(&bmp, &config)
            .await
            .expect_err("decoded raster exceeds the budget");
        assert!(
            matches!(&error, crate::XbergError::Validation { message, .. }
            if message.contains("security_limits.max_content_size")),
            "{error}"
        );

        let error = backend
            .process_image(&bmp, &OcrConfig::default())
            .await
            .expect_err("the admitted raster has truncated pixels");
        assert!(
            matches!(&error, crate::XbergError::Ocr { message, source: Some(_) }
            if message.starts_with("TrOCR image decode failed:")),
            "{error}"
        );
    }

    #[tokio::test]
    async fn configured_encoded_budget_rejects_a_file_before_decoding() {
        let temp = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(temp.path(), [0; 64]).unwrap();
        let config = OcrConfig {
            security_limits: Some(crate::extractors::security::SecurityLimits {
                max_content_size: 32,
                ..Default::default()
            }),
            ..Default::default()
        };
        let error = TrocrBackend::new(TrocrVariant::BasePrinted)
            .process_image_file(temp.path(), &config)
            .await
            .expect_err("encoded file exceeds the budget");
        assert!(
            matches!(&error, crate::XbergError::Validation { message, .. }
            if message.contains("encoded image file exceeds security_limits.max_content_size")),
            "{error}"
        );
    }

    fn fixture_bytes(name: &str) -> Vec<u8> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../test_documents/images/{name}"));
        std::fs::read(&path).unwrap_or_else(|e| panic!("failed to read fixture {}: {e}", path.display()))
    }

    /// A whole scanned page (595x842, an A4-shaped raster) must be rejected before TrOCR
    /// wastes a forward pass hallucinating line-shaped text on it.
    ///
    /// This regression-guards the fix for the bug measured against
    /// `test_documents/pdf_scanned/ordinance_2197_scanned.pdf`: `candle-trocr` exited 0 and
    /// emitted 145 bytes of receipt-shaped hallucination (`AMOUNT NAME`, `CASHIER`, ...) for a
    /// 16-page zoning ordinance, because nothing rejected the full-page raster before it was
    /// force-resized to 384x384 and decoded anyway. Before the fix (no `reject_whole_page_input`
    /// call in `process_image`), this assertion fails: `is_err()` is `false` because no check
    /// exists to reject a full-page input.
    #[test]
    fn test_reject_whole_page_input_rejects_full_page_raster() {
        let bytes = fixture_bytes("ocr_test_original.png");
        let dimensions = xberg_candle_ocr::models::image_processor::dimensions(&bytes).unwrap();
        let result = reject_whole_page_input(dimensions);
        assert!(
            result.is_err(),
            "a 595x842 full-page raster must be rejected as line-level TrOCR input, got Ok"
        );
        let message = result.unwrap_err().to_string();
        assert!(
            message.contains("full page"),
            "error message must explain the mismatch, got: {message}"
        );
    }

    /// A genuine single-line crop (800x200, wide and short) must be accepted.
    #[test]
    fn test_reject_whole_page_input_accepts_line_crop() {
        let bytes = fixture_bytes("test_hello_world.png");
        let dimensions = xberg_candle_ocr::models::image_processor::dimensions(&bytes).unwrap();
        let result = reject_whole_page_input(dimensions);
        assert!(
            result.is_ok(),
            "an 800x200 single-line crop must be accepted, got {:?}",
            result.err().map(|e| e.to_string())
        );
    }

    fn synthetic_page_png(width: u32, height: u32, lines: &[(u32, u32, u32, u32)]) -> Vec<u8> {
        let mut image = image::RgbImage::from_pixel(width, height, image::Rgb([255, 255, 255]));
        for &(left, top, line_width, line_height) in lines {
            for y in top..top + line_height {
                for x in left..left + line_width {
                    image.put_pixel(x, y, image::Rgb([0, 0, 0]));
                }
            }
        }
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        png.into_inner()
    }

    #[test]
    fn full_page_recognizes_each_segmented_line_in_reading_order_without_model() {
        let gold = [(10, 20, 120, 18), (30, 60, 80, 22), (5, 120, 150, 25)];
        let bytes = synthetic_page_png(200, 180, &gold);
        let image = image::load_from_memory(&bytes).unwrap();
        let mut crop_dims = Vec::new();
        let mut call = 0usize;

        let segmented = recognize_segmented_page(&image, |crop| {
            crop_dims.push((crop.width(), crop.height()));
            let text = format!("  line {}  ", call + 1);
            call += 1;
            Ok(text)
        })
        .unwrap();

        assert_eq!(segmented.detected_lines, 3, "all three lines must be detected");
        assert_eq!(
            crop_dims,
            vec![(120, 18), (80, 22), (150, 25)],
            "each line crop must reach the recognizer in top-to-bottom order with exact geometry"
        );
        assert_eq!(
            segmented
                .lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>(),
            vec!["line 1", "line 2", "line 3"]
        );
        let regions = segmented
            .lines
            .iter()
            .map(|line| (line.region.left, line.region.top, line.region.width, line.region.height))
            .collect::<Vec<_>>();
        assert_eq!(regions, gold.to_vec());
        assert_eq!(call, 3, "every detected line must be passed to the recognizer");
    }

    #[test]
    fn full_page_blank_page_is_handled_without_calling_recognizer() {
        let bytes = synthetic_page_png(120, 400, &[]);
        let image = image::load_from_memory(&bytes).unwrap();
        let mut calls = 0usize;
        let segmented = recognize_segmented_page(&image, |_| {
            calls += 1;
            Ok("unexpected".to_string())
        })
        .unwrap();
        assert_eq!(segmented.detected_lines, 0);
        assert!(segmented.lines.is_empty());
        assert_eq!(calls, 0, "a no-line page must not invoke TrOCR");

        let document = build_full_page_document(segmented, &bytes, &OcrConfig::default()).unwrap();
        assert!(document.content.is_empty());
        assert!(document.ocr_elements.is_none());
        assert_eq!(document.processing_warnings.len(), 1);
        assert_eq!(document.processing_warnings[0].source, "candle-trocr");
        assert!(
            document.processing_warnings[0].message.contains("no text lines"),
            "blank page warning must name the cause: {}",
            document.processing_warnings[0].message
        );
    }

    #[test]
    fn full_page_document_combines_lines_and_geometry() {
        let gold = [(10, 20, 120, 18), (30, 60, 80, 22)];
        let bytes = synthetic_page_png(200, 120, &gold);
        let segmented = SegmentedPage {
            detected_lines: 2,
            lines: vec![
                RecognizedLine {
                    region: LineRegion {
                        left: 10,
                        top: 20,
                        width: 120,
                        height: 18,
                    },
                    text: "first line".to_string(),
                },
                RecognizedLine {
                    region: LineRegion {
                        left: 30,
                        top: 60,
                        width: 80,
                        height: 22,
                    },
                    text: "second line".to_string(),
                },
            ],
        };

        let document = build_full_page_document(segmented, &bytes, &OcrConfig::default()).unwrap();
        assert_eq!(document.content, "first line\nsecond line");
        assert_eq!(document.mime_type, "text/plain");
        assert!(document.metadata.ocr_used);
        let elements = document.ocr_elements.as_ref().expect("line geometry must be emitted");
        assert_eq!(elements.len(), 2);
        assert_eq!(elements[0].text, "first line");
        assert_eq!(
            elements[0].geometry,
            OcrBoundingGeometry::Rectangle {
                left: 10,
                top: 20,
                width: 120,
                height: 18,
            }
        );
        assert_eq!(elements[0].level, OcrElementLevel::Line);
        assert_eq!(elements[0].confidence.recognition, 0.0);
        assert_eq!(
            elements[0].backend_metadata.get("recognition_confidence_unavailable"),
            Some(&serde_json::json!(true))
        );
        assert_eq!(
            elements[1].geometry,
            OcrBoundingGeometry::Rectangle {
                left: 30,
                top: 60,
                width: 80,
                height: 22,
            }
        );
        assert!(document.processing_warnings.is_empty());
    }

    #[tokio::test]
    async fn full_page_option_admits_tall_page_while_default_rejects_it() {
        let bytes = synthetic_page_png(64, 400, &[(10, 20, 40, 10)]);
        let backend = TrocrBackend {
            stop_before_model: true,
            ..TrocrBackend::default_variant()
        };

        let error = backend.process_image(&bytes, &OcrConfig::default()).await.unwrap_err();
        assert!(
            matches!(&error, crate::XbergError::Validation { message, .. } if message.contains("full page")),
            "default line-only mode must still reject a tall page: {error}"
        );

        let config = OcrConfig {
            backend_options: Some(serde_json::json!({"full_page": true})),
            ..Default::default()
        };
        let error = backend.process_image(&bytes, &config).await.unwrap_err();
        assert!(
            matches!(&error, crate::XbergError::Ocr { message, source: None }
                if message == "TrOCR reached model initialization"),
            "full_page must admit a tall page through to model initialization: {error}"
        );
    }
}

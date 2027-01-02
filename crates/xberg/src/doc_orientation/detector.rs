//! Document orientation detection implementation using PP-LCNet_x1_0_doc_ori.
//!
//! Detects page-level orientation (0°, 90°, 180°, 270°) for scanned documents
//! and images. Runs through the [`crate::inference`] seam, so it works on either
//! engine: the ORT-backed `auto-rotate` feature or the pure-Rust `auto-rotate-tract`
//! variant (no-ORT targets). The model is engine-neutral either way.
//!
//! Used by ALL OCR backends when `auto_rotate` is enabled in `OcrConfig`.
//! More reliable than Tesseract's `DetectOrientationScript` which crashes
//! on raw images without DPI metadata.

#[cfg(all(not(target_arch = "wasm32"), any(feature = "ocr", sceptre_ocr)))]
use std::path::PathBuf;

use image::RgbImage;

use crate::Result;
use crate::error::{ClassifiedFailure, FailureKind, XbergError};
use crate::inference::{InferenceSession, InferenceTensor, default_backend};

use super::types::OrientationResult;

/// HuggingFace repository containing the model. Native-only: WASM resolves weights
/// from caller-supplied bytes (see [`DocOrientationDetector::from_bytes`]), so the
/// download coordinates are not compiled there.
///
/// Only read by `ensure_model`/`with_acceleration`, the native cache-dir resolution
/// path; dead on WASM, which receives model bytes from the caller. ~keep
#[cfg(all(not(target_arch = "wasm32"), any(feature = "ocr", sceptre_ocr)))]
const HF_REPO_ID: &str = crate::models::download::PADDLE_MODELS_REPO_ID;
#[cfg(all(not(target_arch = "wasm32"), any(feature = "ocr", sceptre_ocr)))]
const HF_REPO_REVISION: &str = crate::models::download::PADDLE_MODELS_REVISION;
#[cfg(all(not(target_arch = "wasm32"), any(feature = "ocr", sceptre_ocr)))]
const REMOTE_FILENAME: &str = "v2/classifiers/PP-LCNet_x1_0_doc_ori.onnx";
#[cfg(all(not(target_arch = "wasm32"), any(feature = "ocr", sceptre_ocr)))]
const SHA256: &str = "6b742aebce6f0f7f71f747931ac7becfc7c96c51641e14943b291eeb334e7947";

const INPUT_SIZE: u32 = 224;
const RESIZE_SHORT: u32 = 256;
const ORIENTATION_CROP_COUNT: u64 = 3;
const RGB_BYTES_PER_PIXEL: u64 = 3;
const F32_BYTES: u64 = 4;
const RGB_MEAN: [f32; 3] = [0.485 * 255.0, 0.456 * 255.0, 0.406 * 255.0];
const RGB_NORM: [f32; 3] = [1.0 / (0.229 * 255.0), 1.0 / (0.224 * 255.0), 1.0 / (0.225 * 255.0)];

/// Output labels: index -> degrees.
const ORIENTATION_LABELS: [u32; 4] = [0, 90, 180, 270];

/// PP-LCNet doc_ori outputs ~45% confidence for correct class in a 4-class problem.
/// Uniform baseline is 25%. A threshold of 0.35 provides good discrimination.
pub const MIN_CONFIDENCE: f32 = 0.35;

#[derive(Debug)]
pub(crate) enum OrientationDetectionError {
    Budget(XbergError),
    Backend(XbergError),
}

/// Where a [`DocOrientationDetector`] resolves its ONNX model weights from.
///
/// `CacheDir` downloads (and verifies) the model from Hugging Face Hub via
/// `hf-hub`/`reqwest`, which are native-only — see the target-gated dependency
/// declarations in `Cargo.toml`. `Bytes` is the WASM path: the JS host fetches the
/// weights (never embedded in the `.wasm` binary, since RT-DETR-family assets can
/// run into the hundreds of MB) and hands the already-resolved bytes over.
enum ModelSource {
    // Only constructed by `with_acceleration`, the cache-dir entry point used by the
    // Native OCR backends resolve this model through the Hugging Face cache. WASM
    // callers provide model bytes instead because they do not have that cache. ~keep
    #[cfg(all(not(target_arch = "wasm32"), any(feature = "ocr", sceptre_ocr)))]
    CacheDir(PathBuf),
    Bytes(Vec<u8>),
}

/// Detects document page orientation using the PP-LCNet model.
///
/// Thread-safe: the model runs behind `&self` through the [`crate::inference`]
/// seam, which owns the session synchronization. On native targets the model is
/// downloaded from HuggingFace on first use and cached locally; on `wasm32` it is
/// constructed from bytes supplied by the caller (see [`Self::from_bytes`]).
#[cfg_attr(alef, alef(skip))]
pub struct DocOrientationDetector {
    session: crate::fork_safety::PidLazy<Box<dyn InferenceSession>>,
    source: ModelSource,
    acceleration: Option<crate::core::config::acceleration::AccelerationConfig>,
}

#[cfg(ocr_native)]
tokio::task_local! {
    /// The acceleration of the OCR read in progress: the Tesseract processor, which turns pages,
    /// receives no `OcrConfig`.
    pub(crate) static ORIENTATION_ACCELERATION: Option<crate::core::config::acceleration::AccelerationConfig>;
}

/// The acceleration set for the OCR read in progress, or `None` outside one.
#[cfg(ocr_native)]
pub(crate) fn scoped_orientation_acceleration() -> Option<crate::core::config::acceleration::AccelerationConfig> {
    ORIENTATION_ACCELERATION.try_with(Clone::clone).ok().flatten()
}

#[cfg(ocr_native)]
type DetectorKey = (crate::core::config::acceleration::ExecutionProviderType, u32);

/// Detectors kept resident. The key holds a `device_id` from the extraction config, so an unbounded
/// cache would grow with every value a caller sends.
#[cfg(ocr_native)]
const RESIDENT_DETECTORS: usize = 2;

/// Least recently used first.
#[cfg(ocr_native)]
static TESSERACT_DETECTORS: parking_lot::Mutex<Vec<(DetectorKey, std::sync::Arc<DocOrientationDetector>)>> =
    parking_lot::Mutex::new(Vec::new());

/// Process-global document-orientation classifier (ONNX PP-LCNet) for `accel`, shared by every
/// tesseract-backend auto-rotate call with that acceleration. Session initialization is lazy and
/// internally synchronized; `detect` is thread-safe.
#[cfg(ocr_native)]
pub(crate) fn tesseract_detector(
    accel: Option<&crate::core::config::acceleration::AccelerationConfig>,
) -> std::sync::Arc<DocOrientationDetector> {
    use crate::core::config::acceleration::ExecutionProviderType;

    let mut accel = accel.cloned().unwrap_or_default();
    if !matches!(
        accel.provider,
        ExecutionProviderType::Cuda | ExecutionProviderType::TensorRt
    ) {
        accel.device_id = 0;
    }
    let key = (accel.provider.clone(), accel.device_id);
    resident_detector(&mut TESSERACT_DETECTORS.lock(), key, || {
        std::sync::Arc::new(DocOrientationDetector::with_acceleration(
            crate::doc_orientation::resolve_cache_dir(),
            Some(accel),
        ))
    })
}

/// The detector of `key`, built with `build` when it is not resident, dropping the least recently
/// used one at the bound.
#[cfg(ocr_native)]
fn resident_detector(
    detectors: &mut Vec<(DetectorKey, std::sync::Arc<DocOrientationDetector>)>,
    key: DetectorKey,
    build: impl FnOnce() -> std::sync::Arc<DocOrientationDetector>,
) -> std::sync::Arc<DocOrientationDetector> {
    let detector = match detectors.iter().position(|(resident, _)| *resident == key) {
        Some(index) => detectors.remove(index).1,
        None => build(),
    };
    if detectors.len() == RESIDENT_DETECTORS {
        detectors.remove(0);
    }
    detectors.push((key, std::sync::Arc::clone(&detector)));
    detector
}

/// Make the shared detector of `accel` a stub that counts its runs and fails each one.
#[cfg(all(test, feature = "ocr", not(target_arch = "wasm32")))]
pub(crate) fn install_counting_tesseract_detector(
    accel: &crate::core::config::acceleration::AccelerationConfig,
) -> std::sync::Arc<std::sync::atomic::AtomicUsize> {
    install_stub_tesseract_detector(accel, false)
}

/// [`install_counting_tesseract_detector`] whose stub reports every page as upright.
#[cfg(all(test, feature = "ocr", not(target_arch = "wasm32")))]
pub(crate) fn install_upright_tesseract_detector(
    accel: &crate::core::config::acceleration::AccelerationConfig,
) -> std::sync::Arc<std::sync::atomic::AtomicUsize> {
    install_stub_tesseract_detector(accel, true)
}

#[cfg(all(test, feature = "ocr", not(target_arch = "wasm32")))]
fn install_stub_tesseract_detector(
    accel: &crate::core::config::acceleration::AccelerationConfig,
    upright: bool,
) -> std::sync::Arc<std::sync::atomic::AtomicUsize> {
    struct RunCounter {
        runs: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        upright: bool,
    }

    impl InferenceSession for RunCounter {
        fn run(
            &self,
            _inputs: Vec<(String, InferenceTensor)>,
        ) -> std::result::Result<Vec<(String, InferenceTensor)>, crate::inference::InferenceError> {
            self.runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if self.upright {
                let probabilities = ndarray::arr1(&[1.0_f32, 0.0, 0.0, 0.0]).into_dyn();
                return Ok(vec![("probabilities".to_string(), InferenceTensor::F32(probabilities))]);
            }
            Err(crate::inference::InferenceError::Run("counting stub".to_string()))
        }

        fn input_names(&self) -> &[String] {
            &[]
        }
    }

    let runs = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let detector = DocOrientationDetector::with_session_for_test(
        crate::fork_safety::current_pid(),
        Box::new(RunCounter {
            runs: std::sync::Arc::clone(&runs),
            upright,
        }),
    );
    let key = (accel.provider.clone(), accel.device_id);
    resident_detector(&mut TESSERACT_DETECTORS.lock(), key, || std::sync::Arc::new(detector));
    runs
}

/// Drop the shared tesseract detectors, so the next use builds its session anew.
#[cfg(ocr_native)]
pub(crate) fn clear_tesseract_detectors() {
    TESSERACT_DETECTORS.lock().clear();
}

impl DocOrientationDetector {
    /// Creates a new detector with the given cache directory and acceleration config.
    ///
    /// Not available on `wasm32` — see [`Self::from_bytes`] for the WASM constructor.
    /// Used by native OCR backends that support whole-image automatic rotation. ~keep
    #[cfg(all(not(target_arch = "wasm32"), any(feature = "ocr", sceptre_ocr)))]
    pub(crate) fn with_acceleration(
        cache_dir: PathBuf,
        accel: Option<crate::core::config::acceleration::AccelerationConfig>,
    ) -> Self {
        Self {
            session: crate::fork_safety::PidLazy::new(),
            source: ModelSource::CacheDir(cache_dir),
            acceleration: accel,
        }
    }

    /// Creates a new detector from already-resolved ONNX model bytes.
    ///
    /// The byte-buffer entry point (used on WASM, where there is no filesystem
    /// cache or HTTP download): the caller fetches the weights and hands over the
    /// bytes, which flow straight through to the [`crate::inference`] seam's
    /// `load_from_memory` — no filesystem path or HTTP download involved.
    pub fn from_bytes(
        model_bytes: Vec<u8>,
        accel: Option<crate::core::config::acceleration::AccelerationConfig>,
    ) -> Self {
        Self {
            session: crate::fork_safety::PidLazy::new(),
            source: ModelSource::Bytes(model_bytes),
            acceleration: accel,
        }
    }

    /// Decode `image_bytes` and detect the document page orientation.
    ///
    /// A convenience wrapper over [`Self::detect`] for callers that hold encoded
    /// image bytes (PNG/JPEG/…) rather than a decoded [`RgbImage`] — notably the
    /// WASM bridge, which receives image bytes from JS.
    pub fn detect_image_bytes(&self, image_bytes: &[u8]) -> Result<OrientationResult> {
        let image = crate::extraction::image_decode::decode_standard_rgb8_with_default_security_limits(image_bytes)
            .map_err(|error| XbergError::Ocr {
                message: format!("Failed to decode image for orientation detection: {error}"),
                source: Some(Box::new(error)),
            })?;
        self.detect(&image)
    }

    /// Detect document page orientation.
    ///
    /// Returns the detected orientation (0°, 90°, 180°, 270°) and confidence.
    /// Thread-safe: can be called concurrently from multiple pages.
    pub(crate) fn detect(&self, image: &RgbImage) -> Result<OrientationResult> {
        self.detect_with_security_limits(image, &crate::security::SecurityLimits::default())
            .map_err(|error| match error {
                OrientationDetectionError::Budget(error) | OrientationDetectionError::Backend(error) => error,
            })
    }

    pub(crate) fn detect_with_security_limits(
        &self,
        image: &RgbImage,
        security_limits: &crate::security::SecurityLimits,
    ) -> std::result::Result<OrientationResult, OrientationDetectionError> {
        validate_orientation_peak(image, security_limits).map_err(OrientationDetectionError::Budget)?;
        let session = self.get_or_init_session().map_err(OrientationDetectionError::Backend)?;
        let [center, start, end] = preprocess_crops(image, security_limits)?;
        let mut best_result = infer_orientation(session, &center).map_err(OrientationDetectionError::Backend)?;
        if best_result.confidence >= MIN_CONFIDENCE {
            return Ok(best_result);
        }

        for edge_crop in [&start, &end] {
            let result = infer_orientation(session, edge_crop).map_err(OrientationDetectionError::Backend)?;
            if result.confidence > best_result.confidence {
                best_result = result;
            }
        }

        Ok(best_result)
    }

    /// Load the model through the loader an explicit `auto_rotate: true` run uses, which fetches a
    /// missing model with its pinned revision and checksum and honours the offline setting. A failure
    /// is logged with the model name and returns `false`, so the caller reads the page as it is. ~keep
    #[cfg(all(feature = "ocr", feature = "pdf", not(target_arch = "wasm32")))]
    pub(crate) fn prepare_fetching(&self) -> bool {
        match self.get_or_init_session() {
            Ok(_) => true,
            Err(error) => {
                // Keep the words "Page orientation model": log checks outside this crate search for them. ~keep
                tracing::warn!(
                    "Page orientation model {REMOTE_FILENAME} is not available; \
                     turned pages are read as they are: {error}"
                );
                false
            }
        }
    }

    fn load_model_from_bytes(&self, bytes: &[u8]) -> Result<Box<dyn InferenceSession>> {
        default_backend()
            .load_from_memory(bytes, self.acceleration.as_ref())
            .map_err(|error| model_load_error(&error))
    }

    #[cfg(all(not(target_arch = "wasm32"), any(feature = "ocr", sceptre_ocr)))]
    fn load_model(&self, path: &std::path::Path) -> Result<Box<dyn InferenceSession>> {
        default_backend()
            .load(path, self.acceleration.as_ref())
            .map_err(|error| model_load_error(&error))
    }

    /// Resolve the verified ONNX model directly from the Hugging Face cache.
    ///
    /// Not available on `wasm32` — see [`ModelSource::Bytes`]. Only called from the
    /// `ModelSource::CacheDir` arm of `get_or_init_session`, gated the same way. ~keep
    #[cfg(all(not(target_arch = "wasm32"), any(feature = "ocr", sceptre_ocr)))]
    fn ensure_model(cache_dir: &std::path::Path) -> Result<PathBuf> {
        crate::models::download::hf_resolve_file(
            HF_REPO_ID,
            REMOTE_FILENAME,
            Some(HF_REPO_REVISION),
            Some(cache_dir),
            Some(SHA256),
        )
        .map_err(|e| XbergError::model_load("auto-rotate", e.to_string()))
    }

    /// Get or initialize the inference session.
    ///
    /// The session (optimization level, thread budget, execution-provider
    /// selection, and CPU fallback) is built by the [`crate::inference`] seam. A pid-aware
    /// build gate keeps the lock off an inherited parent thread and stamps the session owner when
    /// initialization actually runs.
    fn get_or_init_session(&self) -> Result<&dyn InferenceSession> {
        let session = self
            .session
            .get_or_try_init(|| -> crate::Result<Box<dyn InferenceSession>> {
                let session = match &self.source {
                    #[cfg(all(not(target_arch = "wasm32"), any(feature = "ocr", sceptre_ocr)))]
                    ModelSource::CacheDir(cache_dir) => {
                        let model_path = Self::ensure_model(cache_dir)?;
                        self.load_model(&model_path)?
                    }
                    ModelSource::Bytes(model_bytes) => self.load_model_from_bytes(model_bytes)?,
                };

                tracing::info!("Doc orientation model loaded");
                Ok(session)
            })?;
        Ok(session.as_ref())
    }

    #[cfg(test)]
    pub(crate) fn with_session_for_test(owner_pid: u32, session: Box<dyn InferenceSession>) -> Self {
        Self {
            session: crate::fork_safety::PidLazy::with_value_for_test(owner_pid, session),
            source: ModelSource::Bytes(Vec::new()),
            acceleration: None,
        }
    }
}

fn model_load_error(error: &dyn std::fmt::Display) -> XbergError {
    let message = format!("Failed to load doc_ori model: {error}");
    let cause = ClassifiedFailure::new(FailureKind::ModelLoad, message.clone(), None);
    XbergError::Ocr {
        message,
        source: Some(Box::new(cause)),
    }
}

fn validate_orientation_peak(image: &RgbImage, security_limits: &crate::security::SecurityLimits) -> Result<()> {
    let (width, height) = image.dimensions();
    validate_orientation_peak_dimensions(width, height, security_limits)
}

fn validate_orientation_peak_dimensions(
    width: u32,
    height: u32,
    security_limits: &crate::security::SecurityLimits,
) -> Result<()> {
    let (resized_width, resized_height) = orientation_resize_dimensions(width, height)?;
    let current = crate::extraction::image_decode::decoded_byte_count(width, height, RGB_BYTES_PER_PIXEL)?;
    let resized =
        crate::extraction::image_decode::decoded_byte_count(resized_width, resized_height, RGB_BYTES_PER_PIXEL)?;
    let crops = crate::extraction::image_decode::decoded_byte_count(INPUT_SIZE, INPUT_SIZE, RGB_BYTES_PER_PIXEL)?
        .checked_mul(ORIENTATION_CROP_COUNT)
        .ok_or_else(|| crate::extraction::image_decode::image_dimension_error(width, height, u64::MAX, u64::MAX))?;
    let tensor =
        crate::extraction::image_decode::decoded_byte_count(INPUT_SIZE, INPUT_SIZE, RGB_BYTES_PER_PIXEL * F32_BYTES)?;
    let preprocessing = resized
        .checked_add(crops)
        .ok_or_else(|| crate::extraction::image_decode::image_dimension_error(width, height, u64::MAX, u64::MAX))?;
    let inference = crops
        .checked_add(tensor)
        .ok_or_else(|| crate::extraction::image_decode::image_dimension_error(width, height, u64::MAX, u64::MAX))?;
    // fast_image_resize's U8x3 convolution keeps a vertical-pass pixel buffer
    // alongside the source and destination. Its width is at most the source
    // width and it reserves one extra pixel for alignment. The buffer is gone
    // before crops are allocated. Coefficient tables are not pixel buffers.
    let vertical = crate::extraction::image_decode::decoded_byte_count(width, resized_height, RGB_BYTES_PER_PIXEL)?
        .checked_add(RGB_BYTES_PER_PIXEL)
        .ok_or_else(|| crate::extraction::image_decode::image_dimension_error(width, height, u64::MAX, u64::MAX))?;
    let resize = resized
        .checked_add(vertical)
        .ok_or_else(|| crate::extraction::image_decode::image_dimension_error(width, height, u64::MAX, u64::MAX))?;
    crate::extraction::image_decode::validate_image_live_bytes(
        width,
        height,
        current,
        resize.max(preprocessing).max(inference),
        security_limits,
    )
}

fn validate_orientation_reference_resize(
    width: u32,
    height: u32,
    resized_width: u32,
    resized_height: u32,
    security_limits: &crate::security::SecurityLimits,
) -> Result<()> {
    // image's triangle fallback first allocates a width × resized_height
    // Rgba32F image, then the RGB destination while that image remains live.
    let current = crate::extraction::image_decode::decoded_byte_count(width, height, RGB_BYTES_PER_PIXEL)?;
    let intermediate = crate::extraction::image_decode::decoded_byte_count(width, resized_height, 4 * F32_BYTES)?;
    let destination =
        crate::extraction::image_decode::decoded_byte_count(resized_width, resized_height, RGB_BYTES_PER_PIXEL)?;
    let additional = intermediate
        .checked_add(destination)
        .ok_or_else(|| crate::extraction::image_decode::image_dimension_error(width, height, u64::MAX, u64::MAX))?;
    crate::extraction::image_decode::validate_image_live_bytes(width, height, current, additional, security_limits)
}

fn orientation_resize_dimensions(width: u32, height: u32) -> Result<(u32, u32)> {
    if width == 0 || height == 0 {
        return Err(crate::extraction::image_decode::image_dimension_error(
            width, height, 0, 0,
        ));
    }
    let (short, long) = if width < height {
        (width, height)
    } else {
        (height, width)
    };
    let resized_long = u64::from(long)
        .checked_mul(u64::from(RESIZE_SHORT))
        .and_then(|scaled| scaled.checked_add(u64::from(short) / 2))
        .map(|rounded| rounded / u64::from(short))
        .and_then(|value| u32::try_from(value).ok())
        .ok_or_else(|| crate::extraction::image_decode::image_dimension_error(width, height, u64::MAX, u64::MAX))?;
    Ok(if width < height {
        (RESIZE_SHORT, resized_long)
    } else {
        (resized_long, RESIZE_SHORT)
    })
}

fn infer_orientation(session: &dyn InferenceSession, image: &RgbImage) -> Result<OrientationResult> {
    let input_tensor = normalize(image);

    let input_name = session
        .input_names()
        .first()
        .cloned()
        .unwrap_or_else(|| "x".to_string());
    let outputs = session
        .run(vec![(input_name, InferenceTensor::F32(input_tensor.into_dyn()))])
        .map_err(|e| XbergError::Ocr {
            message: format!("Doc orientation inference failed: {e}"),
            source: None,
        })?;

    let (_, output_value) = outputs.first().ok_or_else(|| XbergError::Ocr {
        message: "No output from doc orientation model".to_string(),
        source: None,
    })?;

    let probabilities: Vec<f32> = output_value
        .as_f32()
        .ok_or_else(|| XbergError::Ocr {
            message: "doc orientation output is not an f32 tensor".to_string(),
            source: None,
        })?
        .iter()
        .copied()
        .collect();

    orientation_from_probabilities(&probabilities)
}

/// Resolve the model cache directory for the auto-rotate model.
///
/// The folder that `XBERG_OCR_MODEL_CACHE_DIR` names is used only when it holds the model with the
/// pinned checksum. Otherwise this is the standard Hugging Face cache, so an OCR folder with no
/// model or a damaged one hides no good copy and stops no download. On Unix the load that follows
/// reuses the checksum of a file that did not change.
///
/// Not available on `wasm32` — there is no Hugging Face cache on that target.
/// Used by native OCR backends that support whole-image automatic rotation. ~keep
#[cfg(all(not(target_arch = "wasm32"), any(feature = "ocr", sceptre_ocr)))]
pub(crate) fn resolve_cache_dir() -> PathBuf {
    crate::cache_dir::ocr_model_cache_override(None)
        .ok()
        .flatten()
        .filter(|folder| {
            crate::models::download::hf_folder_holds_verified(
                folder,
                HF_REPO_ID,
                REMOTE_FILENAME,
                HF_REPO_REVISION,
                SHA256,
            )
        })
        .unwrap_or_else(hf_hub::resolve_cache_dir)
}

/// Whether the classifier is cached under `cache_dir`. Reads no network.
#[cfg(all(not(target_arch = "wasm32"), any(feature = "ocr", sceptre_ocr)))]
pub(crate) fn model_cached(cache_dir: &std::path::Path) -> Result<bool> {
    crate::models::download::hf_files_cached(HF_REPO_ID, &[REMOTE_FILENAME], Some(HF_REPO_REVISION), Some(cache_dir))
        .map_err(|e| XbergError::model_load("auto-rotate", e.to_string()))
}

/// Put a stand-in for the classifier under `cache_dir`. An intact one passes the checksum in this
/// process; a damaged one fails it. ~keep
#[cfg(all(test, not(target_arch = "wasm32"), any(feature = "ocr", sceptre_ocr)))]
pub(crate) fn write_stand_in_model(cache_dir: &std::path::Path, intact: bool) {
    let model = cache_dir
        .join(format!("models--{}", HF_REPO_ID.replace('/', "--")))
        .join("snapshots")
        .join(HF_REPO_REVISION)
        .join(REMOTE_FILENAME);
    std::fs::create_dir_all(model.parent().unwrap()).unwrap();
    std::fs::write(&model, b"stand-in orientation model").unwrap();
    if intact {
        crate::models::download::accept_checksum_for_test(&model, SHA256);
    }
}

/// Apply PP-LCNet's resize-short transform and return center/start/end crops.
///
/// The center crop is the model's official preprocessing path. Edge crops are low-confidence
/// fallbacks for sparse pages whose text lies outside the center crop. ~keep
fn preprocess_crops(
    image: &RgbImage,
    security_limits: &crate::security::SecurityLimits,
) -> std::result::Result<[RgbImage; 3], OrientationDetectionError> {
    let (width, height) = image.dimensions();
    let (resized_width, resized_height) =
        orientation_resize_dimensions(width, height).map_err(OrientationDetectionError::Backend)?;
    let resized = match crate::image::resize::try_resize_rgb_triangle(image, resized_width, resized_height) {
        Some(resized) => resized,
        None => {
            // The failed fast attempt has released its destination and scratch.
            validate_orientation_reference_resize(width, height, resized_width, resized_height, security_limits)
                .map_err(OrientationDetectionError::Budget)?;
            crate::image::resize::reference_triangle_resize(image, resized_width, resized_height)
        }
    };

    if resized_width >= resized_height {
        let cross_axis_offset = (resized_height - INPUT_SIZE) / 2;
        let end_offset = resized_width - INPUT_SIZE;
        let center_offset = end_offset / 2;
        Ok([center_offset, 0, end_offset]
            .map(|x| image::imageops::crop_imm(&resized, x, cross_axis_offset, INPUT_SIZE, INPUT_SIZE).to_image()))
    } else {
        let cross_axis_offset = (resized_width - INPUT_SIZE) / 2;
        let end_offset = resized_height - INPUT_SIZE;
        let center_offset = end_offset / 2;
        Ok([center_offset, 0, end_offset]
            .map(|y| image::imageops::crop_imm(&resized, cross_axis_offset, y, INPUT_SIZE, INPUT_SIZE).to_image()))
    }
}

/// Normalize RGB pixels to a `[1, 3, H, W]` tensor with ImageNet mean/std.
fn normalize(image: &RgbImage) -> ndarray::Array4<f32> {
    let (w, h) = (image.width() as usize, image.height() as usize);
    let mut tensor = ndarray::Array4::<f32>::zeros((1, 3, h, w));

    for y in 0..h {
        for x in 0..w {
            let pixel = image.get_pixel(x as u32, y as u32);
            for channel in 0..3 {
                tensor[[0, channel, y, x]] = (pixel[channel] as f32 - RGB_MEAN[channel]) * RGB_NORM[channel];
            }
        }
    }

    tensor
}

/// The exported ONNX graph ends in `Softmax`, so its values are already probabilities. ~keep
fn orientation_from_probabilities(probabilities: &[f32]) -> Result<OrientationResult> {
    if probabilities.len() != ORIENTATION_LABELS.len() {
        return Err(XbergError::Ocr {
            message: format!(
                "Doc orientation model returned {} probabilities; expected {}",
                probabilities.len(),
                ORIENTATION_LABELS.len()
            ),
            source: None,
        });
    }
    if probabilities
        .iter()
        .any(|probability| !probability.is_finite() || !(0.0..=1.0).contains(probability))
    {
        return Err(XbergError::Ocr {
            message: "Doc orientation model returned invalid probabilities".to_string(),
            source: None,
        });
    }
    let probability_sum: f32 = probabilities.iter().sum();
    if (probability_sum - 1.0).abs() > 0.01 {
        return Err(XbergError::Ocr {
            message: format!(
                "Doc orientation model probabilities sum to {probability_sum:.4}; expected approximately 1.0"
            ),
            source: None,
        });
    }

    let (best_idx, &best_probability) = probabilities
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| crate::utils::cmp_nan_lowest(**a, **b))
        .unwrap_or((0, &0.0));

    Ok(OrientationResult {
        degrees: ORIENTATION_LABELS.get(best_idx).copied().unwrap_or(0),
        confidence: best_probability,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(paddle_ocr, not(target_arch = "wasm32"), any(feature = "ocr", sceptre_ocr)))]
    const OFFLINE_CACHE_ROOT: &str = "XBERG_DOC_ORI_OFFLINE_CACHE_ROOT";

    #[cfg(all(paddle_ocr, not(target_arch = "wasm32"), any(feature = "ocr", sceptre_ocr)))]
    #[test]
    fn should_read_the_orientation_model_where_the_model_manifest_writes_it() {
        let cache = tempfile::TempDir::new().unwrap();
        let manager = crate::paddle_ocr::ModelManager::new(cache.path().to_path_buf());
        let entry = crate::paddle_ocr::ModelManager::manifest()
            .into_iter()
            .find(|entry| entry.relative_path == REMOTE_FILENAME)
            .expect("the manifest lists the orientation model");
        assert_eq!(entry.sha256, SHA256);

        let written = manager.manifest_cache_path(&entry.relative_path);
        std::fs::create_dir_all(written.parent().unwrap()).unwrap();
        std::fs::write(&written, b"cached orientation model").unwrap();

        crate::utils::test_support::run_child_test(
            "doc_orientation::detector::tests::orientation_fetch_finds_the_manifest_file_child",
            OFFLINE_CACHE_ROOT,
            cache.path(),
            |command| {
                command.env("HF_HUB_OFFLINE", "1").env_remove("HUGGINGFACE_HUB_OFFLINE");
            },
        );
    }

    /// Runs the detector's own `ensure_model`, offline, against a cache that holds a stand-in file at
    /// the manifest path. A lookup at the manifest's revision finds the file and rejects its content;
    /// a lookup at any other revision finds nothing. ~keep
    #[cfg(all(paddle_ocr, not(target_arch = "wasm32"), any(feature = "ocr", sceptre_ocr)))]
    #[test]
    #[ignore = "run in an isolated subprocess by should_read_the_orientation_model_where_the_model_manifest_writes_it"]
    fn orientation_fetch_finds_the_manifest_file_child() {
        let Some(cache) = crate::utils::test_support::child_test_root(OFFLINE_CACHE_ROOT) else {
            return;
        };
        let revision = crate::paddle_ocr::ModelManager::pinned_revision();

        let empty = tempfile::TempDir::new().unwrap();
        let miss = DocOrientationDetector::ensure_model(empty.path())
            .unwrap_err()
            .to_string();
        assert!(miss.contains("not available in the local cache"), "{miss}");
        assert!(
            miss.contains(&format!("@{revision}")),
            "the fetch asks for another revision: {miss}"
        );

        let hit = DocOrientationDetector::ensure_model(&cache).unwrap_err().to_string();
        assert!(hit.contains("failed checksum verification"), "{hit}");
        assert!(hit.contains(&format!("@{revision}")), "{hit}");
    }

    #[cfg(all(not(target_arch = "wasm32"), any(feature = "ocr", sceptre_ocr)))]
    const OCR_FOLDER_ROOT: &str = "XBERG_DOC_ORI_OCR_FOLDER_ROOT";

    /// Run `child` offline with an OCR model folder and a separate Hugging Face cache under one root.
    #[cfg(all(not(target_arch = "wasm32"), any(feature = "ocr", sceptre_ocr)))]
    fn run_with_ocr_folder(child: &str) {
        let root = tempfile::TempDir::new().unwrap();
        let ocr_folder = root.path().join("ocr-models");
        std::fs::create_dir_all(&ocr_folder).unwrap();

        crate::utils::test_support::run_child_test(
            &format!("doc_orientation::detector::tests::{child}"),
            OCR_FOLDER_ROOT,
            root.path(),
            |command| {
                command
                    .env(crate::cache_dir::OCR_MODEL_CACHE_DIR_ENV, &ocr_folder)
                    .env("HF_HUB_CACHE", root.path().join("hub"))
                    .env("HF_HUB_OFFLINE", "1")
                    .env_remove("HUGGINGFACE_HUB_OFFLINE")
                    .env_remove(crate::cache_dir::MODEL_PATH_ENV);
            },
        );
    }

    /// The lookup, the detector that a Tesseract run uses and the offline load agree on `folder`.
    #[cfg(all(not(target_arch = "wasm32"), any(feature = "ocr", sceptre_ocr)))]
    fn assert_model_comes_from(folder: &std::path::Path) {
        assert_eq!(resolve_cache_dir(), folder);
        #[cfg(ocr_native)]
        assert!(matches!(&tesseract_detector(None).source, ModelSource::CacheDir(used) if used == folder));
        DocOrientationDetector::ensure_model(folder).unwrap();
    }

    #[cfg(all(not(target_arch = "wasm32"), any(feature = "ocr", sceptre_ocr)))]
    #[test]
    fn the_orientation_model_is_read_from_the_ocr_model_folder() {
        run_with_ocr_folder("orientation_model_in_the_ocr_folder_child");
    }

    #[cfg(all(not(target_arch = "wasm32"), any(feature = "ocr", sceptre_ocr)))]
    #[test]
    #[ignore = "run in an isolated subprocess by the_orientation_model_is_read_from_the_ocr_model_folder"]
    fn orientation_model_in_the_ocr_folder_child() {
        let Some(root) = crate::utils::test_support::child_test_root(OCR_FOLDER_ROOT) else {
            return;
        };
        write_stand_in_model(&root.join("ocr-models"), true);

        assert_model_comes_from(&root.join("ocr-models"));
    }

    #[cfg(all(not(target_arch = "wasm32"), any(feature = "ocr", sceptre_ocr)))]
    #[test]
    fn a_damaged_model_in_the_ocr_folder_does_not_hide_a_good_one() {
        run_with_ocr_folder("damaged_model_in_the_ocr_folder_child");
    }

    #[cfg(all(not(target_arch = "wasm32"), any(feature = "ocr", sceptre_ocr)))]
    #[test]
    #[ignore = "run in an isolated subprocess by a_damaged_model_in_the_ocr_folder_does_not_hide_a_good_one"]
    fn damaged_model_in_the_ocr_folder_child() {
        let Some(root) = crate::utils::test_support::child_test_root(OCR_FOLDER_ROOT) else {
            return;
        };
        write_stand_in_model(&root.join("ocr-models"), false);
        write_stand_in_model(&root.join("hub"), true);

        assert_model_comes_from(&root.join("hub"));
    }

    #[cfg(all(not(target_arch = "wasm32"), any(feature = "ocr", sceptre_ocr)))]
    #[test]
    fn an_ocr_folder_without_the_model_keeps_the_hugging_face_cache() {
        run_with_ocr_folder("orientation_model_missing_from_the_ocr_folder_child");
    }

    #[cfg(all(not(target_arch = "wasm32"), any(feature = "ocr", sceptre_ocr)))]
    #[test]
    #[ignore = "run in an isolated subprocess by an_ocr_folder_without_the_model_keeps_the_hugging_face_cache"]
    fn orientation_model_missing_from_the_ocr_folder_child() {
        let Some(root) = crate::utils::test_support::child_test_root(OCR_FOLDER_ROOT) else {
            return;
        };

        write_stand_in_model(&root.join("hub"), true);

        assert_model_comes_from(&root.join("hub"));
    }

    #[cfg(all(feature = "ocr", feature = "pdf", not(target_arch = "wasm32")))]
    #[test]
    fn the_warning_for_a_missing_model_keeps_its_first_words() {
        run_with_ocr_folder("missing_model_warning_child");
    }

    /// Log checks outside this crate search for these words. ~keep
    #[cfg(all(feature = "ocr", feature = "pdf", not(target_arch = "wasm32")))]
    #[test]
    #[ignore = "run in an isolated subprocess by the_warning_for_a_missing_model_keeps_its_first_words"]
    fn missing_model_warning_child() {
        let Some(root) = crate::utils::test_support::child_test_root(OCR_FOLDER_ROOT) else {
            return;
        };
        let log = root.join("log");
        let subscriber = tracing_subscriber::fmt()
            .with_writer(std::sync::Mutex::new(std::fs::File::create(&log).unwrap()))
            .finish();

        let detector = DocOrientationDetector::with_acceleration(resolve_cache_dir(), None);
        assert!(!tracing::subscriber::with_default(subscriber, || detector.prepare_fetching()));

        let log = std::fs::read_to_string(log).unwrap();
        assert!(log.contains("Page orientation model "), "{log}");
    }

    #[cfg(any(inference_ort, feature = "tract"))]
    #[test]
    fn failure_kind_of_an_unloadable_orientation_model_is_model_load() {
        let detector = DocOrientationDetector::from_bytes(b"not an ONNX model".to_vec(), None);

        let error = detector.detect(&RgbImage::new(32, 32)).unwrap_err();

        assert_eq!(error.failure_kind(), Some(FailureKind::ModelLoad), "{error:?}");
    }

    struct CountingSession {
        drops: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }

    impl InferenceSession for CountingSession {
        fn run(
            &self,
            _inputs: Vec<(String, InferenceTensor)>,
        ) -> std::result::Result<Vec<(String, InferenceTensor)>, crate::inference::InferenceError> {
            Err(crate::inference::InferenceError::Run("counting stub".to_string()))
        }

        fn input_names(&self) -> &[String] {
            &[]
        }
    }

    impl Drop for CountingSession {
        fn drop(&mut self) {
            self.drops.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    #[test]
    fn detector_leaks_a_session_initialized_by_another_process_and_drops_its_own() {
        let drops = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let foreign = crate::fork_safety::current_pid().wrapping_add(1);
        let before = crate::fork_safety::leaked_drop_count();
        let detector =
            DocOrientationDetector::with_session_for_test(foreign, Box::new(CountingSession { drops: drops.clone() }));
        drop(detector);
        assert_eq!(drops.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(crate::fork_safety::leaked_drop_count(), before + 1);

        let own = DocOrientationDetector::with_session_for_test(
            crate::fork_safety::current_pid(),
            Box::new(CountingSession { drops: drops.clone() }),
        );
        drop(own);
        assert_eq!(drops.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[cfg(all(unix, not(target_arch = "wasm32")))]
    #[test]
    fn a_real_fork_child_drops_an_inherited_detector_without_destroying_its_session() {
        let drops = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut detector = Some(DocOrientationDetector::with_session_for_test(
            crate::fork_safety::current_pid(),
            Box::new(CountingSession { drops: drops.clone() }),
        ));
        let code = crate::fork_safety::run_forked(|| {
            drop(detector.take());
            if drops.load(std::sync::atomic::Ordering::SeqCst) == 0 {
                0
            } else {
                1
            }
        });
        assert_eq!(code, 0, "child must leak the inherited detector session");
        assert_eq!(drops.load(std::sync::atomic::Ordering::SeqCst), 0);
        drop(detector);
        assert_eq!(
            drops.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "parent-owned detector session still drops"
        );
    }

    #[test]
    fn should_offer_edge_crops_for_sparse_portrait_page() {
        let mut image = RgbImage::from_pixel(20, 100, image::Rgb([0, 255, 0]));
        for y in 0..10 {
            for x in 0..image.width() {
                image.put_pixel(x, y, image::Rgb([255, 0, 0]));
                image.put_pixel(x, image.height() - 1 - y, image::Rgb([0, 0, 255]));
            }
        }

        let [center, start, end] = preprocess_crops(&image, &Default::default()).expect("valid crop dimensions");

        assert_eq!(center.dimensions(), (INPUT_SIZE, INPUT_SIZE));
        assert_eq!(
            *center.get_pixel(INPUT_SIZE / 2, INPUT_SIZE / 2),
            image::Rgb([0, 255, 0])
        );
        assert_eq!(*start.get_pixel(INPUT_SIZE / 2, 0), image::Rgb([255, 0, 0]));
        assert_eq!(*end.get_pixel(INPUT_SIZE / 2, INPUT_SIZE - 1), image::Rgb([0, 0, 255]));
    }

    #[test]
    fn should_reject_extreme_aspect_resize_before_orientation_allocation() {
        let image = RgbImage::from_pixel(1, 10_000, image::Rgb([255, 255, 255]));

        let error = validate_orientation_peak(&image, &crate::security::SecurityLimits::default())
            .expect_err("resize-short expansion must be bounded before allocation");

        assert!(matches!(error, XbergError::Validation { .. }));
    }

    #[test]
    fn orientation_budget_counts_live_resize_pixels() {
        // 6400² RGB source, 256² RGB destination, and the vertical-pass
        // RGB buffer with its one-pixel alignment gap coexist during resize.
        let limits = crate::security::SecurityLimits {
            max_content_size: 124_000_000,
            ..Default::default()
        };
        assert!(matches!(
            validate_orientation_peak_dimensions(6400, 6400, &limits),
            Err(XbergError::Validation { .. })
        ));
        let limits = crate::security::SecurityLimits {
            max_content_size: 127_991_811,
            ..Default::default()
        };
        assert!(validate_orientation_peak_dimensions(6400, 6400, &limits).is_ok());
        // The reference path uses an RGBA f32 intermediate and must be
        // checked separately, only when the fast resize has failed.
        assert!(matches!(
            validate_orientation_reference_resize(6400, 6400, 256, 256, &limits),
            Err(XbergError::Validation { .. })
        ));
    }

    #[test]
    fn orientation_budget_is_classified_before_loading_the_model() {
        let detector = DocOrientationDetector::from_bytes(Vec::new(), None);
        let image = RgbImage::new(3, 2);
        let limits = crate::security::SecurityLimits {
            max_content_size: image.as_raw().len(),
            ..Default::default()
        };
        assert!(matches!(
            detector.detect_with_security_limits(&image, &limits),
            Err(OrientationDetectionError::Budget(XbergError::Validation { .. }))
        ));
    }

    #[test]
    fn should_normalize_channels_in_rgb_order() {
        let image = RgbImage::from_pixel(1, 1, image::Rgb([255, 0, 128]));

        let tensor = normalize(&image);

        let expected_red = 2.248_908_3;
        let expected_green = -2.035_714_4;
        let expected_blue = 0.426_492_36;
        const NORMALIZATION_TEST_TOLERANCE: f32 = 1e-6;
        assert!((tensor[[0, 0, 0, 0]] - expected_red).abs() < NORMALIZATION_TEST_TOLERANCE);
        assert!((tensor[[0, 1, 0, 0]] - expected_green).abs() < NORMALIZATION_TEST_TOLERANCE);
        assert!((tensor[[0, 2, 0, 0]] - expected_blue).abs() < NORMALIZATION_TEST_TOLERANCE);
    }

    #[test]
    fn should_use_model_probability_as_confidence() {
        let result = orientation_from_probabilities(&[0.02, 0.03, 0.92, 0.03])
            .expect("valid model probabilities must be accepted");

        assert_eq!(result.degrees, 180);
        assert_eq!(result.confidence, 0.92);
    }

    #[test]
    fn should_reject_invalid_model_probabilities() {
        for probabilities in [vec![0.5, 0.5], vec![f32::NAN, 0.0, 0.0, 1.0], vec![0.5, 0.5, 0.5, 0.5]] {
            assert!(orientation_from_probabilities(&probabilities).is_err());
        }
    }

    #[test]
    fn should_reject_oversized_declared_dimensions_before_orientation_inference() {
        let detector = DocOrientationDetector::from_bytes(Vec::new(), None);
        let bytes = crate::extraction::image_decode::bmp_with_declared_dimensions(6000, 6000);

        let error = detector
            .detect_image_bytes(&bytes)
            .expect_err("orientation decode must reject the image before loading the model");

        assert!(matches!(error, XbergError::Ocr { .. }));
        assert!(error.to_string().contains("6000x6000"));
        assert!(error.to_string().contains("security_limits.max_content_size"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    #[ignore = "requires the document-orientation ONNX model"]
    fn should_detect_each_quarter_turn_of_portrait_document() {
        let model_path = std::env::var_os("XBERG_DOC_ORIENTATION_MODEL")
            .expect("XBERG_DOC_ORIENTATION_MODEL must point to the ONNX model");
        let model_bytes = std::fs::read(model_path).expect("orientation model must be readable");
        let fixture_path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test_documents/images/ocr_test_original.png");
        let original = image::open(fixture_path)
            .expect("orientation fixture must exist")
            .to_rgb8();
        let detector = DocOrientationDetector::from_bytes(model_bytes, None);
        let cases = [
            (0, original.clone()),
            (90, image::imageops::rotate90(&original)),
            (180, image::imageops::rotate180(&original)),
            (270, image::imageops::rotate270(&original)),
        ];

        for (expected_degrees, image) in cases {
            let result = detector.detect(&image).expect("orientation inference must succeed");
            assert_eq!(result.degrees, expected_degrees);
            assert!(
                result.confidence > MIN_CONFIDENCE,
                "expected confidence above {MIN_CONFIDENCE}, got {} for {expected_degrees}°",
                result.confidence
            );
        }
    }

    #[cfg(ocr_native)]
    #[test]
    #[serial_test::serial]
    fn shared_detectors_are_kept_per_acceleration() {
        use crate::core::config::acceleration::{AccelerationConfig, ExecutionProviderType};
        use std::sync::Arc;

        let cpu = AccelerationConfig {
            provider: ExecutionProviderType::Cpu,
            device_id: 0,
        };
        let cpu_other_device = AccelerationConfig {
            device_id: 1,
            ..cpu.clone()
        };
        let cuda = AccelerationConfig {
            provider: ExecutionProviderType::Cuda,
            device_id: 0,
        };

        let first = tesseract_detector(Some(&cpu));

        assert!(Arc::ptr_eq(&first, &tesseract_detector(Some(&cpu_other_device))));
        assert!(!Arc::ptr_eq(&first, &tesseract_detector(Some(&cuda))));
        assert!(!Arc::ptr_eq(&first, &tesseract_detector(None)));
        clear_tesseract_detectors();
        assert!(!Arc::ptr_eq(&first, &tesseract_detector(Some(&cpu))));
    }

    #[cfg(ocr_native)]
    #[test]
    fn resident_detectors_are_bounded_and_drop_the_least_recently_used() {
        use crate::core::config::acceleration::ExecutionProviderType;
        use std::sync::Arc;

        let mut resident = Vec::new();
        let mut get = |device_id| {
            resident_detector(&mut resident, (ExecutionProviderType::Cuda, device_id), || {
                Arc::new(DocOrientationDetector::from_bytes(Vec::new(), None))
            })
        };
        let first = get(0);
        let second = get(1);
        assert!(Arc::ptr_eq(&first, &get(0)));

        get(2);

        assert!(Arc::ptr_eq(&first, &get(0)));
        assert!(!Arc::ptr_eq(&second, &get(1)));
        assert_eq!(resident.len(), RESIDENT_DETECTORS);
    }
}

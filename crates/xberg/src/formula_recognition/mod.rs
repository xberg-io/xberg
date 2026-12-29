//! LaTeX recognition for rasterized formula regions.
//!
//! Wraps the RapidLaTeXOCR model set, derived from pix2tex/LaTeX-OCR:
//! an image resizer, a ViT encoder, and an autoregressive transformer decoder,
//! all ONNX. The decode loop runs in Rust: the decoder has no KV cache, so each
//! step feeds the full token prefix, and sampling at the reference temperature
//! of `1e-5` is equivalent to argmax, which is what this port does.
//!
//! Models download on demand from the upstream release and verify by SHA256,
//! like the tessdata and layout model managers.

use image::RgbImage;
use ndarray::{Array2, Array4};
use ort::inputs;
use ort::value::{Tensor, TensorRef};

use crate::core::config::AccelerationConfig;
use crate::fork_safety::PidSession;
use crate::layout::error::LayoutError;
use crate::layout::session::build_session;
use crate::models::{ModelFamily, ModelManifestEntry};

/// Upstream release that hosts the model files. See the model-sources reference
/// for checkpoint provenance and licensing.
const RELEASE_BASE_URL: &str = "https://github.com/RapidAI/RapidLaTeXOCR/releases/download/v0.0.0";
const RELEASE_REPO: &str = "RapidAI/RapidLaTeXOCR";
const RELEASE_TAG: &str = "v0.0.0";

/// Model files with their pinned checksums, verified after download.
const MODEL_FILES: [(&str, &str, u64); 4] = [
    (
        "image_resizer.onnx",
        "e0b075c39700f64d50400f39c8fc186bbb3b5d84d31864008313f376603aca9d",
        38_967_751,
    ),
    (
        "encoder.onnx",
        "01bf5dc25539ca0cd5b1bd29296ea495977a6ba5f629dc4178277809d26e5e7d",
        89_008_136,
    ),
    (
        "decoder.onnx",
        "bd695497bf1b22279b7626f5916c79226e1e244c84355f8da7edfd2d921d0072",
        50_952_726,
    ),
    (
        "tokenizer.json",
        "1dc27b18d6a518d0d5ff3f4bb7bd98521fe80ad39e5b2a246d4109f1bb9d5019",
        24_174,
    ),
];

/// Input geometry limits from the upstream configuration.
const MAX_WIDTH: u32 = 672;
const MAX_HEIGHT: u32 = 192;
const MIN_WIDTH: u32 = 32;
const MIN_HEIGHT: u32 = 32;
/// Pad dimension granularity; the resizer predicts widths in these buckets.
const DIVISOR: u32 = 32;

/// Decoder token contract. Ids 0..=3 are `<pad>`, `<s>`, `</s>`, `<unk>`.
const BOS_TOKEN: i64 = 1;
const EOS_TOKEN: i64 = 2;
const FIRST_CONTENT_TOKEN: i64 = 4;
const MAX_SEQ_LEN: usize = 512;
/// Reject the decode after this many consecutive identical tokens.
const REPETITION_CUTOFF: usize = 8;

/// Why a formula crop produced no answer.
#[derive(Debug)]
pub(crate) enum FormulaError {
    /// The extraction was cancelled or hit its time limit while the crop was waiting or decoding.
    Cancelled,
    /// Model download, load or inference failed; callers degrade to the plain OCR text.
    Failed(String),
}

impl std::fmt::Display for FormulaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => f.write_str("formula recognition cancelled"),
            Self::Failed(reason) => f.write_str(reason),
        }
    }
}

impl From<String> for FormulaError {
    fn from(reason: String) -> Self {
        Self::Failed(reason)
    }
}

/// A recognizer run that failed, or that a stop request ended between decode steps.
#[derive(Debug)]
pub(crate) enum RecognizeError {
    Stopped,
    Layout(LayoutError),
}

impl From<LayoutError> for RecognizeError {
    fn from(error: LayoutError) -> Self {
        Self::Layout(error)
    }
}

/// Whether the extraction owning `token` was cancelled or ran out of time.
fn stop_requested(token: Option<&crate::cancellation::CancellationToken>) -> bool {
    token.is_some_and(|token| token.is_cancelled() || token.time_limit_reached())
}

/// Grayscale normalization from the upstream preprocessing, applied after
/// min-max contrast normalization.
const NORM_MEAN: f32 = 0.7931;
const NORM_STD: f32 = 0.1738;

/// White border added around the ink bounding box, like the reference crop.
const INK_BORDER: u32 = 8;

/// After one initialization failure, later calls fail fast for this long
/// instead of re-paying the download deadline per region.
const INIT_RETRY_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(60);

/// Local filenames of the downloaded model set.
#[derive(Debug, Clone)]
#[cfg_attr(alef, alef(skip))]
pub struct FormulaModelPaths {
    pub resizer: std::path::PathBuf,
    pub encoder: std::path::PathBuf,
    pub decoder: std::path::PathBuf,
    pub tokenizer: std::path::PathBuf,
}

/// Prefer the deployment cache override, retaining the Hugging Face cache fallback.
fn default_cache_dir() -> std::path::PathBuf {
    std::env::var("XBERG_CACHE_DIR")
        .map_or_else(|_| hf_hub::resolve_cache_dir(), std::path::PathBuf::from)
        .join("formula-recognition")
}

/// The manifest for `cache manifest` / MCP model listings.
#[cfg_attr(alef, alef(skip))]
pub fn manifest() -> Vec<ModelManifestEntry> {
    MODEL_FILES
        .iter()
        .map(|(name, sha256, size)| ModelManifestEntry {
            family: ModelFamily::FormulaRecognition,
            repo: RELEASE_REPO.to_string(),
            revision: RELEASE_TAG.to_string(),
            relative_path: (*name).to_string(),
            sha256: (*sha256).to_string(),
            size_bytes: *size,
            source_url: format!("{RELEASE_BASE_URL}/{name}"),
        })
        .collect()
}

/// True when every model file is already cached in `dir` (default cache when
/// `None`).
#[cfg_attr(alef, alef(skip))]
pub fn models_cached_in(dir: Option<&std::path::Path>) -> bool {
    let dir = dir.map(std::path::Path::to_path_buf).unwrap_or_else(default_cache_dir);
    MODEL_FILES.iter().all(|(name, ..)| dir.join(name).is_file())
}

/// True when every model file is already cached in the default location.
#[cfg_attr(alef, alef(skip))]
pub fn models_cached() -> bool {
    models_cached_in(None)
}

pub(crate) fn probe_models_in(dir: Option<&std::path::Path>) -> (usize, usize, usize) {
    use std::io::Read;

    let dir = dir.map(std::path::Path::to_path_buf).unwrap_or_else(default_cache_dir);
    let mut present = 0;
    let mut missing = 0;
    let mut invalid = 0;
    for (name, _, expected_size) in MODEL_FILES {
        let path = dir.join(name);
        let metadata = match std::fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                missing += 1;
                continue;
            }
            Err(_) => {
                invalid += 1;
                continue;
            }
        };
        if metadata.len() != expected_size {
            invalid += 1;
            continue;
        }
        let readable = std::fs::File::open(path)
            .and_then(|mut file| {
                let mut byte = [0_u8; 1];
                file.read_exact(&mut byte)
            })
            .is_ok();
        if readable {
            present += 1;
        } else {
            invalid += 1;
        }
    }
    (present, missing, invalid)
}

pub(crate) fn cached_models_verified_in(dir: Option<&std::path::Path>) -> bool {
    let dir = dir.map(std::path::Path::to_path_buf).unwrap_or_else(default_cache_dir);
    MODEL_FILES
        .iter()
        .all(|(name, sha256, _)| crate::models::download::verify_sha256(&dir.join(name), sha256, name).is_ok())
}

/// Largest accepted model download; the encoder is ~89 MB.
const MAX_MODEL_BYTES: u64 = 256 * 1024 * 1024;

/// Stream `reader` into `writer`, failing once it yields more than `limit` bytes.
fn copy_bounded(reader: impl std::io::Read, writer: &mut impl std::io::Write, limit: u64) -> std::io::Result<()> {
    if std::io::copy(&mut reader.take(limit.saturating_add(1)), writer)? > limit {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("body exceeds the {limit} byte limit"),
        ));
    }
    Ok(())
}

/// Each attempt owns its staging directory until publication or worker completion.
fn stage_bounded(
    reader: impl std::io::Read,
    directory: &std::path::Path,
    limit: u64,
) -> Result<tempfile::TempDir, String> {
    let staging = tempfile::Builder::new()
        .prefix(".formula-")
        .tempdir_in(directory)
        .map_err(|e| format!("create staging directory in {} failed: {e}", directory.display()))?;
    let path = staging.path().join("model");
    let mut file = std::fs::File::create(&path).map_err(|e| format!("create {} failed: {e}", path.display()))?;
    copy_bounded(reader, &mut file, limit).map_err(|e| format!("write {} failed: {e}", path.display()))?;
    Ok(staging)
}

/// Download a file to an attempt-owned staging path. Publication (verify +
/// atomic rename under the in-process and cross-process locks, with the
/// Windows replace fallback) is the layout model manager's `atomic_publish`.
fn download_to_staging(url: &str, directory: &std::path::Path) -> Result<tempfile::TempDir, String> {
    let response = ureq::get(url)
        .call()
        .map_err(|e| format!("download {url} failed: {e}"))?;
    if response.status() != 200 {
        return Err(format!("download {url} failed: HTTP {}", response.status()));
    }
    stage_bounded(response.into_body().into_reader(), directory, MAX_MODEL_BYTES)
        .map_err(|e| format!("download {url} failed: {e}"))
}

/// Download (if needed) and verify the model set in `dir` (default cache when
/// `None`), returning the local paths. Per-file downloads serialize through
/// the shared in-process download lock.
#[cfg_attr(alef, alef(skip))]
pub fn ensure_models_in(dir: Option<&std::path::Path>) -> crate::Result<FormulaModelPaths> {
    let load_error = |message: String| crate::XbergError::model_load("formula-recognition", message);
    let dir = dir.map(std::path::Path::to_path_buf).unwrap_or_else(default_cache_dir);
    std::fs::create_dir_all(&dir)
        .map_err(|e| load_error(format!("cannot create model cache dir {}: {e}", dir.display())))?;

    for (name, sha256, _) in MODEL_FILES {
        let target = dir.join(name);
        let lock = crate::models::download::download_lock(&format!("formula-recognition/{name}"));
        let _guard = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if target.is_file() && crate::models::download::verify_sha256(&target, sha256, name).is_ok() {
            continue;
        }
        if crate::cache_dir::offline_mode() {
            return Err(load_error(format!(
                "{}: formula model '{name}' is missing or invalid at {}. With a formula-recognition-enabled \
                 CLI where downloads are allowed, run `xberg cache warm --cache-dir ./formula-model-staging` \
                 using a fresh staging directory. Copy the files from `./formula-model-staging/formula-recognition` \
                 to {}, replacing any invalid formula model files.",
                crate::cache_dir::OFFLINE_MODE_MESSAGE,
                target.display(),
                dir.display()
            )));
        }
        let url = format!("{RELEASE_BASE_URL}/{name}");
        let staging_dir = dir.clone();
        let staging = crate::models::download::with_download_deadline(name, move || {
            download_to_staging(&url, &staging_dir)
        })
        .map_err(load_error)?;
        crate::layout::model_manager::atomic_publish(&staging.path().join("model"), &target, &dir, sha256, name)
            .map_err(load_error)?;
    }

    Ok(FormulaModelPaths {
        resizer: dir.join("image_resizer.onnx"),
        encoder: dir.join("encoder.onnx"),
        decoder: dir.join("decoder.onnx"),
        tokenizer: dir.join("tokenizer.json"),
    })
}

/// Download (if needed) and verify the model set in the default location.
#[cfg_attr(alef, alef(skip))]
pub fn ensure_models() -> crate::Result<FormulaModelPaths> {
    ensure_models_in(None)
}

/// What a failed model download, session build, or automatic provider run stops.
/// A download is shared, but session failures apply only to their pool keys.
#[derive(Debug, Clone, PartialEq)]
enum FailureScope {
    Models,
    Acceleration(Option<AccelerationConfig>),
    AutoInference(Option<AccelerationConfig>),
}

/// One cooldown entry per failure scope. In particular, keep the automatic provider failure
/// after CPU recovery so the next crop can reuse the CPU sessions in the one-slot pool.
static INIT_FAILURES: std::sync::Mutex<Vec<(web_time::Instant, FailureScope)>> = std::sync::Mutex::new(Vec::new());

use pool::acquire_recognizer;

/// Answers every crop in place of the model while set, so tests can drive the PDF routes
/// without the model weights.
#[cfg(test)]
pub(crate) static STUB_RECOGNIZER: std::sync::Mutex<Option<StubRecognizer>> = std::sync::Mutex::new(None);

#[cfg(test)]
pub(crate) type StubRecognizer = fn(&RgbImage) -> Option<String>;

/// Answers the crops it recognizes, with the acceleration the call asked for, so a test can fail
/// one provider and not another. It returns `None` for a crop it does not own, which then falls
/// through to [`STUB_RECOGNIZER`] and the real model.
#[cfg(test)]
pub(crate) static STUB_ACCELERATED_RECOGNIZER: std::sync::Mutex<Option<StubAcceleratedRecognizer>> =
    std::sync::Mutex::new(None);

#[cfg(test)]
pub(crate) type StubAcceleratedRecognizer =
    fn(&RgbImage, Option<&AccelerationConfig>) -> Option<Result<Option<String>, String>>;

/// Answers the model download step of the pool in place of [`ensure_models`], so a test can fail
/// the download, or hand the pool paths that do not load, without the network or the weights.
#[cfg(test)]
pub(crate) type StubModels = fn() -> Result<FormulaModelPaths, String>;

#[cfg(test)]
pub(crate) static STUB_MODELS: std::sync::Mutex<Option<StubModels>> = std::sync::Mutex::new(None);

/// The model files for a load: [`ensure_models`], or the test stub.
fn models_for_load() -> Result<FormulaModelPaths, String> {
    #[cfg(test)]
    if let Some(stub) = *STUB_MODELS.lock().unwrap_or_else(std::sync::PoisonError::into_inner) {
        return stub();
    }
    ensure_models().map_err(|error| error.to_string())
}

/// Recognize one region crop with the pooled recognizer, initializing (model
/// download included) or rebuilding it as needed. Errors are strings so
/// callers can degrade to plain OCR text with a warning.
///
/// The recognizer is borrowed out of the process-wide pool for the decode, so
/// the pool lock never spans inference. Callers on an async runtime must still
/// wrap this in `spawn_blocking`.
///
/// `stop` is checked before the crop and before every decode step; a cancelled or timed-out
/// extraction fails with [`FormulaError::Cancelled`] instead of decoding up to `MAX_SEQ_LEN` steps.
pub(crate) fn recognize_crop(
    crop: &RgbImage,
    accel: Option<&AccelerationConfig>,
    stop: Option<&crate::cancellation::CancellationToken>,
) -> Result<Option<String>, FormulaError> {
    if stop_requested(stop) {
        return Err(FormulaError::Cancelled);
    }
    #[cfg(test)]
    if let Some(stub) = *STUB_ACCELERATED_RECOGNIZER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        && let Some(answer) = stub(crop, accel)
    {
        return answer.map_err(FormulaError::Failed);
    }
    #[cfg(test)]
    if let Some(stub) = *STUB_RECOGNIZER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
    {
        return Ok(stub(crop));
    }
    recognize_crop_pooled(crop, accel, stop)
}

/// [`recognize_crop`] without the test stubs: the cooldown check, then the pooled recognizer.
fn recognize_crop_pooled(
    crop: &RgbImage,
    accel: Option<&AccelerationConfig>,
    stop: Option<&crate::cancellation::CancellationToken>,
) -> Result<Option<String>, FormulaError> {
    recognize_crop_pooled_with(crop, accel, |recognizer, crop| {
        recognizer.recognize(crop, &|| stop_requested(stop))
    })
}

fn recognize_crop_pooled_with(
    crop: &RgbImage,
    accel: Option<&AccelerationConfig>,
    recognize: impl FnOnce(&mut FormulaRecognizer, &RgbImage) -> Result<Option<String>, RecognizeError>,
) -> Result<Option<String>, FormulaError> {
    if let Some(reason) = cooldown_reason(accel) {
        return Err(FormulaError::Failed(reason.to_owned()));
    }

    let mut lease = acquire_recognizer(accel)?;
    recognize(lease.recognizer(), crop).map_err(|error| match error {
        RecognizeError::Stopped => FormulaError::Cancelled,
        RecognizeError::Layout(error) => {
            if provider_inference_failure(&error) && uses_automatic_provider(accel) {
                record_init_failure(FailureScope::AutoInference(accel.cloned()));
            }
            FormulaError::Failed(format!("formula recognition failed: {error}"))
        }
    })
}

fn uses_automatic_provider(accel: Option<&AccelerationConfig>) -> bool {
    use crate::core::config::acceleration::ExecutionProviderType::Auto;

    accel.is_none_or(|config| config.provider == Auto)
        && crate::inference::discovery::execution_provider_override().is_none()
}

fn provider_inference_failure(error: &LayoutError) -> bool {
    let LayoutError::Ort(error) = error else {
        return false;
    };
    provider_inference_status(error.code(), error.message())
}

fn provider_inference_status(code: ort::ErrorCode, message: &str) -> bool {
    match code {
        ort::ErrorCode::ExecutionProviderFailure | ort::ErrorCode::DeviceReset => true,
        // ~keep ORT reports Core ML's prediction error as generic failure inside a generated provider node.
        ort::ErrorCode::GenericFailure => message
            .strip_prefix("Non-zero status code returned while running ")
            .and_then(|status| status.split_once(" node. "))
            .is_some_and(|(node, detail)| {
                (node.starts_with("CoreML_") || node.contains("_CoreML_"))
                    && detail.contains(" Status Message: Error executing model: ")
            }),
        _ => false,
    }
}

/// An unexpired failure that stops a load with exactly this acceleration.
fn cooldown_reason(accel: Option<&AccelerationConfig>) -> Option<&'static str> {
    const INITIALIZATION: &str = "formula recognizer initialization failed recently; retry later";
    INIT_FAILURES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .filter(|(at, _)| at.elapsed() < INIT_RETRY_COOLDOWN)
        .find_map(|(_, scope)| match scope {
            FailureScope::Models => Some(INITIALIZATION),
            FailureScope::Acceleration(failed) if failed.as_ref() == accel => Some(INITIALIZATION),
            FailureScope::AutoInference(failed) if failed.as_ref() == accel && uses_automatic_provider(accel) => {
                Some("automatic formula provider failed recently; retry later")
            }
            _ => None,
        })
}

/// A working load with `accel` proves the models are present and ends the cooldown of `accel` and
/// of the download. It leaves the cooldown of another acceleration: a CPU load that works keeps the
/// Core ML cooldown in place, so the next crop does not pay the failed Core ML load again. Two
/// callers can pass the cooldown check before either loads, so the load that works can come after
/// the load that failed, and its entry must not keep refusing the recognizer it just built.
fn record_init_success(accel: Option<&AccelerationConfig>) {
    INIT_FAILURES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .retain(|(_, scope)| match scope {
            FailureScope::Models => false,
            FailureScope::Acceleration(failed) => failed.as_ref() != accel,
            FailureScope::AutoInference(_) => true,
        });
}

/// Record the outcome of a session build with `accel`.
fn record_session_outcome(accel: Option<&AccelerationConfig>, loaded: bool) {
    if loaded {
        record_init_success(accel);
    } else {
        record_init_failure(FailureScope::Acceleration(accel.cloned()));
    }
}

/// Record a failure of `scope`. It replaces the entry of the same scope, leaves the other live
/// entries and drops the expired ones. A load that works records nothing: an entry ends by expiry.
fn record_init_failure(scope: FailureScope) {
    let mut failures = INIT_FAILURES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    failures.retain(|(at, recorded)| at.elapsed() < INIT_RETRY_COOLDOWN && *recorded != scope);
    failures.push((web_time::Instant::now(), scope));
}

/// Recognize a crop off the async executor. Wait for the shared formula worker
/// before entering the blocking pool so queued crops leave workers free for other
/// tasks. Admitted work can wait for its runtime's blocking pool while its
/// caller is live. The inline arm is unreachable today (the feature implies `tokio-runtime`
/// and cannot be enabled on wasm32).
///
/// The only caller is the PDF layout route (`extractors::pdf`, so `pdf`); the image route uses
/// [`recognize_crop_recovering_blocking`]. Without `pdf` the wrapper is dead code, while
/// `recognize_crop` stays live via `recognize_for_test`. ~keep
#[cfg(feature = "pdf")]
pub(crate) async fn recognize_crop_blocking(
    crop: RgbImage,
    accel: Option<AccelerationConfig>,
    stop: Option<crate::cancellation::CancellationToken>,
) -> Result<Option<String>, FormulaError> {
    in_formula_slot(move || recognize_crop(&crop, accel.as_ref(), stop.as_ref())).await?
}

/// [`recognize_crop_blocking`] that recovers a failure under the automatic provider on CPU.
///
/// The whole recognition (model load and decode) runs again on CPU, because the Core ML
/// failure is at load for one model of the set and at the first decode for another. The result
/// carries a processing warning when the CPU run recovered. An explicit provider never retries.
#[cfg(any(feature = "ocr", feature = "ocr-wasm"))]
pub(crate) async fn recognize_crop_recovering_blocking(
    crop: RgbImage,
    accel: Option<AccelerationConfig>,
    stop: Option<crate::cancellation::CancellationToken>,
) -> Result<(Option<String>, Option<crate::types::ProcessingWarning>), FormulaError> {
    in_formula_slot(move || recognize_crop_with_cpu_retry(&crop, accel.as_ref(), stop.as_ref())).await?
}

#[cfg(any(feature = "ocr", feature = "ocr-wasm"))]
fn recognize_crop_with_cpu_retry(
    crop: &RgbImage,
    accel: Option<&AccelerationConfig>,
    stop: Option<&crate::cancellation::CancellationToken>,
) -> Result<(Option<String>, Option<crate::types::ProcessingWarning>), FormulaError> {
    recognize_with_cpu_retry(accel, |attempt| recognize_crop(crop, attempt, stop))
}

/// Run `recognize` with `accel` and, under the automatic provider only, once more on CPU. The
/// `XBERG_ORT_EP` override is read here, so every caller honours it.
#[cfg(any(feature = "ocr", feature = "ocr-wasm"))]
fn recognize_with_cpu_retry(
    accel: Option<&AccelerationConfig>,
    recognize: impl FnMut(Option<&AccelerationConfig>) -> Result<Option<String>, FormulaError>,
) -> Result<(Option<String>, Option<crate::types::ProcessingWarning>), FormulaError> {
    use crate::inference::discovery::{CpuRetryFailure, cpu_recovery_warning, execution_provider_override};

    crate::inference::discovery::run_with_auto_cpu_retry(
        accel,
        execution_provider_override().is_some(),
        |error| !matches!(error, FormulaError::Cancelled),
        recognize,
    )
    .map(|(latex, recovered)| {
        let warning = recovered.map(|error| cpu_recovery_warning("formula_recognition", "formula recognition", &error));
        (latex, warning)
    })
    .map_err(|failure| match failure {
        CpuRetryFailure::Initial(error) => error,
        CpuRetryFailure::Retried {
            cpu: FormulaError::Cancelled,
            ..
        } => FormulaError::Cancelled,
        CpuRetryFailure::Retried { initial, cpu } => {
            FormulaError::Failed(format!("{initial}; CPU retry failed: {cpu}"))
        }
    })
}

/// Run `work` on the shared formula worker, off the async executor.
#[cfg(any(feature = "pdf", feature = "ocr", feature = "ocr-wasm"))]
async fn in_formula_slot<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, FormulaError> {
    #[cfg(async_native)]
    {
        use std::sync::{Arc, LazyLock};
        use tokio::sync::Semaphore;
        // One permit matches the single recognizer slot in RECOGNIZERS. ~keep
        static SLOT: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(1)));

        run_with_formula_slot(Arc::clone(&SLOT), work)
            .await
            .map_err(FormulaError::Failed)
    }
    #[cfg(any(not(feature = "tokio-runtime"), target_arch = "wasm32"))]
    {
        Ok(work())
    }
}

#[cfg(all(
    feature = "tokio-runtime",
    not(target_arch = "wasm32"),
    any(test, feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
async fn run_with_formula_slot<T: Send + 'static>(
    slot: std::sync::Arc<tokio::sync::Semaphore>,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    use std::sync::{Arc, Mutex, PoisonError};
    use tokio::sync::OwnedSemaphorePermit;

    type Admission<W> = Arc<Mutex<Option<(OwnedSemaphorePermit, W)>>>;
    struct Pending<W>(Admission<W>);

    impl<W> Drop for Pending<W> {
        fn drop(&mut self) {
            let withdrawn = self.0.lock().unwrap_or_else(PoisonError::into_inner).take();
            drop(withdrawn);
        }
    }

    let permit = slot
        .acquire_owned()
        .await
        .map_err(|e| format!("formula recognition admission failed: {e}"))?;
    let admission = Arc::new(Mutex::new(Some((permit, work))));
    let _pending = Pending(Arc::clone(&admission));
    tokio::task::spawn_blocking(move || {
        // Once claimed, the actual decode holds the permit until completion. ~keep
        let claimed = admission.lock().unwrap_or_else(PoisonError::into_inner).take();
        let (_permit, work) = claimed?;
        Some(work())
    })
    .await
    .map_err(|e| crate::core::runtime::join_error(e).to_string())?
    .ok_or_else(|| "formula recognition admission was withdrawn".to_string())
}

#[cfg(all(test, feature = "tokio-runtime", not(target_arch = "wasm32")))]
mod worker_tests;

mod pool;

/// Test-only public entry: the integration test exercises the full
/// download-load-recognize pipeline through this.
#[cfg_attr(alef, alef(skip))]
pub fn recognize_for_test(crop: &RgbImage) -> Result<Option<String>, String> {
    recognize_crop(crop, None, None).map_err(|error| error.to_string())
}

/// A loaded recognizer: three ONNX sessions plus the BPE tokenizer.
pub(crate) struct FormulaRecognizer {
    resizer: PidSession,
    encoder: PidSession,
    decoder: PidSession,
    tokenizer: tokenizers::Tokenizer,
}

impl FormulaRecognizer {
    /// Load every session from `paths`.
    pub(crate) fn load(paths: &FormulaModelPaths, accel: Option<&AccelerationConfig>) -> Result<Self, LayoutError> {
        let threads = crate::core::config::concurrency::resolve_thread_budget(None);
        let resizer = build_session(&paths.resizer.to_string_lossy(), accel, threads)?;
        let encoder = build_session(&paths.encoder.to_string_lossy(), accel, threads)?;
        let decoder = build_session(&paths.decoder.to_string_lossy(), accel, threads)?;
        let mut tokenizer = tokenizers::Tokenizer::from_file(&paths.tokenizer)
            .map_err(|e| LayoutError::ModelDownload(format!("formula tokenizer failed to load: {e}")))?;
        // The published tokenizer.json carries a ByteLevel pre-tokenizer but
        // no decoder, so `decode` keeps the byte-level space markers (Ġ) in
        // its output. Attach the matching decoder; a file that ships its own
        // decoder keeps it.
        if tokenizer.get_decoder().is_none() {
            tokenizer.with_decoder(Some(tokenizers::decoders::byte_level::ByteLevel::default()));
        }
        Ok(Self {
            resizer,
            encoder,
            decoder,
            tokenizer,
        })
    }

    /// Recognize the LaTeX for one formula region crop.
    ///
    /// Returns `Ok(None)` when the crop carries no ink or the model produces
    /// no complete formula.
    ///
    /// `should_stop` is asked before every decode step; once it returns `true` the run fails with
    /// [`RecognizeError::Stopped`].
    pub(crate) fn recognize(
        &mut self,
        crop: &RgbImage,
        should_stop: &dyn Fn() -> bool,
    ) -> Result<Option<String>, RecognizeError> {
        let Some(gray) = preprocess_gray(crop) else {
            return Ok(None);
        };
        let sized = self.resize_to_model_width(&gray)?;
        let context = self.encode(&sized)?;
        let ids = self.greedy_decode(&context, should_stop)?;
        if ids.is_empty() {
            return Ok(None);
        }
        let raw = self
            .tokenizer
            .decode(&ids.iter().map(|&i| i as u32).collect::<Vec<_>>(), true)
            .map_err(|e| LayoutError::InvalidOutput(format!("formula token decode failed: {e}")))?;
        let cleaned = post_process(&raw);
        Ok(if cleaned.is_empty() { None } else { Some(cleaned) })
    }

    /// The upstream adaptive-resize loop: the resizer model predicts the best
    /// model width bucket for the current render; iterate until stable.
    fn resize_to_model_width(&mut self, gray: &GrayCanvas) -> Result<Array4<f32>, LayoutError> {
        let mut width = gray.width.clamp(MIN_WIDTH, MAX_WIDTH);
        let mut height = gray.height.clamp(MIN_HEIGHT, MAX_HEIGHT);
        let mut tensor = gray.to_tensor(width, height);

        for _ in 0..10 {
            let input = Tensor::from_array(tensor.clone()).map_err(LayoutError::Ort)?;
            let outputs = self.resizer.run(inputs!["input" => input]).map_err(LayoutError::Ort)?;
            let (shape, data) = outputs[0].try_extract_tensor::<f32>().map_err(LayoutError::Ort)?;
            let argmax = argmax_last_row(shape, data)?;
            let predicted = ((argmax as u32) + 1) * DIVISOR;
            // The tensor's padded width is what the model judged.
            let current_padded = pad_up(width, DIVISOR);
            if predicted == current_padded {
                break;
            }
            let ratio = f64::from(predicted) / f64::from(current_padded);
            width = ((f64::from(width) * ratio).round().max(1.0) as u32).clamp(1, MAX_WIDTH);
            height = ((f64::from(height) * ratio).round().max(1.0) as u32).clamp(1, MAX_HEIGHT);
            tensor = gray.to_tensor(width, height);
        }
        Ok(tensor)
    }

    fn encode(&mut self, x: &Array4<f32>) -> Result<ndarray::Array3<f32>, LayoutError> {
        let input = Tensor::from_array(x.clone()).map_err(LayoutError::Ort)?;
        let outputs = self.encoder.run(inputs!["input" => input]).map_err(LayoutError::Ort)?;
        let (shape, data) = outputs[0].try_extract_tensor::<f32>().map_err(LayoutError::Ort)?;
        let dims: Vec<usize> = shape.iter().map(|&d| d as usize).collect();
        if dims.len() != 3 {
            return Err(LayoutError::InvalidOutput(format!(
                "formula encoder returned rank {} output, expected 3",
                dims.len()
            )));
        }
        ndarray::Array3::from_shape_vec((dims[0], dims[1], dims[2]), data.to_vec())
            .map_err(|e| LayoutError::InvalidOutput(format!("formula encoder output reshape failed: {e}")))
    }

    /// Greedy decode without KV cache: each step feeds the full prefix. The
    /// encoder context is passed as a zero-copy view each step.
    fn greedy_decode(
        &mut self,
        context: &ndarray::Array3<f32>,
        should_stop: &dyn Fn() -> bool,
    ) -> Result<Vec<i64>, RecognizeError> {
        decode_tokens(should_stop, |window| {
            let len = window.len();
            let x = Array2::from_shape_vec((1, len), window.to_vec())
                .map_err(|e| LayoutError::InvalidOutput(format!("decoder input build failed: {e}")))?;
            let mask = Array2::from_elem((1, len), true);

            let x_t = Tensor::from_array(x).map_err(LayoutError::Ort)?;
            let mask_t = Tensor::from_array(mask).map_err(LayoutError::Ort)?;
            let ctx_t = TensorRef::from_array_view(context.view()).map_err(LayoutError::Ort)?;
            let outputs = self
                .decoder
                .run(inputs!["x" => x_t, "mask" => mask_t, "context" => ctx_t])
                .map_err(LayoutError::Ort)?;
            let (shape, data) = outputs[0].try_extract_tensor::<f32>().map_err(LayoutError::Ort)?;
            Ok(argmax_last_row(shape, data)? as i64)
        })
    }
}

fn decode_tokens(
    should_stop: &dyn Fn() -> bool,
    mut next_token: impl FnMut(&[i64]) -> Result<i64, LayoutError>,
) -> Result<Vec<i64>, RecognizeError> {
    let mut out = vec![BOS_TOKEN];
    let mut repeats = 1;

    for _ in 0..MAX_SEQ_LEN {
        if should_stop() {
            return Err(RecognizeError::Stopped);
        }
        let window = &out[out.len().saturating_sub(MAX_SEQ_LEN)..];
        let next = next_token(window)?;
        if next == EOS_TOKEN {
            return Ok(out.into_iter().skip(1).filter(|&t| t >= FIRST_CONTENT_TOKEN).collect());
        }
        repeats = if Some(&next) == out.last() { repeats + 1 } else { 1 };
        if repeats >= REPETITION_CUTOFF {
            tracing::debug!("formula decoder hit repetition cutoff; discarding unfinished prediction");
            return Ok(Vec::new());
        }
        out.push(next);
    }

    tracing::debug!("formula decoder hit token limit; discarding unfinished prediction");
    Ok(Vec::new())
}

/// A contrast-normalized, polarity-corrected, ink-cropped grayscale copy of
/// the source crop, renderable at any scale.
struct GrayCanvas {
    pixels: image::GrayImage,
    width: u32,
    height: u32,
}

impl GrayCanvas {
    /// Render at `(width, height)` content size, pad up to the divisor with
    /// white, normalize, and shape as `[1,1,H,W]`. Upscaling uses bilinear
    /// and downscaling Lanczos, like the reference.
    fn to_tensor(&self, width: u32, height: u32) -> Array4<f32> {
        let w = width.clamp(1, MAX_WIDTH);
        let h = height.clamp(1, MAX_HEIGHT);
        let filter = if w > self.width || h > self.height {
            image::imageops::FilterType::Triangle
        } else {
            image::imageops::FilterType::Lanczos3
        };
        let resized = image::imageops::resize(&self.pixels, w, h, filter);
        let padded_w = pad_up(w.max(MIN_WIDTH), DIVISOR);
        let padded_h = pad_up(h.max(MIN_HEIGHT), DIVISOR);

        let white = (1.0 - NORM_MEAN) / NORM_STD;
        let mut tensor = Array4::<f32>::from_elem((1, 1, padded_h as usize, padded_w as usize), white);
        for y in 0..h {
            for x in 0..w {
                let v = f32::from(resized.get_pixel(x, y).0[0]) / 255.0;
                tensor[[0, 0, y as usize, x as usize]] = (v - NORM_MEAN) / NORM_STD;
            }
        }
        tensor
    }
}

/// Round `v` up to the next multiple of `divisor`.
fn pad_up(v: u32, divisor: u32) -> u32 {
    v.div_ceil(divisor) * divisor
}

/// Argmax over the last `classes`-sized row of a flat logits buffer.
///
/// Errors instead of panicking when the buffer is empty or smaller than one
/// row: ONNX output shapes are model-controlled input.
fn argmax_last_row(shape: &[i64], data: &[f32]) -> Result<usize, LayoutError> {
    let classes = *shape.last().unwrap_or(&0) as usize;
    if classes == 0 || data.len() < classes {
        return Err(LayoutError::InvalidOutput(format!(
            "logits buffer of {} values cannot hold a row of {classes}",
            data.len()
        )));
    }
    let row = &data[data.len() - classes..];
    Ok(row
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map(|(i, _)| i)
        .unwrap_or(0))
}

/// Port of the reference `pad()` preprocessing: min-max contrast
/// normalization, polarity correction on the normalized mean, and a crop to
/// the ink bounding box with a small white border. Returns `None` for a
/// flat (ink-less) crop.
fn preprocess_gray(crop: &RgbImage) -> Option<GrayCanvas> {
    let gray = image::imageops::grayscale(crop);
    let (min, max) = gray
        .pixels()
        .fold((u8::MAX, u8::MIN), |(lo, hi), p| (lo.min(p.0[0]), hi.max(p.0[0])));
    if max <= min {
        return None; // flat crop: nothing to recognize
    }

    // Min-max normalize to the full range, then correct polarity so ink is
    // dark on light: the reference keeps the image when the normalized mean
    // is light and inverts otherwise.
    let range = f32::from(max - min);
    let mut normalized = image::GrayImage::new(gray.width(), gray.height());
    let mut sum: u64 = 0;
    for (src, dst) in gray.pixels().zip(normalized.pixels_mut()) {
        let v = ((f32::from(src.0[0] - min) / range) * 255.0).round() as u8;
        dst.0[0] = v;
        sum += u64::from(v);
    }
    let mean = sum / (normalized.len() as u64).max(1);
    if mean <= 128 {
        image::imageops::invert(&mut normalized);
    }

    // Crop to the ink bounding box plus a white border.
    let mut min_x = u32::MAX;
    let mut min_y = u32::MAX;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    for (x, y, p) in normalized.enumerate_pixels() {
        if p.0[0] < 250 {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
    }
    if min_x > max_x {
        return None; // normalization left pure white: no ink
    }
    let x0 = min_x.saturating_sub(INK_BORDER);
    let y0 = min_y.saturating_sub(INK_BORDER);
    let x1 = (max_x + 1 + INK_BORDER).min(normalized.width());
    let y1 = (max_y + 1 + INK_BORDER).min(normalized.height());
    let cropped = image::imageops::crop_imm(&normalized, x0, y0, x1 - x0, y1 - y0).to_image();

    let (width, height) = cropped.dimensions();
    Some(GrayCanvas {
        pixels: cropped,
        width,
        height,
    })
}

/// The upstream whitespace cleanup: spaces between non-letter tokens are
/// artifacts of BPE decoding, not LaTeX content. The explicit-space command
/// `\ ` is protected before the collapse and restored after, standing in for
/// the reference's negative lookahead.
fn post_process(s: &str) -> String {
    use std::sync::OnceLock;
    static TEXT_RE: OnceLock<regex::Regex> = OnceLock::new();
    static PAIR_RES: OnceLock<[regex::Regex; 3]> = OnceLock::new();

    let text_re = TEXT_RE.get_or_init(|| {
        regex::Regex::new(r"(\\(operatorname|mathrm|text|mathbf)\s?\*?\s?\{.*?\})").expect("static regex")
    });
    let pair_res = PAIR_RES.get_or_init(|| {
        let letter = "[a-zA-Z]";
        let noletter = r"[\W_^\d]";
        [
            regex::Regex::new(&format!(r"(?P<a>{noletter})\s+(?P<b>{noletter})")).expect("static regex"),
            regex::Regex::new(&format!(r"(?P<a>{noletter})\s+(?P<b>{letter})")).expect("static regex"),
            regex::Regex::new(&format!(r"(?P<a>{letter})\s+(?P<b>{noletter})")).expect("static regex"),
        ]
    });

    const SPACE_SENTINEL: &str = "\u{E000}";

    // Protect \operatorname{...}-style groups and the `\ ` command from the
    // pair collapse.
    let mut out = text_re
        .replace_all(s, |caps: &regex::Captures<'_>| caps[0].replace(' ', ""))
        .into_owned();
    out = out.replace("\\ ", SPACE_SENTINEL);

    loop {
        let mut next = out.clone();
        for re in pair_res.iter() {
            next = re.replace_all(&next, "$a$b").into_owned();
        }
        if next == out {
            break;
        }
        out = next;
    }
    out.replace(SPACE_SENTINEL, "\\ ").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_cache_honors_xberg_root_and_hf_fallbacks() {
        const EXPECTED: &str = "XBERG_FORMULA_CACHE_TEST_EXPECTED";
        if let Some(expected) = std::env::var_os(EXPECTED) {
            assert_eq!(default_cache_dir(), std::path::PathBuf::from(expected));
            return;
        }

        let root = tempfile::tempdir().unwrap();
        let xberg = root.path().join("xberg");
        let hub = root.path().join("hub");
        let home = root.path().join("hf-home");
        for mode in ["xberg", "hub", "home"] {
            let expected = match mode {
                "xberg" => xberg.clone(),
                "hub" => hub.clone(),
                _ => home.join("hub"),
            }
            .join("formula-recognition");
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child
                .args([
                    "--exact",
                    "formula_recognition::tests::default_cache_honors_xberg_root_and_hf_fallbacks",
                    "--nocapture",
                ])
                .env(EXPECTED, &expected)
                .env("HF_HOME", &home)
                .env_remove("XBERG_CACHE_DIR")
                .env_remove("HF_HUB_CACHE")
                .env_remove("HUGGINGFACE_HUB_CACHE");
            if mode != "home" {
                child.env("HF_HUB_CACHE", &hub);
            }
            if mode == "xberg" {
                child.env("XBERG_CACHE_DIR", &xberg);
            }
            let output = child.output().unwrap();
            assert!(output.status.success(), "mode={mode}: {output:?}");
            assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed; 0 failed; 0 ignored;"));
        }
    }

    const OFFLINE_ROOT: &str = "XBERG_FORMULA_OFFLINE_TEST_ROOT";

    #[test]
    fn offline_mode_refuses_missing_formula_models() {
        let directory = tempfile::tempdir().unwrap();

        crate::utils::test_support::run_child_test(
            "formula_recognition::tests::offline_missing_formula_models_child",
            OFFLINE_ROOT,
            directory.path(),
            |command| {
                // An unreachable proxy turns any request into a transport error.
                command
                    .env("XBERG_OFFLINE", "1")
                    .env_remove("HF_HUB_OFFLINE")
                    .env_remove("HUGGINGFACE_HUB_OFFLINE")
                    .env("HTTPS_PROXY", "http://127.0.0.1:1");
            },
        );

        assert_eq!(directory.path().read_dir().unwrap().count(), 0);
    }

    #[test]
    #[ignore = "run in an isolated subprocess by offline_mode_refuses_missing_formula_models"]
    fn offline_missing_formula_models_child() {
        let Some(directory) = crate::utils::test_support::child_test_root(OFFLINE_ROOT) else {
            return;
        };

        let invalid_cache = tempfile::tempdir().unwrap();
        let initial_model = "image_resizer.onnx";
        let invalid_model = invalid_cache.path().join(initial_model);
        let invalid_contents = b"invalid formula model";
        for (name, ..) in MODEL_FILES {
            std::fs::write(invalid_cache.path().join(name), invalid_contents).unwrap();
        }
        assert!(models_cached_in(Some(invalid_cache.path())));

        for dir in [directory.as_path(), invalid_cache.path()] {
            let error = ensure_models_in(Some(dir)).expect_err("offline mode must not download");

            let expected = format!(
                "Inference error in 'formula-recognition': offline mode is enabled (XBERG_OFFLINE or HF_HUB_OFFLINE): \
                 formula model '{initial_model}' is missing or invalid at {}. With a formula-recognition-enabled \
                 CLI where downloads are allowed, run `xberg cache warm --cache-dir ./formula-model-staging` \
                 using a fresh staging directory. Copy the files from `./formula-model-staging/formula-recognition` \
                 to {}, replacing any invalid formula model files.",
                dir.join(initial_model).display(),
                dir.display()
            );
            assert_eq!(error.to_string(), expected);
        }

        assert_eq!(std::fs::read(&invalid_model).unwrap().as_slice(), invalid_contents);
    }

    #[test]
    fn a_download_at_the_size_limit_is_staged_whole() {
        let directory = tempfile::tempdir().unwrap();
        let staging = stage_bounded(&b"12345678"[..], directory.path(), 8).unwrap();

        assert_eq!(std::fs::read(staging.path().join("model")).unwrap(), b"12345678");
    }

    #[test]
    fn a_download_over_the_size_limit_leaves_no_staging_file() {
        let directory = tempfile::tempdir().unwrap();

        let error = stage_bounded(&b"12345678"[..], directory.path(), 7).unwrap_err();

        assert!(error.ends_with("failed: body exceeds the 7 byte limit"));
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
    }

    #[test]
    fn overlapping_download_attempts_own_distinct_staging_files() {
        let directory = tempfile::tempdir().unwrap();
        let first = stage_bounded(&b"first"[..], directory.path(), 8).unwrap();
        let second = stage_bounded(&b"second"[..], directory.path(), 8).unwrap();
        assert_ne!(first.path(), second.path());
        drop(first);
        assert_eq!(std::fs::read(second.path().join("model")).unwrap(), b"second");
        drop(second);
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
    }

    #[test]
    fn pad_up_rounds_to_divisor() {
        assert_eq!(pad_up(1, 32), 32);
        assert_eq!(pad_up(32, 32), 32);
        assert_eq!(pad_up(33, 32), 64);
    }

    #[test]
    fn argmax_picks_the_last_row_maximum() {
        // Two rows of three classes; the last row's max is index 1.
        let data = [9.0, 0.0, 0.0, 0.1, 5.0, 0.2];
        assert_eq!(argmax_last_row(&[2, 3], &data).unwrap(), 1);
    }

    #[test]
    fn argmax_on_empty_output_errors_instead_of_panicking() {
        assert!(argmax_last_row(&[0], &[]).is_err());
        assert!(argmax_last_row(&[1, 4], &[0.0]).is_err());
    }

    #[test]
    fn formula_decode_rejects_prefix_at_token_limit() {
        let mut calls = 0;
        let tokens = decode_tokens(&|| false, |_| {
            calls += 1;
            Ok(FIRST_CONTENT_TOKEN + (calls % 2) as i64)
        })
        .unwrap();
        assert_eq!(calls, MAX_SEQ_LEN);
        assert!(
            tokens.is_empty(),
            "an unfinished equation must not replace extracted text"
        );
    }

    #[test]
    fn formula_decode_rejects_prefix_before_runaway_repetition() {
        let mut calls = 0;
        let tokens = decode_tokens(&|| false, |_| {
            calls += 1;
            Ok(FIRST_CONTENT_TOKEN + i64::from(calls > 1))
        })
        .unwrap();
        assert_eq!(calls, 1 + REPETITION_CUTOFF);
        assert!(
            tokens.is_empty(),
            "a degenerate equation must not replace extracted text"
        );
    }

    #[test]
    fn formula_decode_stops_between_steps_once_asked() {
        let mut calls = 0;
        let stop_after_three = std::cell::Cell::new(false);
        let result = decode_tokens(&|| stop_after_three.get(), |_| {
            calls += 1;
            stop_after_three.set(calls == 3);
            Ok(FIRST_CONTENT_TOKEN + (calls % 2) as i64)
        });
        assert!(matches!(result, Err(RecognizeError::Stopped)));
        assert_eq!(calls, 3, "no decode step runs after the stop request");
    }

    #[test]
    fn a_cancelled_token_fails_the_crop_before_any_recognizer_work() {
        let token = crate::cancellation::CancellationToken::new();
        token.cancel();
        let crop = RgbImage::from_pixel(32, 32, image::Rgb([255; 3]));
        assert!(matches!(
            recognize_crop(&crop, None, Some(&token)),
            Err(FormulaError::Cancelled)
        ));
    }

    #[cfg(any(feature = "ocr", feature = "ocr-wasm"))]
    #[test]
    fn a_cancelled_crop_is_not_retried_on_cpu() {
        let mut attempts = 0;
        let outcome = recognize_with_cpu_retry(None, |_| {
            attempts += 1;
            Err(FormulaError::Cancelled)
        });
        assert!(matches!(outcome, Err(FormulaError::Cancelled)));
        assert_eq!(attempts, 1, "a stopped extraction must not start a second decode");
    }

    #[test]
    fn formula_decode_keeps_completed_equation() {
        let expected = [FIRST_CONTENT_TOKEN, FIRST_CONTENT_TOKEN + 1];
        let mut next = expected.into_iter().chain([EOS_TOKEN]);
        let tokens = decode_tokens(&|| false, |_| Ok(next.next().expect("decode must stop at EOS"))).unwrap();
        assert_eq!(tokens, expected);
    }

    #[test]
    fn post_process_collapses_bpe_spaces() {
        assert_eq!(post_process("E = m c ^ { 2 }"), "E=m c^{2}");
    }

    #[test]
    fn post_process_keeps_operatorname_groups() {
        let s = r"\operatorname* { l i m }";
        let out = post_process(s);
        assert!(out.starts_with(r"\operatorname*"), "got: {out}");
        assert!(!out.contains("{ l"), "inner spaces collapse: {out}");
    }

    #[test]
    fn post_process_preserves_explicit_space_command() {
        assert_eq!(post_process(r"a \ b"), r"a\ b");
    }

    #[test]
    fn models_cached_in_requires_every_file() {
        let dir = std::env::temp_dir().join(format!("xberg-formula-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!models_cached_in(Some(&dir)), "empty dir is not cached");
        for (name, ..) in MODEL_FILES {
            std::fs::write(dir.join(name), b"stub").unwrap();
        }
        assert!(models_cached_in(Some(&dir)), "all files present counts as cached");
        std::fs::remove_file(dir.join(MODEL_FILES[0].0)).unwrap();
        assert!(!models_cached_in(Some(&dir)), "one missing file breaks the cache");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn manifest_lists_every_model_file() {
        let m = manifest();
        assert_eq!(m.len(), 4);
        for entry in &m {
            assert_eq!(entry.family, ModelFamily::FormulaRecognition);
            assert_eq!(entry.source_url, format!("{RELEASE_BASE_URL}/{}", entry.relative_path));
            assert_eq!(
                entry.source_url,
                format!(
                    "https://github.com/{}/releases/download/{}/{}",
                    entry.repo, entry.revision, entry.relative_path
                )
            );
        }
        assert!(m.iter().all(|e| e.sha256.len() == 64));
    }

    #[test]
    fn bounded_cache_probe_does_not_hash_exact_size_artifacts() {
        let dir = tempfile::TempDir::new().unwrap();
        for (name, _, size) in MODEL_FILES {
            let file = std::fs::File::create(dir.path().join(name)).unwrap();
            file.set_len(size).unwrap();
        }

        assert_eq!(probe_models_in(Some(dir.path())), (MODEL_FILES.len(), 0, 0));
        assert!(!cached_models_verified_in(Some(dir.path())));
    }

    #[test]
    fn bounded_cache_probe_reports_wrong_size_artifact_invalid() {
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::write(dir.path().join(MODEL_FILES[0].0), b"truncated").unwrap();

        assert_eq!(probe_models_in(Some(dir.path())), (0, MODEL_FILES.len() - 1, 1));
    }

    #[test]
    fn gray_canvas_tensor_is_padded_and_normalized() {
        let mut img = RgbImage::from_pixel(100, 40, image::Rgb([255, 255, 255]));
        for x in 30..70 {
            img.put_pixel(x, 20, image::Rgb([0, 0, 0]));
        }
        let canvas = preprocess_gray(&img).expect("inked crop");
        let t = canvas.to_tensor(canvas.width, canvas.height);
        let shape = t.shape();
        assert_eq!(shape[0], 1);
        assert_eq!(shape[1], 1);
        assert_eq!(shape[2] % 32, 0);
        assert_eq!(shape[3] % 32, 0);
        let white = (1.0 - NORM_MEAN) / NORM_STD;
        assert!((t[[0, 0, 0, 0]] - white).abs() < 0.2, "border stays white-ish");
    }

    #[test]
    fn blank_crops_yield_no_canvas() {
        let blank = RgbImage::from_pixel(96, 48, image::Rgb([255, 255, 255]));
        assert!(preprocess_gray(&blank).is_none());
        let gray_flat = RgbImage::from_pixel(96, 48, image::Rgb([180, 180, 180]));
        assert!(preprocess_gray(&gray_flat).is_none());
    }

    #[test]
    fn low_contrast_sparse_ink_survives_normalization() {
        // A thin, low-contrast stroke: min-max normalization must amplify it
        // into recognizable ink instead of dropping the crop.
        let mut img = RgbImage::from_pixel(300, 120, image::Rgb([230, 230, 230]));
        for x in 40..260 {
            img.put_pixel(x, 60, image::Rgb([180, 180, 180]));
        }
        let canvas = preprocess_gray(&img).expect("sparse ink must survive");
        // The ink crop shrinks the canvas to the stroke plus border.
        assert!(canvas.height <= 1 + 2 * INK_BORDER);
    }

    #[test]
    fn dark_background_inverts() {
        let mut img = RgbImage::from_pixel(64, 32, image::Rgb([10, 10, 10]));
        for x in 20..44 {
            img.put_pixel(x, 16, image::Rgb([240, 240, 240]));
        }
        let canvas = preprocess_gray(&img).expect("inked");
        // After polarity correction the majority background is light.
        let light = canvas.pixels.pixels().filter(|p| p.0[0] > 128).count();
        assert!(light * 2 > canvas.pixels.len());
    }
}

#[cfg(all(
    test,
    feature = "tokio-runtime",
    not(target_arch = "wasm32"),
    any(feature = "ocr", feature = "ocr-wasm")
))]
#[path = "../../tests/support/formula_crop.rs"]
mod formula_crop;

#[cfg(test)]
mod cooldown_tests {
    use super::{
        AccelerationConfig, FailureScope, FormulaModelPaths, INIT_FAILURES, STUB_MODELS, cooldown_reason,
        recognize_crop_pooled, record_init_failure, record_session_outcome,
    };
    use crate::core::config::acceleration::ExecutionProviderType;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// The tests share the failure record and the model stub, so each holds this lock.
    static RECORD: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn accel(provider: ExecutionProviderType) -> Option<AccelerationConfig> {
        Some(AccelerationConfig {
            provider,
            ..Default::default()
        })
    }

    fn crop() -> image::RgbImage {
        image::RgbImage::new(8, 8)
    }

    /// Start a test with no recorded failure and the given model stub; the guard resets both.
    pub(super) struct Fixture {
        _guard: std::sync::MutexGuard<'static, ()>,
    }

    impl Fixture {
        pub(super) fn new(stub: fn() -> Result<FormulaModelPaths, String>) -> Self {
            let guard = RECORD.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            INIT_FAILURES
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clear();
            *STUB_MODELS.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(stub);
            Self { _guard: guard }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            INIT_FAILURES
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clear();
            *STUB_MODELS.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        }
    }

    fn init_cooling_down(accel: Option<&AccelerationConfig>) -> bool {
        cooldown_reason(accel).is_some()
    }

    #[test]
    fn automatic_inference_cooldown_requires_a_provider_failure() {
        use ort::ErrorCode;

        let coreml = "Non-zero status code returned while running graph_CoreML_0 node. \
                      Name:'CoreML_0' Status Message: Error executing model: provider stopped";
        let generic = "Non-zero status code returned while running Conv node. \
                       Name:'Conv' Status Message: incompatible shape";
        for (code, message, expected) in [
            (ErrorCode::ExecutionProviderFailure, "provider failed", true),
            (ErrorCode::DeviceReset, "reset", true),
            (ErrorCode::GenericFailure, coreml, true),
            (ErrorCode::GenericFailure, generic, false),
            (ErrorCode::InvalidArgument, coreml, false),
            (ErrorCode::ModelLoadCanceled, coreml, false),
        ] {
            assert_eq!(
                super::provider_inference_status(code, message),
                expected,
                "{code:?}: {message}"
            );
        }
        assert!(!super::provider_inference_failure(&super::LayoutError::InvalidOutput(
            "bad tensor".into()
        )));
    }

    static DOWNLOADS: AtomicUsize = AtomicUsize::new(0);

    fn download_fails() -> Result<FormulaModelPaths, String> {
        DOWNLOADS.fetch_add(1, Ordering::SeqCst);
        Err("model download timed out".to_string())
    }

    #[cfg(any(feature = "ocr", feature = "ocr-wasm"))]
    #[test]
    fn a_failed_download_is_tried_once_per_window_even_with_the_cpu_retry() {
        let _fixture = Fixture::new(download_fails);
        DOWNLOADS.store(0, Ordering::SeqCst);

        // Three regions, each with the automatic provider and its CPU retry.
        for region in 1..=3 {
            let outcome =
                super::recognize_with_cpu_retry(None, |attempt| recognize_crop_pooled(&crop(), attempt, None));
            assert!(outcome.is_err(), "region {region} cannot recognize without the models");
        }
        assert_eq!(
            DOWNLOADS.load(Ordering::SeqCst),
            1,
            "one download attempt in the window, as without the CPU retry"
        );

        // The window ends: the next call tries the download again.
        for (at, _) in INIT_FAILURES.lock().unwrap().iter_mut() {
            *at = web_time::Instant::now() - super::INIT_RETRY_COOLDOWN - std::time::Duration::from_secs(1);
        }
        assert!(recognize_crop_pooled(&crop(), None, None).is_err());
        assert_eq!(DOWNLOADS.load(Ordering::SeqCst), 2, "the cooldown ends");
    }

    static LOADS: AtomicUsize = AtomicUsize::new(0);

    fn models_that_do_not_load() -> Result<FormulaModelPaths, String> {
        LOADS.fetch_add(1, Ordering::SeqCst);
        let missing = std::path::PathBuf::from("/nonexistent-formula-models");
        Ok(FormulaModelPaths {
            resizer: missing.join("image_resizer.onnx"),
            encoder: missing.join("encoder.onnx"),
            decoder: missing.join("decoder.onnx"),
            tokenizer: missing.join("tokenizer.json"),
        })
    }

    #[test]
    fn a_failed_session_build_stops_only_the_acceleration_it_failed_with() {
        let _fixture = Fixture::new(models_that_do_not_load);
        LOADS.store(0, Ordering::SeqCst);
        let coreml = accel(ExecutionProviderType::CoreMl);
        let cpu = accel(ExecutionProviderType::Cpu);

        let first = recognize_crop_pooled(&crop(), coreml.as_ref(), None)
            .expect_err("the load fails")
            .to_string();
        assert!(first.contains("formula model load failed"), "{first}");
        assert_eq!(LOADS.load(Ordering::SeqCst), 1);

        let again = recognize_crop_pooled(&crop(), coreml.as_ref(), None)
            .expect_err("Core ML waits")
            .to_string();
        assert!(again.contains("failed recently"), "{again}");
        assert_eq!(
            LOADS.load(Ordering::SeqCst),
            1,
            "Core ML does not load again inside the window"
        );

        let retry = recognize_crop_pooled(&crop(), cpu.as_ref(), None)
            .expect_err("the stub models do not load")
            .to_string();
        assert!(retry.contains("formula model load failed"), "{retry}");
        assert_eq!(
            LOADS.load(Ordering::SeqCst),
            2,
            "a CPU retry is not refused by the Core ML failure"
        );

        assert!(
            init_cooling_down(coreml.as_ref()),
            "the CPU attempt leaves the Core ML record in place"
        );
        assert!(init_cooling_down(cpu.as_ref()));
        assert!(!init_cooling_down(None), "automatic is a different acceleration");
    }

    #[test]
    fn a_failure_entry_replaces_only_its_own_scope() {
        let _fixture = Fixture::new(download_fails);
        let coreml = accel(ExecutionProviderType::CoreMl);
        let cpu = accel(ExecutionProviderType::Cpu);

        record_init_failure(FailureScope::Acceleration(coreml.clone()));
        record_init_failure(FailureScope::Acceleration(cpu.clone()));
        assert!(
            init_cooling_down(coreml.as_ref()),
            "a CPU failure does not replace the Core ML entry"
        );
        assert!(init_cooling_down(cpu.as_ref()));

        record_init_failure(FailureScope::Models);
        assert!(init_cooling_down(None), "a failed download stops every acceleration");
        assert_eq!(INIT_FAILURES.lock().unwrap().len(), 3, "three scopes, one entry each");
        record_init_failure(FailureScope::Models);
        assert_eq!(
            INIT_FAILURES.lock().unwrap().len(),
            3,
            "the same scope replaces its entry"
        );
    }

    #[test]
    fn a_session_that_loads_ends_only_its_own_cooldown() {
        let _fixture = Fixture::new(download_fails);
        let coreml = accel(ExecutionProviderType::CoreMl);
        let cpu = accel(ExecutionProviderType::Cpu);
        record_session_outcome(coreml.as_ref(), false);
        record_session_outcome(cpu.as_ref(), false);

        record_session_outcome(cpu.as_ref(), true);
        assert!(
            !init_cooling_down(cpu.as_ref()),
            "a load that works after a load that failed ends the cooldown"
        );
        assert!(
            init_cooling_down(coreml.as_ref()),
            "a CPU success does not clear a Core ML failure"
        );

        record_session_outcome(None, false);
        assert!(init_cooling_down(None), "a session that fails is recorded");
        record_init_failure(FailureScope::Models);
        record_session_outcome(coreml.as_ref(), true);
        assert!(
            !init_cooling_down(coreml.as_ref()),
            "a working load proves the models are there"
        );
    }

    #[cfg(any(feature = "ocr", feature = "ocr-wasm"))]
    #[test]
    #[serial_test::serial]
    fn the_environment_override_stops_the_cpu_retry_at_the_formula_entry() {
        let _fixture = Fixture::new(download_fails);
        #[allow(unsafe_code)]
        unsafe {
            std::env::set_var("XBERG_ORT_EP", "auto");
        }
        let mut attempts = 0;
        let outcome = super::recognize_with_cpu_retry(None, |_| {
            attempts += 1;
            Err(super::FormulaError::Failed("session failed".to_string()))
        });
        #[allow(unsafe_code)]
        unsafe {
            std::env::remove_var("XBERG_ORT_EP");
        }
        assert_eq!(outcome.expect_err("both fail").to_string(), "session failed");
        assert_eq!(attempts, 1, "an override is an explicit provider: no CPU retry");
    }
}

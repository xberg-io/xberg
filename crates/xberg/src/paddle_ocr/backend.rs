//! PaddleOCR backend implementation.
//!
//! This module implements the `OcrBackend` trait for PaddleOCR using ONNX Runtime.
//! PaddleOCR provides excellent recognition quality, especially for CJK languages.
//!
//! The backend maintains a pool of OCR engines keyed by script family.
//! Each family gets its own lazily-initialized engine with the appropriate
//! recognition model and character dictionary.

use ahash::AHashMap;
use async_trait::async_trait;
use std::borrow::Cow;
#[cfg(feature = "paddle-ocr-ort")]
use std::cell::RefCell;
use std::collections::VecDeque;
use std::panic::catch_unwind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

// Acceleration/execution-provider hook is ORT-only: the tract backend is CPU-only and
// never reads this thread-local (see `init_engine_tract`, which ignores acceleration
// rather than erroring).
#[cfg(feature = "paddle-ocr-ort")]
thread_local! {
    static PADDLE_TL_ACCEL: RefCell<Option<crate::core::config::acceleration::AccelerationConfig>> = const { RefCell::new(None) };
    static PADDLE_TL_OPTIONS: RefCell<crate::inference::options::OrtSessionOptions> =
        const { RefCell::new(crate::inference::options::OrtSessionOptions::DEFAULT) };
}

/// Carries the option snapshot taken for the engine pool key to every session the
/// hook builds, so det, cls and rec cannot observe a later change.
#[cfg(feature = "paddle-ocr-ort")]
struct PaddleOptionsGuard {
    previous: crate::inference::options::OrtSessionOptions,
}

#[cfg(feature = "paddle-ocr-ort")]
impl PaddleOptionsGuard {
    fn set(options: crate::inference::options::OrtSessionOptions) -> Self {
        Self {
            previous: PADDLE_TL_OPTIONS.with(|cell| std::mem::replace(&mut *cell.borrow_mut(), options)),
        }
    }
}

#[cfg(feature = "paddle-ocr-ort")]
impl Drop for PaddleOptionsGuard {
    fn drop(&mut self) {
        PADDLE_TL_OPTIONS.with(|cell| *cell.borrow_mut() = std::mem::take(&mut self.previous));
    }
}

#[cfg(feature = "paddle-ocr-ort")]
type PaddleBuilderHook =
    fn(ort::session::builder::SessionBuilder) -> std::result::Result<ort::session::builder::SessionBuilder, ort::Error>;

/// `None` (ORT's default session recipe) unless an acceleration or a non-default option
/// set needs the hook.
#[cfg(feature = "paddle-ocr-ort")]
fn paddle_builder_hook(
    accel_configured: bool,
    options: &crate::inference::options::OrtSessionOptions,
) -> Option<PaddleBuilderHook> {
    (accel_configured || !(options.memory_pattern && options.cpu_arena)).then_some(paddle_accel_builder_fn)
}

#[cfg(feature = "paddle-ocr-ort")]
fn paddle_accel_builder_fn(
    builder: ort::session::builder::SessionBuilder,
) -> std::result::Result<ort::session::builder::SessionBuilder, ort::Error> {
    let accel = PADDLE_TL_ACCEL.with(|cell| cell.borrow().clone());
    let builder = if let Some(accel) = accel {
        crate::inference::discovery::apply_resolved_execution_provider(builder, accel.provider, accel.device_id)?
    } else {
        builder
    };
    apply_paddle_session_options(builder, &PADDLE_TL_OPTIONS.with(|cell| cell.borrow().clone()))
}

#[cfg(feature = "paddle-ocr-ort")]
const PADDLE_DETECTOR_MEMORY_PATTERN_ENV: &str = "XBERG_PADDLE_DETECTOR_MEMORY_PATTERN";

#[cfg(feature = "paddle-ocr-ort")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DetectorMemoryPattern {
    Inherit,
    Disabled,
}

#[cfg(feature = "paddle-ocr-ort")]
struct PaddleOrtSessionConfig {
    acceleration: Option<crate::core::config::acceleration::AccelerationConfig>,
    detector_memory: DetectorMemoryPattern,
}

#[cfg(feature = "paddle-ocr-ort")]
impl DetectorMemoryPattern {
    fn resolve(
        value: Option<&std::ffi::OsStr>,
        acceleration: Option<&crate::core::config::acceleration::AccelerationConfig>,
        options: &crate::inference::options::OrtSessionOptions,
    ) -> Result<Self> {
        use crate::core::config::acceleration::ExecutionProviderType;

        let Some(value) = value else {
            return Ok(Self::Inherit);
        };
        match value.to_str().map(str::trim) {
            Some("" | "on") => Ok(Self::Inherit),
            Some("off") => Ok(
                if options.memory_pattern
                    && acceleration.is_some_and(|accel| accel.provider == ExecutionProviderType::Cpu)
                {
                    Self::Disabled
                } else {
                    Self::Inherit
                },
            ),
            _ => Err(crate::XbergError::validation(format!(
                "{PADDLE_DETECTOR_MEMORY_PATTERN_ENV} expects 'off' or 'on'"
            ))),
        }
    }

    fn pool_key(self, mut key: String) -> String {
        if self == Self::Disabled {
            key.push_str("/det-mp0");
        }
        key
    }

    fn builder_hooks(self, standard: Option<PaddleBuilderHook>) -> [Option<PaddleBuilderHook>; 3] {
        let detector = if self == Self::Disabled {
            Some(paddle_detector_without_memory_pattern as PaddleBuilderHook)
        } else {
            standard
        };
        [detector, standard, standard]
    }
}

#[cfg(feature = "paddle-ocr-ort")]
fn paddle_detector_without_memory_pattern(
    builder: ort::session::builder::SessionBuilder,
) -> std::result::Result<ort::session::builder::SessionBuilder, ort::Error> {
    let builder = paddle_accel_builder_fn(builder)?
        .with_memory_pattern(false)
        .map_err(|error| ort::Error::new(error.message()))?;
    tracing::debug!(target: "xberg::paddle::memory", memory_pattern = false, "PaddleOCR detector ORT session");
    Ok(builder)
}

#[cfg(feature = "paddle-ocr-ort")]
fn paddle_ort_acceleration(
    accel: Option<&crate::core::config::acceleration::AccelerationConfig>,
) -> std::result::Result<
    Option<crate::core::config::acceleration::AccelerationConfig>,
    crate::inference::discovery::InvalidProviderOverride,
> {
    use crate::core::config::acceleration::AccelerationConfig;

    let provider = crate::inference::discovery::validated_execution_provider_override()?;
    Ok(provider.map_or_else(
        || accel.cloned(),
        |provider| {
            Some(AccelerationConfig {
                provider,
                device_id: accel.map_or(0, |config| config.device_id),
            })
        },
    ))
}

/// Apply the process-wide memory options to a PaddleOCR session builder; a default
/// option set leaves the builder untouched.
#[cfg(feature = "paddle-ocr-ort")]
fn apply_paddle_session_options(
    mut builder: ort::session::builder::SessionBuilder,
    options: &crate::inference::options::OrtSessionOptions,
) -> std::result::Result<ort::session::builder::SessionBuilder, ort::Error> {
    if !options.memory_pattern {
        builder = builder
            .with_memory_pattern(false)
            .map_err(|e| ort::Error::new(e.message()))?;
    }
    if !options.cpu_arena {
        builder = builder
            .with_execution_providers([ort::ep::CPU::default().with_arena_allocator(false).build()])
            .map_err(|e| ort::Error::new(e.message()))?;
    }
    Ok(builder)
}

/// Pool-key suffix for a non-default option set; empty for the defaults so existing keys
/// are unchanged.
fn session_options_pool_suffix(options: &crate::inference::options::OrtSessionOptions) -> String {
    if options.memory_pattern && options.cpu_arena {
        String::new()
    } else {
        format!(
            "/mp{}-arena{}",
            u8::from(options.memory_pattern),
            u8::from(options.cpu_arena)
        )
    }
}

use super::line_columns;
use crate::Result;
use crate::core::config::OcrConfig;
use crate::core::config::ocr::options::{PaddleOptions, parse_backend_options};
use crate::error::{ClassifiedFailure, FailureKind};
use crate::image::deskew::PaddleDeskewFailure;
use crate::models::download::VerifiedSnapshot;
use crate::ocr::conversion::{detailed_text_block_to_elements, elements_to_hocr_words};
use crate::ocr::table::drop_document_elements_claimed_by_tables;
use crate::ocr::table::{RegionCells, accept_region_cells, pixel_table_bbox, word_region_bounds};
use crate::plugins::{OcrBackend, OcrBackendType, OcrPageRead, Plugin};
use crate::table_core::reconstruct_table;
use crate::text::language_codes::to_iso639_3;
#[cfg(test)]
use crate::types::OcrElementLevel;
use crate::types::{ExtractedDocument, FormatMetadata, Metadata, OcrElement, OcrElementConfig, OcrMetadata, Table};

#[cfg(test)]
use super::config::DEFAULT_RECOGNITION_BATCH_SIZE;
use super::config::{MAX_RECOGNITION_BATCH_SIZE, MIN_RECOGNITION_BATCH_SIZE, PaddleInferenceBackend, PaddleOcrConfig};
use super::model_manager::{ModelManager, ResolvedRecModel};
use super::{language_to_script_family, map_language_code};

use xberg_paddle_ocr::PaddleOcrEngine;

#[path = "ruled_punctuation.rs"]
mod ruled_punctuation;

type InitCell<T> = Arc<once_cell::sync::OnceCell<T>>;
type InitPool<T> = Mutex<AHashMap<String, InitCell<T>>>;
const MODEL_CONTEXT_CAPACITY: usize = 4;
const DOCUMENT_ORIENTATION_CACHE_CAPACITY: usize = 4;

struct BoundedInitPoolState<T> {
    entries: AHashMap<String, InitCell<T>>,
    recency: VecDeque<String>,
}

struct BoundedInitPool<T> {
    state: Mutex<BoundedInitPoolState<T>>,
    capacity: usize,
}

impl<T> BoundedInitPool<T> {
    fn new(capacity: usize) -> Self {
        Self {
            state: Mutex::new(BoundedInitPoolState {
                entries: AHashMap::with_capacity(capacity),
                recency: VecDeque::with_capacity(capacity),
            }),
            capacity,
        }
    }

    fn cell(&self, key: &str) -> std::result::Result<Option<InitCell<T>>, String> {
        let mut state = self.state.lock().map_err(|error| error.to_string())?;
        if let Some(cell) = state.entries.get(key).cloned() {
            state.recency.retain(|cached_key| cached_key != key);
            state.recency.push_back(key.to_string());
            return Ok(Some(cell));
        }

        if state.entries.len() == self.capacity {
            let evicted = state.recency.iter().find_map(|cached_key| {
                state
                    .entries
                    .get(cached_key)
                    .filter(|cell| Arc::strong_count(cell) == 1)
                    .map(|_| cached_key.clone())
            });
            let Some(evicted) = evicted else {
                return Ok(None);
            };
            state.recency.retain(|cached_key| cached_key != &evicted);
            state.entries.remove(&evicted);
        }

        let cell = Arc::new(once_cell::sync::OnceCell::new());
        state.entries.insert(key.to_string(), Arc::clone(&cell));
        state.recency.push_back(key.to_string());
        Ok(Some(cell))
    }

    #[cfg(test)]
    fn len(&self) -> std::result::Result<usize, String> {
        self.state
            .lock()
            .map(|state| state.entries.len())
            .map_err(|error| error.to_string())
    }
}

static LIVE_MODEL_CONTEXTS: Mutex<Vec<std::sync::Weak<PaddleModelContext>>> = Mutex::new(Vec::new());

/// Drop every pooled PaddleOCR engine so the next request rebuilds with the current
/// session options. Returns the number of engines removed; a caller still holding an
/// engine keeps it alive until it drops it.
pub(crate) fn clear_paddle_engine_caches() -> usize {
    let pid = crate::fork_safety::current_pid();
    let mut live = LIVE_MODEL_CONTEXTS.lock().unwrap_or_else(|e| e.into_inner());
    live.retain(|weak| weak.strong_count() > 0);
    live.iter()
        .filter_map(std::sync::Weak::upgrade)
        .map(|context| {
            // An inherited context still owns the parent's inference sessions; dropping them in a forked
            // child can hang. The child abandons it on its next request, so leave it intact here.
            if context.owner_pid != pid {
                return 0;
            }
            let mut pool = context.engine_pool.lock().unwrap_or_else(|e| e.into_inner());
            let removed = pool.len();
            pool.clear();
            removed
        })
        .sum()
}

struct PaddleModelContext {
    owner_pid: u32,
    cache_dir: PathBuf,
    model_manager: ModelManager,
    shared_paths: InitPool<SharedEngineModels>,
    engine_pool: InitPool<Arc<PaddleOcrEngine>>,
    doc_ori_detectors: BoundedInitPool<crate::doc_orientation::DocOrientationDetector>,
}

struct PaddleOcrExecution {
    context: Arc<PaddleModelContext>,
    config: Arc<PaddleOcrConfig>,
    acceleration: Option<crate::core::config::acceleration::AccelerationConfig>,
    /// Level a skewed raster before detection, see `crate::image::deskew`.
    deskew: bool,
}

impl PaddleModelContext {
    #[cfg(test)]
    fn new(cache_dir: PathBuf) -> Self {
        Self::new_for_pid(crate::fork_safety::current_pid(), cache_dir)
    }

    fn new_for_pid(owner_pid: u32, cache_dir: PathBuf) -> Self {
        Self {
            owner_pid,
            model_manager: ModelManager::new(cache_dir.clone()),
            cache_dir,
            shared_paths: Mutex::new(AHashMap::new()),
            engine_pool: Mutex::new(AHashMap::new()),
            doc_ori_detectors: BoundedInitPool::new(DOCUMENT_ORIENTATION_CACHE_CAPACITY),
        }
    }
}

struct PaddleModelContextCache {
    owner_pid: u32,
    entries: AHashMap<PathBuf, Arc<PaddleModelContext>>,
    recency: VecDeque<PathBuf>,
}

impl PaddleOcrBackend {
    /// [`clear_paddle_engine_caches`] for the crate root, which reaches this module through the
    /// backend type in every engine build.
    pub(crate) fn clear_engine_caches() -> usize {
        clear_paddle_engine_caches()
    }
}

impl PaddleModelContextCache {
    fn new() -> Self {
        Self::new_for_pid(crate::fork_safety::current_pid())
    }

    fn new_for_pid(owner_pid: u32) -> Self {
        Self {
            owner_pid,
            entries: AHashMap::with_capacity(MODEL_CONTEXT_CAPACITY),
            recency: VecDeque::with_capacity(MODEL_CONTEXT_CAPACITY),
        }
    }

    fn context(&mut self, cache_dir: &Path) -> Option<Arc<PaddleModelContext>> {
        self.context_for_pid(crate::fork_safety::current_pid(), cache_dir)
    }

    fn context_for_pid(&mut self, pid: u32, cache_dir: &Path) -> Option<Arc<PaddleModelContext>> {
        if self.owner_pid != pid {
            // Contexts inherited from the parent hold its ORT sessions. Leak their Arcs rather than
            // dropping them in the child, and start the child with an empty context cache.
            let inherited = std::mem::take(&mut self.entries);
            for (_, context) in inherited {
                crate::fork_safety::drop_or_leak_for_pid(pid, context.owner_pid, context);
            }
            self.recency.clear();
            self.owner_pid = pid;
        }
        if let Some(context) = self.entries.get(cache_dir).cloned() {
            self.recency.retain(|path| path != cache_dir);
            self.recency.push_back(cache_dir.to_path_buf());
            return Some(context);
        }

        if self.entries.len() == MODEL_CONTEXT_CAPACITY {
            let evicted = self.recency.iter().find_map(|path| {
                self.entries
                    .get(path)
                    .filter(|context| Arc::strong_count(context) == 1)
                    .map(|_| path.clone())
            })?;
            self.recency.retain(|path| path != &evicted);
            self.entries.remove(&evicted);
        }

        let cache_dir = cache_dir.to_path_buf();
        let context = Arc::new(PaddleModelContext::new_for_pid(pid, cache_dir.clone()));
        {
            // Drop the references of evicted contexts before appending, so the registry is
            // bounded by the live contexts rather than by every admission since startup.
            let mut live = LIVE_MODEL_CONTEXTS.lock().unwrap_or_else(|e| e.into_inner());
            live.retain(|weak| weak.strong_count() > 0);
            live.push(Arc::downgrade(&context));
        }
        self.entries.insert(cache_dir.clone(), Arc::clone(&context));
        self.recency.push_back(cache_dir);
        Some(context)
    }
}

#[cfg(feature = "paddle-ocr-ort")]
struct PaddleAccelerationGuard {
    previous: Option<crate::core::config::acceleration::AccelerationConfig>,
}

#[cfg(feature = "paddle-ocr-ort")]
impl PaddleAccelerationGuard {
    fn set(acceleration: Option<crate::core::config::acceleration::AccelerationConfig>) -> Self {
        let previous = PADDLE_TL_ACCEL.with(|cell| cell.replace(acceleration));
        Self { previous }
    }
}

#[cfg(feature = "paddle-ocr-ort")]
impl Drop for PaddleAccelerationGuard {
    fn drop(&mut self) {
        PADDLE_TL_ACCEL.with(|cell| {
            cell.replace(self.previous.take());
        });
    }
}

fn init_cell_for_key<T>(pool: &InitPool<T>, key: &str) -> std::result::Result<InitCell<T>, String> {
    let mut pool = pool.lock().map_err(|error| error.to_string())?;
    if let Some(cell) = pool.get(key) {
        return Ok(Arc::clone(cell));
    }

    let cell = Arc::new(once_cell::sync::OnceCell::new());
    pool.insert(key.to_string(), Arc::clone(&cell));
    Ok(cell)
}

async fn run_orientation_blocking<T, F>(operation: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T> + Send + 'static,
{
    tokio::task::spawn_blocking(operation)
        .await
        .map_err(crate::core::runtime::join_error)?
}

fn engine_pool_key(
    version: &str,
    tier: &str,
    model_key: &str,
    accel: Option<&crate::core::config::acceleration::AccelerationConfig>,
    backend: PaddleInferenceBackend,
    options: &crate::inference::options::OrtSessionOptions,
) -> String {
    let accel_key = acceleration_pool_key(accel);
    // ~keep A build can compile both `paddle-ocr-ort` and `paddle-ocr-tract` together (native
    // parity benchmarks); fold the resolved backend into the key so the pool never hands
    // back an engine constructed on the other engine.
    let (backend_key, options_suffix) = match backend {
        PaddleInferenceBackend::Ort => ("ort", session_options_pool_suffix(options)),
        PaddleInferenceBackend::Tract => ("tract", String::new()),
    };
    format!("{version}/{tier}/{model_key}/{accel_key}/{backend_key}{options_suffix}")
}

/// The pool key of the engine a read uses, from its [`engine_pool_key`] and its `use_angle_cls`.
/// An engine built for a read without angle classification holds no classifier, so it never
/// serves a read that runs one. Unchanged when off so existing keys are unchanged.
fn classifier_pool_key(engine_key: String, angle_classifier: bool) -> String {
    if angle_classifier {
        engine_key + "/cls"
    } else {
        engine_key
    }
}

/// The detection model every engine of a model version and tier loads, and the angle classifier
/// when the reads of that pool entry run one. A read without angle classification never resolves
/// the classifier, so it neither downloads nor hashes it.
#[derive(Clone)]
struct SharedEngineModels {
    det_model: PathBuf,
    cls_model: Option<PathBuf>,
}

/// The pool key of the shared models a read resolves: the classifier mode, then the model
/// version and tier each prefixed by its length. No two distinct (mode, version, tier) triples
/// share a key, whatever characters the version or tier hold.
fn shared_models_key(config: &PaddleOcrConfig, angle_classifier: bool) -> String {
    let mode = if angle_classifier { "cls" } else { "plain" };
    let (version, tier) = (&config.model_version, &config.model_tier);
    format!("{mode}:{}:{version}:{}:{tier}", version.len(), tier.len())
}

/// Resolves the shared models of one read, asking for the classifier only when it runs.
fn resolve_shared_models(
    angle_classifier: bool,
    ensure_det_model: impl FnOnce() -> Result<PathBuf>,
    ensure_cls_model: impl FnOnce() -> Result<PathBuf>,
) -> Result<SharedEngineModels> {
    Ok(SharedEngineModels {
        det_model: ensure_det_model()?,
        cls_model: if angle_classifier {
            Some(ensure_cls_model()?)
        } else {
            None
        },
    })
}

/// The model files one engine loads. `cls_model` is `None` for an engine whose reads skip angle
/// classification, which then loads no textline-orientation classifier.
struct EngineModels<'a> {
    det_model: &'a Path,
    cls_model: Option<&'a Path>,
    rec: &'a ResolvedRecModel,
}

/// Fails when a model file an engine just loaded is not the one whose checksum was verified.
fn confirm_models_unchanged(loaded: &[VerifiedSnapshot]) -> Result<()> {
    for model in loaded {
        model.check_unchanged().map_err(|reason| crate::XbergError::Ocr {
            message: format!(
                "PaddleOCR model {} changed while it was loaded: {reason}",
                model.path().display()
            ),
            source: Some(Box::new(reason)),
        })?;
    }
    Ok(())
}

fn engine_init_error(
    family: &str,
    model_key: &str,
    backend: &str,
    error: xberg_paddle_ocr::OcrError,
) -> crate::XbergError {
    let message =
        format!("Failed to initialize PaddleOCR models for {family} ({model_key}) on the {backend} backend: {error}");
    let cause = ClassifiedFailure::new(FailureKind::ModelLoad, message.clone(), Some(Box::new(error)));
    crate::XbergError::Ocr {
        message,
        source: Some(Box::new(cause)),
    }
}

/// Passes an engine start's outcome through, forgetting the shared paths cached under
/// `shared_key` when it failed. A start that fails after resolving them (a model changed while
/// loading, a file missing from the cache, a snapshot that cannot be taken) would otherwise fail
/// the same way on every retry; a fresh resolution re-hashes the files and downloads them again
/// if they are bad.
fn forget_shared_on_failure<T>(
    outcome: Result<T>,
    shared_paths: &InitPool<SharedEngineModels>,
    shared_key: &str,
) -> Result<T> {
    if outcome.is_err() {
        shared_paths
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(shared_key);
    }
    outcome
}

/// A snapshot of a model file for the load check: the file's verification record, or a fresh
/// hash against its pinned checksum when it has none.
fn snapshot_verified_model(path: &Path) -> Result<VerifiedSnapshot> {
    let expected = ModelManager::pinned_sha256(path).ok_or_else(|| crate::XbergError::Ocr {
        message: format!("PaddleOCR model {} has no pinned checksum", path.display()),
        source: None,
    })?;
    VerifiedSnapshot::take_verified(path, &expected, &path.display().to_string()).map_err(|error| {
        crate::XbergError::Ocr {
            message: error.to_string(),
            source: Some(Box::new(error)),
        }
    })
}

/// What a read finds in the engine pool.
enum EngineAdmission {
    /// A built classified engine that serves a read without angle classification.
    Reuse(Arc<PaddleOcrEngine>),
    /// The cell under the plan's own key, which the read builds into.
    Build(InitCell<Arc<PaddleOcrEngine>>),
}

/// Admits a read to the pool in one step under its lock. A plain read finds a built classified
/// sibling and reuses it, and never inserts a plain cell beside one, so no classified build can
/// finish between the check and the insertion and leave two engines.
fn admit_engine(
    pool: &InitPool<Arc<PaddleOcrEngine>>,
    plan: &EnginePlan,
) -> std::result::Result<EngineAdmission, String> {
    let mut pool = pool.lock().map_err(|error| error.to_string())?;
    if !plan.angle_classifier
        && let Some(engine) = pool.get(&plan.classified_key).and_then(|cell| cell.get())
    {
        return Ok(EngineAdmission::Reuse(Arc::clone(engine)));
    }
    let cell = pool
        .entry(plan.pool_key.clone())
        .or_insert_with(|| Arc::new(once_cell::sync::OnceCell::new()));
    Ok(EngineAdmission::Build(Arc::clone(cell)))
}

/// Drops the plain sibling of a built classified engine from the pool: a plain read is served by
/// the classified engine, so the sibling would only keep a second set of detector and recognition
/// sessions alive. Run after a build of either kind, it covers both orders of completion; reads
/// still holding the plain engine keep their `Arc`.
fn drop_plain_sibling(pool: &InitPool<Arc<PaddleOcrEngine>>, plan: &EnginePlan) {
    let mut pool = pool.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let classified_built = if plan.angle_classifier {
        true
    } else {
        pool.get(&plan.classified_key).is_some_and(|cell| cell.get().is_some())
    };
    if classified_built {
        pool.remove(&plan.plain_key);
    }
}

/// The engine already built under `key`, if any.
#[cfg(test)]
fn built_engine(pool: &InitPool<Arc<PaddleOcrEngine>>, key: &str) -> Option<Arc<PaddleOcrEngine>> {
    let pool = pool.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    pool.get(key)?.get().cloned()
}

/// The engine a read uses: its pool key and the models it loads, both decided by the read's
/// `use_angle_cls`, so the classifier is loaded exactly for the engines whose key says so.
struct EnginePlan {
    pool_key: String,
    /// The pool key of the classifier-carrying sibling of this engine. Such an engine can serve a
    /// read without angle classification, which never consults its classifier.
    classified_key: String,
    /// The pool key of the sibling built without the classifier, which a classified engine
    /// replaces.
    plain_key: String,
    angle_classifier: bool,
}

impl EnginePlan {
    fn new(config: &PaddleOcrConfig, engine_key: String) -> Self {
        let angle_classifier = config.use_angle_cls;
        Self {
            classified_key: classifier_pool_key(engine_key.clone(), true),
            plain_key: engine_key.clone(),
            pool_key: classifier_pool_key(engine_key, angle_classifier),
            angle_classifier,
        }
    }

    fn models<'a>(&self, shared: &'a SharedEngineModels, rec: &'a ResolvedRecModel) -> EngineModels<'a> {
        EngineModels {
            det_model: &shared.det_model,
            cls_model: shared.cls_model.as_deref().filter(|_| self.angle_classifier),
            rec,
        }
    }
}

fn acceleration_pool_key(accel: Option<&crate::core::config::acceleration::AccelerationConfig>) -> String {
    use crate::core::config::acceleration::ExecutionProviderType;

    match accel.map(|config| (&config.provider, config.device_id)) {
        Some((ExecutionProviderType::Cuda, device_id)) => format!("cuda:{device_id}"),
        Some((ExecutionProviderType::TensorRt, device_id)) => format!("tensorrt:{device_id}"),
        Some((ExecutionProviderType::CoreMl, _)) => "coreml".to_string(),
        Some((ExecutionProviderType::Auto, _)) => "auto".to_string(),
        Some((ExecutionProviderType::Cpu, _)) | None => "cpu".to_string(),
    }
}

/// Intra-op thread count for PaddleOCR's shared inference session.
///
/// PaddleOCR keeps one session per model per pool key, and `OrtBackend` guards it with a
/// `Mutex` because `ort::Session::run` takes `&mut self` (ort 2.0.0-rc.13). Concurrent page
/// OCR therefore serializes on that mutex, so the session is always exactly one worker and can
/// safely claim the whole process budget — the same shape `layout/engine.rs::from_config` and
/// `inference/ort/backend.rs` already use. The previous hardcoded `1` left it single-core.
///
/// If layout detection and PaddleOCR are ever made to run concurrently (today PaddleOCR's
/// per-page `join_set` in `extractors/pdf/ocr.rs` only reaches this session after layout's own
/// pass), this must go through `resolve_batch_execution_plan` instead, or two full-budget
/// sessions could oversubscribe the process.
///
/// The `tract` backend takes the same `num_thread` parameter but ignores it (`TractBackend::load`).
fn paddle_inference_thread_count() -> usize {
    paddle_session_thread_budget(crate::core::config::concurrency::active_thread_budget())
}

/// Pure core of [`paddle_inference_thread_count`], split out so the policy is testable
/// without a live ORT session or host-CPU detection.
fn paddle_session_thread_budget(total_budget: usize) -> usize {
    total_budget.max(1)
}

use crate::ocr_metadata_keys::OCR_ORIENTATION_CONFIDENCE_METADATA_KEY as ORIENTATION_CONFIDENCE_METADATA_KEY;
const VERTICAL_TEXT_MIN_ASPECT_RATIO: f32 = 1.5;
const VERTICAL_COLUMN_MIN_OVERLAP_RATIO: f32 = 0.5;
/// A box belongs to the same visual line when its vertical center is within half a line
/// height of the other box's center. Mirrors the same-line rule in `sceptre_ocr::blocks`.
const SAME_LINE_YCENTER_RATIO: f64 = 0.5;

#[derive(Clone, Copy, Default)]
struct VisualBounds {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

impl VisualBounds {
    fn height(&self) -> f64 {
        self.bottom - self.top
    }

    fn width(&self) -> f64 {
        self.right - self.left
    }

    fn center_y(&self) -> f64 {
        (self.top + self.bottom) / 2.0
    }

    fn is_vertical(&self) -> bool {
        self.height() > 0.0 && self.height() >= self.width() * f64::from(VERTICAL_TEXT_MIN_ASPECT_RATIO)
    }

    fn same_line(&self, other: &Self) -> bool {
        let self_height = self.height();
        let other_height = other.height();
        if self_height <= 0.0 || other_height <= 0.0 {
            return false;
        }
        let tolerance = self_height.min(other_height) * SAME_LINE_YCENTER_RATIO;
        (self.center_y() - other.center_y()).abs() <= tolerance
    }
}

/// Pixel tolerance for grouping word left-edges into the same table column
/// (see [`crate::table_core::detect_columns`]), used by the table-detection loop in
/// [`PaddleOcrBackend::process_image`].
///
/// Measured on the two fixtures this module's table tests use (real PaddleOCR word geometry from
/// `ocr_image.tiff`'s dense numeric stock table and page 1 of `ordinance_2197_scanned.pdf`'s
/// prose): widening this past 20px consistently merges *different* real columns together on the
/// stock table (its side-by-side sub-tables and mixed text/numeric columns sit closer together
/// than a single generic threshold can separate), which lowers the reconstructed grid's numeric
/// cell fraction and makes it *less* likely to clear `post_process_table`'s validation, not more.
/// 20px is kept unchanged from the pre-fix value; the discriminator below, not this threshold, is
/// what tells the resulting grid apart from a fabricated one.
const TABLE_COLUMN_ALIGNMENT_THRESHOLD_PX: u32 = 20;

/// The page a worker recognizes: pixels already decoded for orientation detection, or a source
/// still to decode. Cloning a source shares its bytes.
#[derive(Clone)]
enum PageInput {
    Decoded {
        image: Arc<image::RgbImage>,
        retained_source_bytes: u64,
    },
    Encoded(bytes::Bytes),
    Raster(Arc<crate::plugins::OcrRaster>),
}

impl PageInput {
    /// The encoded form of the page, empty when the page arrived as pixels.
    fn encoded_bytes(&self) -> &[u8] {
        match self {
            PageInput::Encoded(bytes) => bytes,
            PageInput::Decoded { .. } | PageInput::Raster(_) => &[],
        }
    }

    /// Preserve the raster route when orientation did not produce distinct pixels.
    fn after_orientation(
        image: Arc<image::RgbImage>,
        retained_source_bytes: u64,
        raster: Option<Arc<crate::plugins::OcrRaster>>,
        rotated: bool,
    ) -> Self {
        if let Some(raster) = raster {
            if !rotated || Arc::ptr_eq(&raster.shared_rgb_image(), &image) {
                return Self::Raster(raster);
            }
            return Self::Decoded {
                image,
                retained_source_bytes: retained_source_bytes
                    .saturating_add(u64::try_from(raster.rgb().len()).unwrap_or(u64::MAX)),
            };
        }
        Self::Decoded {
            image,
            retained_source_bytes,
        }
    }

    /// Keep externally shared pixels owned through deskew, independently of caller timing.
    fn raster_holder(&self) -> Option<Arc<crate::plugins::OcrRaster>> {
        match self {
            Self::Raster(raster) => Some(Arc::clone(raster)),
            _ => None,
        }
    }

    fn retained_source_bytes(&self) -> u64 {
        match self {
            Self::Decoded {
                retained_source_bytes, ..
            } => *retained_source_bytes,
            Self::Raster(_) | Self::Encoded(_) => 0,
        }
    }

    /// The page as shared RGB pixels under `security_limits`. Encoded input is decoded on a
    /// blocking thread.
    fn decode(self, security_limits: &crate::security::SecurityLimits) -> Result<Arc<image::RgbImage>> {
        match self {
            PageInput::Decoded { image, .. } => Ok(image),
            PageInput::Encoded(bytes) => Ok(Arc::new(
                crate::extraction::image::load_image_for_ocr(&bytes, security_limits)?.into_rgb8(),
            )),
            PageInput::Raster(raster) => {
                let live_bytes = u64::try_from(raster.rgb().len()).unwrap_or(u64::MAX);
                crate::extraction::image_decode::validate_image_live_bytes(
                    raster.width(),
                    raster.height(),
                    live_bytes,
                    0,
                    security_limits,
                )?;
                Ok(raster.shared_rgb_image())
            }
        }
    }
}

#[derive(Debug)]
struct RotationOutcome {
    backend_rotation: crate::ocr_receipt::OcrBackendRotation,
    downsampled: bool,
    processed_width: u32,
    processed_height: u32,
    orientation: Option<crate::doc_orientation::OrientationResult>,
}

#[derive(Clone, Copy)]
struct RuledRepairs {
    punctuation: bool,
    split_rows: bool,
    fused_words: bool,
}

impl RuledRepairs {
    fn for_request(
        image_bytes: &[u8],
        config: &OcrConfig,
        options: &PaddleOptions,
        effective_config: &PaddleOcrConfig,
        language: &str,
    ) -> Self {
        let ruled_table = effective_config.enable_table_detection
            && matches!(
                PaddleOcrBackend::effective_backend(effective_config),
                Ok(PaddleInferenceBackend::Ort)
            )
            && !effective_config.use_angle_cls
            && effective_config.model_version == "pp-ocrv6"
            && effective_config.model_tier == "small"
            && language == "en"
            && config.auto_rotate != Some(true)
            && image_bytes.starts_with(&[0xff, 0xd8, 0xff]);
        let ruled_option = |stated: Option<bool>| ruled_table && stated == Some(true);
        Self {
            punctuation: ruled_option(options.paddle_ruled_punctuation),
            split_rows: ruled_option(options.paddle_ruled_row_recovery),
            fused_words: ruled_option(options.paddle_ruled_word_recovery),
        }
    }
}

struct PaddleRasterOcr {
    blocks: Vec<xberg_paddle_ocr::DetailedTextBlock>,
    width: u32,
    height: u32,
    repair: PaddleRuledRepair,
    omitted_regions: usize,
    deskew_failure: Option<PaddleDeskewFailure>,
}

#[derive(Default)]
struct PaddleRuledRepair {
    blocks: Option<Vec<xberg_paddle_ocr::DetailedTextBlock>>,
    rows: Option<ruled_punctuation::split_rows::RowRecovery>,
}

impl PaddleRasterOcr {
    fn adopt_ruled_repair(
        self,
    ) -> (
        Vec<xberg_paddle_ocr::DetailedTextBlock>,
        Option<ruled_punctuation::split_rows::RowRecovery>,
    ) {
        if crate::core::extractor::cacheability::ocr_stop_requested() {
            return (self.blocks, None);
        }
        (self.repair.blocks.unwrap_or(self.blocks), self.repair.rows)
    }
}

struct PaddlePageOcr {
    text: String,
    line_elements: Vec<OcrElement>,
    word_elements: Vec<OcrElement>,
    processed_width: u32,
    processed_height: u32,
    row_recovery: Option<ruled_punctuation::split_rows::RowRecovery>,
    omitted_regions: usize,
    deskew_failure: Option<PaddleDeskewFailure>,
}

impl RotationOutcome {
    fn unrotated(width: u32, height: u32) -> Self {
        Self {
            backend_rotation: crate::ocr_receipt::OcrBackendRotation::Unturned,
            downsampled: false,
            processed_width: width,
            processed_height: height,
            orientation: None,
        }
    }

    fn auto_rotated(&self) -> bool {
        self.backend_rotation.correction_degrees().is_some()
    }
}

/// Report the dimensions of the pixels actually passed to recognition.
fn paddle_page_read(
    mut document: ExtractedDocument,
    processed_size: (u32, u32),
    backend_rotation: crate::ocr_receipt::OcrBackendRotation,
) -> OcrPageRead {
    let receipt = crate::ocr_receipt::OcrReadReceipt {
        processed_size: Some(processed_size),
        // Paddle publishes a compatibility PSM in FormatMetadata, not a read segmentation mode.
        psm: None,
        backend_rotation,
        ..Default::default()
    };
    document.ocr_read_receipt = Some(receipt);
    OcrPageRead {
        document,
        processed_size: receipt.processed_size,
        psm: receipt.psm,
    }
}

#[derive(Debug)]
enum OrientationFailure {
    Detection(crate::XbergError),
    Budget(crate::XbergError),
    Allocation(crate::XbergError),
}

impl OrientationFailure {
    fn report_unrotated_read(self, warnings: &mut Vec<crate::types::ProcessingWarning>) {
        use crate::ocr_metadata_keys::{
            OCR_ORIENTATION_FAILED_WARNING, OCR_ROTATION_ALLOCATION_WARNING, OCR_ROTATION_BUDGET_WARNING,
        };

        let (error, warning) = match self {
            Self::Detection(error) => {
                // A detector that failed on this read may work on the next one. ~keep
                crate::core::extractor::cacheability::block_publication_after_untyped_stage_failure();
                (error, OCR_ORIENTATION_FAILED_WARNING)
            }
            // The cache key includes the caller's image limits. ~keep
            Self::Budget(error) => (error, OCR_ROTATION_BUDGET_WARNING),
            Self::Allocation(error) => {
                crate::core::extractor::cacheability::block_publication_after_untyped_stage_failure();
                (error, OCR_ROTATION_ALLOCATION_WARNING)
            }
        };
        tracing::warn!("Proceeding without document orientation correction: {error}");
        crate::core::diagnostics::push_warning(warnings, "paddle-ocr", warning);
    }
}

fn report_deskew_failure(failure: PaddleDeskewFailure, warnings: &mut Vec<crate::types::ProcessingWarning>) {
    use crate::ocr_metadata_keys::{OCR_DESKEW_ALLOCATION_WARNING, OCR_DESKEW_BUDGET_WARNING};

    let warning = match failure {
        PaddleDeskewFailure::Budget => {
            tracing::warn!("Proceeding without PaddleOCR deskew: the image memory limit would be exceeded");
            OCR_DESKEW_BUDGET_WARNING
        }
        PaddleDeskewFailure::Allocation(error) => {
            crate::core::extractor::cacheability::block_publication_after_untyped_stage_failure();
            tracing::warn!("Proceeding without PaddleOCR deskew: {error}");
            OCR_DESKEW_ALLOCATION_WARNING
        }
    };
    crate::core::diagnostics::push_warning(warnings, "paddle-ocr", warning);
}

/// Rotate tightly packed RGB pixels without a second raster when the image is unique.
/// Quarter turns follow permutation cycles, using one bit per pixel to mark visits.
fn rotate_for_detected_orientation(
    image: &mut Arc<image::RgbImage>,
    orientation: crate::doc_orientation::OrientationResult,
    retained_source_bytes: u64,
    limits: &crate::security::SecurityLimits,
) -> std::result::Result<RotationOutcome, OrientationFailure> {
    let degrees = if orientation.confidence < crate::doc_orientation::MIN_CONFIDENCE {
        0
    } else {
        match orientation.degrees {
            90 => 270,
            180 => 180,
            270 => 90,
            _ => 0,
        }
    };
    let source_pixels = image.as_raw().len();
    if degrees != 0 {
        rotate_rgb_bounded(image, degrees, retained_source_bytes, limits)?;
    }
    Ok(RotationOutcome {
        backend_rotation: crate::ocr_receipt::OcrBackendRotation::from_applied_degrees(degrees),
        downsampled: image.as_raw().len() < source_pixels,
        processed_width: image.width(),
        processed_height: image.height(),
        orientation: Some(orientation),
    })
}

fn rotation_scratch_len(pixels: usize, degrees: u32, unique: bool) -> Option<usize> {
    if !unique {
        pixels.checked_mul(3)
    } else if degrees == 180 {
        Some(0)
    } else {
        pixels.checked_add(7).map(|rounded| rounded / 8)
    }
}

async fn detect_and_rotate_on_worker<F>(
    image: Arc<image::RgbImage>,
    retained_source_bytes: u64,
    limits: crate::security::SecurityLimits,
    detect: F,
) -> (
    Arc<image::RgbImage>,
    std::result::Result<RotationOutcome, OrientationFailure>,
)
where
    F: FnOnce(
            &image::RgbImage,
            &crate::security::SecurityLimits,
        ) -> std::result::Result<crate::doc_orientation::OrientationResult, OrientationFailure>
        + Send
        + 'static,
{
    // Share the slot, not the pixels, so the worker can rotate uniquely owned pixels.
    // The slot also retains the image if joining the worker fails.
    let slot = Arc::new(Mutex::new(image));
    let worker_slot = Arc::clone(&slot);
    let result = run_orientation_blocking(move || {
        let mut image = worker_slot.lock().unwrap_or_else(|error| error.into_inner());
        let orientation = match detect(&image, &limits) {
            Ok(orientation) => orientation,
            Err(error) => return Ok(Err(error)),
        };
        Ok(rotate_for_detected_orientation(
            &mut image,
            orientation,
            retained_source_bytes,
            &limits,
        ))
    })
    .await
    .unwrap_or_else(|error| Err(OrientationFailure::Detection(error)));
    let image = Arc::clone(&slot.lock().unwrap_or_else(|error| error.into_inner()));
    (image, result)
}

fn rotate_rgb_bounded(
    image: &mut Arc<image::RgbImage>,
    degrees: u32,
    retained_source_bytes: u64,
    limits: &crate::security::SecurityLimits,
) -> std::result::Result<(), OrientationFailure> {
    let (width, height) = image.dimensions();
    let bytes = u64::try_from(image.as_raw().len()).unwrap_or(u64::MAX);
    let invalid_dimensions = || {
        OrientationFailure::Budget(crate::extraction::image_decode::image_dimension_error(
            width,
            height,
            u64::MAX,
            u64::MAX,
        ))
    };
    let width_usize = usize::try_from(width).map_err(|_| invalid_dimensions())?;
    let height_usize = usize::try_from(height).map_err(|_| invalid_dimensions())?;
    let pixels = width_usize.checked_mul(height_usize).ok_or_else(invalid_dimensions)?;
    let pixel_bytes = pixels.checked_mul(3).ok_or_else(invalid_dimensions)?;
    if pixel_bytes > image.as_raw().len() {
        return Err(invalid_dimensions());
    }
    let quarter_turn = degrees != 180;
    let unique_image = Arc::get_mut(image);
    let scratch_len = rotation_scratch_len(pixels, degrees, unique_image.is_some()).ok_or_else(invalid_dimensions)?;
    let current_bytes = bytes
        .checked_add(retained_source_bytes)
        .ok_or_else(invalid_dimensions)?;
    if let Err(error) = crate::extraction::image_decode::validate_image_live_bytes(
        width,
        height,
        current_bytes,
        u64::try_from(scratch_len).unwrap_or(u64::MAX),
        limits,
    ) {
        if unique_image.is_some() {
            return Err(OrientationFailure::Budget(error));
        }
        *image = Arc::new(rotate_downsampled(image, degrees, current_bytes, limits, error)?);
        return Ok(());
    }
    let mut scratch = rotation_buffer(scratch_len)?;
    let destination = |index: usize| {
        let x = index % width_usize;
        let y = index / width_usize;
        match degrees {
            90 => x * height_usize + (height_usize - 1 - y),
            180 => pixels - 1 - index,
            270 => (width_usize - 1 - x) * height_usize + y,
            _ => unreachable!("only right-angle rotations are admitted"),
        }
    };
    if let Some(unique_image) = unique_image {
        let raw: &mut [u8] = unique_image;
        if degrees == 180 {
            for index in 0..pixels / 2 {
                let other = pixels - 1 - index;
                for channel in 0..3 {
                    raw.swap(index * 3 + channel, other * 3 + channel);
                }
            }
        } else {
            for start in 0..pixels {
                if scratch[start / 8] & (1 << (start % 8)) != 0 {
                    continue;
                }
                let mut carry = [raw[start * 3], raw[start * 3 + 1], raw[start * 3 + 2]];
                let mut index = start;
                loop {
                    scratch[index / 8] |= 1 << (index % 8);
                    let next = destination(index);
                    for channel in 0..3 {
                        std::mem::swap(&mut carry[channel], &mut raw[next * 3 + channel]);
                    }
                    index = next;
                    if index == start {
                        break;
                    }
                }
            }
        }
        let raw = std::mem::replace(unique_image, image::RgbImage::new(0, 0)).into_raw();
        let (new_width, new_height) = if quarter_turn { (height, width) } else { (width, height) };
        *unique_image =
            image::RgbImage::from_raw(new_width, new_height, raw).expect("rotation preserves the number of RGB bytes");
    } else {
        let raw = image.as_raw();
        for index in 0..pixels {
            let next = destination(index);
            scratch[next * 3..next * 3 + 3].copy_from_slice(&raw[index * 3..index * 3 + 3]);
        }
        let (new_width, new_height) = if quarter_turn { (height, width) } else { (width, height) };
        *image = Arc::new(
            image::RgbImage::from_raw(new_width, new_height, scratch)
                .expect("rotation preserves the number of RGB bytes"),
        );
    }
    Ok(())
}

fn rotation_buffer(length: usize) -> std::result::Result<Vec<u8>, OrientationFailure> {
    let mut scratch = Vec::new();
    scratch.try_reserve_exact(length).map_err(|error| {
        OrientationFailure::Allocation(crate::XbergError::Ocr {
            message: format!("Failed to allocate orientation rotation scratch: {error}"),
            source: None,
        })
    })?;
    scratch.resize(length, 0);
    Ok(scratch)
}

/// Sample the immutable source directly into a smaller upright image. A separate resize and
/// rotation would hold two output buffers while the original raster is still live.
fn rotate_downsampled(
    image: &image::RgbImage,
    degrees: u32,
    current_bytes: u64,
    limits: &crate::security::SecurityLimits,
    full_rotation_error: crate::XbergError,
) -> std::result::Result<image::RgbImage, OrientationFailure> {
    let (width, height) = image.dimensions();
    let (rotated_width, rotated_height) = if degrees == 180 {
        (width, height)
    } else {
        (height, width)
    };
    let limit = u64::try_from(limits.max_content_size).unwrap_or(u64::MAX);
    let pixel_budget = u128::from(limit.saturating_sub(current_bytes) / 3);
    let source_pixels = u128::from(width) * u128::from(height);
    if source_pixels == 0 {
        return Err(OrientationFailure::Budget(full_rotation_error));
    }
    // Keep an exactly fitting side even when the fractional scale cannot be represented.
    // Two u32 sides and a u64 pixel budget fit in the u128 intermediate. ~keep
    let scaled_side = |side: u32| {
        let side = u128::from(side);
        (side * side * pixel_budget / source_pixels).isqrt().min(side) as u32
    };
    let output_width = scaled_side(rotated_width);
    let output_height = scaled_side(rotated_height);
    let minimum_side = width.min(height).min(super::config::MIN_DETECTION_LIMIT_SIDE_LEN);
    if output_width.min(output_height) < minimum_side {
        return Err(OrientationFailure::Budget(full_rotation_error));
    }
    let length = usize::try_from(u64::from(output_width) * u64::from(output_height))
        .ok()
        .and_then(|pixels| pixels.checked_mul(3))
        .ok_or_else(|| {
            OrientationFailure::Budget(crate::extraction::image_decode::image_dimension_error(
                width,
                height,
                u64::MAX,
                limit,
            ))
        })?;
    crate::extraction::image_decode::validate_image_live_bytes(
        output_width,
        output_height,
        current_bytes,
        u64::try_from(length).unwrap_or(u64::MAX),
        limits,
    )
    .map_err(OrientationFailure::Budget)?;
    let mut pixels = rotation_buffer(length)?;
    let step_x = rotated_width as f32 / output_width as f32;
    let step_y = rotated_height as f32 / output_height as f32;
    let right = (width - 1) as f32;
    let bottom = (height - 1) as f32;
    for (row, pixels) in pixels.chunks_exact_mut(output_width as usize * 3).enumerate() {
        let y = (row as f32 + 0.5) * step_y - 0.5;
        for (column, pixel) in pixels.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            let x = (column as f32 + 0.5) * step_x - 0.5;
            let (source_x, source_y) = match degrees {
                90 => (y, bottom - x),
                180 => (right - x, bottom - y),
                270 => (right - y, x),
                _ => unreachable!("only right-angle rotations are admitted"),
            };
            let sampled =
                image::imageops::interpolate_bilinear(image, source_x.clamp(0.0, right), source_y.clamp(0.0, bottom))
                    .expect("clamped coordinates are inside the source image");
            pixel.copy_from_slice(&sampled.0);
        }
    }
    Ok(image::RgbImage::from_raw(output_width, output_height, pixels).expect("buffer matches output dimensions"))
}

fn image_metadata(outcome: &RotationOutcome) -> AHashMap<Cow<'static, str>, serde_json::Value> {
    let mut additional: AHashMap<Cow<'static, str>, serde_json::Value> = AHashMap::new();
    crate::ocr_receipt::set_processed_size(&mut additional, outcome.processed_width, outcome.processed_height);
    if let Some(orientation) = outcome.orientation {
        additional.insert(
            Cow::Borrowed(crate::ocr_metadata_keys::OCR_ORIENTATION_DEGREES_METADATA_KEY),
            serde_json::Value::Number(orientation.degrees.into()),
        );
        additional.insert(
            Cow::Borrowed(ORIENTATION_CONFIDENCE_METADATA_KEY),
            serde_json::json!(orientation.confidence),
        );
    }
    if outcome.auto_rotated() {
        additional.insert(
            Cow::Borrowed(crate::ocr_metadata_keys::OCR_AUTO_ROTATED_METADATA_KEY),
            serde_json::Value::Bool(true),
        );
    }
    additional
}

/// PaddleOCR backend using ONNX Runtime.
///
/// Maintains a pool of OCR engines keyed by script family. Each family has its own
/// recognition model and character dictionary, while detection and classification
/// models are shared across all families.
///
/// # Thread Safety
///
/// The backend is `Send + Sync` and can be used across threads safely via `Arc`.
/// Per-key initialization cells serialize each cold start. Initialized engines
/// can run OCR concurrently without holding the pool lock.
#[cfg_attr(alef, alef(skip))]
pub struct PaddleOcrBackend {
    config: Arc<PaddleOcrConfig>,
    model_contexts: Mutex<PaddleModelContextCache>,
    /// Hardware acceleration configuration for ORT sessions (set at construction).
    /// Per-request acceleration from `OcrConfig.acceleration` takes precedence.
    acceleration: Option<crate::core::config::acceleration::AccelerationConfig>,
}

/// Number of buckets in `DropScoreDiscardStats::histogram`, spanning the score range
/// `[0.0, 1.0]` in equal-width steps (bucket 0 is `[0.0, 0.2)`, ..., bucket 4 is `[0.8, 1.0]`).
const DROP_SCORE_HISTOGRAM_BUCKETS: usize = 5;

/// Instrumentation-only summary of what the `drop_score` filter in `PaddleOcrBackend::perform_ocr`
/// discards.
///
/// This exists to answer a question the removed-gate measurement documented on
/// `PaddleOcrBackend::process_image` (#675) could not: the surviving detections' mean
/// recognition confidence cannot see what `drop_score` (default 0.5) already discarded before
/// those detections ever became elements. Recording it does not change which detections
/// survive `perform_ocr`'s filter — `record` is only ever called for blocks the filter has
/// already decided to drop.
#[derive(Debug, Default, Clone, Copy)]
struct DropScoreDiscardStats {
    discarded_count: usize,
    /// Subset of `discarded_count` whose `text_score` was NaN (excluded from
    /// sum/min/max/histogram since NaN has no ordering).
    nan_count: usize,
    sum: f64,
    min: f32,
    max: f32,
    histogram: [u32; DROP_SCORE_HISTOGRAM_BUCKETS],
}

impl DropScoreDiscardStats {
    /// Record one discarded detection's `text_score`. Must only be called for scores the live
    /// filter has already excluded, and must not itself decide inclusion/exclusion.
    fn record(&mut self, score: f32) {
        self.discarded_count += 1;
        if score.is_nan() {
            self.nan_count += 1;
            return;
        }
        let scored_before = self.discarded_count - self.nan_count == 1;
        self.min = if scored_before { score } else { self.min.min(score) };
        self.max = if scored_before { score } else { self.max.max(score) };
        self.sum += f64::from(score);

        let bucket = ((score.clamp(0.0, 1.0) * DROP_SCORE_HISTOGRAM_BUCKETS as f32) as usize)
            .min(DROP_SCORE_HISTOGRAM_BUCKETS - 1);
        self.histogram[bucket] += 1;
    }

    /// Count of discarded, non-NaN scores the mean/min/max/histogram are computed over.
    fn scored_count(&self) -> usize {
        self.discarded_count - self.nan_count
    }

    /// Mean of discarded, non-NaN scores; `0.0` when there is nothing to average (this is a
    /// "no discards to report" reading, not a measured score of zero).
    fn mean(&self) -> f64 {
        let scored_count = self.scored_count();
        if scored_count == 0 {
            0.0
        } else {
            self.sum / scored_count as f64
        }
    }
}

/// Content hash that identifies a page in the `xberg::paddle::confidence` debug event.
///
/// Hashing the whole raster is only worth it when that event is emitted, so it is skipped
/// (empty id) when the target's debug level is off.
fn confidence_page_hash(raw: &[u8]) -> String {
    if tracing::enabled!(target: "xberg::paddle::confidence", tracing::Level::DEBUG) {
        blake3::hash(raw).to_hex()[..16].to_string()
    } else {
        String::new()
    }
}

/// The exact `drop_score` filter predicate from `PaddleOcrBackend::perform_ocr`, factored out
/// so the boundary case (`text_score == drop_score`) is unit-testable without exercising the
/// full detection pipeline. `perform_ocr`'s filter calls this and only this to decide
/// inclusion; `DropScoreDiscardStats::record` never does.
fn passes_drop_score(text_score: f32, drop_score: f32) -> bool {
    text_score >= drop_score && !text_score.is_nan()
}

/// Mean/min/max summary of a `box_score` population (DBNet's detection-region confidence),
/// computed alongside `DropScoreDiscardStats` in `perform_ocr` so it can be compared against
/// `text_score` (CRNN's recognition confidence) page by page.
///
/// This distinction matters because `drop_score` (#675) filters on `text_score`, and
/// `text_score` is the exact signal `PaddleOcrBackend::process_image`'s doc comment already
/// measured as unable to separate plat/drawing noise from real text: on
/// `ordinance_2197_scanned.pdf` every one of the 16 pages' surviving `text_score`-derived mean
/// recognition confidence landed between 0.79 and 0.99, good and bad pages alike, and the
/// worst-case page-level minimum for a *bad* page (0.9546) exceeds several *good* pages' means.
/// `box_score` is a different signal — the detection region's own confidence, gated separately
/// by `det_db_box_thresh` before recognition ever runs — and has never been measured this way.
/// Recording it here changes nothing about which blocks survive; see the identical caveat on
/// `DropScoreDiscardStats`.
#[derive(Debug, Default, Clone, Copy)]
struct BoxScoreSummary {
    count: usize,
    sum: f64,
    min: f32,
    max: f32,
}

impl BoxScoreSummary {
    /// Record one block's `box_score`. NaN scores are counted separately and excluded from
    /// sum/min/max, matching `DropScoreDiscardStats`'s treatment of NaN `text_score`.
    fn record(&mut self, score: f32) {
        if score.is_nan() {
            return;
        }
        let first = self.count == 0;
        self.count += 1;
        self.min = if first { score } else { self.min.min(score) };
        self.max = if first { score } else { self.max.max(score) };
        self.sum += f64::from(score);
    }

    /// Mean of recorded, non-NaN scores; `0.0` when nothing has been recorded (a "no data"
    /// reading, not a measured score of zero).
    fn mean(&self) -> f64 {
        if self.count == 0 {
            0.0
        } else {
            self.sum / self.count as f64
        }
    }
}

/// Result of clustering, reconstructing, and validating OCR table candidates from a
/// page's word boxes. Factored out of `process_image` so the table-building logic is
/// unit-testable without spinning up a PaddleOCR engine (see `build_ocr_tables_from_words`).
struct BuiltOcrTables {
    tables: Vec<Table>,
    rejected_candidates: u32,
}

impl PaddleOcrBackend {
    /// Create a new PaddleOCR backend with default configuration.
    pub fn new() -> Result<Self> {
        Self::with_config(PaddleOcrConfig::default())
    }

    /// Create a new PaddleOCR backend with custom configuration.
    pub fn with_config(config: PaddleOcrConfig) -> Result<Self> {
        config.checked_cache_dir()?;
        Ok(Self {
            config: Arc::new(config),
            model_contexts: Mutex::new(PaddleModelContextCache::new()),
            acceleration: None,
        })
    }

    fn model_context(&self, cache_dir: &Path) -> Result<Arc<PaddleModelContext>> {
        let mut contexts = self.model_contexts.lock().map_err(|error| {
            crate::XbergError::inference(
                "paddle-ocr",
                format!("Failed to acquire PaddleOCR model context cache: {error}"),
            )
        })?;
        contexts.context(cache_dir).ok_or_else(|| crate::XbergError::Ocr {
            message: format!(
                "PaddleOCR model context capacity ({MODEL_CONTEXT_CAPACITY} active cache roots) is exhausted; \
                 retry after an active OCR request completes"
            ),
            source: None,
        })
    }

    /// Set hardware acceleration for ORT sessions.
    pub fn with_acceleration(mut self, accel: crate::core::config::acceleration::AccelerationConfig) -> Self {
        self.acceleration = Some(accel);
        self
    }

    /// Get the current acceleration configuration, if any.
    pub fn acceleration(&self) -> Option<&crate::core::config::acceleration::AccelerationConfig> {
        self.acceleration.as_ref()
    }

    /// Resolve effective acceleration: per-request from OcrConfig takes precedence
    /// over the backend-level default.
    fn resolve_acceleration(
        &self,
        request_accel: Option<&crate::core::config::acceleration::AccelerationConfig>,
    ) -> Option<crate::core::config::acceleration::AccelerationConfig> {
        request_accel.cloned().or_else(|| self.acceleration.clone())
    }

    /// Get or initialize the shared model paths for the given config's version and tier: the
    /// detector, and the angle classifier only when the read runs it.
    ///
    /// Keyed by [`shared_models_key`] (version, tier and whether the read runs the classifier) so a
    /// per-request override (`OcrConfig.paddle_ocr_settings`) resolves a detection model
    /// matching its recognition model rather than the backend default (issue #1279).
    fn get_or_init_shared_paths(
        model_manager: &ModelManager,
        shared_paths: &InitPool<SharedEngineModels>,
        config: &PaddleOcrConfig,
        angle_classifier: bool,
    ) -> Result<SharedEngineModels> {
        let key = shared_models_key(config, angle_classifier);
        let init_cell = init_cell_for_key(shared_paths, &key).map_err(|error| {
            crate::XbergError::inference("paddle-ocr", format!("Failed to acquire shared paths lock: {error}"))
        })?;
        init_cell
            .get_or_try_init(|| {
                resolve_shared_models(
                    angle_classifier,
                    || model_manager.ensure_det_model_versioned(&config.model_version, &config.model_tier),
                    || model_manager.ensure_v2_cls_model(),
                )
            })
            .cloned()
    }

    /// Get or create an OCR engine for the given script family.
    ///
    /// The engine pool is keyed by a composite `"{version}/{tier}/{model_key}/{accel}"` string.
    /// This ensures that:
    /// - Multiple families sharing the same unified model reuse one engine
    /// - Different tiers get different engines (different det model)
    /// - Different acceleration configs get separate engines (CPU vs CUDA)
    /// - Reads with and without angle classification get separate engines (only the former
    ///   loads the textline-orientation classifier)
    async fn get_or_init_engine_for_family(
        context: Arc<PaddleModelContext>,
        family: &str,
        config: Arc<PaddleOcrConfig>,
        accel: Option<&crate::core::config::acceleration::AccelerationConfig>,
    ) -> Result<Arc<PaddleOcrEngine>> {
        let family = family.to_string();
        let accel = accel.cloned();

        // Model I/O, same-key waits, and ORT session construction must stay off async workers. ~keep
        tokio::task::spawn_blocking(move || {
            Self::get_or_init_engine_for_family_blocking(
                &context.model_manager,
                &context.shared_paths,
                &context.engine_pool,
                &family,
                &config,
                accel.as_ref(),
            )
        })
        .await
        .map_err(crate::core::runtime::join_error)?
    }

    fn get_or_init_engine_for_family_blocking(
        model_manager: &ModelManager,
        shared_paths: &InitPool<SharedEngineModels>,
        engine_pool: &InitPool<Arc<PaddleOcrEngine>>,
        family: &str,
        config: &PaddleOcrConfig,
        accel: Option<&crate::core::config::acceleration::AccelerationConfig>,
    ) -> Result<Arc<PaddleOcrEngine>> {
        let tier = &config.model_tier;
        let version = &config.model_version;
        let backend = Self::effective_backend(config)?;
        let resolved = model_manager.resolve_rec_model_versioned(version, family, tier)?;
        // Use the same provider snapshot for both the pool key and the builder hook. ~keep
        #[cfg(feature = "paddle-ocr-ort")]
        let selected = if backend == PaddleInferenceBackend::Ort {
            paddle_ort_acceleration(accel).map_err(|error| {
                engine_init_error(
                    family,
                    &resolved.model_key,
                    "ort",
                    xberg_paddle_ocr::OcrError::Inference {
                        message: error.to_string(),
                        source: Some(Box::new(error)),
                    },
                )
            })?
        } else {
            accel.cloned()
        };
        #[cfg(feature = "paddle-ocr-ort")]
        let accel = selected.as_ref();
        let options = crate::inference::options::ort_session_options();
        let engine_key = engine_pool_key(version, tier, &resolved.model_key, accel, backend, &options);
        #[cfg(feature = "paddle-ocr-ort")]
        let detector_memory = if backend == PaddleInferenceBackend::Ort {
            DetectorMemoryPattern::resolve(
                std::env::var_os(PADDLE_DETECTOR_MEMORY_PATTERN_ENV).as_deref(),
                accel,
                &options,
            )?
        } else {
            DetectorMemoryPattern::Inherit
        };
        #[cfg(feature = "paddle-ocr-ort")]
        let engine_key = detector_memory.pool_key(engine_key);
        let plan = EnginePlan::new(config, engine_key);

        // A read without angle classification is served by the classified engine of its family, version,
        // tier and accelerator when one exists, rather than building a second set of detector and
        // recognition sessions.
        let init_cell = match admit_engine(engine_pool, &plan).map_err(|error| {
            crate::XbergError::inference("paddle-ocr", format!("Failed to acquire engine pool lock: {error}"))
        })? {
            EngineAdmission::Reuse(engine) => return Ok(engine),
            EngineAdmission::Build(cell) => cell,
        };
        let mut built_here = false;
        let engine = init_cell.get_or_try_init(|| -> Result<Arc<PaddleOcrEngine>> {
            built_here = true;
            let start = || -> Result<Arc<PaddleOcrEngine>> {
                let shared =
                    Self::get_or_init_shared_paths(model_manager, shared_paths, config, plan.angle_classifier)?;
                #[cfg(feature = "paddle-ocr-ort")]
                let _options_guard = PaddleOptionsGuard::set(options);
                let (engine, loaded) = Self::initialize_engine(
                    family,
                    tier,
                    plan.models(&shared, &resolved),
                    accel.cloned(),
                    backend,
                    #[cfg(feature = "paddle-ocr-ort")]
                    detector_memory,
                )?;
                // The engines open the model files by path, after the checksum was verified.
                confirm_models_unchanged(&loaded)?;
                tracing::info!(family, model_key = %resolved.model_key, "PaddleOCR engine initialized successfully");
                Ok(engine)
            };
            forget_shared_on_failure(start(), shared_paths, &shared_models_key(config, plan.angle_classifier))
        })?;
        if built_here {
            drop_plain_sibling(engine_pool, &plan);
        }

        Ok(Arc::clone(engine))
    }

    /// Resolve which inference engine to use, validating an explicit
    /// `config.inference_backend` request against the compiled features.
    ///
    /// Mirrors `sceptre_ocr`'s `validate_inference_backend` free function in
    /// `crates/xberg/src/sceptre_ocr/mod.rs`: an unset request resolves to the
    /// compiled default (`ort` when `paddle-ocr-ort` is compiled in, else `tract`,
    /// preserving today's behavior exactly); an explicit choice whose feature is not
    /// compiled in is a clear configuration error rather than a silent fallback.
    fn effective_backend(config: &PaddleOcrConfig) -> Result<PaddleInferenceBackend> {
        let requested = config.inference_backend.unwrap_or_else(Self::default_inference_backend);
        match requested {
            PaddleInferenceBackend::Ort if cfg!(feature = "paddle-ocr-ort") => Ok(requested),
            PaddleInferenceBackend::Tract if cfg!(feature = "paddle-ocr-tract") => Ok(requested),
            PaddleInferenceBackend::Ort => Err(crate::XbergError::Ocr {
                message: "PaddleOCR ORT inference is unavailable in this build; enable `paddle-ocr-ort`".to_string(),
                source: None,
            }),
            PaddleInferenceBackend::Tract => Err(crate::XbergError::Ocr {
                message: "PaddleOCR tract inference is unavailable in this build; enable `paddle-ocr-tract`"
                    .to_string(),
                source: None,
            }),
        }
    }

    /// The compile-time default backend when `config.inference_backend` is unset:
    /// `ort` when `paddle-ocr-ort` is compiled in (preserving today's behavior
    /// exactly), otherwise `tract`.
    fn default_inference_backend() -> PaddleInferenceBackend {
        #[cfg(feature = "paddle-ocr-ort")]
        {
            PaddleInferenceBackend::Ort
        }
        #[cfg(not(feature = "paddle-ocr-ort"))]
        {
            PaddleInferenceBackend::Tract
        }
    }

    fn initialize_engine(
        family: &str,
        tier: &str,
        models: EngineModels<'_>,
        accel: Option<crate::core::config::acceleration::AccelerationConfig>,
        backend: PaddleInferenceBackend,
        #[cfg(feature = "paddle-ocr-ort")] detector_memory: DetectorMemoryPattern,
    ) -> Result<(Arc<PaddleOcrEngine>, Vec<VerifiedSnapshot>)> {
        let resolved = models.rec;
        tracing::info!(
            family,
            model_key = %resolved.model_key,
            tier,
            ?backend,
            angle_classifier = models.cls_model.is_some(),
            "Initializing PaddleOCR engine"
        );

        let mut ocr_engine = PaddleOcrEngine::new();
        // Each model is loaded, and checked afterwards, by the path its snapshot resolved to, so a
        // symlink swapped in the Hub snapshot between the two cannot change which file is read.
        let det = snapshot_verified_model(&Self::find_onnx_model(models.det_model)?)?;
        let cls = models
            .cls_model
            .map(|path| snapshot_verified_model(&Self::find_onnx_model(path)?))
            .transpose()?;
        let rec = snapshot_verified_model(&Self::find_onnx_model(&resolved.model_dir)?)?;
        let dict = snapshot_verified_model(&resolved.dict_file)?;
        fn utf8<'a>(snapshot: &'a VerifiedSnapshot, what: &str) -> Result<&'a str> {
            snapshot.path().to_str().ok_or_else(|| crate::XbergError::Ocr {
                message: format!("Invalid {what} path"),
                source: None,
            })
        }
        let det_model_path = utf8(&det, "detection model")?;
        let cls_model_path = cls.as_ref().map(|cls| utf8(cls, "classification model")).transpose()?;
        let rec_model_path = utf8(&rec, "recognition model")?;
        let dict_path = utf8(&dict, "dictionary file")?;

        match backend {
            #[cfg(feature = "paddle-ocr-ort")]
            PaddleInferenceBackend::Ort => Self::init_engine_ort(
                &mut ocr_engine,
                det_model_path,
                cls_model_path,
                rec_model_path,
                dict_path,
                PaddleOrtSessionConfig {
                    acceleration: accel,
                    detector_memory,
                },
            )
            .map_err(|error| engine_init_error(family, &resolved.model_key, "ort", error))?,
            #[cfg(feature = "paddle-ocr-tract")]
            PaddleInferenceBackend::Tract => Self::init_engine_tract(
                &mut ocr_engine,
                det_model_path,
                cls_model_path,
                rec_model_path,
                dict_path,
                accel.as_ref(),
            )
            .map_err(|error| engine_init_error(family, &resolved.model_key, "tract", error))?,
            // Unreachable in practice: `effective_backend` already rejects a backend whose
            // feature is not compiled in before `initialize_engine` is ever called. This arm
            // only exists so the match stays exhaustive in a single-engine build, mirroring
            // `xberg_paddle_ocr::inference::load_backend`'s catch-all. ~keep
            #[allow(unreachable_patterns)]
            other => {
                return Err(crate::XbergError::Ocr {
                    message: format!(
                        "PaddleOCR backend {other:?} is not compiled in (enable the matching cargo feature)"
                    ),
                    source: None,
                });
            }
        }

        let loading = [Some(det), cls, Some(rec), Some(dict)].into_iter().flatten().collect();
        Ok((Arc::new(ocr_engine), loading))
    }

    /// Load models onto the native ONNX Runtime backend, applying the acceleration/EP
    /// hook (see `paddle_accel_builder_fn`) when one is configured.
    #[cfg(feature = "paddle-ocr-ort")]
    fn init_engine_ort(
        ocr_engine: &mut PaddleOcrEngine,
        det_model_path: &str,
        cls_model_path: Option<&str>,
        rec_model_path: &str,
        dict_path: &str,
        config: PaddleOrtSessionConfig,
    ) -> std::result::Result<(), xberg_paddle_ocr::OcrError> {
        let _acceleration_guard = PaddleAccelerationGuard::set(config.acceleration);
        crate::inference::discovery::ensure_ort_available();
        // An unloaded runtime must not become an `ort::Error`: building one makes ort retry
        // its own library search. ~keep
        crate::inference::discovery::ort_environment().map_err(|error| match error {
            crate::inference::discovery::OrtSessionError::Ort(error) => xberg_paddle_ocr::OcrError::from(error),
            #[cfg(ort_dynamic_discovery)]
            crate::inference::discovery::OrtSessionError::Runtime(runtime) => xberg_paddle_ocr::OcrError::Inference {
                message: runtime.to_string(),
                source: Some(Box::new(runtime)),
            },
        })?;

        let builder_fn = paddle_builder_hook(
            PADDLE_TL_ACCEL.with(|cell| cell.borrow().is_some()),
            &PADDLE_TL_OPTIONS.with(|cell| cell.borrow().clone()),
        );

        ocr_engine.init_models_with_optional_classifier_builders(
            det_model_path,
            cls_model_path,
            rec_model_path,
            dict_path,
            paddle_inference_thread_count(),
            config.detector_memory.builder_hooks(builder_fn),
        )
    }

    /// Load models onto the pure-Rust tract backend. Tract is CPU-only, so an EP
    /// acceleration request is logged and ignored rather than treated as an error —
    /// mirroring `sceptre_ocr::validate_acceleration`'s CPU-only stance for tract targets.
    ///
    /// Detection needs no shape configuration here. tract cannot shape-infer DBNet with a
    /// symbolic input H/W (the `Resize`-upsampled extent fails to unify against the FPN skip
    /// connection at `Concat`; see the Phase 0 spike note in
    /// `docs-site/src/content/docs/concepts/tract-inference.md`), so `xberg-paddle-ocr` builds
    /// a DBNet plan per page extent and caches it. Pinning to the page's own extent — rather
    /// than padding every page into one fixed canvas — is what keeps tract detection numerically
    /// equal to ORT: DBNet's squeeze-and-excitation blocks average over the whole input, so a
    /// padded canvas shifts the probability map across the entire page. `AngleNet`/`CrnnNet`
    /// stay unpinned; their graphs carry no dimension tract cannot resolve.
    #[cfg(feature = "paddle-ocr-tract")]
    fn init_engine_tract(
        ocr_engine: &mut PaddleOcrEngine,
        det_model_path: &str,
        cls_model_path: Option<&str>,
        rec_model_path: &str,
        dict_path: &str,
        accel: Option<&crate::core::config::acceleration::AccelerationConfig>,
    ) -> std::result::Result<(), xberg_paddle_ocr::OcrError> {
        if accel.is_some() {
            tracing::debug!(
                "PaddleOCR tract backend is CPU-only; ignoring the requested hardware acceleration provider"
            );
        }

        // Selected explicitly: `xberg_paddle_ocr`'s compile-time default engine prefers `ort` whenever
        // `paddle-ocr-ort` is also compiled in. In a dual-engine build (native cross-engine
        // parity) the default would hand this function an `ort` engine, so a caller asking for
        // tract would silently get ORT.
        ocr_engine.init_models_with_optional_classifier_on(
            xberg_paddle_ocr::InferenceBackend::Tract,
            det_model_path,
            cls_model_path,
            rec_model_path,
            dict_path,
            paddle_inference_thread_count(),
        )
    }

    /// Find the ONNX model file within a model directory.
    fn find_onnx_model(model_dir: &std::path::Path) -> Result<std::path::PathBuf> {
        if model_dir.is_file() && model_dir.extension().is_some_and(|extension| extension == "onnx") {
            return Ok(model_dir.to_path_buf());
        }
        if !model_dir.exists() {
            return Err(crate::XbergError::Ocr {
                message: format!("Model directory does not exist: {:?}", model_dir),
                source: None,
            });
        }

        let standard_path = model_dir.join("model.onnx");
        if standard_path.exists() {
            return Ok(standard_path);
        }

        let entries = std::fs::read_dir(model_dir).map_err(|e| crate::XbergError::Ocr {
            message: format!("Failed to read model directory {:?}: {}", model_dir, e),
            source: Some(Box::new(e)),
        })?;

        for entry in entries {
            let entry = entry.map_err(|e| crate::XbergError::Ocr {
                message: format!("Failed to read directory entry: {}", e),
                source: Some(Box::new(e)),
            })?;
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext == "onnx") {
                return Ok(path);
            }
        }

        Err(crate::XbergError::Ocr {
            message: format!("No ONNX model file found in directory: {:?}", model_dir),
            source: None,
        })
    }

    /// Decode the page for orientation detection, off the async worker.
    async fn decode_for_orientation(
        input: PageInput,
        security_limits: crate::security::SecurityLimits,
    ) -> Result<Arc<image::RgbImage>> {
        run_orientation_blocking(move || {
            input.decode(&security_limits).map_err(|error| crate::XbergError::Ocr {
                message: format!("Failed to decode PaddleOCR image for orientation detection: {error}"),
                source: Some(Box::new(error)),
            })
        })
        .await
    }

    /// Detect document orientation on the blocking orientation worker.
    fn detect_orientation(
        image: &image::RgbImage,
        context: &PaddleModelContext,
        acceleration: Option<crate::core::config::acceleration::AccelerationConfig>,
        security_limits: &crate::security::SecurityLimits,
    ) -> std::result::Result<crate::doc_orientation::OrientationResult, OrientationFailure> {
        let detector_cell = context
            .doc_ori_detectors
            .cell(&acceleration_pool_key(acceleration.as_ref()))
            .map_err(|error| {
                crate::XbergError::inference(
                    "paddle-ocr",
                    format!("Failed to acquire PaddleOCR orientation detector cache: {error}"),
                )
            })
            .map_err(OrientationFailure::Detection)?
            .ok_or_else(|| crate::XbergError::Ocr {
                message: format!(
                    "PaddleOCR document orientation cache capacity ({DOCUMENT_ORIENTATION_CACHE_CAPACITY} active \
                     acceleration configurations) is exhausted; retry after an active request completes"
                ),
                source: None,
            })
            .map_err(OrientationFailure::Detection)?;
        let detector = detector_cell
            .get_or_try_init(|| {
                Ok::<_, crate::XbergError>(crate::doc_orientation::DocOrientationDetector::with_acceleration(
                    context.cache_dir.clone(),
                    acceleration,
                ))
            })
            .map_err(OrientationFailure::Detection)?;

        use crate::doc_orientation::detector::OrientationDetectionError;

        let orientation = detector
            .detect_with_security_limits(image, security_limits)
            .map_err(|error| match error {
                OrientationDetectionError::Budget(error) => OrientationFailure::Budget(error),
                OrientationDetectionError::Backend(error) => OrientationFailure::Detection(error),
            });
        if let Ok(orientation) = &orientation {
            tracing::debug!(
                degrees = orientation.degrees,
                confidence = orientation.confidence,
                "Document orientation detected for PaddleOCR"
            );
        }
        orientation
    }

    /// Perform OCR on image bytes using the appropriate script family engine.
    async fn do_ocr(
        page: PageInput,
        language: &str,
        execution: PaddleOcrExecution,
        security_limits: &crate::security::SecurityLimits,
        ruled_repairs: RuledRepairs,
    ) -> Result<PaddlePageOcr> {
        let PaddleOcrExecution {
            context,
            config,
            acceleration,
            deskew,
        } = execution;
        let family = language_to_script_family(language);
        let engine =
            Self::get_or_init_engine_for_family(context, family, Arc::clone(&config), acceleration.as_ref()).await?;

        let security_limits = security_limits.clone();

        let worker = crate::core::extractor::cacheability::blocking(move || {
            catch_unwind(std::panic::AssertUnwindSafe(|| {
                Self::perform_ocr(page, &engine, &config, &security_limits, deskew, ruled_repairs)
            }))
            .map_err(|_| {
                crate::XbergError::inference("paddle-ocr", "PaddleOCR inference panicked (ONNX Runtime error)")
            })?
        });
        let mut raster = tokio::task::spawn_blocking(worker)
            .await
            .map_err(crate::core::runtime::join_error)??;

        let (processed_width, processed_height) = (raster.width, raster.height);
        let omitted_regions = raster.omitted_regions;
        let deskew_failure = raster.deskew_failure.take();
        let (mut text_blocks, row_recovery) = raster.adopt_ruled_repair();

        let vertical_cjk = Self::sort_vertical_cjk_blocks(&mut text_blocks, language);

        let line_groups = Self::line_groups(&text_blocks, vertical_cjk);
        let mut line_elements = Vec::with_capacity(line_groups.len());
        let mut word_elements = Vec::new();
        for group in line_groups {
            let mut lines = Vec::with_capacity(group.len());
            for index in group {
                if let Some(block) = text_blocks.get(index)
                    && let Some(converted) = detailed_text_block_to_elements(block, 1)?
                {
                    lines.push(converted.line);
                    word_elements.extend(converted.words);
                }
            }
            if let Some(line) = Self::merge_line_elements(lines) {
                line_elements.push(line);
            }
        }

        let text = Self::assemble_block_text(&text_blocks, vertical_cjk);

        Ok(PaddlePageOcr {
            text,
            line_elements,
            word_elements,
            processed_width,
            processed_height,
            row_recovery,
            omitted_regions,
            deskew_failure,
        })
    }

    fn sort_vertical_cjk_blocks(blocks: &mut [xberg_paddle_ocr::DetailedTextBlock], language: &str) -> bool {
        if !matches!(language, "ch" | "chinese_cht" | "japan" | "korean") || blocks.is_empty() {
            return false;
        }

        let vertical_count = blocks
            .iter()
            .filter(|block| Self::is_vertical_text_block(block))
            .count();
        // Mixed pages need layout-region ordering; never move or fuse their horizontal content. ~keep
        if vertical_count != blocks.len() {
            return false;
        }

        let mut bounds = blocks.iter().filter_map(Self::block_bounds).collect::<Vec<_>>();
        bounds.sort_by_key(|(min_x, _, max_x, _)| std::cmp::Reverse(u64::from(*min_x) + u64::from(*max_x)));

        let mut columns: Vec<(u32, u32)> = Vec::new();
        for (min_x, _, max_x, _) in bounds {
            if let Some((column_min, column_max)) = columns.iter_mut().find(|(column_min, column_max)| {
                Self::ranges_share_vertical_column(min_x, max_x, *column_min, *column_max)
            }) {
                *column_min = (*column_min).min(min_x);
                *column_max = (*column_max).max(max_x);
            } else {
                columns.push((min_x, max_x));
            }
        }

        // Traditional CJK columns read right-to-left; fragments within a column read top-to-bottom. ~keep
        blocks.sort_by_key(|block| {
            let Some((min_x, min_y, max_x, _)) = Self::block_bounds(block) else {
                return (usize::MAX, u32::MAX);
            };
            let column = columns
                .iter()
                .position(|(column_min, column_max)| {
                    Self::ranges_share_vertical_column(min_x, max_x, *column_min, *column_max)
                })
                .unwrap_or(usize::MAX);
            (column, min_y)
        });
        true
    }

    fn assemble_block_text(blocks: &[xberg_paddle_ocr::DetailedTextBlock], compact_vertical: bool) -> String {
        if compact_vertical {
            return blocks
                .iter()
                .map(|block| block.block.text.as_str())
                .filter(|text| !text.is_empty())
                .collect::<Vec<_>>()
                .join("");
        }
        // Detector boxes are fragments, not one-per-line: cells of a table row share a baseline
        // and must be joined left-to-right into one line. Markdown keeps single newlines inside
        // a paragraph. ~keep
        Self::line_groups(blocks, false)
            .into_iter()
            .filter_map(|group| {
                let line = group
                    .into_iter()
                    .filter_map(|index| blocks.get(index))
                    .map(|block| block.block.text.trim())
                    .filter(|text| !text.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                (!line.is_empty()).then_some(line)
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Group detector boxes that share a visual line, ordering each horizontal line left to
    /// right. Vertical CJK columns keep their detector order and are never fused horizontally.
    /// Text columns are never joined and are read one after the other.
    fn line_groups(blocks: &[xberg_paddle_ocr::DetailedTextBlock], compact_vertical: bool) -> Vec<Vec<usize>> {
        let bounds = blocks.iter().map(Self::visual_bounds).collect::<Vec<_>>();
        if compact_vertical {
            return (0..blocks.len()).map(|index| vec![index]).collect();
        }
        Self::group_visual_lines(&bounds)
    }

    /// [`Self::line_groups`] over boxes; a box without bounds stands alone.
    fn group_visual_lines(bounds: &[Option<VisualBounds>]) -> Vec<Vec<usize>> {
        let boxes = bounds
            .iter()
            .map(|bounds| {
                let bounds = bounds.unwrap_or_default();
                [bounds.left, bounds.top, bounds.right, bounds.bottom]
            })
            .collect::<Vec<_>>();
        let horizontal = boxes
            .iter()
            .zip(bounds)
            .filter_map(|(&item, bounds)| bounds.filter(|b| !b.is_vertical()).map(|_| item))
            .collect::<Vec<_>>();
        let cuts = line_columns::column_cuts(&horizontal);

        let mut groups: Vec<Vec<usize>> = Vec::new();
        for (index, current) in bounds.iter().enumerate() {
            let Some(current) = current.filter(|current| current.height() > 0.0) else {
                groups.push(vec![index]);
                continue;
            };
            let column = line_columns::column_of(&boxes[index], &cuts);
            let matching = groups.iter_mut().find(|members| {
                members.iter().any(|&member| {
                    bounds[member].is_some_and(|other| {
                        !(current.is_vertical() && other.is_vertical())
                            && current.same_line(&other)
                            && line_columns::column_of(&boxes[member], &cuts) == column
                    })
                })
            });
            if let Some(group) = matching {
                group.push(index);
            } else {
                groups.push(vec![index]);
            }
        }
        for group in &mut groups {
            group.sort_by(|&left, &right| {
                boxes[left][0]
                    .total_cmp(&boxes[right][0])
                    .then_with(|| left.cmp(&right))
            });
        }
        line_columns::read_columns_in_turn(groups, &boxes, &cuts)
    }

    fn visual_bounds(block: &xberg_paddle_ocr::DetailedTextBlock) -> Option<VisualBounds> {
        let (left, top, right, bottom) = Self::block_bounds(block)?;
        Some(VisualBounds {
            left: f64::from(left),
            top: f64::from(top),
            right: f64::from(right),
            bottom: f64::from(bottom),
        })
    }

    fn element_visual_bounds(element: &OcrElement) -> VisualBounds {
        let (left, top, width, height) = element.geometry.to_aabb();
        VisualBounds {
            left: f64::from(left),
            top: f64::from(top),
            right: f64::from(left.saturating_add(width)),
            bottom: f64::from(top.saturating_add(height)),
        }
    }

    /// Join same-line elements into one line spanning their union. A single element is returned
    /// unchanged, and an empty group as `None`.
    fn merge_line_elements(elements: Vec<OcrElement>) -> Option<OcrElement> {
        let mut elements = elements.into_iter();
        let mut merged = elements.next()?;
        let mut parts = Vec::new();
        let mut left = f64::INFINITY;
        let mut top = f64::INFINITY;
        let mut right = f64::NEG_INFINITY;
        let mut bottom = f64::NEG_INFINITY;
        let mut weighted_recognition = 0.0;
        let mut detection_sum = 0.0;
        let mut detection_count = 0usize;
        let mut weight_sum = 0.0;
        let include = |element: &OcrElement,
                       parts: &mut Vec<String>,
                       left: &mut f64,
                       top: &mut f64,
                       right: &mut f64,
                       bottom: &mut f64,
                       weighted_recognition: &mut f64,
                       detection_sum: &mut f64,
                       detection_count: &mut usize,
                       weight_sum: &mut f64| {
            let bounds = Self::element_visual_bounds(element);
            *left = left.min(bounds.left);
            *top = top.min(bounds.top);
            *right = right.max(bounds.right);
            *bottom = bottom.max(bounds.bottom);
            let text = element.text.trim();
            let weight = text.chars().count().max(1) as f64;
            *weighted_recognition += element.confidence.recognition * weight;
            *weight_sum += weight;
            if let Some(detection) = element.confidence.detection {
                *detection_sum += detection * weight;
                *detection_count += 1;
            }
            parts.push(text.to_string());
        };
        include(
            &merged,
            &mut parts,
            &mut left,
            &mut top,
            &mut right,
            &mut bottom,
            &mut weighted_recognition,
            &mut detection_sum,
            &mut detection_count,
            &mut weight_sum,
        );
        let mut merged_count = 1usize;
        for element in elements {
            include(
                &element,
                &mut parts,
                &mut left,
                &mut top,
                &mut right,
                &mut bottom,
                &mut weighted_recognition,
                &mut detection_sum,
                &mut detection_count,
                &mut weight_sum,
            );
            merged_count += 1;
        }
        if merged_count == 1 {
            return Some(merged);
        }
        let detection = (detection_count > 0).then(|| detection_sum / weight_sum);
        merged.text = parts
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        merged.geometry = crate::types::OcrBoundingGeometry::Quadrilateral {
            points: vec![
                (left.round() as u32, top.round() as u32).into(),
                (right.round() as u32, top.round() as u32).into(),
                (right.round() as u32, bottom.round() as u32).into(),
                (left.round() as u32, bottom.round() as u32).into(),
            ],
        };
        merged.confidence = crate::types::OcrConfidence {
            detection,
            recognition: if weight_sum > 0.0 {
                weighted_recognition / weight_sum
            } else {
                0.0
            },
        };
        Some(merged)
    }

    fn merge_same_line_elements(elements: &[OcrElement]) -> Vec<OcrElement> {
        let bounds = elements
            .iter()
            .map(|element| Some(Self::element_visual_bounds(element)))
            .collect::<Vec<_>>();
        Self::group_visual_lines(&bounds)
            .into_iter()
            .filter_map(|members| {
                let group = members
                    .into_iter()
                    .filter_map(|index| elements.get(index).cloned())
                    .collect::<Vec<_>>();
                Self::merge_line_elements(group)
            })
            .collect()
    }

    fn ranges_share_vertical_column(left_min: u32, left_max: u32, right_min: u32, right_max: u32) -> bool {
        let overlap = left_max.min(right_max).saturating_sub(left_min.max(right_min));
        let narrower_width = left_max
            .saturating_sub(left_min)
            .min(right_max.saturating_sub(right_min));
        narrower_width > 0 && overlap as f32 / narrower_width as f32 >= VERTICAL_COLUMN_MIN_OVERLAP_RATIO
    }

    /// The limits for decoding an image in this call (GH#1554): [`OcrConfig::security_limits`],
    /// which the extraction routes fill from `ExtractionConfig::security_limits`, else
    /// `SecurityLimits::default()`, never an unbounded check.
    fn resolve_security_limits(config: &OcrConfig) -> crate::security::SecurityLimits {
        config.security_limits.clone().unwrap_or_default()
    }

    fn is_vertical_text_block(block: &xberg_paddle_ocr::DetailedTextBlock) -> bool {
        let Some((min_x, min_y, max_x, max_y)) = Self::block_bounds(block) else {
            return false;
        };
        let width = max_x.saturating_sub(min_x);
        let height = max_y.saturating_sub(min_y);
        height as f32 >= width as f32 * VERTICAL_TEXT_MIN_ASPECT_RATIO
    }

    fn block_bounds(block: &xberg_paddle_ocr::DetailedTextBlock) -> Option<(u32, u32, u32, u32)> {
        let first = block.block.box_points.first()?;
        Some(block.block.box_points.iter().fold(
            (first.x, first.y, first.x, first.y),
            |(min_x, min_y, max_x, max_y), point| {
                (
                    min_x.min(point.x),
                    min_y.min(point.y),
                    max_x.max(point.x),
                    max_y.max(point.y),
                )
            },
        ))
    }

    /// Clamp the configured recognition batch size to the supported range.
    fn effective_rec_batch_size(config: &PaddleOcrConfig) -> u32 {
        config
            .rec_batch_num
            .clamp(MIN_RECOGNITION_BATCH_SIZE, MAX_RECOGNITION_BATCH_SIZE)
    }

    /// Perform actual OCR inference (runs in blocking context).
    ///
    /// `PaddleOcrEngine::detect_detailed` takes `&self`, but that does **not** mean pages OCR
    /// concurrently: each underlying `ort::Session` is still wrapped in a `Mutex`
    /// (`crates/xberg-paddle-ocr/src/inference/ort_backend.rs`) because `ort::Session::run`
    /// requires `&mut self`. Concurrent calls into this function serialize on that mutex —
    /// see `paddle_inference_thread_count` above for why that is handled by widening the
    /// session's own intra-op thread budget instead.
    fn perform_ocr(
        page: PageInput,
        ocr_engine: &Arc<PaddleOcrEngine>,
        config: &PaddleOcrConfig,
        security_limits: &crate::security::SecurityLimits,
        deskew: bool,
        ruled_repairs: RuledRepairs,
    ) -> Result<PaddleRasterOcr> {
        let retained_source_bytes = if deskew { page.retained_source_bytes() } else { 0 };
        let raster_holder = if deskew { page.raster_holder() } else { None };
        let img = page.decode(security_limits).map_err(|e| crate::XbergError::Ocr {
            message: e.to_string(),
            source: Some(Box::new(e)),
        })?;
        let (img, deskew_failure) =
            crate::image::deskew::deskew_paddle_page(deskew, img, retained_source_bytes, security_limits);
        drop(raster_holder);
        let processed_width = img.width();
        let processed_height = img.height();

        let padding = config.padding;
        let max_side_len = config.det_limit_side_len;
        let box_score_thresh = config.det_db_box_thresh;
        let box_thresh = config.det_db_thresh;
        let un_clip_ratio = config.det_db_unclip_ratio;
        let do_angle = config.use_angle_cls;
        let most_angle = false;
        let rec_batch_size = Self::effective_rec_batch_size(config);

        let mut options =
            xberg_paddle_ocr::DetectOptions::new(padding, max_side_len, box_score_thresh, box_thresh, un_clip_ratio);
        options.do_angle = do_angle;
        options.most_angle = most_angle;
        options.rec_batch_size = rec_batch_size;

        let result = ocr_engine
            .detect_detailed(
                &img,
                &options,
                &crate::core::extractor::cacheability::ocr_stop_requested,
            )
            .map_err(|e| detection_error(e, crate::core::extractor::cacheability::ocr_stop_token().as_ref()))?;
        let omitted_regions = result.omitted_regions;

        let drop_score = config.drop_score;
        let total_detected = result.text_blocks.len();
        let mut discarded = DropScoreDiscardStats::default();
        let mut kept_box_scores = BoxScoreSummary::default();
        let mut discarded_box_scores = BoxScoreSummary::default();
        let text_blocks: Vec<_> = result
            .text_blocks
            .into_iter()
            .filter(|block| {
                // `passes_drop_score` is the same predicate this replaced (`text_score >=
                // drop_score && !text_score.is_nan()`), factored out so its boundary case is
                // unit-testable. `discarded.record` is a side effect only, called exclusively
                // for blocks this predicate rejects, and never influences the boolean returned.
                let keep = passes_drop_score(block.block.text_score, drop_score);
                if keep {
                    kept_box_scores.record(block.block.box_score);
                } else {
                    discarded.record(block.block.text_score);
                    discarded_box_scores.record(block.block.box_score);
                }
                keep
            })
            .collect();

        // What `drop_score` (default 0.5) discards above, before any of it becomes an element
        // or contributes text — the population the confidence-gate measurement on
        // `process_image` (#675) explicitly could not see, since the surviving detections' mean
        // cannot see what never survived. No page number or path reaches this function
        // (`perform_ocr` takes only the page, `ocr_engine`, `config`), so pages are
        // identified by a content hash of the exact pixels OCR'd here; compute the same hash
        // offline over a known page image to line these numbers up against it.
        let page_hash = confidence_page_hash(img.as_raw());
        tracing::debug!(
            target: "xberg::paddle::confidence",
            page_hash,
            drop_score,
            total_detected,
            kept = text_blocks.len(),
            discarded_count = discarded.discarded_count,
            discarded_nan_count = discarded.nan_count,
            discarded_mean_score = discarded.mean(),
            discarded_min_score = discarded.min,
            discarded_max_score = discarded.max,
            discarded_histogram = ?discarded.histogram,
            // `box_score` is DBNet's detection-region confidence, independent of the `text_score`
            // recognition confidence above — see `BoxScoreSummary`'s doc comment for why this is
            // the untested signal worth sweeping instead of `drop_score` itself.
            kept_box_score_mean = kept_box_scores.mean(),
            kept_box_score_min = kept_box_scores.min,
            kept_box_score_max = kept_box_scores.max,
            discarded_box_score_mean = discarded_box_scores.mean(),
            discarded_box_score_min = discarded_box_scores.min,
            discarded_box_score_max = discarded_box_scores.max,
            "PaddleOCR drop_score discard stats"
        );

        tracing::debug!(text_block_count = text_blocks.len(), "PaddleOCR detection completed");

        let mut repair = PaddleRuledRepair::default();
        if ruled_repairs.punctuation && ruled_punctuation::eligible(&img, text_blocks.len()) {
            let candidate = catch_unwind(std::panic::AssertUnwindSafe(|| {
                Self::repair_ruled_table(&img, &text_blocks, ocr_engine)
            }));
            if let Ok(corrected) = candidate {
                repair.blocks = corrected;
            }
        }

        let candidate_blocks = repair.blocks.as_deref().unwrap_or(&text_blocks);
        if ruled_repairs.split_rows
            && ruled_punctuation::eligible(&img, candidate_blocks.len())
            && !crate::core::extractor::cacheability::ocr_stop_requested()
        {
            repair.rows = Self::table_for_blocks(candidate_blocks).and_then(|table| {
                ruled_punctuation::split_rows::recover(&img, table, candidate_blocks, ruled_repairs.fused_words)
            });
        }
        if ruled_repairs.punctuation
            && let Some(recovery) = &repair.rows
        {
            let candidate = catch_unwind(std::panic::AssertUnwindSafe(|| {
                Self::repair_ruled_rows(&img, candidate_blocks, recovery, ocr_engine)
            }));
            if let Ok(Some((corrected, revised))) = candidate {
                repair.blocks = Some(corrected);
                repair.rows = Some(revised);
            }
        }
        Ok(PaddleRasterOcr {
            blocks: text_blocks,
            width: processed_width,
            height: processed_height,
            repair,
            omitted_regions,
            deskew_failure,
        })
    }

    fn table_for_blocks(blocks: &[xberg_paddle_ocr::DetailedTextBlock]) -> Option<Table> {
        let mut lines = Vec::with_capacity(blocks.len());
        let mut words = Vec::new();
        for block in blocks {
            let group = detailed_text_block_to_elements(block, 1).ok()??;
            lines.push(group.line);
            words.extend(group.words);
        }
        lines.extend(words);
        let mut tables = Self::build_ocr_tables_from_words(&elements_to_hocr_words(&lines, 0.3)).tables;
        (tables.len() == 1).then(|| tables.remove(0))
    }

    fn repair_ruled_table(
        image: &image::RgbImage,
        blocks: &[xberg_paddle_ocr::DetailedTextBlock],
        engine: &PaddleOcrEngine,
    ) -> Option<Vec<xberg_paddle_ocr::DetailedTextBlock>> {
        let stopped = crate::core::extractor::cacheability::ocr_stop_requested;
        if stopped() {
            return None;
        }
        let stock = Self::table_for_blocks(blocks)?;
        let edits = ruled_punctuation::corrections(image, &stock, blocks, stopped, |crop| {
            engine
                .recognize_source_crop(crop)
                .ok()
                .map(|text| text.trim().to_owned())
        })?;
        if edits.is_empty() {
            return None;
        }

        let mut corrected = blocks.to_vec();
        let mut expected = stock.cells;
        for (block_index, row, column, text) in edits {
            expected[row][column] = text.clone();
            corrected[block_index].block.text = text.clone();
            corrected[block_index].words[0].word.text = text;
        }
        let verified = Self::table_for_blocks(&corrected)?.cells == expected;
        (verified && !stopped()).then_some(corrected)
    }

    fn repair_ruled_rows(
        image: &image::RgbImage,
        blocks: &[xberg_paddle_ocr::DetailedTextBlock],
        recovery: &ruled_punctuation::split_rows::RowRecovery,
        engine: &PaddleOcrEngine,
    ) -> Option<(
        Vec<xberg_paddle_ocr::DetailedTextBlock>,
        ruled_punctuation::split_rows::RowRecovery,
    )> {
        let stopped = crate::core::extractor::cacheability::ocr_stop_requested;
        if stopped() {
            return None;
        }
        let edits = recovery.punctuation_edits(image, blocks, stopped, |crop| {
            engine
                .recognize_source_crop(crop)
                .ok()
                .map(|text| text.trim().to_owned())
        })?;
        if edits.is_empty() {
            return None;
        }
        let mut corrected = blocks.to_vec();
        for (index, _, _, text) in &edits {
            corrected[*index].block.text.clone_from(text);
            corrected[*index].words[0].word.text.clone_from(text);
        }
        let stock = Self::table_for_blocks(&corrected)?;
        let revised = ruled_punctuation::split_rows::recover(image, stock, &corrected, true)?;
        (recovery.matches_with_edits(&revised, &edits) && !stopped()).then_some((corrected, revised))
    }

    /// Clusters `words` into table-candidate regions, reconstructs a grid for each, validates
    /// it structurally, and builds the `Table` entries `process_image` returns -- including a
    /// real `bounding_box` derived from the region's word extents (#defect-1: previously left
    /// `None`, which meant nothing downstream -- `table_bboxes_by_page` /
    /// `filter_segments_by_table_bboxes` -- could suppress the prose the table duplicates).
    fn build_ocr_tables_from_words(words: &[crate::table_core::HocrWord]) -> BuiltOcrTables {
        let mut tables: Vec<Table> = vec![];
        let mut rejected_candidates = 0u32;

        for region_words in crate::table_core::cluster_words_into_table_regions(words) {
            if region_words.len() < crate::table_core::MIN_TABLE_CANDIDATE_WORDS {
                continue;
            }

            let cells = reconstruct_table(&region_words, TABLE_COLUMN_ALIGNMENT_THRESHOLD_PX, 0.5);

            // Every recognised word on the page is a clustering candidate, so ordinary prose can
            // reconstruct into one giant sparse grid (measured: 36 columns by 390 rows on a
            // 16-page ordinance with no tables). The structural filter Tesseract's proof starts
            // with rejects those shapes. It needs the `pdf` feature; without it candidates pass
            // unfiltered, as Tesseract's do in that build. ~keep
            let verdict = accept_region_cells(cells, |cells| {
                #[cfg(feature = "pdf")]
                {
                    crate::pdf::table_reconstruct::post_process_table(cells, false, false)
                }
                #[cfg(not(feature = "pdf"))]
                {
                    Some(cells)
                }
            });
            let cells = match verdict {
                RegionCells::Table(cells) => cells,
                RegionCells::Empty => continue,
                RegionCells::Unproven | RegionCells::NoGrid => {
                    rejected_candidates += 1;
                    continue;
                }
            };

            tables.push(Table {
                cells,
                // `process_image` OCRs a single image/page at a time and has no
                // document-level page context to draw from here — Tesseract's own
                // equivalent push site (`ocr::processor::execution::process_ocr_result`)
                // hardcodes the same value for the same reason; callers with real
                // multi-page context (e.g. the PDF mixed route) reassign it afterward.
                page_number: 1,
                bounding_box: Some(pixel_table_bbox(word_region_bounds(&region_words))),
                ..Default::default()
            });
        }

        BuiltOcrTables {
            tables,
            rejected_candidates,
        }
    }

    fn region_limit_warning(omitted: usize) -> Option<crate::types::ProcessingWarning> {
        (omitted > 0).then(|| crate::types::ProcessingWarning {
            source: Cow::Borrowed("paddle-ocr-region-limit"),
            message: Cow::Owned(format!(
                "PaddleOCR omitted {omitted} low-scoring text region(s) over the per-page region limit"
            )),
        })
    }

    fn table_rejection_warning(count: u32) -> Option<crate::types::ProcessingWarning> {
        (count > 0).then(|| crate::types::ProcessingWarning {
            source: Cow::Borrowed("paddle-ocr-table-detection"),
            message: Cow::Owned(format!(
                "PaddleOCR rejected {count} table candidate region(s) during structural validation"
            )),
        })
    }

    /// The page document `process_image` returns: one `OcrText` element per recognised line, less the
    /// lines a detected table carries. Line and table bboxes are both `to_aabb` of the same
    /// recognition pass, so they share one pixel space here.
    /// Set what every PaddleOCR result shares, on top of what recognition produced.
    fn build_extracted_document(recognized: ExtractedDocument, languages: &[String]) -> ExtractedDocument {
        ExtractedDocument {
            mime_type: Cow::Borrowed("text/plain"),
            detected_languages: to_iso639_3(languages),
            ..recognized
        }
    }

    fn build_ocr_document(line_elements: &[OcrElement], tables: &[Table]) -> crate::types::internal::InternalDocument {
        use crate::types::extraction::BoundingBox;
        use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
        use crate::types::ocr_elements::OcrElementLevel;

        // Boxes on one visual line are one line first; then PaddleOCR has no paragraph
        // concept of its own (only per-line geometry), so lines are grouped into blocks
        // tagged with the same `hocr_block_id` attribute Tesseract's hOCR parser writes,
        // letting `pdf::structure::adapters::ocr_doc_to_paragraphs` merge them with zero
        // changes to its merge logic (#631).
        let merged_lines = Self::merge_same_line_elements(line_elements);
        let block_ids = crate::ocr::conversion::assign_line_block_ids(&merged_lines);

        let mut doc = InternalDocument::new("pdf");
        for (elem, block_id) in merged_lines.iter().zip(block_ids) {
            let (left, top, width, height) = elem.geometry.to_aabb();
            let bbox = BoundingBox {
                x0: left as f64,
                y0: top as f64,
                x1: (left + width) as f64,
                y1: (top + height) as f64,
            };
            let mut ie = InternalElement::text(
                ElementKind::OcrText {
                    level: OcrElementLevel::Line,
                },
                &elem.text,
                0,
            )
            .with_page(elem.page_number);
            ie.bbox = Some(bbox);
            ie.ocr_confidence = Some(elem.confidence.clone());
            ie.ocr_geometry = Some(elem.geometry.clone());
            ie.attributes = Some(
                [(crate::ocr::hocr_parser::HOCR_BLOCK_ID_ATTRIBUTE.to_string(), block_id)]
                    .into_iter()
                    .collect(),
            );
            doc.push_element(ie);
        }
        let claiming_tables = tables
            .iter()
            .filter_map(|table| Some((table.bounding_box?, table.cells.as_slice())));
        drop_document_elements_claimed_by_tables(&mut doc, claiming_tables, false, &[]);
        doc
    }

    fn select_output_elements(
        lines: &[OcrElement],
        words: &[OcrElement],
        config: Option<&OcrElementConfig>,
    ) -> Vec<OcrElement> {
        let Some(config) = config else {
            return Vec::new();
        };
        let elements = lines.iter().chain(words).cloned().collect::<Vec<_>>();
        config.select_elements(&elements)
    }
}

impl Plugin for PaddleOcrBackend {
    fn name(&self) -> &str {
        "paddle-ocr"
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

/// The engine reports `Cancelled` for any stop. Only a caller's cancellation may stay `Cancelled`,
/// which ends the whole extraction; a time limit must leave the finished pages usable.
fn detection_error(
    error: xberg_paddle_ocr::OcrError,
    token: Option<&crate::cancellation::CancellationToken>,
) -> crate::XbergError {
    match error {
        xberg_paddle_ocr::OcrError::Cancelled if token.is_some_and(|token| token.is_cancelled()) => {
            crate::XbergError::Cancelled
        }
        xberg_paddle_ocr::OcrError::Cancelled => crate::XbergError::Timeout {
            elapsed_ms: 0,
            limit_ms: 0,
        },
        error => crate::XbergError::Ocr {
            message: format!("PaddleOCR detection failed: {error}"),
            source: Some(Box::new(error)),
        },
    }
}

impl PaddleOcrBackend {
    /// The one read behind every `OcrBackend` entry point.
    async fn process_page_input(&self, input: PageInput, config: &OcrConfig) -> Result<OcrPageRead> {
        if matches!(&input, PageInput::Encoded(bytes) if bytes.is_empty()) {
            return Err(crate::XbergError::Validation {
                message: "Empty image data provided to PaddleOCR".to_string(),
                source: None,
            });
        }

        let options: PaddleOptions = parse_backend_options(
            crate::plugins::registry::PADDLE_OCR,
            config.backend_options.as_ref(),
            config.call_context,
        )?;

        let effective_config: Arc<PaddleOcrConfig> = match config.paddle_ocr_settings.as_ref() {
            Some(overridden) => Arc::new(overridden.clone()),
            None => Arc::clone(&self.config),
        };
        let cache_dir = effective_config.checked_cache_dir()?;
        let model_context = self.model_context(&cache_dir)?;
        let effective_accel = self.resolve_acceleration(config.acceleration.as_ref());

        let security_limits = Self::resolve_security_limits(config);

        let languages = config.effective_languages();
        let (paddle_lang, mut processing_warnings) = super::select_paddle_language(&languages)?;

        let ruled_repairs =
            RuledRepairs::for_request(input.encoded_bytes(), config, &options, &effective_config, paddle_lang);
        let mut rotation_outcome = None;
        let page = if config.auto_rotate == Some(true) {
            let decoded_image = Self::decode_for_orientation(input.clone(), security_limits.clone()).await?;
            let retained_source_bytes = input.retained_source_bytes();
            // The input owns another reference on the decoded route. Release it before
            // rotation. Keep raster ownership alive for the shared-source copy path.
            let raster = match input {
                PageInput::Raster(raster) => Some(raster),
                PageInput::Decoded { image, .. } => {
                    drop(image);
                    None
                }
                PageInput::Encoded(_) => None,
            };
            let orientation_context = Arc::clone(&model_context);
            let orientation_acceleration = effective_accel.clone();
            let (decoded_image, orientation) = detect_and_rotate_on_worker(
                decoded_image,
                retained_source_bytes,
                security_limits.clone(),
                move |image, limits| {
                    Self::detect_orientation(image, &orientation_context, orientation_acceleration, limits)
                },
            )
            .await;
            match orientation {
                Ok(outcome) => {
                    let rotated = outcome.auto_rotated();
                    if outcome.downsampled {
                        crate::core::diagnostics::push_warning(
                            &mut processing_warnings,
                            "paddle-ocr",
                            crate::ocr_metadata_keys::OCR_ROTATION_DOWNSAMPLED_WARNING,
                        );
                    }
                    rotation_outcome = Some(outcome);
                    PageInput::after_orientation(decoded_image, retained_source_bytes, raster, rotated)
                }
                Err(failure) => {
                    failure.report_unrotated_read(&mut processing_warnings);
                    rotation_outcome = Some(RotationOutcome::unrotated(
                        decoded_image.width(),
                        decoded_image.height(),
                    ));
                    PageInput::after_orientation(decoded_image, retained_source_bytes, raster, false)
                }
            }
        } else {
            input
        };

        let PaddlePageOcr {
            text,
            line_elements,
            word_elements,
            processed_width,
            processed_height,
            row_recovery,
            omitted_regions,
            deskew_failure,
        } = Self::do_ocr(
            page,
            paddle_lang,
            PaddleOcrExecution {
                context: model_context,
                config: Arc::clone(&effective_config),
                acceleration: effective_accel,
                deskew: crate::core::config::ocr::deskew_request::requested(config),
            },
            &security_limits,
            ruled_repairs,
        )
        .await?;
        if let Some(failure) = deskew_failure {
            report_deskew_failure(failure, &mut processing_warnings);
        }
        let rotation_outcome =
            rotation_outcome.unwrap_or_else(|| RotationOutcome::unrotated(processed_width, processed_height));

        // PaddleOCR pages are deliberately NOT gated on recognition confidence. This logging
        // records the measurement that ruled it out, so the absence does not read as an
        // oversight and the next attempt does not repeat it (#675).
        //
        // Measured on ordinance_2197_scanned.pdf, whose 16 pages include 5 plat/drawing pages
        // that Tesseract drops at mean confidence 36-62 against its threshold of 75: every one
        // of the 16 PaddleOCR pages reports a mean recognition confidence between 0.7909 and
        // 0.9898. The engine is 79-99% confident on pages whose text reads
        // "e, n h me nd me n ae c que by l an pable re, a". The five lowest means are 0.7909,
        // 0.8220, 0.8678, 0.8684 and 0.9298 while the sixth is 0.9393 — a gap of 0.0095 — so no
        // threshold separates the drawings from legitimate text. Minimum confidence is no
        // better: the highest per-page minimum, 0.9546, belongs to a page in the bad set.
        //
        // A different signal is needed. The most promising is what `drop_score` (default 0.5)
        // DISCARDS above, since the surviving detections' mean cannot see it.
        let recognition_confidences: Vec<f64> = line_elements
            .iter()
            .map(|element| element.confidence.recognition)
            .collect();
        if !recognition_confidences.is_empty() {
            let observed = recognition_confidences.iter().sum::<f64>() / recognition_confidences.len() as f64;
            let min = recognition_confidences.iter().copied().fold(f64::INFINITY, f64::min);
            tracing::debug!(
                target: "xberg::paddle::confidence",
                detections = recognition_confidences.len(),
                mean_recognition_confidence = observed,
                min_recognition_confidence = min,
                "PaddleOCR page recognition confidence"
            );
        }

        if let Some(warning) = Self::region_limit_warning(omitted_regions) {
            processing_warnings.push(warning);
        }

        let text_blocks_count = line_elements.len();

        let mut tables: Vec<Table> = vec![];
        let mut table_metadata = OcrMetadata::default();

        if effective_config.enable_table_detection && !line_elements.is_empty() {
            let table_elements = line_elements.iter().chain(&word_elements).cloned().collect::<Vec<_>>();
            let words = elements_to_hocr_words(&table_elements, 0.3);
            let built = Self::build_ocr_tables_from_words(&words);
            tables = built.tables;
            table_metadata = crate::ocr_metadata_keys::table_grid_metadata(
                tables.len() as u32,
                tables.first().map(|table| table.cells.as_slice()),
            );
            if let Some(recovery) = row_recovery {
                recovery.apply(&mut tables);
            }
            if let Some(warning) = Self::table_rejection_warning(built.rejected_candidates) {
                processing_warnings.push(warning);
            }
        }

        let ocr_doc = Self::build_ocr_document(&line_elements, &tables);

        tracing::debug!(
            text_blocks = text_blocks_count,
            line_elements = line_elements.len(),
            word_elements = word_elements.len(),
            internal_doc_elements = ocr_doc.elements.len(),
            "PaddleOCR InternalDocument built"
        );

        let metadata = Metadata {
            format: Some(FormatMetadata::Ocr(OcrMetadata {
                language: paddle_lang.to_string(),
                psm: 3,
                output_format: "text".to_string(),
                ..table_metadata
            })),
            additional: image_metadata(&rotation_outcome),
            ..Default::default()
        };

        let output_elements =
            Self::select_output_elements(&line_elements, &word_elements, config.element_config.as_ref());
        let document = Self::build_extracted_document(
            ExtractedDocument {
                content: text,
                metadata,
                tables: tables.into_iter().map(std::sync::Arc::new).collect(),
                ocr_elements: output_elements,
                ocr_internal_document: Some(ocr_doc),
                processing_warnings,
                ..Default::default()
            },
            &languages,
        );
        Ok(paddle_page_read(
            document,
            (processed_width, processed_height),
            rotation_outcome.backend_rotation,
        ))
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl OcrBackend for PaddleOcrBackend {
    async fn process_image(&self, image_bytes: &[u8], config: &OcrConfig) -> Result<ExtractedDocument> {
        self.process_image_owned(bytes::Bytes::copy_from_slice(image_bytes), config)
            .await
    }

    async fn process_image_owned(&self, image_bytes: bytes::Bytes, config: &OcrConfig) -> Result<ExtractedDocument> {
        self.process_page(image_bytes, config).await.map(|page| page.document)
    }

    async fn process_page(&self, image_bytes: bytes::Bytes, config: &OcrConfig) -> Result<OcrPageRead> {
        self.process_page_input(PageInput::Encoded(image_bytes), config).await
    }

    async fn process_rgb_pixels(
        &self,
        raster: Arc<crate::plugins::OcrRaster>,
        config: &OcrConfig,
    ) -> Result<ExtractedDocument> {
        self.process_page_input(PageInput::Raster(raster), config)
            .await
            .map(|page| page.document)
    }

    async fn process_image_file(&self, path: &Path, config: &OcrConfig) -> Result<ExtractedDocument> {
        let bytes = tokio::fs::read(path).await?;
        self.process_image_owned(bytes::Bytes::from(bytes), config).await
    }

    fn supports_language(&self, lang: &str) -> bool {
        map_language_code(lang).is_some()
    }

    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::PaddleOCR
    }

    fn capabilities(&self) -> crate::plugins::OcrCapabilities {
        crate::plugins::OcrCapabilities {
            // PaddleOCR never derives a page-level aggregate confidence: per-element `text_score`
            // exists but no page-level number is written.
            confidence_semantics: crate::plugins::ConfidenceSemantics::None,
            // The raster the PDF OCR pipeline hands a backend is in the page's raw MediaBox axes,
            // which for a `/Rotate`d page is sideways. PaddleOCR does not reliably recognise sideways
            // text on scanned `/Rotate 90` pages (#4511), and `auto_rotate` is opt-in, so the pipeline
            // must rotate the raster upright before calling `process_image` (matching Tesseract, #2172).
            page_orientation_handling: crate::plugins::PageOrientationHandling::RequiresUpright,
            table_detection: self.config.enable_table_detection,
            deskews_raster: true,
            ..Default::default()
        }
    }

    fn supported_languages(&self) -> Vec<String> {
        super::SUPPORTED_LANGUAGES.iter().map(|s| s.to_string()).collect()
    }

    #[cfg_attr(alef, alef(skip))]
    fn probe(&self, config: &OcrConfig) -> crate::doctor::DoctorCheck {
        use crate::doctor::DoctorCheck;

        let set = match RequiredModelSet::resolve(&self.config, config) {
            Ok(set) => set,
            Err(error) => return DoctorCheck::fail("ocr.paddle-ocr", error.to_string()),
        };
        let family = set.family;
        match set
            .manager
            .check_models_cached(&set.version, family, &set.tier, set.include_doc_ori, set.include_cls)
        {
            Ok(artifacts) => {
                let missing: Vec<&str> = artifacts
                    .iter()
                    .filter(|(_, cached)| !cached)
                    .map(|(label, _)| label.as_str())
                    .collect();
                if missing.is_empty() {
                    DoctorCheck::pass(
                        "ocr.paddle-ocr",
                        format!("all models cached and verified ({family} recognition)"),
                    )
                } else {
                    DoctorCheck::skip(
                        "ocr.paddle-ocr",
                        format!(
                            "models not cached locally: {} (will download on first use)",
                            missing.join(", ")
                        ),
                    )
                }
            }
            Err(e) => DoctorCheck::fail("ocr.paddle-ocr", format!("{e}")),
        }
    }
}

impl Default for PaddleOcrBackend {
    fn default() -> Self {
        Self::with_config(PaddleOcrConfig::default())
            .unwrap_or_else(|e| panic!("Failed to create default PaddleOcrBackend: {}", e))
    }
}

/// The model files a read of an `OcrConfig` loads, resolved from the backend's own settings and
/// the request's overrides the way the runtime resolves them.
pub(crate) struct RequiredModelSet {
    pub(crate) manager: ModelManager,
    pub(crate) version: String,
    pub(crate) family: &'static str,
    pub(crate) tier: String,
    pub(crate) include_doc_ori: bool,
    /// Whether the read runs the angle classifier, so its model is part of the set.
    pub(crate) include_cls: bool,
}

impl RequiredModelSet {
    /// `base` is the backend's configuration; `config` may override it per request.
    pub(crate) fn resolve(base: &PaddleOcrConfig, config: &OcrConfig) -> Result<Self> {
        let effective = config.paddle_ocr_settings.clone().unwrap_or_else(|| base.clone());
        let (paddle_lang, _warnings) = super::select_paddle_language(&config.effective_languages())?;
        Ok(Self {
            manager: ModelManager::new(effective.checked_cache_dir()?),
            version: effective.model_version,
            family: language_to_script_family(paddle_lang),
            tier: effective.model_tier,
            include_doc_ori: config.auto_rotate == Some(true),
            include_cls: effective.use_angle_cls,
        })
    }

    /// Identifies the files on disk: the resolved cache root plus everything that selects them.
    #[cfg(all(feature = "ocr", feature = "pdf", not(target_arch = "wasm32")))]
    pub(crate) fn key(&self) -> String {
        format!(
            "{}|{}|{}|{}|{}|{}",
            self.manager.cache_dir().display(),
            self.version,
            self.family,
            self.tier,
            self.include_doc_ori,
            self.include_cls
        )
    }

    /// The cached file of every model, or `None` when any is missing. Reads no file contents
    /// and never downloads.
    #[cfg(all(feature = "ocr", feature = "pdf", not(target_arch = "wasm32")))]
    pub(crate) fn files(&self) -> Option<Vec<std::path::PathBuf>> {
        self.manager
            .cached_model_files(
                &self.version,
                self.family,
                &self.tier,
                self.include_doc_ori,
                self.include_cls,
            )
            .ok()
            .flatten()
    }

    /// Whether every file is cached and matches its pinned checksum. Hashes every file.
    #[cfg(all(feature = "ocr", feature = "pdf", not(target_arch = "wasm32")))]
    pub(crate) fn verified(&self) -> bool {
        self.manager
            .check_models_cached(
                &self.version,
                self.family,
                &self.tier,
                self.include_doc_ori,
                self.include_cls,
            )
            .is_ok_and(|artifacts| artifacts.iter().all(|(_, cached)| *cached))
    }
}

#[cfg(test)]
fn rotate_for_test(
    mut image: Arc<image::RgbImage>,
    orientation: crate::doc_orientation::OrientationResult,
    limits: &crate::security::SecurityLimits,
) -> std::result::Result<(RotationOutcome, Arc<image::RgbImage>), OrientationFailure> {
    let outcome = rotate_for_detected_orientation(&mut image, orientation, 0, limits)?;
    Ok((outcome, image))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;

    #[test]
    fn should_report_detected_languages_as_iso_639_3() {
        let document = PaddleOcrBackend::build_extracted_document(ExtractedDocument::default(), &["en".to_string()]);

        assert_eq!(document.detected_languages, vec!["eng".to_string()]);
    }

    #[test]
    fn a_stopped_detection_is_cancelled_only_when_the_caller_cancelled() {
        let token = crate::cancellation::CancellationToken::new();
        token.set_deadline(web_time::Instant::now());

        let timed_out = detection_error(xberg_paddle_ocr::OcrError::Cancelled, Some(&token));
        assert!(
            matches!(
                timed_out,
                crate::XbergError::Timeout {
                    elapsed_ms: 0,
                    limit_ms: 0
                }
            ),
            "{timed_out:?}"
        );

        token.cancel();
        let cancelled = detection_error(xberg_paddle_ocr::OcrError::Cancelled, Some(&token));
        assert!(matches!(cancelled, crate::XbergError::Cancelled), "{cancelled:?}");
    }

    #[test]
    fn an_engine_init_failure_keeps_the_engine_error_as_its_source() {
        let cause = xberg_paddle_ocr::OcrError::Io(std::io::Error::other("truncated model"));

        let error = engine_init_error("pp-ocrv6", "latin", "ort", cause);

        assert_eq!(
            error.to_string(),
            "OCR error: Failed to initialize PaddleOCR models for pp-ocrv6 (latin) on the ort backend: \
             IO error: truncated model"
        );
        assert_eq!(error.failure_kind(), Some(FailureKind::ModelLoad));
        let source = std::error::Error::source(&error)
            .and_then(std::error::Error::source)
            .and_then(|s| s.downcast_ref::<xberg_paddle_ocr::OcrError>());
        assert!(matches!(source, Some(xberg_paddle_ocr::OcrError::Io(_))), "{source:?}");
    }

    #[test]
    fn an_unreadable_model_directory_keeps_the_io_error_as_its_source() {
        let dir = tempfile::tempdir().unwrap();
        let not_a_directory = dir.path().join("model.bin");
        std::fs::write(&not_a_directory, b"weights").unwrap();

        let error = PaddleOcrBackend::find_onnx_model(&not_a_directory).unwrap_err();

        let source = std::error::Error::source(&error).and_then(|s| s.downcast_ref::<std::io::Error>());
        assert!(source.is_some(), "{error:?}");
    }

    #[test]
    fn confidence_page_hash_is_computed_only_when_debug_is_enabled() {
        let raw = [7u8; 64];

        let enabled = tracing::subscriber::with_default(
            tracing_subscriber::fmt()
                .with_max_level(tracing::Level::DEBUG)
                .with_writer(std::io::sink)
                .finish(),
            || confidence_page_hash(&raw),
        );
        let disabled = tracing::subscriber::with_default(
            tracing_subscriber::fmt()
                .with_max_level(tracing::Level::WARN)
                .with_writer(std::io::sink)
                .finish(),
            || confidence_page_hash(&raw),
        );

        assert_eq!(enabled, blake3::hash(&raw).to_hex()[..16].to_string());
        assert_eq!(enabled.len(), 16);
        assert!(disabled.is_empty());
    }

    /// `passes_drop_score` is the live predicate `perform_ocr`'s filter calls; this pins its
    /// current boundary behaviour: `text_score == drop_score` is `>=`, so it survives (is kept,
    /// not discarded). This test would fail if that boundary were ever flipped to strict `>`,
    /// which is the only way it can discriminate — the predicate is a one-line direct copy of
    /// the pre-instrumentation filter condition, so there is no separate "old" behaviour to
    /// diverge from today.
    #[test]
    fn passes_drop_score_keeps_the_exact_threshold_score() {
        let drop_score = 0.5_f32;
        assert!(passes_drop_score(drop_score, drop_score));
        assert!(passes_drop_score(drop_score + 0.01, drop_score));
        assert!(!passes_drop_score(drop_score - 0.01, drop_score));
    }

    /// NaN scores are excluded regardless of `drop_score`, matching the pre-instrumentation
    /// `&& !text_score.is_nan()` clause verbatim.
    #[test]
    fn passes_drop_score_rejects_nan_scores() {
        assert!(!passes_drop_score(f32::NAN, 0.5));
        assert!(!passes_drop_score(f32::NAN, 0.0));
    }

    /// Drives `DropScoreDiscardStats::record` with a synthetic set of discarded scores whose
    /// count, mean, min, max, and histogram bucketing are all known by hand, and asserts every
    /// field against the hand-computed value rather than a re-derived formula. This is a new
    /// struct built for this task, so there is no pre-instrumentation behaviour to diverge
    /// from — the test pins the arithmetic (mean = sum/count over non-NaN scores; NaN counted
    /// separately and excluded from sum/min/max/histogram; 5 equal-width buckets over
    /// `[0.0, 1.0]`) rather than catching a regression.
    #[test]
    fn drop_score_discard_stats_computes_exact_summary_from_synthetic_scores() {
        let mut stats = DropScoreDiscardStats::default();
        // Non-NaN discarded scores: 0.05, 0.15, 0.35, 0.49, plus two NaNs.
        for score in [0.05_f32, 0.15, 0.35, 0.49] {
            stats.record(score);
        }
        stats.record(f32::NAN);
        stats.record(f32::NAN);

        assert_eq!(stats.discarded_count, 6);
        assert_eq!(stats.nan_count, 2);
        assert_eq!(stats.scored_count(), 4);
        assert!((stats.mean() - (0.05 + 0.15 + 0.35 + 0.49) / 4.0).abs() < 1e-6);
        assert!((stats.min - 0.05).abs() < 1e-6);
        assert!((stats.max - 0.49).abs() < 1e-6);
        // Bucket width 0.2: [0.0,0.2) gets 0.05 and 0.15; [0.2,0.4) gets 0.35; [0.4,0.6) gets
        // 0.49; the top two buckets stay empty since nothing discarded here reaches 0.6.
        assert_eq!(stats.histogram, [2, 1, 1, 0, 0]);
    }

    /// An empty (no discards) summary reports zeroed fields rather than NaN/undefined values,
    /// so a "nothing discarded" page reads as `discarded_count = 0` with a well-defined mean of
    /// `0.0`, not a division-by-zero artifact.
    #[test]
    fn drop_score_discard_stats_defaults_to_zero_with_no_discards() {
        let stats = DropScoreDiscardStats::default();
        assert_eq!(stats.discarded_count, 0);
        assert_eq!(stats.nan_count, 0);
        assert_eq!(stats.mean(), 0.0);
        assert_eq!(stats.min, 0.0);
        assert_eq!(stats.max, 0.0);
        assert_eq!(stats.histogram, [0, 0, 0, 0, 0]);
    }

    /// A score exactly at a bucket boundary (0.2, 0.4, 0.6, 0.8) must round into the bucket
    /// starting there, not the one below — confirms `(score * buckets) as usize` truncates
    /// rather than rounding-to-nearest, and that a score of exactly `1.0` clamps into the last
    /// bucket instead of indexing one past the end.
    #[test]
    fn drop_score_discard_stats_histogram_boundaries_land_in_the_upper_bucket() {
        let mut stats = DropScoreDiscardStats::default();
        for score in [0.0_f32, 0.2, 0.4, 0.6, 0.8, 1.0] {
            stats.record(score);
        }
        assert_eq!(stats.histogram, [1, 1, 1, 1, 2]);
    }

    /// Drives `BoxScoreSummary::record` with a synthetic set of scores whose count, mean, min,
    /// and max are known by hand. This is a new struct built for this task, so there is no
    /// pre-instrumentation behaviour to diverge from — the test pins the arithmetic (mean =
    /// sum/count over non-NaN scores) rather than catching a regression.
    #[test]
    fn box_score_summary_computes_exact_summary_from_synthetic_scores() {
        let mut stats = BoxScoreSummary::default();
        for score in [0.62_f32, 0.71, 0.88, 0.93] {
            stats.record(score);
        }
        stats.record(f32::NAN);

        assert_eq!(stats.count, 4);
        assert!((stats.mean() - (0.62 + 0.71 + 0.88 + 0.93) / 4.0).abs() < 1e-6);
        assert!((stats.min - 0.62).abs() < 1e-6);
        assert!((stats.max - 0.93).abs() < 1e-6);
    }

    /// An empty (no recorded scores) summary reports zeroed fields rather than NaN/undefined
    /// values, matching `DropScoreDiscardStats::mean`'s "no data" convention.
    #[test]
    fn box_score_summary_defaults_to_zero_with_no_scores() {
        let stats = BoxScoreSummary::default();
        assert_eq!(stats.count, 0);
        assert_eq!(stats.mean(), 0.0);
        assert_eq!(stats.min, 0.0);
        assert_eq!(stats.max, 0.0);
    }

    /// The session must receive the *entire* resolved process budget, not the hardcoded `1`
    /// this replaced. `workers * intra_threads <= budget` still holds because the mutex caps
    /// PaddleOCR to one concurrent worker. Honest caveat: this is a new pure function, so there
    /// is no unfixed version of it to fail against — the assertion's value is pinning the policy
    /// so a future clamp back to `1` (or a multi-session pool) is forced to revisit it.
    #[test]
    fn paddle_session_thread_budget_grants_the_full_resolved_budget() {
        assert_eq!(paddle_session_thread_budget(1), 1);
        assert_eq!(paddle_session_thread_budget(4), 4);
        assert_eq!(paddle_session_thread_budget(8), 8);
    }

    /// `resolve_thread_budget` never returns `0`, but the pure function must not assume it —
    /// `with_intra_threads(0)` would be a session-construction footgun.
    #[test]
    fn paddle_session_thread_budget_floors_at_one() {
        assert_eq!(paddle_session_thread_budget(0), 1);
    }

    const INSTALLED_BUDGET_VARIABLE: &str = "XBERG_PADDLE_INSTALLED_BUDGET";

    /// GH#2649: the session budget must be the one installed from the request's
    /// `ConcurrencyConfig.max_threads`, not a fresh host-derived default. The install is
    /// first-call-wins per process, so it runs in a child process of its own.
    #[test]
    fn paddle_inference_thread_count_follows_the_installed_process_budget() {
        let host_default = crate::core::config::concurrency::resolve_thread_budget(None);
        let installed = if host_default > 1 { 1 } else { 2 };
        crate::utils::test_support::run_child_test(
            "paddle_ocr::backend::tests::paddle_inference_thread_count_installed_budget_child",
            INSTALLED_BUDGET_VARIABLE,
            installed.to_string(),
            |_| {},
        );
    }

    #[test]
    #[ignore = "run in an isolated subprocess by paddle_inference_thread_count_follows_the_installed_process_budget"]
    fn paddle_inference_thread_count_installed_budget_child() {
        let Some(installed) = crate::utils::test_support::child_test_root(INSTALLED_BUDGET_VARIABLE) else {
            return;
        };
        let installed: usize = installed.to_str().unwrap().parse().unwrap();
        let config = crate::core::config::ConcurrencyConfig {
            max_threads: Some(installed),
            ..Default::default()
        };
        crate::core::config::concurrency::init_thread_pools(Some(&config));
        assert_eq!(paddle_inference_thread_count(), paddle_session_thread_budget(installed));
    }

    const CONCURRENT_INITIALIZER_COUNT: usize = 8;

    #[test]
    fn engine_init_cell_initializes_a_key_once_across_threads() {
        let pool = Arc::new(Mutex::new(AHashMap::new()));
        let start = Arc::new(Barrier::new(CONCURRENT_INITIALIZER_COUNT));
        let initialization_count = Arc::new(AtomicUsize::new(0));

        let workers = (0..CONCURRENT_INITIALIZER_COUNT)
            .map(|_| {
                let pool = Arc::clone(&pool);
                let start = Arc::clone(&start);
                let initialization_count = Arc::clone(&initialization_count);
                thread::spawn(move || {
                    start.wait();
                    let cell = init_cell_for_key(&pool, "shared").expect("pool lock should be available");
                    *cell.get_or_init(|| {
                        initialization_count.fetch_add(1, Ordering::SeqCst);
                        42
                    })
                })
            })
            .collect::<Vec<_>>();

        let results = workers
            .into_iter()
            .map(|worker| worker.join().expect("initializer worker should not panic"))
            .collect::<Vec<_>>();

        assert_eq!(results, vec![42; CONCURRENT_INITIALIZER_COUNT]);
        assert_eq!(initialization_count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn engine_init_cell_does_not_hold_pool_lock_during_initialization() {
        let pool = Mutex::new(AHashMap::new());
        let first = init_cell_for_key(&pool, "first").expect("pool lock should be available");

        let value = first.get_or_init(|| {
            let second = init_cell_for_key(&pool, "second").expect("another key should remain accessible");
            assert_eq!(second.set(2), Ok(()));
            1
        });

        assert_eq!(*value, 1);
        assert_eq!(pool.lock().expect("pool lock should be available").len(), 2);
    }

    #[test]
    fn engine_init_cell_retries_after_initialization_failure() {
        let pool = Mutex::new(AHashMap::new());
        let cell = init_cell_for_key(&pool, "retryable").expect("pool lock should be available");
        let initialization_count = AtomicUsize::new(0);

        let first: std::result::Result<&usize, &str> = cell.get_or_try_init(|| {
            initialization_count.fetch_add(1, Ordering::SeqCst);
            Err("initialization failed")
        });
        let second = cell.get_or_try_init(|| {
            initialization_count.fetch_add(1, Ordering::SeqCst);
            Ok::<usize, &str>(42)
        });

        assert_eq!(first, Err("initialization failed"));
        assert_eq!(second, Ok(&42));
        assert_eq!(initialization_count.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn engine_pool_key_distinguishes_gpu_devices() {
        use crate::core::config::acceleration::{AccelerationConfig, ExecutionProviderType};

        let defaults = crate::inference::options::OrtSessionOptions::default();
        let first_gpu = AccelerationConfig {
            provider: ExecutionProviderType::Cuda,
            device_id: 0,
        };
        let second_gpu = AccelerationConfig {
            provider: ExecutionProviderType::Cuda,
            device_id: 1,
        };

        assert_eq!(
            engine_pool_key("v6", "small", "latin", None, PaddleInferenceBackend::Ort, &defaults),
            "v6/small/latin/cpu/ort"
        );
        assert_ne!(
            engine_pool_key(
                "v6",
                "small",
                "latin",
                Some(&first_gpu),
                PaddleInferenceBackend::Ort,
                &defaults
            ),
            engine_pool_key(
                "v6",
                "small",
                "latin",
                Some(&second_gpu),
                PaddleInferenceBackend::Ort,
                &defaults
            )
        );
    }

    #[test]
    fn engine_pool_key_distinguishes_inference_backends() {
        let defaults = crate::inference::options::OrtSessionOptions::default();
        assert_ne!(
            engine_pool_key("v6", "small", "latin", None, PaddleInferenceBackend::Ort, &defaults),
            engine_pool_key("v6", "small", "latin", None, PaddleInferenceBackend::Tract, &defaults)
        );
    }

    #[cfg(feature = "paddle-ocr-ort")]
    #[test]
    fn builder_hook_is_absent_for_default_options_without_acceleration() {
        use crate::inference::options::OrtSessionOptions;

        let defaults = OrtSessionOptions::default();
        assert!(paddle_builder_hook(false, &defaults).is_none());
        assert!(paddle_builder_hook(true, &defaults).is_some());
        let no_arena = OrtSessionOptions {
            cpu_arena: false,
            ..defaults
        };
        assert!(paddle_builder_hook(false, &no_arena).is_some());
        let capped = OrtSessionOptions {
            max_threads: Some(2),
            ..defaults
        };
        assert!(
            paddle_builder_hook(false, &capped).is_none(),
            "the thread cap alone needs no hook"
        );
    }

    #[cfg(feature = "paddle-ocr-ort")]
    #[test]
    fn detector_memory_pattern_override_separates_only_the_explicit_cpu_detector() {
        use crate::core::config::acceleration::{AccelerationConfig, ExecutionProviderType};
        use crate::inference::options::OrtSessionOptions;
        use std::ffi::OsStr;

        let options = OrtSessionOptions::default();
        let cpu = AccelerationConfig {
            provider: ExecutionProviderType::Cpu,
            ..Default::default()
        };
        let request = Some(OsStr::new("off"));
        let enabled = DetectorMemoryPattern::resolve(request, Some(&cpu), &options).unwrap();
        let stock = DetectorMemoryPattern::resolve(None, Some(&cpu), &options).unwrap();
        let common_hook = paddle_builder_hook(true, &options).unwrap();
        let key = engine_pool_key(
            "v6",
            "small",
            "latin",
            Some(&cpu),
            PaddleInferenceBackend::Ort,
            &options,
        );
        assert_eq!(stock.pool_key(key.clone()), key);
        assert_ne!(enabled.pool_key(key.clone()), key);

        for hook in stock.builder_hooks(Some(common_hook)) {
            assert!(std::ptr::fn_addr_eq(hook.unwrap(), common_hook));
        }
        let [detector, classifier, recognizer] = enabled.builder_hooks(Some(common_hook));
        assert!(std::ptr::fn_addr_eq(
            detector.unwrap(),
            paddle_detector_without_memory_pattern as PaddleBuilderHook
        ));
        assert!(std::ptr::fn_addr_eq(classifier.unwrap(), common_hook));
        assert!(std::ptr::fn_addr_eq(recognizer.unwrap(), common_hook));

        for provider in [
            ExecutionProviderType::Auto,
            ExecutionProviderType::CoreMl,
            ExecutionProviderType::Cuda,
            ExecutionProviderType::TensorRt,
        ] {
            let other = AccelerationConfig {
                provider,
                ..cpu.clone()
            };
            assert_eq!(
                DetectorMemoryPattern::resolve(request, Some(&other), &options).unwrap(),
                stock
            );
        }
        assert_eq!(DetectorMemoryPattern::resolve(request, None, &options).unwrap(), stock);

        let global_off = OrtSessionOptions {
            memory_pattern: false,
            ..options.clone()
        };
        assert_eq!(
            DetectorMemoryPattern::resolve(request, Some(&cpu), &global_off).unwrap(),
            stock
        );
        assert_eq!(
            DetectorMemoryPattern::resolve(Some(OsStr::new("on")), Some(&cpu), &global_off).unwrap(),
            stock
        );
        assert!(
            DetectorMemoryPattern::resolve(Some(OsStr::new("typo")), Some(&cpu), &options)
                .unwrap_err()
                .to_string()
                .contains(PADDLE_DETECTOR_MEMORY_PATTERN_ENV)
        );
    }

    #[cfg(feature = "paddle-ocr-ort")]
    #[test]
    fn paddle_environment_provider_selects_the_hook_and_engine_pool() {
        use crate::core::config::acceleration::{AccelerationConfig, ExecutionProviderType};
        use crate::inference::options::OrtSessionOptions;

        const CHILD: &str = "XBERG_PADDLE_PROVIDER_POOL_CHILD";
        if let Ok(case) = std::env::var(CHILD) {
            let defaults = OrtSessionOptions::default();
            let key = |accel| engine_pool_key("v6", "small", "latin", accel, PaddleInferenceBackend::Ort, &defaults);
            if case == "invalid" {
                let error = paddle_ort_acceleration(None).expect_err("invalid override");
                assert!(error.to_string().contains("XBERG_ORT_EP"));
                return;
            }

            let provider = paddle_ort_acceleration(None).expect("valid override");
            if case == "cpu" {
                let configured = AccelerationConfig {
                    provider: ExecutionProviderType::CoreMl,
                    device_id: 0,
                };
                let selected = paddle_ort_acceleration(Some(&configured)).expect("valid CPU override");
                assert_eq!(
                    selected.as_ref().map(|accel| &accel.provider),
                    Some(&ExecutionProviderType::Cpu)
                );
                assert_eq!(
                    DetectorMemoryPattern::resolve(
                        std::env::var_os(PADDLE_DETECTOR_MEMORY_PATTERN_ENV).as_deref(),
                        selected.as_ref(),
                        &defaults,
                    )
                    .unwrap(),
                    DetectorMemoryPattern::Disabled,
                );
                return;
            }
            let expected = if case == "cuda" { "cuda:0" } else { "auto" };
            assert_eq!(acceleration_pool_key(provider.as_ref()), expected);
            assert_ne!(key(provider.as_ref()), key(None));
            assert!(paddle_builder_hook(provider.is_some(), &defaults).is_some());
            if case == "cuda" {
                let configured = AccelerationConfig {
                    provider: ExecutionProviderType::CoreMl,
                    device_id: 3,
                };
                let selected = paddle_ort_acceleration(Some(&configured)).expect("valid override");
                assert_eq!(acceleration_pool_key(selected.as_ref()), "cuda:3");
                assert_ne!(key(selected.as_ref()), key(provider.as_ref()));
            }
            return;
        }

        for (case, value) in [
            ("cuda", " CUDA "),
            ("auto", "auto"),
            ("cpu", "cpu"),
            ("invalid", "cudaa"),
        ] {
            let output = std::process::Command::new(std::env::current_exe().expect("locate the test executable"))
                .args([
                    "--exact",
                    "paddle_ocr::backend::tests::paddle_environment_provider_selects_the_hook_and_engine_pool",
                    "--nocapture",
                ])
                .env(CHILD, case)
                .env("XBERG_ORT_EP", value)
                .env(PADDLE_DETECTOR_MEMORY_PATTERN_ENV, "off")
                .output()
                .expect("run the isolated Paddle provider test");
            assert!(
                output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed; 0 failed"),
                "{case}: stdout={} stderr={}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr),
            );
        }
    }

    #[cfg(feature = "paddle-ocr-ort")]
    #[test]
    fn options_guard_restores_previous_snapshot() {
        use crate::inference::options::OrtSessionOptions;

        let off = OrtSessionOptions {
            memory_pattern: false,
            cpu_arena: false,
            max_threads: None,
        };
        {
            let _guard = PaddleOptionsGuard::set(off.clone());
            assert_eq!(PADDLE_TL_OPTIONS.with(|cell| cell.borrow().clone()), off);
        }
        assert_eq!(
            PADDLE_TL_OPTIONS.with(|cell| cell.borrow().clone()),
            OrtSessionOptions::default()
        );
    }

    #[cfg(feature = "paddle-ocr-ort")]
    #[test]
    fn session_options_apply_to_a_builder_for_every_combo() {
        use crate::inference::options::OrtSessionOptions;

        let Some(environment) =
            crate::inference::discovery::test_ort_environment("session_options_apply_to_a_builder_for_every_combo")
        else {
            return;
        };
        for (memory_pattern, cpu_arena) in [(true, true), (false, true), (true, false), (false, false)] {
            let options = OrtSessionOptions {
                memory_pattern,
                cpu_arena,
                max_threads: None,
            };
            let builder = ort::session::Session::builder(environment).expect("session builder");
            apply_paddle_session_options(builder, &options).unwrap_or_else(|e| panic!("{options:?}: {e}"));
        }
    }

    struct CountingDetectorSession {
        drops: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }

    impl crate::inference::InferenceSession for CountingDetectorSession {
        fn run(
            &self,
            _inputs: Vec<(String, crate::inference::InferenceTensor)>,
        ) -> std::result::Result<Vec<(String, crate::inference::InferenceTensor)>, crate::inference::InferenceError>
        {
            Err(crate::inference::InferenceError::Run("counting stub".to_string()))
        }

        fn input_names(&self) -> &[String] {
            &[]
        }
    }

    impl Drop for CountingDetectorSession {
        fn drop(&mut self) {
            self.drops.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    #[test]
    fn paddle_model_context_leaks_inherited_detector_sessions_but_drops_own() {
        let drops = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let foreign = crate::fork_safety::current_pid().wrapping_add(1);
        let before = crate::fork_safety::leaked_drop_count();
        let inherited = PaddleModelContext::new_for_pid(foreign, PathBuf::from("/inherited-paddle-test"));
        let detector = crate::doc_orientation::DocOrientationDetector::with_session_for_test(
            foreign,
            Box::new(CountingDetectorSession { drops: drops.clone() }),
        );
        assert!(
            inherited
                .doc_ori_detectors
                .cell("cpu")
                .expect("detector cell")
                .expect("cell slot")
                .set(detector)
                .is_ok()
        );
        drop(inherited);
        assert_eq!(drops.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(crate::fork_safety::leaked_drop_count(), before + 1);

        let own =
            PaddleModelContext::new_for_pid(crate::fork_safety::current_pid(), PathBuf::from("/owned-paddle-test"));
        let detector = crate::doc_orientation::DocOrientationDetector::with_session_for_test(
            crate::fork_safety::current_pid(),
            Box::new(CountingDetectorSession { drops: drops.clone() }),
        );
        assert!(
            own.doc_ori_detectors
                .cell("cpu")
                .expect("detector cell")
                .expect("cell slot")
                .set(detector)
                .is_ok()
        );
        drop(own);
        assert_eq!(drops.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[cfg(all(unix, not(target_arch = "wasm32")))]
    #[test]
    fn a_real_fork_child_drops_an_inherited_paddle_context_without_destroying_its_session() {
        let drops = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut context = Some(PaddleModelContext::new_for_pid(
            crate::fork_safety::current_pid(),
            PathBuf::from("/fork-paddle-test"),
        ));
        let detector = crate::doc_orientation::DocOrientationDetector::with_session_for_test(
            crate::fork_safety::current_pid(),
            Box::new(CountingDetectorSession { drops: drops.clone() }),
        );
        assert!(
            context
                .as_ref()
                .expect("context")
                .doc_ori_detectors
                .cell("cpu")
                .expect("detector cell")
                .expect("cell slot")
                .set(detector)
                .is_ok()
        );
        let code = crate::fork_safety::run_forked(|| {
            drop(context.take());
            if drops.load(std::sync::atomic::Ordering::SeqCst) == 0 {
                0
            } else {
                1
            }
        });
        assert_eq!(code, 0, "child must leak the inherited detector session");
        assert_eq!(drops.load(std::sync::atomic::Ordering::SeqCst), 0);
        drop(context);
        assert_eq!(
            drops.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "parent-owned context still drops its session"
        );
    }

    #[test]
    #[serial_test::serial]
    fn clearing_engine_caches_reaches_a_context_the_cache_admitted() {
        let mut cache = PaddleModelContextCache::new();
        let context = cache
            .context(std::path::Path::new("/nonexistent-paddle-admitted-clear-test"))
            .expect("context");
        init_cell_for_key(&context.engine_pool, "v6/small/latin/cpu/tract").unwrap();

        assert!(crate::clear_engine_caches() >= 1);
        assert!(context.engine_pool.lock().unwrap().is_empty());
    }

    #[test]
    #[serial_test::serial]
    fn clearing_paddle_engine_caches_empties_every_live_pool() {
        let context = Arc::new(PaddleModelContext::new(PathBuf::from("/nonexistent-paddle-clear-test")));
        LIVE_MODEL_CONTEXTS.lock().unwrap().push(Arc::downgrade(&context));
        init_cell_for_key(&context.engine_pool, "v6/small/latin/cpu/ort").unwrap();
        init_cell_for_key(&context.engine_pool, "v6/small/latin/cpu/ort/mp1-arena0").unwrap();
        assert_eq!(context.engine_pool.lock().unwrap().len(), 2);

        assert!(clear_paddle_engine_caches() >= 2);
        assert!(context.engine_pool.lock().unwrap().is_empty());
    }

    #[test]
    fn engine_pool_key_separates_ort_session_options() {
        use crate::inference::options::OrtSessionOptions;

        let defaults = OrtSessionOptions::default();
        let no_arena = OrtSessionOptions {
            cpu_arena: false,
            ..defaults
        };
        let no_pattern = OrtSessionOptions {
            memory_pattern: false,
            ..defaults
        };
        let key = |options| engine_pool_key("v6", "small", "latin", None, PaddleInferenceBackend::Ort, options);
        assert_eq!(key(&defaults), "v6/small/latin/cpu/ort");
        assert_eq!(key(&no_arena), "v6/small/latin/cpu/ort/mp1-arena0");
        assert_eq!(key(&no_pattern), "v6/small/latin/cpu/ort/mp0-arena1");
        assert_ne!(key(&no_arena), key(&no_pattern));

        let capped = OrtSessionOptions {
            max_threads: Some(2),
            ..defaults
        };
        assert_eq!(
            key(&capped),
            key(&defaults),
            "thread cap does not affect PaddleOCR sessions"
        );
        assert_eq!(
            engine_pool_key("v6", "small", "latin", None, PaddleInferenceBackend::Tract, &no_arena),
            "v6/small/latin/cpu/tract"
        );
    }

    #[test]
    fn engine_pool_key_separates_angle_classifier_engines() {
        use crate::inference::options::OrtSessionOptions;

        let defaults = OrtSessionOptions::default();
        let no_arena = OrtSessionOptions {
            cpu_arena: false,
            ..defaults
        };
        let key = |backend, options, angle_classifier| {
            classifier_pool_key(
                engine_pool_key("v6", "small", "latin", None, backend, options),
                angle_classifier,
            )
        };
        assert_eq!(
            key(PaddleInferenceBackend::Ort, &defaults, false),
            "v6/small/latin/cpu/ort"
        );
        assert_eq!(
            key(PaddleInferenceBackend::Ort, &defaults, true),
            "v6/small/latin/cpu/ort/cls"
        );
        assert_eq!(
            key(PaddleInferenceBackend::Ort, &no_arena, true),
            "v6/small/latin/cpu/ort/mp1-arena0/cls"
        );
        assert_eq!(
            key(PaddleInferenceBackend::Tract, &defaults, true),
            "v6/small/latin/cpu/tract/cls"
        );
    }

    #[test]
    fn reads_with_and_without_angle_classification_never_share_a_pooled_engine() {
        let defaults = crate::inference::options::OrtSessionOptions::default();
        let key = |angle_classifier| {
            classifier_pool_key(
                engine_pool_key("v6", "small", "latin", None, PaddleInferenceBackend::Ort, &defaults),
                angle_classifier,
            )
        };
        let pool: InitPool<Arc<PaddleOcrEngine>> = Mutex::new(AHashMap::new());

        let plain = init_cell_for_key(&pool, &key(false)).unwrap();
        let classified = init_cell_for_key(&pool, &key(true)).unwrap();

        assert!(!Arc::ptr_eq(&plain, &classified));
        assert!(Arc::ptr_eq(&plain, &init_cell_for_key(&pool, &key(false)).unwrap()));
        assert!(Arc::ptr_eq(&classified, &init_cell_for_key(&pool, &key(true)).unwrap()));
        assert_eq!(pool.lock().unwrap().len(), 2);
    }

    #[test]
    fn an_engine_loads_the_angle_classifier_exactly_when_its_pool_key_says_so() {
        let shared = SharedEngineModels {
            det_model: PathBuf::from("det/model.onnx"),
            cls_model: Some(PathBuf::from("cls/model.onnx")),
        };
        let rec = ResolvedRecModel {
            model_dir: PathBuf::from("rec/model.onnx"),
            dict_file: PathBuf::from("rec/dict.txt"),
            model_key: "v6:small".to_string(),
        };
        let plan = |use_angle_cls| {
            let config = PaddleOcrConfig {
                use_angle_cls,
                ..PaddleOcrConfig::default()
            };
            EnginePlan::new(&config, "v6/small/latin/cpu/ort".to_string())
        };

        let plain = plan(false);
        let plain_models = plain.models(&shared, &rec);
        assert_eq!(plain.pool_key, "v6/small/latin/cpu/ort");
        assert_eq!(plain_models.cls_model, None);
        assert_eq!(plain_models.det_model, Path::new("det/model.onnx"));
        assert!(std::ptr::eq(plain_models.rec, &rec));

        let classified = plan(true);
        let classified_models = classified.models(&shared, &rec);
        assert_eq!(classified.pool_key, "v6/small/latin/cpu/ort/cls");
        assert_eq!(classified_models.cls_model, Some(Path::new("cls/model.onnx")));
        assert_eq!(classified_models.det_model, Path::new("det/model.onnx"));
    }

    fn sha256_hex(payload: &[u8]) -> String {
        hex::encode(<sha2::Sha256 as sha2::Digest>::digest(payload))
    }

    /// Writes and verifies a det and a rec model, returning their paths and a loader that
    /// snapshots both.
    fn verified_models(dir: &Path) -> (PathBuf, PathBuf) {
        let det = dir.join("det.onnx");
        let rec = dir.join("rec.onnx");
        for (path, payload) in [(&det, b"det weights".as_slice()), (&rec, b"rec weights".as_slice())] {
            std::fs::write(path, payload).unwrap();
            crate::models::download::verify_sha256(path, &sha256_hex(payload), "model").unwrap();
        }
        (det, rec)
    }

    fn loading(det: &Path, rec: &Path) -> [VerifiedSnapshot; 2] {
        [
            VerifiedSnapshot::take_verified(det, &sha256_hex(b"det weights"), "det").unwrap(),
            VerifiedSnapshot::take_verified(rec, &sha256_hex(b"rec weights"), "rec").unwrap(),
        ]
    }

    #[test]
    fn a_model_changed_after_verification_fails_engine_initialization() {
        let dir = tempfile::tempdir().unwrap();
        let (det, rec) = verified_models(dir.path());
        let snapshots = loading(&det, &rec);
        confirm_models_unchanged(&snapshots).expect("unchanged models pass");

        std::fs::write(&rec, b"tampered rec weights").unwrap();

        let error = confirm_models_unchanged(&snapshots).unwrap_err().to_string();
        assert!(error.contains("changed while it was loaded"), "{error}");
        assert!(error.contains("rec.onnx"), "{error}");
    }

    #[test]
    fn a_model_replaced_before_the_engine_loads_it_is_refused_before_the_load() {
        let dir = tempfile::tempdir().unwrap();
        let (_, rec) = verified_models(dir.path());

        std::fs::write(&rec, b"tampered rec weights").unwrap();

        let error = VerifiedSnapshot::take_verified(&rec, &sha256_hex(b"rec weights"), "rec")
            .err()
            .expect("a replaced file is not trusted from its earlier record")
            .to_string();
        assert!(error.contains("Checksum mismatch"), "{error}");
    }

    fn pool_holding(key: &str) -> InitPool<SharedEngineModels> {
        let pool: InitPool<SharedEngineModels> = Mutex::new(AHashMap::new());
        let cell = init_cell_for_key(&pool, key).unwrap();
        cell.set(SharedEngineModels {
            det_model: PathBuf::from("det/model.onnx"),
            cls_model: None,
        })
        .ok()
        .expect("fresh cell");
        pool
    }

    #[test]
    fn a_changed_shared_model_is_forgotten_so_the_next_start_resolves_it_again() {
        let dir = tempfile::tempdir().unwrap();
        let (det, rec) = verified_models(dir.path());
        let key = shared_models_key(&PaddleOcrConfig::default(), false);
        let pool = pool_holding(&key);
        let other = init_cell_for_key(&pool, "another key").unwrap();
        let snapshots = loading(&det, &rec);

        forget_shared_on_failure(confirm_models_unchanged(&snapshots), &pool, &key).expect("unchanged models pass");
        assert_eq!(
            pool.lock().unwrap().len(),
            2,
            "an unchanged load keeps the cached paths"
        );

        std::fs::write(&det, b"tampered det weights").unwrap();
        let error = forget_shared_on_failure(confirm_models_unchanged(&snapshots), &pool, &key).unwrap_err();

        assert!(error.to_string().contains("changed while it was loaded"), "{error}");
        let pool = pool.lock().unwrap();
        assert!(!pool.contains_key(&key), "the cached paths are evicted");
        assert!(pool.get("another key").is_some_and(|cell| Arc::ptr_eq(cell, &other)));
    }

    #[test]
    fn an_engine_start_that_fails_before_the_load_check_forgets_the_shared_paths_too() {
        let pool = pool_holding("cls:v6/small");
        let rec = ResolvedRecModel {
            model_dir: PathBuf::from("/nonexistent/rec"),
            dict_file: PathBuf::from("/nonexistent/dict.txt"),
            model_key: "v6:small".to_string(),
        };
        let models = EngineModels {
            det_model: Path::new("/nonexistent/det"),
            cls_model: None,
            rec: &rec,
        };

        let outcome = PaddleOcrBackend::initialize_engine(
            "latin",
            "small",
            models,
            None,
            PaddleInferenceBackend::Ort,
            #[cfg(feature = "paddle-ocr-ort")]
            DetectorMemoryPattern::Inherit,
        );
        assert!(outcome.is_err(), "a model missing from the cache fails the start");

        assert!(forget_shared_on_failure(outcome, &pool, "cls:v6/small").is_err());
        assert!(pool.lock().unwrap().is_empty());
    }

    #[test]
    fn a_read_without_angle_classification_reuses_the_built_classified_engine() {
        let defaults = crate::inference::options::OrtSessionOptions::default();
        let plan = |use_angle_cls| {
            let config = PaddleOcrConfig {
                use_angle_cls,
                ..PaddleOcrConfig::default()
            };
            EnginePlan::new(
                &config,
                engine_pool_key("v6", "small", "latin", None, PaddleInferenceBackend::Ort, &defaults),
            )
        };
        let (plain, classified) = (plan(false), plan(true));
        let pool: InitPool<Arc<PaddleOcrEngine>> = Mutex::new(AHashMap::new());
        assert!(
            built_engine(&pool, &plain.classified_key).is_none(),
            "nothing built yet"
        );

        let engine = Arc::new(PaddleOcrEngine::new());
        let cell = init_cell_for_key(&pool, &classified.pool_key).unwrap();
        assert!(cell.set(Arc::clone(&engine)).is_ok(), "fresh cell");

        assert_eq!(plain.classified_key, classified.pool_key);
        let Ok(EngineAdmission::Reuse(reused)) = admit_engine(&pool, &plain) else {
            panic!("the classified engine is reused");
        };
        assert!(Arc::ptr_eq(&reused, &engine));
        assert!(
            !pool.lock().unwrap().contains_key(&plain.pool_key),
            "a reused read inserts no plain cell"
        );
        assert!(
            matches!(admit_engine(&pool, &classified), Ok(EngineAdmission::Build(_))),
            "a classified read is never served by reuse"
        );
        let other_accelerator = {
            let config = PaddleOcrConfig::default();
            EnginePlan::new(&config, "another/engine/key".to_string())
        };
        assert!(matches!(
            admit_engine(&pool, &other_accelerator),
            Ok(EngineAdmission::Build(_))
        ));
        // A cell still being built is not an engine to reuse.
        init_cell_for_key(&pool, "unbuilt/cls").unwrap();
        assert!(built_engine(&pool, "unbuilt/cls").is_none());
    }

    #[test]
    fn a_built_classified_engine_leaves_no_plain_sibling_in_the_pool() {
        let plan = |use_angle_cls| {
            let config = PaddleOcrConfig {
                use_angle_cls,
                ..PaddleOcrConfig::default()
            };
            EnginePlan::new(&config, "v6/small/latin/cpu/ort".to_string())
        };
        let (plain, classified) = (plan(false), plan(true));
        let pool: InitPool<Arc<PaddleOcrEngine>> = Mutex::new(AHashMap::new());
        let held = Arc::new(PaddleOcrEngine::new());
        let build = |key: &str, engine: &Arc<PaddleOcrEngine>| {
            assert!(init_cell_for_key(&pool, key).unwrap().set(Arc::clone(engine)).is_ok());
        };
        build(&plain.pool_key, &held);
        init_cell_for_key(&pool, "another/engine/key").unwrap();

        drop_plain_sibling(&pool, &plain);
        assert_eq!(
            pool.lock().unwrap().len(),
            2,
            "no classified engine yet, so nothing is dropped"
        );

        // Plain first, then classified: the classified build removes the plain engine.
        build(&classified.pool_key, &Arc::new(PaddleOcrEngine::new()));
        drop_plain_sibling(&pool, &classified);
        {
            let pool = pool.lock().unwrap();
            assert!(!pool.contains_key(&plain.pool_key));
            assert!(pool.contains_key(&classified.pool_key));
            assert!(pool.contains_key("another/engine/key"));
        }
        assert_eq!(Arc::strong_count(&held), 1, "the pool no longer holds the plain engine");

        // Classified finished while a plain build was in flight: the plain build removes itself.
        build(&plain.pool_key, &held);
        drop_plain_sibling(&pool, &plain);
        assert!(!pool.lock().unwrap().contains_key(&plain.pool_key));
    }

    #[test]
    fn an_engine_start_resolves_the_classifier_only_for_reads_that_run_it() {
        let det = || Ok(PathBuf::from("det/model.onnx"));
        let unexpected_cls =
            || -> Result<PathBuf> { panic!("a read without angle classification resolved the classifier") };

        let plain = resolve_shared_models(false, det, unexpected_cls).unwrap();
        assert_eq!(plain.det_model, Path::new("det/model.onnx"));
        assert_eq!(plain.cls_model, None);

        let classified = resolve_shared_models(true, det, || Ok(PathBuf::from("cls/model.onnx"))).unwrap();
        assert_eq!(classified.cls_model.as_deref(), Some(Path::new("cls/model.onnx")));

        let config = PaddleOcrConfig {
            model_version: "pp-ocrv6".to_string(),
            model_tier: "small".to_string(),
            ..PaddleOcrConfig::default()
        };
        assert_eq!(shared_models_key(&config, false), "plain:8:pp-ocrv6:5:small");
        assert_eq!(shared_models_key(&config, true), "cls:8:pp-ocrv6:5:small");

        let fallback_tier = PaddleOcrConfig {
            model_tier: "small/cls".to_string(),
            ..config.clone()
        };
        assert_ne!(
            shared_models_key(&fallback_tier, false),
            shared_models_key(&config, true),
            "an unclassified read of tier `small/cls` is not a classified read of `small`"
        );
    }

    #[test]
    fn a_model_without_a_verification_record_is_hashed_before_the_engine_loads_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v6/rec/small/dict.txt");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"not the pinned dictionary").unwrap();

        let error = snapshot_verified_model(&path)
            .err()
            .expect("a mismatching file is refused")
            .to_string();
        assert!(error.contains("Checksum mismatch"), "{error}");

        let unpinned = dir.path().join("unpinned.onnx");
        std::fs::write(&unpinned, b"weights").unwrap();
        let error = snapshot_verified_model(&unpinned)
            .err()
            .expect("an unpinned file is refused")
            .to_string();
        assert!(error.contains("no pinned checksum"), "{error}");
    }

    #[cfg(feature = "paddle-ocr-ort")]
    #[test]
    #[ignore = "requires ONNX Runtime and XBERG_2503_PADDLE_CACHE; fetches an uncached textline classifier"]
    fn the_angle_classifier_is_loaded_only_for_reads_that_run_it() {
        let cache = PathBuf::from(std::env::var_os("XBERG_2503_PADDLE_CACHE").expect("pinned Paddle model cache"));
        let context = PaddleModelContext::new(cache.clone());
        let engine = |use_angle_cls| {
            let config = PaddleOcrConfig {
                cache_dir: Some(cache.clone()),
                use_angle_cls,
                model_version: "pp-ocrv6".to_string(),
                model_tier: "small".to_string(),
                ..PaddleOcrConfig::default()
            };
            PaddleOcrBackend::get_or_init_engine_for_family_blocking(
                &context.model_manager,
                &context.shared_paths,
                &context.engine_pool,
                "english",
                &config,
                None,
            )
            .expect("PaddleOCR engine initializes")
        };

        let plain = engine(false);
        let classified = engine(true);

        assert!(!plain.has_angle_classifier());
        assert!(classified.has_angle_classifier());
        assert!(!Arc::ptr_eq(&plain, &classified));
        assert!(Arc::ptr_eq(&classified, &engine(true)));
        assert!(
            Arc::ptr_eq(&classified, &engine(false)),
            "a read without angle classification reuses the built classified engine"
        );
        assert_eq!(
            context.engine_pool.lock().unwrap().len(),
            1,
            "building the classified engine drops the plain one"
        );
    }

    #[test]
    fn request_cache_roots_use_isolated_model_contexts() {
        let backend = PaddleOcrBackend::new().expect("backend should construct");
        let first = backend
            .model_context(std::path::Path::new("/first/cache"))
            .expect("first model context should resolve");
        let second = backend
            .model_context(std::path::Path::new("/second/cache"))
            .expect("second model context should resolve");
        let first_again = backend
            .model_context(std::path::Path::new("/first/cache"))
            .expect("first model context should be reusable");

        assert_eq!(
            first.model_manager.cache_dir(),
            &std::path::PathBuf::from("/first/cache")
        );
        assert_eq!(
            second.model_manager.cache_dir(),
            &std::path::PathBuf::from("/second/cache")
        );
        assert!(Arc::ptr_eq(&first, &first_again));
        assert!(!Arc::ptr_eq(&first, &second));
    }

    #[test]
    fn model_context_cache_abandons_and_leaks_inherited_contexts_in_a_forked_child() {
        let mut cache = PaddleModelContextCache::new_for_pid(100);
        let parent = cache
            .context_for_pid(100, std::path::Path::new("/parent/cache"))
            .expect("parent context");
        assert_eq!(parent.owner_pid, 100);
        let parent_weak = Arc::downgrade(&parent);
        drop(parent);

        let child = cache
            .context_for_pid(200, std::path::Path::new("/parent/cache"))
            .expect("child context");
        assert_eq!(child.owner_pid, 200);
        assert_eq!(cache.owner_pid, 200);
        assert_eq!(cache.entries.len(), 1);
        assert_eq!(
            parent_weak.upgrade().map(|context| context.owner_pid),
            Some(100),
            "the inherited context's Arc is leaked, not dropped"
        );
    }

    #[test]
    fn backend_rejects_an_empty_explicit_model_cache_root() {
        let error = match PaddleOcrBackend::with_config(PaddleOcrConfig::new("en").with_cache_dir(PathBuf::new())) {
            Ok(_) => panic!("an empty explicit model cache root must be rejected"),
            Err(error) => error,
        };

        assert_eq!(
            error.to_string(),
            "Validation error: OCR model cache_dir must not be empty"
        );
    }

    #[test]
    fn model_context_cache_evicts_the_least_recently_used_root() {
        let backend = PaddleOcrBackend::new().expect("backend should construct");
        let first = backend
            .model_context(std::path::Path::new("/cache/0"))
            .expect("first context should resolve");
        let first_weak = Arc::downgrade(&first);
        drop(first);
        for index in 1..MODEL_CONTEXT_CAPACITY {
            backend
                .model_context(std::path::Path::new(&format!("/cache/{index}")))
                .expect("context should resolve");
        }
        backend
            .model_context(std::path::Path::new(&format!("/cache/{MODEL_CONTEXT_CAPACITY}")))
            .expect("new context should evict the inactive least-recently-used context");
        assert!(first_weak.upgrade().is_none());
        let first_again = backend
            .model_context(std::path::Path::new("/cache/0"))
            .expect("evicted context should be recreated");

        assert_eq!(first_again.cache_dir, std::path::PathBuf::from("/cache/0"));
        assert_eq!(
            backend
                .model_contexts
                .lock()
                .expect("model context cache should be available")
                .entries
                .len(),
            MODEL_CONTEXT_CAPACITY
        );
    }

    #[test]
    fn model_context_cache_does_not_rebuild_an_active_root() {
        let backend = PaddleOcrBackend::new().expect("backend should construct");
        let active = (0..MODEL_CONTEXT_CAPACITY)
            .map(|index| {
                backend
                    .model_context(std::path::Path::new(&format!("/active/cache/{index}")))
                    .expect("active context should resolve")
            })
            .collect::<Vec<_>>();

        let overflow = match backend.model_context(std::path::Path::new("/active/cache/overflow")) {
            Ok(_) => panic!("a fifth active cache root must be rejected"),
            Err(error) => error,
        };
        assert_eq!(
            overflow.to_string(),
            concat!(
                "OCR error: PaddleOCR model context capacity (4 active cache roots) is exhausted; ",
                "retry after an active OCR request completes"
            )
        );
        let first_again = backend
            .model_context(std::path::Path::new("/active/cache/0"))
            .expect("active context should remain addressable");

        assert!(Arc::ptr_eq(&active[0], &first_again));
    }

    #[test]
    fn model_context_cache_never_exceeds_the_live_context_limit() {
        let backend = PaddleOcrBackend::new().expect("backend should construct");
        let active = (0..MODEL_CONTEXT_CAPACITY)
            .map(|index| {
                backend
                    .model_context(std::path::Path::new(&format!("/bounded/cache/{index}")))
                    .expect("active context should resolve")
            })
            .collect::<Vec<_>>();
        let contexts = active.iter().map(Arc::downgrade).collect::<Vec<_>>();

        assert!(
            backend
                .model_context(std::path::Path::new("/bounded/cache/overflow"))
                .is_err(),
            "a fifth live context must be rejected"
        );

        assert_eq!(
            contexts.iter().filter(|context| context.upgrade().is_some()).count(),
            MODEL_CONTEXT_CAPACITY
        );
    }

    #[test]
    fn concurrent_context_admission_recovers_after_an_active_root_is_released() {
        use std::sync::Barrier;

        let backend = Arc::new(PaddleOcrBackend::new().expect("backend should construct"));
        let start = Arc::new(Barrier::new(MODEL_CONTEXT_CAPACITY + 2));
        let handles = (0..=MODEL_CONTEXT_CAPACITY)
            .map(|index| {
                let backend = Arc::clone(&backend);
                let start = Arc::clone(&start);
                std::thread::spawn(move || {
                    let cache_dir = std::path::PathBuf::from(format!("/concurrent/cache/{index}"));
                    start.wait();
                    let context = backend.model_context(&cache_dir);
                    (cache_dir, context)
                })
            })
            .collect::<Vec<_>>();
        start.wait();

        let mut admitted = Vec::new();
        let mut rejected = None;
        for handle in handles {
            let (cache_dir, context) = handle.join().expect("context request thread should complete");
            match context {
                Ok(context) => admitted.push(context),
                Err(error) => {
                    assert!(rejected.replace((cache_dir, error)).is_none());
                }
            }
        }

        assert_eq!(admitted.len(), MODEL_CONTEXT_CAPACITY);
        let (rejected_root, _) = rejected.expect("exactly one root should be rejected at capacity");
        for context in &admitted {
            let same = backend
                .model_context(&context.cache_dir)
                .expect("an active root must remain addressable");
            assert!(Arc::ptr_eq(context, &same));
        }

        drop(admitted.pop());
        let newly_admitted = backend
            .model_context(&rejected_root)
            .expect("a rejected root should be admitted once one active root is released");
        assert_eq!(newly_admitted.cache_dir, rejected_root);
        assert_eq!(
            backend
                .model_contexts
                .lock()
                .expect("model context cache should be available")
                .entries
                .len(),
            MODEL_CONTEXT_CAPACITY
        );
    }

    #[test]
    fn orientation_pool_key_distinguishes_acceleration_devices() {
        use crate::core::config::acceleration::{AccelerationConfig, ExecutionProviderType};

        let first_gpu = AccelerationConfig {
            provider: ExecutionProviderType::Cuda,
            device_id: 0,
        };
        let second_gpu = AccelerationConfig {
            provider: ExecutionProviderType::Cuda,
            device_id: 1,
        };

        assert_ne!(
            acceleration_pool_key(Some(&first_gpu)),
            acceleration_pool_key(Some(&second_gpu))
        );
        assert_eq!(acceleration_pool_key(None), "cpu");
    }

    #[test]
    fn orientation_detector_cache_reuses_the_same_live_cell_for_a_key() {
        let pool = BoundedInitPool::<usize>::new(2);
        let first = pool
            .cell("cpu")
            .expect("orientation cache lock should be available")
            .expect("first acceleration key should be admitted");
        let same = pool
            .cell("cpu")
            .expect("orientation cache lock should be available")
            .expect("existing acceleration key should remain addressable");

        assert!(Arc::ptr_eq(&first, &same));
        assert_eq!(pool.len().expect("orientation cache lock should be available"), 1);
    }

    #[test]
    fn orientation_detector_cache_recovers_after_an_active_entry_is_released() {
        let pool = BoundedInitPool::<usize>::new(2);
        let first = pool
            .cell("cpu")
            .expect("orientation cache lock should be available")
            .expect("first acceleration key should be admitted");
        let first_weak = Arc::downgrade(&first);
        let second = pool
            .cell("cuda:0")
            .expect("orientation cache lock should be available")
            .expect("second acceleration key should be admitted");

        assert!(
            pool.cell("cuda:1")
                .expect("orientation cache lock should be available")
                .is_none(),
            "a new acceleration key must be rejected while every cached detector is active"
        );
        let second_again = pool
            .cell("cuda:0")
            .expect("orientation cache lock should be available")
            .expect("an active acceleration key should remain addressable");
        assert!(Arc::ptr_eq(&second, &second_again));

        drop(first);
        let third = pool
            .cell("cuda:1")
            .expect("orientation cache lock should be available")
            .expect("a new key should be admitted after an inactive entry can be evicted");

        assert!(first_weak.upgrade().is_none());
        assert_eq!(pool.len().expect("orientation cache lock should be available"), 2);
        assert!(
            Arc::ptr_eq(
                &third,
                &pool
                    .cell("cuda:1")
                    .expect("orientation cache lock should be available")
                    .expect("new key should preserve identity")
            ),
            "an admitted detector cell must not be rebuilt while live"
        );
    }

    fn gradient_rgb(width: u32, height: u32) -> image::RgbImage {
        image::RgbImage::from_fn(width, height, |x, y| image::Rgb([x as u8, y as u8, (x + y) as u8]))
    }

    #[test]
    fn a_raster_page_reads_the_pixels_its_png_would_and_is_never_encoded() {
        let pixels = gradient_rgb(64, 48);
        let mut png = Vec::new();
        pixels
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let raster = Arc::new(crate::plugins::OcrRaster::from_rgb8(pixels.clone().into_raw(), 64, 48).unwrap());
        let limits = crate::security::SecurityLimits::default();

        let from_raster = PageInput::Raster(Arc::clone(&raster)).decode(&limits).unwrap();
        let from_png = PageInput::Encoded(bytes::Bytes::from(png)).decode(&limits).unwrap();

        assert_eq!(*from_raster, pixels);
        assert_eq!(*from_png, pixels);
        assert_eq!(from_raster.as_raw().as_ptr(), raster.rgb().as_ptr());
        let undeskewed = crate::image::deskew::deskew_if(false, from_raster);
        assert_eq!(undeskewed.as_raw().as_ptr(), raster.rgb().as_ptr());
        assert!(!raster.is_encoded());
    }

    #[cfg(feature = "pdf")]
    #[tokio::test]
    async fn paddle_raster_dispatch_reaches_decode_without_encoding_png() {
        use crate::extractors::image::OcrPage;
        use crate::plugins::OcrRaster;
        use crate::security::SecurityLimits;

        let cache_dir = tempfile::tempdir().unwrap();
        let backend = PaddleOcrBackend::with_config(PaddleOcrConfig {
            cache_dir: Some(cache_dir.path().to_path_buf()),
            ..Default::default()
        })
        .unwrap();
        let pixels = gradient_rgb(64, 48);
        let max_content_size = (64 * 48 * 3) - 1;
        let raster = Arc::new(OcrRaster::from_rgb8(pixels.into_raw(), 64, 48).unwrap());
        let config = OcrConfig {
            language: vec!["eng".into()],
            auto_rotate: Some(true),
            security_limits: Some(SecurityLimits {
                max_content_size,
                ..Default::default()
            }),
            ..Default::default()
        };

        // Orientation decodes the page before initializing either model.
        let error = OcrPage::Raster(Arc::clone(&raster))
            .read(&backend, &config)
            .await
            .expect_err("the RGB raster exceeds the image-processing budget");
        let crate::XbergError::Ocr { message, source } = error else {
            panic!("expected an orientation decode error, got {error}");
        };
        let source = source.expect("the decode error must include the security limit failure");
        assert_eq!(
            message,
            format!("Failed to decode PaddleOCR image for orientation detection: {source}")
        );
        assert!(
            source.to_string().contains("security_limits.max_content_size"),
            "{source}"
        );
        assert!(
            !raster.is_encoded(),
            "the Paddle raster read must leave the PNG cache empty"
        );
        assert!(cache_dir.path().read_dir().unwrap().next().is_none());
    }

    #[test]
    fn a_raster_page_over_the_configured_limit_is_refused_like_its_png() {
        let pixels = gradient_rgb(64, 48);
        let mut png = Vec::new();
        pixels
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let raster = Arc::new(crate::plugins::OcrRaster::from_rgb8(pixels.into_raw(), 64, 48).unwrap());
        let limits = crate::security::SecurityLimits {
            max_content_size: 64 * 48 * 3 - 1,
            ..Default::default()
        };

        for page in [PageInput::Raster(raster), PageInput::Encoded(bytes::Bytes::from(png))] {
            let error = page.decode(&limits).expect_err("the page is over the limit");
            assert!(matches!(error, crate::XbergError::Validation { .. }), "{error}");
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn document_orientation_work_runs_off_the_tokio_worker() {
        let tokio_worker = std::thread::current().id();

        let orientation_worker = run_orientation_blocking(move || Ok(std::thread::current().id()))
            .await
            .expect("blocking orientation work should complete");

        assert_ne!(tokio_worker, orientation_worker);
    }

    #[test]
    fn a_page_is_decoded_for_orientation_off_the_tokio_worker() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .build()
            .expect("runtime should build");

        runtime.block_on(async {
            // With the only blocking thread held, a decode on the blocking pool cannot finish,
            // while a decode on the async worker would fail this unreadable page on the first poll.
            let (release, held) = std::sync::mpsc::channel::<()>();
            let blocker = tokio::task::spawn_blocking(move || held.recv());
            let backend = PaddleOcrBackend::new().expect("backend should construct");
            let config = OcrConfig {
                backend: "paddle-ocr".to_string(),
                auto_rotate: Some(true),
                ..OcrConfig::default()
            };
            let page = PageInput::Encoded(bytes::Bytes::from_static(b"not an image"));
            let mut read = std::pin::pin!(backend.process_page_input(page, &config));

            let first_poll = std::future::poll_fn(|context| {
                std::task::Poll::Ready(std::future::Future::poll(read.as_mut(), context))
            })
            .await;
            assert!(first_poll.is_pending(), "the page was decoded on the async worker");

            release.send(()).expect("the blocking task is waiting");
            blocker
                .await
                .expect("the blocking task finishes")
                .expect("it was released");
            let error = read.await.expect_err("an unreadable page fails");
            assert!(error.to_string().contains("for orientation detection"), "{error}");
        });
    }

    fn detailed_block(text: &str, left: u32, top: u32, width: u32, height: u32) -> xberg_paddle_ocr::DetailedTextBlock {
        xberg_paddle_ocr::DetailedTextBlock {
            block: xberg_paddle_ocr::TextBlock {
                box_points: vec![
                    xberg_paddle_ocr::Point { x: left, y: top },
                    xberg_paddle_ocr::Point {
                        x: left + width,
                        y: top,
                    },
                    xberg_paddle_ocr::Point {
                        x: left + width,
                        y: top + height,
                    },
                    xberg_paddle_ocr::Point {
                        x: left,
                        y: top + height,
                    },
                ],
                box_score: 0.9,
                angle_index: 0,
                angle_score: 1.0,
                text: text.to_string(),
                text_score: 0.9,
            },
            words: Vec::new(),
            line_column_count: 0.0,
            rotation_retained: false,
        }
    }

    fn output_element(text: &str, level: OcrElementLevel, confidence: f64) -> OcrElement {
        OcrElement::new(
            text,
            crate::types::OcrBoundingGeometry::Rectangle {
                left: 0,
                top: 0,
                width: 10,
                height: 10,
            },
            crate::types::OcrConfidence::from_tesseract(confidence * 100.0),
        )
        .with_level(level)
    }

    #[test]
    fn default_paddle_element_granularity_remains_line_only() {
        let lines = [output_element("line", OcrElementLevel::Line, 0.9)];
        let words = [output_element("word", OcrElementLevel::Word, 0.9)];
        let config = OcrElementConfig {
            include_elements: true,
            ..Default::default()
        };

        let selected = PaddleOcrBackend::select_output_elements(&lines, &words, Some(&config));

        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].text, "line");
    }

    #[test]
    fn word_granularity_exposes_hierarchy_and_filters_confidence() {
        let lines = [output_element("line", OcrElementLevel::Line, 0.9)];
        let words = [
            output_element("kept", OcrElementLevel::Word, 0.8),
            output_element("dropped", OcrElementLevel::Word, 0.4),
        ];
        let config = OcrElementConfig {
            include_elements: true,
            min_level: OcrElementLevel::Word,
            min_confidence: 0.5,
            build_hierarchy: true,
        };

        let selected = PaddleOcrBackend::select_output_elements(&lines, &words, Some(&config));

        assert_eq!(
            selected.iter().map(|element| element.text.as_str()).collect::<Vec<_>>(),
            ["line", "kept"]
        );
        assert_eq!(selected[1].parent_id.as_deref(), selected[0].element_id());
    }

    #[test]
    fn vertical_japanese_columns_are_ordered_right_to_left() {
        let mut blocks = vec![
            detailed_block("left", 10, 0, 10, 100),
            detailed_block("right", 50, 0, 10, 100),
            detailed_block("middle", 30, 0, 10, 100),
        ];

        let vertical = PaddleOcrBackend::sort_vertical_cjk_blocks(&mut blocks, "japan");

        assert!(vertical);
        assert_eq!(
            blocks.iter().map(|block| block.block.text.as_str()).collect::<Vec<_>>(),
            ["right", "middle", "left"]
        );
        assert_eq!(
            PaddleOcrBackend::assemble_block_text(&blocks, vertical),
            "rightmiddleleft"
        );
    }

    #[test]
    fn vertical_column_fragments_are_ordered_top_to_bottom_despite_x_jitter() {
        let mut blocks = vec![
            detailed_block("left", 10, 0, 10, 100),
            detailed_block("right-bottom", 51, 60, 10, 50),
            detailed_block("right-top", 50, 0, 10, 50),
        ];

        let vertical = PaddleOcrBackend::sort_vertical_cjk_blocks(&mut blocks, "japan");

        assert!(vertical);
        assert_eq!(
            blocks.iter().map(|block| block.block.text.as_str()).collect::<Vec<_>>(),
            ["right-top", "right-bottom", "left"]
        );
    }

    #[test]
    fn horizontal_japanese_lines_keep_detector_order() {
        let mut blocks = vec![
            detailed_block("first", 50, 0, 100, 10),
            detailed_block("second", 10, 20, 100, 10),
        ];

        let vertical = PaddleOcrBackend::sort_vertical_cjk_blocks(&mut blocks, "japan");

        assert!(!vertical);
        assert_eq!(
            blocks.iter().map(|block| block.block.text.as_str()).collect::<Vec<_>>(),
            ["first", "second"]
        );
    }

    /// GH#1554: the limits set on `OcrConfig` reach the decode, and the default applies
    /// otherwise.
    #[test]
    fn resolve_security_limits_uses_the_configured_limit() {
        let neither = OcrConfig::default();
        assert_eq!(
            PaddleOcrBackend::resolve_security_limits(&neither).max_content_size,
            crate::security::SecurityLimits::default().max_content_size
        );

        let inherited_only = OcrConfig {
            security_limits: Some(crate::security::SecurityLimits {
                max_content_size: 200 * 1024 * 1024,
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            PaddleOcrBackend::resolve_security_limits(&inherited_only).max_content_size,
            200 * 1024 * 1024
        );
    }

    /// GH#1554 end-to-end regression: a `security_limits` set on `ExtractionConfig` (mirrored
    /// onto `OcrConfig::security_limits` by `image_ocr::process_images_with_ocr`, the same
    /// mechanism `OcrConfig::acceleration` uses) must actually reach PaddleOCR's image decode
    /// and permit a scan `SecurityLimits::default()` would reject. Uses the same 6100x6100
    /// solid-color fixture as `extraction::image`'s regression test: it decodes to
    /// 6100 * 6100 * 3 = 111,630,000 bytes, over the 100 MiB default but under a
    /// caller-configured 200 MiB limit, while the PNG encoding stays a few hundred bytes.
    #[test]
    fn configured_ocr_config_security_limits_permit_scan_default_rejects() {
        use image::{ImageBuffer, ImageFormat, Rgb, RgbImage};
        use std::io::Cursor;

        let (width, height) = (6100u32, 6100u32);
        let img: RgbImage = ImageBuffer::from_pixel(width, height, Rgb([200u8, 100, 50]));
        let mut bytes: Vec<u8> = Vec::new();
        img.write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png).unwrap();

        let default_config = OcrConfig::default();
        let default_limits = PaddleOcrBackend::resolve_security_limits(&default_config);
        let default_error = crate::extraction::image::load_image_for_ocr(&bytes, &default_limits)
            .expect_err("a 111,630,000-byte decode must be refused under the 100 MiB default");
        assert!(matches!(default_error, crate::XbergError::Validation { .. }));

        let configured_config = OcrConfig {
            security_limits: Some(crate::security::SecurityLimits {
                max_content_size: 200 * 1024 * 1024,
                ..Default::default()
            }),
            ..Default::default()
        };
        let configured_limits = PaddleOcrBackend::resolve_security_limits(&configured_config);
        let image = crate::extraction::image::load_image_for_ocr(&bytes, &configured_limits)
            .expect("a caller-configured 200 MiB limit inherited onto OcrConfig must permit the same decode");
        assert_eq!((image.width(), image.height()), (width, height));
    }

    #[test]
    fn paddle_ocr_backend_requires_upright_page_orientation() {
        let backend = PaddleOcrBackend::default();
        assert_eq!(
            backend.capabilities().page_orientation_handling,
            crate::plugins::PageOrientationHandling::RequiresUpright
        );
    }

    #[test]
    fn horizontal_lines_remain_within_one_markdown_paragraph() {
        let blocks = vec![
            detailed_block("first visual line", 0, 0, 100, 10),
            detailed_block("second visual line", 0, 20, 100, 10),
        ];

        assert_eq!(
            PaddleOcrBackend::assemble_block_text(&blocks, false),
            "first visual line\nsecond visual line"
        );
    }

    #[test]
    fn detector_boxes_on_one_visual_line_are_joined_left_to_right() {
        let blocks = vec![
            detailed_block("32,46", 220, 102, 40, 14),
            detailed_block("CAM-01", 10, 100, 60, 15),
            detailed_block("Camiseta algodao", 90, 101, 110, 15),
            detailed_block("next row", 10, 140, 100, 15),
        ];

        assert_eq!(
            PaddleOcrBackend::assemble_block_text(&blocks, false),
            "CAM-01 Camiseta algodao 32,46\nnext row"
        );
    }

    #[test]
    fn two_text_columns_are_read_one_after_the_other() {
        let mut blocks = vec![detailed_block("title", 50, 0, 850, 20)];
        for row in 0..6u32 {
            let top = 40 + row * 30;
            blocks.push(detailed_block(&format!("left {row}"), 50, top, 400, 20));
            blocks.push(detailed_block(&format!("right {row}"), 500, top, 400, 20));
        }
        let expected = "title\nleft 0\nleft 1\nleft 2\nleft 3\nleft 4\nleft 5\n\
                        right 0\nright 1\nright 2\nright 3\nright 4\nright 5";

        assert_eq!(PaddleOcrBackend::assemble_block_text(&blocks, false), expected);

        let elements = blocks
            .iter()
            .map(|block| {
                let (left, top, right, bottom) = PaddleOcrBackend::block_bounds(block).expect("bounds");
                OcrElement::new(
                    block.block.text.clone(),
                    crate::types::OcrBoundingGeometry::Rectangle {
                        left,
                        top,
                        width: right - left,
                        height: bottom - top,
                    },
                    crate::types::OcrConfidence::from_paddle(0.9, 0.9),
                )
                .with_level(OcrElementLevel::Line)
            })
            .collect::<Vec<_>>();
        let doc = PaddleOcrBackend::build_ocr_document(&elements, &[]);
        let texts: Vec<&str> = doc.elements.iter().map(|element| element.text.as_str()).collect();
        assert_eq!(texts.join("\n"), expected);
    }

    #[test]
    fn build_ocr_document_groups_same_line_boxes_into_one_line() {
        let elements = vec![
            paddle_element_at("32,46", OcrElementLevel::Line, 220, 102, 40),
            paddle_element_at("CAM-01", OcrElementLevel::Line, 10, 100, 60),
            paddle_element_at("Camiseta algodao", OcrElementLevel::Line, 90, 101, 110),
        ];

        let doc = PaddleOcrBackend::build_ocr_document(&elements, &[]);

        let texts: Vec<&str> = doc.elements.iter().map(|element| element.text.as_str()).collect();
        assert_eq!(texts, ["CAM-01 Camiseta algodao 32,46"]);
        let bbox = doc.elements[0].bbox.as_ref().expect("merged line must carry a bbox");
        assert_eq!((bbox.x0, bbox.x1), (10.0, 260.0));
    }

    #[test]
    fn mixed_japanese_layout_keeps_detector_order_and_separators() {
        let mut blocks = vec![
            detailed_block("title", 0, 0, 100, 10),
            detailed_block("right", 50, 20, 10, 100),
            detailed_block("left", 10, 20, 10, 100),
        ];

        let vertical = PaddleOcrBackend::sort_vertical_cjk_blocks(&mut blocks, "japan");

        assert!(!vertical);
        assert_eq!(
            blocks.iter().map(|block| block.block.text.as_str()).collect::<Vec<_>>(),
            ["title", "right", "left"]
        );
        assert_eq!(
            PaddleOcrBackend::assemble_block_text(&blocks, vertical),
            "title\nright\nleft"
        );
    }

    #[test]
    fn non_cjk_vertical_lines_keep_detector_order() {
        let mut blocks = vec![
            detailed_block("left", 10, 0, 10, 100),
            detailed_block("right", 50, 0, 10, 100),
        ];

        let vertical = PaddleOcrBackend::sort_vertical_cjk_blocks(&mut blocks, "en");

        assert!(!vertical);
        assert_eq!(
            blocks.iter().map(|block| block.block.text.as_str()).collect::<Vec<_>>(),
            ["left", "right"]
        );
    }

    #[test]
    fn test_paddle_ocr_backend_creation() {
        let result = PaddleOcrBackend::new();
        assert!(result.is_ok(), "Failed to create PaddleOCR backend");
    }

    #[test]
    fn test_paddle_ocr_backend_with_config() {
        let config = PaddleOcrConfig::default();
        let result = PaddleOcrBackend::with_config(config);
        assert!(result.is_ok());
    }

    #[test]
    fn test_effective_rec_batch_size_enforces_bounds() {
        let cases = [
            (0, MIN_RECOGNITION_BATCH_SIZE),
            (PaddleOcrConfig::default().rec_batch_num, DEFAULT_RECOGNITION_BATCH_SIZE),
            (12, 12),
            (u32::MAX, MAX_RECOGNITION_BATCH_SIZE),
        ];

        for (configured, expected) in cases {
            let config = PaddleOcrConfig {
                rec_batch_num: configured,
                ..Default::default()
            };

            assert_eq!(
                PaddleOcrBackend::effective_rec_batch_size(&config),
                expected,
                "unexpected effective recognition batch size for configured value {configured}"
            );
        }
    }

    #[test]
    fn test_unrotated_image_metadata_uses_original_dimensions() {
        let image = Arc::new(image::RgbImage::new(3, 2));
        let (outcome, page) = rotate_for_test(
            Arc::clone(&image),
            crate::doc_orientation::OrientationResult {
                degrees: 0,
                confidence: 1.0,
            },
            &crate::security::SecurityLimits {
                max_content_size: 18,
                ..Default::default()
            },
        )
        .unwrap();

        assert!(!outcome.auto_rotated());
        assert!(Arc::ptr_eq(&page, &image));
        assert_eq!((outcome.processed_width, outcome.processed_height), (3, 2));

        let metadata = image_metadata(&outcome);
        assert_eq!(
            metadata.get(crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY),
            Some(&serde_json::json!(3))
        );
        assert_eq!(
            metadata.get(crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY),
            Some(&serde_json::json!(2))
        );
        assert_eq!(
            metadata.get(crate::ocr_metadata_keys::OCR_ORIENTATION_DEGREES_METADATA_KEY),
            Some(&serde_json::json!(0))
        );
        assert!(!metadata.contains_key(crate::ocr_metadata_keys::OCR_AUTO_ROTATED_METADATA_KEY));
    }

    #[test]
    fn test_rotated_image_metadata_and_geometry_use_corrected_space() {
        let mut image = image::RgbImage::new(3, 2);
        let marker = image::Rgb([17, 31, 47]);
        image.put_pixel(0, 0, marker);

        let (outcome, rotated) = rotate_for_test(
            Arc::new(image),
            crate::doc_orientation::OrientationResult {
                degrees: 90,
                confidence: 1.0,
            },
            &crate::security::SecurityLimits {
                max_content_size: 36,
                ..Default::default()
            },
        )
        .unwrap();

        assert!(outcome.auto_rotated());
        assert_eq!(outcome.backend_rotation.correction_degrees(), Some(270));
        assert_eq!((outcome.processed_width, outcome.processed_height), (2, 3));
        assert_eq!(rotated.dimensions(), (2, 3));
        assert_eq!(*rotated.get_pixel(0, 2), marker);

        let metadata = image_metadata(&outcome);
        assert_eq!(
            metadata.get(crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY),
            Some(&serde_json::json!(2))
        );
        assert_eq!(
            metadata.get(crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY),
            Some(&serde_json::json!(3))
        );
        assert_eq!(
            metadata.get(crate::ocr_metadata_keys::OCR_ORIENTATION_DEGREES_METADATA_KEY),
            Some(&serde_json::json!(90))
        );
        assert_eq!(
            metadata.get(crate::ocr_metadata_keys::OCR_AUTO_ROTATED_METADATA_KEY),
            Some(&serde_json::json!(true))
        );
        let read = paddle_page_read(
            ExtractedDocument::default(),
            rotated.dimensions(),
            outcome.backend_rotation,
        );
        assert_eq!(read.processed_size, Some((2, 3)));
        assert_eq!(
            read.document
                .ocr_read_receipt
                .unwrap()
                .backend_rotation
                .correction_degrees(),
            Some(270),
        );
    }

    #[test]
    fn paddle_page_read_uses_native_dimensions_without_a_typed_psm() {
        let document = ExtractedDocument {
            metadata: Metadata {
                format: Some(FormatMetadata::Ocr(OcrMetadata {
                    psm: 3,
                    ..Default::default()
                })),
                ..Default::default()
            },
            ..Default::default()
        };
        let rotation = crate::ocr_receipt::OcrBackendRotation::Unturned;
        let page = paddle_page_read(document, (13, 7), rotation);
        assert_eq!(page.processed_size, Some((13, 7)));
        assert_eq!(page.psm, None);
        assert_eq!(
            page.document.ocr_read_receipt,
            Some(crate::ocr_receipt::OcrReadReceipt {
                processed_size: Some((13, 7)),
                psm: None,
                backend_rotation: rotation,
                ..Default::default()
            })
        );
        let Some(FormatMetadata::Ocr(metadata)) = page.document.metadata.format else {
            panic!("expected public OCR metadata");
        };
        assert_eq!(metadata.psm, 3);
    }

    #[test]
    fn paddle_rotation_requires_room_for_both_buffers_only_when_it_turns() {
        let image = Arc::new(image::RgbImage::new(3, 2));
        let limits = crate::security::SecurityLimits {
            max_content_size: 35,
            ..Default::default()
        };
        let orientation = crate::doc_orientation::OrientationResult {
            degrees: 90,
            confidence: 1.0,
        };
        let rejected = rotate_for_test(Arc::clone(&image), orientation, &limits);
        assert!(matches!(
            rejected,
            Err(OrientationFailure::Budget(crate::XbergError::Validation { .. }))
        ));

        let (outcome, page) = rotate_for_test(
            Arc::clone(&image),
            crate::doc_orientation::OrientationResult {
                degrees: 90,
                confidence: 0.0,
            },
            &limits,
        )
        .unwrap();
        assert!(!outcome.auto_rotated());
        assert!(Arc::ptr_eq(&page, &image));
    }

    #[tokio::test]
    async fn paddle_rotation_budget_fallback_remains_cacheable() {
        use crate::core::extractor::cacheability::{can_publish_outer_result, scope, scope_batch_item};
        use crate::ocr_metadata_keys::{
            OCR_ORIENTATION_FAILED_WARNING, OCR_ROTATION_ALLOCATION_WARNING, OCR_ROTATION_BUDGET_WARNING, is_clean_read,
        };

        let error = || crate::XbergError::Validation {
            message: "orientation unavailable".to_owned(),
            source: None,
        };
        for (failure, message, cacheable) in [
            (OrientationFailure::Budget(error()), OCR_ROTATION_BUDGET_WARNING, true),
            (
                OrientationFailure::Detection(error()),
                OCR_ORIENTATION_FAILED_WARNING,
                false,
            ),
            (
                OrientationFailure::Allocation(error()),
                OCR_ROTATION_ALLOCATION_WARNING,
                false,
            ),
        ] {
            scope(async move {
                scope_batch_item(async {
                    let mut warnings = Vec::new();
                    failure.report_unrotated_read(&mut warnings);
                    assert_eq!(warnings.len(), 1);
                    assert_eq!(warnings[0].message, message);
                    assert!(is_clean_read(&warnings));
                    assert_eq!(can_publish_outer_result(), cacheable);
                })
                .await;
                assert!(scope_batch_item(async { can_publish_outer_result() }).await);
                assert_eq!(can_publish_outer_result(), cacheable);
            })
            .await;
        }
    }

    #[test]
    fn bounded_rotation_matches_imageops_for_unique_and_shared_pixels() {
        let original = image::RgbImage::from_fn(5, 3, |x, y| image::Rgb([x as u8, y as u8, (x + 5 * y) as u8]));
        for (detected, expected) in [
            (90, image::imageops::rotate270(&original)),
            (180, image::imageops::rotate180(&original)),
            (270, image::imageops::rotate90(&original)),
        ] {
            let orientation = || crate::doc_orientation::OrientationResult {
                degrees: detected,
                confidence: 1.0,
            };
            let limits = crate::security::SecurityLimits::default();
            let (outcome, unique) = rotate_for_test(Arc::new(original.clone()), orientation(), &limits).unwrap();
            assert!(outcome.auto_rotated());
            assert_eq!(unique.as_ref(), &expected);
            let shared = Arc::new(original.clone());
            let (outcome, rotated) = rotate_for_test(Arc::clone(&shared), orientation(), &limits).unwrap();
            assert!(outcome.auto_rotated());
            assert_eq!(rotated.as_ref(), &expected);
            assert_eq!(shared.as_ref(), &original);
        }
    }

    #[test]
    fn shared_rotation_uses_one_smaller_upright_buffer_when_full_copy_cannot_fit() {
        let coarse = image::RgbImage::from_fn(96, 64, |x, y| image::Rgb([x as u8, y as u8, (x + 3 * y) as u8]));
        let original = image::RgbImage::from_fn(192, 128, |x, y| *coarse.get_pixel(x / 2, y / 2));
        let shared = Arc::new(original.clone());
        let limits = crate::security::SecurityLimits {
            max_content_size: original.as_raw().len() + coarse.as_raw().len(),
            ..Default::default()
        };
        for (detected, expected) in [
            (90, image::imageops::rotate270(&coarse)),
            (180, image::imageops::rotate180(&coarse)),
            (270, image::imageops::rotate90(&coarse)),
        ] {
            let orientation = crate::doc_orientation::OrientationResult {
                degrees: detected,
                confidence: 1.0,
            };
            let (outcome, rotated) = rotate_for_test(Arc::clone(&shared), orientation, &limits).unwrap();
            assert!(outcome.auto_rotated() && outcome.downsampled);
            assert_eq!(
                (outcome.processed_width, outcome.processed_height),
                expected.dimensions()
            );
            assert_eq!(rotated.as_ref(), &expected);
            assert_eq!(shared.as_ref(), &original);
        }
        let tighter = crate::security::SecurityLimits {
            max_content_size: limits.max_content_size - 1,
            ..limits
        };
        let mut unchanged = Arc::clone(&shared);
        assert!(matches!(
            rotate_rgb_bounded(&mut unchanged, 90, 0, &tighter),
            Err(OrientationFailure::Budget(_))
        ));
        assert!(Arc::ptr_eq(&unchanged, &shared));
    }

    #[test]
    fn shared_rotation_keeps_an_exactly_fitting_minimum_size() {
        let shared = Arc::new(image::RgbImage::new(65, 65));
        let limits = crate::security::SecurityLimits {
            max_content_size: shared.as_raw().len() + 64 * 64 * 3,
            ..Default::default()
        };
        let mut rotated = Arc::clone(&shared);
        rotate_rgb_bounded(&mut rotated, 90, 0, &limits).unwrap();
        assert_eq!(rotated.dimensions(), (64, 64));
        assert_eq!(shared.dimensions(), (65, 65));
        assert_eq!(shared.as_raw().len() + rotated.as_raw().len(), limits.max_content_size);
    }

    #[tokio::test]
    async fn rotation_worker_transfers_unique_pixels_and_preserves_refused_input() {
        let original = image::RgbImage::from_fn(5, 3, |x, y| image::Rgb([x as u8, y as u8, (x + 5 * y) as u8]));
        let expected = image::imageops::rotate270(&original);
        let orientation = || crate::doc_orientation::OrientationResult {
            degrees: 90,
            confidence: 1.0,
        };
        let limits = crate::security::SecurityLimits {
            max_content_size: 47, // 45 RGB bytes plus a two-byte bitmap
            ..Default::default()
        };
        let unique = Arc::new(original.clone());
        let initial_pixels = unique.as_raw().as_ptr();
        let (rotated, result) =
            detect_and_rotate_on_worker(unique, 0, limits.clone(), move |_, _| Ok(orientation())).await;
        assert!(result.unwrap().auto_rotated());
        assert_eq!(rotated.as_raw().as_ptr(), initial_pixels);
        assert_eq!(rotated.as_ref(), &expected);

        let tighter = crate::security::SecurityLimits {
            max_content_size: limits.max_content_size - 1,
            ..limits.clone()
        };
        let (unchanged, result) =
            detect_and_rotate_on_worker(Arc::new(original.clone()), 0, tighter, move |_, _| Ok(orientation())).await;
        assert!(matches!(result, Err(OrientationFailure::Budget(_))));
        assert_eq!(unchanged.as_ref(), &original);

        let shared = Arc::new(original.clone());
        let (unchanged, result) =
            detect_and_rotate_on_worker(Arc::clone(&shared), 0, limits, move |_, _| Ok(orientation())).await;
        assert!(matches!(result, Err(OrientationFailure::Budget(_))));
        assert!(Arc::ptr_eq(&unchanged, &shared));
        assert_eq!(unchanged.as_ref(), &original);
    }

    #[test]
    fn oriented_page_preserves_raster_route_and_charges_distinct_pixels() {
        let raster = Arc::new(crate::plugins::OcrRaster::from_rgb8(vec![0; 24], 4, 2).unwrap());
        let original = raster.shared_rgb_image();
        for rotated in [false, true] {
            let page = PageInput::after_orientation(Arc::clone(&original), 0, Some(Arc::clone(&raster)), rotated);
            assert!(matches!(&page, PageInput::Raster(holder) if Arc::ptr_eq(holder, &raster)));
            assert_eq!(page.retained_source_bytes(), 0);
        }

        let corrected = Arc::new(image::RgbImage::new(2, 4));
        let page = PageInput::after_orientation(corrected, 0, Some(raster), true);
        assert!(matches!(&page, PageInput::Decoded { .. }));
        assert_eq!(page.retained_source_bytes(), 24);

        let page = PageInput::after_orientation(original, 12, None, true);
        assert!(matches!(&page, PageInput::Decoded { .. }));
        assert_eq!(page.retained_source_bytes(), 12);
    }

    #[test]
    fn raster_holder_keeps_deskew_shared_after_external_owner_drops() {
        let raster = Arc::new(crate::plugins::OcrRaster::from_rgb8(vec![0; 24], 4, 2).unwrap());
        let page = PageInput::Raster(Arc::clone(&raster));
        let holder = page.raster_holder().unwrap();
        drop(raster);
        let mut pixels = page.decode(&Default::default()).unwrap();
        assert!(Arc::get_mut(&mut pixels).is_none());
        drop(holder);
        assert!(Arc::get_mut(&mut pixels).is_some());

        let owned = PageInput::after_orientation(pixels, 0, None, true);
        assert!(owned.raster_holder().is_none());
        let mut pixels = owned.decode(&Default::default()).unwrap();
        assert!(Arc::get_mut(&mut pixels).is_some());
    }

    #[tokio::test]
    async fn rotation_accounts_for_already_retained_source_bytes() {
        let original = image::RgbImage::from_fn(5, 3, |x, y| image::Rgb([x as u8, y as u8, 0]));
        let limits = crate::security::SecurityLimits {
            max_content_size: 47,
            ..Default::default()
        };
        let (unchanged, result) = detect_and_rotate_on_worker(Arc::new(original.clone()), 1, limits, |_, _| {
            Ok(crate::doc_orientation::OrientationResult {
                degrees: 90,
                confidence: 1.0,
            })
        })
        .await;
        assert!(matches!(result, Err(OrientationFailure::Budget(_))));
        assert_eq!(unchanged.as_ref(), &original);
    }

    #[test]
    fn large_unique_rotation_fits_default_but_obeys_tighter_limits() {
        let pixels = 5500usize * 4250;
        let bytes = u64::try_from(pixels * 3).unwrap();
        let scratch = u64::try_from(rotation_scratch_len(pixels, 270, true).unwrap()).unwrap();
        let default_limits = crate::security::SecurityLimits::default();
        assert!(
            crate::extraction::image_decode::validate_image_live_bytes(5500, 4250, bytes, scratch, &default_limits,)
                .is_ok()
        );
        let tight = crate::security::SecurityLimits {
            max_content_size: usize::try_from(bytes + scratch - 1).unwrap(),
            ..Default::default()
        };
        assert!(
            crate::extraction::image_decode::validate_image_live_bytes(5500, 4250, bytes, scratch, &tight,).is_err()
        );
        assert!(
            crate::extraction::image_decode::validate_image_live_bytes(5500, 4250, bytes, bytes, &default_limits,)
                .is_err()
        );
    }

    #[tokio::test]
    async fn paddle_deskew_fallback_warns_and_only_budget_refusal_remains_cacheable() {
        use crate::core::extractor::cacheability::{can_publish_outer_result, scope, scope_batch_item};
        use crate::ocr_metadata_keys::{OCR_DESKEW_ALLOCATION_WARNING, OCR_DESKEW_BUDGET_WARNING, is_clean_read};

        let error = Vec::<u32>::new().try_reserve_exact(usize::MAX).unwrap_err();
        for (failure, message, cacheable) in [
            (PaddleDeskewFailure::Budget, OCR_DESKEW_BUDGET_WARNING, true),
            (
                PaddleDeskewFailure::Allocation(error),
                OCR_DESKEW_ALLOCATION_WARNING,
                false,
            ),
        ] {
            scope(async move {
                scope_batch_item(async {
                    let mut warnings = Vec::new();
                    assert!(can_publish_outer_result());
                    report_deskew_failure(failure, &mut warnings);
                    assert_eq!(warnings.len(), 1);
                    assert_eq!(warnings[0].message, message);
                    assert!(is_clean_read(&warnings));
                    assert_eq!(can_publish_outer_result(), cacheable);
                })
                .await;
                assert!(scope_batch_item(async { can_publish_outer_result() }).await);
                assert_eq!(can_publish_outer_result(), cacheable);
            })
            .await;
        }
    }

    #[test]
    fn test_paddle_ocr_language_support_direct() {
        let backend = PaddleOcrBackend::new().unwrap();

        assert!(backend.supports_language("ch"));
        assert!(backend.supports_language("en"));
        assert!(backend.supports_language("japan"));
        assert!(backend.supports_language("korean"));
        assert!(backend.supports_language("french"));
        assert!(backend.supports_language("thai"));
        assert!(backend.supports_language("greek"));
    }

    #[test]
    fn test_paddle_ocr_language_support_mapped() {
        let backend = PaddleOcrBackend::new().unwrap();

        assert!(backend.supports_language("chi_sim"));
        assert!(backend.supports_language("eng"));
        assert!(backend.supports_language("jpn"));
        assert!(backend.supports_language("kor"));
        assert!(backend.supports_language("fra"));
        assert!(backend.supports_language("zho"));
        assert!(backend.supports_language("tha"));
        assert!(backend.supports_language("ell"));
        assert!(backend.supports_language("rus"));
    }

    #[test]
    fn test_paddle_ocr_language_unsupported() {
        let backend = PaddleOcrBackend::new().unwrap();

        assert!(!backend.supports_language("xyz"));
        assert!(!backend.supports_language("invalid"));
    }

    #[test]
    fn test_paddle_ocr_plugin_interface() {
        let backend = PaddleOcrBackend::new().unwrap();

        assert_eq!(backend.name(), "paddle-ocr");
        assert!(!backend.version().is_empty());
        assert!(backend.initialize().is_ok());
        assert!(backend.shutdown().is_ok());
    }

    #[test]
    fn test_paddle_ocr_backend_type() {
        let backend = PaddleOcrBackend::new().unwrap();
        assert_eq!(backend.backend_type(), OcrBackendType::PaddleOCR);
    }

    #[test]
    fn test_paddle_ocr_supported_languages() {
        let backend = PaddleOcrBackend::new().unwrap();
        let languages = backend.supported_languages();

        assert!(!languages.is_empty());
        assert!(languages.contains(&"ch".to_string()));
        assert!(languages.contains(&"en".to_string()));
        assert!(languages.contains(&"thai".to_string()));
        assert!(languages.contains(&"greek".to_string()));
    }

    #[test]
    fn test_paddle_ocr_table_detection_disabled_by_default() {
        let backend = PaddleOcrBackend::new().unwrap();
        assert!(
            !backend.capabilities().table_detection,
            "paddle has no table-vs-prose discriminator, so enabling it by default fabricates \
             wide garbage tables out of ordinary prose -- measured 390 fabricated rows on a \
             document containing no tables at all"
        );
    }

    #[test]
    fn test_paddle_ocr_table_detection_enabled() {
        let config = PaddleOcrConfig::default().with_table_detection(true);
        let backend = PaddleOcrBackend::with_config(config).unwrap();
        assert!(backend.capabilities().table_detection);
    }

    #[test]
    fn test_paddle_ocr_default() {
        let backend = PaddleOcrBackend::default();
        assert_eq!(backend.name(), "paddle-ocr");
    }

    #[tokio::test]
    async fn test_paddle_ocr_process_empty_image() {
        let backend = PaddleOcrBackend::new().unwrap();
        let config = OcrConfig {
            backend: "paddle-ocr".to_string(),
            language: vec!["ch".to_string()],
            ..Default::default()
        };

        let result = backend.process_image(&[], &config).await;
        assert!(result.is_err(), "Should error on empty image");
    }

    #[test]
    fn test_paddle_ocr_probe_uses_the_paddle_ocr_settings_override() {
        let backend = PaddleOcrBackend::new().unwrap();
        let empty_cache = tempfile::tempdir().unwrap();
        let config = OcrConfig {
            backend: "paddle-ocr".to_string(),
            paddle_ocr_settings: Some(PaddleOcrConfig::new("en").with_cache_dir(empty_cache.path().to_path_buf())),
            ..Default::default()
        };

        let check = backend.probe(&config);

        assert!(
            matches!(check.status, crate::doctor::ProbeStatus::Skip),
            "the probe must look for models in the override's cache dir: {check:?}"
        );
    }

    #[test]
    fn test_internal_document_from_text_blocks() {
        use crate::ocr::conversion::text_block_to_element;
        use crate::types::extraction::BoundingBox;
        use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
        use crate::types::ocr_elements::OcrElementLevel;

        let blocks = [
            xberg_paddle_ocr::TextBlock {
                text: "Hello World".to_string(),
                box_points: vec![
                    xberg_paddle_ocr::Point { x: 10, y: 10 },
                    xberg_paddle_ocr::Point { x: 200, y: 10 },
                    xberg_paddle_ocr::Point { x: 200, y: 50 },
                    xberg_paddle_ocr::Point { x: 10, y: 50 },
                ],
                box_score: 0.95,
                text_score: 0.92,
                angle_index: 0,
                angle_score: 0.99,
            },
            xberg_paddle_ocr::TextBlock {
                text: "Second line".to_string(),
                box_points: vec![
                    xberg_paddle_ocr::Point { x: 10, y: 60 },
                    xberg_paddle_ocr::Point { x: 300, y: 60 },
                    xberg_paddle_ocr::Point { x: 300, y: 100 },
                    xberg_paddle_ocr::Point { x: 10, y: 100 },
                ],
                box_score: 0.88,
                text_score: 0.85,
                angle_index: 0,
                angle_score: 0.97,
            },
        ];

        let ocr_elements: Vec<OcrElement> = blocks
            .iter()
            .map(|block| text_block_to_element(block, 1))
            .filter_map(|result| result.transpose())
            .collect::<crate::Result<Vec<_>>>()
            .expect("text_block_to_element should succeed");

        assert_eq!(ocr_elements.len(), 2, "Should produce 2 OcrElements");

        let mut doc = InternalDocument::new("pdf");
        for elem in &ocr_elements {
            let (left, top, width, height) = elem.geometry.to_aabb();
            let bbox = BoundingBox {
                x0: left as f64,
                y0: top as f64,
                x1: (left + width) as f64,
                y1: (top + height) as f64,
            };
            let mut ie = InternalElement::text(
                ElementKind::OcrText {
                    level: OcrElementLevel::Line,
                },
                &elem.text,
                0,
            )
            .with_page(elem.page_number);
            ie.bbox = Some(bbox);
            ie.ocr_confidence = Some(elem.confidence.clone());
            ie.ocr_geometry = Some(elem.geometry.clone());
            doc.push_element(ie);
        }

        for ie in &doc.elements {
            assert!(
                matches!(
                    ie.kind,
                    ElementKind::OcrText {
                        level: OcrElementLevel::Line
                    }
                ),
                "Element kind should be OcrText with Line level"
            );
        }

        let first_bbox = doc.elements[0].bbox.as_ref().expect("First element should have bbox");
        assert_eq!(first_bbox.x0, 10.0, "left should be min x of quad points");
        assert_eq!(first_bbox.y0, 10.0, "top should be min y of quad points");
        assert_eq!(first_bbox.x1, 200.0, "right should be left + width");
        assert_eq!(first_bbox.y1, 50.0, "bottom should be top + height");

        let second_bbox = doc.elements[1].bbox.as_ref().expect("Second element should have bbox");
        assert_eq!(second_bbox.x0, 10.0);
        assert_eq!(second_bbox.y0, 60.0);
        assert_eq!(second_bbox.x1, 300.0);
        assert_eq!(second_bbox.y1, 100.0);

        let first_conf = doc.elements[0]
            .ocr_confidence
            .as_ref()
            .expect("First element should have confidence");
        assert!(
            (first_conf.detection.unwrap() - 0.95).abs() < 1e-6,
            "Detection confidence should be ~0.95, got {}",
            first_conf.detection.unwrap()
        );
        assert!(
            (first_conf.recognition - 0.92).abs() < 1e-6,
            "Recognition confidence should be ~0.92, got {}",
            first_conf.recognition
        );

        assert_eq!(doc.elements[0].page, Some(1));
        assert_eq!(doc.elements[1].page, Some(1));
    }

    #[cfg(feature = "paddle-ocr-ort")]
    #[test]
    fn paddle_acceleration_guard_restores_worker_state() {
        use crate::core::config::AccelerationConfig;

        let cpu_accel = AccelerationConfig {
            provider: crate::core::config::acceleration::ExecutionProviderType::Cpu,
            device_id: 0,
        };
        let cuda_accel = AccelerationConfig {
            provider: crate::core::config::acceleration::ExecutionProviderType::Cuda,
            device_id: 1,
        };
        PADDLE_TL_ACCEL.with(|cell| {
            cell.replace(Some(cpu_accel.clone()));
        });

        {
            let _guard = PaddleAccelerationGuard::set(Some(cuda_accel));
            let provider = PADDLE_TL_ACCEL.with(|cell| cell.borrow().as_ref().map(|config| config.provider.clone()));
            assert_eq!(
                provider,
                Some(crate::core::config::acceleration::ExecutionProviderType::Cuda)
            );
        }

        let restored = PADDLE_TL_ACCEL.with(|cell| cell.borrow().clone());
        assert_eq!(
            restored,
            Some(cpu_accel),
            "blocking-pool threads must not retain another request's acceleration"
        );

        PADDLE_TL_ACCEL.with(|cell| {
            cell.replace(None);
        });
    }

    /// Builds a `HocrWord` at the given pixel geometry, purely for clustering/reconstruction
    /// tests below — text content is irrelevant to region splitting.
    fn hocr_word_at(text: &str, left: u32, top: u32, width: u32, height: u32) -> crate::table_core::HocrWord {
        crate::table_core::HocrWord {
            text: text.to_string(),
            left,
            top,
            width,
            height,
            confidence: 90.0,
        }
    }

    /// Defect regression: the `Table` PaddleOCR emits must carry a real `bounding_box`
    /// derived from the words that formed the table region, not the hardcoded `None` the
    /// unfixed code pushed regardless of geometry.
    ///
    /// Without the fix, `Table.bounding_box` is unconditionally `None`, so this test's
    /// equality assertion fails: `left` is `None` instead of
    /// `Some(BoundingBox { x0: 0.0, y0: 500.0, x1: 240.0, y1: 535.0 })`. That `None` is exactly
    /// why nothing downstream (`pdf::structure::pipeline::tables::table_bboxes_by_page` /
    /// `filter_segments_by_table_bboxes`) can suppress the prose the table duplicates.
    #[test]
    fn build_ocr_tables_from_words_populates_bounding_box_from_region_extents() {
        let words = vec![
            // 2 rows x 3 cols: left=0..240, top=500..535 in pixel space.
            hocr_word_at("B11", 0, 500, 40, 15),
            hocr_word_at("B12", 100, 500, 40, 15),
            hocr_word_at("B13", 200, 500, 40, 15),
            hocr_word_at("B21", 0, 520, 40, 15),
            hocr_word_at("B22", 100, 520, 40, 15),
            hocr_word_at("B23", 200, 520, 40, 15),
        ];

        let built = PaddleOcrBackend::build_ocr_tables_from_words(&words);

        assert_eq!(
            built.tables.len(),
            1,
            "the 3x2 grid should be detected as exactly one table"
        );
        let table = &built.tables[0];
        assert_eq!(
            table.bounding_box,
            Some(crate::types::extraction::BoundingBox {
                x0: 0.0,
                y0: 500.0,
                x1: 240.0,
                y1: 535.0,
            }),
            "bounding_box must be derived from the region's word extents, not left None"
        );
    }

    /// The labels of a cover page sit at scattered positions. The grid passes the structural
    /// validator, so only the shape rule keeps it out of the tables.
    #[test]
    #[cfg(feature = "pdf")]
    fn scattered_cover_labels_stay_text_not_a_table() {
        let words = hocr_words_from(&[
            ("HARBOR", 100, 500, 120, 20),
            ("CITY", 400, 500, 80, 20),
            ("Annual", 100, 540, 100, 20),
            ("Review", 400, 540, 100, 20),
            ("Seventh", 400, 580, 100, 20),
            ("Edition", 520, 580, 100, 20),
            ("Prepared", 100, 620, 100, 20),
            ("for", 210, 620, 40, 20),
            ("the", 260, 620, 40, 20),
            ("council", 310, 620, 90, 20),
            ("Office", 100, 660, 80, 20),
            ("of", 190, 660, 30, 20),
            ("Planning", 240, 660, 100, 20),
            ("Spring", 100, 700, 80, 20),
            ("Volume", 200, 700, 90, 20),
            ("Two", 310, 700, 50, 20),
        ]);
        let region = crate::table_core::cluster_words_into_table_regions(&words)
            .into_iter()
            .next()
            .expect("the labels form one candidate region");
        let cells = reconstruct_table(&region, TABLE_COLUMN_ALIGNMENT_THRESHOLD_PX, 0.5);
        let accepted = crate::pdf::table_reconstruct::post_process_table(cells, false, false)
            .expect("the structural validator accepts the staircase, so the shape rule is the only gate");
        assert!(accepted.len() >= 4, "the staircase keeps one row per label");

        let built = PaddleOcrBackend::build_ocr_tables_from_words(&words);

        assert!(built.tables.is_empty(), "scattered labels are text, not a table");
        assert_eq!(
            built.rejected_candidates, 1,
            "the shape rule counts the rejected candidate"
        );
    }

    /// A candidate that the shape rule rejects claims no line of the page document, so every line
    /// of the cover stays in the page text. ~keep
    #[test]
    #[cfg(feature = "pdf")]
    fn lines_of_a_rejected_candidate_stay_in_the_page_document() {
        let words = hocr_words_from(&[
            ("HARBOR", 100, 500, 120, 20),
            ("CITY", 400, 500, 80, 20),
            ("Annual", 100, 540, 100, 20),
            ("Review", 400, 540, 100, 20),
            ("Seventh", 400, 580, 100, 20),
            ("Edition", 520, 580, 100, 20),
            ("Prepared", 100, 620, 100, 20),
            ("for", 210, 620, 40, 20),
            ("the", 260, 620, 40, 20),
            ("council", 310, 620, 90, 20),
            ("Office", 100, 660, 80, 20),
            ("of", 190, 660, 30, 20),
            ("Planning", 240, 660, 100, 20),
            ("Spring", 100, 700, 80, 20),
            ("Volume", 200, 700, 90, 20),
            ("Two", 310, 700, 50, 20),
        ]);
        let built = PaddleOcrBackend::build_ocr_tables_from_words(&words);
        assert!(built.tables.is_empty(), "the cover is text, not a table");
        assert_eq!(
            built.rejected_candidates, 1,
            "the cover must reach the rule as a candidate"
        );

        let lines = [
            ("HARBOR CITY", 100, 500, 380),
            ("Annual Review", 100, 540, 400),
            ("Seventh Edition", 400, 580, 220),
            ("Prepared for the council", 100, 620, 300),
            ("Office of Planning", 100, 660, 240),
            ("Spring Volume Two", 100, 700, 260),
        ];
        let elements: Vec<OcrElement> = lines
            .iter()
            .map(|(text, left, top, width)| paddle_element_at(text, OcrElementLevel::Line, *left, *top, *width))
            .collect();

        let doc = PaddleOcrBackend::build_ocr_document(&elements, &built.tables);

        let texts: Vec<&str> = doc.elements.iter().map(|element| element.text.as_str()).collect();
        let expected: Vec<&str> = lines.iter().map(|line| line.0).collect();
        assert_eq!(texts, expected);
    }

    #[test]
    fn region_limit_warning_reports_the_omitted_count() {
        assert!(PaddleOcrBackend::region_limit_warning(0).is_none());

        let warning = PaddleOcrBackend::region_limit_warning(3).expect("omitted regions must be reported");
        assert_eq!(warning.source, "paddle-ocr-region-limit");
        assert_eq!(
            warning.message,
            "PaddleOCR omitted 3 low-scoring text region(s) over the per-page region limit"
        );
    }

    #[test]
    fn table_rejection_warning_reports_structurally_rejected_candidates() {
        assert!(PaddleOcrBackend::table_rejection_warning(0).is_none());

        let warning = PaddleOcrBackend::table_rejection_warning(2).expect("rejected candidates must be reported");
        assert_eq!(warning.source, "paddle-ocr-table-detection");
        assert_eq!(
            warning.message,
            "PaddleOCR rejected 2 table candidate region(s) during structural validation"
        );
    }

    fn paddle_element_at(text: &str, level: OcrElementLevel, left: u32, top: u32, width: u32) -> OcrElement {
        OcrElement::new(
            text,
            crate::types::OcrBoundingGeometry::Rectangle {
                left,
                top,
                width,
                height: 15,
            },
            crate::types::OcrConfidence::from_paddle(0.9, 0.9),
        )
        .with_level(level)
    }

    /// The lines a detected table carries must not also stay in the page document (#1571), or the
    /// standalone-image route renders every row twice: once per line, then as the table.
    #[test]
    fn build_ocr_document_drops_lines_a_detected_table_carries() {
        let rows = [
            ("Energy", "186", "372"),
            ("Fat", "1,5", "3,0"),
            ("Protein", "3,0", "6,0"),
            ("Salt", "0,1", "0,2"),
        ];
        let mut lines = vec![paddle_element_at("Nutrition facts", OcrElementLevel::Line, 0, 0, 150)];
        let mut words = vec![
            paddle_element_at("Nutrition", OcrElementLevel::Word, 0, 0, 90),
            paddle_element_at("facts", OcrElementLevel::Word, 100, 0, 50),
        ];
        for (row, (label, per_100, per_serving)) in rows.iter().enumerate() {
            let top = 200 + row as u32 * 25;
            let line = format!("{label} {per_100} {per_serving}");
            lines.push(paddle_element_at(&line, OcrElementLevel::Line, 0, top, 340));
            words.push(paddle_element_at(label, OcrElementLevel::Word, 0, top, 80));
            words.push(paddle_element_at(per_100, OcrElementLevel::Word, 200, top, 40));
            words.push(paddle_element_at(per_serving, OcrElementLevel::Word, 300, top, 40));
        }
        let table_elements = lines.iter().chain(&words).cloned().collect::<Vec<_>>();
        let built = PaddleOcrBackend::build_ocr_tables_from_words(&elements_to_hocr_words(&table_elements, 0.3));
        assert_eq!(
            built.tables.len(),
            1,
            "the nutrition grid must be detected as one table"
        );

        let doc = PaddleOcrBackend::build_ocr_document(&lines, &built.tables);

        let texts: Vec<&str> = doc.elements.iter().map(|element| element.text.as_str()).collect();
        assert_eq!(texts, ["Nutrition facts"], "only the line outside the table may remain");
    }

    /// Two tables stacked vertically with a large blank gap between them must become two
    /// separate regions, not one region spanning both.
    ///
    /// Without the fix, paddle's table path called `reconstruct_table` once over every
    /// table-confidence word on the whole page (`table_count` hardcoded to at most 1), so the
    /// words from both tables below would be reconstructed together, and this test's row-count
    /// assertion on the *first* region would fail (it would see all 8 words merged into one
    /// region with 4 rows instead of two 2-row regions).
    #[test]
    fn cluster_words_into_table_regions_splits_two_vertically_separated_tables() {
        let words = vec![
            // Table 1: 2 rows x 2 cols, rows at y=0 and y=20, height 15.
            hocr_word_at("A1", 0, 0, 40, 15),
            hocr_word_at("B1", 100, 0, 40, 15),
            hocr_word_at("A2", 0, 20, 40, 15),
            hocr_word_at("B2", 100, 20, 40, 15),
            // Large vertical gap (well beyond 3x avg word height of 15).
            hocr_word_at("C1", 0, 500, 40, 15),
            hocr_word_at("D1", 100, 500, 40, 15),
            hocr_word_at("C2", 0, 520, 40, 15),
            hocr_word_at("D2", 100, 520, 40, 15),
        ];

        let regions = crate::table_core::cluster_words_into_table_regions(&words);

        assert_eq!(regions.len(), 2, "a wide vertical gap must split into two regions");
        assert_eq!(regions[0].len(), 4, "first region should contain only table 1's words");
        assert_eq!(regions[1].len(), 4, "second region should contain only table 2's words");
    }

    /// Two sub-tables placed side by side, sharing the same row y-positions, must land in a
    /// *single* region (and therefore a single reconstructed table spanning both), because
    /// there is no vertical gap between them for the region split to key off of. This is the
    /// newspaper-stock-table shape from `test_documents/images_extra/ocr_image.tiff`.
    ///
    /// Without the fix (whole-page `reconstruct_table` call, no clustering at all) this case
    /// happened to already work by accident, since one big call also keeps them together — the
    /// case that actually distinguishes "region clustering exists" is the vertically-separated
    /// test above. This test guards against a *wrong* clustering fix that keys off horizontal
    /// position (which would wrongly split side-by-side tables into two regions and defeat the
    /// merged-shared-row reconstruction).
    #[test]
    fn cluster_words_into_table_regions_keeps_side_by_side_tables_in_one_region() {
        let words = vec![
            // Left sub-table columns at x=0, x=60. Right sub-table columns at x=300, x=360.
            hocr_word_at("L1", 0, 0, 40, 15),
            hocr_word_at("L2", 60, 0, 40, 15),
            hocr_word_at("R1", 300, 0, 40, 15),
            hocr_word_at("R2", 360, 0, 40, 15),
            hocr_word_at("L3", 0, 20, 40, 15),
            hocr_word_at("L4", 60, 20, 40, 15),
            hocr_word_at("R3", 300, 20, 40, 15),
            hocr_word_at("R4", 360, 20, 40, 15),
        ];

        let regions = crate::table_core::cluster_words_into_table_regions(&words);

        assert_eq!(
            regions.len(),
            1,
            "side-by-side sub-tables sharing rows must stay in one region"
        );
        assert_eq!(regions[0].len(), 8);
    }

    /// End-to-end reconstruction over the side-by-side case: `reconstruct_table` must detect
    /// all four columns (two per sub-table) and both shared rows, producing one merged table
    /// rather than dropping either sub-table's columns.
    #[test]
    fn reconstruct_table_merges_side_by_side_subtables_onto_shared_rows() {
        let words = vec![
            hocr_word_at("L1", 0, 0, 40, 15),
            hocr_word_at("L2", 60, 0, 40, 15),
            hocr_word_at("R1", 300, 0, 40, 15),
            hocr_word_at("R2", 360, 0, 40, 15),
            hocr_word_at("L3", 0, 20, 40, 15),
            hocr_word_at("L4", 60, 20, 40, 15),
            hocr_word_at("R3", 300, 20, 40, 15),
            hocr_word_at("R4", 360, 20, 40, 15),
        ];

        let regions = crate::table_core::cluster_words_into_table_regions(&words);
        assert_eq!(regions.len(), 1);

        let cells = reconstruct_table(&regions[0], 20, 0.5);
        assert_eq!(cells.len(), 2, "both shared rows should be reconstructed");
        assert_eq!(
            cells[0].len(),
            4,
            "all four columns from both sub-tables should be detected"
        );
    }

    /// A page-scale defect test: two real tables of *differing* shapes (2 cols vs 3 cols), far
    /// apart vertically, plus a small cluster of stray words below the noise threshold. This
    /// exercises the whole loop the fix adds in `process_image` (region splitting + per-region
    /// `MIN_TABLE_CANDIDATE_WORDS` filtering), not just the clustering helper in isolation.
    ///
    /// Without the fix, all three clusters' words would be fed through one whole-page
    /// `reconstruct_table` call and reported as `table_count == 1` with row/col counts describing
    /// a single nonsensical merged grid, rather than 2 real tables and the stray cluster dropped.
    #[test]
    fn table_region_pipeline_reports_two_tables_of_differing_shape_and_drops_noise() {
        let mut words = vec![
            // Table A: 3 rows x 2 cols (6 words, exactly at MIN_TABLE_CANDIDATE_WORDS so it
            // survives the noise gate).
            hocr_word_at("A11", 0, 0, 40, 15),
            hocr_word_at("A12", 100, 0, 40, 15),
            hocr_word_at("A21", 0, 20, 40, 15),
            hocr_word_at("A22", 100, 20, 40, 15),
            hocr_word_at("A31", 0, 40, 40, 15),
            hocr_word_at("A32", 100, 40, 40, 15),
        ];
        // Table B: 2 rows x 3 cols, far below table A.
        words.extend([
            hocr_word_at("B11", 0, 500, 40, 15),
            hocr_word_at("B12", 100, 500, 40, 15),
            hocr_word_at("B13", 200, 500, 40, 15),
            hocr_word_at("B21", 0, 520, 40, 15),
            hocr_word_at("B22", 100, 520, 40, 15),
            hocr_word_at("B23", 200, 520, 40, 15),
        ]);
        // Stray noise cluster: only 2 words, far below both tables, must be dropped by the
        // MIN_TABLE_CANDIDATE_WORDS gate.
        words.extend([
            hocr_word_at("N1", 0, 1000, 40, 15),
            hocr_word_at("N2", 100, 1000, 40, 15),
        ]);

        let mut reconstructed_tables: Vec<Vec<Vec<String>>> = Vec::new();
        for region_words in crate::table_core::cluster_words_into_table_regions(&words) {
            if region_words.len() < crate::table_core::MIN_TABLE_CANDIDATE_WORDS {
                continue;
            }
            let cells = reconstruct_table(&region_words, 20, 0.5);
            if cells.is_empty() || cells[0].is_empty() {
                continue;
            }
            reconstructed_tables.push(cells);
        }

        assert_eq!(
            reconstructed_tables.len(),
            2,
            "exactly two tables should survive: A and B, with the stray pair dropped"
        );
        assert_eq!(reconstructed_tables[0].len(), 3, "table A should have 3 rows");
        assert_eq!(reconstructed_tables[0][0].len(), 2, "table A should have 2 columns");
        assert_eq!(reconstructed_tables[1].len(), 2, "table B should have 2 rows");
        assert_eq!(reconstructed_tables[1][0].len(), 3, "table B should have 3 columns");
    }

    /// Real (text, left, top, width, height) word geometry captured from PaddleOCR word-level
    /// output on page 1 of `test_documents/pdf_scanned/ordinance_2197_scanned.pdf` (a 16-page
    /// municipal ordinance with zero real tables; see
    /// `test_documents/ground_truth/pdf/ordinance_2197.txt`, which has zero pipe rows). All 355
    /// words recognised on the page are included: unfiltered, they cluster into one region (no
    /// gap in a page of continuous body text exceeds the region-split threshold) and
    /// `reconstruct_table` fabricates a 24-row x 36-column grid from it (measured directly from
    /// this fixture), because ordinary paragraph prose has no genuine repeated column structure --
    /// each line's word x-positions rarely coincide with any other line's under the paddle table
    /// path's 20px column threshold.
    #[cfg(feature = "pdf")]
    const PROSE_PAGE_WORDS: &[(&str, u32, u32, u32, u32)] = &[
        ("district", 260, 134, 40, 75),
        ("zonn", 373, 134, 41, 60),
        ("zoning", 403, 134, 39, 70),
        ("comprehensive", 748, 134, 40, 156),
        ("located", 460, 136, 41, 73),
        ("hereby", 547, 136, 42, 67),
        ("and", 839, 136, 31, 38),
        ("SOUTHEAST", 1296, 136, 41, 154),
        ("ordinance:", 175, 137, 33, 109),
        ("Texas.", 347, 137, 34, 67),
        ("Development", 1150, 137, 45, 137),
        ("Parkway", 1181, 137, 40, 86),
        ("AN", 1412, 137, 44, 39),
        ("requested", 865, 138, 33, 93),
        ("public", 953, 138, 33, 66),
        ("City", 1065, 138, 41, 41),
        ("land", 1212, 138, 39, 44),
        ("PLAN", 1326, 138, 41, 65),
        ("A", 430, 141, 41, 12),
        ("THEREFORE:", 725, 141, 33, 152),
        ("PROVIDING", 1385, 142, 40, 143),
        ("DISTRICT", 1357, 144, 39, 120),
        ("attached", 430, 161, 41, 81),
        ("ORDINANCE", 1411, 188, 45, 150),
        ("located", 1212, 190, 39, 70),
        ("Council,", 1065, 194, 41, 82),
        ("dsrt", 373, 209, 41, 74),
        ("hearing", 953, 209, 33, 72),
        ("Se", 285, 210, 44, 26),
        ("declared", 546, 211, 42, 87),
        ("Section1.That", 576, 211, 40, 173),
        ("classification.", 257, 212, 42, 140),
        ("at", 460, 212, 41, 19),
        ("Section", 489, 212, 41, 80),
        ("e,", 977, 214, 44, 39),
        ("Section", 201, 216, 40, 72),
        ("district", 403, 219, 39, 70),
        ("WHEREAS,", 1096, 219, 41, 122),
        ("WHEREAS,", 779, 220, 41, 121),
        ("WHEREAS,", 1239, 221, 41, 123),
        ("WHEREAS,", 1007, 222, 45, 122),
        ("WHEREAS,", 891, 225, 45, 124),
        ("FOR", 1326, 228, 41, 52),
        ("and", 1181, 238, 40, 32),
        ("the", 460, 240, 41, 25),
        ("zoning", 865, 242, 33, 66),
        ("hereto", 430, 257, 41, 60),
        ("n", 977, 258, 44, 17),
        ("on", 285, 268, 44, 19),
        ("southeast", 460, 274, 41, 96),
        ("within", 1211, 274, 40, 64),
        ("TO", 1357, 274, 39, 29),
        ("recommending", 1064, 277, 42, 152),
        ("classifcaon", 372, 284, 42, 135),
        ("(PD)", 1150, 284, 44, 48),
        ("Creek", 1180, 284, 41, 60),
        ("h", 977, 287, 44, 18),
        ("on", 953, 292, 33, 22),
        ("4.", 201, 296, 40, 18),
        ("3.That", 285, 298, 44, 78),
        ("classification", 402, 298, 40, 129),
        ("APPROXIMATELY", 1325, 298, 42, 223),
        ("true", 545, 300, 42, 39),
        ("CORNER", 1296, 300, 41, 106),
        ("2.", 489, 301, 41, 19),
        ("FOR", 1384, 302, 41, 50),
        ("plan", 748, 304, 40, 47),
        ("PLANNED", 1356, 313, 40, 120),
        ("change", 865, 319, 33, 66),
        ("such", 953, 320, 33, 44),
        ("and", 430, 325, 41, 32),
        ("That", 201, 329, 40, 45),
        ("That", 489, 335, 41, 46),
        ("District", 1149, 335, 45, 78),
        ("me", 976, 339, 44, 25),
        ("the", 1211, 339, 39, 31),
        ("the", 1007, 347, 44, 34),
        ("and", 545, 348, 41, 39),
        ("the", 1096, 349, 41, 33),
        ("the", 778, 350, 42, 33),
        ("OF", 1411, 350, 44, 32),
        ("the", 1239, 351, 41, 27),
        ("the", 891, 358, 45, 36),
        ("Bend", 1180, 359, 41, 45),
        ("and", 747, 365, 40, 33),
        ("incorporated", 429, 366, 42, 128),
        ("corner", 460, 372, 41, 67),
        ("requested", 953, 375, 33, 94),
        ("A", 1384, 376, 40, 16),
        ("the", 284, 379, 45, 33),
        ("BE", 662, 379, 41, 31),
        ("the", 200, 382, 41, 32),
        ("nd", 976, 383, 44, 25),
        ("City", 1211, 385, 39, 37),
        ("current", 1238, 386, 42, 74),
        ("THE", 1411, 387, 44, 54),
        ("OF", 637, 389, 33, 32),
        ("the", 489, 390, 41, 33),
        ("City", 1095, 390, 41, 40),
        ("City", 1007, 391, 44, 42),
        ("the", 576, 393, 40, 24),
        ("correct.", 544, 395, 42, 80),
        ("and", 865, 396, 33, 33),
        ("City", 778, 398, 41, 39),
        ("City", 891, 403, 44, 42),
        ("now", 747, 412, 40, 40),
        ("IT", 662, 413, 41, 31),
        ("OF", 1296, 416, 41, 31),
        ("CHANGE", 1384, 416, 40, 103),
        ("Drive,", 1180, 419, 40, 66),
        ("m", 976, 420, 44, 17),
        ("following", 200, 422, 40, 99),
        ("City's", 284, 423, 44, 48),
        ("Final", 1149, 423, 44, 48),
        ("THE", 637, 427, 33, 49),
        ("zoning", 489, 431, 41, 67),
        ("of", 1211, 431, 39, 24),
        ("facts", 575, 433, 41, 46),
        ("nder", 372, 434, 41, 47),
        ("approval", 1064, 437, 41, 88),
        ("Planning", 1095, 438, 41, 88),
        ("the", 865, 440, 33, 27),
        ("of", 459, 441, 41, 18),
        ("Planning", 1006, 442, 45, 86),
        ("to", 402, 443, 40, 18),
        ("DEVELOPMENT", 1355, 443, 40, 198),
        ("CITY", 1411, 446, 44, 61),
        ("ORDAINED", 661, 447, 42, 133),
        ("Council", 777, 453, 42, 80),
        ("Planning", 890, 454, 45, 88),
        ("LAKE", 1295, 457, 41, 65),
        ("Sugar", 1211, 463, 39, 57),
        ("e", 976, 464, 44, 17),
        ("property", 1238, 468, 41, 81),
        ("Lake", 459, 469, 41, 45),
        ("deems", 747, 473, 40, 67),
        ("Planned", 402, 475, 39, 78),
        ("same", 865, 478, 33, 49),
        ("zoning", 953, 480, 33, 60),
        ("official", 284, 482, 44, 70),
        ("the", 372, 482, 41, 33),
        ("Development", 1147, 482, 45, 129),
        ("and", 575, 488, 41, 31),
        ("CITY", 637, 488, 33, 60),
        ("be", 1180, 494, 40, 18),
        ("herein", 429, 502, 41, 60),
        ("ORDINANCE", 1474, 502, 32, 148),
        ("district", 488, 506, 42, 74),
        ("n", 975, 508, 45, 18),
        ("COUNCIL", 1410, 519, 45, 113),
        ("rezoned", 1179, 521, 41, 80),
        ("comprehensive", 371, 523, 41, 149),
        ("Pointe", 459, 524, 41, 60),
        ("recitations", 575, 528, 40, 108),
        ("Land", 1210, 528, 39, 51),
        ("POINTE", 1295, 532, 41, 93),
        ("0.7906", 1325, 532, 41, 79),
        ("is", 865, 533, 33, 22),
        ("of", 1064, 533, 40, 19),
        ("and", 1094, 534, 42, 40),
        ("Exhibits", 199, 536, 41, 85),
        ("ae", 975, 537, 44, 47),
        ("and", 1006, 538, 44, 34),
        ("finds", 777, 542, 41, 46),
        ("OF", 1383, 543, 40, 29),
        ("it", 747, 547, 39, 20),
        ("change;", 953, 551, 33, 78),
        ("owner", 1237, 557, 42, 61),
        ("OF", 637, 559, 33, 33),
        ("and", 890, 559, 44, 36),
        ("herein", 865, 560, 33, 61),
        ("the", 1063, 560, 41, 32),
        ("zoning", 283, 563, 45, 63),
        ("Development", 401, 569, 40, 131),
        ("by", 429, 571, 41, 25),
        ("appropriate", 746, 580, 40, 114),
        ("classification", 488, 582, 41, 136),
        ("Zoning", 1005, 582, 45, 71),
        ("Zoning", 1094, 582, 41, 67),
        ("(the", 1210, 587, 39, 37),
        ("BY", 661, 591, 41, 30),
        ("Parkway", 459, 592, 41, 87),
        ("rezoning", 1063, 594, 41, 87),
        ("ZONING", 1383, 596, 40, 96),
        ("SUGAR", 637, 598, 33, 82),
        ("that", 777, 604, 41, 39),
        ("Zoning", 889, 604, 45, 73),
        ("reference,", 429, 605, 41, 100),
        ("from", 1179, 616, 41, 46),
        ("Plan;", 1147, 621, 44, 48),
        ("has", 1237, 625, 41, 34),
        ("ACRES", 1325, 627, 40, 85),
        ("are", 199, 629, 40, 31),
        ("THE", 661, 632, 41, 51),
        ("incorporated", 865, 632, 33, 126),
        ("c", 975, 633, 44, 18),
        ("and", 953, 634, 33, 39),
        ("PARKWAY", 1295, 635, 41, 126),
        ("map", 283, 636, 44, 41),
        ("\"City\"),", 1210, 639, 39, 76),
        ("set", 574, 644, 41, 33),
        ("OF", 1410, 644, 44, 33),
        ("(PD)", 1355, 645, 39, 55),
        ("the", 776, 652, 42, 32),
        ("NO.", 1474, 661, 32, 47),
        ("Commission", 1004, 663, 45, 123),
        ("Commission", 1093, 665, 42, 121),
        ("requested", 1236, 667, 42, 95),
        ("attached", 198, 669, 41, 85),
        ("que", 974, 677, 45, 62),
        ("Business", 1178, 677, 41, 88),
        ("zoning", 370, 679, 42, 68),
        ("forth", 574, 679, 41, 53),
        ("and", 1147, 679, 44, 34),
        ("be", 283, 680, 44, 27),
        ("THE", 1409, 681, 45, 54),
        ("Commission", 888, 686, 45, 127),
        ("and", 459, 688, 40, 31),
        ("request;", 1063, 689, 40, 87),
        ("LAND,", 637, 691, 33, 82),
        ("CITY", 660, 693, 42, 58),
        ("zoning", 776, 693, 41, 66),
        ("is", 429, 707, 41, 26),
        ("to", 746, 707, 40, 20),
        ("FROM", 1382, 709, 41, 70),
        ("2197", 1474, 709, 32, 53),
        ("amended", 282, 710, 45, 92),
        ("DISTRICT", 1354, 710, 40, 114),
        ("(PD)", 401, 715, 40, 46),
        ("at", 1209, 723, 40, 18),
        ("of", 488, 726, 41, 19),
        ("Creek", 459, 729, 40, 52),
        ("OF", 1325, 730, 40, 30),
        ("changed", 428, 734, 42, 87),
        ("in", 574, 740, 41, 19),
        ("CITY", 1409, 740, 44, 62),
        ("make", 746, 747, 39, 52),
        ("ordiance", 370, 748, 41, 101),
        ("the", 1209, 750, 39, 30),
        ("by", 974, 751, 44, 31),
        ("approximately", 487, 753, 42, 143),
        ("COUNCIL", 660, 761, 41, 113),
        ("and", 865, 764, 33, 38),
        ("the", 574, 768, 41, 32),
        ("hereto", 198, 769, 40, 58),
        ("request", 775, 769, 42, 80),
        ("that", 1236, 769, 41, 41),
        ("AND", 1294, 771, 42, 51),
        ("TEXAS:", 637, 774, 33, 93),
        ("District", 401, 775, 40, 74),
        ("LAND", 1324, 776, 41, 72),
        ("and", 1063, 777, 40, 39),
        ("Office", 1178, 780, 41, 61),
        ("l", 974, 781, 44, 17),
        ("Southeast", 1209, 789, 39, 96),
        ("forwarded", 1093, 795, 41, 101),
        ("Bend", 458, 796, 41, 46),
        ("and", 1004, 796, 44, 34),
        ("to", 282, 805, 44, 19),
        ("preamble", 573, 809, 42, 88),
        ("approximately", 1235, 810, 42, 150),
        ("BUSINESS", 1381, 810, 41, 116),
        ("such", 746, 813, 39, 46),
        ("made", 865, 813, 33, 49),
        ("OF", 1409, 814, 44, 32),
        ("recommended", 887, 823, 45, 142),
        ("from", 428, 830, 41, 39),
        ("an", 974, 832, 44, 25),
        ("CREEK", 1294, 833, 41, 85),
        ("FINAL", 1354, 833, 39, 75),
        ("reflect", 282, 835, 44, 63),
        ("the", 1003, 840, 45, 34),
        ("and", 198, 842, 40, 32),
        ("(B-O)", 1178, 850, 41, 60),
        ("SUGAR", 1408, 850, 45, 91),
        ("Drive,", 458, 851, 41, 59),
        ("of", 370, 857, 41, 19),
        ("complies", 775, 858, 41, 87),
        ("Final", 400, 863, 40, 52),
        ("a", 865, 868, 33, 11),
        ("LOCATED", 1324, 871, 41, 118),
        ("zoning", 745, 872, 40, 72),
        ("the", 370, 877, 41, 33),
        ("City", 1003, 884, 44, 42),
        ("Business", 428, 885, 41, 93),
        ("incorporated", 197, 888, 41, 125),
        ("part", 865, 890, 33, 38),
        ("corner", 1208, 893, 40, 63),
        ("pable", 973, 898, 45, 84),
        ("this", 281, 901, 45, 41),
        ("0.7906", 487, 904, 41, 67),
        ("its", 1093, 905, 41, 25),
        ("of", 573, 906, 41, 26),
        ("Cty", 369, 918, 42, 40),
        ("described", 458, 918, 40, 93),
        ("District", 1177, 919, 41, 74),
        ("Development", 400, 924, 40, 134),
        ("DEVELOPMENT", 1353, 924, 40, 193),
        ("BEND", 1294, 928, 41, 65),
        ("of", 865, 934, 33, 22),
        ("Council", 1002, 935, 45, 79),
        ("final", 1092, 939, 42, 46),
        ("the", 573, 941, 41, 26),
        ("change", 281, 945, 44, 71),
        ("LAND,", 1408, 946, 44, 84),
        ("OFFICE", 1381, 950, 40, 89),
        ("change;", 745, 957, 39, 80),
        ("with", 774, 960, 42, 46),
        ("this", 865, 961, 33, 38),
        ("0.7906", 1235, 961, 41, 68),
        ("of", 1208, 964, 39, 25),
        ("of", 369, 966, 41, 20),
        ("granting", 886, 975, 45, 81),
        ("ordinance", 573, 976, 41, 102),
        ("rezoneord", 78, 982, 33, 56),
        ("Office", 428, 987, 41, 59),
        ("acres", 487, 987, 41, 46),
        ("Sugar", 369, 993, 41, 54),
        ("3/16/20", 69, 994, 23, 44),
        ("r", 973, 994, 44, 17),
        ("report", 1092, 994, 41, 60),
        ("Lake", 1208, 997, 39, 44),
        ("to", 1177, 1002, 41, 18),
        ("DRIVE.", 1294, 1003, 41, 92),
        ("ordinance;", 865, 1005, 33, 110),
        ("in", 458, 1012, 40, 25),
        ("AT", 1324, 1012, 40, 31),
        ("the", 774, 1015, 41, 25),
        ("have", 1002, 1016, 44, 49),
        ("in", 281, 1019, 44, 19),
        ("into", 197, 1022, 40, 38),
        ("TEXAS,", 1408, 1034, 44, 89),
        ("Planned", 1177, 1037, 41, 74),
        ("acres", 1235, 1037, 41, 54),
        ("of", 487, 1041, 41, 26),
        ("Exhibit", 458, 1045, 40, 73),
        ("zoning", 281, 1048, 44, 71),
        ("NOW,", 745, 1049, 39, 73),
        ("Land,", 369, 1055, 41, 60),
        ("(B-O)", 428, 1055, 41, 60),
        ("to", 1092, 1055, 41, 26),
        ("Pointe", 1208, 1055, 39, 64),
        ("City's", 774, 1056, 41, 67),
        ("(B-O)", 1381, 1056, 40, 63),
        ("THE", 1324, 1066, 40, 51),
        ("e,", 973, 1067, 44, 39),
        ("land", 487, 1069, 41, 46),
        ("Plan", 400, 1073, 40, 40),
        ("such", 886, 1074, 45, 44),
        ("this", 197, 1075, 40, 38),
        ("each", 1002, 1075, 44, 42),
        ("are", 573, 1088, 41, 32),
        ("the", 1092, 1090, 41, 32),
        ("of", 1235, 1098, 41, 27),
        ("a", 973, 1105, 44, 17),
    ];

    /// Real (text, left, top, width, height) word geometry captured from PaddleOCR word-level
    /// output on `test_documents/images_extra/ocr_image.tiff` (a scanned newspaper stock table;
    /// see `test_documents/ground_truth/tiff/image_tiff.md`, 16 rows x 10 cols, 154 non-empty
    /// cells, dense and numeric) -- the cleanest genuine-table fixture available. All 215
    /// recognised words are included so the two side-by-side sub-tables reconstruct with their
    /// real column/row structure intact.
    #[cfg(feature = "pdf")]
    const DENSE_TABLE_WORDS: &[(&str, u32, u32, u32, u32)] = &[
        ("Nasdaq", 48, 72, 185, 84),
        ("&", 251, 74, 36, 83),
        ("AMEX", 305, 75, 159, 84),
        ("Stocks", 44, 152, 52, 32),
        ("in", 102, 153, 20, 32),
        ("bold", 128, 153, 37, 33),
        ("rose", 171, 154, 37, 33),
        ("or", 214, 155, 15, 32),
        ("fell", 230, 156, 37, 32),
        ("5%", 267, 156, 22, 33),
        ("or", 295, 157, 21, 32),
        ("more", 322, 158, 43, 32),
        ("USA", 78, 194, 40, 32),
        ("Track", 136, 188, 44, 34),
        ("your", 192, 189, 39, 34),
        ("investments", 237, 190, 111, 35),
        ("with", 360, 193, 38, 33),
        ("our", 404, 194, 26, 33),
        ("continuously", 442, 195, 113, 34),
        ("TODAY", 48, 218, 73, 29),
        ("updated", 135, 215, 73, 33),
        ("stocks.", 215, 216, 63, 33),
        ("Visit", 285, 217, 41, 33),
        ("us", 333, 218, 14, 32),
        ("on", 360, 218, 14, 33),
        ("the", 387, 219, 24, 32),
        ("web", 424, 220, 30, 32),
        ("at", 467, 220, 14, 32),
        (".com", 70, 235, 51, 30),
        ("money.usatoday.com", 137, 238, 197, 37),
        ("52-week", 41, 272, 48, 19),
        ("52-week", 335, 273, 50, 26),
        ("High", 42, 286, 28, 20),
        ("Low", 96, 287, 26, 20),
        ("Stock", 137, 287, 33, 20),
        ("Last", 233, 285, 29, 27),
        ("Change", 267, 287, 41, 28),
        ("High", 338, 293, 24, 18),
        ("Low", 388, 293, 30, 19),
        ("Stock", 433, 294, 30, 18),
        ("Last", 528, 293, 26, 24),
        ("Change", 562, 294, 41, 24),
        ("45.71", 343, 321, 31, 19),
        ("32.50", 386, 322, 33, 19),
        ("Biomet", 429, 319, 51, 25),
        ("36.71", 526, 324, 32, 19),
        ("-0.42", 569, 321, 38, 25),
        ("2.76", 348, 335, 26, 19),
        ("1.20", 392, 336, 25, 19),
        ("Biomira", 428, 334, 61, 25),
        ("BloScrip", 430, 349, 57, 25),
        ("1.46", 534, 341, 23, 15),
        ("+0.03", 571, 340, 33, 18),
        ("9.07", 348, 350, 26, 19),
        ("5.13", 391, 351, 26, 19),
        ("8.05", 533, 355, 26, 16),
        ("+0.34", 567, 352, 39, 22),
        ("9.19", 54, 365, 24, 18),
        ("6.89", 97, 366, 23, 18),
        ("ABX", 136, 363, 29, 24),
        ("Air", 170, 365, 25, 24),
        ("n", 197, 366, 9, 23),
        ("7.52", 234, 365, 27, 23),
        ("-0.10", 272, 366, 38, 24),
        ("68.88", 342, 365, 29, 18),
        ("50.65", 385, 366, 29, 18),
        ("212.25", 334, 376, 37, 24),
        ("131.03", 379, 377, 38, 24),
        ("Biosite", 431, 367, 47, 18),
        ("50.05", 528, 368, 27, 18),
        ("BiotechT", 429, 378, 57, 25),
        ("-4.57", 571, 369, 33, 18),
        ("33.25", 46, 379, 32, 19),
        ("12.40", 89, 380, 33, 19),
        ("ACMoore", 137, 380, 60, 21),
        ("13.58", 232, 383, 28, 19),
        ("-1.57", 272, 384, 36, 19),
        ("204.66", 518, 382, 37, 19),
        ("BirchMt", 428, 393, 58, 25),
        ("gn", 489, 395, 16, 23),
        ("-0.84", 566, 384, 38, 18),
        ("31.38", 48, 394, 30, 18),
        ("13.51", 92, 395, 27, 18),
        ("ADA-ES", 135, 395, 62, 21),
        ("20.96", 231, 398, 31, 19),
        ("+3.16", 275, 399, 33, 18),
        ("8.50", 347, 394, 24, 18),
        ("1.40", 390, 395, 28, 18),
        ("ADC", 136, 407, 28, 24),
        ("Tel", 170, 408, 20, 24),
        ("rs", 193, 409, 16, 23),
        ("Bickbaud", 428, 407, 68, 25),
        ("6.52", 530, 398, 26, 19),
        ("-0.45", 569, 398, 35, 19),
        ("27.14", 48, 409, 30, 18),
        ("12.88", 89, 409, 31, 19),
        ("23.21", 230, 412, 33, 19),
        ("+0.13", 272, 413, 36, 19),
        ("18.21", 341, 408, 32, 19),
        ("10.73", 384, 409, 32, 19),
        ("17.90", 524, 412, 31, 19),
        ("+0.70", 568, 412, 35, 19),
        ("30.40", 45, 424, 33, 19),
        ("16.70", 91, 425, 31, 18),
        ("ADECP", 134, 422, 53, 25),
        ("27.32", 230, 427, 32, 19),
        ("+0.73", 272, 428, 36, 19),
        ("52.73", 341, 425, 31, 16),
        ("13.86", 383, 424, 33, 19),
        ("BluCoat", 428, 422, 57, 25),
        ("AFC", 135, 436, 29, 24),
        ("Ent", 169, 438, 25, 23),
        ("s", 196, 439, 9, 22),
        ("BlueNile", 427, 436, 63, 25),
        ("41.29", 524, 427, 33, 19),
        ("+1.30", 567, 428, 33, 18),
        ("16.45", 46, 438, 32, 19),
        ("10.47", 89, 440, 29, 18),
        ("15.40", 230, 442, 31, 18),
        ("-0.14", 275, 443, 33, 18),
        ("44.35", 343, 440, 29, 15),
        ("24.15", 384, 438, 32, 19),
        ("BobEvn", 426, 451, 57, 25),
        ("40.30", 526, 443, 28, 15),
        ("-1.10", 570, 443, 33, 18),
        ("8.37", 54, 453, 22, 19),
        ("4.50", 95, 454, 25, 19),
        ("ASE", 136, 454, 25, 21),
        ("Tst", 172, 454, 18, 21),
        ("7.76", 235, 456, 27, 19),
        ("+0.40", 272, 457, 35, 19),
        ("26.45", 340, 453, 33, 19),
        ("19.91", 384, 453, 32, 19),
        ("22.99", 523, 456, 33, 19),
        ("19.25", 46, 468, 31, 18),
        ("12.75", 90, 469, 31, 18),
        ("ASM", 134, 466, 29, 24),
        ("Intl", 169, 467, 29, 25),
        ("17.65", 229, 473, 32, 15),
        ("-0.03", 272, 472, 36, 19),
        ("15.94", 340, 469, 32, 15),
        ("6.12", 390, 470, 23, 15),
        ("Bodisen", 429, 466, 49, 25),
        ("n", 486, 469, 7, 23),
        ("Bookham", 429, 480, 60, 25),
        ("15.45", 524, 471, 31, 19),
        ("ASML", 134, 481, 40, 24),
        ("HId", 180, 483, 24, 23),
        ("+0.45", 566, 472, 33, 18),
        ("20.92", 45, 482, 32, 19),
        ("13.94", 87, 483, 32, 19),
        ("21.24", 228, 486, 30, 18),
        ("+0.46", 271, 486, 36, 19),
        ("6.21", 348, 482, 22, 19),
        ("1.56", 388, 482, 27, 19),
        ("5.94", 532, 485, 21, 19),
        ("+0.06", 567, 486, 36, 19),
        ("27.38", 44, 497, 32, 19),
        ("16.39", 87, 498, 31, 19),
        ("ASV", 134, 496, 23, 24),
        ("Inc", 164, 497, 24, 24),
        ("5", 190, 498, 9, 23),
        ("26.76", 228, 501, 30, 18),
        ("+0.14", 273, 501, 31, 19),
        ("11.80", 339, 496, 32, 19),
        ("4.99", 391, 499, 21, 16),
        ("Borland", 428, 497, 54, 21),
        ("10.47", 86, 509, 36, 23),
        ("BostPrv", 428, 509, 57, 25),
        ("6.68", 529, 500, 26, 19),
        ("ATI", 136, 510, 23, 24),
        ("Tech", 167, 511, 27, 24),
        ("31.90", 339, 510, 31, 19),
        ("+0.14", 568, 501, 33, 18),
        ("19.82", 44, 511, 32, 19),
        ("17.89", 227, 516, 32, 17),
        ("+0.68", 270, 516, 37, 18),
        ("21.10", 384, 512, 30, 18),
        ("BttmlnT", 428, 524, 55, 25),
        ("31.18", 522, 515, 35, 18),
        ("ATMI", 133, 525, 40, 24),
        ("Inc", 175, 526, 24, 24),
        ("-0.07", 567, 516, 35, 17),
        ("33.62", 44, 526, 32, 19),
        ("20.53", 87, 527, 32, 19),
        ("29.95", 228, 530, 31, 19),
        ("+1.29", 272, 531, 33, 18),
        ("18.62", 339, 527, 31, 16),
        ("10.01", 382, 528, 30, 16),
        ("BrigExp", 428, 538, 55, 26),
        ("11.53", 522, 529, 35, 18),
        ("+0.20", 564, 530, 38, 18),
        ("39.20", 43, 541, 33, 18),
        ("16.76", 87, 542, 30, 18),
        ("ATP", 133, 542, 26, 20),
        ("O&G", 166, 542, 29, 20),
        ("38.40", 228, 545, 30, 18),
        ("-0.59", 272, 546, 32, 17),
        ("14.68", 338, 542, 32, 15),
        ("7.10", 388, 543, 23, 15),
        ("12.10", 522, 544, 30, 18),
        ("AVI", 135, 554, 25, 25),
        ("Bio", 163, 555, 25, 25),
        ("BrightHrz", 428, 554, 66, 24),
        ("s", 497, 556, 8, 22),
        ("-0.23", 567, 545, 35, 17),
        ("4.24", 49, 556, 26, 19),
        ("1.99", 92, 556, 26, 19),
        ("3.62", 233, 560, 26, 19),
        ("-0.02", 269, 560, 36, 19),
        ("46.72", 338, 555, 32, 19),
        ("26.65", 383, 556, 30, 18),
        ("38.90", 522, 558, 32, 19),
        ("-0.80", 565, 559, 36, 19),
        ("20\u{2013}55", 338, 570, 30, 10),
    ];

    #[cfg(feature = "pdf")]
    fn hocr_words_from(entries: &[(&str, u32, u32, u32, u32)]) -> Vec<crate::table_core::HocrWord> {
        entries
            .iter()
            .map(|&(text, left, top, width, height)| hocr_word_at(text, left, top, width, height))
            .collect()
    }

    /// Reproduces the table-detection loop `process_image` runs once `enable_table_detection`
    /// is on, including the `post_process_table` structural gate the fix adds. Kept separate
    /// from `process_image` itself so the discriminator can be exercised directly against real
    /// fixture geometry without spinning up a PaddleOCR engine.
    #[cfg(feature = "pdf")]
    fn detected_table_count(words: &[crate::table_core::HocrWord]) -> usize {
        let mut count = 0usize;
        for region_words in crate::table_core::cluster_words_into_table_regions(words) {
            if region_words.len() < crate::table_core::MIN_TABLE_CANDIDATE_WORDS {
                continue;
            }
            let cells = reconstruct_table(&region_words, TABLE_COLUMN_ALIGNMENT_THRESHOLD_PX, 0.5);
            if cells.is_empty() || cells[0].is_empty() {
                continue;
            }
            if crate::pdf::table_reconstruct::post_process_table(cells, false, false).is_some() {
                count += 1;
            }
        }
        count
    }

    /// Negative fixture: all 355 words of real ordinary paragraph prose (page 1 of
    /// `ordinance_2197_scanned.pdf`, which has zero tables) must not fabricate a table.
    ///
    /// Fails without the `post_process_table` gate: unfiltered, `cluster_words_into_table_regions`
    /// puts all 355 words in one region (no gap exceeds the region-split threshold on a page of
    /// continuous body text) and `reconstruct_table` manufactures a 24-row x 36-column grid from
    /// it (measured directly from this fixture) -- one fabricated table, not zero.
    #[test]
    #[cfg(feature = "pdf")]
    fn table_discriminator_rejects_real_prose_page() {
        let words = hocr_words_from(PROSE_PAGE_WORDS);

        // The raw pre-discriminator reconstruction is exactly the pathological shape the bug
        // report described (many columns, mostly-empty cells) -- confirming this fixture
        // reproduces the defect rather than accidentally sidestepping it.
        let regions = crate::table_core::cluster_words_into_table_regions(&words);
        assert_eq!(
            regions.len(),
            1,
            "a page of continuous prose has no gap wide enough to split"
        );
        let raw = reconstruct_table(&regions[0], TABLE_COLUMN_ALIGNMENT_THRESHOLD_PX, 0.5);
        assert!(
            raw.first().is_some_and(|row| row.len() >= 20),
            "raw reconstruction should fabricate a wide grid from unaligned prose word x-positions, \
             got {} columns",
            raw.first().map_or(0, Vec::len)
        );

        assert_eq!(
            detected_table_count(&words),
            0,
            "post_process_table must reject the fabricated prose grid"
        );
    }

    /// Positive fixture: all 215 words of a real dense numeric newspaper stock table
    /// (`ocr_image.tiff`, ground truth 16 rows x 10 cols, 154 non-empty cells) must still be
    /// detected as a table once the discriminator is in place.
    #[test]
    #[cfg(feature = "pdf")]
    // Still ignored after the #688 cell-merge fix, but for a NARROWER reason than before.
    // That fix (merging horizontally-adjacent words into cell tokens before column detection)
    // did unblock the tesseract path on this same document: 0 -> 24 pipe rows end to end, and
    // native-corpus table cell recall rose 19.3% -> 30.0% with precision 46.2% -> 49.5%.
    // It does NOT rescue this fixture, because these are paddle word boxes scored at
    // TABLE_COLUMN_ALIGNMENT_THRESHOLD_PX = 20, where tesseract's path uses
    // `table_column_threshold` = 50 and merges more aggressively.
    //
    // The remaining blocker is REGION ISOLATION, not the validator: all 215 words land in one
    // region (largest vertical gap on the page is 0, against a 3 x average-word-height
    // threshold), so the newspaper masthead and a prose sentence are reconstructed together
    // with the table. Measured separately on docling_scanned.pdf, where every region is a
    // whole page of prose and tables only appear once `--layout` supplies real table regions.
    #[ignore = "blocked on table-region isolation, not on the validator: all 215 words cluster \
               into one region so the masthead is reconstructed with the table. Un-ignore when \
               regions are isolated structurally (see #694) rather than by vertical gap."]
    fn table_discriminator_accepts_real_dense_numeric_table() {
        let words = hocr_words_from(DENSE_TABLE_WORDS);

        assert_eq!(
            detected_table_count(&words),
            1,
            "a genuine dense numeric table must survive post_process_table, not be silenced \
             along with the prose case"
        );
    }
}

//! Layout detection types and (when the layout-detection capability is enabled) inference
//! via RT-DETR and, on the ORT engine, YOLO/TATR/SLANeXT/PP-DocLayout-V3.
//!
//! The `types` submodule is always available under the `layout-types` feature (pure-Rust,
//! no ORT dependency). The inference submodules (`engine`, `models`, etc.) require the
//! layout-detection capability, available in two variants (mirrors `crate::doc_orientation`):
//! - `layout-detection` — ONNX Runtime. All models: RT-DETR, YOLO, TATR, SLANeXT,
//!   PP-DocLayout-V3, table classifier.
//! - `layout-tract` — pure-Rust `tract` engine (no-ORT targets, e.g. Android x86_64
//!   emulator). Only the engine-neutral models: RT-DETR (detection) and the table
//!   classifier (wired/wireless). Table STRUCTURE recognition (TATR, SLANeXT) and
//!   PP-DocLayout-V3 are ORT-only — see `crate::layout::session` and the `models`
//!   submodule doc comments for why — and simply do not compile under `layout-tract`.
//!
//! The `layout_detection` cfg (set by `build.rs`) is true whenever either variant is
//! active, so engine-neutral capability sites need not enumerate both. Consumer code
//! that only works on the ORT engine (table structure recognition, YOLO custom models)
//! still gates on the literal `layout-detection` feature.
//!
//! The ONNX/tract session is cached globally so that repeated extractions (e.g. batch
//! processing) pay model-load cost only once.

/// Layout detection result types (pure-Rust, available under `layout-types`).
pub mod types;

#[cfg(layout_detection)]
/// High-level layout detection engine wrapping model loading and inference.
pub(crate) mod engine;
#[cfg(layout_detection)]
/// Error types for layout detection failures.
pub mod error;
#[cfg(layout_detection)]
pub(crate) mod inference_timings;
#[cfg(all(layout_detection, not(target_arch = "wasm32")))]
/// Model downloading and caching (Hugging Face Hub). Not available on `wasm32` — the JS
/// host supplies model bytes directly, see `crate::layout::engine::LayoutEngine::from_rtdetr_bytes`.
pub(crate) mod model_manager;
#[cfg(layout_detection)]
/// Model implementations for layout detection (RT-DETR, and ORT-only: YOLO, TATR, SLANeXT,
/// PP-DocLayout-V3, table classifier).
pub(crate) mod models;
#[cfg(layout_detection)]
/// Postprocessing heuristics for raw model detections. NMS (ORT-only, YOLO) lives under
/// `feature = "layout-detection"`; RT-DETR is NMS-free.
pub(crate) mod postprocessing;
#[cfg(layout_detection)]
/// Image preprocessing (resize, normalization) for layout model input. Letterbox
/// preprocessing (ORT-only, YOLO/YOLOX) lives under `feature = "layout-detection"`.
pub(crate) mod preprocessing;
#[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
/// Optional page rectification from PP-DocLayout-V4's predicted deformation.
pub(crate) mod rectify;
#[cfg(feature = "layout-detection")]
/// ONNX Runtime session creation and configuration helpers. ORT-only — used by the
/// bare-`ort::Session` models (YOLO, TATR, SLANeXT); the seam-based models (RT-DETR,
/// table classifier, PP-DocLayout-V3) go through `crate::inference` instead.
pub(crate) mod session;

pub use types::{BBox, DetectionResult, LayoutClass, LayoutDetection, PageDeformation, Point2D};

#[cfg(layout_detection)]
pub use engine::{CustomModelVariant, DetectTimings, LayoutEngine, LayoutEngineConfig, ModelBackend};
#[cfg(layout_detection)]
pub use error::LayoutError;
#[cfg(all(layout_detection, not(target_arch = "wasm32")))]
pub use model_manager::LayoutModelManager;
#[cfg(layout_detection)]
pub use models::rtdetr::RtDetrModel;
#[cfg(all(layout_detection, feature = "pdf"))]
pub use models::table_classifier::{TableClassifier, TableType};
#[cfg(feature = "layout-detection")]
pub use models::yolo::{YoloModel, YoloVariant};
#[cfg(layout_detection)]
pub use models::{LayoutModel, LayoutModelOutput};

#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
use std::ops::{Deref, DerefMut};
#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
use std::sync::{Condvar, Mutex, MutexGuard};

#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
use crate::core::config::layout::LayoutDetectionConfig;
#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
use crate::models::cache::{ModelCache, ModelLease};

/// Bound retained layout sessions by model size and primary-path concurrency.
///
/// Layout detection and the primary table-structure paths retain two sessions
/// for batch overlap. Large optional SLANet models also retain two sessions so
/// table pages overlap, and additional callers wait for an RAII lease to keep
/// RSS bounded.
#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
const LAYOUT_ENGINE_POOL_CAPACITY: usize = 2;
#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
pub(crate) const TATR_MODEL_POOL_CAPACITY: usize = 2;
#[cfg(all(feature = "layout-detection", feature = "pdf"))]
pub(crate) const SLANET_MODEL_POOL_CAPACITY: usize = 2;
#[cfg(all(feature = "layout-detection", feature = "pdf"))]
const TABLE_CLASSIFIER_POOL_CAPACITY: usize = 1;

/// Global cached layout engine.
///
/// Used by the image extractor (layout-detection + ocr/ocr-wasm) and the
/// PDF extractor (layout-detection + pdf).
#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
static CACHED_ENGINE: ModelCache<LayoutEngine> = ModelCache::with_capacity(LAYOUT_ENGINE_POOL_CAPACITY);

/// Global cached TATR table structure recognition model.
#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
static CACHED_TATR: ModelCache<ConfiguredModel<models::tatr::TatrModel>> =
    ModelCache::with_capacity(TATR_MODEL_POOL_CAPACITY);

#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
type ModelAccelerationKey = Option<crate::core::config::acceleration::AccelerationConfig>;

#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
#[derive(Clone, PartialEq)]
struct ModelSessionKey {
    acceleration: ModelAccelerationKey,
    /// Intra-op threads the session was built with, or 0 when it runs on the shared ONNX Runtime
    /// pool, where the budget is ignored and so cannot tell two sessions apart. Without that
    /// pool (`sceptre-ocr-ort` supplies its own environment) each session owns its threads, so a
    /// pooled session built for another budget must not be handed out.
    threads: usize,
}

#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
impl ModelSessionKey {
    fn new(acceleration: ModelAccelerationKey, thread_budget: usize) -> Self {
        Self {
            acceleration,
            threads: crate::inference::discovery::session_threads_key(thread_budget),
        }
    }
}

#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
pub(crate) struct ConfiguredModel<T> {
    session_key: ModelSessionKey,
    model: T,
}

#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
impl<T> ConfiguredModel<T> {
    fn matches_session(&self, session_key: &ModelSessionKey) -> bool {
        self.session_key == *session_key
    }
}

#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
impl<T> Deref for ConfiguredModel<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        &self.model
    }
}

#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
impl<T> DerefMut for ConfiguredModel<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.model
    }
}

#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
pub(crate) type TatrLease = ModelLease<'static, ConfiguredModel<models::tatr::TatrModel>>;
#[cfg(all(feature = "layout-detection", feature = "pdf"))]
pub(crate) type SlanetLease = ModelLease<'static, ConfiguredModel<models::slanet::SlanetModel>>;
#[cfg(all(feature = "layout-detection", feature = "pdf"))]
pub(crate) type TableClassifierLease = ModelLease<'static, ConfiguredModel<models::table_classifier::TableClassifier>>;

#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
#[derive(Clone, Copy)]
enum AvailabilityState {
    Unknown,
    Loading,
    Available,
    Failed,
}

#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
struct Availability {
    owner_pid: u32,
    state: AvailabilityState,
}

#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
struct ModelAvailability {
    state: Mutex<Availability>,
    changed: Condvar,
}

#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
struct AvailabilityAttempt<'a> {
    availability: &'a ModelAvailability,
    completed: bool,
}

#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
impl ModelAvailability {
    const fn new() -> Self {
        Self {
            state: Mutex::new(Availability {
                owner_pid: 0,
                state: AvailabilityState::Unknown,
            }),
            changed: Condvar::new(),
        }
    }

    fn lock_state(&self) -> MutexGuard<'_, Availability> {
        self.lock_state_for_pid(crate::fork_safety::current_pid())
    }

    fn lock_state_for_pid(&self, pid: u32) -> MutexGuard<'_, Availability> {
        let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.owner_pid != pid {
            state.owner_pid = pid;
            // A parent fork during a load leaves `Loading` set with no thread in the child to
            // finish it; retry in the child instead of waiting on the parent's dead Condvar.
            if matches!(state.state, AvailabilityState::Loading) {
                state.state = AvailabilityState::Unknown;
            }
        }
        state
    }

    fn begin_default_attempt(&self) -> Option<AvailabilityAttempt<'_>> {
        let mut state = self.lock_state();
        loop {
            match state.state {
                AvailabilityState::Unknown => {
                    state.state = AvailabilityState::Loading;
                    return Some(AvailabilityAttempt {
                        availability: self,
                        completed: false,
                    });
                }
                AvailabilityState::Loading => {
                    state = self
                        .changed
                        .wait(state)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
                AvailabilityState::Available => {
                    return Some(AvailabilityAttempt {
                        availability: self,
                        completed: false,
                    });
                }
                AvailabilityState::Failed => return None,
            }
        }
    }

    fn record_default_result(&self, succeeded: bool) -> bool {
        let mut state = self.lock_state();
        match (state.state, succeeded) {
            (AvailabilityState::Available, _) | (AvailabilityState::Failed, _) => false,
            (_, true) => {
                state.state = AvailabilityState::Available;
                self.changed.notify_all();
                false
            }
            (AvailabilityState::Unknown | AvailabilityState::Loading, false) => {
                state.state = AvailabilityState::Failed;
                self.changed.notify_all();
                true
            }
        }
    }

    fn abandon_default_attempt(&self) {
        let mut state = self.lock_state();
        if matches!(state.state, AvailabilityState::Loading) {
            state.state = AvailabilityState::Unknown;
            self.changed.notify_all();
        }
    }

    #[cfg(feature = "pdf")]
    fn settled(&self) -> Option<bool> {
        match self.lock_state().state {
            AvailabilityState::Available => Some(true),
            AvailabilityState::Failed => Some(false),
            AvailabilityState::Unknown | AvailabilityState::Loading => None,
        }
    }
}

#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
impl AvailabilityAttempt<'_> {
    fn finish(mut self, succeeded: bool) -> bool {
        self.completed = true;
        self.availability.record_default_result(succeeded)
    }

    /// Give the attempt up without a verdict: a `Loading` state returns to `Unknown` so a later
    /// request retries, and waiters are woken.
    fn abandon(mut self) {
        self.completed = true;
        self.availability.abandon_default_attempt();
    }
}

#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
impl Drop for AvailabilityAttempt<'_> {
    fn drop(&mut self) {
        if !self.completed {
            self.availability.record_default_result(false);
        }
    }
}

#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
fn begin_model_attempt<'a>(
    availability: &'a ModelAvailability,
    acceleration: &ModelAccelerationKey,
) -> Option<Option<AvailabilityAttempt<'a>>> {
    if acceleration.is_some() {
        Some(None)
    } else {
        availability.begin_default_attempt().map(Some)
    }
}

#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
fn finish_model_attempt(attempt: Option<AvailabilityAttempt<'_>>, succeeded: bool) -> bool {
    match attempt {
        Some(attempt) => attempt.finish(succeeded),
        None => !succeeded,
    }
}

#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
/// Settle an attempt after a failed pool checkout or load. A pool-wait timeout says nothing about
/// the model, so the attempt is abandoned and the default path stays retryable; any other error is
/// a load failure and settles it as unavailable. Returns whether the caller should log the failure.
fn finish_failed_model_attempt(attempt: Option<AvailabilityAttempt<'_>>, error: &LayoutError) -> bool {
    if matches!(error, LayoutError::PoolTimeout { .. }) {
        if let Some(attempt) = attempt {
            attempt.abandon();
        }
        tracing::warn!("timed out waiting for a pooled layout model, will retry on the next request: {error}");
        return false;
    }
    finish_model_attempt(attempt, false)
}

#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
static TATR_AVAILABILITY: ModelAvailability = ModelAvailability::new();

/// Map the user-facing model selection to the engine backend.
#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
pub(crate) fn backend_for_model(model: crate::core::config::layout::LayoutDetectionModel) -> ModelBackend {
    use crate::core::config::layout::LayoutDetectionModel;
    match model {
        LayoutDetectionModel::RtDetr => ModelBackend::RtDetr,
        LayoutDetectionModel::PpDocLayoutV3 => ModelBackend::PpDocLayoutV3,
        LayoutDetectionModel::PpDocLayoutV4 => ModelBackend::PpDocLayoutV4,
    }
}

/// Convert a [`LayoutDetectionConfig`] into a [`LayoutEngineConfig`].
#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
pub(crate) fn config_from_extraction(layout_config: &LayoutDetectionConfig) -> LayoutEngineConfig {
    LayoutEngineConfig {
        backend: backend_for_model(layout_config.model),
        confidence_threshold: layout_config.confidence_threshold,
        apply_heuristics: layout_config.apply_heuristics,
        cache_dir: None,
        acceleration: layout_config.acceleration.clone(),
    }
}

/// Take the cached layout engine, or create a new one if the cache is empty.
///
/// The caller owns the engine for the duration of its work and should
/// return it via [`return_engine`] when done. This avoids holding the
/// global mutex during inference.
#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
pub(crate) fn take_or_create_engine(
    layout_config: &LayoutDetectionConfig,
    thread_budget: usize,
) -> Result<ModelLease<'static, LayoutEngine>, LayoutError> {
    let desired_config = config_from_extraction(layout_config);
    let create_config = desired_config.clone();
    let thread_budget = thread_budget.max(1);
    let engine = CACHED_ENGINE.take_or_create_matching(
        |engine| engine.matches_config(&desired_config, thread_budget),
        || {
            crate::inference::discovery::ensure_ort_available();
            LayoutEngine::from_config_with_thread_budget(create_config, thread_budget)
        },
        LayoutError::pool_wait_timeout,
    )?;
    tracing::debug!(layout_model = engine.model_name(), "layout engine acquired");
    Ok(engine)
}

/// Return a layout engine to the global cache for reuse by future extractions.
#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
pub(crate) fn return_engine(engine: ModelLease<'static, LayoutEngine>) {
    drop(engine);
}

/// Take the cached TATR model, or create a new one if the cache is empty.
///
/// Returns `None` if the model cannot be loaded. A failed default-acceleration
/// load is cached to avoid repeated download attempts. Explicit acceleration
/// configurations remain retryable and log each construction failure.
#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
pub(crate) fn take_or_create_tatr(
    accel: Option<&crate::core::config::acceleration::AccelerationConfig>,
    thread_budget: usize,
) -> Option<TatrLease> {
    // Under the shared ONNX Runtime pool the budget is not part of the key (see
    // `ModelSessionKey::threads`), so a pooled session is reusable at any budget. ~keep
    let session_key = ModelSessionKey::new(accel.cloned(), thread_budget);
    let attempt = begin_model_attempt(&TATR_AVAILABILITY, &session_key.acceleration)?;

    let create_key = session_key.clone();
    let result = CACHED_TATR.take_or_create_matching(
        |model| model.matches_session(&session_key),
        || {
            crate::inference::discovery::ensure_ort_available();
            let manager = LayoutModelManager::new(None);
            let model_path = manager.ensure_tatr_model()?;
            let model = models::tatr::TatrModel::from_file(
                &model_path.to_string_lossy(),
                create_key.acceleration.as_ref(),
                thread_budget.max(1),
            )?;
            // Keyed after the build: the first model creates the environment that decides whether
            // the budget matters. ~keep
            Ok::<_, LayoutError>(ConfiguredModel {
                session_key: ModelSessionKey::new(create_key.acceleration, thread_budget),
                model,
            })
        },
        LayoutError::pool_wait_timeout,
    );

    match result {
        Ok(model) => {
            finish_model_attempt(attempt, true);
            Some(model)
        }
        Err(e) => {
            if finish_failed_model_attempt(attempt, &e) {
                tracing::warn!("TATR table structure model unavailable, table structure recognition disabled: {e}");
            }
            None
        }
    }
}

/// Return a TATR model to the global cache for reuse.
#[cfg(all(feature = "layout-detection", feature = "pdf"))]
pub(crate) fn return_tatr(model: TatrLease) {
    drop(model);
}

/// Global cached SLANeXT wired model.
#[cfg(all(feature = "layout-detection", feature = "pdf"))]
static CACHED_SLANET_WIRED: ModelCache<ConfiguredModel<models::slanet::SlanetModel>> =
    ModelCache::with_capacity(SLANET_MODEL_POOL_CAPACITY);

/// Global cached SLANeXT wireless model.
#[cfg(all(feature = "layout-detection", feature = "pdf"))]
static CACHED_SLANET_WIRELESS: ModelCache<ConfiguredModel<models::slanet::SlanetModel>> =
    ModelCache::with_capacity(SLANET_MODEL_POOL_CAPACITY);

/// Global cached SLANet-plus model.
#[cfg(all(feature = "layout-detection", feature = "pdf"))]
static CACHED_SLANET_PLUS: ModelCache<ConfiguredModel<models::slanet::SlanetModel>> =
    ModelCache::with_capacity(SLANET_MODEL_POOL_CAPACITY);

/// Global cached table classifier model.
#[cfg(all(feature = "layout-detection", feature = "pdf"))]
static CACHED_TABLE_CLASSIFIER: ModelCache<ConfiguredModel<models::table_classifier::TableClassifier>> =
    ModelCache::with_capacity(TABLE_CLASSIFIER_POOL_CAPACITY);

/// Tracks default-acceleration availability independently per SLANeXT variant.
#[cfg(all(feature = "layout-detection", feature = "pdf"))]
static SLANET_WIRED_AVAILABILITY: ModelAvailability = ModelAvailability::new();
#[cfg(all(feature = "layout-detection", feature = "pdf"))]
static SLANET_WIRELESS_AVAILABILITY: ModelAvailability = ModelAvailability::new();
#[cfg(all(feature = "layout-detection", feature = "pdf"))]
static SLANET_PLUS_AVAILABILITY: ModelAvailability = ModelAvailability::new();
#[cfg(all(feature = "layout-detection", feature = "pdf"))]
static TABLE_CLASSIFIER_AVAILABILITY: ModelAvailability = ModelAvailability::new();

/// Take a cached SLANeXT model for the given variant, or create a new one.
#[cfg(all(feature = "layout-detection", feature = "pdf"))]
pub(crate) fn take_or_create_slanet(
    variant: &str,
    accel: Option<&crate::core::config::acceleration::AccelerationConfig>,
    thread_budget: usize,
) -> Option<SlanetLease> {
    let (cache, availability) = match variant {
        "slanet_wired" => (&CACHED_SLANET_WIRED, &SLANET_WIRED_AVAILABILITY),
        "slanet_wireless" => (&CACHED_SLANET_WIRELESS, &SLANET_WIRELESS_AVAILABILITY),
        "slanet_plus" => (&CACHED_SLANET_PLUS, &SLANET_PLUS_AVAILABILITY),
        _ => return None,
    };

    // Under the shared ONNX Runtime pool the budget is not part of the key (see
    // `ModelSessionKey::threads`), so a pooled session is reusable at any budget. ~keep
    let session_key = ModelSessionKey::new(accel.cloned(), thread_budget);
    let attempt = begin_model_attempt(availability, &session_key.acceleration)?;

    let create_key = session_key.clone();
    let result = cache.take_or_create_matching(
        |model| model.matches_session(&session_key),
        || {
            crate::inference::discovery::ensure_ort_available();
            let manager = LayoutModelManager::new(None);
            let model_path = manager.ensure_slanet_model(variant)?;
            let model = models::slanet::SlanetModel::from_file(
                &model_path.to_string_lossy(),
                create_key.acceleration.as_ref(),
                thread_budget.max(1),
            )?;
            // Keyed after the build: the first model creates the environment that decides whether
            // the budget matters. ~keep
            Ok::<_, LayoutError>(ConfiguredModel {
                session_key: ModelSessionKey::new(create_key.acceleration, thread_budget),
                model,
            })
        },
        LayoutError::pool_wait_timeout,
    );

    match result {
        Ok(model) => {
            finish_model_attempt(attempt, true);
            Some(model)
        }
        Err(e) => {
            if finish_failed_model_attempt(attempt, &e) {
                tracing::warn!(variant, "SLANeXT model unavailable: {e}");
            }
            None
        }
    }
}

/// ~keep The processing warning for a document whose layout pass found table regions while the table model
/// is not available. `source` names the extraction path that skipped table recognition. Also keeps
/// the document out of the extraction cache.
#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
pub(crate) fn table_model_unavailable_warning(
    source: &'static str,
    model_name: &str,
    accel: Option<&crate::core::config::acceleration::AccelerationConfig>,
) -> crate::types::ProcessingWarning {
    crate::core::extractor::cacheability::block_publication_after_untyped_stage_failure();
    let mut message = format!(
        "layout detection found table regions but the {model_name} table model is not available; \
         table structure recognition was skipped; check that the model is downloaded"
    );
    if let Some(note) = crate::inference::discovery::explicit_provider_note(accel) {
        message.push_str("; ");
        message.push_str(&note);
    }
    crate::types::ProcessingWarning {
        source: std::borrow::Cow::Borrowed(source),
        message: std::borrow::Cow::Owned(message),
    }
}

/// Returns `true` if the TATR table structure model is loadable.
///
/// On first call, attempts to load TATR using default acceleration. Subsequent
/// calls return the settled default-acceleration result. This makes the check a
/// safe fail-fast guard before code paths that would otherwise perform the first
/// model load.
#[cfg(all(feature = "layout-detection", feature = "pdf"))]
pub(crate) fn is_tatr_available(
    acceleration: Option<&crate::core::config::acceleration::AccelerationConfig>,
    thread_budget: usize,
) -> bool {
    if acceleration.is_none()
        && let Some(result) = TATR_AVAILABILITY.settled()
    {
        return result;
    }
    if let Some(model) = take_or_create_tatr(acceleration, thread_budget) {
        return_tatr(model);
        true
    } else {
        false
    }
}

/// Returns `true` if the selected SLANeXT variant and acceleration are loadable.
///
/// The caller supplies the exact variant used by inference; explicit acceleration
/// checks bypass the default-path negative cache.
#[cfg(all(feature = "layout-detection", feature = "pdf"))]
pub(crate) fn is_slanet_available(
    variant: &str,
    acceleration: Option<&crate::core::config::acceleration::AccelerationConfig>,
    thread_budget: usize,
) -> bool {
    take_or_create_slanet(variant, acceleration, thread_budget).is_some()
}

/// Take a cached table classifier, or create a new one.
#[cfg(all(feature = "layout-detection", feature = "pdf"))]
pub(crate) fn take_or_create_table_classifier(
    accel: Option<&crate::core::config::acceleration::AccelerationConfig>,
    thread_budget: usize,
) -> Option<TableClassifierLease> {
    // Under the shared ONNX Runtime pool the budget is not part of the key (see
    // `ModelSessionKey::threads`), so a pooled session is reusable at any budget. ~keep
    let session_key = ModelSessionKey::new(accel.cloned(), thread_budget);
    let attempt = begin_model_attempt(&TABLE_CLASSIFIER_AVAILABILITY, &session_key.acceleration)?;

    let create_key = session_key.clone();
    let result = CACHED_TABLE_CLASSIFIER.take_or_create_matching(
        |model| model.matches_session(&session_key),
        || {
            crate::inference::discovery::ensure_ort_available();
            let manager = LayoutModelManager::new(None);
            let model_path = manager.ensure_table_classifier()?;
            let model = models::table_classifier::TableClassifier::from_file_with_thread_budget(
                &model_path.to_string_lossy(),
                create_key.acceleration.as_ref(),
                thread_budget.max(1),
            )?;
            // Keyed after the build: the first model creates the environment that decides whether
            // the budget matters. ~keep
            Ok::<_, LayoutError>(ConfiguredModel {
                session_key: ModelSessionKey::new(create_key.acceleration, thread_budget),
                model,
            })
        },
        LayoutError::pool_wait_timeout,
    );

    match result {
        Ok(model) => {
            finish_model_attempt(attempt, true);
            Some(model)
        }
        Err(e) => {
            if finish_failed_model_attempt(attempt, &e) {
                tracing::warn!("Table classifier unavailable: {e}");
            }
            None
        }
    }
}

#[cfg(all(test, feature = "layout-detection", feature = "pdf"))]
static TEST_SLANET_POOL: ModelCache<ConfiguredModel<models::slanet::SlanetModel>> = ModelCache::with_capacity(16);
#[cfg(all(test, feature = "layout-detection", feature = "pdf"))]
static TEST_TABLE_CLASSIFIER_POOL: ModelCache<ConfiguredModel<models::table_classifier::TableClassifier>> =
    ModelCache::with_capacity(16);

/// A loaded SLANeXT lease backed by a stub that recognizes no cells, for pipeline tests.
#[cfg(all(test, feature = "layout-detection", feature = "pdf"))]
pub(crate) fn test_slanet_lease() -> SlanetLease {
    let cache: &'static _ = &TEST_SLANET_POOL;
    cache
        .take_or_create(|| {
            Ok::<_, ()>(ConfiguredModel {
                session_key: ModelSessionKey::new(None, 1),
                model: models::slanet::SlanetModel::stub(),
            })
        })
        .expect("stub SLANeXT lease")
}

/// A loaded table-classifier lease backed by a stub, for pipeline tests.
#[cfg(all(test, feature = "layout-detection", feature = "pdf"))]
pub(crate) fn test_table_classifier_lease() -> TableClassifierLease {
    let cache: &'static _ = &TEST_TABLE_CLASSIFIER_POOL;
    cache
        .take_or_create(|| {
            Ok::<_, ()>(ConfiguredModel {
                session_key: ModelSessionKey::new(None, 1),
                model: models::table_classifier::TableClassifier::stub(),
            })
        })
        .expect("stub table classifier lease")
}

#[cfg(all(
    test,
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
mod model_selection_tests {
    use super::*;
    use crate::core::config::layout::LayoutDetectionModel;

    #[test]
    fn default_config_selects_the_rtdetr_backend() {
        let engine_config = config_from_extraction(&LayoutDetectionConfig::default());
        assert_eq!(engine_config.backend, ModelBackend::RtDetr);
    }

    #[test]
    fn selected_model_reaches_the_engine_backend() {
        let layout = LayoutDetectionConfig {
            model: LayoutDetectionModel::PpDocLayoutV3,
            ..LayoutDetectionConfig::default()
        };
        assert_eq!(config_from_extraction(&layout).backend, ModelBackend::PpDocLayoutV3);
    }
}

#[cfg(all(test, feature = "layout-detection", feature = "pdf"))]
mod availability_tests {
    use super::*;
    use crate::core::config::acceleration::{AccelerationConfig, ExecutionProviderType};
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn the_table_model_warning_names_an_explicitly_requested_provider() {
        let cuda = AccelerationConfig {
            provider: ExecutionProviderType::Cuda,
            device_id: 0,
        };
        let plain = "layout detection found table regions but the TATR table model is not available; \
                     table structure recognition was skipped; check that the model is downloaded";
        assert_eq!(
            table_model_unavailable_warning("pdf_tables", "TATR", Some(&cuda)).message,
            format!("{plain}; the cuda execution provider was requested explicitly, so there was no CPU retry")
        );
        if std::env::var_os("XBERG_ORT_EP").is_none() {
            assert_eq!(
                table_model_unavailable_warning("pdf_tables", "TATR", None).message,
                plain
            );
        }
    }

    fn acceleration_key(device_id: u32) -> ModelAccelerationKey {
        Some(AccelerationConfig {
            provider: ExecutionProviderType::Cpu,
            device_id,
        })
    }

    #[test]
    fn later_failure_cannot_downgrade_success() {
        let availability = ModelAvailability::new();
        let succeeding = availability.begin_default_attempt().unwrap();
        succeeding.finish(true);

        let failing = availability.begin_default_attempt().unwrap();
        failing.finish(false);
        assert_eq!(availability.settled(), Some(true));
    }

    #[test]
    fn an_inherited_loading_state_is_retried_instead_of_waiting_forever() {
        let availability = ModelAvailability::new();
        {
            let parent_pid = crate::fork_safety::current_pid().wrapping_add(1);
            let mut state = availability.lock_state_for_pid(parent_pid);
            state.state = AvailabilityState::Loading;
        }
        let attempt = availability
            .begin_default_attempt()
            .expect("a child retries an inherited Loading state instead of waiting");
        attempt.finish(true);
        assert_eq!(availability.settled(), Some(true));
    }

    #[test]
    fn initial_default_load_is_single_flight() {
        let availability = Arc::new(ModelAvailability::new());
        let first = availability.begin_default_attempt().unwrap();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (finished_tx, finished_rx) = std::sync::mpsc::channel();
        let waiting_availability = Arc::clone(&availability);
        let waiter = std::thread::spawn(move || {
            started_tx.send(()).unwrap();
            let attempt = waiting_availability.begin_default_attempt().unwrap();
            attempt.finish(false);
            finished_tx.send(()).unwrap();
        });

        started_rx.recv().unwrap();
        assert!(matches!(
            finished_rx.recv_timeout(Duration::from_millis(20)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ));
        first.finish(true);
        finished_rx.recv().unwrap();
        waiter.join().unwrap();
        assert_eq!(availability.settled(), Some(true));
    }

    #[test]
    fn initial_failure_settles_default_path() {
        let availability = ModelAvailability::new();
        let attempt = availability.begin_default_attempt().unwrap();

        assert!(attempt.finish(false));
        assert_eq!(availability.settled(), Some(false));
        assert!(availability.begin_default_attempt().is_none());
    }

    #[test]
    fn pool_wait_timeout_leaves_the_default_path_retryable() {
        let availability = ModelAvailability::new();
        let attempt = availability.begin_default_attempt().unwrap();

        let timeout = LayoutError::pool_wait_timeout(std::time::Duration::from_secs(300));
        assert!(!finish_failed_model_attempt(Some(attempt), &timeout));
        assert_eq!(availability.settled(), None);

        let retry = availability
            .begin_default_attempt()
            .expect("a timed-out attempt is retryable");
        assert!(!retry.finish(true));
        assert_eq!(availability.settled(), Some(true));
    }

    #[test]
    fn load_failure_still_settles_the_default_path_as_failed() {
        let availability = ModelAvailability::new();
        let attempt = availability.begin_default_attempt().unwrap();

        let failure = LayoutError::Inference("broken".to_owned());
        assert!(finish_failed_model_attempt(Some(attempt), &failure));
        assert_eq!(availability.settled(), Some(false));
    }

    #[test]
    fn explicit_acceleration_is_not_negative_cached() {
        let availability = ModelAvailability::new();
        availability.begin_default_attempt().unwrap().finish(false);
        let explicit = acceleration_key(1);

        assert!(matches!(begin_model_attempt(&availability, &explicit), Some(None)));
        assert!(matches!(begin_model_attempt(&availability, &explicit), Some(None)));
        assert!(!finish_model_attempt(None, true));
        assert!(finish_model_attempt(None, false));
    }

    fn session_key(acceleration: ModelAccelerationKey) -> ModelSessionKey {
        ModelSessionKey::new(acceleration, 1)
    }

    #[test]
    fn configured_model_pool_does_not_cross_acceleration_keys() {
        let cache = ModelCache::with_capacity(1);
        let cpu = session_key(acceleration_key(0));
        let other_device = session_key(acceleration_key(1));
        drop(
            cache
                .take_or_create(|| {
                    Ok::<_, ()>(ConfiguredModel {
                        session_key: cpu,
                        model: 1,
                    })
                })
                .unwrap(),
        );

        let lease = cache
            .take_or_create_matching(
                |model| model.matches_session(&other_device),
                || {
                    Ok::<_, ()>(ConfiguredModel {
                        session_key: other_device.clone(),
                        model: 2,
                    })
                },
                |_| (),
            )
            .unwrap();

        assert!(lease.matches_session(&other_device));
        assert_eq!(**lease, 2);
    }

    #[cfg(any(feature = "onnx-runtime", all(inference_ort, model_download, unix)))]
    #[test]
    fn configured_model_pool_is_shared_across_thread_budgets() {
        let name = "configured_model_pool_is_shared_across_thread_budgets";
        if crate::inference::discovery::test_ort_environment(name).is_none() {
            return;
        }
        // Under the shared ONNX Runtime pool the key carries no thread budget, so a session
        // built for one budget serves another instead of evicting and rebuilding it.
        // `sceptre-ocr-ort` supplies the environment, which has no shared pool. ~keep
        let shared = cfg!(not(feature = "sceptre-ocr-ort"));
        let cache = ModelCache::with_capacity(1);
        let stored = ModelSessionKey::new(acceleration_key(0), 1);
        let lookup = ModelSessionKey::new(acceleration_key(0), 8);
        assert_eq!(
            stored == lookup,
            shared,
            "sessions under the shared pool must share a key across thread budgets"
        );
        drop(
            cache
                .take_or_create(|| {
                    Ok::<_, ()>(ConfiguredModel {
                        session_key: stored.clone(),
                        model: 1,
                    })
                })
                .unwrap(),
        );

        let lease = cache
            .take_or_create_matching(
                |model| model.matches_session(&lookup),
                || {
                    Ok::<_, ()>(ConfiguredModel {
                        session_key: lookup.clone(),
                        model: 2,
                    })
                },
                |_| (),
            )
            .unwrap();

        assert!(lease.matches_session(&lookup));
        assert_eq!(
            **lease,
            if shared { 1 } else { 2 },
            "only a shared-pool session is reused across thread budgets"
        );
    }
}

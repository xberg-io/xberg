//! Pipeline initialization and setup logic.
//!
//! This module handles the initialization of features and processor cache
//! required for pipeline execution.

use crate::Result;
use crate::plugins::set::{PluginSet, default_plugin_set};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use super::cache::ProcessorCache;

#[cfg(test)]
static FORCED_BUILTIN_REGISTRATION_ERROR: RwLock<Option<String>> = RwLock::new(None);

/// The post-processor registration gate and snapshot cache of one [`PluginSet`].
pub(crate) struct ProcessorLifecycle {
    /// Whether the pipeline registers the built-ins lazily into this set. They register through the
    /// free functions, which act on the default set, so only that set may run the pass.
    registers_built_ins: bool,
    required: AtomicBool,
    /// ~keep Odd epochs bracket registry mutation; cache snapshots publish only across one unchanged
    /// even epoch, so public clear cannot expose its intentionally empty intermediate registry.
    epoch: AtomicU64,
    lock: Mutex<()>,
    /// ~keep A validated snapshot holds a lease through processor execution; lifecycle mutations
    /// fail as retryable while a lease is active, so shutdown never overlaps processing or blocks
    /// an async worker.
    active_snapshots: Arc<AtomicUsize>,
    suppressions: Mutex<HashSet<String>>,
    /// The outcome of the latest built-in post-processor registration pass, so callers can learn
    /// when registration was incomplete.
    error: RwLock<Option<String>>,
    pub(super) cache: parking_lot::RwLock<Option<ProcessorCache>>,
}

#[cfg(test)]
type InitializationHook = Box<dyn FnOnce() + Send>;
#[cfg(test)]
type InitializationRetryHook = Box<dyn FnMut() + Send>;
#[cfg(test)]
std::thread_local! {
    static BEFORE_REGISTRATION_CHECK_HOOK: std::cell::RefCell<Option<InitializationHook>> =
        std::cell::RefCell::new(None);
    static AFTER_FEATURE_INITIALIZATION_HOOK: std::cell::RefCell<Option<InitializationHook>> =
        std::cell::RefCell::new(None);
    static REGISTRATION_RETRY_HOOK: std::cell::RefCell<Option<InitializationRetryHook>> =
        std::cell::RefCell::new(None);
    static BEFORE_PROCESSOR_SNAPSHOT_HOOK: std::cell::RefCell<Option<InitializationHook>> =
        std::cell::RefCell::new(None);
    static BEFORE_BLOCKING_CACHE_INITIALIZATION_HOOK: std::cell::RefCell<Option<InitializationHook>> =
        std::cell::RefCell::new(None);
    static AFTER_PROCESSOR_SNAPSHOT_VALIDATED_HOOK: std::cell::RefCell<Option<InitializationHook>> =
        std::cell::RefCell::new(None);
    static AFTER_REGISTRATION_UPDATE_BEGAN_HOOK: std::cell::RefCell<Option<InitializationHook>> =
        std::cell::RefCell::new(None);
}

const REGISTRATION_UPDATE_BIT: u64 = 1;
const AUTOMATIC_POST_PROCESSOR_NAMES: &[&str] = &[
    "page-classification",
    "chunk-classification",
    "summarization",
    "translation",
    "captioning",
    "qr-codes",
    "ner",
    "redaction",
    "quality-processing",
    "keyword-extraction",
];

struct RegistrationUpdate<'a>(&'a AtomicU64);
struct ProcessorSnapshotLease(Arc<AtomicUsize>);

pub(super) struct ProcessorSnapshot {
    pub(super) early: std::sync::Arc<Vec<std::sync::Arc<dyn crate::plugins::PostProcessor>>>,
    pub(super) middle: std::sync::Arc<Vec<std::sync::Arc<dyn crate::plugins::PostProcessor>>>,
    pub(super) late: std::sync::Arc<Vec<std::sync::Arc<dyn crate::plugins::PostProcessor>>>,
    #[cfg(feature = "redaction")]
    builtin_redaction: Option<std::sync::Arc<dyn crate::plugins::PostProcessor>>,
    _lease: ProcessorSnapshotLease,
}

impl ProcessorSnapshot {
    pub(super) fn builtin_redaction(&self) -> Option<&std::sync::Arc<dyn crate::plugins::PostProcessor>> {
        #[cfg(feature = "redaction")]
        {
            self.builtin_redaction.as_ref()
        }
        #[cfg(not(feature = "redaction"))]
        {
            None
        }
    }
}

impl<'a> RegistrationUpdate<'a> {
    fn begin(epoch: &'a AtomicU64) -> Self {
        epoch.fetch_add(1, Ordering::SeqCst);
        Self(epoch)
    }
}

impl Drop for RegistrationUpdate<'_> {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

impl ProcessorSnapshotLease {
    fn acquire(active_snapshots: &Arc<AtomicUsize>) -> Self {
        active_snapshots.fetch_add(1, Ordering::SeqCst);
        Self(Arc::clone(active_snapshots))
    }
}

impl Drop for ProcessorSnapshotLease {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn registration_update_in_progress(epoch: u64) -> bool {
    epoch & REGISTRATION_UPDATE_BIT != 0
}

#[cfg(test)]
fn run_before_registration_check_hook() {
    let hook = BEFORE_REGISTRATION_CHECK_HOOK.with(|slot| slot.borrow_mut().take());
    if let Some(hook) = hook {
        hook();
    }
}

#[cfg(test)]
fn run_after_feature_initialization_hook() {
    let hook = AFTER_FEATURE_INITIALIZATION_HOOK.with(|slot| slot.borrow_mut().take());
    if let Some(hook) = hook {
        hook();
    }
}

#[cfg(test)]
fn run_registration_retry_hook() {
    REGISTRATION_RETRY_HOOK.with(|slot| {
        if let Some(hook) = slot.borrow_mut().as_mut() {
            hook();
        }
    });
}

#[cfg(test)]
fn run_before_processor_snapshot_hook() {
    let hook = BEFORE_PROCESSOR_SNAPSHOT_HOOK.with(|slot| slot.borrow_mut().take());
    if let Some(hook) = hook {
        hook();
    }
}

#[cfg(test)]
fn run_before_blocking_cache_initialization_hook() {
    let hook = BEFORE_BLOCKING_CACHE_INITIALIZATION_HOOK.with(|slot| slot.borrow_mut().take());
    if let Some(hook) = hook {
        hook();
    }
}

#[cfg(test)]
fn run_after_processor_snapshot_validated_hook() {
    let hook = AFTER_PROCESSOR_SNAPSHOT_VALIDATED_HOOK.with(|slot| slot.borrow_mut().take());
    if let Some(hook) = hook {
        hook();
    }
}

#[cfg(test)]
fn run_after_registration_update_began_hook() {
    let hook = AFTER_REGISTRATION_UPDATE_BEGAN_HOOK.with(|slot| slot.borrow_mut().take());
    if let Some(hook) = hook {
        hook();
    }
}

impl ProcessorLifecycle {
    pub(crate) fn new(registers_built_ins: bool) -> Self {
        Self {
            registers_built_ins,
            required: AtomicBool::new(registers_built_ins),
            epoch: AtomicU64::new(0),
            lock: Mutex::new(()),
            active_snapshots: Arc::new(AtomicUsize::new(0)),
            suppressions: Mutex::new(HashSet::new()),
            error: RwLock::new(None),
            cache: parking_lot::RwLock::new(None),
        }
    }

    fn wait_for_registration_update(&self) {
        let _registration_guard = self.lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    }

    fn with_registration_update<T>(&self, update: impl FnOnce() -> Result<T>) -> Result<T> {
        let _registration_guard = self.lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let _registration_update = RegistrationUpdate::begin(&self.epoch);
        // Read the lease count BEFORE the hook, not after. The hook is how a test learns this
        // mutation has started, and its only caller then releases the parked pipeline that holds
        // the lease. Loading afterwards let that release win the race under CI contention: the
        // mutation observed a count of 0 and succeeded, failing an assertion that it be rejected.
        // Sampling first fixes the outcome while the lease is still provably held. Production is
        // unaffected -- the hook compiles away outside `cfg(test)`. ~keep
        let registry_in_use = self.active_snapshots.load(Ordering::SeqCst) != 0;
        #[cfg(test)]
        run_after_registration_update_began_hook();
        if registry_in_use {
            return Err(crate::XbergError::RegistryBusy {
                registry: "post-processor",
            });
        }
        update()
    }

    pub(crate) fn with_builtin_registration_recovery<T>(&self, clear: impl FnOnce() -> Result<T>) -> Result<T> {
        self.with_registration_update(|| {
            self.suppressions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clear();
            self.required.store(self.registers_built_ins, Ordering::Release);
            clear()
        })
    }

    pub(crate) fn with_post_processor_suppressed<T>(
        &self,
        name: &str,
        remove: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        self.with_registration_update(|| {
            if AUTOMATIC_POST_PROCESSOR_NAMES.contains(&name) {
                self.suppressions
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .insert(name.to_string());
            }
            remove()
        })
    }

    pub(crate) fn with_post_processor_enabled<T>(&self, name: &str, register: impl FnOnce() -> Result<T>) -> Result<T> {
        self.with_registration_update(|| {
            let is_automatic = AUTOMATIC_POST_PROCESSOR_NAMES.contains(&name);
            let was_suppressed = self
                .suppressions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(name);
            let result = register();
            if result.is_err() && is_automatic {
                self.restore_registration_state_after_failure(name, was_suppressed);
            }
            result
        })
    }

    fn restore_registration_state_after_failure(&self, name: &str, was_suppressed: bool) {
        if was_suppressed {
            self.suppressions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(name.to_string());
        } else {
            self.required.store(self.registers_built_ins, Ordering::Release);
        }
    }

    /// Initialize feature-specific systems that may be needed during pipeline execution.
    fn initialize_features(&self) {
        #[cfg(test)]
        run_before_registration_check_hook();

        if !self.registers_built_ins || !self.required.load(Ordering::Acquire) {
            return;
        }

        let _registration_guard = self.lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if !self.required.load(Ordering::Acquire) {
            return;
        }

        let _registration_update = RegistrationUpdate::begin(&self.epoch);
        let mut failures = Vec::new();
        #[cfg(any(feature = "keywords-yake", feature = "keywords-rake"))]
        record_registration_result(
            &mut failures,
            "keyword-extraction",
            crate::keywords::ensure_initialized(),
        );
        record_registration_result(
            &mut failures,
            "quality-processing",
            register_quality_processor_if_missing(),
        );
        record_registration_result(
            &mut failures,
            "built-in post-processors",
            crate::plugins::processor::builtin::register_builtin(),
        );
        let registration_error = aggregate_registration_error(failures);
        let mut slot = self.error.write().unwrap_or_else(|poisoned| poisoned.into_inner());
        *slot = registration_error;
        let registration_complete = slot.is_none();
        drop(slot);
        self.required.store(!registration_complete, Ordering::Release);
    }

    /// Initialize the processor cache if not already initialized, or rebuild it if
    /// the post-processor registry has changed since it was last built.
    ///
    /// #215: the cache used to populate once on the first pipeline run and never
    /// again, so a post-processor registered (or removed) after that first run was
    /// silently invisible unless a caller happened to know about and call
    /// `clear_processor_cache()`. Comparing the registry's live generation against
    /// the generation recorded in the cached snapshot makes this self-correcting.
    fn initialize_processor_cache(&self, set: &PluginSet) -> Result<()> {
        loop {
            self.initialize_features();
            #[cfg(test)]
            run_after_feature_initialization_hook();
            let registration_epoch = self.epoch.load(Ordering::SeqCst);
            if !registration_update_in_progress(registration_epoch)
                && self.try_initialize_processor_cache(set, registration_epoch)?
            {
                return Ok(());
            }
            #[cfg(test)]
            run_registration_retry_hook();
            self.wait_for_registration_update();
        }
    }

    fn initialize_processor_stages(&self, set: &PluginSet) -> Result<ProcessorSnapshot> {
        loop {
            self.initialize_processor_cache(set)?;
            if let Some(stages) = self.try_get_processor_snapshot(set, false) {
                return Ok(stages);
            }
            self.wait_for_registration_update();
        }
    }

    fn try_initialize_processor_cache(&self, set: &PluginSet, registration_epoch: u64) -> Result<bool> {
        let processors = set.processors();
        let current_generation = processors.read().generation();
        if self.epoch.load(Ordering::SeqCst) != registration_epoch {
            return Ok(false);
        }

        let mut cache_lock = self.cache.write();
        let is_stale = cache_lock
            .as_ref()
            .is_some_and(|cache| cache.generation != current_generation);

        if cache_lock.is_none() || is_stale {
            let candidate = ProcessorCache::from_registry(&processors, registration_epoch)?;
            if self.epoch.load(Ordering::SeqCst) != registration_epoch {
                return Ok(false);
            }
            *cache_lock = Some(candidate);
        } else if let Some(cache) = cache_lock.as_mut() {
            cache.registration_epoch = registration_epoch;
        }
        Ok(self.epoch.load(Ordering::SeqCst) == registration_epoch)
    }

    fn try_get_processor_snapshot(
        &self,
        set: &PluginSet,
        require_complete_registration: bool,
    ) -> Option<ProcessorSnapshot> {
        if require_complete_registration && self.required.load(Ordering::Acquire) {
            return None;
        }
        let registration_epoch = self.epoch.load(Ordering::SeqCst);
        if registration_update_in_progress(registration_epoch) {
            return None;
        }
        #[cfg(test)]
        run_before_processor_snapshot_hook();
        let processors = set.processors();
        let registry_generation = processors.read().generation();
        let lease = ProcessorSnapshotLease::acquire(&self.active_snapshots);
        #[cfg(feature = "redaction")]
        let mut builtin_redaction = None;
        let stages = self.cache.try_read()?.as_ref().and_then(|cache| {
            (cache.registration_epoch == registration_epoch && cache.generation == registry_generation).then(|| {
                #[cfg(feature = "redaction")]
                {
                    builtin_redaction = cache.builtin_redaction.as_ref().map(Arc::clone);
                }
                cached_processor_stages(cache)
            })
        })?;
        if self.epoch.load(Ordering::SeqCst) != registration_epoch
            || processors.read().generation() != registry_generation
        {
            return None;
        }
        #[cfg(test)]
        run_after_processor_snapshot_validated_hook();
        Some(ProcessorSnapshot {
            early: stages.0,
            middle: stages.1,
            late: stages.2,
            #[cfg(feature = "redaction")]
            builtin_redaction,
            _lease: lease,
        })
    }
}

/// ~keep A public registry clear deliberately removes custom and built-in processors, while a
/// named unregister must remain effective. Clear and recovery share the registration mutex and
/// epoch so concurrent cache snapshots reject the intentionally empty intermediate registry.
pub(crate) fn with_builtin_registration_recovery<T>(clear: impl FnOnce() -> Result<T>) -> Result<T> {
    default_plugin_set().lifecycle.with_builtin_registration_recovery(clear)
}

pub(crate) fn with_post_processor_suppressed<T>(name: &str, remove: impl FnOnce() -> Result<T>) -> Result<T> {
    default_plugin_set()
        .lifecycle
        .with_post_processor_suppressed(name, remove)
}

pub(crate) fn with_post_processor_enabled<T>(name: &str, register: impl FnOnce() -> Result<T>) -> Result<T> {
    default_plugin_set()
        .lifecycle
        .with_post_processor_enabled(name, register)
}

#[cfg(any(
    feature = "classification",
    feature = "summarization",
    feature = "translation",
    feature = "captioning",
    feature = "qr-codes",
    feature = "ner",
    feature = "redaction",
    feature = "quality",
    feature = "keywords-yake",
    feature = "keywords-rake"
))]
pub(crate) fn automatic_registration_allowed(name: &str) -> bool {
    !default_plugin_set()
        .lifecycle
        .suppressions
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .contains(name)
}

/// The error message from the built-in post-processor registration pass, if any
/// processor failed to register. `None` means either registration has not run
/// yet or every enabled processor registered successfully.
///
/// Called from `pipeline::mod::run_pipeline` (#271), which pushes a
/// `ProcessingWarning` naming this message whenever it is `Some(_)` — the
/// aggregate counterpart to the captioning-only "processor missing" warning at
/// the call site of `run_captioning_prepass`.
pub(crate) fn builtin_registration_error(set: &PluginSet) -> Option<String> {
    #[cfg(test)]
    if let Some(error) = FORCED_BUILTIN_REGISTRATION_ERROR
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
    {
        return Some(error);
    }

    set.lifecycle
        .error
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// Test-only override of the recorded registration error, for exercising the
/// `builtin_registration_error()` call site inside `pipeline::mod` without
/// racing the real registration pass.
#[cfg(test)]
pub(crate) mod test_support {
    use super::FORCED_BUILTIN_REGISTRATION_ERROR;
    #[cfg(feature = "tokio-runtime")]
    use super::{
        AFTER_PROCESSOR_SNAPSHOT_VALIDATED_HOOK, AFTER_REGISTRATION_UPDATE_BEGAN_HOOK, BEFORE_PROCESSOR_SNAPSHOT_HOOK,
        InitializationHook,
    };

    /// Set (or clear, with `None`) the recorded registration error. The static is
    /// process-global, so callers must restore it (typically to `None`) when done.
    pub(crate) fn set_registration_error(value: Option<String>) {
        let mut slot = FORCED_BUILTIN_REGISTRATION_ERROR
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *slot = value;
    }

    #[cfg(feature = "tokio-runtime")]
    pub(crate) fn set_before_processor_snapshot_hook(hook: InitializationHook) {
        BEFORE_PROCESSOR_SNAPSHOT_HOOK.with(|slot| *slot.borrow_mut() = Some(hook));
    }

    #[cfg(all(feature = "tokio-runtime", feature = "quality", feature = "summarization"))]
    pub(crate) fn set_before_blocking_cache_initialization_hook(hook: Option<InitializationHook>) {
        super::BEFORE_BLOCKING_CACHE_INITIALIZATION_HOOK.with(|slot| *slot.borrow_mut() = hook);
    }

    #[cfg(feature = "tokio-runtime")]
    pub(crate) fn set_after_processor_snapshot_validated_hook(hook: InitializationHook) {
        AFTER_PROCESSOR_SNAPSHOT_VALIDATED_HOOK.with(|slot| *slot.borrow_mut() = Some(hook));
    }

    #[cfg(feature = "tokio-runtime")]
    pub(crate) fn set_after_registration_update_began_hook(hook: InitializationHook) {
        AFTER_REGISTRATION_UPDATE_BEGAN_HOOK.with(|slot| *slot.borrow_mut() = Some(hook));
    }
}

/// Type alias for processor stages tuple (Early, Middle, Late).
type ProcessorStages = (
    std::sync::Arc<Vec<std::sync::Arc<dyn crate::plugins::PostProcessor>>>,
    std::sync::Arc<Vec<std::sync::Arc<dyn crate::plugins::PostProcessor>>>,
    std::sync::Arc<Vec<std::sync::Arc<dyn crate::plugins::PostProcessor>>>,
);

// ~keep Every caller is feature-gated, so some test feature sets have none.
#[cfg(test)]
#[allow(dead_code)]
pub(super) fn initialize_features() {
    default_plugin_set().lifecycle.initialize_features();
}

fn record_registration_result(failures: &mut Vec<String>, name: &str, result: Result<()>) {
    if let Err(error) = result {
        tracing::error!(processor = name, %error, "Automatic post-processor registration failed");
        failures.push(format!("{name}: {error}"));
    }
}

fn aggregate_registration_error(failures: Vec<String>) -> Option<String> {
    (!failures.is_empty()).then(|| format!("automatic post-processor registration failed: {}", failures.join("; ")))
}

#[cfg(feature = "quality")]
fn register_quality_processor_if_missing() -> Result<()> {
    crate::plugins::processor::register_post_processor_if_absent(std::sync::Arc::new(crate::text::QualityProcessor))
        .map(|_| ())
}

#[cfg(not(feature = "quality"))]
fn register_quality_processor_if_missing() -> Result<()> {
    Ok(())
}

// ~keep Every caller is feature-gated, so some test feature sets have none.
#[cfg(test)]
#[allow(dead_code)]
pub(super) fn initialize_processor_cache() -> Result<()> {
    let set = default_plugin_set();
    set.lifecycle.initialize_processor_cache(set)
}

pub(super) async fn initialize_processor_cache_for_async_pipeline(set: &Arc<PluginSet>) -> Result<ProcessorSnapshot> {
    processor_snapshot(set).await
}

/// A leased snapshot of `set`'s post-processors. A cold or stale cache is rebuilt on the blocking
/// pool, so waiting for a registration update does not stall an async worker.
async fn processor_snapshot(set: &Arc<PluginSet>) -> Result<ProcessorSnapshot> {
    if let Some(stages) = set.lifecycle.try_get_processor_snapshot(set, true) {
        return Ok(stages);
    }
    #[cfg(test)]
    run_before_blocking_cache_initialization_hook();
    #[cfg(feature = "tokio-runtime")]
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        let set = Arc::clone(set);
        return runtime
            .spawn_blocking(move || set.lifecycle.initialize_processor_stages(&set))
            .await
            .map_err(|error| crate::XbergError::Other(format!("processor cache task failed to join: {error}")))?;
    }
    set.lifecycle.initialize_processor_stages(set)
}

fn cached_processor_stages(cache: &ProcessorCache) -> ProcessorStages {
    (
        std::sync::Arc::clone(&cache.early),
        std::sync::Arc::clone(&cache.middle),
        std::sync::Arc::clone(&cache.late),
    )
}

/// Get processors from the cache, organized by stage.
// ~keep Liveness is configuration-dependent: the only consumers are compiled out on
// narrow feature legs, so `-D dead-code` fires there and nowhere else. A hand-kept
// union-of-consumers `cfg` is what drifted here and failed the 1.3.0 publish (GH#1951).
#[cfg(test)]
#[allow(dead_code)]
pub(super) fn get_processors_from_cache() -> Result<ProcessorStages> {
    let cache_lock = default_plugin_set().lifecycle.cache.read();
    let cache = cache_lock
        .as_ref()
        .ok_or_else(|| crate::XbergError::Other("Processor cache not initialized".to_string()))?;
    Ok(cached_processor_stages(cache))
}

#[cfg(test)]
mod registry_state;
#[cfg(test)]
pub(super) use registry_state::{ProcessorRegistryState, processor_snapshot_from_state};

#[cfg(test)]
mod tests {
    use super::*;

    fn lifecycle() -> &'static ProcessorLifecycle {
        &default_plugin_set().lifecycle
    }

    #[serial_test::serial]
    #[test]
    fn registration_update_reports_registry_busy_while_a_snapshot_lease_is_held() {
        let _lease = ProcessorSnapshotLease::acquire(&lifecycle().active_snapshots);

        let error = lifecycle()
            .with_registration_update(|| Ok(()))
            .expect_err("a live lease must reject");

        assert!(
            matches!(
                error,
                crate::XbergError::RegistryBusy {
                    registry: "post-processor"
                }
            ),
            "{error:?}"
        );
    }

    #[cfg(any(
        all(feature = "quality", feature = "summarization"),
        feature = "keywords-yake",
        feature = "keywords-rake"
    ))]
    const GLOBAL_CACHE_CHILD_ROOT: &str = "XBERG_PIPELINE_INITIALIZATION_CHILD";

    #[cfg(any(
        all(feature = "quality", feature = "summarization"),
        feature = "keywords-yake",
        feature = "keywords-rake"
    ))]
    fn run_initialization_child(child: &str) {
        let module = module_path!().split_once("::").expect("crate module prefix").1;
        let qualified = format!("{module}::{child}");
        crate::utils::test_support::run_child_test(&qualified, GLOBAL_CACHE_CHILD_ROOT, child, |_| {});
    }

    #[cfg(any(
        all(feature = "quality", feature = "summarization"),
        feature = "keywords-yake",
        feature = "keywords-rake"
    ))]
    fn in_initialization_child() -> bool {
        crate::utils::test_support::child_test_root(GLOBAL_CACHE_CHILD_ROOT).is_some()
    }

    #[cfg(all(feature = "quality", feature = "summarization"))]
    fn cached_processor_names() -> Vec<String> {
        let (early, middle, late) = get_processors_from_cache().unwrap();
        early
            .iter()
            .chain(middle.iter())
            .chain(late.iter())
            .map(|processor| processor.name().to_string())
            .collect()
    }

    #[test]
    #[cfg(all(feature = "quality", feature = "summarization"))]
    fn cache_snapshot_rejects_clear_started_after_feature_fast_path() {
        run_initialization_child("cache_snapshot_rejects_clear_started_after_feature_fast_path_child");
    }

    #[test]
    #[ignore = "run in an isolated subprocess by cache_snapshot_rejects_clear_started_after_feature_fast_path"]
    #[cfg(all(feature = "quality", feature = "summarization"))]
    fn cache_snapshot_rejects_clear_started_after_feature_fast_path_child() {
        use crate::plugins::registry::test_support::PostProcessorRegistryGuard;
        use std::sync::mpsc;

        if !in_initialization_child() {
            return;
        }
        let _guard = PostProcessorRegistryGuard::acquire();
        initialize_features();
        initialize_processor_cache().unwrap();
        assert!(!lifecycle().required.load(Ordering::Acquire));
        let registration_epoch = lifecycle().epoch.load(Ordering::Acquire);
        assert!(!registration_update_in_progress(registration_epoch));

        let (cleared_sender, cleared_receiver) = mpsc::channel();
        let (release_sender, release_receiver) = mpsc::channel();
        let clear_thread = std::thread::spawn(move || {
            with_builtin_registration_recovery(|| {
                let result = crate::plugins::registry::get_post_processor_registry()
                    .write()
                    .shutdown_all();
                cleared_sender.send(()).unwrap();
                release_receiver.recv().unwrap();
                result
            })
        });
        cleared_receiver.recv().unwrap();

        let accepted_stale_epoch = lifecycle()
            .try_initialize_processor_cache(default_plugin_set(), registration_epoch)
            .unwrap();
        let cached_during_clear = cached_processor_names();
        release_sender.send(()).unwrap();
        clear_thread.join().unwrap().unwrap();

        assert!(!accepted_stale_epoch);
        assert!(cached_during_clear.iter().any(|name| name == "quality-processing"));

        initialize_processor_cache().unwrap();
        let names = cached_processor_names();
        assert!(names.iter().any(|name| name == "quality-processing"));
        assert!(names.iter().any(|name| name == "summarization"));
    }

    #[test]
    #[cfg(all(feature = "quality", feature = "summarization"))]
    fn cache_initialization_waits_without_polling_during_registry_update() {
        run_initialization_child("cache_initialization_waits_without_polling_during_registry_update_child");
    }

    #[test]
    #[ignore = "run in an isolated subprocess by cache_initialization_waits_without_polling_during_registry_update"]
    #[cfg(all(feature = "quality", feature = "summarization"))]
    fn cache_initialization_waits_without_polling_during_registry_update_child() {
        use crate::plugins::registry::test_support::PostProcessorRegistryGuard;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, mpsc};
        use std::time::Duration;

        if !in_initialization_child() {
            return;
        }
        let _guard = PostProcessorRegistryGuard::acquire();
        initialize_processor_cache().unwrap();
        let (fast_path_sender, fast_path_receiver) = mpsc::channel();
        let (resume_sender, resume_receiver) = mpsc::channel();
        let retry_count = Arc::new(AtomicUsize::new(0));
        let thread_retry_count = Arc::clone(&retry_count);
        let initialize_thread = std::thread::spawn(move || {
            AFTER_FEATURE_INITIALIZATION_HOOK.with(|slot| {
                *slot.borrow_mut() = Some(Box::new(move || {
                    fast_path_sender.send(()).unwrap();
                    resume_receiver.recv().unwrap();
                }));
            });
            REGISTRATION_RETRY_HOOK.with(|slot| {
                *slot.borrow_mut() = Some(Box::new(move || {
                    thread_retry_count.fetch_add(1, Ordering::Relaxed);
                }));
            });
            initialize_processor_cache()
        });
        fast_path_receiver.recv().unwrap();

        let (update_started_sender, update_started_receiver) = mpsc::channel();
        let (update_release_sender, update_release_receiver) = mpsc::channel();
        let update_thread = std::thread::spawn(move || {
            with_post_processor_suppressed("unregistered-test-processor", || {
                update_started_sender.send(()).unwrap();
                update_release_receiver.recv().unwrap();
                Ok::<(), crate::XbergError>(())
            })
            .unwrap();
        });
        let update_started_deadline = web_time::Instant::now() + Duration::from_secs(30);
        loop {
            match update_started_receiver.recv_timeout(Duration::from_millis(10)) {
                Ok(()) => break,
                Err(_) if update_thread.is_finished() => {
                    update_thread.join().expect("the update thread must not panic");
                    panic!("the registry update was refused until the retry limit and never started");
                }
                Err(_) => assert!(
                    web_time::Instant::now() < update_started_deadline,
                    "the registry update never reported that it started"
                ),
            }
        }
        resume_sender.send(()).unwrap();

        // The initializer reports its single retry and then blocks on the registration lock. A fixed
        // sleep before the first read is a timing assumption that fails when the woken thread is not
        // scheduled within it, so wait for the retry to appear, then hold the window to prove that a
        // blocked waiter adds no further ones. ~keep
        let deadline = web_time::Instant::now() + Duration::from_secs(30);
        while retry_count.load(Ordering::Relaxed) == 0 {
            assert!(
                web_time::Instant::now() < deadline,
                "the initializer never reported its retry"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        std::thread::sleep(Duration::from_millis(25));
        assert_eq!(retry_count.load(Ordering::Relaxed), 1);

        update_release_sender.send(()).unwrap();
        update_thread.join().unwrap();
        initialize_thread.join().unwrap().unwrap();
    }

    #[test]
    #[cfg(all(feature = "tokio-runtime", feature = "quality", feature = "summarization"))]
    fn stable_cache_handoff_skips_blocking_initialization() {
        run_initialization_child("stable_cache_handoff_skips_blocking_initialization_child");
    }

    #[tokio::test(flavor = "current_thread")]
    #[ignore = "run in an isolated subprocess by stable_cache_handoff_skips_blocking_initialization"]
    #[cfg(all(feature = "tokio-runtime", feature = "quality", feature = "summarization"))]
    async fn stable_cache_handoff_skips_blocking_initialization_child() {
        use crate::plugins::registry::test_support::PostProcessorRegistryGuard;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        if !in_initialization_child() {
            return;
        }
        let _guard = PostProcessorRegistryGuard::acquire();
        initialize_processor_cache().unwrap();
        let blocking_initializations = Arc::new(AtomicUsize::new(0));
        let hook_count = Arc::clone(&blocking_initializations);
        test_support::set_before_blocking_cache_initialization_hook(Some(Box::new(move || {
            hook_count.fetch_add(1, Ordering::SeqCst);
        })));

        let snapshot = initialize_processor_cache_for_async_pipeline(default_plugin_set())
            .await
            .unwrap();
        test_support::set_before_blocking_cache_initialization_hook(None);
        assert_eq!(
            blocking_initializations.load(Ordering::SeqCst),
            0,
            "a warm processor cache must hand out its snapshot without blocking initialization"
        );
        let names = snapshot
            .early
            .iter()
            .chain(snapshot.middle.iter())
            .chain(snapshot.late.iter())
            .map(|processor| processor.name())
            .collect::<Vec<_>>();

        assert!(names.contains(&"quality-processing"));
        assert!(names.contains(&"summarization"));
    }

    #[test]
    #[cfg(any(feature = "keywords-yake", feature = "keywords-rake"))]
    fn keyword_recovery_runs_after_a_concurrent_clear() {
        run_initialization_child("keyword_recovery_runs_after_a_concurrent_clear_child");
    }

    #[test]
    #[ignore = "run in an isolated subprocess by keyword_recovery_runs_after_a_concurrent_clear"]
    #[cfg(any(feature = "keywords-yake", feature = "keywords-rake"))]
    fn keyword_recovery_runs_after_a_concurrent_clear_child() {
        use crate::plugins::registry::test_support::PostProcessorRegistryGuard;
        use std::sync::mpsc;

        if !in_initialization_child() {
            return;
        }
        let _guard = PostProcessorRegistryGuard::acquire();
        initialize_processor_cache().unwrap();
        let (reached_sender, reached_receiver) = mpsc::channel();
        let (release_sender, release_receiver) = mpsc::channel();
        let initialize_thread = std::thread::spawn(move || {
            BEFORE_REGISTRATION_CHECK_HOOK.with(|slot| {
                *slot.borrow_mut() = Some(Box::new(move || {
                    reached_sender.send(()).unwrap();
                    release_receiver.recv().unwrap();
                }));
            });
            initialize_processor_cache()
        });
        reached_receiver.recv().unwrap();
        let clear_result = crate::plugins::clear_post_processors();
        release_sender.send(()).unwrap();
        initialize_thread.join().unwrap().unwrap();
        clear_result.unwrap();

        let names = crate::plugins::registry::get_post_processor_registry().read().list();
        assert!(
            names
                .iter()
                .any(|name| name == crate::keywords::processor::KEYWORD_PROCESSOR_NAME)
        );
    }

    #[test]
    fn a_set_without_built_ins_never_requires_registration() {
        let lifecycle = ProcessorLifecycle::new(false);

        lifecycle.with_builtin_registration_recovery(|| Ok(())).unwrap();
        assert!(!lifecycle.required.load(Ordering::Acquire));

        lifecycle
            .with_post_processor_enabled("ner", || {
                Err::<(), _>(crate::XbergError::Other("register failed".to_string()))
            })
            .expect_err("the registration failure must propagate");
        assert!(!lifecycle.required.load(Ordering::Acquire));
    }

    #[test]
    fn registration_error_includes_quality_failure() {
        let mut failures = Vec::new();
        record_registration_result(
            &mut failures,
            "quality-processing",
            Err(crate::XbergError::Other("quality init failed".to_string())),
        );

        assert_eq!(
            aggregate_registration_error(failures).as_deref(),
            Some("automatic post-processor registration failed: quality-processing: quality init failed")
        );
    }

    /// #271: `builtin_registration_error` must round-trip whatever the
    /// registration pass recorded, so pipeline code has somewhere to look
    /// instead of the failure being dropped by `let _ = ...`.
    #[test]
    fn builtin_registration_error_reports_a_recorded_failure() {
        {
            let mut slot = lifecycle()
                .error
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *slot = Some("1 of 3 built-in post-processor(s) failed to register: ner: boom".to_string());
        }
        assert_eq!(
            builtin_registration_error(default_plugin_set()),
            Some("1 of 3 built-in post-processor(s) failed to register: ner: boom".to_string())
        );

        // Reset: the default set's state is process-global and shared with other tests in this binary.
        let mut slot = lifecycle()
            .error
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *slot = None;
    }

    /// #215: a post-processor registered after the cache was already populated
    /// must become visible on the *next* extraction, not stay invisible until
    /// something remembers to call `clear_processor_cache()`.
    // ~keep `ProcessorRegistryState` is imported only under `all(test, feature = "tokio-runtime")`;
    // without the matching gate this test failed to resolve it on every non-tokio leg (GH#1951).
    #[cfg(feature = "tokio-runtime")]
    #[test]
    fn processor_cache_rebuilds_when_registry_changes_after_first_use() {
        use crate::plugins::{Plugin, PostProcessor, ProcessingStage};
        use crate::types::ExtractedDocument;
        use async_trait::async_trait;
        use std::sync::Arc;

        let state = ProcessorRegistryState::new_isolated();

        #[derive(Debug)]
        struct LateAddedProcessor;

        impl Plugin for LateAddedProcessor {
            fn name(&self) -> &str {
                "late-added-215"
            }
            fn version(&self) -> String {
                "1.0.0".to_string()
            }
            fn initialize(&self) -> Result<()> {
                Ok(())
            }
            fn shutdown(&self) -> Result<()> {
                Ok(())
            }
        }

        #[async_trait]
        impl PostProcessor for LateAddedProcessor {
            async fn process(
                &self,
                _result: &mut ExtractedDocument,
                _config: &crate::core::config::ExtractionConfig,
            ) -> Result<()> {
                Ok(())
            }
            fn processing_stage(&self) -> ProcessingStage {
                ProcessingStage::Middle
            }
        }

        let has_late_added =
            |processors: &[std::sync::Arc<dyn PostProcessor>]| processors.iter().any(|p| p.name() == "late-added-215");

        // Populate the cache, exactly as the first pipeline run of a process would.
        state.ensure_cache_current().unwrap();
        let middle = state.try_get_snapshot().unwrap().middle;
        assert!(
            !has_late_added(&middle),
            "the processor under test must not be in the cache before it is registered"
        );

        // Register a processor *after* the cache already holds a snapshot.
        state.register(Arc::new(LateAddedProcessor)).unwrap();

        // Without the #215 fix, `initialize_processor_cache` is a no-op once the
        // cache is `Some(_)`, so the newly registered processor would never appear.
        state.ensure_cache_current().unwrap();
        let middle = state.try_get_snapshot().unwrap().middle;
        assert!(
            has_late_added(&middle),
            "the cache must pick up the post-registration processor"
        );
    }
}

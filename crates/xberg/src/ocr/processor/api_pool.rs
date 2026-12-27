//! Bounded, keyed ownership pool for native Tesseract handles.

use std::ops::Deref;
use std::sync::{Arc, Condvar, Mutex};

mod retry;

pub(super) use retry::{RetryApiPools, RetryStage};

use crate::ocr::error::OcrError;
use xberg_tesseract::TesseractAPI;

/// How often a caller waiting for a pooled handle re-checks whether its extraction stopped.
const WAIT_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(50);

/// The error a waiter returns once its extraction was cancelled or hit its time limit.
fn wait_stopped() -> Option<OcrError> {
    crate::core::extractor::cacheability::ocr_stop_requested()
        .then(|| OcrError::ProcessingFailed("OCR stopped while waiting for a Tesseract engine".to_string()))
}

/// Recognition sessions this process runs at once.
///
/// Two limiters enforce it: the admission semaphore in
/// [`crate::ocr::tesseract_backend::TesseractBackend`], which holds async callers
/// back before they reach a blocking thread, and the capacity of the handle pool
/// below. They read the number here rather than each deriving it, and thread
/// pool initialization fixes it before either can be built, so no ordering
/// between the two can give them different limits.
///
/// `ConcurrencyConfig::max_concurrent_ocr` sets it; see
/// [`crate::core::config::concurrency::resolve_recognition_concurrency`] for the default.
pub(crate) fn tesseract_api_capacity() -> usize {
    // No cache here. `recognition_concurrency` is already a single atomic load of
    // a value only pool initialization writes, and a cache in front of it would
    // pin whatever this module happened to read first. ~keep
    crate::core::config::concurrency::recognition_concurrency()
}

#[derive(Clone, PartialEq, Eq)]
struct ApiKey {
    /// Canonical, so one directory spelled two ways shares its engines.
    tessdata_path: std::path::PathBuf,
    language: String,
    oem: u8,
    osd_revision: Option<blake3::Hash>,
    primary_revision: Option<blake3::Hash>,
    /// The file stamps of the primary model files, so an engine built from a pack that was since
    /// replaced in place is not handed out for the new one.
    identity: Option<blake3::Hash>,
}

impl ApiKey {
    fn for_models(models: &super::model_context::ModelContext, language: &str, oem: u8) -> Self {
        Self {
            tessdata_path: models.canonical_directory().to_path_buf(),
            language: language.into(),
            oem,
            osd_revision: models.osd_revision,
            primary_revision: models.primary_revision(),
            identity: models.identity(),
        }
    }
}

struct PoolState<K, V> {
    checked_out: usize,
    idle: Vec<(K, V)>,
}

struct ResourcePool<K, V> {
    capacity: usize,
    state: Mutex<PoolState<K, V>>,
    available: Condvar,
}

impl<K: PartialEq, V> ResourcePool<K, V> {
    fn new(capacity: usize) -> Arc<Self> {
        assert!(capacity > 0, "resource pool capacity must be positive");
        Arc::new(Self {
            capacity,
            state: Mutex::new(PoolState {
                checked_out: 0,
                idle: Vec::with_capacity(capacity),
            }),
            available: Condvar::new(),
        })
    }

    #[cfg(test)]
    fn checkout<E, F>(self: &Arc<Self>, key: K, constructor: F) -> Result<ResourceLease<K, V>, E>
    where
        F: FnOnce() -> Result<V, E>,
    {
        self.checkout_until(key, || None, constructor)
    }

    /// Like [`Self::checkout`], but a caller waiting for a free slot polls `stop` every
    /// [`WAIT_POLL_INTERVAL`] and gives up with its error, so a cancelled extraction does not
    /// hold a blocking thread behind other pages.
    fn checkout_until<E, F>(
        self: &Arc<Self>,
        key: K,
        stop: impl Fn() -> Option<E>,
        constructor: F,
    ) -> Result<ResourceLease<K, V>, E>
    where
        F: FnOnce() -> Result<V, E>,
    {
        let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            // `idle` is ordered by release, oldest first, and both removals below keep it so:
            // a match takes the most recently released handle and an eviction the least. ~keep
            if let Some(index) = state.idle.iter().rposition(|(idle_key, _)| idle_key == &key) {
                let value = state.idle.remove(index).1;
                state.checked_out += 1;
                return Ok(ResourceLease::new(Arc::clone(self), key, value));
            }

            let total = state.checked_out + state.idle.len();
            if total < self.capacity || !state.idle.is_empty() {
                let stale = (total == self.capacity).then(|| state.idle.remove(0));
                state.checked_out += 1;
                drop(state);
                drop(stale);

                let reservation = ConstructionReservation::new(Arc::clone(self));
                let value = constructor()?;
                return Ok(reservation.finish(key, value));
            }

            if let Some(error) = stop() {
                return Err(error);
            }
            state = self
                .available
                .wait_timeout(state, WAIT_POLL_INTERVAL)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
    }

    fn release(&self, key: K, value: Option<V>) {
        let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        debug_assert!(state.checked_out > 0, "released resource was not checked out");
        state.checked_out -= 1;
        if let Some(value) = value {
            state.idle.push((key, value));
        }
        drop(state);
        self.available.notify_one();
    }

    #[cfg(test)]
    fn capacity(&self) -> usize {
        self.capacity
    }

    #[cfg(test)]
    fn counts(&self) -> (usize, usize) {
        let state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        (state.checked_out, state.idle.len())
    }
}

struct ConstructionReservation<K: PartialEq, V> {
    pool: Arc<ResourcePool<K, V>>,
    active: bool,
}

impl<K: PartialEq, V> ConstructionReservation<K, V> {
    fn new(pool: Arc<ResourcePool<K, V>>) -> Self {
        Self { pool, active: true }
    }

    fn finish(mut self, key: K, value: V) -> ResourceLease<K, V> {
        self.active = false;
        ResourceLease::new(Arc::clone(&self.pool), key, value)
    }
}

impl<K: PartialEq, V> Drop for ConstructionReservation<K, V> {
    fn drop(&mut self) {
        if self.active {
            let mut state = self
                .pool
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            debug_assert!(state.checked_out > 0, "construction reservation was not active");
            state.checked_out -= 1;
            drop(state);
            self.pool.available.notify_one();
        }
    }
}

struct ResourceLease<K: PartialEq, V> {
    pool: Arc<ResourcePool<K, V>>,
    key: Option<K>,
    value: Option<V>,
}

impl<K: PartialEq, V> ResourceLease<K, V> {
    fn new(pool: Arc<ResourcePool<K, V>>, key: K, value: V) -> Self {
        Self {
            pool,
            key: Some(key),
            value: Some(value),
        }
    }

    #[cfg(test)]
    fn discard(mut self) {
        self.release_with(|_| false);
    }

    fn release_for_models<F>(&mut self, models: &super::model_context::ModelContext, reset: F)
    where
        F: FnOnce(&V) -> bool,
    {
        self.release_with(|value| models.if_current(|| reset(value)).unwrap_or(false));
    }

    fn release_with<F>(&mut self, reset: F)
    where
        F: FnOnce(&V) -> bool,
    {
        let Some(key) = self.key.take() else {
            return;
        };
        let value = self.value.take().expect("resource lease consumed prematurely");
        let mut reservation = ReleaseReservation::new(Arc::clone(&self.pool), key, value);
        let retain = reset(reservation.value());
        reservation.finish(retain);
    }
}

impl<K: PartialEq, V> Deref for ResourceLease<K, V> {
    type Target = V;

    fn deref(&self) -> &Self::Target {
        self.value.as_ref().expect("resource lease consumed prematurely")
    }
}

impl<K: PartialEq, V> Drop for ResourceLease<K, V> {
    fn drop(&mut self) {
        self.release_with(|_| true);
    }
}

struct ReleaseReservation<K: PartialEq, V> {
    pool: Arc<ResourcePool<K, V>>,
    key: Option<K>,
    value: Option<V>,
}

impl<K: PartialEq, V> ReleaseReservation<K, V> {
    fn new(pool: Arc<ResourcePool<K, V>>, key: K, value: V) -> Self {
        Self {
            pool,
            key: Some(key),
            value: Some(value),
        }
    }

    fn value(&self) -> &V {
        self.value.as_ref().expect("release reservation consumed prematurely")
    }

    fn finish(&mut self, retain: bool) {
        let key = self.key.take().expect("release reservation key consumed prematurely");
        let value = if retain {
            self.value.take()
        } else {
            drop(self.value.take());
            None
        };
        self.pool.release(key, value);
    }
}

impl<K: PartialEq, V> Drop for ReleaseReservation<K, V> {
    fn drop(&mut self) {
        if let Some(key) = self.key.take() {
            drop(self.value.take());
            self.pool.release(key, None);
        }
    }
}

struct PooledTesseractApi {
    primary: TesseractAPI,
    secondary: super::dictionary::SecondaryDictionaries,
    _files: Option<super::script_retry::RetryModelFiles>,
}

impl PooledTesseractApi {
    /// Lets the process-exit cleanup free the primary and every secondary handle.
    ///
    /// # Safety
    ///
    /// No thread may use any handle until `mark_in_use` returns `Ok`.
    #[allow(unsafe_code)]
    unsafe fn mark_idle(&self) {
        // SAFETY: the caller guarantees that no thread uses the handles.
        unsafe {
            self.primary.mark_idle();
            self.secondary.initialized().for_each(|api| api.mark_idle());
        }
    }

    /// Makes the process-exit cleanup skip the primary and every secondary handle, which
    /// a recognition thread uses until the lease ends.
    fn mark_in_use(&self) -> Result<(), xberg_tesseract::TesseractError> {
        self.primary.mark_in_use()?;
        self.secondary.initialized().try_for_each(TesseractAPI::mark_in_use)
    }
}

pub(super) struct TesseractApiPool {
    resources: Arc<ResourcePool<ApiKey, PooledTesseractApi>>,
    retry: RetryApiPools,
}

impl TesseractApiPool {
    pub(super) fn new() -> Arc<Self> {
        Self::with_capacity(tesseract_api_capacity())
    }

    fn with_capacity(capacity: usize) -> Arc<Self> {
        Arc::new(Self {
            resources: ResourcePool::new(capacity),
            retry: RetryApiPools::new(capacity),
        })
    }

    pub(super) fn retry(&self) -> &RetryApiPools {
        &self.retry
    }

    #[cfg(test)]
    pub(super) fn capacity(&self) -> usize {
        self.resources.capacity()
    }

    pub(super) fn checkout(
        self: &Arc<Self>,
        models: &super::model_context::ModelContext,
        language: &str,
        oem: u8,
    ) -> Result<TesseractApiLease, OcrError> {
        crate::core::config_validation::validate_tesseract_oem(i32::from(oem))
            .map_err(|error| OcrError::InvalidConfiguration(error.to_string()))?;
        let key = ApiKey::for_models(models, language, oem);
        let lease = self.resources.checkout_until(key, wait_stopped, || {
            let files = models.capture_primary(language)?;
            let tessdata_path = match &files {
                Some(files) => files.directory()?,
                None => &models.directory,
            };
            Ok(PooledTesseractApi {
                primary: new_engine(tessdata_path, language, oem)?,
                secondary: super::dictionary::SecondaryDictionaries::new(tessdata_path, language, oem),
                _files: files,
            })
        })?;
        TesseractApiLease::begin(lease, models)
    }
}

/// A Tesseract engine initialised with `language` from `tessdata_path`, cleared and ready for a
/// page.
/// `oem` is validated by the caller.
fn new_engine(tessdata_path: &str, language: &str, oem: u8) -> Result<TesseractAPI, OcrError> {
    let api = TesseractAPI::new().map_err(|error| {
        OcrError::TesseractInitializationFailed(format!("Failed to allocate Tesseract engine: {error}"))
    })?;
    api.init_2(tessdata_path, language, i32::from(oem)).map_err(|error| {
        OcrError::TesseractInitializationFailed(format!(
            "Failed to initialize language '{language}' with OCR engine mode {oem}: {error}"
        ))
    })?;
    api.clear().map_err(|error| {
        OcrError::ProcessingFailed(format!("Failed to clear newly initialized Tesseract API: {error}"))
    })?;
    Ok(api)
}

/// Tells the caller why a pooled handle cannot start a lease.
fn lease_failure_message(error: &xberg_tesseract::TesseractError) -> &'static str {
    match error {
        xberg_tesseract::TesseractError::MutexLockError => {
            "The OCR engine registry is unusable because a thread panicked while it held the lock"
        }
        _ => "The OCR engine was shut down because the process is exiting",
    }
}

pub(super) struct TesseractApiLease {
    inner: ResourceLease<ApiKey, PooledTesseractApi>,
    models: super::model_context::ModelContext,
}

impl TesseractApiLease {
    /// Starts a lease: the handles count as in use until the lease ends.
    ///
    /// The process-exit cleanup frees idle handles. A parked handle that the cleanup freed
    /// is discarded here, not handed out.
    fn begin(
        mut inner: ResourceLease<ApiKey, PooledTesseractApi>,
        models: &super::model_context::ModelContext,
    ) -> Result<Self, OcrError> {
        if let Err(error) = inner.mark_in_use() {
            inner.release_for_models(models, |_| false);
            return Err(OcrError::ProcessingFailed(lease_failure_message(&error).to_string()));
        }
        Ok(Self {
            inner,
            models: models.clone(),
        })
    }

    pub(super) fn word_dictionary(&self) -> super::dictionary::WordDictionary<'_> {
        super::dictionary::WordDictionary::new(self, &self.inner.secondary)
    }
}

impl Deref for TesseractApiLease {
    type Target = TesseractAPI;

    fn deref(&self) -> &Self::Target {
        &self.inner.primary
    }
}

impl Drop for TesseractApiLease {
    /// Clears the engine and parks it idle for reuse, also after an extraction stop. A page the
    /// time limit abandoned ends on a thread that can outlive the extraction, so it returns its
    /// engine instead of freeing it there, unless the model check discards it.
    fn drop(&mut self) {
        self.inner
            .release_for_models(&self.models, |api| match api.primary.clear() {
                Ok(()) => {
                    // SAFETY: the lease ends here, so no thread holds the handles. The pool
                    // calls `mark_in_use` before it hands them out again.
                    #[allow(unsafe_code)]
                    unsafe {
                        api.mark_idle();
                    }
                    true
                }
                Err(error) => {
                    tracing::warn!(
                        error = %error,
                        "Failed to clear Tesseract API before returning it to the idle pool; discarding handle"
                    );
                    false
                }
            });
    }
}

#[cfg(all(test, unix, feature = "ocr-tesseract-bundled-eng"))]
mod exit_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_poisoned_registry_and_a_process_exit_report_different_messages() {
        use xberg_tesseract::TesseractError;
        assert!(lease_failure_message(&TesseractError::MutexLockError).contains("registry is unusable"));
        assert!(lease_failure_message(&TesseractError::NullPointerError).contains("process is exiting"));
    }
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;

    fn bare_handles() -> PooledTesseractApi {
        let secondary = super::super::dictionary::SecondaryDictionaries::new("", "eng+deu", 1);
        secondary
            .initialize(0, |_, _, _| TesseractAPI::new().ok())
            .expect("create the secondary handle");
        PooledTesseractApi {
            primary: TesseractAPI::new().expect("create the primary handle"),
            secondary,
            _files: None,
        }
    }

    fn every_handle_is(handles: &PooledTesseractApi, idle: bool) -> bool {
        handles.primary.is_idle() == idle && handles.secondary.initialized().all(|api| api.is_idle() == idle)
    }

    #[test]
    fn a_lease_holds_every_handle_in_use_and_parks_them_idle_when_it_ends() {
        let directory = tempfile::tempdir().unwrap();
        let models =
            super::super::model_context::ModelContext::for_path(directory.path().to_str().unwrap().into(), 3).unwrap();
        let pool = ResourcePool::new(1);
        let key = ApiKey::for_models(&models, "eng+deu", 1);

        let first = pool
            .checkout(key.clone(), || Ok::<_, OcrError>(bare_handles()))
            .unwrap();
        drop(TesseractApiLease::begin(first, &models).unwrap());
        assert!(
            every_handle_is(&pool.state.lock().unwrap().idle[0].1, true),
            "a returned lease must park its primary and secondary handles as idle"
        );

        let second = pool
            .checkout(key, || -> Result<PooledTesseractApi, OcrError> {
                panic!("the parked handles must be reused")
            })
            .unwrap();
        let lease = TesseractApiLease::begin(second, &models).unwrap();
        assert!(
            every_handle_is(&lease.inner, false),
            "a lease must hold its primary and secondary handles in use"
        );
    }

    #[tokio::test]
    async fn a_lease_that_ends_after_a_stop_parks_its_handles_for_reuse() {
        use crate::core::extractor::cacheability;
        let token = crate::cancellation::CancellationToken::new();
        token.request_stop();
        cacheability::with_ocr_cancellation(Some(&token), async {
            tokio::task::spawn_blocking(cacheability::blocking(|| {
                assert!(cacheability::ocr_stop_requested(), "the lease must end under a stop");
                let directory = tempfile::tempdir().unwrap();
                let models =
                    super::super::model_context::ModelContext::for_path(directory.path().to_str().unwrap().into(), 3)
                        .unwrap();
                let pool = ResourcePool::new(1);
                let lease = pool
                    .checkout(ApiKey::for_models(&models, "eng+deu", 1), || {
                        Ok::<_, OcrError>(bare_handles())
                    })
                    .unwrap();
                drop(TesseractApiLease::begin(lease, &models).unwrap());
                let state = pool.state.lock().unwrap();
                assert_eq!(
                    (state.checked_out, state.idle.len()),
                    (0, 1),
                    "a lease that ends after a stop must return its handles to the pool"
                );
                assert!(
                    every_handle_is(&state.idle[0].1, true),
                    "the returned handles must be parked as idle"
                );
            }))
            .await
            .unwrap();
        })
        .await;
    }

    #[test]
    fn changed_revision_during_initialization_discards_handle_before_rollback() {
        assert_revision_change_discards_handle(true);
    }

    #[test]
    fn changed_revision_during_use_discards_handle_before_rollback() {
        assert_revision_change_discards_handle(false);
    }

    fn assert_revision_change_discards_handle(during_initialization: bool) {
        let models = tempfile::tempdir().unwrap();
        let osd = models.path().join("osd.traineddata");
        std::fs::write(&osd, b"revision one").unwrap();
        let snapshot =
            super::super::model_context::ModelContext::for_path(models.path().to_str().unwrap().into(), 1).unwrap();
        let pool = ResourcePool::new(1);
        let constructions = AtomicUsize::new(0);
        let mut uncertain = pool
            .checkout(ApiKey::for_models(&snapshot, "eng", 1), || {
                if during_initialization {
                    std::fs::write(&osd, b"revision two").unwrap();
                }
                Ok::<usize, ()>(constructions.fetch_add(1, Ordering::SeqCst))
            })
            .unwrap();
        if !during_initialization {
            std::fs::write(&osd, b"revision two").unwrap();
        }
        uncertain.release_for_models(&snapshot.clone(), |_| true);
        std::fs::write(&osd, b"revision one").unwrap();
        assert!(
            snapshot.if_current(|| ()).is_none(),
            "rollback must not clear a failed lease validation"
        );
        let snapshot =
            super::super::model_context::ModelContext::for_path(models.path().to_str().unwrap().into(), 1).unwrap();
        let mut restored = pool
            .checkout(ApiKey::for_models(&snapshot, "eng", 1), || {
                Ok::<usize, ()>(constructions.fetch_add(1, Ordering::SeqCst))
            })
            .unwrap();
        assert_eq!(
            *restored, 1,
            "rollback must construct instead of reusing the B handle labeled A"
        );
        assert_eq!(constructions.load(Ordering::SeqCst), 2);
        restored.release_for_models(&snapshot, |_| true);
        let reused = pool
            .checkout(ApiKey::for_models(&snapshot, "eng", 1), || {
                Ok::<usize, ()>(constructions.fetch_add(1, Ordering::SeqCst))
            })
            .unwrap();
        assert_eq!(*reused, 1, "unchanged qualified handle remains reusable");
        assert_eq!(constructions.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn changed_osd_bytes_construct_a_new_resource_instead_of_reusing_the_old_handle() {
        let models = tempfile::tempdir().unwrap();
        let osd = models.path().join("osd.traineddata");
        std::fs::write(&osd, b"revision one").unwrap();
        let context =
            || super::super::model_context::ModelContext::for_path(models.path().to_str().unwrap().into(), 1).unwrap();
        let pool = ResourcePool::new(1);
        let constructions = AtomicUsize::new(0);
        let construct = || Ok::<usize, ()>(constructions.fetch_add(1, Ordering::SeqCst));
        drop(
            pool.checkout(ApiKey::for_models(&context(), "eng", 1), construct)
                .unwrap(),
        );
        drop(
            pool.checkout(ApiKey::for_models(&context(), "eng", 1), construct)
                .unwrap(),
        );
        assert_eq!(
            constructions.load(Ordering::SeqCst),
            1,
            "unchanged models reuse the handle"
        );
        std::fs::write(&osd, b"revision two").unwrap();
        assert_eq!(std::fs::metadata(&osd).unwrap().len(), 12);
        let changed = pool
            .checkout(ApiKey::for_models(&context(), "eng", 1), construct)
            .unwrap();
        assert_eq!(*changed, 1, "the second revision owns a newly constructed resource");
        assert_eq!(constructions.load(Ordering::SeqCst), 2);
    }

    #[test]
    #[ignore = "requires installed eng and khm Tesseract packs"]
    fn should_reuse_secondary_dictionary_across_ocr_sessions_gh2306() {
        let path = std::env::var("TESSDATA_PREFIX").expect("set TESSDATA_PREFIX to the qualified eng/khm packs");
        for language in ["eng", "khm"] {
            let pack = std::path::Path::new(&path).join(format!("{language}.traineddata"));
            assert!(std::fs::metadata(pack).expect("required native language pack").len() > 0);
        }
        let pool = TesseractApiPool::new();
        let before = super::super::dictionary::secondary_initialization_count();
        for _ in 0..2 {
            let api = pool
                .checkout(
                    &super::super::model_context::ModelContext::for_path(path.clone(), 6).unwrap(),
                    "eng+khm",
                    1,
                )
                .expect("initialize configured language session");
            let word = "xbergsecondaryloadprobe";
            assert_eq!(api.is_valid_word(word).unwrap(), 0, "the primary must reject the probe");
            assert_eq!(api.word_dictionary().is_valid_word(word), Some(false));
        }
        assert_eq!(super::super::dictionary::secondary_initialization_count() - before, 1);
    }

    #[test]
    fn retry_primary_model_replacement_never_reuses_the_old_pooled_engine() {
        use super::super::model_context::ModelContext;
        use crate::ocr::types::TesseractConfig;

        let root = tempfile::tempdir().unwrap();
        let config = TesseractConfig {
            language: "xberg_retry_pool_fixture".into(),
            tessdata_path: Some(root.path().into()),
            psm: 3,
            ..Default::default()
        };
        let primary = root.path().join(format!("{}.traineddata", config.language));
        for file in [
            &primary,
            &root.path().join("osd.traineddata"),
            &root.path().join("chi_sim.traineddata"),
        ] {
            std::fs::write(file, b"old").unwrap();
        }
        let snapshot = || ModelContext::resolve_with_retry(&config, Some(75.0)).unwrap();
        let pool = ResourcePool::new(1);
        let checkout = |models: &ModelContext, handle| {
            pool.checkout::<(), _>(ApiKey::for_models(models, &config.language, config.oem), || Ok(handle))
                .unwrap()
        };
        let before = snapshot();
        drop(checkout(&before, 1));
        let reused = checkout(&snapshot(), 2);
        assert_eq!(*reused, 1);
        drop(reused);

        std::fs::write(&primary, b"new").unwrap();
        let after = snapshot();
        assert_eq!(*checkout(&after, 2), 2);
    }

    #[test]
    fn osd_pool_and_result_keys_change_when_only_english_changes() {
        use super::super::model_context::ModelContext;
        use crate::ocr::types::TesseractConfig;

        let root = tempfile::tempdir().unwrap();
        let english = root.path().join("eng.traineddata");
        std::fs::write(&english, b"old").unwrap();
        std::fs::write(root.path().join("osd.traineddata"), b"same OSD").unwrap();
        let config = TesseractConfig {
            language: "eng".into(),
            tessdata_path: Some(root.path().into()),
            psm: 1,
            ..Default::default()
        };
        let check = |resolve: &dyn Fn() -> ModelContext| {
            std::fs::write(&english, b"old").unwrap();
            let old = resolve();
            let pool = ResourcePool::new(1);
            let checkout = |models: &ModelContext, value| {
                pool.checkout::<(), _>(ApiKey::for_models(models, "eng", config.oem), || Ok(value))
                    .unwrap()
            };
            drop(checkout(&old, 1));
            assert_eq!(*checkout(&resolve(), 2), 1);
            std::fs::write(&english, b"new").unwrap();
            let new = resolve();
            assert_eq!(old.osd_revision, new.osd_revision);
            assert_ne!(old.result_key(&config), new.result_key(&config));
            assert_eq!(*checkout(&new, 2), 2);
        };
        check(&|| ModelContext::resolve_with_retry(&config, None).unwrap());
        check(&|| ModelContext::for_provisioned(&config).unwrap());
    }

    #[test]
    fn a_model_replaced_in_place_never_reuses_the_engine_built_from_the_old_one() {
        use super::super::model_context::ModelContext;
        use crate::ocr::types::TesseractConfig;

        let root = tempfile::tempdir().unwrap();
        let english = root.path().join("eng.traineddata");
        std::fs::write(&english, b"first model").unwrap();
        let directory = root.path().to_str().unwrap().to_owned();
        let models = |directory: String| {
            ModelContext::for_provisioned(&TesseractConfig {
                language: "eng".into(),
                tessdata_path: Some(directory.into()),
                psm: 3,
                ..Default::default()
            })
            .unwrap()
        };
        let pool = ResourcePool::new(1);
        let checkout = |models: &ModelContext, handle| {
            pool.checkout::<(), _>(ApiKey::for_models(models, "eng", 1), || Ok(handle))
                .unwrap()
        };

        drop(checkout(&models(directory.clone()), 1));
        let spelled_otherwise = format!("{directory}{}", std::path::MAIN_SEPARATOR);
        assert_eq!(
            *checkout(&models(spelled_otherwise), 2),
            1,
            "one directory shares its engines"
        );
        // ~keep A different length: two writes within one clock tick can share a modification time.
        std::fs::write(&english, b"a replaced model").unwrap();
        assert_eq!(*checkout(&models(directory), 2), 2);
    }

    #[test]
    fn should_keep_requested_engine_modes_separate_in_pool_keys() {
        let pool = ResourcePool::new(1);
        let key = |oem| ApiKey {
            tessdata_path: "models".into(),
            language: "eng".into(),
            oem,
            osd_revision: None,
            primary_revision: None,
            identity: None,
        };
        drop(pool.checkout::<(), _>(key(1), || Ok(1)).unwrap());
        let reused = pool
            .checkout::<(), _>(key(1), || panic!("matching mode must reuse its handle"))
            .unwrap();
        assert_eq!(*reused, 1);
        drop(reused);
        let automatic = pool.checkout::<(), _>(key(3), || Ok(3)).unwrap();
        assert_eq!(*automatic, 3);
        assert_eq!(pool.counts(), (1, 0));
    }

    #[test]
    fn a_waiter_gives_up_when_its_stop_condition_fires_while_the_pool_is_full() {
        let pool = ResourcePool::new(1);
        let _held = pool.checkout::<(), _>("eng", || Ok(1)).unwrap();
        let stopped = std::sync::atomic::AtomicBool::new(false);
        let started = web_time::Instant::now();
        let result = std::thread::scope(|scope| {
            let waiter = scope.spawn(|| {
                pool.checkout_until("deu", || stopped.load(Ordering::SeqCst).then_some("stopped"), || Ok(2))
                    .map(|lease| *lease)
            });
            std::thread::sleep(std::time::Duration::from_millis(150));
            assert!(!waiter.is_finished(), "the waiter must block while nothing stops it");
            stopped.store(true, Ordering::SeqCst);
            waiter.join().unwrap()
        });
        assert_eq!(result, Err("stopped"));
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        assert_eq!(pool.counts(), (1, 0), "an abandoned wait must not take a slot");
    }

    #[cfg(feature = "ocr-tesseract-bundled-eng")]
    pub(super) fn bundled_tessdata() -> tempfile::TempDir {
        let directory = tempfile::tempdir().expect("temporary native model directory");
        std::fs::write(
            directory.path().join("eng.traineddata"),
            xberg_tesseract::bundled_eng_traineddata().expect("bundled English model"),
        )
        .expect("materialize bundled English model");
        directory
    }

    #[test]
    #[cfg(feature = "ocr-tesseract-bundled-eng")]
    fn should_release_native_capacity_after_unavailable_engine_initialization() {
        let directory = bundled_tessdata();
        let path = directory.path().to_str().expect("UTF-8 native model path");
        let pool = TesseractApiPool::with_capacity(1);
        for unavailable in [0, 2] {
            let lstm = pool
                .checkout(
                    &super::super::model_context::ModelContext::for_path(path.into(), 6).unwrap(),
                    "eng",
                    1,
                )
                .expect("LSTM mode initializes");
            assert_eq!(lstm.get_int_variable("tessedit_ocr_engine_mode").unwrap(), 1);
            drop(lstm);
            assert_eq!(pool.resources.counts(), (0, 1));
            assert!(
                pool.checkout(
                    &super::super::model_context::ModelContext::for_path(path.into(), 6).unwrap(),
                    "eng",
                    unavailable
                )
                .is_err()
            );
            assert_eq!(pool.resources.counts(), (0, 0));
        }
        let automatic = pool
            .checkout(
                &super::super::model_context::ModelContext::for_path(path.into(), 6).unwrap(),
                "eng",
                3,
            )
            .expect("default mode initializes after failure");
        assert_eq!(automatic.get_int_variable("tessedit_ocr_engine_mode").unwrap(), 1);
        drop(automatic);
        assert_eq!(pool.resources.counts(), (0, 1));
    }

    #[test]
    fn should_reject_invalid_engine_mode_before_native_initialization() {
        let pool = TesseractApiPool::with_capacity(1);
        assert!(matches!(
            pool.checkout(
                &super::super::model_context::ModelContext::for_path(String::new(), 6).unwrap(),
                "eng",
                4
            ),
            Err(OcrError::InvalidConfiguration(_))
        ));
        assert_eq!(pool.resources.counts(), (0, 0));
    }

    #[test]
    fn total_checked_out_and_idle_never_exceeds_capacity() {
        let pool = ResourcePool::new(4);
        let peak = Arc::new(AtomicUsize::new(0));
        let mut threads = Vec::new();
        for key in 0..12 {
            let pool = Arc::clone(&pool);
            let peak = Arc::clone(&peak);
            threads.push(thread::spawn(move || {
                let lease = pool.checkout::<(), _>(key, || Ok(key)).unwrap();
                let (checked_out, idle) = pool.counts();
                peak.fetch_max(checked_out + idle, Ordering::SeqCst);
                thread::yield_now();
                drop(lease);
            }));
        }
        for thread in threads {
            thread.join().unwrap();
        }
        assert!(peak.load(Ordering::SeqCst) <= 4);
        let (checked_out, idle) = pool.counts();
        assert_eq!(checked_out, 0);
        assert!(idle <= 4);
    }

    #[test]
    fn key_switch_evicts_an_idle_mismatch() {
        let pool = ResourcePool::new(1);
        drop(pool.checkout::<(), _>("eng", || Ok(1)).unwrap());
        let german = pool.checkout::<(), _>("deu", || Ok(2)).unwrap();
        assert_eq!(*german, 2);
        let (checked_out, idle) = pool.counts();
        assert_eq!((checked_out, idle), (1, 0));
    }

    #[test]
    fn alternating_keys_reuse_idle_handles_when_both_fit() {
        let pool = ResourcePool::new(2);
        drop(pool.checkout::<(), _>("eng", || Ok(1)).unwrap());
        drop(pool.checkout::<(), _>("deu", || Ok(2)).unwrap());
        assert_eq!(pool.counts(), (0, 2));
        let english = pool
            .checkout::<(), _>("eng", || panic!("English handle should be idle"))
            .unwrap();
        assert_eq!(*english, 1);
    }

    #[test]
    fn a_full_pool_evicts_the_least_recently_released_idle_handle() {
        let pool = ResourcePool::new(2);
        drop(pool.checkout::<(), _>("eng", || Ok(1)).unwrap());
        drop(pool.checkout::<(), _>("deu", || Ok(2)).unwrap());
        assert_eq!(pool.counts(), (0, 2));

        let french = pool.checkout::<(), _>("fra", || Ok(3)).unwrap();
        assert_eq!(pool.counts(), (1, 1));
        let german = pool
            .checkout::<(), _>("deu", || panic!("the newer German handle should have stayed idle"))
            .unwrap();
        assert_eq!((*french, *german), (3, 2));
        drop(german);
        drop(french);

        let english = pool.checkout::<(), _>("eng", || Ok(4)).unwrap();
        assert_eq!(*english, 4, "the older English handle should have been evicted");
    }

    #[test]
    fn reusing_an_idle_handle_makes_it_the_most_recently_released() {
        let pool = ResourcePool::new(2);
        drop(pool.checkout::<(), _>("eng", || Ok(1)).unwrap());
        drop(pool.checkout::<(), _>("deu", || Ok(2)).unwrap());
        drop(
            pool.checkout::<(), _>("eng", || panic!("English handle should be idle"))
                .unwrap(),
        );

        let french = pool.checkout::<(), _>("fra", || Ok(3)).unwrap();
        let english = pool
            .checkout::<(), _>("eng", || panic!("the reused English handle should have stayed idle"))
            .unwrap();
        assert_eq!((*french, *english), (3, 1));
    }

    #[test]
    fn a_matching_checkout_takes_the_most_recently_released_handle() {
        let pool = ResourcePool::new(2);
        let first = pool.checkout::<(), _>("eng", || Ok(1)).unwrap();
        let second = pool.checkout::<(), _>("eng", || Ok(2)).unwrap();
        drop(first);
        drop(second);

        let reused = pool
            .checkout::<(), _>("eng", || panic!("an English handle should be idle"))
            .unwrap();
        assert_eq!(*reused, 2);
    }

    #[test]
    fn constructor_failure_releases_reservation() {
        let pool = ResourcePool::<&str, usize>::new(1);
        assert!(pool.checkout("eng", || Err::<usize, _>("failed")).is_err());
        assert_eq!(pool.counts(), (0, 0));
        assert!(pool.checkout::<(), _>("eng", || Ok(1)).is_ok());
    }

    #[test]
    fn discarded_resource_releases_capacity_without_reuse() {
        let pool = ResourcePool::new(1);
        let lease = pool.checkout::<(), _>("eng", || Ok(1)).unwrap();
        lease.discard();
        assert_eq!(pool.counts(), (0, 0));

        let replacement = pool.checkout::<(), _>("eng", || Ok(2)).unwrap();
        assert_eq!(*replacement, 2);
    }

    #[test]
    fn constructor_panic_releases_reservation() {
        let pool = ResourcePool::<&str, usize>::new(1);
        let result = std::panic::catch_unwind({
            let pool = Arc::clone(&pool);
            move || {
                let _ = pool.checkout::<(), _>("eng", || panic!("constructor panic"));
            }
        });
        assert!(result.is_err());
        assert_eq!(pool.counts(), (0, 0));
        assert!(pool.checkout::<(), _>("eng", || Ok(1)).is_ok());
    }

    #[test]
    fn successful_release_reset_retains_resource() {
        let pool = ResourcePool::new(1);
        let reset_count = AtomicUsize::new(0);
        let mut lease = pool.checkout::<(), _>("eng", || Ok(1)).unwrap();
        lease.release_with(|value| {
            assert_eq!(*value, 1);
            reset_count.fetch_add(1, Ordering::SeqCst);
            true
        });

        assert_eq!(reset_count.load(Ordering::SeqCst), 1);
        assert_eq!(pool.counts(), (0, 1));
        let reused = pool.checkout::<(), _>("eng", || Ok(2)).unwrap();
        assert_eq!(*reused, 1);
    }

    #[test]
    fn failed_release_reset_discards_resource() {
        let pool = ResourcePool::new(1);
        let mut lease = pool.checkout::<(), _>("eng", || Ok(1)).unwrap();
        lease.release_with(|_| false);

        assert_eq!(pool.counts(), (0, 0));
        let replacement = pool.checkout::<(), _>("eng", || Ok(2)).unwrap();
        assert_eq!(*replacement, 2);
    }

    #[test]
    fn failed_release_reset_drops_resource_before_reopening_capacity() {
        struct DropCounter(Arc<AtomicUsize>);

        impl Drop for DropCounter {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }

        let pool = ResourcePool::new(1);
        let drops = Arc::new(AtomicUsize::new(0));
        let mut lease = pool
            .checkout::<(), _>("eng", || Ok(DropCounter(Arc::clone(&drops))))
            .unwrap();
        lease.release_with(|_| false);

        assert_eq!(drops.load(Ordering::SeqCst), 1);
        assert_eq!(pool.counts(), (0, 0));
    }

    #[test]
    fn release_reset_panic_discards_resource_and_releases_capacity() {
        let pool = ResourcePool::new(1);
        let result = std::panic::catch_unwind({
            let pool = Arc::clone(&pool);
            move || {
                let mut lease = pool.checkout::<(), _>("eng", || Ok(1)).unwrap();
                lease.release_with(|_| panic!("reset panic"));
            }
        });

        assert!(result.is_err());
        assert_eq!(pool.counts(), (0, 0));
        assert!(pool.checkout::<(), _>("eng", || Ok(2)).is_ok());
    }
    fn dictionary_key(path: &str, language: &str, oem: u8) -> ApiKey {
        ApiKey {
            tessdata_path: path.into(),
            language: language.to_owned(),
            oem,
            osd_revision: None,
            primary_revision: None,
            identity: None,
        }
    }

    #[test]
    fn should_separate_secondary_caches_by_primary_session_identity_gh2306() {
        let pool = ResourcePool::new(1);
        let loads = std::cell::Cell::new(0);
        for (path, language, oem, expected) in [
            ("models-a", "ita+eng", 1, 1),
            ("models-a", "ita+eng", 1, 1),
            ("models-b", "ita+eng", 1, 2),
            ("models-b", "ita+eng", 3, 3),
            ("models-b", "fra+eng", 3, 4),
            ("models-b", "eng+ita", 3, 5),
        ] {
            let lease = pool
                .checkout::<(), _>(dictionary_key(path, language, oem), || {
                    Ok(super::super::dictionary::SecondaryDictionaries::new(
                        path, language, oem,
                    ))
                })
                .unwrap();
            let secondary = language.split('+').nth(1).unwrap();
            let engine = lease.initialize(0, |actual_path, actual_language, actual_oem| {
                assert_eq!(
                    (actual_path, actual_language, actual_oem),
                    (path, secondary, i32::from(oem))
                );
                loads.set(loads.get() + 1);
                Some(loads.get())
            });
            assert_eq!(engine, Some(&expected));
        }
        assert_eq!(loads.get(), 5);
        assert_eq!(pool.counts(), (0, 1));
    }

    #[test]
    fn should_drop_secondary_engines_when_primary_session_is_evicted_gh2306() {
        struct Engine(std::sync::Arc<AtomicUsize>);
        impl Drop for Engine {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        let pool = ResourcePool::new(1);
        let dropped = Arc::new(AtomicUsize::new(0));
        let session = pool
            .checkout::<(), _>(dictionary_key("models-a", "ita+eng", 1), || {
                Ok(super::super::dictionary::SecondaryDictionaries::new(
                    "models-a", "ita+eng", 1,
                ))
            })
            .unwrap();
        assert!(
            session
                .initialize(0, |_, _, _| Some(Engine(Arc::clone(&dropped))))
                .is_some()
        );
        drop(session);
        assert_eq!(
            dropped.load(Ordering::SeqCst),
            0,
            "idle primary must retain its dictionary"
        );
        let replacement = pool
            .checkout::<(), _>(dictionary_key("models-b", "ita+eng", 1), || {
                assert_eq!(
                    dropped.load(Ordering::SeqCst),
                    1,
                    "eviction must release the secondary before replacement"
                );
                Ok(super::super::dictionary::SecondaryDictionaries::<Engine>::new(
                    "models-b", "ita+eng", 1,
                ))
            })
            .unwrap();
        assert_eq!(pool.counts(), (1, 0));
        drop(replacement);
        assert_eq!(dropped.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn should_bound_concurrent_secondary_engines_to_pooled_sessions_gh2306() {
        let pool = ResourcePool::new(2);
        let loads = Arc::new(AtomicUsize::new(0));
        let ready = Arc::new(std::sync::Barrier::new(2));
        let mut workers = Vec::new();
        for _ in 0..2 {
            let pool = Arc::clone(&pool);
            let loads = Arc::clone(&loads);
            let ready = Arc::clone(&ready);
            workers.push(thread::spawn(move || {
                let session = pool
                    .checkout::<(), _>(dictionary_key("models", "ita+eng+deu", 1), || {
                        Ok(super::super::dictionary::SecondaryDictionaries::new(
                            "models",
                            "ita+eng+deu",
                            1,
                        ))
                    })
                    .unwrap();
                ready.wait();
                for index in 0..2 {
                    assert!(
                        session
                            .initialize(index, |_, _, _| Some(loads.fetch_add(1, Ordering::SeqCst)))
                            .is_some()
                    );
                    assert!(
                        session
                            .initialize(index, |_, _, _| panic!("one dictionary per session/language"))
                            .is_some()
                    );
                }
                ready.wait();
            }));
        }
        for worker in workers {
            worker.join().unwrap();
        }
        assert_eq!(loads.load(Ordering::SeqCst), 4);
        assert_eq!(pool.counts(), (0, 2));
        for _ in 0..2 {
            let session = pool
                .checkout::<(), _>(dictionary_key("models", "ita+eng+deu", 1), || {
                    panic!("both warmed sessions must stay pooled")
                })
                .unwrap();
            for index in 0..2 {
                assert!(
                    session
                        .initialize(index, |_, _, _| panic!("warmed dictionaries must not reload"))
                        .is_some()
                );
            }
        }
        assert_eq!(loads.load(Ordering::SeqCst), 4);
    }
}

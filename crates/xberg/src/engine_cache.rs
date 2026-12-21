//! Process-wide cache of loaded model engines with an optional bound on the
//! number of resident engines. Least recently used engines leave first.

use std::collections::HashMap;
use std::hash::Hash;
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex, PoisonError, RwLock, RwLockWriteGuard};

use lru::LruCache;

/// Resident engines each cache keeps by default. A model is hundreds of MB to several GB
/// and its key comes from request settings, so an unbounded cache would grow with every
/// distinct model, path, revision or dtype a caller sends.
pub(crate) const DEFAULT_RESIDENT_ENGINES: NonZeroUsize = match NonZeroUsize::new(2) {
    Some(limit) => limit,
    None => NonZeroUsize::MIN,
};

/// Engines keyed by the parameters they were loaded with.
///
/// Every engine is shared through an [`Arc`], so removing it from the cache
/// frees its memory once the last caller drops its handle.
pub(crate) struct EngineCache<K, V> {
    inner: RwLock<LruCache<K, Arc<V>>>,
    /// One build slot per key being loaded; callers of the same key queue on it
    /// while callers of other keys proceed.
    building: Mutex<HashMap<K, Arc<Mutex<()>>>>,
}

impl<K: Hash + Eq + Clone, V> EngineCache<K, V> {
    /// A cache with no bound on the number of resident engines.
    #[cfg(any(test, all(not(target_arch = "wasm32"), feature = "candle-deepseek-ocr")))]
    pub(crate) fn unbounded() -> Self {
        Self {
            inner: RwLock::new(LruCache::unbounded()),
            building: Mutex::new(HashMap::new()),
        }
    }

    /// A cache that keeps at most `max_resident` engines, dropping the least recently used.
    pub(crate) fn bounded(max_resident: NonZeroUsize) -> Self {
        Self {
            inner: RwLock::new(LruCache::new(max_resident)),
            building: Mutex::new(HashMap::new()),
        }
    }

    fn write(&self) -> RwLockWriteGuard<'_, LruCache<K, Arc<V>>> {
        self.inner.write().unwrap_or_else(PoisonError::into_inner)
    }

    /// The resident engine for `key`, marking it most recently used.
    pub(crate) fn get(&self, key: &K) -> Option<Arc<V>> {
        self.write().get(key).map(Arc::clone)
    }

    /// Keep `engine` under `key`, replacing any resident one.
    #[cfg(all(test, feature = "chunking-tokenizers"))]
    pub(crate) fn insert(&self, key: K, engine: Arc<V>) {
        self.write().put(key, engine);
    }

    /// Return the resident engine for `key`, or build one with `init` and keep it.
    ///
    /// Only callers of the same key wait on a build in flight, so a second
    /// caller for that key reuses the first engine instead of building another
    /// while lookups and loads of other keys proceed. A failed build is not
    /// kept; the next caller retries. When the cache is at its bound, the least
    /// recently used engine is dropped to make room.
    pub(crate) fn get_or_try_init<E>(&self, key: K, init: impl FnOnce() -> Result<V, E>) -> Result<Arc<V>, E> {
        if let Some(engine) = self.get(&key) {
            return Ok(engine);
        }
        let slot = Arc::clone(
            self.building
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entry(key.clone())
                .or_default(),
        );
        let _building = slot.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(engine) = self.get(&key) {
            return Ok(engine);
        }
        let built = init().map(Arc::new);
        if let Ok(engine) = &built {
            self.write().put(key.clone(), Arc::clone(engine));
        }
        self.building
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&key);
        built
    }

    /// Remove every engine whose key matches `matches`. Returns the number removed.
    ///
    /// Only the callers that manage eviction (embeddings, static embeddings,
    /// reranker, sparse embeddings, late interaction) use this; gated to match,
    /// so a consumer that only calls [`Self::get_or_try_init`] (candle OCR)
    /// does not carry it as dead code.
    #[cfg(any(
        feature = "embeddings",
        feature = "static-embeddings",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction"
    ))]
    pub(crate) fn evict_where(&self, mut matches: impl FnMut(&K) -> bool) -> usize {
        let mut cache = self.write();
        let keys: Vec<K> = cache
            .iter()
            .filter(|(key, _)| matches(key))
            .map(|(key, _)| key.clone())
            .collect();
        for key in &keys {
            cache.pop(key);
        }
        keys.len()
    }

    /// Remove every engine. Returns the number removed.
    #[cfg(any(
        feature = "embeddings",
        feature = "static-embeddings",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction",
        feature = "transcription"
    ))]
    pub(crate) fn clear(&self) -> usize {
        let mut cache = self.write();
        let removed = cache.len();
        cache.clear();
        removed
    }

    /// Bound the number of resident engines, or lift the bound with `None`.
    ///
    /// Lowering the bound below the current count drops the least recently
    /// used engines at once. A caller still holding a dropped engine keeps it.
    pub(crate) fn set_limit(&self, max_resident: Option<NonZeroUsize>) {
        self.write().resize(max_resident.unwrap_or(NonZeroUsize::MAX));
    }

    /// The bound on resident engines.
    #[cfg(test)]
    pub(crate) fn limit(&self) -> NonZeroUsize {
        self.inner.read().unwrap_or_else(PoisonError::into_inner).cap()
    }

    /// The number of resident engines.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.inner.read().unwrap_or_else(PoisonError::into_inner).len()
    }

    /// Whether an engine for `key` is resident. Does not change its recency.
    #[cfg(test)]
    pub(crate) fn contains(&self, key: &K) -> bool {
        self.inner.read().unwrap_or_else(PoisonError::into_inner).contains(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(any(
        feature = "embeddings",
        feature = "static-embeddings",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction"
    ))]
    use std::sync::Weak;

    fn cache() -> EngineCache<String, u32> {
        EngineCache::unbounded()
    }

    fn load(cache: &EngineCache<String, u32>, name: &str, value: u32) -> Arc<u32> {
        cache
            .get_or_try_init(name.to_string(), || Ok::<_, ()>(value))
            .expect("init cannot fail")
    }

    #[test]
    fn bounded_cache_drops_the_least_recently_used_engine() {
        let cache: EngineCache<String, u32> = EngineCache::bounded(NonZeroUsize::MIN.saturating_add(1));
        load(&cache, "a", 1);
        load(&cache, "b", 2);
        assert!(cache.get(&"a".to_string()).is_some());
        load(&cache, "c", 3);

        assert_eq!(cache.len(), 2);
        assert!(cache.get(&"b".to_string()).is_none(), "b was least recently used");
        assert!(cache.get(&"a".to_string()).is_some());
        assert!(cache.get(&"c".to_string()).is_some());
    }

    #[test]
    fn a_third_distinct_key_evicts_the_least_recently_used_engine_by_default() {
        let cache: EngineCache<String, u32> = EngineCache::bounded(DEFAULT_RESIDENT_ENGINES);
        load(&cache, "a", 1);
        load(&cache, "b", 2);
        load(&cache, "a", 1);
        load(&cache, "c", 3);
        assert_eq!(DEFAULT_RESIDENT_ENGINES.get(), 2);
        assert_eq!(cache.len(), 2);
        assert!(cache.contains(&"a".to_string()));
        assert!(!cache.contains(&"b".to_string()));
        assert!(cache.contains(&"c".to_string()));
    }

    #[test]
    fn an_evicted_engine_stays_usable_by_a_caller_holding_it() {
        let cache: EngineCache<String, u32> = EngineCache::bounded(NonZeroUsize::MIN);
        let held = load(&cache, "a", 1);
        load(&cache, "b", 2);
        assert!(!cache.contains(&"a".to_string()), "a was evicted by b");
        assert_eq!(*held, 1);
        assert_eq!(Arc::strong_count(&held), 1, "only the caller keeps it alive");
    }

    #[test]
    fn many_distinct_keys_never_exceed_the_bound() {
        let cache: EngineCache<String, u32> = EngineCache::bounded(DEFAULT_RESIDENT_ENGINES);
        for i in 0..100 {
            load(&cache, &format!("model-{i}"), i);
            assert!(cache.len() <= DEFAULT_RESIDENT_ENGINES.get());
        }
        assert!(cache.building.lock().unwrap().is_empty(), "build slots are released");
    }

    /// Every engine cache starts bounded at the default and follows `set_engine_cache_limits`.
    /// Process-global, so this is the one test that changes the limits.
    #[test]
    fn set_engine_cache_limits_bounds_every_cache_and_defaults_to_two() {
        #[allow(clippy::vec_init_then_push)] // each push is feature-gated
        let limits = || -> Vec<(&'static str, NonZeroUsize)> {
            let mut limits = Vec::new();
            #[cfg(feature = "embeddings")]
            limits.push(("embeddings", crate::embeddings::resident_limit()));
            #[cfg(feature = "static-embeddings")]
            limits.push(("static-embeddings", crate::embeddings::static_resident_limit()));
            #[cfg(feature = "reranker")]
            limits.push(("reranker", crate::reranking::resident_limit()));
            #[cfg(feature = "sparse-embeddings")]
            limits.push(("sparse", crate::sparse_embeddings::resident_limit()));
            #[cfg(feature = "late-interaction")]
            limits.push(("late-interaction", crate::late_interaction::resident_limit()));
            #[cfg(feature = "chunking-tokenizers")]
            limits.push(("tokenizer", crate::chunking::tokenizer_cache::resident_limit()));
            #[cfg(feature = "ner-onnx")]
            limits.push(("gliner", crate::text::ner::gline::resident_limit()));
            #[cfg(all(not(target_arch = "wasm32"), feature = "ner-candle-backend"))]
            limits.push(("candle-ner", crate::text::ner::candle::resident_limit()));
            #[cfg(feature = "transcription")]
            limits.push(("whisper", crate::extractors::transcription::resident_limit()));
            #[cfg(feature = "candle-trocr")]
            limits.push(("trocr", crate::candle_ocr::trocr_backend::resident_limit()));
            #[cfg(feature = "candle-paddleocr-vl")]
            limits.push((
                "paddleocr-vl",
                crate::candle_ocr::paddleocr_vl_backend::resident_limit(),
            ));
            #[cfg(all(feature = "candle-glm-ocr", not(target_arch = "wasm32")))]
            limits.push(("glm-ocr", crate::candle_ocr::glm_ocr_backend::resident_limit()));
            #[cfg(all(feature = "candle-deepseek-ocr", not(target_arch = "wasm32")))]
            limits.push((
                "deepseek-ocr",
                crate::candle_ocr::deepseek_ocr_backend::resident_limit(),
            ));
            limits
        };

        let defaults = limits();
        assert!(!defaults.is_empty(), "no engine cache is compiled in this feature set");
        for (name, limit) in &defaults {
            assert_eq!(*limit, DEFAULT_RESIDENT_ENGINES, "{name} does not start at the default");
        }

        let five = NonZeroUsize::new(5);
        crate::set_engine_cache_limits(five);
        for (name, limit) in limits() {
            assert_eq!(Some(limit), five, "{name} ignored set_engine_cache_limits");
        }

        crate::set_engine_cache_limits(Some(DEFAULT_RESIDENT_ENGINES));
        for (name, limit) in limits() {
            assert_eq!(limit, DEFAULT_RESIDENT_ENGINES, "{name} was not restored");
        }
    }

    #[test]
    fn get_or_try_init_builds_once_per_key() {
        let cache = cache();
        let first = load(&cache, "a", 1);
        let second = cache
            .get_or_try_init("a".to_string(), || Ok::<_, ()>(99))
            .expect("init cannot fail");
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(*second, 1);
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn a_slow_load_does_not_block_another_key() {
        use std::sync::mpsc;
        use std::time::Duration;

        let cache = Arc::new(cache());
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let slow = {
            let cache = Arc::clone(&cache);
            std::thread::spawn(move || {
                cache
                    .get_or_try_init("slow".to_string(), || {
                        started_tx.send(()).unwrap();
                        release_rx.recv().unwrap();
                        Ok::<_, ()>(1)
                    })
                    .unwrap()
            })
        };
        started_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("slow init started");

        let (done_tx, done_rx) = mpsc::channel();
        let fast = {
            let cache = Arc::clone(&cache);
            std::thread::spawn(move || {
                let engine = load(&cache, "fast", 2);
                done_tx.send(()).unwrap();
                engine
            })
        };
        let finished_while_slow_loads = done_rx.recv_timeout(Duration::from_secs(5)).is_ok();
        release_tx.send(()).unwrap();
        assert_eq!(*slow.join().unwrap(), 1);
        assert_eq!(*fast.join().unwrap(), 2);
        assert!(
            finished_while_slow_loads,
            "a load of another key waited on the slow one"
        );
        assert_eq!(cache.len(), 2);
    }

    #[test]
    fn concurrent_callers_of_one_key_build_it_once() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let cache = Arc::new(cache());
        let builds = Arc::new(AtomicUsize::new(0));
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let cache = Arc::clone(&cache);
                let builds = Arc::clone(&builds);
                std::thread::spawn(move || {
                    cache
                        .get_or_try_init("a".to_string(), || {
                            builds.fetch_add(1, Ordering::SeqCst);
                            std::thread::sleep(std::time::Duration::from_millis(100));
                            Ok::<_, ()>(5)
                        })
                        .unwrap()
                })
            })
            .collect();
        let engines: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        assert_eq!(builds.load(Ordering::SeqCst), 1);
        assert!(engines.iter().all(|e| Arc::ptr_eq(e, &engines[0])));
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn get_or_try_init_keeps_nothing_when_init_fails() {
        let cache = cache();
        let result = cache.get_or_try_init("a".to_string(), || Err::<u32, _>("download failed"));
        assert_eq!(result.unwrap_err(), "download failed");
        assert_eq!(cache.len(), 0);
        assert!(
            cache.building.lock().unwrap().is_empty(),
            "a failed build left its slot behind"
        );
    }

    #[test]
    fn bound_of_n_with_n_plus_one_models_drops_the_least_recently_used() {
        let cache = cache();
        cache.set_limit(NonZeroUsize::new(2));
        load(&cache, "a", 1);
        load(&cache, "b", 2);
        // Touch "a" so "b" becomes the least recently used engine.
        load(&cache, "a", 1);
        load(&cache, "c", 3);
        assert_eq!(cache.len(), 2);
        assert!(cache.contains(&"a".to_string()));
        assert!(!cache.contains(&"b".to_string()));
        assert!(cache.contains(&"c".to_string()));
    }

    #[test]
    fn lowering_the_limit_drops_engines_at_once() {
        let cache = cache();
        load(&cache, "a", 1);
        load(&cache, "b", 2);
        load(&cache, "c", 3);
        cache.set_limit(NonZeroUsize::new(1));
        assert_eq!(cache.len(), 1);
        assert!(cache.contains(&"c".to_string()));
        cache.set_limit(None);
        load(&cache, "a", 1);
        load(&cache, "b", 2);
        assert_eq!(cache.len(), 3);
    }

    #[test]
    #[cfg(any(
        feature = "embeddings",
        feature = "static-embeddings",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction"
    ))]
    fn evict_where_removes_only_matching_keys_and_drops_the_engine() {
        let cache = cache();
        let held: Weak<u32> = Arc::downgrade(&load(&cache, "a", 1));
        load(&cache, "b", 2);
        assert!(held.upgrade().is_some());
        assert_eq!(cache.evict_where(|key| key == "a"), 1);
        assert!(held.upgrade().is_none(), "the cache held the last handle");
        assert!(!cache.contains(&"a".to_string()));
        assert!(cache.contains(&"b".to_string()));
        assert_eq!(cache.evict_where(|key| key == "a"), 0);
    }

    #[test]
    #[cfg(any(
        feature = "embeddings",
        feature = "static-embeddings",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction"
    ))]
    fn a_caller_holding_a_handle_keeps_the_engine_alive_after_eviction() {
        let cache = cache();
        let handle = load(&cache, "a", 1);
        assert_eq!(cache.clear(), 1);
        assert_eq!(*handle, 1);
        let rebuilt = load(&cache, "a", 7);
        assert!(!Arc::ptr_eq(&handle, &rebuilt), "a fresh call builds a new engine");
        assert_eq!(*rebuilt, 7);
    }

    #[test]
    #[cfg(any(
        feature = "embeddings",
        feature = "static-embeddings",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction",
        feature = "transcription"
    ))]
    fn clear_reports_the_count_and_empties_the_cache() {
        let cache = cache();
        load(&cache, "a", 1);
        load(&cache, "b", 2);
        assert_eq!(cache.clear(), 2);
        assert_eq!(cache.len(), 0);
        assert_eq!(cache.clear(), 0);
    }
}

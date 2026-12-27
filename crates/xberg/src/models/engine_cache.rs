//! Process-wide cache of loaded model engines with an optional bound on the
//! number of resident engines. Least recently used engines leave first.

use std::collections::HashMap;
use std::hash::Hash;
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex, PoisonError, RwLock, RwLockWriteGuard};

use lru::LruCache;

use crate::fork_safety;

/// Resident engines each cache keeps by default. A model is hundreds of MB to several GB
/// and its key comes from request settings, so an unbounded cache would grow with every
/// distinct model, path, revision or dtype a caller sends.
pub(crate) const DEFAULT_RESIDENT_ENGINES: NonZeroUsize = match NonZeroUsize::new(2) {
    Some(limit) => limit,
    None => NonZeroUsize::MIN,
};

/// One resident engine and the process that built it.
///
/// A forked child inherits the parent's entries, including ONNX Runtime sessions whose
/// destructors wait on the parent's dead threads. Removing an inherited entry must leak it
/// rather than drop it (GH#3849); the pid records which process may destroy the value.
struct CachedEngine<V> {
    owner_pid: u32,
    engine: Arc<V>,
}

/// Build slots for one process. A child replaces the inherited map so it can never wait on a
/// lock held by a parent thread that no longer exists.
struct BuildSlots<K> {
    owner_pid: u32,
    slots: HashMap<K, Arc<Mutex<()>>>,
}

impl<K: Hash + Eq> BuildSlots<K> {
    fn new(owner_pid: u32) -> Self {
        Self {
            owner_pid,
            slots: HashMap::new(),
        }
    }
}

/// Engines keyed by the parameters they were loaded with.
///
/// Every engine is shared through an [`Arc`], so removing it from the cache
/// frees its memory once the last caller drops its handle.
pub(crate) struct EngineCache<K, V> {
    inner: RwLock<LruCache<K, CachedEngine<V>>>,
    /// One build slot per key being loaded; callers of the same key queue on it
    /// while callers of other keys proceed.
    building: Mutex<BuildSlots<K>>,
}

impl<K: Hash + Eq + Clone, V> EngineCache<K, V> {
    /// A cache with no bound on the number of resident engines.
    #[cfg(any(test, all(not(target_arch = "wasm32"), feature = "ocr-candle-deepseek")))]
    pub(crate) fn unbounded() -> Self {
        Self {
            inner: RwLock::new(LruCache::unbounded()),
            building: Mutex::new(BuildSlots::new(fork_safety::current_pid())),
        }
    }

    /// A cache that keeps at most `max_resident` engines, dropping the least recently used.
    pub(crate) fn bounded(max_resident: NonZeroUsize) -> Self {
        Self {
            inner: RwLock::new(LruCache::new(max_resident)),
            building: Mutex::new(BuildSlots::new(fork_safety::current_pid())),
        }
    }

    fn write(&self) -> RwLockWriteGuard<'_, LruCache<K, CachedEngine<V>>> {
        self.inner.write().unwrap_or_else(PoisonError::into_inner)
    }

    fn build_slot(&self, pid: u32, key: &K) -> Arc<Mutex<()>> {
        let mut guard = self.building.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.owner_pid != pid {
            *guard = BuildSlots::new(pid);
        }
        Arc::clone(guard.slots.entry(key.clone()).or_default())
    }

    fn finish_build_slot(&self, pid: u32, key: &K) {
        let mut guard = self.building.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.owner_pid == pid {
            guard.slots.remove(key);
        }
    }

    /// The resident engine for `key`, marking it most recently used.
    pub(crate) fn get(&self, key: &K) -> Option<Arc<V>> {
        self.write().get(key).map(|entry| Arc::clone(&entry.engine))
    }

    /// Return the resident engine for `key`, or build one with `init` and keep it.
    ///
    /// Only callers of the same key wait on a build in flight, so a second
    /// caller for that key reuses the first engine instead of building another
    /// while lookups and loads of other keys proceed. A failed build is not
    /// kept; the next caller retries. When the cache is at its bound, the least
    /// recently used engine is dropped to make room.
    pub(crate) fn get_or_try_init<E>(&self, key: K, init: impl FnOnce() -> Result<V, E>) -> Result<Arc<V>, E> {
        self.get_or_try_init_for_pid(fork_safety::current_pid(), key, init)
    }

    fn get_or_try_init_for_pid<E>(&self, pid: u32, key: K, init: impl FnOnce() -> Result<V, E>) -> Result<Arc<V>, E> {
        if let Some(engine) = self.get(&key) {
            return Ok(engine);
        }
        let slot = self.build_slot(pid, &key);
        let _building = slot.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(engine) = self.get(&key) {
            return Ok(engine);
        }
        let built = init().map(Arc::new);
        if let Ok(engine) = &built {
            let replaced = self.write().push(
                key.clone(),
                CachedEngine {
                    owner_pid: pid,
                    engine: Arc::clone(engine),
                },
            );
            if let Some((_, old)) = replaced {
                Self::retire_for_pid(pid, old);
            }
        }
        self.finish_build_slot(pid, &key);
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
    pub(crate) fn evict_where(&self, matches: impl FnMut(&K) -> bool) -> usize {
        self.evict_where_for_pid(fork_safety::current_pid(), matches)
    }

    #[cfg(any(
        feature = "embeddings",
        feature = "static-embeddings",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction"
    ))]
    fn evict_where_for_pid(&self, pid: u32, mut matches: impl FnMut(&K) -> bool) -> usize {
        let mut cache = self.write();
        let keys: Vec<K> = cache
            .iter()
            .filter(|(key, _)| matches(key))
            .map(|(key, _)| key.clone())
            .collect();
        for key in &keys {
            if let Some(entry) = cache.pop(key) {
                Self::retire_for_pid(pid, entry);
            }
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
        feature = "transcription",
        feature = "ner-onnx"
    ))]
    pub(crate) fn clear(&self) -> usize {
        self.clear_for_pid(fork_safety::current_pid())
    }

    #[cfg(any(
        feature = "embeddings",
        feature = "static-embeddings",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction",
        feature = "transcription",
        feature = "ner-onnx"
    ))]
    fn clear_for_pid(&self, pid: u32) -> usize {
        let mut cache = self.write();
        let mut removed = 0;
        while let Some((_, entry)) = cache.pop_lru() {
            Self::retire_for_pid(pid, entry);
            removed += 1;
        }
        removed
    }

    /// Bound the number of resident engines, or lift the bound with `None`.
    ///
    /// Lowering the bound below the current count drops the least recently
    /// used engines at once. A caller still holding a dropped engine keeps it.
    pub(crate) fn set_limit(&self, max_resident: Option<NonZeroUsize>) {
        self.set_limit_for_pid(fork_safety::current_pid(), max_resident);
    }

    fn set_limit_for_pid(&self, pid: u32, max_resident: Option<NonZeroUsize>) {
        let target = max_resident.unwrap_or(NonZeroUsize::MAX);
        let mut cache = self.write();
        while cache.len() > target.get() {
            if let Some((_, entry)) = cache.pop_lru() {
                Self::retire_for_pid(pid, entry);
            }
        }
        cache.resize(target);
    }

    /// Retire an entry removed from the cache. An inherited engine is leaked instead of dropped:
    /// destroying an ONNX Runtime session in a forked child can hang on the parent's dead threads,
    /// and leaking the `Arc` keeps any clone a child caller still holds from becoming the last one.
    fn retire_for_pid(pid: u32, entry: CachedEngine<V>) {
        fork_safety::drop_or_leak_for_pid(pid, entry.owner_pid, entry.engine);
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
        assert!(
            cache.building.lock().unwrap().slots.is_empty(),
            "build slots are released"
        );
    }

    #[allow(clippy::vec_init_then_push)] // each push is feature-gated
    fn resident_limits() -> Vec<(&'static str, NonZeroUsize)> {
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
        #[cfg(feature = "ocr-candle-trocr")]
        limits.push(("trocr", crate::candle_ocr::trocr_backend::resident_limit()));
        #[cfg(feature = "ocr-candle-paddleocr-vl")]
        limits.push((
            "paddleocr-vl",
            crate::candle_ocr::paddleocr_vl_backend::resident_limit(),
        ));
        #[cfg(all(feature = "ocr-candle-glm", not(target_arch = "wasm32")))]
        limits.push(("glm-ocr", crate::candle_ocr::glm_ocr_backend::resident_limit()));
        #[cfg(all(feature = "ocr-candle-deepseek", not(target_arch = "wasm32")))]
        limits.push((
            "deepseek-ocr",
            crate::candle_ocr::deepseek_ocr_backend::resident_limit(),
        ));
        limits
    }

    /// Every engine cache starts bounded at the default and follows `set_engine_cache_limits`.
    /// The limits are process-global, so every test that changes them is serialized.
    #[test]
    #[serial_test::serial(engine_cache_limits)]
    fn set_engine_cache_limits_bounds_every_cache_and_defaults_to_two() {
        let defaults = resident_limits();
        assert!(!defaults.is_empty(), "no engine cache is compiled in this feature set");
        for (name, limit) in &defaults {
            assert_eq!(*limit, DEFAULT_RESIDENT_ENGINES, "{name} does not start at the default");
        }

        let five = NonZeroUsize::new(5);
        crate::set_engine_cache_limits(five);
        for (name, limit) in resident_limits() {
            assert_eq!(Some(limit), five, "{name} ignored set_engine_cache_limits");
        }

        crate::set_engine_cache_limits(Some(DEFAULT_RESIDENT_ENGINES));
        for (name, limit) in resident_limits() {
            assert_eq!(limit, DEFAULT_RESIDENT_ENGINES, "{name} was not restored");
        }
    }

    #[test]
    #[serial_test::serial(engine_cache_limits)]
    fn set_engine_cache_limit_maps_none_zero_and_positive_values() {
        let cases = [
            (None, NonZeroUsize::MAX),
            (Some(0), NonZeroUsize::MIN),
            (Some(3), NonZeroUsize::MIN.saturating_add(2)),
        ];
        for (requested, expected) in cases {
            crate::set_engine_cache_limit(requested);
            let limits = resident_limits();
            assert!(!limits.is_empty(), "no engine cache is compiled in this feature set");
            for (name, limit) in limits {
                assert_eq!(limit, expected, "{name} after set_engine_cache_limit({requested:?})");
            }
        }

        crate::set_engine_cache_limits(Some(DEFAULT_RESIDENT_ENGINES));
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
            cache.building.lock().unwrap().slots.is_empty(),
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

    struct DropProbe(std::sync::Arc<std::sync::atomic::AtomicUsize>);

    impl Drop for DropProbe {
        fn drop(&mut self) {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    #[test]
    fn a_forked_child_eviction_leaks_the_inherited_engine() {
        let drops = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let cache: EngineCache<String, DropProbe> = EngineCache::bounded(NonZeroUsize::MIN);
        let parent_engine = cache
            .get_or_try_init_for_pid(100, "parent".to_string(), || Ok::<_, ()>(DropProbe(drops.clone())))
            .expect("parent engine");
        let parent_weak = std::sync::Arc::downgrade(&parent_engine);
        drop(parent_engine);

        let child_engine = cache
            .get_or_try_init_for_pid(200, "child".to_string(), || Ok::<_, ()>(DropProbe(drops.clone())))
            .expect("child engine");
        assert_eq!(
            drops.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "inherited engine was dropped"
        );
        assert!(
            parent_weak.upgrade().is_some(),
            "leaked inherited engine stays alive for inherited clones"
        );
        assert!(cache.get(&"child".to_string()).is_some());
        drop(child_engine);
        cache
            .get_or_try_init_for_pid(200, "third".to_string(), || Ok::<_, ()>(DropProbe(drops.clone())))
            .expect("third engine evicts the child-owned one");
        assert_eq!(
            drops.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "child-owned engine drops normally"
        );
    }

    #[test]
    fn a_forked_child_limit_change_leaks_inherited_engines_and_keeps_child_limit() {
        let drops = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let cache: EngineCache<String, DropProbe> = EngineCache::bounded(NonZeroUsize::new(3).unwrap());
        for key in ["a", "b", "c"] {
            cache
                .get_or_try_init_for_pid(100, key.to_string(), || Ok::<_, ()>(DropProbe(drops.clone())))
                .expect("parent engine");
        }
        cache.set_limit_for_pid(200, NonZeroUsize::new(1));
        assert_eq!(cache.len(), 1);
        assert_eq!(
            drops.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "inherited engines were dropped by the limit change"
        );
        assert_eq!(cache.limit(), NonZeroUsize::new(1).unwrap());
    }

    #[test]
    #[cfg(any(
        feature = "embeddings",
        feature = "static-embeddings",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction"
    ))]
    fn a_forked_child_clear_and_evict_leak_inherited_engines() {
        let drops = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let cache: EngineCache<String, DropProbe> = EngineCache::unbounded();
        cache
            .get_or_try_init_for_pid(100, "keep".to_string(), || Ok::<_, ()>(DropProbe(drops.clone())))
            .expect("parent keep");
        cache
            .get_or_try_init_for_pid(100, "evict".to_string(), || Ok::<_, ()>(DropProbe(drops.clone())))
            .expect("parent evict");

        assert_eq!(cache.evict_where_for_pid(200, |key| key == "evict"), 1);
        assert_eq!(cache.clear_for_pid(200), 1);
        assert_eq!(cache.len(), 0);
        assert_eq!(
            drops.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "inherited engines were dropped"
        );

        cache
            .get_or_try_init_for_pid(200, "child".to_string(), || Ok::<_, ()>(DropProbe(drops.clone())))
            .expect("child engine");
        assert_eq!(cache.clear_for_pid(200), 1);
        assert_eq!(
            drops.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "child-owned engine drops normally"
        );
    }

    #[cfg(all(
        unix,
        not(target_arch = "wasm32"),
        any(
            feature = "embeddings",
            feature = "static-embeddings",
            feature = "reranker",
            feature = "sparse-embeddings",
            feature = "late-interaction"
        )
    ))]
    #[test]
    fn a_real_fork_child_clears_and_evicts_inherited_engines_without_hanging() {
        let drops = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let cache: EngineCache<String, DropProbe> = EngineCache::unbounded();
        for key in ["parent", "other"] {
            cache
                .get_or_try_init(key.to_string(), || Ok::<_, ()>(DropProbe(drops.clone())))
                .expect("parent engine");
        }
        let code = crate::fork_safety::run_forked(|| {
            let evicted = cache.evict_where(|key| key == "parent");
            let cleared = cache.clear();
            let dropped = drops.load(std::sync::atomic::Ordering::SeqCst);
            if evicted == 1 && cleared == 1 && dropped == 0 {
                0
            } else {
                1
            }
        });
        assert_eq!(
            code, 0,
            "child must leak inherited engines instead of hanging or dropping them"
        );
        assert_eq!(drops.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(cache.clear(), 2);
        assert_eq!(
            drops.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "parent-owned engines still drop normally"
        );
    }

    #[test]
    fn a_forked_child_replaces_inherited_build_slots() {
        let cache = cache();
        let inherited = cache.build_slot(100, &"held".to_string());
        let _guard = inherited.lock().unwrap();
        // The child must not queue on the parent's locked slot.
        let child_slot = cache.build_slot(200, &"held".to_string());
        assert!(!Arc::ptr_eq(&inherited, &child_slot));
        assert!(child_slot.try_lock().is_ok());
        assert_eq!(cache.building.lock().unwrap().owner_pid, 200);
    }
}

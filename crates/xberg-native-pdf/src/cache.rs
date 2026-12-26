//! General-purpose caching utilities.
//!
//! This module contains cache types and helper traits that are used across
//! multiple modules (e.g., `document`, `fonts::cmap`).

use std::collections::HashMap;
use std::sync::Mutex;

/// Extension trait for Mutex to recover from poisoned locks.
///
/// When a thread panics while holding a Mutex, the lock becomes "poisoned"
/// and the standard `.lock().unwrap()` would cascade panics. This trait
/// provides `.lock_or_recover()` which discards the poison flag and returns
/// the inner data, since the Mutexes in PdfDocument protect caches and
/// bookkeeping (not safety-critical invariants).
pub(crate) trait MutexExt<T> {
    /// Lock the mutex, recovering from poison if needed.
    fn lock_or_recover(&self) -> std::sync::MutexGuard<'_, T>;
}

impl<T> MutexExt<T> for Mutex<T> {
    fn lock_or_recover(&self) -> std::sync::MutexGuard<'_, T> {
        self.lock().unwrap_or_else(|poisoned| {
            crate::diagnostics::diag_warn!("mutex was poisoned by a panicking thread; recovering");
            poisoned.into_inner()
        })
    }
}

/// Entry-count-bounded cache with LRU-style eviction.
///
/// Used for caches where estimating per-entry byte size is impractical
/// (e.g., `Vec<TextSpan>`, `Vec<PdfImage>`). On insert, when at capacity,
/// the least-recently-used entry is evicted. `get()` promotes the accessed
/// key to the most-recently-used position so hot entries survive eviction.
/// [`Self::with_byte_budget`] adds a byte bound on top of the entry bound for
/// values whose size is cheap to read, evicting in the same order.
pub(crate) struct BoundedEntryCache<K: Eq + std::hash::Hash + Copy, V> {
    map: HashMap<K, (V, u64)>,
    /// Keys by the tick of their last use; the first entry is the least recently used.
    recency: std::collections::BTreeMap<u64, K>,
    next_tick: u64,
    max_entries: usize,
    weigh: fn(&V) -> usize,
    max_bytes: usize,
    used_bytes: usize,
}

impl<K: Eq + std::hash::Hash + Copy, V> BoundedEntryCache<K, V> {
    pub(crate) fn new(max_entries: usize) -> Self {
        Self::with_byte_budget(max_entries, usize::MAX, |_| 0)
    }

    /// A cache that also keeps the summed `weigh` of its entries at or below `max_bytes`.
    /// A value heavier than `max_bytes` on its own is not stored and evicts nothing.
    pub(crate) fn with_byte_budget(max_entries: usize, max_bytes: usize, weigh: fn(&V) -> usize) -> Self {
        Self {
            map: HashMap::new(),
            recency: std::collections::BTreeMap::new(),
            next_tick: 0,
            max_entries,
            weigh,
            max_bytes,
            used_bytes: 0,
        }
    }

    fn tick(&mut self) -> u64 {
        let tick = self.next_tick;
        self.next_tick += 1;
        tick
    }

    pub(crate) fn get(&mut self, key: &K) -> Option<&V> {
        let tick = self.tick();
        let entry = self.map.get_mut(key)?;
        self.recency.remove(&entry.1);
        entry.1 = tick;
        self.recency.insert(tick, *key);
        Some(&entry.0)
    }

    pub(crate) fn insert(&mut self, key: K, value: V) {
        // On re-insert: drop the old value first so the new one is stored at the
        // most-recently-used position with its own weight. With the old entry gone the
        // map is below `max_entries`, so a count-only cache evicts nothing for it. ~keep
        if let Some((old, old_tick)) = self.map.remove(&key) {
            self.used_bytes -= (self.weigh)(&old);
            self.recency.remove(&old_tick);
        }
        let bytes = (self.weigh)(&value);
        if bytes > self.max_bytes {
            return;
        }
        while self.map.len() >= self.max_entries || self.used_bytes + bytes > self.max_bytes {
            let Some((_, old_key)) = self.recency.pop_first() else {
                break;
            };
            if let Some((old, _)) = self.map.remove(&old_key) {
                self.used_bytes -= (self.weigh)(&old);
            }
        }
        let tick = self.tick();
        self.used_bytes += bytes;
        self.map.insert(key, (value, tick));
        self.recency.insert(tick, key);
    }

    pub(crate) fn clear(&mut self) {
        self.map.clear();
        self.recency.clear();
        self.used_bytes = 0;
    }

    pub(crate) fn len(&self) -> usize {
        self.map.len()
    }
}

/// Cache bounded by an estimated byte budget that admits entries while the
/// budget lasts and never evicts.
///
/// Whole-document passes read pages 0..N one after another. Under LRU or FIFO
/// eviction a budget smaller than the document makes every later pass miss on
/// every page, because each page is evicted before the next pass reaches it;
/// admitting until full keeps the first pages that fit warm for every pass. ~keep
pub(crate) struct AdmissionBudgetCache<K: Eq + std::hash::Hash, V> {
    map: HashMap<K, (V, usize)>,
    used_bytes: usize,
    budget_bytes: usize,
}

impl<K: Eq + std::hash::Hash, V> AdmissionBudgetCache<K, V> {
    pub(crate) fn new(budget_bytes: usize) -> Self {
        Self {
            map: HashMap::new(),
            used_bytes: 0,
            budget_bytes,
        }
    }

    pub(crate) fn get(&self, key: &K) -> Option<&V> {
        self.map.get(key).map(|(value, _)| value)
    }

    /// Whether [`Self::insert`] would store an entry of `bytes` under `key`.
    pub(crate) fn admits(&self, key: &K, bytes: usize) -> bool {
        let replaced = self.map.get(key).map_or(0, |(_, bytes)| *bytes);
        bytes <= self.budget_bytes - (self.used_bytes - replaced)
    }

    /// The bytes in use once an entry of `bytes` is stored under `key`.
    pub(crate) fn used_bytes_with(&self, key: &K, bytes: usize) -> usize {
        let replaced = self.map.get(key).map_or(0, |(_, bytes)| *bytes);
        self.used_bytes - replaced + bytes
    }

    /// Store `value` under `key`, replacing an existing entry, when the budget
    /// still fits it. Returns whether the value was stored; a value that does
    /// not fit leaves any existing entry in place.
    pub(crate) fn insert(&mut self, key: K, value: V, bytes: usize) -> bool {
        if !self.admits(&key, bytes) {
            return false;
        }
        let replaced = self.map.get(&key).map_or(0, |(_, bytes)| *bytes);
        self.used_bytes = self.used_bytes - replaced + bytes;
        self.map.insert(key, (value, bytes));
        true
    }

    pub(crate) fn clear(&mut self) {
        self.map.clear();
        self.used_bytes = 0;
    }

    pub(crate) fn len(&self) -> usize {
        self.map.len()
    }

    pub(crate) fn used_bytes(&self) -> usize {
        self.used_bytes
    }

    pub(crate) fn budget_bytes(&self) -> usize {
        self.budget_bytes
    }
}

/// First-in first-out cache bounded by an entry count and an estimated byte budget.
///
/// It holds the most recently stored entries, for results that were just computed and are likely
/// to be read again at once even though a never-evicting cache refused them. An entry larger than
/// the whole budget is never stored.
pub(crate) struct RecentBudgetCache<K: Eq, V> {
    entries: std::collections::VecDeque<(K, V, usize)>,
    used_bytes: usize,
    max_entries: usize,
    max_bytes: usize,
}

impl<K: Eq, V> RecentBudgetCache<K, V> {
    pub(crate) fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            entries: std::collections::VecDeque::new(),
            used_bytes: 0,
            max_entries,
            max_bytes,
        }
    }

    pub(crate) fn get(&self, key: &K) -> Option<&V> {
        self.entries
            .iter()
            .find_map(|(entry_key, value, _)| (entry_key == key).then_some(value))
    }

    /// The most bytes one entry may take, 0 when the cache stores nothing.
    pub(crate) fn max_entry_bytes(&self) -> usize {
        if self.max_entries == 0 { 0 } else { self.max_bytes }
    }

    /// Store `value` under `key`, replacing an existing entry and dropping the oldest ones until
    /// the count and the bytes fit. Returns whether it was stored; a cache of no entries stores
    /// nothing, not even an entry of no bytes.
    pub(crate) fn insert(&mut self, key: K, value: V, bytes: usize) -> bool {
        if self.max_entries == 0 || bytes > self.max_bytes {
            return false;
        }
        if let Some(position) = self.entries.iter().position(|(entry_key, _, _)| *entry_key == key)
            && let Some((_, _, replaced)) = self.entries.remove(position)
        {
            self.used_bytes -= replaced;
        }
        while self.entries.len() >= self.max_entries || self.used_bytes + bytes > self.max_bytes {
            let Some((_, _, evicted)) = self.entries.pop_front() else {
                break;
            };
            self.used_bytes -= evicted;
        }
        self.used_bytes += bytes;
        self.entries.push_back((key, value, bytes));
        true
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.used_bytes = 0;
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn used_bytes(&self) -> usize {
        self.used_bytes
    }
}

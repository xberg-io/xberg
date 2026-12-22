//! Bounded global model pool for ONNX-based models.
//!
//! Expensive sessions are checked out through an RAII lease. The pool caps
//! both live leases and in-progress construction, preventing concurrent cache
//! misses from creating an unbounded number of duplicate sessions.

use std::ops::{Deref, DerefMut};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;
use web_time::Instant;

use crate::fork_safety;

/// How long a caller waits for a pooled model slot before giving up. Slots are held for one
/// inference or load, so a wait this long means the holders are stuck, not busy.
pub(crate) const MODEL_WAIT_TIMEOUT: Duration = Duration::from_secs(300);

/// The timeout error for a wait on a pooled model or its admission queue that outlasted
/// [`MODEL_WAIT_TIMEOUT`].
#[cfg(any(feature = "classification-onnx", feature = "captioning-onnx"))]
pub(crate) fn wait_timeout_error(waited: Duration) -> crate::XbergError {
    crate::XbergError::Timeout {
        elapsed_ms: u64::try_from(waited.as_millis()).unwrap_or(u64::MAX),
        limit_ms: u64::try_from(MODEL_WAIT_TIMEOUT.as_millis()).unwrap_or(u64::MAX),
    }
}

/// A pooled model and the process that built it. An inherited model owns ONNX Runtime sessions
/// whose destructors can hang in a forked child, so removing it from the pool must leak it there.
struct PooledModel<T> {
    owner_pid: u32,
    model: T,
}

struct PoolState<T> {
    owner_pid: u32,
    available: Vec<PooledModel<T>>,
    checked_out: usize,
}

/// A bounded pool of reusable model instances.
#[cfg_attr(alef, alef(skip))]
pub struct ModelCache<T: Send> {
    capacity: usize,
    state: Mutex<PoolState<T>>,
    returned: Condvar,
}

/// Exclusive model checkout that returns the model to its pool on drop.
#[cfg_attr(alef, alef(skip))]
pub(crate) struct ModelLease<'a, T: Send> {
    model: Option<PooledModel<T>>,
    cache: &'a ModelCache<T>,
}

struct ConstructionReservation<'a, T: Send> {
    cache: &'a ModelCache<T>,
    active: bool,
}

impl<T: Send> Default for ModelCache<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Send> Drop for ModelCache<T> {
    /// Leak inherited models when the owning handle is dropped in a forked child: dropping their
    /// ONNX Runtime sessions there could wait forever on the parent's dead threads (GH#3849).
    fn drop(&mut self) {
        let available = {
            let mut state = self.lock_state();
            std::mem::take(&mut state.available)
        };
        let pid = fork_safety::current_pid();
        for pooled in available {
            fork_safety::drop_or_leak_for_pid(pid, pooled.owner_pid, pooled.model);
        }
    }
}

impl<T: Send> ModelCache<T> {
    /// Create a single-instance model pool.
    pub(crate) const fn new() -> Self {
        Self::with_capacity(1)
    }

    /// Create a pool capped at `capacity` live or constructing models.
    pub(crate) const fn with_capacity(capacity: usize) -> Self {
        assert!(capacity > 0, "model cache capacity must be positive");
        Self {
            capacity,
            state: Mutex::new(PoolState {
                owner_pid: 0,
                available: Vec::new(),
                checked_out: 0,
            }),
            returned: Condvar::new(),
        }
    }

    fn lock_state(&self) -> MutexGuard<'_, PoolState<T>> {
        self.lock_state_for_pid(fork_safety::current_pid())
    }

    fn lock_state_for_pid(&self, pid: u32) -> MutexGuard<'_, PoolState<T>> {
        let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.owner_pid != pid {
            state.owner_pid = pid;
            // A parent fork during construction or a lease leaves checked_out set in the child,
            // where the parent's lease can never be returned. Reset it so the child can proceed.
            state.checked_out = 0;
        }
        state
    }

    /// Checkout a cached model, construct one within the capacity reservation,
    /// or wait until an existing lease is returned.
    #[cfg(test)]
    pub(crate) fn take_or_create<E>(&self, create_fn: impl FnOnce() -> Result<T, E>) -> Result<ModelLease<'_, T>, E> {
        self.take_or_create_matching(
            |_| true,
            create_fn,
            |_| unreachable!("the default wait is five minutes"),
        )
    }

    /// Checkout a matching cached model while preserving the global capacity.
    ///
    /// When the pool is full of idle mismatches, one mismatch is evicted before
    /// construction. If every slot is checked out or constructing, the caller
    /// waits for a return before deciding whether to reuse or evict it. The wait is bounded by
    /// [`MODEL_WAIT_TIMEOUT`]; `on_timeout` receives the time waited and builds the error.
    pub(crate) fn take_or_create_matching<E>(
        &self,
        matches: impl FnMut(&T) -> bool,
        create_fn: impl FnOnce() -> Result<T, E>,
        on_timeout: impl FnOnce(Duration) -> E,
    ) -> Result<ModelLease<'_, T>, E> {
        self.take_or_create_matching_within_for_pid(
            fork_safety::current_pid(),
            MODEL_WAIT_TIMEOUT,
            matches,
            create_fn,
            on_timeout,
        )
    }

    #[cfg(test)]
    fn take_or_create_matching_within<E>(
        &self,
        timeout: Duration,
        matches: impl FnMut(&T) -> bool,
        create_fn: impl FnOnce() -> Result<T, E>,
        on_timeout: impl FnOnce(Duration) -> E,
    ) -> Result<ModelLease<'_, T>, E> {
        self.take_or_create_matching_within_for_pid(fork_safety::current_pid(), timeout, matches, create_fn, on_timeout)
    }

    fn take_or_create_matching_within_for_pid<E>(
        &self,
        pid: u32,
        timeout: Duration,
        mut matches: impl FnMut(&T) -> bool,
        create_fn: impl FnOnce() -> Result<T, E>,
        on_timeout: impl FnOnce(Duration) -> E,
    ) -> Result<ModelLease<'_, T>, E> {
        let started = Instant::now();
        let mut state = self.lock_state_for_pid(pid);
        loop {
            if let Some(index) = state.available.iter().position(|pooled| matches(&pooled.model)) {
                let model = state.available.swap_remove(index);
                state.checked_out += 1;
                let lease = ModelLease {
                    model: Some(model),
                    cache: self,
                };
                drop(state);
                tracing::debug!(capacity = self.capacity, "Reusing pooled model");
                return Ok(lease);
            }

            let total_models = state.checked_out + state.available.len();
            if total_models < self.capacity || !state.available.is_empty() {
                let evicted = if total_models >= self.capacity {
                    state.available.pop()
                } else {
                    None
                };
                state.checked_out += 1;
                let mut reservation = ConstructionReservation {
                    cache: self,
                    active: true,
                };
                drop(state);
                if let Some(evicted) = evicted {
                    fork_safety::drop_or_leak_for_pid(pid, evicted.owner_pid, evicted.model);
                }
                tracing::debug!(capacity = self.capacity, "Creating pooled model");
                let model = create_fn()?;
                let lease = ModelLease {
                    model: Some(PooledModel { owner_pid: pid, model }),
                    cache: self,
                };
                reservation.active = false;
                return Ok(lease);
            }

            let elapsed = started.elapsed();
            let Some(remaining) = timeout.checked_sub(elapsed).filter(|remaining| !remaining.is_zero()) else {
                drop(state);
                tracing::warn!(
                    capacity = self.capacity,
                    waited_ms = elapsed.as_millis(),
                    "Timed out waiting for a pooled model"
                );
                return Err(on_timeout(elapsed));
            };
            state = self
                .returned
                .wait_timeout(state, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
    }

    fn release_reservation(&self) {
        let mut state = self.lock_state();
        state.checked_out = state.checked_out.saturating_sub(1);
        self.returned.notify_one();
    }

    fn return_model(&self, model: PooledModel<T>) {
        let mut state = self.lock_state();
        state.checked_out = state.checked_out.saturating_sub(1);
        state.available.push(model);
        self.returned.notify_one();
    }
}

impl<T: Send> Drop for ConstructionReservation<'_, T> {
    fn drop(&mut self) {
        if self.active {
            self.cache.release_reservation();
        }
    }
}

impl<T: Send> Deref for ModelLease<'_, T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        &self.model.as_ref().expect("model lease must contain a model").model
    }
}

impl<T: Send> DerefMut for ModelLease<'_, T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.model.as_mut().expect("model lease must contain a model").model
    }
}

impl<T: Send> Drop for ModelLease<'_, T> {
    fn drop(&mut self) {
        if let Some(model) = self.model.take() {
            self.cache.return_model(model);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Barrier};
    use std::time::Duration;

    #[test]
    fn concurrent_misses_never_construct_beyond_capacity() {
        let cache = Arc::new(ModelCache::with_capacity(2));
        let created = Arc::new(AtomicUsize::new(0));
        let active = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let holders = Arc::new(AtomicUsize::new(0));
        let start = Arc::new(Barrier::new(5));
        let first_two_holding = Arc::new(Barrier::new(3));
        let release_first_two = Arc::new(Barrier::new(3));

        let handles: Vec<_> = (0..4)
            .map(|_| {
                let cache = Arc::clone(&cache);
                let created = Arc::clone(&created);
                let active = Arc::clone(&active);
                let max_active = Arc::clone(&max_active);
                let holders = Arc::clone(&holders);
                let start = Arc::clone(&start);
                let first_two_holding = Arc::clone(&first_two_holding);
                let release_first_two = Arc::clone(&release_first_two);
                std::thread::spawn(move || {
                    start.wait();
                    let lease = cache
                        .take_or_create(|| {
                            created.fetch_add(1, Ordering::SeqCst);
                            Ok::<_, ()>(())
                        })
                        .unwrap();
                    let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                    max_active.fetch_max(now, Ordering::SeqCst);
                    if holders.fetch_add(1, Ordering::SeqCst) < 2 {
                        first_two_holding.wait();
                        release_first_two.wait();
                    }
                    active.fetch_sub(1, Ordering::SeqCst);
                    drop(lease);
                })
            })
            .collect();

        start.wait();
        first_two_holding.wait();
        assert_eq!(created.load(Ordering::SeqCst), 2);
        assert_eq!(active.load(Ordering::SeqCst), 2);
        release_first_two.wait();
        for handle in handles {
            handle.join().unwrap();
        }

        assert_eq!(created.load(Ordering::SeqCst), 2);
        assert_eq!(max_active.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn constructor_failure_releases_capacity_for_waiter() {
        let cache = Arc::new(ModelCache::with_capacity(1));
        let (constructor_started_tx, constructor_started_rx) = std::sync::mpsc::channel();
        let (release_constructor_tx, release_constructor_rx) = std::sync::mpsc::channel();
        let failing_cache = Arc::clone(&cache);
        let failing = std::thread::spawn(move || {
            failing_cache
                .take_or_create(|| {
                    constructor_started_tx.send(()).unwrap();
                    release_constructor_rx.recv().unwrap();
                    Err::<usize, _>("failed")
                })
                .map(|_| ())
                .unwrap_err()
        });
        constructor_started_rx.recv().unwrap();

        let waiting_cache = Arc::clone(&cache);
        let waiter = std::thread::spawn(move || {
            let lease = waiting_cache.take_or_create(|| Ok::<_, &str>(7)).unwrap();
            *lease
        });
        release_constructor_tx.send(()).unwrap();

        assert_eq!(failing.join().unwrap(), "failed");
        assert_eq!(waiter.join().unwrap(), 7);
    }

    #[test]
    fn dropped_lease_wakes_waiter_and_reuses_model() {
        let cache = Arc::new(ModelCache::with_capacity(1));
        let first = cache.take_or_create(|| Ok::<_, ()>(11)).unwrap();
        let (waiting_tx, waiting_rx) = std::sync::mpsc::channel();
        let (result_tx, result_rx) = std::sync::mpsc::channel();
        let waiting_cache = Arc::clone(&cache);
        let handle = std::thread::spawn(move || {
            waiting_tx.send(()).unwrap();
            let lease = waiting_cache.take_or_create(|| Ok::<_, ()>(99)).unwrap();
            result_tx.send(*lease).unwrap();
        });

        waiting_rx.recv().unwrap();
        assert!(matches!(
            result_rx.recv_timeout(Duration::from_millis(20)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ));
        drop(first);

        assert_eq!(result_rx.recv().unwrap(), 11);
        handle.join().unwrap();
    }

    #[test]
    fn constructor_panic_releases_capacity() {
        let cache = ModelCache::with_capacity(1);
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = cache.take_or_create(|| -> Result<usize, ()> { panic!("constructor panic") });
        }));
        assert!(panic.is_err());

        let lease = cache.take_or_create(|| Ok::<_, ()>(17)).unwrap();
        assert_eq!(*lease, 17);
    }

    #[test]
    fn consistent_nested_pool_order_makes_progress() {
        let primary = Arc::new(ModelCache::with_capacity(2));
        let classifier = Arc::new(ModelCache::with_capacity(2));
        let alternate = Arc::new(ModelCache::with_capacity(2));
        let start = Arc::new(Barrier::new(5));

        let handles: Vec<_> = (0..4)
            .map(|_| {
                let primary = Arc::clone(&primary);
                let classifier = Arc::clone(&classifier);
                let alternate = Arc::clone(&alternate);
                let start = Arc::clone(&start);
                std::thread::spawn(move || {
                    start.wait();
                    let _primary = primary.take_or_create(|| Ok::<_, ()>(())).unwrap();
                    let _classifier = classifier.take_or_create(|| Ok::<_, ()>(())).unwrap();
                    let _alternate = alternate.take_or_create(|| Ok::<_, ()>(())).unwrap();
                })
            })
            .collect();

        start.wait();
        for handle in handles {
            handle.join().unwrap();
        }
    }

    #[test]
    fn matching_checkout_reuses_only_matching_model() {
        let cache = ModelCache::with_capacity(2);
        drop(cache.take_or_create(|| Ok::<_, ()>(("a", 1))).unwrap());

        let matching = cache
            .take_or_create_matching(|model| model.0 == "a", || Ok::<_, ()>(("new", 2)), |_| ())
            .unwrap();

        assert_eq!(*matching, ("a", 1));
    }

    #[test]
    fn mismatch_is_evicted_when_pool_is_full() {
        let cache = ModelCache::with_capacity(1);
        drop(cache.take_or_create(|| Ok::<_, ()>(("old", 1))).unwrap());

        let replacement = cache
            .take_or_create_matching(|model| model.0 == "new", || Ok::<_, ()>(("new", 2)), |_| ())
            .unwrap();
        assert_eq!(*replacement, ("new", 2));
        drop(replacement);

        let reused = cache
            .take_or_create_matching(|model| model.0 == "new", || Ok::<_, ()>(("unexpected", 3)), |_| ())
            .unwrap();
        assert_eq!(*reused, ("new", 2));
    }

    #[test]
    fn evicted_model_drop_panic_releases_construction_reservation() {
        struct PanicOnDrop {
            value: usize,
            panic_on_drop: bool,
        }

        impl Drop for PanicOnDrop {
            fn drop(&mut self) {
                assert!(!self.panic_on_drop, "evicted model drop panic");
            }
        }

        let cache = ModelCache::with_capacity(1);
        drop(
            cache
                .take_or_create(|| {
                    Ok::<_, ()>(PanicOnDrop {
                        value: 1,
                        panic_on_drop: true,
                    })
                })
                .unwrap(),
        );

        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = cache.take_or_create_matching(
                |model| model.value == 2,
                || {
                    Ok::<_, ()>(PanicOnDrop {
                        value: 2,
                        panic_on_drop: false,
                    })
                },
                |_| (),
            );
        }));
        assert!(panic.is_err());

        let recovered = cache
            .take_or_create_matching(
                |_| true,
                || {
                    Ok::<_, ()>(PanicOnDrop {
                        value: 3,
                        panic_on_drop: false,
                    })
                },
                |_| (),
            )
            .unwrap();
        assert_eq!(recovered.value, 3);
    }

    #[test]
    fn retained_and_checked_out_models_share_one_capacity() {
        let cache = ModelCache::with_capacity(2);
        drop(cache.take_or_create(|| Ok::<_, ()>(1)).unwrap());
        let checked_out = cache
            .take_or_create_matching(|model| *model == 2, || Ok::<_, ()>(2), |_| ())
            .unwrap();

        let state = cache.lock_state();
        assert_eq!(state.available.len(), 1);
        assert_eq!(state.checked_out, 1);
        assert_eq!(state.available.len() + state.checked_out, 2);
        drop(state);
        drop(checked_out);
    }

    #[test]
    fn a_full_pool_gives_up_after_the_wait_limit_and_recovers_when_a_lease_returns() {
        let cache = ModelCache::with_capacity(1);
        let held = cache.take_or_create(|| Ok::<_, ()>(1)).unwrap();

        let started = Instant::now();
        let timed_out = cache.take_or_create_matching_within(
            Duration::from_millis(50),
            |_| true,
            || Ok::<_, Duration>(2),
            |waited| waited,
        );
        let waited = timed_out.err().expect("a pool held by another lease times out");
        assert!(waited >= Duration::from_millis(50), "waited only {waited:?}");
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(
            cache.lock_state().checked_out,
            1,
            "a timed-out waiter must not take a slot"
        );

        drop(held);
        let reused = cache
            .take_or_create_matching_within(Duration::from_millis(50), |_| true, || Ok::<_, ()>(2), |_| ())
            .unwrap();
        assert_eq!(*reused, 1);
    }

    struct DropProbe(std::sync::Arc<std::sync::atomic::AtomicUsize>);

    impl Drop for DropProbe {
        fn drop(&mut self) {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    #[test]
    fn a_forked_child_evicts_an_inherited_model_without_dropping_it() {
        let drops = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let cache: ModelCache<DropProbe> = ModelCache::with_capacity(1);
        let base = fork_safety::current_pid();
        let parent_pid = base.wrapping_add(1);
        let child_pid = base.wrapping_add(2);
        drop(
            cache
                .take_or_create_matching_within_for_pid(
                    parent_pid,
                    Duration::from_millis(50),
                    |_| true,
                    || Ok::<_, ()>(DropProbe(drops.clone())),
                    |_| (),
                )
                .unwrap(),
        );
        let replacement = cache
            .take_or_create_matching_within_for_pid(
                child_pid,
                Duration::from_millis(50),
                |_| false,
                || Ok::<_, ()>(DropProbe(drops.clone())),
                |_| (),
            )
            .unwrap();
        assert_eq!(
            drops.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "inherited model was dropped in the forked child"
        );
        drop(replacement);
        let third = cache
            .take_or_create_matching_within_for_pid(
                child_pid,
                Duration::from_millis(50),
                |_| false,
                || Ok::<_, ()>(DropProbe(drops.clone())),
                |_| (),
            )
            .unwrap();
        assert_eq!(
            drops.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "only the child-built model is dropped"
        );
        drop(third);
    }

    #[test]
    fn pid_mismatch_resets_an_inherited_construction_reservation() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let drops = std::sync::Arc::new(AtomicUsize::new(0));
        let cache: ModelCache<DropProbe> = ModelCache::with_capacity(1);
        let child_pid = fork_safety::current_pid();
        let parent_pid = child_pid.wrapping_add(1);
        let parent = cache
            .take_or_create_matching_within_for_pid(
                parent_pid,
                Duration::from_millis(50),
                |_| true,
                || Ok::<_, ()>(DropProbe(drops.clone())),
                |_| (),
            )
            .expect("parent lease");
        let child = cache
            .take_or_create_matching_within_for_pid(
                child_pid,
                Duration::from_millis(50),
                |_| true,
                || Ok::<_, ()>(DropProbe(drops.clone())),
                |_| (),
            )
            .expect("child must not wait on the inherited checked-out slot");
        drop(child);
        drop(parent);
        drop(cache);
        assert_eq!(drops.load(Ordering::SeqCst), 1, "only the child-owned model dropped");
    }

    #[test]
    fn dropping_a_cache_in_a_forked_child_leaks_its_inherited_models() {
        let drops = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let cache: ModelCache<DropProbe> = ModelCache::with_capacity(1);
        let other_pid = fork_safety::current_pid().wrapping_add(1);
        drop(
            cache
                .take_or_create_matching_within_for_pid(
                    other_pid,
                    Duration::from_millis(50),
                    |_| true,
                    || Ok::<_, ()>(DropProbe(drops.clone())),
                    |_| (),
                )
                .unwrap(),
        );
        let other_process_drops = drops.clone();
        // The cache is dropped in this process, whose pid differs from the model's owner pid.
        drop(cache);
        assert_eq!(
            other_process_drops.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "an inherited model must be leaked when its cache is dropped in a child"
        );
    }
}

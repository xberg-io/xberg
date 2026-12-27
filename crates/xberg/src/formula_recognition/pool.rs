//! The process-wide recognizer pool.
//!
//! ORT's `Session::run` needs `&mut Session`, so a recognizer serves one decode
//! at a time. Handing it to that decode — instead of holding a process-wide mutex
//! across inference — keeps the lock off the decode path while still building at
//! most `RECOGNIZER_SLOTS` recognizers.

use super::{
    AccelerationConfig, FailureScope, FormulaRecognizer, models_for_load, record_init_failure, record_session_outcome,
};

/// Pool state: the loaded recognizer plus the acceleration it was built with,
/// so a changed acceleration config rebuilds the sessions, like the layout
/// engine's `matches_config`.
struct PooledRecognizer {
    recognizer: FormulaRecognizer,
    acceleration: Option<AccelerationConfig>,
}

/// Recognizer slots the process may build.
///
/// One, because the paired four-client qualification measured 0.69 docs/s with a
/// single two-thread recognizer against 0.68 with two, while the second set of
/// sessions added roughly 186 MiB of peak RSS: a second recognizer buys no
/// throughput, so the pool exists to keep the lock off the decode, not to grow.
const RECOGNIZER_SLOTS: usize = 1;

/// A bounded pool of owned resources handed to one caller at a time.
///
/// The formula path stores recognizers here. ORT's `Session::run` needs
/// `&mut Session`, so a recognizer can serve one decode at a time; taking it out
/// of the pool for the decode keeps the process-wide mutex off the inference
/// call. Callers wait while every slot is borrowed instead of building a second
/// recognizer, so the slot count — not the arrival rate — bounds memory.
struct IdleResource<T> {
    owner_pid: u32,
    value: T,
}

struct ResourcePool<T> {
    owner_pid: u32,
    idle: Vec<IdleResource<T>>,
    borrowed: usize,
    capacity: usize,
}

impl<T> ResourcePool<T> {
    const fn new(capacity: usize) -> Self {
        Self::new_for_pid(0, capacity)
    }

    const fn new_for_pid(owner_pid: u32, capacity: usize) -> Self {
        Self {
            owner_pid,
            idle: Vec::new(),
            borrowed: 0,
            capacity,
        }
    }

    /// Reset state inherited from the parent's process. Waiters/borrowed counts from a parent
    /// thread that does not exist in the child would otherwise wait forever, and inherited idle
    /// resources must be leaked rather than dropped (GH#3849).
    fn ensure_pid_for_pid(&mut self, pid: u32) {
        if self.owner_pid == pid {
            return;
        }
        self.clear_idle_for_pid(pid);
        self.borrowed = 0;
        self.owner_pid = pid;
    }

    fn release(&mut self, owner_pid: u32, resource: T) {
        self.ensure_pid_for_pid(crate::fork_safety::current_pid());
        self.borrowed = self.borrowed.saturating_sub(1);
        if self.idle.len() < self.capacity {
            self.idle.push(IdleResource {
                owner_pid,
                value: resource,
            });
        } else {
            crate::fork_safety::drop_or_leak_for_pid(crate::fork_safety::current_pid(), owner_pid, resource);
        }
    }

    fn clear_idle(&mut self) {
        self.clear_idle_for_pid(crate::fork_safety::current_pid());
    }

    fn clear_idle_for_pid(&mut self, pid: u32) {
        for idle in self.idle.drain(..) {
            crate::fork_safety::drop_or_leak_for_pid(pid, idle.owner_pid, idle.value);
        }
    }
}

/// Borrow a resource `usable` accepts, building one when no slot is out and none
/// matches. Waits while every slot is borrowed.
/// Releases a build reservation on every exit path, including a panic inside `build`.
struct BuildReservation<'a, T> {
    pool: &'a std::sync::Mutex<ResourcePool<T>>,
    ready: &'a std::sync::Condvar,
    active: bool,
}

impl<'a, T> BuildReservation<'a, T> {
    const fn new(pool: &'a std::sync::Mutex<ResourcePool<T>>, ready: &'a std::sync::Condvar) -> Self {
        Self {
            pool,
            ready,
            active: true,
        }
    }

    fn disarm(mut self) {
        self.active = false;
    }
}

impl<T> Drop for BuildReservation<'_, T> {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let mut pooled = self.pool.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        pooled.ensure_pid_for_pid(crate::fork_safety::current_pid());
        pooled.borrowed = pooled.borrowed.saturating_sub(1);
        drop(pooled);
        self.ready.notify_one();
    }
}

fn acquire_resource<T, U, B>(
    pool: &std::sync::Mutex<ResourcePool<T>>,
    ready: &std::sync::Condvar,
    usable: U,
    build: B,
) -> Result<(u32, T), String>
where
    U: Fn(&T) -> bool,
    B: FnOnce() -> Result<T, String>,
{
    let pid = crate::fork_safety::current_pid();
    {
        let mut pooled = pool.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            pooled.ensure_pid_for_pid(pid);
            if let Some(index) = pooled.idle.iter().position(|idle| usable(&idle.value)) {
                let resource = pooled.idle.swap_remove(index);
                pooled.borrowed += 1;
                return Ok((resource.owner_pid, resource.value));
            }
            if pooled.borrowed == 0 {
                // Idle resources nothing accepts, and no decode can hand a usable one
                // back: replace them instead of waiting for a slot that will not free.
                pooled.clear_idle();
            }
            if pooled.borrowed < pooled.capacity && pooled.idle.is_empty() {
                // Reserve the slot, then build outside the lock so an inherited lock cannot
                // strand a forked child while a parent loads a model.
                pooled.borrowed += 1;
                break;
            }
            pooled = ready.wait(pooled).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
    let reservation = BuildReservation::new(pool, ready);
    match build() {
        Ok(resource) => {
            reservation.disarm();
            Ok((pid, resource))
        }
        Err(error) => Err(error),
    }
}

/// One decode's exclusive ownership of a pooled recognizer.
///
/// Restoring on drop, rather than after the call, returns the recognizer to the
/// pool when a decode panics — the same recovery the previous mutex's
/// `PoisonError::into_inner` provided.
pub(super) struct RecognizerLease {
    recognizer: Option<FormulaRecognizer>,
    acceleration: Option<AccelerationConfig>,
    owner_pid: u32,
}

impl RecognizerLease {
    pub(super) fn recognizer(&mut self) -> &mut FormulaRecognizer {
        self.recognizer
            .as_mut()
            .expect("a lease holds its recognizer until drop")
    }
}

impl Drop for RecognizerLease {
    fn drop(&mut self) {
        let Some(recognizer) = self.recognizer.take() else {
            return;
        };
        let mut pool = RECOGNIZERS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        pool.release(
            self.owner_pid,
            PooledRecognizer {
                recognizer,
                acceleration: self.acceleration.take(),
            },
        );
        RECOGNIZER_READY.notify_one();
    }
}

/// Process-wide recognizer pool. Lock poisoning recovers via `into_inner`: the
/// recognizer holds no cross-call state, so a panic mid-recognition leaves
/// nothing inconsistent behind.
static RECOGNIZERS: std::sync::Mutex<ResourcePool<PooledRecognizer>> =
    std::sync::Mutex::new(ResourcePool::new(RECOGNIZER_SLOTS));
static RECOGNIZER_READY: std::sync::Condvar = std::sync::Condvar::new();

#[cfg(test)]
thread_local! {
    // ~keep Use real CPU model sessions for the Auto cache key without relying on a particular GPU.
    static LOAD_TEST_MODELS_ON_CPU: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Borrow the pooled recognizer that matches `accel`, loading (model download
/// included) or rebuilding it when no idle slot does.
///
/// A rebuild reserves the slot and runs outside the pool lock, so a forked child never waits on
/// a parent-held build lock and concurrent callers still pay one download and one session build.
pub(super) fn acquire_recognizer(accel: Option<&AccelerationConfig>) -> Result<RecognizerLease, String> {
    let (owner_pid, pooled) = acquire_resource(
        &RECOGNIZERS,
        &RECOGNIZER_READY,
        |pooled| pooled.acceleration.as_ref() == accel,
        || {
            let paths = models_for_load().inspect_err(|_| record_init_failure(FailureScope::Models))?;
            #[cfg(test)]
            let test_cpu = LOAD_TEST_MODELS_ON_CPU
                .get()
                .then(crate::inference::discovery::cpu_retry_acceleration);
            #[cfg(test)]
            let load_acceleration = test_cpu.as_ref().or(accel);
            #[cfg(not(test))]
            let load_acceleration = accel;
            let loaded = FormulaRecognizer::load(&paths, load_acceleration);
            record_session_outcome(accel, loaded.is_ok());
            match loaded {
                Ok(recognizer) => Ok(PooledRecognizer {
                    recognizer,
                    acceleration: accel.cloned(),
                }),
                Err(error) => Err(format!("formula model load failed: {error}")),
            }
        },
    )?;
    Ok(RecognizerLease {
        recognizer: Some(pooled.recognizer),
        acceleration: pooled.acceleration,
        owner_pid,
    })
}

#[cfg(all(test, feature = "tokio-runtime", not(target_arch = "wasm32")))]
mod tests {
    use super::{IdleResource, ResourcePool, acquire_resource};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::sync::{Arc, Condvar, Mutex, PoisonError};
    use std::time::Duration;

    const TEST_TIMEOUT: Duration = Duration::from_secs(5);

    #[cfg(any(feature = "ocr", feature = "ocr-wasm"))]
    mod cpu_retry {
        use super::super::{LOAD_TEST_MODELS_ON_CPU, RECOGNIZERS};
        use crate::core::config::acceleration::ExecutionProviderType;
        use crate::formula_recognition::{
            FormulaModelPaths, cooldown_tests::Fixture, ensure_models, formula_crop::render_test_formula,
            recognize_crop_pooled_with, recognize_with_cpu_retry,
        };
        use crate::layout::error::LayoutError;
        use std::sync::PoisonError;
        use std::sync::atomic::{AtomicUsize, Ordering};

        static MODEL_LOADS: AtomicUsize = AtomicUsize::new(0);

        fn load_real_models() -> Result<FormulaModelPaths, String> {
            MODEL_LOADS.fetch_add(1, Ordering::SeqCst);
            ensure_models().map_err(|error| error.to_string())
        }

        struct FreshPool;

        impl FreshPool {
            fn new() -> Self {
                Self::clear_idle();
                LOAD_TEST_MODELS_ON_CPU.set(true);
                Self
            }

            fn clear_idle() {
                RECOGNIZERS.lock().unwrap_or_else(PoisonError::into_inner).clear_idle();
            }
        }

        impl Drop for FreshPool {
            fn drop(&mut self) {
                Self::clear_idle();
                LOAD_TEST_MODELS_ON_CPU.set(false);
            }
        }

        #[test]
        #[ignore = "requires ONNX Runtime and the RapidLaTeXOCR model weights"]
        #[serial_test::serial]
        fn repeated_crops_recover_through_the_same_cpu_recognizer() {
            let _fixture = Fixture::new(load_real_models);
            let _pool = FreshPool::new();
            MODEL_LOADS.store(0, Ordering::SeqCst);

            let formula = render_test_formula();
            let blank = image::RgbImage::from_pixel(96, 48, image::Rgb([255; 3]));
            let recover = |crop: &image::RgbImage| {
                let (latex, warning) = recognize_with_cpu_retry(None, |attempt| {
                    recognize_crop_pooled_with(crop, attempt, |recognizer, crop| {
                        if attempt.is_some_and(|accel| accel.provider == ExecutionProviderType::Cpu) {
                            recognizer.recognize(crop, &|| false)
                        } else {
                            Err(LayoutError::Ort(ort::Error::new_with_code(
                                ort::ErrorCode::ExecutionProviderFailure,
                                "simulated automatic provider failure after its session loads",
                            ))
                            .into())
                        }
                    })
                })
                .expect("the real CPU model must recover the crop");
                let warning = warning.expect("the provider failure must be reported");
                assert_eq!(warning.source, "formula_recognition");
                assert!(warning.message.contains("recovered on CPU"));
                (latex, warning)
            };

            let (latex, first_warning) = recover(&formula);
            let latex = latex.expect("a formula-shaped crop yields LaTeX");
            assert!(!latex.is_empty());
            assert!(first_warning.message.contains("simulated automatic provider failure"));
            assert_eq!(recover(&blank).0, None);
            assert_eq!(recover(&formula).0.as_deref(), Some(latex.as_str()));
            assert_eq!(
                MODEL_LOADS.load(Ordering::SeqCst),
                2,
                "load the automatic session once and reuse one CPU session across all crops"
            );
        }
    }

    fn pool<T>(capacity: usize) -> Arc<(Mutex<ResourcePool<T>>, Condvar)> {
        Arc::new((Mutex::new(ResourcePool::new(capacity)), Condvar::new()))
    }

    fn borrow<T, U, B>(pool: &Arc<(Mutex<ResourcePool<T>>, Condvar)>, usable: U, build: B) -> Result<T, String>
    where
        U: Fn(&T) -> bool,
        B: FnOnce() -> Result<T, String>,
    {
        let (state, ready) = pool.as_ref();
        acquire_resource(state, ready, usable, build).map(|(_, resource)| resource)
    }

    fn release<T>(pool: &Arc<(Mutex<ResourcePool<T>>, Condvar)>, resource: T) {
        let (state, ready) = pool.as_ref();
        state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .release(crate::fork_safety::current_pid(), resource);
        ready.notify_one();
    }

    #[test]
    fn two_slots_serve_two_decodes_at_once() {
        let pool = pool::<u8>(2);
        let first = borrow(&pool, |_| true, || Ok(1)).expect("first slot");
        let second = borrow(&pool, |_| true, || Ok(2)).expect("second slot");
        assert_eq!((first, second), (1, 2));

        let borrowed = pool.0.lock().unwrap_or_else(PoisonError::into_inner).borrowed;
        assert_eq!(borrowed, 2, "both slots are out at the same time");
    }

    #[test]
    fn a_borrower_waits_while_every_slot_is_out() {
        let builds = Arc::new(AtomicUsize::new(0));
        let pool = pool::<u8>(1);
        let held = {
            let builds = Arc::clone(&builds);
            borrow(
                &pool,
                |_| true,
                move || {
                    builds.fetch_add(1, Ordering::SeqCst);
                    Ok(7)
                },
            )
        }
        .expect("slot");

        let (started_tx, started_rx) = mpsc::channel();
        let waiter = {
            let pool = Arc::clone(&pool);
            let builds = Arc::clone(&builds);
            std::thread::spawn(move || {
                started_tx.send(()).unwrap();
                borrow(
                    &pool,
                    |_| true,
                    move || {
                        builds.fetch_add(1, Ordering::SeqCst);
                        Ok(8)
                    },
                )
            })
        };
        started_rx.recv_timeout(TEST_TIMEOUT).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(
            pool.0.lock().unwrap_or_else(PoisonError::into_inner).borrowed,
            1,
            "the waiter is still blocked on the taken slot"
        );

        release(&pool, held);
        assert_eq!(
            waiter.join().expect("waiter").expect("second borrow"),
            7,
            "the waiting caller took the returned slot instead of building"
        );
        assert_eq!(
            builds.load(Ordering::SeqCst),
            1,
            "waiting never builds a second resource"
        );
    }

    #[test]
    fn the_pool_lock_is_not_held_while_a_slot_is_out() {
        let pool = pool::<u8>(1);
        let held = borrow(&pool, |_| true, || Ok(3)).expect("slot");

        assert!(pool.0.try_lock().is_ok(), "a decode must not hold the pool lock");
        release(&pool, held);
        let state = pool.0.lock().unwrap_or_else(PoisonError::into_inner);
        assert_eq!(state.idle.len(), 1);
        assert_eq!(state.idle[0].value, 3);
        assert_eq!(state.idle[0].owner_pid, crate::fork_safety::current_pid());
    }

    #[test]
    fn a_mismatched_idle_resource_is_rebuilt_instead_of_reused() {
        let builds = AtomicUsize::new(0);
        let pool = pool::<String>(1);

        let stale = borrow(
            &pool,
            |value| value == "current",
            || {
                builds.fetch_add(1, Ordering::SeqCst);
                Ok("stale".to_string())
            },
        )
        .expect("first build");
        release(&pool, stale);

        let current = borrow(
            &pool,
            |value| value == "current",
            || {
                builds.fetch_add(1, Ordering::SeqCst);
                Ok("current".to_string())
            },
        )
        .expect("rebuild");
        assert_eq!(current, "current");
        assert_eq!(builds.load(Ordering::SeqCst), 2, "the mismatched resource was replaced");
        assert_eq!(
            pool.0.lock().unwrap_or_else(PoisonError::into_inner).borrowed,
            1,
            "the replaced resource is not double-counted"
        );
    }

    #[test]
    fn clearing_idle_in_a_forked_child_leaks_inherited_resources() {
        let drops = Arc::new(AtomicUsize::new(0));
        struct DropProbe(Arc<AtomicUsize>);
        impl Drop for DropProbe {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }

        let base = crate::fork_safety::current_pid();
        let parent_pid = base.wrapping_add(1);
        let child_pid = base.wrapping_add(2);
        let mut pool = ResourcePool::new(2);
        pool.borrowed = 2;
        pool.release(parent_pid, DropProbe(Arc::clone(&drops)));
        pool.release(child_pid, DropProbe(Arc::clone(&drops)));

        pool.clear_idle_for_pid(child_pid);
        assert_eq!(drops.load(Ordering::SeqCst), 1, "only the same-process resource drops");
    }

    #[test]
    fn pid_mismatch_resets_inherited_borrowed_state_and_leaks_idle_resources() {
        let drops = Arc::new(AtomicUsize::new(0));
        struct DropProbe(Arc<AtomicUsize>);
        impl Drop for DropProbe {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        let base = crate::fork_safety::current_pid();
        let parent_pid = base.wrapping_add(1);
        let child_pid = base.wrapping_add(2);
        let mut pool = ResourcePool::new_for_pid(parent_pid, 1);
        pool.borrowed = 1;
        pool.idle.push(IdleResource {
            owner_pid: parent_pid,
            value: DropProbe(Arc::clone(&drops)),
        });
        let before = crate::fork_safety::leaked_drop_count();
        pool.ensure_pid_for_pid(child_pid);
        assert_eq!(
            pool.borrowed, 0,
            "inherited borrowed reservation must not block the child"
        );
        assert!(pool.idle.is_empty());
        assert_eq!(drops.load(Ordering::SeqCst), 0);
        assert_eq!(crate::fork_safety::leaked_drop_count(), before + 1);
    }

    #[test]
    fn a_forked_child_does_not_wait_on_an_inherited_borrowed_slot() {
        let pool = Arc::new((Mutex::new(ResourcePool::new_for_pid(0, 1)), Condvar::new()));
        {
            let mut state = pool.0.lock().unwrap_or_else(PoisonError::into_inner);
            state.owner_pid = crate::fork_safety::current_pid().wrapping_add(1);
            state.borrowed = 1;
        }
        let (done_tx, done_rx) = mpsc::channel();
        let worker_pool = Arc::clone(&pool);
        std::thread::spawn(move || {
            let (state, ready) = worker_pool.as_ref();
            let built = acquire_resource(state, ready, |_: &u32| true, || Ok(7));
            let _ = done_tx.send(built.map(|(_, value)| value));
        });
        let value = done_rx
            .recv_timeout(TEST_TIMEOUT)
            .expect("child must not wait on inherited state");
        assert_eq!(value.expect("build succeeds"), 7);
    }

    #[test]
    fn a_panicking_build_releases_its_reserved_slot_for_the_next_acquire() {
        let pool = pool::<u8>(1);
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = borrow(
                &pool,
                |_| true,
                || -> Result<u8, String> { panic!("model build panicked") },
            );
        }));
        assert!(panic.is_err());
        assert_eq!(
            pool.0.lock().unwrap_or_else(PoisonError::into_inner).borrowed,
            0,
            "a panicking build must release its reservation"
        );

        let next = borrow(&pool, |_| true, || Ok(9)).expect("the next acquire must not wait forever");
        assert_eq!(next, 9);
    }

    #[test]
    fn a_failed_build_releases_its_reserved_slot_for_the_next_acquire() {
        let pool = pool::<u8>(1);
        let error = borrow(&pool, |_| true, || Err("build failed".to_string())).expect_err("build fails");
        assert_eq!(error, "build failed");
        assert_eq!(
            pool.0.lock().unwrap_or_else(PoisonError::into_inner).borrowed,
            0,
            "a failed build must release its reservation"
        );
        assert_eq!(borrow(&pool, |_| true, || Ok(11)), Ok(11));
    }
}

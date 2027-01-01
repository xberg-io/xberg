//! Shared process-wide Tokio runtime for synchronous wrappers around async work.
//!
//! Synchronous entry points (`extract_*_sync`, `embed_texts`, `rerank`, the
//! structured-extraction sync path) need to drive an async future to
//! completion. Building a fresh `new_current_thread` runtime per call is both
//! slow and unsafe: when that per-call [`tokio::runtime::Runtime`] is dropped
//! inside a caller's blocking context (e.g. a `spawn_blocking` task, or while a
//! parent runtime is being torn down) Tokio panics with
//! "Cannot drop a runtime in a context where blocking is not allowed".
//!
//! Reusing one lazily-initialized, never-dropped runtime avoids both problems:
//! no `Drop` ever runs, so the panic cannot occur, and runtime construction
//! happens at most once per process.

/// Box the future `make` builds, inside a frame of its own.
///
/// `Box::pin(f(..))` materialises the whole future in the caller's frame before moving it to the heap
/// (rust-lang/rust#54628). In an async fn that frame is its `poll`, which stays on the stack under every
/// deeper poll, and a frame above 4 KiB is probed page by page on entry, so the temporary is resident
/// whether or not the branch that builds it runs. Here it lives in a frame popped before the first poll.
#[inline(never)]
#[cfg_attr(alef, alef(skip))]
pub fn pin_boxed<F: std::future::Future>(make: impl FnOnce() -> F) -> std::pin::Pin<Box<F>> {
    Box::pin(make())
}

/// Await `future`, returning a panic raised while polling it as an error naming `stage`.
///
/// The result of the current extraction, or of the current batch item, is then kept out of the
/// cache. Other items of the batch stay cacheable.
pub(crate) async fn contain_panic<F: std::future::Future>(stage: &str, future: F) -> crate::Result<F::Output> {
    let mut future = std::pin::pin!(future);
    std::future::poll_fn(|context| {
        // The future is never polled again after a panic, so no broken state is observed. ~keep
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| future.as_mut().poll(context))) {
            Ok(poll) => poll.map(Ok),
            Err(payload) => {
                crate::core::extractor::cacheability::block_publication_after_untyped_stage_failure();
                std::task::Poll::Ready(Err(crate::XbergError::contained_panic(stage, payload.as_ref())))
            }
        }
    })
    .await
}

/// The runtime slot: the pid that built the runtime and the runtime itself.
///
/// A runtime built before `fork(2)` has no worker threads in the child (only the forking thread
/// survives), so every task spawned on it would wait forever. The pid recorded here lets the child
/// notice and build its own. A runtime is intentionally never dropped: dropping the inherited one
/// would join threads that do not exist, so it is leaked.
#[cfg(async_native)]
type RuntimeSlot = std::sync::RwLock<Option<(u32, &'static tokio::runtime::Runtime)>>;

/// The shared runtime. Built on first use in each process and never dropped, so it can never
/// trigger the "drop a runtime in a blocking context" panic.
#[cfg(async_native)]
static GLOBAL_RUNTIME: RuntimeSlot = std::sync::RwLock::new(None);

/// The slot's runtime when it was built by process `pid`, otherwise the result of `build`, which
/// replaces the slot (a forked child, or first use).
#[cfg(async_native)]
fn runtime_for_pid(
    slot: &RuntimeSlot,
    pid: u32,
    build: impl FnOnce() -> crate::Result<tokio::runtime::Runtime>,
) -> crate::Result<&'static tokio::runtime::Runtime> {
    let current = *slot.read().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((owner, runtime)) = current
        && owner == pid
    {
        return Ok(runtime);
    }
    let mut guard = slot.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((owner, runtime)) = *guard
        && owner == pid
    {
        return Ok(runtime);
    }
    let runtime: &'static tokio::runtime::Runtime = Box::leak(Box::new(build()?));
    *guard = Some((pid, runtime));
    Ok(runtime)
}

/// Worker-thread stack size for the global runtime.
///
/// A deep extraction future (multi-stage OCR, a nested archive member) exceeds tokio's
/// ~2 MB default worker stack, and a stack overflow aborts the process with SIGBUS
/// instead of raising a catchable panic. `crates/xberg-node/src/lib.rs:62-64` raised its
/// pool to 16 MB for exactly this reason; this runtime had never been given the same
/// budget.
#[cfg(async_native)]
const GLOBAL_RUNTIME_STACK_SIZE_BYTES: usize = 16 * 1024 * 1024;

/// Worker-thread count for the global runtime.
///
/// `tokio_env` is the raw `TOKIO_WORKER_THREADS` value. A nonzero count that parses (after trimming)
/// wins; the count is always set explicitly on the builder, so tokio's own stricter env parse never
/// runs. Otherwise the count is the process thread budget (`max_threads`, cgroup quota, or the default
/// cap) bounded by the host CPU count, and at least one. One worker suffices to avoid deadlock with
/// `block_in_place`, which hands the worker's core to a fresh thread before blocking.
#[cfg(async_native)]
fn resolve_worker_threads(tokio_env: Option<&str>, thread_budget: usize, host_cpus: usize) -> usize {
    tokio_env
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or_else(|| thread_budget.min(host_cpus).max(1))
}

/// Blocking threads allowed per unit of the thread budget.
///
/// Blocking tasks are mostly parked in file or network reads and sit on top of the rayon and ORT
/// pools, so the allowance is a multiple of the budget rather than the budget itself: a task that
/// waits on another blocking task needs a free thread, and a pool sized exactly to the budget could
/// deadlock behind it.
#[cfg(async_native)]
const BLOCKING_THREADS_PER_BUDGET_THREAD: usize = 8;

/// Smallest blocking pool, so a one-thread budget keeps enough threads for nested blocking waits.
#[cfg(async_native)]
const MIN_BLOCKING_THREADS: usize = 64;

/// Tokio's own blocking-pool default, the ceiling so a large budget never raises the pool above it.
#[cfg(async_native)]
const MAX_BLOCKING_THREADS: usize = 512;

/// Blocking-pool size for a thread budget: `8 * budget`, within `64..=512`.
#[cfg(async_native)]
fn blocking_threads_for_budget(thread_budget: usize) -> usize {
    thread_budget
        .saturating_mul(BLOCKING_THREADS_PER_BUDGET_THREAD)
        .clamp(MIN_BLOCKING_THREADS, MAX_BLOCKING_THREADS)
}

/// Blocking-pool size (`max_blocking_threads`) for a runtime serving extraction.
///
/// Tokio's default of 512 lets a request burst spawn hundreds of threads on top of the rayon and ORT
/// pools. This bounds it to eight per thread of the process budget
/// ([`configure_runtime`](crate::configure_runtime), cgroup quota or default cap), at least 64 and
/// at most 512; surplus blocking tasks queue instead of spawning threads.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[cfg_attr(alef, alef(skip))]
pub fn blocking_thread_limit() -> usize {
    blocking_threads_for_budget(crate::core::config::concurrency::active_thread_budget_for(None))
}

/// Build a multi-thread runtime with exactly `workers` workers, `blocking` blocking threads at most
/// and the large worker stack.
#[cfg(async_native)]
fn build_runtime(workers: usize, blocking: usize) -> crate::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .max_blocking_threads(blocking)
        .enable_all()
        // See GLOBAL_RUNTIME_STACK_SIZE_BYTES: the extraction future overflows
        // tokio's ~2 MB default worker stack and aborts rather than panicking.
        .thread_stack_size(GLOBAL_RUNTIME_STACK_SIZE_BYTES)
        .build()
        .map_err(|e| {
            crate::XbergError::async_runtime_with_source(format!("Failed to create global Tokio runtime: {e}"), e)
        })
}

/// Returns a reference to the shared multi-thread Tokio runtime, building it on
/// first call.
///
/// The worker count is fixed by the first caller: it follows the thread budget in effect at
/// that moment (see [`resolve_worker_threads`]).
///
/// Use this for every synchronous wrapper that needs to `block_on` a future
/// from a thread that is **not** already inside a Tokio runtime. Callers that
/// are already on a multi-thread runtime worker should instead use
/// [`tokio::task::block_in_place`] with the current [`tokio::runtime::Handle`].
///
/// # Errors
///
/// Returns an error if the runtime cannot be created (e.g. system resource
/// exhaustion).
#[cfg(async_native)]
pub(crate) fn global_runtime() -> crate::Result<&'static tokio::runtime::Runtime> {
    runtime_for_pid(&GLOBAL_RUNTIME, std::process::id(), || {
        let thread_budget = crate::core::config::concurrency::active_thread_budget_for(None);
        build_runtime(
            resolve_worker_threads(
                std::env::var("TOKIO_WORKER_THREADS").ok().as_deref(),
                thread_budget,
                num_cpus::get(),
            ),
            blocking_threads_for_budget(thread_budget),
        )
    })
}

/// Drive `future` to completion on the shared 16 MiB-stack runtime from a thread outside any runtime.
///
/// For a host that would otherwise build a runtime only to await the task `run_on_large_stack`
/// spawns, as the CLI does: the calling thread parks in `block_on` and the extraction runs on a
/// worker of this same runtime, so no second runtime or worker thread exists. The runtime is
/// multi-thread, so `block_in_place` stays available to the polled future. A first call sizes it
/// from [`configure_runtime`](crate::configure_runtime), so call that before.
///
/// # Errors
///
/// Returns an error if the runtime cannot be created.
///
/// # Panics
///
/// Panics when called from inside a Tokio runtime, as [`tokio::runtime::Runtime::block_on`] does.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[cfg_attr(alef, alef(skip))]
pub fn block_on_shared_runtime<F: std::future::Future>(future: F) -> crate::Result<F::Output> {
    Ok(global_runtime()?.block_on(future))
}

/// Keep direct calls on foreign runtimes inline: they may already hold the only blocking worker.
#[cfg(async_native)]
#[allow(dead_code, reason = "Native builds may omit the blocking format extractors")]
pub(crate) fn current_global_runtime() -> Option<tokio::runtime::Handle> {
    let handle = tokio::runtime::Handle::try_current().ok()?;
    let (owner, runtime) = (*GLOBAL_RUNTIME.read().unwrap_or_else(std::sync::PoisonError::into_inner))?;
    (owner == std::process::id() && runtime.handle().id() == handle.id()).then_some(handle)
}

#[cfg(async_native)]
std::thread_local! {
    static IN_BLOCKING_WORK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the current thread is already executing work dispatched by `run_blocking`.
#[cfg(all(async_native, any(feature = "iwork", test)))]
pub(crate) fn is_in_blocking_work() -> bool {
    IN_BLOCKING_WORK.with(std::cell::Cell::get)
}

#[cfg(async_native)]
fn with_blocking_work<T>(work: impl FnOnce() -> T) -> T {
    struct Restore<'a>(&'a std::cell::Cell<bool>, bool);

    impl Drop for Restore<'_> {
        fn drop(&mut self) {
            self.0.set(self.1);
        }
    }

    IN_BLOCKING_WORK.with(|active| {
        let _restore = Restore(active, active.replace(true));
        work()
    })
}

/// Run synchronous work on the selected pool, preserving tracing and typed cancellation.
///
/// Dropping the future aborts queued work. Work that has already started must cooperate
/// through the token or finish before releasing its resources.
#[cfg(async_native)]
#[allow(dead_code, reason = "Native builds may omit the blocking format extractors")]
pub(crate) async fn run_blocking<T, F>(
    runtime: &tokio::runtime::Handle,
    cancel: Option<&crate::cancellation::CancellationToken>,
    work: F,
) -> crate::Result<T>
where
    T: Send + 'static,
    F: FnOnce(Option<&crate::cancellation::CancellationToken>) -> crate::Result<T> + Send + 'static,
{
    let cancel = cancel.cloned();
    let span = tracing::Span::current();
    let dispatcher = tracing::dispatcher::get_default(Clone::clone);
    let task = runtime.spawn_blocking(move || {
        let _dispatcher = tracing::dispatcher::set_default(&dispatcher);
        let _span = span.entered();
        crate::cancellation::check_cancelled(cancel.as_ref())?;
        let result = with_blocking_work(|| work(cancel.as_ref()))?;
        crate::cancellation::check_cancelled(cancel.as_ref())?;
        Ok(result)
    });
    await_task(task).await?
}

/// The error for a panic in a task or thread spawned for blocking work. The result of the current
/// extraction, or of the current batch item, is then kept out of the cache.
#[cfg(feature = "tokio-runtime")]
#[cfg_attr(
    target_arch = "wasm32",
    allow(dead_code, reason = "Only some wasm builds keep a blocking task")
)]
pub(crate) fn contained_task_panic(payload: &(dyn std::any::Any + Send)) -> crate::XbergError {
    crate::core::extractor::cacheability::block_publication_after_untyped_stage_failure();
    crate::XbergError::contained_panic("blocking task", payload)
}

/// The error for a task that did not return a value: a panic is contained, so its message never
/// travels as tokio's own text, and an abort is a cancellation.
#[cfg(feature = "tokio-runtime")]
#[cfg_attr(
    target_arch = "wasm32",
    allow(dead_code, reason = "Only some wasm builds keep a blocking task")
)]
pub(crate) fn join_error(error: tokio::task::JoinError) -> crate::XbergError {
    if error.is_panic() {
        contained_task_panic(error.into_panic().as_ref())
    } else {
        crate::XbergError::Cancelled
    }
}

#[cfg(async_native)]
async fn await_task<T>(task: tokio::task::JoinHandle<T>) -> crate::Result<T> {
    struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);

    impl<T> Drop for AbortOnDrop<T> {
        fn drop(&mut self) {
            self.0.abort();
        }
    }

    let mut task = AbortOnDrop(task);
    match (&mut task.0).await {
        Ok(value) => Ok(value),
        Err(error) => Err(join_error(error)),
    }
}

/// Text at or above this size runs CPU-bound post-processing on the blocking pool; smaller text is
/// cheaper inline than the copy plus a thread hop.
#[cfg(async_native)]
pub(crate) const OFFLOAD_MIN_TEXT_BYTES: usize = 64 * 1024;

/// Run CPU-bound post-processing for `text_len` bytes of text off the async worker.
///
/// `owned` builds the `'static` work (cloning what it needs) and runs only when the work is
/// offloaded, so small inputs pay no copy. `inline` runs on the caller's thread: for small text,
/// outside the shared runtime, on wasm32 and without `tokio-runtime`. Both closures must compute the
/// same result.
#[cfg(async_native)]
#[allow(dead_code, reason = "Builds without a CPU-bound post-processor do not call it")]
pub(crate) async fn offload_cpu<T, F>(
    text_len: usize,
    owned: impl FnOnce() -> F,
    inline: impl FnOnce() -> crate::Result<T>,
) -> crate::Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> crate::Result<T> + Send + 'static,
{
    if text_len >= OFFLOAD_MIN_TEXT_BYTES
        && let Some(runtime) = current_global_runtime()
    {
        let work = owned();
        return run_blocking(&runtime, None, move |_| work()).await;
    }
    inline()
}

#[cfg(any(not(feature = "tokio-runtime"), target_arch = "wasm32"))]
#[allow(dead_code, reason = "Builds without a CPU-bound post-processor do not call it")]
pub(crate) async fn offload_cpu<T, F>(
    _text_len: usize,
    _owned: impl FnOnce() -> F,
    inline: impl FnOnce() -> crate::Result<T>,
) -> crate::Result<T>
where
    F: FnOnce() -> crate::Result<T>,
{
    inline()
}

/// Run `future` as a task on the shared 16 MiB-stack runtime and await its result.
///
/// The caller's own thread may be a host thread of about 1 to 2 MB (an FFI caller) or a default tokio
/// worker of the same size, while the extraction poll chain needs more. The task keeps the caller's current
/// span and tracing subscriber, so `with_default` / `set_default` capture still sees its events; it does not
/// inherit the caller's other task-locals, so the future must establish any it needs.
///
/// Dropping the returned future aborts the task, which stops it at its next await point: a blocking call or
/// a long CPU-bound poll that is already running finishes first. A panic in the task is returned as
/// [`XbergError::Other`](crate::XbergError::Other). If the shared runtime cannot be created (thread
/// exhaustion), the future runs on the caller's stack instead, with a warning, so the call degrades rather
/// than fails.
#[cfg(async_native)]
pub(crate) async fn run_on_large_stack<T, F>(future: F) -> crate::Result<T>
where
    T: Send + 'static,
    F: std::future::Future<Output = T> + Send + 'static,
{
    use tracing::Instrument;
    use tracing::instrument::WithSubscriber;

    let runtime = match global_runtime() {
        Ok(runtime) => runtime,
        Err(error) => {
            tracing::warn!(%error, "large-stack runtime unavailable; running on the caller's stack");
            return Ok(future.await);
        }
    };
    await_task(runtime.spawn(future.instrument(tracing::Span::current()).with_current_subscriber())).await
}

#[cfg(all(
    test,
    any(feature = "office", feature = "excel"),
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]
pub(crate) fn poll_with_blocking_worker_held<T>(
    runtime: &tokio::runtime::Runtime,
    read: impl std::future::Future<Output = T>,
    after_first_poll: impl FnOnce(),
) -> (bool, bool, T) {
    use std::future::poll_fn;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Mutex, mpsc};
    use std::task::Poll;
    use std::thread::{self, ThreadId};
    use std::time::Duration;
    use tracing::Instrument as _;
    use tracing_subscriber::prelude::*;
    use tracing_subscriber::{Layer, layer::Context};

    struct Gate {
        caller: ThreadId,
        entered: AtomicBool,
        reached: mpsc::Sender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }

    impl<S: tracing::Subscriber> Layer<S> for Gate {
        fn on_enter(&self, _id: &tracing::span::Id, _context: Context<'_, S>) {
            if thread::current().id() != self.caller && !self.entered.swap(true, Ordering::Relaxed) {
                self.reached.send(()).unwrap();
                self.release
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap();
            }
        }
    }

    let (release_tx, release_rx) = mpsc::sync_channel(1);
    let (reached_tx, reached_rx) = mpsc::channel();
    let subscriber = tracing_subscriber::registry().with(Gate {
        caller: thread::current().id(),
        entered: AtomicBool::new(false),
        reached: reached_tx,
        release: Mutex::new(release_rx),
    });
    tracing::callsite::rebuild_interest_cache();
    let result = tracing::subscriber::with_default(subscriber, || {
        runtime.block_on(async {
            let mut read = std::pin::pin!(read.instrument(tracing::info_span!("blocking_worker_test")));
            let first = poll_fn(|context| Poll::Ready(read.as_mut().poll(context))).await;
            let entered = first.is_pending() && reached_rx.recv_timeout(Duration::from_secs(5)).is_ok();
            after_first_poll();
            release_tx.send(()).unwrap();
            match first {
                Poll::Pending => (true, entered, read.await),
                Poll::Ready(result) => (false, false, result),
            }
        })
    });
    tracing::callsite::rebuild_interest_cache();
    result
}

#[cfg(all(test, feature = "tokio-runtime", not(target_arch = "wasm32")))]
mod large_stack_tests {
    use super::{RuntimeSlot, build_runtime, run_on_large_stack, runtime_for_pid};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    #[test]
    fn worker_threads_follow_the_budget_bounded_by_host_cpus() {
        assert_eq!(super::resolve_worker_threads(None, 4, 14), 4);
        assert_eq!(super::resolve_worker_threads(None, 32, 8), 8);
        assert_eq!(super::resolve_worker_threads(None, 0, 8), 1);
        assert_eq!(super::resolve_worker_threads(None, 1, 1), 1);
    }

    #[test]
    fn tokio_worker_threads_env_wins_and_is_trimmed() {
        assert_eq!(super::resolve_worker_threads(Some("3"), 4, 14), 3);
        assert_eq!(super::resolve_worker_threads(Some(" 1 "), 4, 14), 1);
        assert_eq!(super::resolve_worker_threads(Some("20"), 4, 14), 20);
    }

    #[test]
    fn invalid_or_zero_tokio_env_falls_back_to_the_budget() {
        assert_eq!(super::resolve_worker_threads(Some("0"), 4, 14), 4);
        assert_eq!(super::resolve_worker_threads(Some("many"), 4, 14), 4);
        assert_eq!(super::resolve_worker_threads(Some(""), 4, 14), 4);
    }

    #[test]
    fn built_runtime_has_the_requested_worker_count() {
        let runtime = super::build_runtime(3, 64).unwrap();
        assert_eq!(runtime.metrics().num_workers(), 3);
        let one = super::build_runtime(1, 64).unwrap();
        assert_eq!(one.metrics().num_workers(), 1);
    }

    #[test]
    fn built_runtime_queues_blocking_tasks_beyond_its_blocking_limit() {
        let runtime = super::build_runtime(1, 2).unwrap();
        let active = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let peak = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        runtime.block_on(async {
            let tasks: Vec<_> = (0..6)
                .map(|_| {
                    let (active, peak) = (std::sync::Arc::clone(&active), std::sync::Arc::clone(&peak));
                    tokio::task::spawn_blocking(move || {
                        peak.fetch_max(active.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                        std::thread::sleep(std::time::Duration::from_millis(30));
                        active.fetch_sub(1, Ordering::SeqCst);
                    })
                })
                .collect();
            for task in tasks {
                task.await.unwrap();
            }
        });
        assert_eq!(peak.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn blocking_work_reports_cancellation_after_the_parser_returns() {
        let token = crate::cancellation::CancellationToken::new();
        let result = super::run_blocking(&tokio::runtime::Handle::current(), Some(&token), |cancel| {
            cancel.unwrap().cancel();
            Ok(17)
        })
        .await;
        assert!(matches!(result, Err(crate::XbergError::Cancelled)));
    }

    #[test]
    fn blocking_pool_scales_with_the_thread_budget_within_tokio_default() {
        assert_eq!(super::blocking_threads_for_budget(1), 64);
        assert_eq!(super::blocking_threads_for_budget(8), 64);
        assert_eq!(super::blocking_threads_for_budget(16), 128);
        assert_eq!(super::blocking_threads_for_budget(64), 512);
        assert_eq!(super::blocking_threads_for_budget(10_000), 512);
        assert_eq!(super::blocking_threads_for_budget(usize::MAX), 512);
    }

    #[test]
    fn dropping_a_queued_blocking_worker_prevents_parser_entry() {
        use std::future::{Future, poll_fn};
        use std::sync::mpsc;
        use std::task::Poll;

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        let (entered, wait_entered) = mpsc::sync_channel(1);
        let (release, wait_release) = mpsc::sync_channel(1);
        let blocker = runtime.spawn_blocking(move || {
            entered.send(()).unwrap();
            wait_release.recv_timeout(Duration::from_secs(5)).unwrap();
        });
        wait_entered.recv_timeout(Duration::from_secs(5)).unwrap();

        let parsed = Arc::new(AtomicBool::new(false));
        let parse_started = Arc::clone(&parsed);
        runtime.block_on(async {
            let mut read = Box::pin(super::run_blocking(runtime.handle(), None, move |_| {
                parse_started.store(true, Ordering::SeqCst);
                Ok(())
            }));
            assert!(poll_fn(|cx| Poll::Ready(read.as_mut().poll(cx))).await.is_pending());
            drop(read);

            let drained = runtime.spawn_blocking(|| {});
            release.send(()).unwrap();
            tokio::time::timeout(Duration::from_secs(5), async {
                blocker.await.unwrap();
                drained.await.unwrap();
            })
            .await
            .unwrap();
        });
        assert!(!parsed.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn blocking_work_keeps_the_callers_thread_local_dispatcher_and_span() {
        use tracing::Instrument;
        use tracing::instrument::WithSubscriber;
        use tracing_subscriber::{Layer, layer::Context, prelude::*};

        struct Capture(Arc<AtomicBool>);
        impl<S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>> Layer<S> for Capture {
            fn on_event(&self, event: &tracing::Event<'_>, context: Context<'_, S>) {
                if event.metadata().target() == "test.office_worker" {
                    assert_eq!(context.event_span(event).unwrap().name(), "office_test");
                    self.0.store(true, Ordering::SeqCst);
                }
            }
        }

        let captured = Arc::new(AtomicBool::new(false));
        let subscriber = tracing_subscriber::registry().with(Capture(Arc::clone(&captured)));
        async {
            super::run_blocking(&tokio::runtime::Handle::current(), None, |_| {
                tracing::info!(target: "test.office_worker", "event from the blocking parser");
                Ok(())
            })
            .instrument(tracing::info_span!("office_test"))
            .await
            .unwrap();
        }
        .with_subscriber(subscriber)
        .await;
        assert!(captured.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn returns_the_task_output() {
        assert_eq!(run_on_large_stack(async { 7 }).await.unwrap(), 7);
    }

    #[inline(never)]
    fn deep(depth: usize) -> usize {
        let frame = [depth as u8; 4096];
        if depth == 0 {
            0
        } else {
            deep(depth - 1) + usize::from(std::hint::black_box(frame)[0] & 1)
        }
    }

    #[tokio::test]
    async fn task_runs_on_a_thread_with_the_large_stack() {
        // 4 MiB of frames: overflows a 2 MB worker, fits the 16 MiB runtime.
        assert!(run_on_large_stack(async { deep(1024) }).await.is_ok());
    }

    // The CLI drives extraction through this; a current-thread driver would panic in `block_in_place`. ~keep
    #[test]
    fn shared_runtime_driver_allows_block_in_place() {
        let value = super::block_on_shared_runtime(async { tokio::task::block_in_place(|| 7) }).unwrap();
        assert_eq!(value, 7);
    }

    #[test]
    fn shared_runtime_driver_and_large_stack_task_share_one_runtime() {
        let (outer, inner) = super::block_on_shared_runtime(async {
            let outer = tokio::runtime::Handle::current().id();
            let inner = run_on_large_stack(async {
                deep(1024);
                tokio::runtime::Handle::current().id()
            })
            .await
            .unwrap();
            (outer, inner)
        })
        .unwrap();
        assert_eq!(
            outer, inner,
            "the driver and the extraction task must share one runtime"
        );
        assert_eq!(super::global_runtime().unwrap().handle().id(), outer);
    }

    // Reverting to `.instrument(Span::current())` alone drops the event: the worker has no thread-local
    // dispatcher of its own. The interest-cache rebuilds follow `issue_282_telemetry_spans`. ~keep
    #[test]
    fn the_task_keeps_the_callers_thread_local_subscriber() {
        use std::io::Write;
        use std::sync::Mutex;

        #[derive(Clone)]
        struct Capture(Arc<Mutex<Vec<u8>>>);
        impl Write for Capture {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().expect("log buffer poisoned").write_all(buf)?;
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let buffer = Arc::new(Mutex::new(Vec::new()));
        let capture = Capture(Arc::clone(&buffer));
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing::Level::INFO)
            .with_writer(move || capture.clone())
            .finish();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();

        tracing::callsite::rebuild_interest_cache();
        tracing::subscriber::with_default(subscriber, || {
            runtime
                .block_on(run_on_large_stack(async {
                    tracing::info!("emitted inside the large-stack task")
                }))
                .unwrap();
        });
        tracing::callsite::rebuild_interest_cache();

        let logged = String::from_utf8(buffer.lock().unwrap().clone()).unwrap();
        assert!(
            logged.contains("emitted inside the large-stack task"),
            "captured: {logged:?}"
        );
    }

    #[tokio::test]
    async fn a_task_panic_is_returned_as_an_error() {
        let result: crate::Result<()> = run_on_large_stack(async { panic!("boom from task") }).await;
        assert!(
            matches!(&result, Err(crate::XbergError::Other(text))
                if text == "internal error in blocking task: boom from task"),
            "{result:?}"
        );
        assert_eq!(run_on_large_stack(async { 7 }).await.unwrap(), 7);
    }

    #[tokio::test]
    async fn a_blocking_work_panic_is_returned_as_an_error() {
        let result: crate::Result<()> =
            super::run_blocking(&tokio::runtime::Handle::current(), None, |_| panic!("boom in work")).await;
        assert!(
            matches!(&result, Err(crate::XbergError::Other(text))
                if text == "internal error in blocking task: boom in work"),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn a_panicking_blocking_read_is_contained_and_not_published() {
        use crate::core::extractor::cacheability;

        cacheability::scope(async {
            let result = tokio::task::spawn_blocking(|| -> u8 { panic!("boom in read") })
                .await
                .map_err(super::join_error);
            assert!(
                matches!(&result, Err(crate::XbergError::Other(text))
                    if text == "internal error in blocking task: boom in read"),
                "{result:?}"
            );
            assert!(!cacheability::can_publish_outer_result());
        })
        .await;
    }

    #[tokio::test]
    async fn an_aborted_task_is_a_cancellation() {
        let task = tokio::spawn(std::future::pending::<()>());
        task.abort();
        let result = task.await.map_err(super::join_error);
        assert!(matches!(result, Err(crate::XbergError::Cancelled)), "{result:?}");
    }

    async fn panics_after_a_suspension() -> u8 {
        tokio::task::yield_now().await;
        panic!("boom {}", 7);
    }

    #[tokio::test]
    async fn a_contained_panic_is_an_error_and_keeps_the_result_out_of_the_cache() {
        use crate::core::extractor::cacheability;

        cacheability::scope(async {
            assert!(cacheability::can_publish_outer_result());
            let result = super::contain_panic("stage", panics_after_a_suspension()).await;
            assert!(
                matches!(&result, Err(crate::XbergError::Other(text)) if text == "internal error in stage: boom 7"),
                "{result:?}"
            );
            assert!(!cacheability::can_publish_outer_result());
        })
        .await;
    }

    #[tokio::test]
    async fn a_panic_in_one_batch_item_leaves_the_other_items_cacheable() {
        use crate::core::extractor::cacheability;

        cacheability::scope(async {
            let failed = cacheability::scope_batch_item(async {
                let contained = super::contain_panic("stage", panics_after_a_suspension()).await;
                assert!(contained.is_err());
                cacheability::can_publish_outer_result()
            })
            .await;
            let blocking = cacheability::scope_batch_item(async {
                let joined: crate::Result<()> = run_on_large_stack(async { panic!("boom from task") }).await;
                assert!(joined.is_err());
                cacheability::can_publish_outer_result()
            })
            .await;
            let sibling = cacheability::scope_batch_item(async { cacheability::can_publish_outer_result() }).await;

            assert!(!failed);
            assert!(!blocking);
            assert!(sibling);
            assert!(
                !cacheability::can_publish_outer_result(),
                "the batch holds the failed item"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn dropping_the_future_aborts_the_task() {
        struct SetOnDrop(Arc<AtomicBool>);
        impl Drop for SetOnDrop {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        let started = Arc::new(tokio::sync::Notify::new());
        let dropped = Arc::new(AtomicBool::new(false));
        let (started_task, guard) = (Arc::clone(&started), SetOnDrop(Arc::clone(&dropped)));
        let outer = run_on_large_stack(async move {
            let _guard = guard;
            started_task.notify_one();
            std::future::pending::<()>().await;
        });
        let outcome = tokio::time::timeout(Duration::from_secs(10), async {
            tokio::select! {
                _ = outer => unreachable!("pending task cannot finish"),
                () = started.notified() => {}
            }
        })
        .await;
        assert!(outcome.is_ok());
        for _ in 0..200 {
            if dropped.load(Ordering::SeqCst) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("task kept running after the outer future was dropped");
    }

    #[test]
    fn a_pid_mismatch_builds_a_fresh_runtime_and_a_match_reuses_it() {
        let slot: RuntimeSlot = std::sync::RwLock::new(None);
        let builds = std::cell::Cell::new(0_u32);
        let build = || {
            builds.set(builds.get() + 1);
            build_runtime(1, 64)
        };
        let parent = runtime_for_pid(&slot, 100, build).expect("parent runtime");
        let parent_again = runtime_for_pid(&slot, 100, build).expect("parent runtime reused");
        assert!(std::ptr::eq(parent, parent_again));
        assert_eq!(builds.get(), 1);

        let child = runtime_for_pid(&slot, 200, build).expect("child runtime");
        assert!(!std::ptr::eq(parent, child));
        assert_eq!(builds.get(), 2);
        assert_eq!(child.block_on(async { 7 }), 7);
    }
}

#[cfg(all(test, feature = "tokio-runtime", not(target_arch = "wasm32")))]
mod offload_tests {
    use super::{OFFLOAD_MIN_TEXT_BYTES, block_on_shared_runtime, offload_cpu};
    use std::thread::{self, ThreadId};

    #[test]
    fn blocking_work_scope_restores_its_parent_and_unwinds() {
        use super::{is_in_blocking_work, with_blocking_work};

        assert!(!is_in_blocking_work());
        let result = std::panic::catch_unwind(|| {
            with_blocking_work(|| {
                assert!(is_in_blocking_work());
                with_blocking_work(|| assert!(is_in_blocking_work()));
                assert!(is_in_blocking_work());
                panic!("exercise blocking scope restoration");
            });
        });
        assert_eq!(
            result.expect_err("the scope must unwind").downcast_ref::<&str>(),
            Some(&"exercise blocking scope restoration")
        );
        assert!(!is_in_blocking_work());
    }

    async fn worker_thread(text_len: usize) -> (ThreadId, ThreadId) {
        let caller = thread::current().id();
        let ran_on = offload_cpu(
            text_len,
            || || Ok(thread::current().id()),
            || Ok(thread::current().id()),
        )
        .await
        .unwrap();
        (caller, ran_on)
    }

    #[test]
    fn large_text_runs_on_the_blocking_pool_and_small_text_inline() {
        let (caller, ran_on) = block_on_shared_runtime(async { worker_thread(OFFLOAD_MIN_TEXT_BYTES).await }).unwrap();
        assert_ne!(caller, ran_on, "large text must leave the async worker");

        let (caller, ran_on) =
            block_on_shared_runtime(async { worker_thread(OFFLOAD_MIN_TEXT_BYTES - 1).await }).unwrap();
        assert_eq!(caller, ran_on, "small text stays on the caller");
    }

    #[test]
    fn work_outside_the_shared_runtime_runs_inline() {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let (caller, ran_on) = runtime.block_on(worker_thread(OFFLOAD_MIN_TEXT_BYTES));
        assert_eq!(caller, ran_on);
    }
}

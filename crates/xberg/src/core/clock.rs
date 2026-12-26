//! The clock that the extraction time limit is measured with.

use web_time::Instant;

/// The present moment for a deadline and for the time that is used of it.
#[cfg(not(all(test, feature = "tokio-runtime", not(target_arch = "wasm32"))))]
#[inline]
pub(crate) fn now() -> Instant {
    Instant::now()
}

/// The clock of the tokio timers, so that a test which pauses and moves them moves the deadline too.
/// It is the system clock on every thread outside a runtime, and until a test pauses it.
#[cfg(all(test, feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(crate) fn now() -> Instant {
    tokio::time::Instant::now().into_std() + stepping::next()
}

/// A clock that moves by a fixed step at each reading, for work that measures its own time.
#[cfg(all(test, feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(crate) mod stepping {
    use std::cell::Cell;
    use std::time::Duration;

    thread_local! {
        static STEP: Cell<Duration> = const { Cell::new(Duration::ZERO) };
        static AHEAD: Cell<Duration> = const { Cell::new(Duration::ZERO) };
    }

    pub(super) fn next() -> Duration {
        let ahead = AHEAD.get();
        AHEAD.set(ahead + STEP.get());
        ahead
    }

    /// Runs `work` on this thread with a clock that is `step` later at each reading.
    #[cfg(all(feature = "pdf", feature = "ocr"))]
    pub(crate) fn by<T>(step: Duration, work: impl FnOnce() -> T) -> T {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                STEP.set(Duration::ZERO);
                AHEAD.set(Duration::ZERO);
            }
        }
        let _reset = Reset;
        STEP.set(step);
        work()
    }
}

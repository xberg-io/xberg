//! The clock that the extraction time limit is measured with.

use web_time::Instant;

/// The present moment for a deadline and for the time that is used of it.
#[cfg(not(all(
    test,
    feature = "ocr",
    feature = "pdf",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
)))]
#[inline]
pub(crate) fn now() -> Instant {
    Instant::now()
}

#[cfg(all(
    test,
    feature = "ocr",
    feature = "pdf",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]
pub(crate) use on_request::{follow_timers, now};

/// The system clock, and on a thread that asks for it the clock of the tokio timers, so that a test which
/// pauses and moves them moves the deadline too. A test that does not ask keeps the system clock.
#[cfg(all(
    test,
    feature = "ocr",
    feature = "pdf",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]
mod on_request {
    use super::Instant;
    use std::cell::Cell;

    thread_local! {
        static FOLLOWS_TIMERS: Cell<bool> = const { Cell::new(false) };
    }

    /// This thread reads the clock of the timers until the value is dropped.
    #[must_use]
    pub(crate) struct TimerClock(());

    impl Drop for TimerClock {
        fn drop(&mut self) {
            FOLLOWS_TIMERS.set(false);
        }
    }

    pub(crate) fn follow_timers() -> TimerClock {
        FOLLOWS_TIMERS.set(true);
        TimerClock(())
    }

    pub(crate) fn now() -> Instant {
        if FOLLOWS_TIMERS.get() {
            tokio::time::Instant::now().into_std()
        } else {
            Instant::now()
        }
    }
}

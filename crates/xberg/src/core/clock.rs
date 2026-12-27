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
    tokio::time::Instant::now().into_std()
}

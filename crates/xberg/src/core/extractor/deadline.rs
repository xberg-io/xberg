//! Runs one extraction under `extraction_timeout_secs`, for the file and bytes entry points.

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::types::ExtractedDocument;
use std::future::Future;
use std::pin::Pin;

// Already type-erased, so the callers' auto-trait proof stops at the `dyn`: a generic async
// wrapper overflows rustc's recursion limit (E0275) when `extract` is itself erased. ~keep
#[cfg(not(target_arch = "wasm32"))]
pub(super) type TimedWork<'a> = Pin<Box<dyn Future<Output = Result<ExtractedDocument>> + Send + 'a>>;
#[cfg(target_arch = "wasm32")]
pub(super) type TimedWork<'a> = Pin<Box<dyn Future<Output = Result<ExtractedDocument>> + 'a>>;

/// Await `work`, giving it the partial-result grace once the time limit of `config` passes.
///
/// `config` must be the one `time_limit::for_entry_point` built, whose token the grace
/// signals.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(super) async fn run_with_time_limit(
    config: &ExtractionConfig,
    mut work: TimedWork<'_>,
) -> Result<ExtractedDocument> {
    let secs = config.extraction_timeout_secs;
    let Some(limit) = crate::core::config::timeout::timeout_from_secs(secs) else {
        return work.await;
    };
    let started = web_time::Instant::now();
    match tokio::time::timeout(limit, &mut work).await {
        Ok(inner) => {
            if let Some(token) = config
                .runtime
                .cancel_token
                .as_ref()
                .filter(|token| token.time_limit_reached())
            {
                super::time_limit::finish_grace(Ok(inner), token, secs, started)
            } else {
                inner
            }
        }
        Err(_elapsed) => match super::time_limit::begin_grace(config.runtime.cancel_token.as_ref(), secs, started) {
            Ok(token) => {
                let outcome = tokio::time::timeout(super::time_limit::PARTIAL_RESULT_GRACE, &mut work).await;
                super::time_limit::finish_grace(outcome, token, secs, started)
            }
            Err(timeout) => Err(timeout),
        },
    }
}

/// Without a usable tokio timer (no `tokio-runtime` feature, or the WASM build, where
/// `std::time::Instant::now()` panics) there is nothing to enforce a time limit with, but the
/// default `ExtractionConfig` sets `extraction_timeout_secs`, so erroring here would reject every
/// default call. Ignore the unenforceable limit and run the extraction instead. ~keep
#[cfg(any(not(feature = "tokio-runtime"), target_arch = "wasm32"))]
pub(super) async fn run_with_time_limit(config: &ExtractionConfig, work: TimedWork<'_>) -> Result<ExtractedDocument> {
    if config.extraction_timeout_secs > 0 {
        tracing::debug!(
            "extraction_timeout_secs is ignored on this target (no usable tokio timer); running without a timeout"
        );
    }
    work.await
}

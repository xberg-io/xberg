//! The ONNX Runtime session recipe: initializers outside the arena, the thread budget and the
//! execution providers, plus the rule for retrying a failed build on CPU.

use ort::session::Session;
use ort::session::builder::SessionBuilder;

use crate::core::config::acceleration::AccelerationConfig;
use crate::inference::discovery::OrtSessionError;

/// Everything but the optimisation level of the standard xberg session: the intra-op threads
/// (`OrtSessionOptions::max_threads` when set, else `thread_budget`), a single inter-op thread, initializers outside the arena, when `with_eps` the execution providers
/// `accel` selects, and the process-wide memory options. The saved-graph cache keys of the callers
/// name these options; the memory options do not change the saved graph.
pub(crate) fn session_builder(
    accel: Option<&AccelerationConfig>,
    thread_budget: usize,
    with_eps: bool,
) -> Result<SessionBuilder, OrtSessionError> {
    let options = crate::inference::options::ort_session_options();
    let threads = crate::inference::options::configured_thread_count(&options).unwrap_or(thread_budget);
    let mut builder = Session::builder(crate::inference::discovery::ort_environment()?)?
        .with_device_allocated_initializers()
        .map_err(|e| ort::Error::new(e.message()))?;
    builder = crate::inference::discovery::with_session_threads(builder, threads)?;
    #[cfg(all(test, feature = "layout-detection"))]
    if let Some(path) = crate::inference::recording::profile_prefix() {
        builder = builder
            .with_profiling(path)
            .map_err(|error| ort::Error::new(error.message()))?;
    }
    if with_eps {
        builder = crate::inference::discovery::apply_execution_providers(builder, accel)?;
    }
    builder = crate::inference::options::apply_memory_options(builder, &options)?;
    Ok(builder)
}

/// Whether a session build that failed with the platform execution provider may retry CPU-only.
/// Only an auto-detected provider may: a provider the caller named fails the build, and a retry
/// would replace that error with a CPU session nobody asked for.
///
/// Decided on the request alone, never on the error's text, which `ort` does not keep stable.
#[cfg(any(feature = "layout-detection", all(inference_ort, any(layout_detection, auto_rotate))))]
pub(crate) fn should_retry_on_cpu(explicit_provider_request: bool) -> bool {
    !explicit_provider_request
}

#[cfg(all(test, any(feature = "onnx-runtime", feature = "transcription")))]
mod tests {
    use crate::inference::discovery::{SESSION_THREADS_APPLIED, shared_thread_pool_active, test_ort_environment};
    use crate::inference::options::{OrtSessionOptions, ort_session_options, set_ort_session_options};

    struct RestoreOptions(OrtSessionOptions);

    impl Drop for RestoreOptions {
        fn drop(&mut self) {
            set_ort_session_options(&self.0);
        }
    }

    /// The count a session that owns its threads is built with; none is set on the shared pool.
    fn applied_threads(max_threads: Option<i32>, thread_budget: usize) -> Option<usize> {
        set_ort_session_options(&OrtSessionOptions {
            max_threads,
            ..Default::default()
        });
        SESSION_THREADS_APPLIED.with(|cell| cell.set(None));
        super::session_builder(None, thread_budget, false).expect("session builder");
        SESSION_THREADS_APPLIED.with(std::cell::Cell::get)
    }

    #[test]
    #[serial_test::serial]
    fn max_threads_replaces_the_thread_budget_of_a_session_with_its_own_threads() {
        if test_ort_environment("max_threads_replaces_the_thread_budget_of_a_session_with_its_own_threads").is_none() {
            return;
        }
        let _restore = RestoreOptions(ort_session_options());

        let configured = applied_threads(Some(2), 5);
        let unset = applied_threads(None, 5);

        let owns_threads = !shared_thread_pool_active();
        assert_eq!(configured, owns_threads.then_some(2));
        assert_eq!(unset, owns_threads.then_some(5));
    }
}

//! The ONNX Runtime session recipe: initializers outside the arena, the thread budget and the
//! execution providers, plus the rule for retrying a failed build on CPU.

use ort::session::Session;
use ort::session::builder::SessionBuilder;

use crate::core::config::acceleration::AccelerationConfig;
use crate::ort_discovery::OrtSessionError;

/// Everything but the optimisation level of the standard xberg session: thread budget, a single
/// inter-op thread, initializers outside the arena, when `with_eps` the execution providers
/// `accel` selects, and the process-wide memory options. The saved-graph cache keys of the callers
/// name these options; the memory options do not change the saved graph.
pub(crate) fn session_builder(
    accel: Option<&AccelerationConfig>,
    thread_budget: usize,
    with_eps: bool,
) -> Result<SessionBuilder, OrtSessionError> {
    let mut builder = Session::builder(crate::ort_discovery::ort_environment()?)?
        .with_device_allocated_initializers()
        .map_err(|e| ort::Error::new(e.message()))?;
    builder = crate::ort_discovery::with_session_threads(builder, thread_budget)?;
    #[cfg(all(test, feature = "layout-detection"))]
    if let Some(path) = crate::inference::recording::profile_prefix() {
        builder = builder
            .with_profiling(path)
            .map_err(|error| ort::Error::new(error.message()))?;
    }
    if with_eps {
        builder = crate::ort_discovery::apply_execution_providers(builder, accel)?;
    }
    let options = crate::ort_options::ort_session_options();
    builder = crate::ort_options::apply_memory_options(builder, &options)?;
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

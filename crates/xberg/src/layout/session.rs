#[cfg(all(test, unix))]
use ort::session::builder::SessionBuilder;

use crate::fork_safety::PidSession;

use crate::core::config::acceleration::AccelerationConfig;
use crate::layout::error::LayoutError;

/// Names the session options [`crate::inference::ort::session::session_builder`] sets, for the saved-graph cache key. Change it
/// whenever those options change in a way that can change the optimised graph.
#[cfg(unix)]
pub(crate) const SESSION_RECIPE: &str = "layout::session threads=budget/1 initializers=device v1";

/// Build an optimized ORT session from an ONNX model file.
///
/// `thread_budget` controls the number of intra-op threads for this session.
/// Pass the result of [`crate::core::config::concurrency::resolve_thread_budget`]
/// to respect the user's `ConcurrencyConfig`.
///
/// When `accel` is `None` or `Auto`, uses platform defaults:
/// - macOS: CoreML (Neural Engine / GPU)
/// - Linux: CUDA (GPU)
/// - Others: CPU only
///
/// An auto-detected EP (the default) silently falls back to CPU if unavailable. An
/// explicitly-requested EP (e.g. `cuda`, `tensorrt`, `coreml`) that is unavailable or fails to
/// build returns an error instead — see [`crate::inference::discovery::apply_execution_providers`].
pub(crate) fn build_session(
    path: &str,
    accel: Option<&AccelerationConfig>,
    thread_budget: usize,
) -> Result<PidSession, LayoutError> {
    commit_session(path, accel, thread_budget, true)
}

/// [`build_session`] that retries CPU-only when an auto-detected provider fails to build. An
/// explicitly requested provider returns its error. `label` names the model in the log.
#[cfg(any(feature = "pdf", feature = "ocr", feature = "ocr-wasm"))]
pub(crate) fn build_session_with_cpu_retry(
    path: &str,
    accel: Option<&AccelerationConfig>,
    thread_budget: usize,
    label: &str,
) -> Result<PidSession, LayoutError> {
    // Ahead of the first commit: the CPU retry skips the providers and would hide it. ~keep
    crate::inference::discovery::validate_execution_provider_override()
        .map_err(|error| LayoutError::Inference(error.to_string()))?;
    let first_error = match build_session(path, accel, thread_budget) {
        Ok(session) => return Ok(session),
        Err(error) => error,
    };
    if !crate::inference::ort::session::should_retry_on_cpu(crate::inference::discovery::is_explicit_provider_request(
        accel,
    )) {
        return Err(first_error);
    }
    tracing::warn!("{label}: platform EP failed ({first_error}), retrying with CPU-only");
    commit_session(path, accel, thread_budget, false)
        .inspect_err(|error| tracing::warn!("{label}: CPU-only also failed: {error}"))
}

fn commit_session(
    path: &str,
    accel: Option<&AccelerationConfig>,
    thread_budget: usize,
    with_eps: bool,
) -> Result<PidSession, LayoutError> {
    let configure = || crate::inference::ort::session::session_builder(accel, thread_budget, with_eps);
    #[cfg(unix)]
    let session = crate::inference::ort::optimized::commit_from_file(
        std::path::Path::new(path),
        crate::inference::discovery::session_is_cpu_only(accel, with_eps),
        SESSION_RECIPE,
        configure,
    );
    #[cfg(not(unix))]
    let session = configure().and_then(|builder| {
        let mut builder = builder
            .with_optimization_level(ort::session::builder::GraphOptimizationLevel::All)
            .map_err(|e| ort::Error::new(e.message()))?;
        Ok(builder.commit_from_file(path)?)
    });

    session.map(PidSession::new).map_err(LayoutError::from_ort_session)
}

/// The options of a layout session: [`crate::inference::ort::session::session_builder`] with the execution
/// providers `accel` selects.
#[cfg(all(test, unix))]
pub(crate) fn session_builder(
    accel: Option<&AccelerationConfig>,
    thread_budget: usize,
) -> Result<SessionBuilder, crate::inference::discovery::OrtSessionError> {
    crate::inference::ort::session::session_builder(accel, thread_budget, true)
}

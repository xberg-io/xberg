//! ONNX Runtime library auto-discovery and execution provider configuration.
//!
//! Preloads a discovered native runtime for dynamic ONNX consumers without
//! changing the process environment.
//!
//! Also provides `apply_execution_providers` for configuring GPU acceleration
//! on ORT session builders across all subsystems (layout, embeddings, OCR, etc.).

#[cfg(any(test, ort_session_providers))]
const XBERG_ORT_EP_ENV_VAR: &str = "XBERG_ORT_EP";

/// Parse a value of the `XBERG_ORT_EP` environment variable.
///
/// Accepts `cpu`, `coreml`, `cuda`, `tensorrt` and `auto`, ignoring case and surrounding
/// whitespace, and returns `None` for any other value. An unset or blank variable means no
/// override; any other unrecognised value is an error when a model session is built. A host that
/// wants to report a misspelled value before the first model loads checks it here.
///
/// Available with any of the features for which the build script sets `ort_session_providers`:
/// `layout-detection`, `embeddings`, `paddle-ocr-ort`, `auto-rotate`, `reranker`, `onnx-runtime`,
/// `transcription` or `ner-onnx`.
#[cfg(any(test, ort_session_providers))]
#[cfg_attr(alef, alef(skip))]
pub fn parse_execution_provider_override(
    value: &str,
) -> Option<crate::core::config::acceleration::ExecutionProviderType> {
    use crate::core::config::acceleration::ExecutionProviderType;

    match value.trim().to_ascii_lowercase().as_str() {
        "cpu" => Some(ExecutionProviderType::Cpu),
        "coreml" => Some(ExecutionProviderType::CoreMl),
        "cuda" => Some(ExecutionProviderType::Cuda),
        "tensorrt" => Some(ExecutionProviderType::TensorRt),
        "auto" => Some(ExecutionProviderType::Auto),
        _ => None,
    }
}

#[cfg(any(test, ort_session_providers))]
pub(crate) fn execution_provider_override() -> Option<crate::core::config::acceleration::ExecutionProviderType> {
    std::env::var(XBERG_ORT_EP_ENV_VAR)
        .ok()
        .and_then(|value| parse_execution_provider_override(&value))
}

/// An `XBERG_ORT_EP` value that [`parse_execution_provider_override`] does not accept.
///
/// Not an [`ort::Error`]: building one needs a loaded runtime, and this is checked before the
/// runtime is loaded.
#[cfg(any(test, ort_session_providers))]
#[derive(Debug, thiserror::Error)]
#[error("XBERG_ORT_EP value '{value}' is not recognised; expected one of: cpu, coreml, cuda, tensorrt, auto")]
pub(crate) struct InvalidProviderOverride {
    value: String,
}

/// Reject a misspelled `XBERG_ORT_EP`. The session builders that honour the override call this,
/// because [`execution_provider_override`] reads an unrecognised value as no override. Sceptre OCR
/// builds its own sessions and does not read the variable.
#[cfg(ort_session_providers)]
pub(crate) fn validate_execution_provider_override() -> Result<(), InvalidProviderOverride> {
    validated_execution_provider_override().map(|_| ())
}

/// Snapshot the override for clients that key sessions by the selected provider.
#[cfg(ort_session_providers)]
pub(crate) fn validated_execution_provider_override()
-> Result<Option<crate::core::config::acceleration::ExecutionProviderType>, InvalidProviderOverride> {
    let Some(value) = std::env::var_os(XBERG_ORT_EP_ENV_VAR) else {
        return Ok(None);
    };
    let value = value.to_string_lossy();
    check_execution_provider_override(&value)?;
    Ok(parse_execution_provider_override(&value))
}

#[cfg(any(test, ort_session_providers))]
fn check_execution_provider_override(value: &str) -> Result<(), InvalidProviderOverride> {
    if value.trim().is_empty() || parse_execution_provider_override(value).is_some() {
        return Ok(());
    }
    Err(InvalidProviderOverride {
        value: value.to_string(),
    })
}

/// Note how this build obtains ONNX Runtime. A dynamic build loads it in [`ort_environment`],
/// which every session builder goes through first and which returns the cached load failure.
#[cfg(any(ort_session_providers, feature = "sceptre-ocr-ort"))]
pub(crate) fn ensure_ort_available() {
    #[cfg(all(feature = "ort-bundled", not(feature = "ort-dynamic")))]
    tracing::debug!("ONNX Runtime is linked; skipping system library discovery");
}

/// Explicit ONNX Runtime library override; the name is ort's own.
#[cfg(ort_dynamic_discovery)]
const ORT_DYLIB_PATH_ENV_VAR: &str = "ORT_DYLIB_PATH";

#[cfg(any(test, ort_dynamic_discovery))]
#[path = "discovery/library.rs"]
mod library;

#[cfg(ort_dynamic_discovery)]
use library::{OrtSource, SearchPolicy};

#[cfg(ort_dynamic_discovery)]
const SEARCH_POLICY: SearchPolicy = if cfg!(feature = "ort-strict-discovery") {
    SearchPolicy::Strict
} else {
    SearchPolicy::LoaderFallback
};

/// Why the dynamically loaded ONNX Runtime library is unavailable.
#[cfg(ort_dynamic_discovery)]
#[derive(Debug)]
pub(crate) enum OrtRuntimeError {
    /// `ORT_DYLIB_PATH` is relative, which `ort-strict-discovery` refuses: the loader would
    /// resolve it against the current directory.
    RelativeOverride { value: std::path::PathBuf },
    /// No candidate the search order names exists, is trusted and loads.
    NotFound {
        tried: Vec<std::path::PathBuf>,
        untrusted: Vec<(std::path::PathBuf, String)>,
        /// The bare name handed to the platform loader, and why it did not open.
        loader: Option<(&'static str, String)>,
    },
    /// The explicit library, or the first discovered one when none loaded, could not be loaded.
    Load {
        path: std::path::PathBuf,
        source: ort::LoadDynamicError,
    },
}

#[cfg(ort_dynamic_discovery)]
impl std::fmt::Display for OrtRuntimeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RelativeOverride { value } => write!(
                f,
                "{ORT_DYLIB_PATH_ENV_VAR} is the relative path `{}`; set it to the absolute path of an \
                 ONNX Runtime 1.{}+ library",
                value.display(),
                ort::MINOR_VERSION
            ),
            Self::NotFound {
                tried,
                untrusted,
                loader,
            } => {
                write!(f, "ONNX Runtime library not found; searched:")?;
                for path in tried {
                    write!(f, " `{}`", path.display())?;
                }
                for (path, reason) in untrusted {
                    write!(f, "; skipped `{}`: {reason}", path.display())?;
                }
                if let Some((name, reason)) = loader {
                    write!(f, "; the platform library search did not open `{name}`: {reason}")?;
                }
                write!(
                    f,
                    ". The release CLI ships the library next to the xberg executable; otherwise set \
                     {ORT_DYLIB_PATH_ENV_VAR} to the absolute path of an ONNX Runtime 1.{}+ library",
                    ort::MINOR_VERSION
                )
            }
            Self::Load { path, source } => write!(
                f,
                "could not load the ONNX Runtime library `{}`: {source}. Point \
                 {ORT_DYLIB_PATH_ENV_VAR} at a working ONNX Runtime 1.{}+ library",
                path.display(),
                ort::MINOR_VERSION
            ),
        }
    }
}

#[cfg(ort_dynamic_discovery)]
impl std::error::Error for OrtRuntimeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::RelativeOverride { .. } | Self::NotFound { .. } => None,
            Self::Load { source, .. } => Some(source),
        }
    }
}

/// Load ONNX Runtime the first time a model needs it, exactly once per process.
///
/// The outcome, success or failure, is cached: later callers get the same result instead of
/// a second `dlopen`, and a failure never falls through to ort's own loader on a later ort call.
#[cfg(ort_dynamic_discovery)]
pub(crate) fn preload_ort_runtime() -> Result<(), std::sync::Arc<OrtRuntimeError>> {
    static RUNTIME: std::sync::OnceLock<Result<(), std::sync::Arc<OrtRuntimeError>>> = std::sync::OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            let explicit = std::env::var_os(ORT_DYLIB_PATH_ENV_VAR);
            let image = match SEARCH_POLICY {
                SearchPolicy::Strict => library::running_executable(),
                SearchPolicy::LoaderFallback => library::xberg_image().or_else(library::running_executable),
            };
            let system: Vec<&std::path::Path> = library::platform_candidates()
                .iter()
                .map(std::path::Path::new)
                .collect();
            let path = preload_ort_runtime_from(explicit.as_deref(), image.as_deref(), &system, SEARCH_POLICY)
                .map_err(std::sync::Arc::new)?;
            tracing::debug!(path = %path.display(), "Loaded ONNX Runtime");
            Ok(())
        })
        .clone()
}

/// Resolve the library with [`library::resolve_ort_library`] and load it; uncached.
///
/// A discovered library that does not load (a wrong architecture, a missing dependency, too
/// old a version) is skipped for the next one; the first such failure is reported when nothing
/// loads. An explicit library is never skipped.
#[cfg(ort_dynamic_discovery)]
fn preload_ort_runtime_from(
    explicit: Option<&std::ffi::OsStr>,
    image: Option<&std::path::Path>,
    system: &[&std::path::Path],
    policy: SearchPolicy,
) -> Result<std::path::PathBuf, OrtRuntimeError> {
    let search = match library::resolve_ort_library(explicit, image, system, policy) {
        // Load the library and leave environment creation to the caller. ~keep
        OrtSource::Explicit(path) => {
            return match ort::init_from(&path) {
                Ok(_builder) => Ok(path),
                Err(source) => Err(OrtRuntimeError::Load { path, source }),
            };
        }
        OrtSource::RelativeOverride(value) => return Err(OrtRuntimeError::RelativeOverride { value }),
        OrtSource::Search(search) => search,
    };
    for (path, reason) in &search.untrusted {
        // Library consumers may still reach the same file through the platform loader. ~keep
        if policy == SearchPolicy::Strict {
            tracing::warn!(path = %path.display(), %reason, "Skipping an ONNX Runtime library another user could have placed");
        } else {
            tracing::debug!(path = %path.display(), %reason, "Skipping an ONNX Runtime library another user could have placed");
        }
    }
    let mut first_failure = None;
    for path in search.found {
        match ort::init_from(&path) {
            Ok(_builder) => return Ok(path),
            Err(source) => {
                tracing::debug!(path = %path.display(), %source, "ONNX Runtime candidate did not load; trying the next");
                if first_failure.is_none() {
                    first_failure = Some(OrtRuntimeError::Load { path, source });
                }
            }
        }
    }
    let mut loader = None;
    if let Some(name) = search.loader_name {
        // ort resolves a bare name beside the executable when present, else through the
        // platform loader's search path. ~keep
        match ort::init_from(name) {
            Ok(_builder) => return Ok(std::path::PathBuf::from(name)),
            Err(ort::LoadDynamicError::Dlopen { error, .. }) => loader = Some((name, error.to_string())),
            Err(source) => {
                if first_failure.is_none() {
                    first_failure = Some(OrtRuntimeError::Load {
                        path: std::path::PathBuf::from(name),
                        source,
                    });
                }
            }
        }
    }
    Err(first_failure.unwrap_or(OrtRuntimeError::NotFound {
        tried: search.tried,
        untrusted: search.untrusted,
        loader,
    }))
}

/// Outcome of deciding how to register a GPU execution provider, given whether it was
/// explicitly requested and whether ONNX Runtime reports (compile-time) support for it.
///
/// `is_available()` on an [`ort::ep::ExecutionProvider`] only reports that ONNX Runtime was
/// *compiled with* the provider — it does not mean the provider can actually load at session
/// creation (e.g. missing CUDA runtime libraries). `RegisterStrict` accounts for that gap: the
/// caller asked for this provider by name, so a registration failure must be reported, not
/// swallowed by `ort`'s default `fail_silently` policy.
#[cfg(any(
    test,
    all(
        ort_session_providers,
        any(target_os = "macos", feature = "cuda", feature = "tensorrt")
    )
))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GpuEpOutcome {
    /// Register the provider and require registration to succeed; a load failure at session
    /// creation must surface as an error, since the caller explicitly asked for this provider.
    RegisterStrict,
    /// Register the provider on a best-effort basis; a load failure falls back to CPU silently
    /// (`ort`'s default policy). Only reachable for the unspecified/`auto` path.
    RegisterBestEffort,
    /// Do not attempt registration: the caller explicitly requested a provider ONNX Runtime was
    /// not compiled to support.
    ErrorUnavailable,
    /// Do not attempt registration: the provider is unavailable and nothing explicit was
    /// requested, so falling back to CPU is the documented, silent `auto` behavior.
    SkipToCpu,
}

// Keep the policy independently testable with simulated provider availability. ~keep
#[cfg(any(
    test,
    all(
        ort_session_providers,
        any(target_os = "macos", feature = "cuda", feature = "tensorrt")
    )
))]
pub(crate) fn decide_gpu_ep_outcome(explicit: bool, is_available: bool) -> GpuEpOutcome {
    match (explicit, is_available) {
        (true, true) => GpuEpOutcome::RegisterStrict,
        (true, false) => GpuEpOutcome::ErrorUnavailable,
        (false, true) => GpuEpOutcome::RegisterBestEffort,
        (false, false) => GpuEpOutcome::SkipToCpu,
    }
}

/// Build the error message for a GPU execution provider that was explicitly requested but is
/// not available in the loaded ONNX Runtime. Names both the provider and a concrete suggestion
/// so the caller can act on it immediately, per the error-context convention (operation,
/// input, root cause, suggestion).
#[cfg(any(
    test,
    all(
        ort_session_providers,
        any(target_os = "macos", feature = "cuda", feature = "tensorrt")
    )
))]
pub(crate) fn unavailable_gpu_ep_error_message(provider_name: &str, suggestion: &str) -> String {
    format!(
        "{provider_name} execution provider requested but not available in the loaded ONNX \
         Runtime. {suggestion}"
    )
}

/// Resolve the execution provider a session build will attempt for `accel`: the `XBERG_ORT_EP`
/// env override first, then `accel`'s configured provider, then
/// [`crate::core::config::acceleration::ExecutionProviderType::Auto`].
/// Mirrors the resolution `apply_execution_providers` performs internally; factored out so
/// callers that need this decision *before* invoking `apply_execution_providers` — e.g. deciding
/// whether a failed session build may retry CPU-only, see `OrtBackend::build_session` in
/// `inference::ort::backend` — do not re-derive it independently and risk it drifting out of sync.
#[cfg(any(test, ort_session_providers))]
pub(crate) fn resolve_execution_provider(
    accel: Option<&crate::core::config::acceleration::AccelerationConfig>,
) -> crate::core::config::acceleration::ExecutionProviderType {
    use crate::core::config::acceleration::ExecutionProviderType;

    execution_provider_override()
        .unwrap_or_else(|| accel.map(|a| a.provider.clone()).unwrap_or(ExecutionProviderType::Auto))
}

/// Whether `accel` (plus any `XBERG_ORT_EP` override) resolves to an explicitly-requested
/// execution provider, as opposed to
/// [`crate::core::config::acceleration::ExecutionProviderType::Auto`]. `apply_execution_providers`
/// hard-errors on an explicit request it cannot satisfy rather than falling back to CPU — callers
/// that build a session must not swallow that error into a silent CPU retry.
#[cfg(any(test, all(ort_session_providers, inference_ort, any(layout_detection, auto_rotate))))]
pub(crate) fn is_explicit_provider_request(
    accel: Option<&crate::core::config::acceleration::AccelerationConfig>,
) -> bool {
    resolve_execution_provider(accel) != crate::core::config::acceleration::ExecutionProviderType::Auto
}

/// A session-building failure that stays constructible when ONNX Runtime is not loaded.
///
/// Building an [`ort::Error`] calls `CreateStatus` through the ORT API, which with
/// `load-dynamic` makes ort `dlopen` its default library name and panic when that fails. A
/// runtime that could not be loaded is therefore carried as [`OrtSessionError::Runtime`] and
/// must never be converted into an [`ort::Error`]. [`OrtSessionError::Ort`] only ever holds an
/// error ort produced, which implies the runtime was loaded.
#[cfg(any(ort_session_providers, feature = "sceptre-ocr-ort"))]
#[derive(Debug, thiserror::Error)]
pub(crate) enum OrtSessionError {
    /// The ONNX Runtime library could not be resolved or loaded.
    #[cfg(ort_dynamic_discovery)]
    #[error(transparent)]
    Runtime(std::sync::Arc<OrtRuntimeError>),
    /// ONNX Runtime itself reported an error.
    #[error(transparent)]
    Ort(#[from] ort::Error),
}

/// The process-wide ONNX Runtime environment every session builder in this crate shares; ort
/// takes it as an argument and ONNX Runtime requires it to outlive every session.
/// The `xberg-paddle-ocr`, `xberg-gliner` and `sceptre` session builders are handed this same
/// environment when it is created, so call this before they load a model. ~keep
///
/// This is the only way into ort for session builders: it loads the runtime first, so every
/// later ort call and [`ort::Error`] runs against the resolved library.
#[cfg(any(ort_session_providers, feature = "sceptre-ocr-ort"))]
pub(crate) fn ort_environment() -> Result<&'static ort::environment::Environment, OrtSessionError> {
    static ENVIRONMENT: std::sync::OnceLock<ort::environment::Environment> = std::sync::OnceLock::new();
    static INIT: std::sync::Mutex<()> = std::sync::Mutex::new(());
    if let Some(environment) = ENVIRONMENT.get() {
        return Ok(environment);
    }
    // ONNX Runtime allows one environment per process, so a second concurrent `build()` fails
    // rather than duplicating work: serialize the first creation. ~keep
    let _init = INIT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(environment) = ENVIRONMENT.get() {
        return Ok(environment);
    }
    ensure_ort_available();
    // A failed dynamic load must stop here: any ort call would otherwise make ort retry with
    // its own name-based loader search. ~keep
    #[cfg(ort_dynamic_discovery)]
    preload_ort_runtime().map_err(OrtSessionError::Runtime)?;
    let environment = create_environment()?;
    // Sibling crates adopt it before it is published, so a thread that finds it published never
    // builds one of their sessions ahead of the adoption or its shared-pool flag. ~keep
    #[cfg(feature = "paddle-ocr-ort")]
    if !adopt_environment_with(
        &environment,
        xberg_paddle_ocr::adopt_ort_environment,
        xberg_paddle_ocr::adopt_environment_with_shared_thread_pool,
    ) {
        tracing::warn!("PaddleOCR already holds its own ONNX Runtime environment");
    }
    #[cfg(feature = "ner-onnx")]
    if !adopt_environment_with(
        &environment,
        xberg_gliner::adopt_ort_environment,
        xberg_gliner::adopt_environment_with_shared_thread_pool,
    ) {
        tracing::warn!("GLiNER already holds its own ONNX Runtime environment");
    }
    Ok(ENVIRONMENT.get_or_init(|| environment))
}

/// Build the environment with its global thread pool and record the pool's size.
#[cfg(any(ort_session_providers, feature = "sceptre-ocr-ort"))]
fn build_environment() -> Result<ort::environment::Environment, OrtSessionError> {
    let config = shared_thread_pool_config();
    let pool = ort::environment::GlobalThreadPoolOptions::default()
        .with_intra_threads(config.intra_threads)?
        .with_inter_threads(config.inter_threads)?
        .with_spin_control(config.spin_control)?;
    let environment = ort::init().with_global_thread_pool(pool).build()?;
    SHARED_POOL_THREADS.store(config.intra_threads, std::sync::atomic::Ordering::Release);
    Ok(environment)
}

#[cfg(all(ort_session_providers, not(feature = "sceptre-ocr-ort")))]
fn create_environment() -> Result<ort::environment::Environment, OrtSessionError> {
    build_environment()
}

/// Build the environment and hand it to Sceptre. A host that requested Sceptre's environment
/// first leaves none to build, so xberg takes Sceptre's, which has no shared pool.
#[cfg(feature = "sceptre-ocr-ort")]
fn create_environment() -> Result<ort::environment::Environment, OrtSessionError> {
    match build_environment() {
        Ok(environment) => {
            if !sceptre::adopt_ort_environment(&environment) {
                tracing::warn!("Sceptre already holds its own ONNX Runtime environment");
            }
            Ok(environment)
        }
        Err(error) => {
            let Ok(environment) = sceptre::ort_environment() else {
                return Err(error);
            };
            tracing::warn!(%error, "Using Sceptre's ONNX Runtime environment, which has no shared thread pool");
            Ok(environment.clone())
        }
    }
}

#[cfg(any(ort_session_providers, feature = "sceptre-ocr-ort"))]
/// Intra-op size of the process-wide ONNX Runtime thread pool, or 0 while it is not in use (the
/// environment is not built yet, or Sceptre built it first).
static SHARED_POOL_THREADS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Size the shared pool takes: `OrtSessionOptions::max_threads` as set when the environment is
/// built, else the standard thread budget. Floored at 1.
#[cfg(any(ort_session_providers, feature = "sceptre-ocr-ort"))]
fn shared_pool_threads() -> usize {
    crate::inference::options::intra_thread_count(&crate::ort_session_options())
}

#[cfg(any(ort_session_providers, feature = "sceptre-ocr-ort"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SharedThreadPoolConfig {
    intra_threads: usize,
    inter_threads: usize,
    spin_control: bool,
}

#[cfg(any(ort_session_providers, feature = "sceptre-ocr-ort"))]
fn shared_thread_pool_config() -> SharedThreadPoolConfig {
    SharedThreadPoolConfig {
        intra_threads: shared_pool_threads(),
        // Sequential execution creates no inter-op pool; one thread bounds any parallel branch. ~keep
        inter_threads: 1,
        // Idle workers otherwise busy-wait between operators and take CPU from xberg's own
        // rayon and tokio workers. Scheduling only, results are unchanged. ~keep
        spin_control: false,
    }
}

/// Whether every session of this process computes on the one shared ONNX Runtime thread pool
/// (`with_global_thread_pool`), rather than on a pool of its own. The pool is sized once, when the
/// environment is created, so a later `OrtSessionOptions::max_threads` does not resize it.
#[cfg(ort_session_providers)]
pub(crate) fn shared_thread_pool_active() -> bool {
    SHARED_POOL_THREADS.load(std::sync::atomic::Ordering::Acquire) != 0
}

/// Size of the shared pool, or `None` while it is not in use.
#[cfg(any(ort_session_providers, feature = "sceptre-ocr-ort"))]
pub(crate) fn shared_thread_pool_size() -> Option<usize> {
    Some(SHARED_POOL_THREADS.load(std::sync::atomic::Ordering::Acquire)).filter(|n| *n != 0)
}

/// What a cached session's thread budget contributes to its cache key: 0 under the shared pool,
/// which ignores per-session budgets, else the budget (at least 1) the session owns its threads
/// for. Read after the session exists, since building the first one creates the environment.
#[cfg(feature = "layout-detection")]
pub(crate) fn session_threads_key(thread_budget: usize) -> usize {
    if shared_thread_pool_active() {
        0
    } else {
        thread_budget.max(1)
    }
}

/// Threading of one session. Under the shared pool this sets nothing: ONNX Runtime ignores
/// per-session thread options once a session is committed against the global pool, and spinning is
/// already off pool-wide. Without it (an environment xberg did not configure) the session gets its
/// own `threads` intra-op threads, one inter-op thread and no spinning.
#[cfg(ort_session_providers)]
// GLiNER keeps its own thread settings, so an `ner-onnx`-only build registers providers without
// calling this. ~keep
#[cfg_attr(
    not(any(
        feature = "onnx-runtime",
        feature = "layout-detection",
        feature = "paddle-ocr-ort",
        feature = "auto-rotate",
        feature = "transcription"
    )),
    allow(dead_code)
)]
pub(crate) fn with_session_threads(
    builder: ort::session::builder::SessionBuilder,
    threads: usize,
) -> Result<ort::session::builder::SessionBuilder, ort::Error> {
    if shared_thread_pool_active() {
        #[cfg(test)]
        SPINNING_DISABLED.with(|cell| cell.set(true));
        return Ok(builder);
    }
    #[cfg(test)]
    SESSION_THREADS_APPLIED.with(|cell| cell.set(Some(threads)));
    let builder = builder
        .with_intra_threads(threads)
        .map_err(|e| ort::Error::new(e.message()))?
        .with_inter_threads(1)
        .map_err(|e| ort::Error::new(e.message()))?;
    without_spinning(builder)
}

/// Hand `environment` to a sibling crate, telling it about the shared thread pool when there is one.
#[cfg(any(feature = "paddle-ocr-ort", feature = "ner-onnx"))]
fn adopt_environment_with(
    environment: &ort::environment::Environment,
    adopt: fn(&ort::environment::Environment) -> bool,
    adopt_shared_pool: fn(&ort::environment::Environment) -> bool,
) -> bool {
    if shared_thread_pool_active() {
        adopt_shared_pool(environment)
    } else {
        adopt(environment)
    }
}

/// The shared environment for a test that runs ONNX Runtime, or `None` after printing why when
/// the runtime cannot be loaded and `XBERG_REQUIRE_TRACT_PARITY` (set by CI's model jobs) does
/// not require it. The load is checked before [`ort_environment`]: building any `ort::Error`
/// calls into the runtime, so on a failed dynamic load ort falls back to a bare-name `dlopen`
/// and panics.
#[cfg(all(
    test,
    any(ort_session_providers, feature = "ner-onnx"),
    any(
        feature = "onnx-runtime",
        feature = "paddle-ocr-ort",
        feature = "transcription",
        all(inference_ort, any(layout_detection, auto_rotate), model_download, unix)
    )
))]
pub(crate) fn test_ort_environment(test: &str) -> Option<&'static ort::environment::Environment> {
    #[cfg(ort_dynamic_discovery)]
    if let Err(error) = preload_ort_runtime() {
        assert!(
            std::env::var_os("XBERG_REQUIRE_TRACT_PARITY").is_none(),
            "XBERG_REQUIRE_TRACT_PARITY is set but ONNX Runtime cannot be loaded for {test}: {error}"
        );
        eprintln!("SKIP: ONNX Runtime not available ({error}): {test}");
        return None;
    }
    Some(ort_environment().unwrap_or_else(|error| panic!("{test}: ONNX Runtime environment failed: {error}")))
}

/// Apply execution providers to an ORT session builder based on [`AccelerationConfig`].
///
/// Shared by all ORT consumers (layout detection, embeddings, PaddleOCR, doc orientation).
///
/// When a GPU provider is **explicitly requested** (e.g. `cuda`, `tensorrt`) this function
/// returns an error with an actionable message if either (a) ONNX Runtime was not compiled
/// with that provider, or (b) the provider fails to load at session-creation time (e.g. a
/// missing CUDA runtime library) — `is_available()` alone cannot detect the second case, so
/// explicit registrations are additionally marked `error_on_failure()`. When `auto` is used,
/// unavailable or unloadable GPU providers fall back to CPU silently, with an info-level log.
///
/// An unrecognised `XBERG_ORT_EP` value is an error.
///
/// [`AccelerationConfig`]: crate::core::config::acceleration::AccelerationConfig
#[cfg(ort_session_providers)]
pub(crate) fn apply_execution_providers(
    builder: ort::session::builder::SessionBuilder,
    accel: Option<&crate::core::config::acceleration::AccelerationConfig>,
) -> Result<ort::session::builder::SessionBuilder, ort::Error> {
    apply_execution_providers_with_auto_cpu(builder, accel, false)
}

/// A model can require CPU for automatic selection while retaining explicit provider requests.
/// Resolve the environment override first so even an environment value of `auto` is covered.
#[cfg(ort_session_providers)]
pub(crate) fn apply_execution_providers_with_auto_cpu(
    builder: ort::session::builder::SessionBuilder,
    accel: Option<&crate::core::config::acceleration::AccelerationConfig>,
    auto_cpu: bool,
) -> Result<ort::session::builder::SessionBuilder, ort::Error> {
    validate_execution_provider_override().map_err(|error| ort::Error::new(error.to_string()))?;
    let provider = provider_with_auto_cpu(resolve_execution_provider(accel), auto_cpu);
    apply_resolved_execution_provider(builder, provider, accel.map_or(0, |config| config.device_id))
}

#[cfg(any(test, ort_session_providers))]
fn provider_with_auto_cpu(
    provider: crate::core::config::acceleration::ExecutionProviderType,
    auto_cpu: bool,
) -> crate::core::config::acceleration::ExecutionProviderType {
    use crate::core::config::acceleration::ExecutionProviderType;

    match provider {
        ExecutionProviderType::Auto if auto_cpu => ExecutionProviderType::Cpu,
        provider => provider,
    }
}

#[cfg(ort_session_providers)]
pub(crate) fn apply_resolved_execution_provider(
    builder: ort::session::builder::SessionBuilder,
    provider: crate::core::config::acceleration::ExecutionProviderType,
    device_id: u32,
) -> Result<ort::session::builder::SessionBuilder, ort::Error> {
    use crate::core::config::acceleration::ExecutionProviderType;

    #[cfg(not(any(feature = "cuda", feature = "tensorrt")))]
    let _ = device_id;

    let builder = match provider {
        ExecutionProviderType::Cpu => {
            tracing::debug!("ORT session: CPU execution provider (explicit)");
            let cpu = ort_environment()
                .map_err(|error| ort::Error::new(error.to_string()))?
                .devices()
                .find(|device| device.ep().is_ok_and(|name| name == "CPUExecutionProvider"))
                .ok_or_else(|| ort::Error::new("ONNX Runtime did not expose its built-in CPU execution provider"))?;
            // ~keep ORT's automatic device selection can otherwise register Core ML on macOS.
            let builder = builder
                .with_auto_device(ort::session::builder::AutoDevicePolicy::PreferCPU)
                .map_err(|error| ort::Error::new(error.message()))?;
            let builder = builder
                .with_no_environment_execution_providers()
                .map_err(|error| ort::Error::new(error.message()))?;
            builder
                .with_devices([cpu], None)
                .map_err(|error| ort::Error::new(error.message()))?
        }
        #[cfg(target_os = "macos")]
        ExecutionProviderType::CoreMl => register_coreml_strict(builder)?,
        #[cfg(not(target_os = "macos"))]
        ExecutionProviderType::CoreMl => {
            return Err(ort::Error::new(
                "CoreML execution provider requested but this build target is not macOS. \
                 CoreML is only available on macOS.",
            ));
        }
        #[cfg(feature = "cuda")]
        ExecutionProviderType::Cuda => register_cuda_strict(builder, device_id)?,
        #[cfg(not(feature = "cuda"))]
        ExecutionProviderType::Cuda => {
            return Err(ort::Error::new(
                "CUDA execution provider requested but this build was compiled without CUDA \
                 support; rebuild with the `cuda` feature.",
            ));
        }
        #[cfg(feature = "tensorrt")]
        ExecutionProviderType::TensorRt => register_tensorrt_strict(builder, device_id)?,
        #[cfg(not(feature = "tensorrt"))]
        ExecutionProviderType::TensorRt => {
            return Err(ort::Error::new(
                "TensorRT execution provider requested but this build was compiled without \
                 TensorRT support; rebuild with the `tensorrt` feature.",
            ));
        }
        ExecutionProviderType::Auto => register_auto_providers(builder)?,
    };

    Ok(builder)
}

/// How a recognition run failed when the automatic provider could not be recovered on CPU.
#[cfg(any(
    test,
    all(feature = "pdf", feature = "layout-detection"),
    all(feature = "formula-recognition", any(feature = "ocr", feature = "ocr-wasm"))
))]
pub(crate) enum CpuRetryFailure<E> {
    /// The first attempt failed and no CPU retry applied: an explicit provider, or an error `retryable` refused.
    Initial(E),
    /// The first attempt failed and the CPU retry failed too.
    Retried { initial: E, cpu: E },
}

/// The acceleration config of the one CPU retry.
#[cfg(any(
    test,
    all(feature = "pdf", feature = "layout-detection"),
    all(feature = "formula-recognition", any(feature = "ocr", feature = "ocr-wasm"))
))]
pub(crate) fn cpu_retry_acceleration() -> crate::core::config::acceleration::AccelerationConfig {
    crate::core::config::acceleration::AccelerationConfig {
        provider: crate::core::config::acceleration::ExecutionProviderType::Cpu,
        ..Default::default()
    }
}

/// Run `run` (the whole operation: session build and inference) with `accel`. When it fails
/// under the automatic provider and `retryable` accepts the error, run it once more on CPU.
///
/// An explicit provider, including the `XBERG_ORT_EP` override (`provider_overridden`), never
/// retries: the first error is returned. On recovery the result carries the first error, for
/// [`cpu_recovery_warning`].
#[cfg(any(
    test,
    all(feature = "pdf", feature = "layout-detection"),
    all(feature = "formula-recognition", any(feature = "ocr", feature = "ocr-wasm"))
))]
pub(crate) fn run_with_auto_cpu_retry<T, E: std::fmt::Display>(
    accel: Option<&crate::core::config::acceleration::AccelerationConfig>,
    provider_overridden: bool,
    retryable: impl Fn(&E) -> bool,
    mut run: impl FnMut(Option<&crate::core::config::acceleration::AccelerationConfig>) -> Result<T, E>,
) -> Result<(T, Option<E>), CpuRetryFailure<E>> {
    use crate::core::config::acceleration::ExecutionProviderType;

    let initial = match run(accel) {
        Ok(output) => return Ok((output, None)),
        Err(error) => error,
    };
    let uses_auto = !provider_overridden && accel.is_none_or(|a| a.provider == ExecutionProviderType::Auto);
    if !uses_auto || !retryable(&initial) {
        return Err(CpuRetryFailure::Initial(initial));
    }
    tracing::warn!(error = %initial, "automatic execution provider failed, retrying once with CPU");
    match run(Some(&cpu_retry_acceleration())) {
        Ok(output) => Ok((output, Some(initial))),
        Err(cpu) => Err(CpuRetryFailure::Retried { initial, cpu }),
    }
}

/// Warning for an operation that failed under the automatic provider and recovered on CPU.
#[cfg(any(
    test,
    all(feature = "pdf", feature = "layout-detection"),
    all(feature = "formula-recognition", any(feature = "ocr", feature = "ocr-wasm"))
))]
pub(crate) fn cpu_recovery_warning(
    source: &'static str,
    what: &str,
    error: &impl std::fmt::Display,
) -> crate::types::ProcessingWarning {
    crate::types::ProcessingWarning {
        source: std::borrow::Cow::Borrowed(source),
        message: std::borrow::Cow::Owned(format!("automatic {what} failed ({error}); recovered on CPU")),
    }
}

/// The user-facing name of an execution provider, as `provider` is written in a config file.
#[cfg(any(
    test,
    all(feature = "pdf", feature = "layout-detection"),
    all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")),
    all(feature = "formula-recognition", any(feature = "ocr", feature = "ocr-wasm"))
))]
pub(crate) fn provider_name(provider: &crate::core::config::acceleration::ExecutionProviderType) -> &'static str {
    use crate::core::config::acceleration::ExecutionProviderType;

    match provider {
        ExecutionProviderType::Auto => "auto",
        ExecutionProviderType::Cpu => "cpu",
        ExecutionProviderType::CoreMl => "coreml",
        ExecutionProviderType::Cuda => "cuda",
        ExecutionProviderType::TensorRt => "tensorrt",
    }
}

/// For a failure under an explicit GPU provider, the sentence that names it and says why no
/// CPU retry ran. `None` for `auto` and `cpu`.
#[cfg(any(
    test,
    all(
        feature = "layout-detection",
        any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
    ),
    all(feature = "formula-recognition", any(feature = "ocr", feature = "ocr-wasm"))
))]
pub(crate) fn explicit_provider_note(
    accel: Option<&crate::core::config::acceleration::AccelerationConfig>,
) -> Option<String> {
    use crate::core::config::acceleration::ExecutionProviderType;

    let provider = resolve_execution_provider(accel);
    if matches!(provider, ExecutionProviderType::Auto | ExecutionProviderType::Cpu) {
        return None;
    }
    Some(format!(
        "the {} execution provider was requested explicitly, so there was no CPU retry",
        provider_name(&provider)
    ))
}

/// The processing warning for a failed layout or formula read: `detail`, then the sentence of
/// [`explicit_provider_note`] when an explicit GPU provider was in effect.
#[cfg(any(
    all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")),
    all(feature = "pdf", feature = "formula-recognition")
))]
pub(crate) fn provider_failure_warning(
    source: &'static str,
    detail: String,
    accel: Option<&crate::core::config::acceleration::AccelerationConfig>,
) -> crate::types::ProcessingWarning {
    let message = match explicit_provider_note(accel) {
        Some(note) => format!("{detail}; {note}"),
        None => detail,
    };
    crate::core::diagnostics::warning(source, message)
}

#[cfg(all(test, ort_session_providers))]
thread_local! {
    pub(crate) static SPINNING_DISABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Per-session intra-op count last applied by [`with_session_threads`], or `None` when the
    /// session took its threads from the shared pool.
    pub(crate) static SESSION_THREADS_APPLIED: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// Turn off intra-op spinning: idle ONNX Runtime workers otherwise busy-wait between operators
/// and take CPU from xberg's own rayon and tokio workers. Scheduling only, results are unchanged.
/// Inter-op spinning is left alone because sequential execution creates no inter-op pool.
#[cfg(ort_session_providers)]
pub(crate) fn without_spinning(
    builder: ort::session::builder::SessionBuilder,
) -> Result<ort::session::builder::SessionBuilder, ort::Error> {
    let builder = builder
        .with_intra_op_spinning(false)
        .map_err(|e| ort::Error::new(e.message()))?;
    #[cfg(test)]
    SPINNING_DISABLED.with(|cell| cell.set(true));
    Ok(builder)
}

/// Whether `auto` can register a GPU execution provider in this build: CoreML on macOS, CUDA on
/// Linux builds with the `cuda` feature. Elsewhere `auto` is the CPU provider alone.
/// `register_auto_providers` makes the same choice with `cfg` blocks; keep the two in step.
#[cfg(any(
    all(feature = "pdf", feature = "layout-detection"),
    all(
        ort_session_providers,
        inference_ort,
        any(layout_detection, auto_rotate),
        model_download,
        unix
    )
))]
pub(crate) const fn auto_may_register_gpu() -> bool {
    cfg!(any(target_os = "macos", all(target_os = "linux", feature = "cuda")))
}

/// Whether a session built with `apply_execution_providers(builder, accel)` (or without it, when
/// `with_eps` is false) runs on the CPU execution provider alone. Mirrors the provider choice in
/// `apply_execution_providers` and `register_auto_providers` (`auto_may_register_gpu`).
#[cfg(all(
    ort_session_providers,
    inference_ort,
    any(layout_detection, auto_rotate),
    model_download,
    unix
))]
pub(crate) fn session_is_cpu_only(
    accel: Option<&crate::core::config::acceleration::AccelerationConfig>,
    with_eps: bool,
) -> bool {
    use crate::core::config::acceleration::ExecutionProviderType;

    if !with_eps {
        return true;
    }
    match resolve_execution_provider(accel) {
        ExecutionProviderType::Cpu => true,
        ExecutionProviderType::Auto => !auto_may_register_gpu(),
        ExecutionProviderType::CoreMl | ExecutionProviderType::Cuda | ExecutionProviderType::TensorRt => false,
    }
}

/// Build the CoreML execution provider, honouring the `XBERG_COREML_FORMAT` and
/// `XBERG_COREML_UNITS` environment overrides. An unrecognised value is warned about and
/// ignored rather than failing session creation. ~keep
#[cfg(ort_session_providers)]
#[cfg(target_os = "macos")]
fn build_coreml_ep() -> ort::ep::CoreML {
    use ort::ep::coreml::{ComputeUnits, ModelFormat};
    let mut ep = ort::ep::CoreML::default();
    if let Ok(fmt) = std::env::var("XBERG_COREML_FORMAT") {
        match fmt.trim().to_ascii_lowercase().as_str() {
            "mlprogram" => ep = ep.with_model_format(ModelFormat::MLProgram),
            "neuralnetwork" | "nn" => ep = ep.with_model_format(ModelFormat::NeuralNetwork),
            other => tracing::warn!(value = other, "ignoring unknown XBERG_COREML_FORMAT"),
        }
    }
    if let Ok(units) = std::env::var("XBERG_COREML_UNITS") {
        match units.trim().to_ascii_lowercase().as_str() {
            "all" => ep = ep.with_compute_units(ComputeUnits::All),
            "cpu_and_ne" => ep = ep.with_compute_units(ComputeUnits::CPUAndNeuralEngine),
            "cpu_and_gpu" => ep = ep.with_compute_units(ComputeUnits::CPUAndGPU),
            "cpu_only" => ep = ep.with_compute_units(ComputeUnits::CPUOnly),
            other => tracing::warn!(value = other, "ignoring unknown XBERG_COREML_UNITS"),
        }
    }
    ep
}

/// Register CoreML as an explicitly requested provider: unavailable or unloadable is an error,
/// never a silent CPU fallback. ~keep
#[cfg(ort_session_providers)]
#[cfg(target_os = "macos")]
fn register_coreml_strict(
    builder: ort::session::builder::SessionBuilder,
) -> Result<ort::session::builder::SessionBuilder, ort::Error> {
    use ort::ep::ExecutionProvider;

    let ep = build_coreml_ep();
    match decide_gpu_ep_outcome(
        true,
        <ort::ep::CoreML as ExecutionProvider>::is_available().unwrap_or(false),
    ) {
        GpuEpOutcome::RegisterStrict => {
            tracing::info!("ORT session: CoreML execution provider available, using GPU");
            builder
                .with_execution_providers([ep.build().error_on_failure()])
                .map_err(|e| ort::Error::new(e.message()))
        }
        _ => Err(ort::Error::new(unavailable_gpu_ep_error_message(
            "CoreML",
            "Set ORT_DYLIB_PATH to an ONNX Runtime build that includes CoreML support.",
        ))),
    }
}

/// Register CUDA as an explicitly requested provider: unavailable or unloadable is an error,
/// never a silent CPU fallback. ~keep
#[cfg(ort_session_providers)]
#[cfg(feature = "cuda")]
fn register_cuda_strict(
    builder: ort::session::builder::SessionBuilder,
    device_id: u32,
) -> Result<ort::session::builder::SessionBuilder, ort::Error> {
    use ort::ep::ExecutionProvider;

    let ep = ort::ep::CUDA::default().with_device_id(device_id as i32);
    match decide_gpu_ep_outcome(
        true,
        <ort::ep::CUDA as ExecutionProvider>::is_available().unwrap_or(false),
    ) {
        GpuEpOutcome::RegisterStrict => {
            tracing::info!(device_id, "ORT session: CUDA execution provider available, using GPU");
            builder
                .with_execution_providers([ep.build().error_on_failure()])
                .map_err(|e| ort::Error::new(e.message()))
        }
        _ => Err(ort::Error::new(unavailable_gpu_ep_error_message(
            "CUDA",
            "Install a CUDA-enabled ONNX Runtime and set ORT_DYLIB_PATH to point at it \
             (see https://github.com/microsoft/onnxruntime/releases).",
        ))),
    }
}

/// Register TensorRT as an explicitly requested provider: unavailable or unloadable is an error,
/// never a silent CPU fallback. ~keep
#[cfg(ort_session_providers)]
#[cfg(feature = "tensorrt")]
fn register_tensorrt_strict(
    builder: ort::session::builder::SessionBuilder,
    device_id: u32,
) -> Result<ort::session::builder::SessionBuilder, ort::Error> {
    use ort::ep::ExecutionProvider;

    let ep = ort::ep::TensorRT::default().with_device_id(device_id as i32);
    match decide_gpu_ep_outcome(
        true,
        <ort::ep::TensorRT as ExecutionProvider>::is_available().unwrap_or(false),
    ) {
        GpuEpOutcome::RegisterStrict => {
            tracing::info!(
                device_id,
                "ORT session: TensorRT execution provider available, using GPU"
            );
            builder
                .with_execution_providers([ep.build().error_on_failure()])
                .map_err(|e| ort::Error::new(e.message()))
        }
        _ => Err(ort::Error::new(unavailable_gpu_ep_error_message(
            "TensorRT",
            "Install a TensorRT-enabled ONNX Runtime and set ORT_DYLIB_PATH to point at it \
             (see https://github.com/microsoft/onnxruntime/releases).",
        ))),
    }
}

/// `auto`: try the platform GPU provider best-effort and fall back to CPU with an info-level log
/// when it is unavailable or fails to load. The platforms with a GPU branch here are exactly
/// those where `auto_may_register_gpu` is true. ~keep
#[cfg(ort_session_providers)]
fn register_auto_providers(
    builder: ort::session::builder::SessionBuilder,
) -> Result<ort::session::builder::SessionBuilder, ort::Error> {
    #[cfg(any(target_os = "macos", all(target_os = "linux", feature = "cuda")))]
    use ort::ep::ExecutionProvider;

    #[cfg(target_os = "macos")]
    let builder = {
        let ep = build_coreml_ep();
        match decide_gpu_ep_outcome(
            false,
            <ort::ep::CoreML as ExecutionProvider>::is_available().unwrap_or(false),
        ) {
            GpuEpOutcome::RegisterBestEffort => {
                tracing::info!("ORT session: auto — CoreML available, using GPU");
                builder
                    .with_execution_providers([ep.build()])
                    .map_err(|e| ort::Error::new(e.message()))?
            }
            _ => {
                tracing::info!("ORT session: auto — CoreML not available, using CPU");
                builder
            }
        }
    };
    #[cfg(all(target_os = "linux", feature = "cuda"))]
    let builder = {
        let ep = ort::ep::CUDA::default();
        match decide_gpu_ep_outcome(
            false,
            <ort::ep::CUDA as ExecutionProvider>::is_available().unwrap_or(false),
        ) {
            GpuEpOutcome::RegisterBestEffort => {
                tracing::info!("ORT session: auto — CUDA available, using GPU");
                builder
                    .with_execution_providers([ep.build()])
                    .map_err(|e| ort::Error::new(e.message()))?
            }
            _ => {
                tracing::info!(
                    "ORT session: auto — CUDA not available, using CPU. \
                     For GPU support, set ORT_DYLIB_PATH to a CUDA-enabled ONNX Runtime."
                );
                builder
            }
        }
    };
    #[cfg(all(target_os = "linux", not(feature = "cuda")))]
    let builder = {
        tracing::debug!("ORT session: auto — using CPU. Rebuild with the `cuda` feature for GPU support.");
        builder
    };
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let builder = {
        tracing::debug!("ORT session: auto — no platform GPU EP, using CPU");
        builder
    };

    Ok(builder)
}

#[cfg(test)]
mod tests {
    use super::{
        GpuEpOutcome, decide_gpu_ep_outcome, is_explicit_provider_request, parse_execution_provider_override,
        resolve_execution_provider, unavailable_gpu_ep_error_message,
    };
    use crate::core::config::acceleration::{AccelerationConfig, ExecutionProviderType};

    // These tests exercise `decide_gpu_ep_outcome` with an injected `is_available` bool rather
    // than a real `ort::ep::ExecutionProvider::is_available()` call. Real EP availability
    // varies by machine (GPU box vs CI runner), so asserting against actual hardware would be
    // flaky in one direction or the other; the decision logic itself has no such dependency.

    #[test]
    fn explicit_request_for_unavailable_provider_errors_instead_of_falling_back() {
        // Fails against the unfixed code: before this change, an explicit GPU request that
        // fails `is_available()` returned an error already (that part was correct) but nothing
        // distinguished "explicit + unavailable" from "explicit + available-but-fails-to-load"
        // — the latter fell back to CPU silently because `error_on_failure()` was never called.
        // This test pins the first half of the decision the fix makes explicit and reusable.
        assert_eq!(decide_gpu_ep_outcome(true, false), GpuEpOutcome::ErrorUnavailable);
    }

    #[test]
    fn explicit_request_for_available_provider_is_registered_strictly() {
        // Fails against the unfixed code: `decide_gpu_ep_outcome` does not exist prior to this
        // fix, and the production arms it now drives called `.build()` without
        // `.error_on_failure()`, so an available-but-unloadable provider fell back to CPU
        // silently instead of surfacing the registration failure. `RegisterStrict` is the
        // outcome that carries `error_on_failure()` into the actual EP dispatch (see the CUDA,
        // TensorRT, and CoreML arms of `apply_execution_providers`).
        assert_eq!(decide_gpu_ep_outcome(true, true), GpuEpOutcome::RegisterStrict);
    }

    #[test]
    fn unspecified_provider_falls_back_to_cpu_silently_regardless_of_availability() {
        // Control: the legitimate `auto` path must never error and must never request strict
        // registration, whether or not the provider happens to be available. Fails against the
        // unfixed code because `decide_gpu_ep_outcome` does not exist; once it exists, this
        // guards against a future change accidentally tightening `auto` to `error_on_failure`.
        assert_eq!(decide_gpu_ep_outcome(false, false), GpuEpOutcome::SkipToCpu);
        assert_eq!(decide_gpu_ep_outcome(false, true), GpuEpOutcome::RegisterBestEffort);
        for is_available in [false, true] {
            let outcome = decide_gpu_ep_outcome(false, is_available);
            assert_ne!(outcome, GpuEpOutcome::ErrorUnavailable, "auto must never error");
            assert_ne!(outcome, GpuEpOutcome::RegisterStrict, "auto must never require success");
        }
    }

    #[test]
    fn unavailable_gpu_ep_error_names_the_provider_and_the_suggestion() {
        // Fails against the unfixed code: `unavailable_gpu_ep_error_message` does not exist
        // prior to this fix. It pins the constraint that the error names both the EP that was
        // requested and why it is unavailable, as used by the CUDA, TensorRT, and CoreML arms.
        let message = unavailable_gpu_ep_error_message("CUDA", "Install a CUDA-enabled ONNX Runtime.");
        assert!(
            message.contains("CUDA execution provider requested"),
            "message: {message:?}"
        );
        assert!(
            message.contains("not available in the loaded ONNX Runtime"),
            "message: {message:?}"
        );
        assert!(
            message.contains("Install a CUDA-enabled ONNX Runtime."),
            "message: {message:?}"
        );
    }

    #[test]
    fn unavailable_gpu_ep_error_distinguishes_providers() {
        let cuda = unavailable_gpu_ep_error_message("CUDA", "suggestion");
        let tensorrt = unavailable_gpu_ep_error_message("TensorRT", "suggestion");
        let coreml = unavailable_gpu_ep_error_message("CoreML", "suggestion");
        assert_ne!(cuda, tensorrt);
        assert_ne!(cuda, coreml);
        assert_ne!(tensorrt, coreml);
    }

    #[test]
    fn blank_execution_provider_overrides_are_absent() {
        for value in ["", " ", "\t\r\n"] {
            assert_eq!(parse_execution_provider_override(value), None, "value: {value:?}");
        }
    }

    #[test]
    fn unrecognized_execution_provider_overrides_are_absent() {
        for value in ["invalid", "gpu", "core-ml", "cpu,cuda"] {
            assert_eq!(parse_execution_provider_override(value), None, "value: {value:?}");
        }
    }

    #[test]
    fn blank_and_recognised_provider_overrides_validate() {
        for value in ["", "  ", " CUDA ", "cpu", "coreml", "tensorrt", "auto"] {
            assert!(
                super::check_execution_provider_override(value).is_ok(),
                "value: {value:?}"
            );
        }
    }

    #[test]
    fn a_misspelled_provider_override_is_rejected_by_name() {
        let error = super::check_execution_provider_override("cudaa").expect_err("misspelled");
        assert_eq!(
            error.to_string(),
            "XBERG_ORT_EP value 'cudaa' is not recognised; expected one of: cpu, coreml, cuda, tensorrt, auto"
        );
    }

    #[cfg(all(
        ort_session_providers,
        any(
            feature = "onnx-runtime",
            feature = "paddle-ocr-ort",
            feature = "transcription",
            all(inference_ort, any(layout_detection, auto_rotate), model_download, unix)
        )
    ))]
    #[test]
    fn a_misspelled_provider_override_fails_provider_registration() {
        const CHILD: &str = "XBERG_MISSPELLED_REGISTRATION_CHILD";
        let test = "a_misspelled_provider_override_fails_provider_registration";
        if std::env::var_os(CHILD).is_some() {
            let Some(environment) = super::test_ort_environment(test) else {
                return;
            };
            let builder = ort::session::Session::builder(environment).expect("create a session builder");
            let Err(error) = super::apply_execution_providers(builder, None) else {
                panic!("a misspelled XBERG_ORT_EP registered providers");
            };
            assert_eq!(
                error.to_string(),
                "XBERG_ORT_EP value 'cudaa' is not recognised; expected one of: cpu, coreml, cuda, tensorrt, auto"
            );
            return;
        }

        let output = std::process::Command::new(std::env::current_exe().expect("locate the test executable"))
            .args([
                "--exact",
                &format!("inference::discovery::tests::{test}"),
                "--nocapture",
            ])
            .env("XBERG_ORT_EP", "cudaa")
            .env(CHILD, "1")
            .output()
            .expect("run the isolated provider override test");
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed; 0 failed"),
            "isolated test failed: stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
    }

    #[test]
    fn explicit_gpu_providers_resolve_to_explicit_request() {
        for provider in [
            ExecutionProviderType::CoreMl,
            ExecutionProviderType::Cuda,
            ExecutionProviderType::TensorRt,
        ] {
            let accel = AccelerationConfig { provider, device_id: 0 };
            assert_eq!(resolve_execution_provider(Some(&accel)), accel.provider);
            assert!(
                is_explicit_provider_request(Some(&accel)),
                "provider {:?} must resolve as explicit",
                accel.provider
            );
        }
    }

    #[test]
    fn auto_provider_and_absent_config_resolve_to_not_explicit() {
        // Fails against the unfixed code: prior to this fix there was no way to distinguish an
        // auto-detected provider from an explicitly-requested one outside of
        // `apply_execution_providers` itself, which is exactly why `OrtBackend::build_session`
        // retried CPU-only on ANY session-build error, including an explicit request that
        // `apply_execution_providers` deliberately hard-errored on (commit b0444fffdd).
        let auto = AccelerationConfig {
            provider: ExecutionProviderType::Auto,
            device_id: 0,
        };
        assert_eq!(resolve_execution_provider(Some(&auto)), ExecutionProviderType::Auto);
        assert!(!is_explicit_provider_request(Some(&auto)));
        assert_eq!(resolve_execution_provider(None), ExecutionProviderType::Auto);
        assert!(!is_explicit_provider_request(None));
    }

    #[test]
    fn recognized_execution_provider_overrides_are_parsed() {
        for (value, expected) in [
            ("cpu", ExecutionProviderType::Cpu),
            (" COREML ", ExecutionProviderType::CoreMl),
            ("cuda", ExecutionProviderType::Cuda),
            ("TensorRT", ExecutionProviderType::TensorRt),
            ("auto", ExecutionProviderType::Auto),
        ] {
            assert_eq!(
                parse_execution_provider_override(value),
                Some(expected),
                "value: {value:?}"
            );
        }
    }
}

#[cfg(test)]
#[path = "discovery/resolution_tests.rs"]
mod resolution_tests;

#[cfg(all(
    test,
    any(
        feature = "paddle-ocr-ort",
        feature = "ner-onnx",
        all(feature = "sceptre-ocr-ort", feature = "auto-rotate"),
        all(ort_session_providers, feature = "formula-recognition")
    )
))]
mod shared_environment_tests {
    fn field(number: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![(number << 3) | 2, payload.len() as u8];
        out.extend_from_slice(payload);
        out
    }

    fn varint_field(number: u8, value: u8) -> Vec<u8> {
        vec![number << 3, value]
    }

    fn value_info(name: &str) -> Vec<u8> {
        let dim = field(1, &varint_field(1, 1));
        let tensor = [varint_field(1, 1), field(2, &dim)].concat();
        let type_proto = field(1, &tensor);
        [field(1, name.as_bytes()), field(2, &type_proto)].concat()
    }

    /// A one-node `Identity` ONNX model: loads under any ONNX Runtime without model assets.
    pub(super) fn identity_model() -> Vec<u8> {
        let node = [field(1, b"x"), field(2, b"y"), field(4, b"Identity")].concat();
        let graph = [
            field(1, &node),
            field(2, b"g"),
            field(11, &value_info("x")),
            field(12, &value_info("y")),
        ]
        .concat();
        [varint_field(1, 8), field(7, &graph), field(8, &varint_field(2, 13))].concat()
    }

    #[cfg(any(
        feature = "onnx-runtime",
        feature = "paddle-ocr-ort",
        all(inference_ort, any(layout_detection, auto_rotate), model_download, unix)
    ))]
    #[test]
    fn the_environment_runs_every_session_on_one_shared_pool() {
        if super::test_ort_environment("the_environment_runs_every_session_on_one_shared_pool").is_none() {
            return;
        }
        assert!(super::shared_thread_pool_active());
        assert!(super::shared_thread_pool_size().is_some_and(|threads| threads >= 1));
    }

    #[cfg(ort_session_providers)]
    struct RestoreOptions(crate::inference::options::OrtSessionOptions);

    #[cfg(ort_session_providers)]
    impl Drop for RestoreOptions {
        fn drop(&mut self) {
            crate::inference::options::set_ort_session_options(&self.0);
        }
    }

    #[cfg(ort_session_providers)]
    #[test]
    #[serial_test::serial]
    fn shared_pool_size_comes_from_max_threads() {
        let _restore = RestoreOptions(crate::inference::options::ort_session_options());
        let default_budget = crate::core::config::concurrency::resolve_thread_budget(None);
        let requested = if default_budget == 1 { 2 } else { default_budget - 1 };
        let options = crate::inference::options::OrtSessionOptions {
            max_threads: Some(i32::try_from(requested).expect("requested thread count fits i32")),
            ..Default::default()
        };
        crate::inference::options::set_ort_session_options(&options);
        assert_eq!(super::shared_pool_threads(), requested);
        assert_ne!(super::shared_pool_threads(), default_budget);

        for (raw, expected) in [(0, 1), (-3, 1)] {
            let clamped = crate::inference::options::OrtSessionOptions {
                max_threads: Some(raw),
                ..Default::default()
            };
            crate::inference::options::set_ort_session_options(&clamped);
            assert_eq!(super::shared_pool_threads(), expected, "max_threads={raw}");
        }
    }

    #[cfg(ort_session_providers)]
    #[test]
    fn shared_thread_pool_uses_one_inter_op_thread_and_disables_spinning() {
        let config = super::shared_thread_pool_config();
        assert_eq!(config.inter_threads, 1);
        assert!(!config.spin_control, "idle pool workers must not spin");
    }

    #[cfg(all(
        ort_session_providers,
        any(
            feature = "onnx-runtime",
            feature = "paddle-ocr-ort",
            all(inference_ort, any(layout_detection, auto_rotate), model_download, unix)
        )
    ))]
    #[test]
    fn a_session_under_the_shared_pool_sets_no_thread_count() {
        let name = "a_session_under_the_shared_pool_sets_no_thread_count";
        let Some(environment) = super::test_ort_environment(name) else {
            return;
        };
        assert!(super::shared_thread_pool_active());
        super::SESSION_THREADS_APPLIED.with(|cell| cell.set(None));
        let builder = ort::session::Session::builder(environment).expect("session builder");
        let builder = super::with_session_threads(builder, 4).expect("session threading");
        assert_eq!(
            super::SESSION_THREADS_APPLIED.with(|cell| cell.get()),
            None,
            "a session under the shared pool sets no per-session threads"
        );
        drop(builder);
    }

    #[cfg(all(
        feature = "paddle-ocr-ort",
        feature = "ner-onnx",
        any(
            feature = "onnx-runtime",
            feature = "paddle-ocr-ort",
            all(inference_ort, any(layout_detection, auto_rotate), model_download, unix)
        )
    ))]
    #[test]
    fn sibling_crates_adopt_the_shared_pool() {
        if super::test_ort_environment("sibling_crates_adopt_the_shared_pool").is_none() {
            return;
        }
        assert!(super::shared_thread_pool_active());
        assert!(xberg_paddle_ocr::shared_thread_pool_active());
        assert!(xberg_gliner::shared_thread_pool_active());
    }

    /// Cached sessions are reusable at any budget when they share the pool.
    #[cfg(all(feature = "layout-detection", feature = "onnx-runtime"))]
    #[test]
    fn cached_sessions_are_keyed_by_budget_only_without_the_shared_pool() {
        if super::test_ort_environment("cached_sessions_are_keyed_by_budget_only_without_the_shared_pool").is_none() {
            return;
        }
        assert_eq!(super::session_threads_key(1), 0);
        assert_eq!(super::session_threads_key(8), 0);
    }

    #[test]
    fn repeated_calls_return_the_same_environment() {
        use ort::AsPointer as _;

        let first = super::ort_environment().expect("environment");
        let second = super::ort_environment().expect("second call must not rebuild");
        assert_eq!(first.ptr(), second.ptr());
    }

    #[cfg(all(ort_session_providers, feature = "formula-recognition"))]
    #[test]
    fn explicit_cpu_executes_only_on_the_builtin_provider() {
        use crate::core::config::acceleration::ExecutionProviderType;
        use ort::session::{Session, builder::GraphOptimizationLevel};
        use ort::value::Tensor;

        let environment = super::ort_environment().expect("ONNX Runtime environment");
        let profile = tempfile::tempdir().expect("temporary ONNX Runtime profile directory");
        let builder = Session::builder(environment).expect("session builder");
        let mut session = super::apply_resolved_execution_provider(builder, ExecutionProviderType::Cpu, 0)
            .expect("explicit CPU session options")
            .with_optimization_level(GraphOptimizationLevel::Disable)
            .expect("keep the identity operator in the profile")
            .with_profiling(profile.path().join("identity"))
            .expect("enable profiling")
            .commit_from_memory(&identity_model())
            .expect("identity session");

        let input = Tensor::from_array(([1usize], vec![42.0f32])).expect("identity input");
        let outputs = session.run(ort::inputs!["x" => input]).expect("identity inference");
        let (_, output) = outputs["y"].try_extract_tensor::<f32>().expect("identity output");
        assert_eq!(output, &[42.0]);
        drop(outputs);

        let file = session.end_profiling().expect("finished ONNX Runtime profile");
        let events: Vec<serde_json::Value> =
            serde_json::from_slice(&std::fs::read(file).expect("read profile")).expect("parse profile");
        let providers: Vec<_> = events
            .iter()
            .filter_map(|event| event["args"]["provider"].as_str())
            .collect();
        assert_eq!(providers, ["CPUExecutionProvider"]);
    }

    #[cfg(feature = "paddle-ocr-ort")]
    #[test]
    fn paddle_loads_under_the_shared_environment() {
        use xberg_paddle_ocr::base_net::BaseNet;
        super::ort_environment().expect("environment");
        let mut net = xberg_paddle_ocr::db_net::DbNet::new();
        // A PaddleOCR-created environment would fail here: ort allows one per process.
        net.init_model_from_memory_with_ort_builder(&identity_model(), 1, None)
            .expect("paddle must reuse the shared environment");
        assert!(!xberg_paddle_ocr::adopt_ort_environment(
            super::ort_environment().expect("environment")
        ));
    }

    #[cfg(feature = "ner-onnx")]
    #[test]
    fn gliner_loads_under_the_shared_environment() {
        let dir = tempfile::tempdir().expect("tempdir");
        let tokenizer = dir.path().join("tokenizer.json");
        std::fs::write(
            &tokenizer,
            r#"{"version":"1.0","model":{"type":"WordLevel","vocab":{"[UNK]":0},"unk_token":"[UNK]"}}"#,
        )
        .expect("write tokenizer");
        let model = dir.path().join("model.onnx");
        std::fs::write(&model, identity_model()).expect("write model");
        super::ort_environment().expect("environment");
        let result = xberg_gliner::Gliner::with_runtime(
            xberg_gliner::Parameters::default(),
            xberg_gliner::RuntimeConfig::default(),
            &tokenizer,
            &model,
        );
        // The identity model has no GLiNER inputs, so loading must get past session creation and
        // stop at schema validation; an `Ort` error here means GLiNER built its own environment.
        assert!(
            matches!(result, Err(xberg_gliner::GlinerError::UnexpectedModelSchema { .. })),
            "unexpected result: {:?}",
            result.err()
        );
    }
}

#[cfg(all(test, feature = "sceptre-ocr-ort", feature = "auto-rotate"))]
#[path = "discovery/sceptre_tests.rs"]
mod sceptre_tests;

#[cfg(all(test, feature = "sceptre-ocr-ort", ort_dynamic_discovery))]
#[path = "discovery/dynamic_sceptre_tests.rs"]
mod dynamic_sceptre_tests;

#[cfg(all(
    test,
    ort_dynamic_discovery,
    any(ort_session_providers, feature = "ner-onnx"),
    any(target_os = "linux", target_os = "macos")
))]
#[path = "discovery/unloaded_runtime_tests.rs"]
mod unloaded_runtime_tests;

#[cfg(all(
    test,
    feature = "ort-dynamic",
    any(feature = "sceptre-ocr-ort", feature = "auto-rotate")
))]
#[path = "discovery/runtime_route_tests.rs"]
mod runtime_route_tests;

#[cfg(test)]
mod auto_cpu_retry_tests {
    use super::{
        CpuRetryFailure, cpu_recovery_warning, cpu_retry_acceleration, execution_provider_override,
        explicit_provider_note, parse_execution_provider_override, provider_name, provider_with_auto_cpu,
        run_with_auto_cpu_retry,
    };
    use crate::core::config::acceleration::{AccelerationConfig, ExecutionProviderType};

    fn accel(provider: ExecutionProviderType) -> AccelerationConfig {
        AccelerationConfig {
            provider,
            ..Default::default()
        }
    }

    #[test]
    fn model_cpu_policy_changes_only_automatic_provider_selection() {
        let auto = parse_execution_provider_override("auto").expect("valid environment override");
        assert_eq!(provider_with_auto_cpu(auto.clone(), false), ExecutionProviderType::Auto);
        assert_eq!(provider_with_auto_cpu(auto, true), ExecutionProviderType::Cpu);
        for provider in [
            ExecutionProviderType::Cpu,
            ExecutionProviderType::CoreMl,
            ExecutionProviderType::Cuda,
            ExecutionProviderType::TensorRt,
        ] {
            assert_eq!(provider_with_auto_cpu(provider.clone(), true), provider);
        }
    }

    type Outcome = Result<(u8, Option<String>), CpuRetryFailure<String>>;

    /// Runs `failures` leading attempts as errors, then succeeds; returns the providers tried.
    fn attempts(
        config: Option<&AccelerationConfig>,
        overridden: bool,
        failures: usize,
        retryable: bool,
    ) -> (Vec<ExecutionProviderType>, Outcome) {
        let mut tried = Vec::new();
        let outcome = run_with_auto_cpu_retry(
            config,
            overridden,
            |_| retryable,
            |attempt| {
                tried.push(attempt.map_or(ExecutionProviderType::Auto, |a| a.provider.clone()));
                if tried.len() <= failures {
                    Err(format!("attempt {} failed", tried.len()))
                } else {
                    Ok(7)
                }
            },
        );
        (tried, outcome)
    }

    #[test]
    fn auto_recovers_on_cpu_after_one_failure() {
        for config in [None, Some(accel(ExecutionProviderType::Auto))] {
            let (tried, outcome) = attempts(config.as_ref(), false, 1, true);

            assert_eq!(tried, [ExecutionProviderType::Auto, ExecutionProviderType::Cpu]);
            let (value, recovered) = outcome.ok().expect("the CPU retry recovers");
            assert_eq!((value, recovered.as_deref()), (7, Some("attempt 1 failed")));
        }
    }

    #[test]
    fn auto_reports_both_errors_when_the_cpu_retry_fails() {
        let (tried, outcome) = attempts(None, false, 2, true);

        assert_eq!(tried, [ExecutionProviderType::Auto, ExecutionProviderType::Cpu]);
        match outcome {
            Err(CpuRetryFailure::Retried { initial, cpu }) => {
                assert_eq!(
                    (initial.as_str(), cpu.as_str()),
                    ("attempt 1 failed", "attempt 2 failed")
                );
            }
            other => panic!("expected both errors, got ok={}", other.is_ok()),
        }
    }

    #[test]
    fn a_success_on_the_first_attempt_runs_once() {
        let (tried, outcome) = attempts(None, false, 0, true);

        assert_eq!(tried, [ExecutionProviderType::Auto]);
        assert_eq!(outcome.ok().expect("first attempt succeeds"), (7, None));
    }

    #[test]
    fn an_explicit_provider_never_retries() {
        for provider in [
            ExecutionProviderType::Cpu,
            ExecutionProviderType::CoreMl,
            ExecutionProviderType::Cuda,
            ExecutionProviderType::TensorRt,
        ] {
            let (tried, outcome) = attempts(Some(&accel(provider.clone())), false, 1, true);

            assert_eq!(tried, [provider]);
            assert!(matches!(outcome, Err(CpuRetryFailure::Initial(error)) if error == "attempt 1 failed"));
        }
    }

    #[test]
    fn an_environment_override_never_retries() {
        let (tried, outcome) = attempts(None, true, 1, true);

        assert_eq!(tried, [ExecutionProviderType::Auto]);
        assert!(matches!(outcome, Err(CpuRetryFailure::Initial(_))));
    }

    #[test]
    fn an_error_the_caller_refuses_is_not_retried() {
        let (tried, outcome) = attempts(None, false, 1, false);

        assert_eq!(tried, [ExecutionProviderType::Auto]);
        assert!(matches!(outcome, Err(CpuRetryFailure::Initial(_))));
    }

    #[test]
    fn the_retry_runs_on_the_cpu_config() {
        assert_eq!(cpu_retry_acceleration().provider, ExecutionProviderType::Cpu);
    }

    #[test]
    fn the_recovery_warning_names_the_source_the_operation_and_the_error() {
        let warning = cpu_recovery_warning("formula_recognition", "formula recognition", &"load failed");

        assert_eq!(warning.source, "formula_recognition");
        assert_eq!(
            warning.message,
            "automatic formula recognition failed (load failed); recovered on CPU"
        );
    }

    #[test]
    #[serial_test::serial]
    fn the_explicit_note_names_a_gpu_provider_and_stays_silent_for_auto_and_cpu() {
        assert!(
            execution_provider_override().is_none(),
            "XBERG_ORT_EP must be unset for this test"
        );
        let note = explicit_provider_note(Some(&accel(ExecutionProviderType::CoreMl))).expect("coreml is explicit");

        assert_eq!(
            note,
            "the coreml execution provider was requested explicitly, so there was no CPU retry"
        );
        assert_eq!(explicit_provider_note(None), None);
        assert_eq!(explicit_provider_note(Some(&accel(ExecutionProviderType::Cpu))), None);
        assert_eq!(provider_name(&ExecutionProviderType::TensorRt), "tensorrt");
    }
}

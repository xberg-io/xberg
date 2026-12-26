//! Readiness gate and opt-in startup model warming.
//!
//! `XBERG_WARM` (or `serve --warm`) names model families (`layout`, `embeddings`) whose
//! sessions are built before the server reports ready. `GET /ready` answers 503 until the
//! warm-up finishes and 200 afterwards; `GET /health` stays a cheap liveness probe. Without a
//! selection the gate starts open. A failed warm-up stops the server.

use std::future::Future;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use axum::{Json, extract::State, http::StatusCode};
use serde::{Deserialize, Serialize};

use crate::{ExtractionConfig, Result, error::XbergError};

/// Environment variable listing the model families to warm at startup.
#[cfg(test)]
pub(crate) const WARM_ENV: &str = crate::core::server_config::env::WARM;

/// Shared readiness flag behind `GET /ready`.
#[derive(Debug, Clone)]
pub(crate) struct Readiness(Arc<AtomicBool>);

impl Readiness {
    pub(crate) fn ready() -> Self {
        Self(Arc::new(AtomicBool::new(true)))
    }

    pub(crate) fn warming() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }

    pub(crate) fn mark_ready(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub(crate) fn is_ready(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// Response body of `GET /ready`.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct ReadyResponse {
    /// `ready` once startup warming has finished, `warming` before.
    #[cfg_attr(feature = "api", schema(example = "ready"))]
    pub status: String,
}

/// Readiness endpoint handler.
///
/// GET /ready
#[cfg_attr(
    feature = "api",
    utoipa::path(
        get,
        path = "/ready",
        tag = "health",
        responses(
            (status = 200, description = "Startup warming finished; the server accepts traffic", body = ReadyResponse),
            (status = 503, description = "Startup warming still running", body = ReadyResponse),
        )
    )
)]
pub(crate) async fn ready_handler(State(readiness): State<Readiness>) -> (StatusCode, Json<ReadyResponse>) {
    if readiness.is_ready() {
        (
            StatusCode::OK,
            Json(ReadyResponse {
                status: "ready".to_string(),
            }),
        )
    } else {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(ReadyResponse {
                status: "warming".to_string(),
            }),
        )
    }
}

/// A model family that `XBERG_WARM` can name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WarmFamily {
    Layout,
    Embeddings,
}

/// Parse a comma-separated family list. Empty entries are ignored; an unknown name is an error
/// so a typo does not silently leave the pod cold.
#[cfg(test)]
pub(crate) fn parse_families(raw: &str) -> Result<Vec<WarmFamily>> {
    parse_families_from(raw, WARM_ENV)
}

fn parse_families_from(raw: &str, source: &str) -> Result<Vec<WarmFamily>> {
    let mut families = Vec::new();
    for name in raw.split(',').map(str::trim).filter(|n| !n.is_empty()) {
        let family = match name.to_ascii_lowercase().as_str() {
            "layout" => WarmFamily::Layout,
            "embeddings" => WarmFamily::Embeddings,
            other => {
                return Err(XbergError::validation(format!(
                    "{source}: unknown model family '{other}'. Supported: layout, embeddings"
                )));
            }
        };
        if !families.contains(&family) {
            families.push(family);
        }
    }
    Ok(families)
}

/// Label of the selection in validation messages: a `[server] warm` key or `XBERG_WARM`.
const WARM_CONFIGURED: &str = "server.warm (XBERG_WARM)";

/// Read and validate `ServerConfig::warm` against what this build and config can warm. An entry
/// may itself be a comma-separated list.
pub(crate) fn families_from_selection(warm: &[String], config: &ExtractionConfig) -> Result<Vec<WarmFamily>> {
    let families = parse_families_from(&warm.join(","), WARM_CONFIGURED)?;
    for family in &families {
        check_available(*family, WARM_CONFIGURED, config)?;
    }
    Ok(families)
}

fn check_available(family: WarmFamily, source: &str, config: &ExtractionConfig) -> Result<()> {
    let _ = config;
    match family {
        WarmFamily::Layout => {
            #[cfg(not(all(
                feature = "layout-detection",
                any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
            )))]
            return Err(XbergError::validation(format!(
                "{source}=layout requires a build with the 'layout-detection' feature"
            )));
            #[cfg(all(
                feature = "layout-detection",
                any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
            ))]
            Ok(())
        }
        WarmFamily::Embeddings => {
            #[cfg(not(feature = "embeddings"))]
            return Err(XbergError::validation(format!(
                "{source}=embeddings requires a build with the 'embeddings' feature"
            )));
            #[cfg(feature = "embeddings")]
            {
                let Some(embedding) = config.chunking.as_ref().and_then(|c| c.embedding.as_ref()) else {
                    return Err(XbergError::validation(format!(
                        "{source}=embeddings requires chunking.embedding in the extraction config"
                    )));
                };
                crate::embeddings::warmable_backend(embedding)
                    .map_err(|e| XbergError::validation(format!("{source}=embeddings: {e}")))?;
                Ok(())
            }
        }
    }
}

/// The layout config extraction builds its engine with: global acceleration folded in, defaults when
/// `layout` is absent. `LayoutEngine::matches_config` compares the whole config, so warming any other
/// shape leaves the first request to build a second session.
#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
fn layout_warm_config(config: &ExtractionConfig) -> crate::core::config::layout::LayoutDetectionConfig {
    config
        .resolved_layout_config()
        .map(std::borrow::Cow::into_owned)
        .unwrap_or_default()
}

/// Thread budgets a request's layout engine can be built with: the full budget (single document or
/// an all-layout batch) and the per-worker share of a mixed batch. Without the shared ONNX Runtime
/// pool `LayoutEngine::matches_config` compares the budget, so each variant needs its own warmed
/// session; with it the first one serves all.
#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
fn layout_warm_thread_budgets(config: &ExtractionConfig) -> Vec<usize> {
    use crate::core::config::concurrency::{LayoutBatchWorkload, resolve_batch_execution_plan};
    let mut budgets = vec![config.thread_budget()];
    let mixed = resolve_batch_execution_plan(
        config.thread_budget(),
        LayoutBatchWorkload::Mixed,
        usize::MAX,
        config.max_concurrent_extractions,
    );
    if !budgets.contains(&mixed.thread_budget) {
        budgets.push(mixed.thread_budget);
    }
    budgets
}

/// Thread budgets the layout warm-up builds. Under the shared ONNX Runtime pool one session
/// serves every budget, so only the first is built.
#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
fn layout_warm_budgets_to_build(config: &ExtractionConfig) -> Vec<usize> {
    let mut budgets = layout_warm_thread_budgets(config);
    if budgets
        .first()
        .is_some_and(|budget| crate::inference::discovery::session_threads_key(*budget) == 0)
    {
        budgets.truncate(1);
    }
    budgets
}

/// A model that could not be fetched is a missing dependency; anything else has no class.
#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
fn layout_warm_error(error: crate::layout::LayoutError) -> XbergError {
    let message = format!("layout warm-up failed: {error}");
    match error {
        crate::layout::LayoutError::ModelDownload(_) => XbergError::MissingDependency(message),
        _ => XbergError::Other(message),
    }
}

/// Build the session for one family; the result stays in the process-wide cache that
/// extraction requests draw from.
pub(crate) fn warm_family(family: WarmFamily, config: &ExtractionConfig) -> Result<()> {
    let _ = config;
    match family {
        WarmFamily::Layout => {
            #[cfg(all(
                feature = "layout-detection",
                any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
            ))]
            {
                // The layout sessions report an unloadable runtime as a plain inference error, so
                // load it here, where the cause still has a type. ~keep
                #[cfg(ort_dynamic_discovery)]
                {
                    crate::inference::discovery::ensure_ort_available();
                    crate::inference::discovery::preload_ort_runtime()
                        .map_err(|e| XbergError::MissingDependency(format!("ONNX Runtime - {e}")))?;
                }
                let layout_config = layout_warm_config(config);
                for thread_budget in layout_warm_budgets_to_build(config) {
                    let engine = crate::layout::take_or_create_engine(&layout_config, thread_budget)
                        .map_err(layout_warm_error)?;
                    crate::layout::return_engine(engine);
                }
            }
        }
        WarmFamily::Embeddings =>
        {
            #[cfg(feature = "embeddings")]
            if let Some(embedding) = config.chunking.as_ref().and_then(|c| c.embedding.as_ref()) {
                crate::embeddings::warm_embedding_config(embedding)?;
            }
        }
    }
    Ok(())
}

/// Start of the message of the error [`spawn_warming`] resolves to.
const WARM_FAILED: &str = "startup warm-up failed";

/// Warm `families` with `warm` on the blocking pool, then open the gate.
///
/// The returned future resolves when the warm-up ends. A family that fails or panics leaves the
/// gate closed and makes it resolve to an [`XbergError::AsyncRuntime`] that carries the cause.
pub(crate) fn spawn_warming(
    families: Vec<WarmFamily>,
    config: Arc<ExtractionConfig>,
    readiness: Readiness,
    warm: impl Fn(WarmFamily, &ExtractionConfig) -> Result<()> + Send + 'static,
) -> impl Future<Output = Result<()>> + Send {
    let task = tokio::task::spawn_blocking(move || {
        let started = web_time::Instant::now();
        for family in &families {
            if let Err(error) = warm(*family, &config) {
                return Err(XbergError::AsyncRuntime {
                    message: format!("{WARM_FAILED} for {family:?}: {error}"),
                    source: Some(Box::new(error)),
                });
            }
            tracing::info!(family = ?family, elapsed_ms = started.elapsed().as_millis() as u64, "model family warmed");
        }
        readiness.mark_ready();
        tracing::info!(
            elapsed_ms = started.elapsed().as_millis() as u64,
            "startup warm-up complete"
        );
        Ok(())
    });
    async move {
        task.await.unwrap_or_else(|error| {
            Err(XbergError::AsyncRuntime {
                message: format!("{WARM_FAILED}: {error}"),
                source: Some(Box::new(error)),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, body::Body, http::Request, routing::get};
    use tower::ServiceExt;

    async fn ready_status(readiness: &Readiness) -> StatusCode {
        let router = Router::new()
            .route("/ready", get(ready_handler))
            .with_state(readiness.clone());
        router
            .oneshot(Request::builder().uri("/ready").body(Body::empty()).unwrap())
            .await
            .unwrap()
            .status()
    }

    #[tokio::test]
    async fn ready_is_503_until_warm_then_200() {
        let readiness = Readiness::warming();
        assert_eq!(ready_status(&readiness).await, StatusCode::SERVICE_UNAVAILABLE);
        readiness.mark_ready();
        assert_eq!(ready_status(&readiness).await, StatusCode::OK);
    }

    #[test]
    fn parse_families_accepts_known_names_and_dedupes() {
        assert_eq!(
            parse_families(" layout, Embeddings ,layout,").unwrap(),
            vec![WarmFamily::Layout, WarmFamily::Embeddings]
        );
        assert!(parse_families("").unwrap().is_empty());
    }

    #[cfg(all(
        feature = "layout-detection",
        any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
    ))]
    #[test]
    fn layout_warm_config_inherits_global_acceleration() {
        use crate::core::config::acceleration::{AccelerationConfig, ExecutionProviderType};
        let config = ExtractionConfig {
            layout: Some(Default::default()),
            acceleration: Some(AccelerationConfig {
                provider: ExecutionProviderType::Cpu,
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            layout_warm_config(&config).acceleration.map(|a| a.provider),
            Some(ExecutionProviderType::Cpu)
        );
        assert!(layout_warm_config(&ExtractionConfig::default()).acceleration.is_none());
    }

    #[cfg(all(
        feature = "layout-detection",
        any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
    ))]
    #[test]
    fn layout_warm_covers_the_mixed_batch_thread_budget() {
        let with_threads = |n: usize| ExtractionConfig {
            runtime: crate::core::config::ExtractionRuntime {
                max_threads: Some(n),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(layout_warm_thread_budgets(&with_threads(8)), vec![8, 4]);
        assert_eq!(layout_warm_thread_budgets(&with_threads(1)), vec![1]);
    }

    #[cfg(all(
        feature = "layout-detection",
        any(feature = "pdf", feature = "ocr", feature = "ocr-wasm"),
        any(feature = "onnx-runtime", all(inference_ort, model_download, unix))
    ))]
    #[test]
    fn layout_warm_builds_one_budget_under_the_shared_pool() {
        let name = "layout_warm_builds_one_budget_under_the_shared_pool";
        if crate::inference::discovery::test_ort_environment(name).is_none() {
            return;
        }
        let config = ExtractionConfig {
            runtime: crate::core::config::ExtractionRuntime {
                max_threads: Some(8),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(layout_warm_thread_budgets(&config), vec![8, 4]);
        // `sceptre-ocr-ort` supplies the environment, which has no shared pool. ~keep
        let expected = if cfg!(feature = "sceptre-ocr-ort") {
            vec![8, 4]
        } else {
            vec![8]
        };
        assert_eq!(
            layout_warm_budgets_to_build(&config),
            expected,
            "one shared-pool session serves every thread budget"
        );
    }

    #[cfg(all(
        feature = "layout-detection",
        any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
    ))]
    #[test]
    fn should_report_a_layout_model_that_cannot_be_fetched_as_a_missing_dependency() {
        use crate::layout::LayoutError;

        let missing = layout_warm_error(LayoutError::ModelDownload("no network".to_string()));
        let broken = layout_warm_error(LayoutError::InvalidOutput("bad shape".to_string()));

        assert!(matches!(missing, XbergError::MissingDependency(_)), "{missing:?}");
        assert_eq!(
            missing.to_string(),
            "Missing dependency: layout warm-up failed: Model download failed: no network"
        );
        assert!(matches!(broken, XbergError::Other(_)), "{broken:?}");
    }

    #[cfg(all(
        feature = "layout-detection",
        any(feature = "pdf", feature = "ocr", feature = "ocr-wasm"),
        ort_dynamic_discovery,
        any(target_os = "linux", target_os = "macos")
    ))]
    #[test]
    fn should_report_an_unloadable_runtime_as_a_missing_dependency() {
        let directory = tempfile::tempdir().expect("tempdir");
        let missing = directory.path().join("libonnxruntime-missing");
        let module = module_path!().strip_prefix("xberg::").expect("crate module prefix");
        let test = format!("{module}::unloadable_runtime_child");
        crate::utils::test_support::run_child_test(&test, RUNTIME_CHILD_CASE, "runtime", |command| {
            command.env("ORT_DYLIB_PATH", &missing).env("HF_HUB_OFFLINE", "1");
        });
    }

    #[cfg(all(
        feature = "layout-detection",
        any(feature = "pdf", feature = "ocr", feature = "ocr-wasm"),
        ort_dynamic_discovery,
        any(target_os = "linux", target_os = "macos")
    ))]
    const RUNTIME_CHILD_CASE: &str = "XBERG_WARM_RUNTIME_CHILD_CASE";

    #[cfg(all(
        feature = "layout-detection",
        any(feature = "pdf", feature = "ocr", feature = "ocr-wasm"),
        ort_dynamic_discovery,
        any(target_os = "linux", target_os = "macos")
    ))]
    #[test]
    #[ignore = "run in an isolated subprocess"]
    fn unloadable_runtime_child() {
        if crate::utils::test_support::child_test_root(RUNTIME_CHILD_CASE).is_none() {
            return;
        }

        let error = warm_family(WarmFamily::Layout, &ExtractionConfig::default()).expect_err("nothing loadable");

        assert!(matches!(error, XbergError::MissingDependency(_)), "{error:?}");
        assert!(
            error.to_string().starts_with("Missing dependency: ONNX Runtime - "),
            "{error}"
        );
    }

    #[test]
    fn parse_families_rejects_unknown_names() {
        let err = parse_families("layout,ocr").unwrap_err().to_string();
        assert!(err.contains("unknown model family 'ocr'"), "{err}");
    }

    #[test]
    fn should_validate_the_configured_warm_selection() {
        let config = ExtractionConfig::default();
        assert_eq!(
            families_from_selection(&["ocr".to_string()], &config)
                .unwrap_err()
                .to_string(),
            "Validation error: server.warm (XBERG_WARM): unknown model family 'ocr'. Supported: layout, embeddings"
        );
        assert!(families_from_selection(&[String::new()], &config).unwrap().is_empty());
        assert!(families_from_selection(&[], &config).unwrap().is_empty());
    }
}

//! Readiness gate and opt-in startup model warming.
//!
//! `XBERG_WARM` (or `serve --warm`) names model families (`layout`, `embeddings`) whose
//! sessions are built before the server reports ready. `GET /ready` answers 503 until the
//! warm-up finishes and 200 afterwards; `GET /health` stays a cheap liveness probe. Without a
//! selection the gate starts open.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use axum::{Json, extract::State, http::StatusCode};
use serde::{Deserialize, Serialize};

use crate::{ExtractionConfig, Result, error::XbergError};

/// Environment variable listing the model families to warm at startup.
pub(crate) const WARM_ENV: &str = "XBERG_WARM";
/// Label used for the `serve --warm` flag in validation messages.
const WARM_FLAG: &str = "--warm";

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

/// Read and validate the startup warm selection against what this build and config can warm.
///
/// `cli_warm` is the explicit `serve --warm` value; `env_warm` is `XBERG_WARM`. The CLI value
/// wins outright when present (including an empty string, which disables warming), matching
/// the host/port CLI-over-env precedence.
pub(crate) fn families_from_selection(
    cli_warm: Option<&str>,
    env_warm: Option<&str>,
    config: &ExtractionConfig,
) -> Result<Vec<WarmFamily>> {
    let (raw, source) = match cli_warm {
        Some(value) => (Some(value), WARM_FLAG),
        None => (env_warm, WARM_ENV),
    };
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    let families = parse_families_from(raw, source)?;
    for family in &families {
        check_available(*family, source, config)?;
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
    use crate::core::config::concurrency::{LayoutBatchWorkload, resolve_batch_execution_plan, resolve_thread_budget};
    let mut budgets = vec![resolve_thread_budget(config.concurrency.as_ref())];
    let mixed = resolve_batch_execution_plan(
        config.concurrency.as_ref(),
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
        .is_some_and(|budget| crate::ort_discovery::session_threads_key(*budget) == 0)
    {
        budgets.truncate(1);
    }
    budgets
}

/// Build the session for one family; the result stays in the process-wide cache that
/// extraction requests draw from.
fn warm_family(family: WarmFamily, config: &ExtractionConfig) -> Result<()> {
    let _ = config;
    match family {
        WarmFamily::Layout => {
            #[cfg(all(
                feature = "layout-detection",
                any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
            ))]
            {
                let layout_config = layout_warm_config(config);
                for thread_budget in layout_warm_budgets_to_build(config) {
                    let engine = crate::layout::take_or_create_engine(&layout_config, thread_budget)
                        .map_err(|e| XbergError::Other(format!("layout warm-up failed: {e}")))?;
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

/// Warm `families` on the blocking pool, then open the gate. A failure is logged and leaves the
/// gate closed, so the orchestrator keeps the pod out of rotation instead of serving cold.
pub(crate) fn spawn_warming(families: Vec<WarmFamily>, config: Arc<ExtractionConfig>, readiness: Readiness) {
    tokio::task::spawn_blocking(move || {
        let started = web_time::Instant::now();
        for family in &families {
            if let Err(e) = warm_family(*family, &config) {
                tracing::error!(family = ?family, error = %e, "startup warm-up failed; /ready stays 503");
                return;
            }
            tracing::info!(family = ?family, elapsed_ms = started.elapsed().as_millis() as u64, "model family warmed");
        }
        readiness.mark_ready();
        tracing::info!(
            elapsed_ms = started.elapsed().as_millis() as u64,
            "startup warm-up complete"
        );
    });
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
        use crate::core::config::concurrency::ConcurrencyConfig;
        let with_threads = |n: usize| ExtractionConfig {
            concurrency: Some(ConcurrencyConfig {
                max_threads: Some(n),
                ..Default::default()
            }),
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
        if crate::ort_discovery::test_ort_environment(name).is_none() {
            return;
        }
        use crate::core::config::concurrency::ConcurrencyConfig;
        let config = ExtractionConfig {
            concurrency: Some(ConcurrencyConfig {
                max_threads: Some(8),
                ..Default::default()
            }),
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

    #[test]
    fn parse_families_rejects_unknown_names() {
        let err = parse_families("layout,ocr").unwrap_err().to_string();
        assert!(err.contains("unknown model family 'ocr'"), "{err}");
    }

    #[test]
    fn cli_warm_overrides_env_and_an_empty_cli_value_disables_warming() {
        let config = ExtractionConfig::default();
        let err = families_from_selection(Some("ocr"), Some("layout"), &config)
            .unwrap_err()
            .to_string();
        assert!(err.contains("--warm: unknown model family 'ocr'"), "{err}");
        assert!(
            families_from_selection(None, Some("ocr"), &config)
                .unwrap_err()
                .to_string()
                .contains("XBERG_WARM: unknown model family 'ocr'")
        );
        assert!(
            families_from_selection(Some(""), Some("layout"), &config)
                .unwrap()
                .is_empty()
        );
        assert!(families_from_selection(None, None, &config).unwrap().is_empty());
    }
}

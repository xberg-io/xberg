//! API router setup and configuration.

use std::sync::Arc;

use axum::{
    Router,
    extract::DefaultBodyLimit,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use tower_http::{
    catch_panic::CatchPanicLayer,
    compression::CompressionLayer,
    cors::{AllowOrigin, Any, CorsLayer},
    limit::RequestBodyLimitLayer,
    request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer},
    sensitive_headers::SetSensitiveHeadersLayer,
    trace::{DefaultMakeSpan, DefaultOnFailure, DefaultOnRequest, DefaultOnResponse, TraceLayer},
};

use crate::{
    ExtractionConfig, Result,
    core::{ServerConfig, server_config::env},
};

#[cfg(feature = "prometheus")]
use super::handlers::metrics_handler;
#[cfg(feature = "api-compat")]
use super::openweb::{
    openweb_docling_async_handler, openweb_docling_handler, openweb_docling_result_handler,
    openweb_docling_status_handler, openweb_external_handler,
};
use super::{
    admission::{Admission, RequestBounds},
    auth::ApiAuth,
    envelope::error_envelope,
    error::ApiError,
    handlers::{
        cache_clear_handler, cache_manifest_handler, cache_stats_handler, cache_warm_handler, cancel_job_handler,
        detect_handler, extract_async_handler, extract_handler, formats_handler, health_handler, job_status_handler,
        not_found_handler, version_handler,
    },
    multipart::MaxFieldBytes,
    readiness::{Readiness, ready_handler},
    types::{ApiSizeLimits, ApiState, ErrorCode},
};

/// Environment variable controlling the server's global concurrency limit, named in the logs.
const MAX_CONCURRENT_REQUESTS_ENV: &str = crate::core::server_config::env::MAX_CONCURRENT_REQUESTS;

/// Resolve the maximum number of requests processed concurrently by the server.
///
/// Without a bound, every in-flight request buffers its body and extraction
/// working set in memory, so a burst of large requests can exhaust RAM and OOM
/// the process — especially in memory-limited containers. The default caps
/// concurrency at twice the CPU count (clamped to `[4, 32]`), applying
/// backpressure instead of unbounded growth. `max_concurrent_requests`
/// overrides it; `0` disables the limit for deployments that bound concurrency
/// upstream (e.g. a reverse proxy or queue).
pub(crate) fn resolve_max_concurrent_requests(server_config: &ServerConfig) -> usize {
    const MIN_DEFAULT: usize = 4;
    const MAX_DEFAULT: usize = 32;

    server_config
        .max_concurrent_requests
        .unwrap_or_else(|| (num_cpus::get() * 2).clamp(MIN_DEFAULT, MAX_DEFAULT))
}

/// Build the [`ApiState`] shared by every route, including (behind `feature = "api"`) a fresh
/// job store.
///
/// Extracted from [`router_with_readiness`] so the wiring from
/// `server_config` into `ApiState` — in particular `job_timeout_secs` — is unit-testable
/// without building a full router.
///
/// Async jobs extract under their own limit of `max_concurrent_requests` slots (`0` leaves it
/// unbounded, like the request limit). It is separate from the request limiter so a queued job
/// never blocks a submission or a synchronous request.
fn build_api_state(
    config: ExtractionConfig,
    server_config: &ServerConfig,
    max_concurrent_requests: usize,
    max_queued_job_bytes: Option<usize>,
) -> ApiState {
    // Fallback for embedders that only ever use this built-in router: install the
    // Prometheus-backed meter provider before the first extraction initialises the
    // `telemetry::metrics::get_metrics()` `OnceLock`. Callers who construct
    // their own extraction pipeline outside this router must call
    // `xberg::telemetry::init_prometheus()` themselves, before their first extraction —
    // see that function's doc comment. This call is idempotent, so calling it again here
    // after an embedder's own explicit call is harmless. ~keep
    #[cfg(feature = "prometheus")]
    let prometheus_registry = crate::telemetry::init_prometheus();

    ApiState {
        default_config: Arc::new(config),
        #[cfg(feature = "api")]
        job_store: Arc::new(
            super::jobs::JobStore::with_execution_slots(
                (max_concurrent_requests > 0).then(|| Arc::new(tokio::sync::Semaphore::new(max_concurrent_requests))),
            )
            .with_max_queued_bytes(max_queued_job_bytes),
        ),
        #[cfg(feature = "api")]
        job_timeout_secs: server_config.job_timeout_secs,
        allow_local_uri_inputs: server_config.allow_local_uri_inputs,
        allow_caller_llm_env_credentials: server_config.allow_caller_llm_env_credentials,
        #[cfg(feature = "prometheus")]
        prometheus_registry,
    }
}

/// Request and response headers that carry API credentials and must be marked sensitive
/// so logging middleware never prints their values.
fn sensitive_credential_headers() -> [axum::http::HeaderName; 2] {
    [
        axum::http::header::AUTHORIZATION,
        axum::http::HeaderName::from_static("x-api-key"),
    ]
}

/// Build the CORS layer for `server_config`. Cross-origin access is denied unless
/// `cors_origins` lists origins explicitly; the entry `*` opts in to every origin. ~keep
fn build_cors_layer(server_config: &ServerConfig) -> CorsLayer {
    if server_config.cors_allows_all() {
        tracing::warn!(
            "CORS configured to allow all origins ('*'). Any website can call this API from a \
             browser; without XBERG_API_TOKEN that is a CSRF risk. Prefer listing origins in \
             XBERG_CORS_ORIGINS (e.g., 'https://app.example.com,https://api.example.com')"
        );
        return CorsLayer::new().allow_origin(Any).allow_methods(Any).allow_headers(Any);
    }

    let origins: Vec<_> = server_config
        .cors_origins
        .iter()
        .filter_map(|s| s.trim().parse::<axum::http::HeaderValue>().ok())
        .collect();

    if origins.is_empty() {
        tracing::info!("CORS denied for all cross-origin requests (set XBERG_CORS_ORIGINS to allow origins)");
        return CorsLayer::new();
    }

    tracing::info!("CORS configured with {} explicit allowed origin(s)", origins.len());
    CorsLayer::new()
        .allow_origin(AllowOrigin::list(origins))
        .allow_methods(Any)
        .allow_headers(Any)
}

/// Cap how many extraction requests process concurrently so a burst of large
/// uploads applies backpressure instead of exhausting memory (#1368), and hold the
/// extraction routes to the operator's deadline and input limit. Applied to the
/// extraction and cache-mutating routes only: `/health`, `/ready` and `/v2/version` must keep
/// answering while every slot is busy, or orchestrator probes fail on a saturated but healthy pod.
/// `/v2/detect` (a MIME sniff, not an extraction) reads a body, so it takes the deadline and a slot of
/// a second pool of the same size: it answers while every extraction slot is busy. The cache routes
/// share the extraction slots but take no deadline, since a model download legitimately runs for
/// minutes; `/admin/cache/warm` bounds only the read of its body. The two routers are returned apart, since
/// they take different tokens. ~keep
fn apply_admission(
    extraction: Router<ApiState>,
    detect: Router<ApiState>,
    cache: Router<ApiState>,
    max_concurrent_requests: usize,
    bounds: RequestBounds,
) -> (Router<ApiState>, Router<ApiState>) {
    let new_slots =
        || (max_concurrent_requests > 0).then(|| Arc::new(tokio::sync::Semaphore::new(max_concurrent_requests)));
    if max_concurrent_requests > 0 {
        tracing::info!(
            max_concurrent_requests,
            "API global concurrency limit active (set {MAX_CONCURRENT_REQUESTS_ENV}=0 to disable)"
        );
    } else {
        tracing::warn!(
            "API global concurrency limit DISABLED ({MAX_CONCURRENT_REQUESTS_ENV}=0); \
             concurrent requests are unbounded and may exhaust memory under load"
        );
    }
    let slots = new_slots();
    let layer = |router: Router<ApiState>, slots, timeout, max_inputs| {
        router.layer(axum::middleware::from_fn_with_state(
            Admission {
                slots,
                timeout,
                max_inputs,
            },
            super::admission::admit,
        ))
    };
    let limited = layer(extraction, slots.clone(), bounds.request_timeout, bounds.max_inputs).merge(layer(
        detect,
        new_slots(),
        bounds.request_timeout,
        None,
    ));
    (limited, layer(cache, slots, None, None))
}

/// The routes of the REST API with their authentication, limits and CORS policy, for embedding in
/// another application.
///
/// The native routes are under `/v2` and the cache and metrics routes under `/admin`; `/health`, `/ready` and the OpenWebUI and Docling routes are
/// at the root. The OpenWebUI and Docling routes need the `api-compat` feature.
///
/// Every setting comes from `server`: the upload limits, request and concurrency limits, job time
/// limit, CORS origins, API token and admin token. The `/admin` routes answer `403` without an
/// admin token. No config file is read and no setting is taken from the environment, so call
/// [`ServerConfig::apply_env_overrides`] first for the `XBERG_*` settings. The router reports
/// ready at once and ignores [`ServerConfig::warm`]; [`serve`](super::serve) warms models.
///
/// # Arguments
///
/// * `extraction` - Default extraction configuration. Per-request configs override these defaults.
/// * `server` - Server configuration. `host` and `port` are unused.
///
/// # Errors
///
/// Fails when `XBERG_API_TOKEN` is set and `server` holds neither an API token nor
/// `allow_unauthenticated`.
///
/// # Examples
///
/// ```no_run
/// use xberg::{ExtractionConfig, ServerConfig, api::router};
///
/// let mut server = ServerConfig::default();
/// server.max_request_body_bytes = 50 * 1024 * 1024;
/// server.apply_env_overrides()?;
/// let app = router(ExtractionConfig::default(), server)?;
/// # Ok::<(), xberg::XbergError>(())
/// ```
#[cfg_attr(alef, alef(skip))]
pub fn router(extraction: ExtractionConfig, server: ServerConfig) -> Result<Router> {
    env::check_unapplied_tokens(&server, &env::process_env)?;
    Ok(router_with_readiness(extraction, server, Readiness::ready()))
}

/// [`router`] with the gate that drives `GET /ready`.
pub(crate) fn router_with_readiness(
    extraction: ExtractionConfig,
    server: ServerConfig,
    readiness: Readiness,
) -> Router {
    let limits = ApiSizeLimits::new(server.max_request_body_bytes, server.max_multipart_field_bytes);
    let max_concurrent_requests = resolve_max_concurrent_requests(&server);
    let auth = ApiAuth::from_server(&server);
    build_router_with_readiness(extraction, limits, server, max_concurrent_requests, auth, readiness)
}

#[cfg(test)]
fn build_router(
    config: ExtractionConfig,
    limits: ApiSizeLimits,
    server_config: ServerConfig,
    max_concurrent_requests: usize,
    auth: ApiAuth,
) -> Router {
    build_router_with_readiness(
        config,
        limits,
        server_config,
        max_concurrent_requests,
        auth,
        Readiness::ready(),
    )
}

fn build_router_with_readiness(
    config: ExtractionConfig,
    limits: ApiSizeLimits,
    server_config: ServerConfig,
    max_concurrent_requests: usize,
    auth: ApiAuth,
    readiness: Readiness,
) -> Router {
    let bounds = RequestBounds::from_server(&server_config);
    build_router_with_bounds(
        config,
        limits,
        server_config,
        max_concurrent_requests,
        auth,
        readiness,
        bounds,
    )
}

fn build_router_with_bounds(
    config: ExtractionConfig,
    limits: ApiSizeLimits,
    server_config: ServerConfig,
    max_concurrent_requests: usize,
    auth: ApiAuth,
    readiness: Readiness,
    bounds: RequestBounds,
) -> Router {
    let state = build_api_state(
        config,
        &server_config,
        max_concurrent_requests,
        bounds.max_queued_job_bytes,
    );

    let cors_layer = build_cors_layer(&server_config);

    let extraction_routes = Router::new()
        .route("/v2/extract", post(extract_handler))
        .route("/v2/extract-async", post(extract_async_handler));
    #[cfg(feature = "api-compat")]
    let extraction_routes = extraction_routes
        .route("/process", axum::routing::put(openweb_external_handler))
        .route("/v1/convert/file", post(openweb_docling_handler))
        .route("/v1/convert/file/async", post(openweb_docling_async_handler));

    let (limited_routes, cache_mutations) = apply_admission(
        extraction_routes,
        Router::new().route("/v2/detect", post(detect_handler)),
        Router::new()
            .route("/admin/cache/clear", delete(cache_clear_handler))
            .route(
                "/admin/cache/warm",
                post(cache_warm_handler).layer(axum::middleware::from_fn(super::admission::read_body_in_time)),
            ),
        max_concurrent_requests,
        bounds,
    );

    let mut protected = Router::new()
        .merge(limited_routes)
        .route("/v2/jobs/{job_id}", get(job_status_handler).delete(cancel_job_handler))
        .route("/v2/formats", get(formats_handler))
        .route("/v2/version", get(version_handler));

    #[allow(unused_mut)]
    let mut admin = cache_mutations
        .route("/admin/cache/stats", get(cache_stats_handler))
        .route("/admin/cache/manifest", get(cache_manifest_handler));

    #[cfg(feature = "api")]
    {
        protected = protected.route("/v2/openapi.json", get(openapi_schema_handler));
    }

    #[cfg(feature = "api-compat")]
    {
        protected = protected
            .route("/v1/status/poll/{task_id}", get(openweb_docling_status_handler))
            .route("/v1/result/{task_id}", get(openweb_docling_result_handler));
    }

    #[cfg(feature = "prometheus")]
    {
        admin = admin.route("/admin/metrics", get(metrics_handler));
    }

    protected = protected.layer(axum::Extension(MaxFieldBytes(limits.max_multipart_field_bytes)));

    // The auth layer is added after the concurrency limit so it runs first: a rejected
    // request never occupies an extraction slot. `/health` and `/ready` stay outside it for probes.
    protected = auth.protect(protected);

    let router = Router::new()
        .route("/health", get(health_handler))
        .route("/ready", get(ready_handler).with_state(readiness))
        .merge(protected)
        .merge(auth.protect_admin(admin))
        .fallback(not_found_handler);

    apply_outer_layers(router, limits, cors_layer).with_state(state)
}

/// Put the routes of the MCP HTTP transport behind the layers of the REST server: the outer
/// limits, then `auth`, then request admission. No cross-origin request is allowed.
///
/// The slot and deadline of admission cover a request until its response starts. A call of one of
/// `self_bounded_tools` leaves them once its body is read, and the MCP server holds it to its own
/// bounds; see [`super::admission::admit_mcp`].
#[cfg(feature = "mcp-http")]
pub(crate) fn harden_mcp_routes(
    routes: Router,
    auth: &ApiAuth,
    limits: ApiSizeLimits,
    bounds: RequestBounds,
    max_concurrent_requests: usize,
    self_bounded_tools: &'static [&'static str],
) -> Router {
    let admission = Admission {
        slots: (max_concurrent_requests > 0).then(|| Arc::new(tokio::sync::Semaphore::new(max_concurrent_requests))),
        timeout: bounds.request_timeout,
        max_inputs: None,
    };
    let admitted = routes.layer(axum::middleware::from_fn_with_state(
        (admission, self_bounded_tools),
        super::admission::admit_mcp,
    ));
    apply_outer_layers(auth.protect_mcp(admitted), limits, CorsLayer::new())
}

/// Wrap every route in the limits, headers and logging of the server.
///
/// Each `layer` call wraps the ones above it, so the request id is set before it is propagated
/// or read by [`error_envelope`], and a panic is answered inside the envelope.
fn apply_outer_layers<S>(router: Router<S>, limits: ApiSizeLimits, cors: CorsLayer) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    router
        .layer(DefaultBodyLimit::max(limits.max_request_body_bytes))
        .layer(RequestBodyLimitLayer::new(limits.max_request_body_bytes))
        .layer(cors)
        .layer(CatchPanicLayer::custom(panic_response))
        .layer(axum::middleware::from_fn(error_envelope))
        .layer(PropagateRequestIdLayer::x_request_id())
        .layer(SetRequestIdLayer::x_request_id(MakeRequestUuid))
        .layer(CompressionLayer::new())
        .layer(SetSensitiveHeadersLayer::new(sensitive_credential_headers()))
        // Per-request and per-response events are demoted to DEBUG so the default
        .layer(
            TraceLayer::new_for_http()
                .make_span_with(DefaultMakeSpan::new().level(tracing::Level::DEBUG))
                .on_request(DefaultOnRequest::new().level(tracing::Level::DEBUG))
                .on_response(DefaultOnResponse::new().level(tracing::Level::DEBUG))
                .on_failure(DefaultOnFailure::new().level(tracing::Level::WARN)),
        )
}

/// The response for a request whose handler panicked. The panic payload is never read: it can
/// hold document content.
fn panic_response(_payload: Box<dyn std::any::Any + Send + 'static>) -> Response {
    tracing::error!("API request handler panicked");
    ApiError::with_message(
        StatusCode::INTERNAL_SERVER_ERROR,
        ErrorCode::InternalPanic,
        super::error::INTERNAL_PANIC_MESSAGE,
    )
    .into_response()
}

/// OpenAPI schema handler.
///
/// Returns the OpenAPI 3.1 JSON schema for all documented endpoints.
#[cfg(feature = "api")]
async fn openapi_schema_handler() -> axum::Json<serde_json::Value> {
    use crate::api::openapi::openapi_json;

    let schema_str = openapi_json();
    let schema: serde_json::Value = serde_json::from_str(&schema_str)
        .unwrap_or_else(|_| serde_json::json!({"error": "Failed to generate OpenAPI schema"}));

    axum::Json(schema)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn ready_follows_the_readiness_gate_while_health_stays_open() {
        use axum::{
            body::Body,
            http::{Request, StatusCode},
        };
        use tower::ServiceExt;

        let readiness = Readiness::warming();
        let router = build_router_with_readiness(
            ExtractionConfig::default(),
            ApiSizeLimits::default(),
            ServerConfig::default(),
            1,
            ApiAuth::new(Some("s3cret-token"), false),
            readiness.clone(),
        );
        let get = |uri: &'static str| {
            let router = router.clone();
            async move {
                router
                    .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
                    .await
                    .unwrap()
                    .status()
            }
        };

        assert_eq!(get("/ready").await, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(get("/health").await, StatusCode::OK);
        readiness.mark_ready();
        assert_eq!(get("/ready").await, StatusCode::OK);
        assert_eq!(
            get("/v2/version").await,
            StatusCode::UNAUTHORIZED,
            "/ready must not open other routes"
        );
    }

    #[tokio::test]
    async fn probes_answer_while_every_extraction_slot_is_busy() {
        use axum::{body::Body, http::Request};
        use std::{convert::Infallible, time::Duration};
        use tower::ServiceExt;

        let router = build_router(
            ExtractionConfig::default(),
            ApiSizeLimits::default(),
            ServerConfig::default(),
            1,
            ApiAuth::default(),
        );

        let stalled_body = Body::from_stream(futures::stream::pending::<std::result::Result<Vec<u8>, Infallible>>());
        let holder = router.clone().oneshot(
            Request::builder()
                .method("POST")
                .uri("/v2/extract")
                .header("content-type", "multipart/form-data; boundary=x")
                .body(stalled_body)
                .unwrap(),
        );
        let holder = tokio::spawn(holder);
        tokio::time::sleep(Duration::from_millis(100)).await;

        for uri in ["/health", "/ready", "/v2/formats", "/v2/version"] {
            let response = tokio::time::timeout(
                Duration::from_secs(2),
                router
                    .clone()
                    .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap()),
            )
            .await
            .unwrap_or_else(|_| panic!("{uri} queued behind the concurrency limit"))
            .unwrap();
            assert!(response.status().is_success(), "{uri}: {}", response.status());
        }

        let queued = tokio::time::timeout(
            Duration::from_millis(300),
            router.clone().oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v2/extract")
                    .header("content-type", "multipart/form-data; boundary=x")
                    .body(Body::empty())
                    .unwrap(),
            ),
        )
        .await;
        assert!(queued.is_err(), "extraction routes must still queue behind the limit");

        let detect = tokio::time::timeout(
            Duration::from_secs(2),
            router.clone().oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v2/detect")
                    .body(Body::empty())
                    .unwrap(),
            ),
        )
        .await
        .expect("/v2/detect must not queue behind the extraction limit")
        .unwrap();
        assert_ne!(detect.status(), axum::http::StatusCode::OK);
        holder.abort();
    }

    #[tokio::test]
    async fn marks_authorization_and_x_api_key_headers_sensitive() {
        use axum::{
            body::Body,
            http::{HeaderMap, HeaderValue, Request, StatusCode},
            response::Response,
        };
        use tower::ServiceExt;

        async fn probe(headers: HeaderMap) -> Response {
            let mut response = Response::new(Body::empty());
            *response.status_mut() = StatusCode::OK;
            for name in sensitive_credential_headers() {
                let state = if headers.get(&name).is_some_and(|value| value.is_sensitive()) {
                    "sensitive"
                } else {
                    "plain"
                };
                response.headers_mut().insert(name, HeaderValue::from_static(state));
            }
            response
        }

        let router = Router::new()
            .route("/probe", get(probe))
            .layer(SetSensitiveHeadersLayer::new(sensitive_credential_headers()));
        let response = router
            .oneshot(
                Request::builder()
                    .uri("/probe")
                    .header("Authorization", "Bearer secret")
                    .header("X-Api-Key", "secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        for name in sensitive_credential_headers() {
            let value = response
                .headers()
                .get(&name)
                .unwrap_or_else(|| panic!("{name} response probe missing"));
            assert_eq!(
                value.to_str().unwrap(),
                "sensitive",
                "{name} request header must be marked sensitive"
            );
            assert!(value.is_sensitive(), "{name} response header must be marked sensitive");
        }
    }

    #[cfg(feature = "mcp-http")]
    #[tokio::test]
    async fn should_keep_the_admission_slot_out_of_the_mcp_request_context() {
        use super::super::admission::AdmissionPermit;
        use axum::{body::Body, http::Request};
        use tower::ServiceExt;

        async fn probe(permit: Option<axum::Extension<AdmissionPermit>>) -> &'static str {
            if permit.is_some() {
                "carried"
            } else {
                "held by the layer"
            }
        }
        let router = harden_mcp_routes(
            Router::new().route("/mcp", get(probe)),
            &ApiAuth::new(None, false),
            ApiSizeLimits::default(),
            RequestBounds::default(),
            1,
            &[],
        );

        let response = router
            .oneshot(Request::builder().uri("/mcp").body(Body::empty()).unwrap())
            .await
            .unwrap();
        let body = axum::body::to_bytes(response.into_body(), 64).await.unwrap();

        assert_eq!(&body[..], b"held by the layer");
    }

    mod access_control {
        use super::*;
        use axum::{
            body::Body,
            http::{Request, StatusCode, header},
        };
        use std::{convert::Infallible, time::Duration};
        use tower::ServiceExt;

        const TOKEN: &str = "s3cret-token";

        fn router(cors_origins: &[&str], token: Option<&str>) -> Router {
            build_router(
                ExtractionConfig::default(),
                ApiSizeLimits::default(),
                ServerConfig {
                    cors_origins: cors_origins.iter().map(ToString::to_string).collect(),
                    ..ServerConfig::default()
                },
                1,
                ApiAuth::new(token, false),
            )
        }

        async fn status(router: &Router, method: &str, uri: &str, authorization: Option<&str>) -> StatusCode {
            let mut request = Request::builder().method(method).uri(uri);
            if let Some(value) = authorization {
                request = request.header(header::AUTHORIZATION, value);
            }
            router
                .clone()
                .oneshot(request.body(Body::empty()).unwrap())
                .await
                .unwrap()
                .status()
        }

        #[tokio::test]
        async fn rejects_missing_and_wrong_tokens_with_a_challenge() {
            let router = router(&[], Some(TOKEN));
            for authorization in [
                None,
                Some("Bearer wrong"),
                Some("Bearer s3cret-toke"),
                Some("Bearer s3cret-token-extra"),
                Some("Basic s3cret-token"),
                Some(TOKEN),
            ] {
                assert_eq!(
                    status(&router, "GET", "/v2/version", authorization).await,
                    StatusCode::UNAUTHORIZED,
                    "{authorization:?}"
                );
            }

            let response = router
                .clone()
                .oneshot(Request::builder().uri("/v2/version").body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.headers()[header::WWW_AUTHENTICATE], "Bearer");
        }

        #[tokio::test]
        async fn accepts_the_right_token_case_insensitive_scheme() {
            let router = router(&[], Some(TOKEN));
            for authorization in ["Bearer s3cret-token", "bearer s3cret-token"] {
                assert_eq!(
                    status(&router, "GET", "/v2/version", Some(authorization)).await,
                    StatusCode::OK
                );
            }
        }

        #[tokio::test]
        async fn accepts_the_token_via_x_api_key_on_protected_routes() {
            let router = router(&[], Some(TOKEN));
            for uri in ["/v2/formats", "/v2/version"] {
                let response = router
                    .clone()
                    .oneshot(
                        Request::builder()
                            .uri(uri)
                            .header("X-Api-Key", TOKEN)
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::OK, "{uri}");
            }
        }

        #[tokio::test]
        async fn rejects_wrong_missing_or_ambiguous_x_api_key() {
            let router = router(&[], Some(TOKEN));
            for api_key in ["wrong", "", "s3cret-token-extra"] {
                let response = router
                    .clone()
                    .oneshot(
                        Request::builder()
                            .uri("/v2/version")
                            .header("X-Api-Key", api_key)
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{api_key:?}");
            }

            for headers in [
                [("X-Api-Key", TOKEN), ("X-Api-Key", "wrong")],
                [("X-Api-Key", "wrong"), ("X-Api-Key", TOKEN)],
                [("X-Api-Key", TOKEN), ("Authorization", "Bearer wrong")],
                [("X-Api-Key", "wrong"), ("Authorization", "Bearer s3cret-token")],
            ] {
                let mut request = Request::builder().uri("/v2/version");
                for (name, value) in headers {
                    request = request.header(name, value);
                }
                let response = router
                    .clone()
                    .oneshot(request.body(Body::empty()).unwrap())
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{headers:?}");
            }
        }

        #[tokio::test]
        async fn accepts_matching_bearer_and_x_api_key_together() {
            let router = router(&[], Some(TOKEN));
            let response = router
                .oneshot(
                    Request::builder()
                        .uri("/v2/version")
                        .header("X-Api-Key", TOKEN)
                        .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
        }

        #[tokio::test]
        async fn health_stays_open_when_a_token_is_set() {
            let router = router(&[], Some(TOKEN));
            assert_eq!(status(&router, "GET", "/health", None).await, StatusCode::OK);
        }

        #[tokio::test]
        async fn without_a_token_every_route_is_open() {
            let router = router(&[], None);
            assert_eq!(status(&router, "GET", "/v2/version", None).await, StatusCode::OK);
            assert_eq!(status(&router, "GET", "/health", None).await, StatusCode::OK);
        }

        const ADMIN: &str = "adm1n-token";
        const ADMIN_BEARER: &str = "Bearer adm1n-token";

        fn admin_router(admin: Option<&str>) -> Router {
            build_router(
                ExtractionConfig::default(),
                ApiSizeLimits::default(),
                ServerConfig::default(),
                1,
                ApiAuth::new(Some(TOKEN), false).with_admin_token(admin),
            )
        }

        fn cache_routes() -> [(&'static str, &'static str); 4] {
            [
                ("DELETE", "/admin/cache/clear"),
                ("POST", "/admin/cache/warm"),
                ("GET", "/admin/cache/stats"),
                ("GET", "/admin/cache/manifest"),
            ]
        }

        #[tokio::test]
        async fn admin_routes_take_the_admin_token_only() {
            let router = admin_router(Some(ADMIN));
            for (method, uri) in cache_routes() {
                assert_eq!(
                    status(&router, method, uri, None).await,
                    StatusCode::UNAUTHORIZED,
                    "{method} {uri}"
                );
                for credential in ["Bearer s3cret-token", "Bearer wrong"] {
                    assert_eq!(
                        status(&router, method, uri, Some(credential)).await,
                        StatusCode::FORBIDDEN,
                        "{method} {uri} {credential}"
                    );
                }
            }
            for uri in ["/admin/cache/stats", "/admin/cache/manifest"] {
                assert_eq!(
                    status(&router, "GET", uri, Some(ADMIN_BEARER)).await,
                    StatusCode::OK,
                    "{uri}"
                );
            }
            assert_eq!(
                status(&router, "GET", "/v2/version", Some(ADMIN_BEARER)).await,
                StatusCode::UNAUTHORIZED
            );
        }

        const CLEAR_CHILD_CASE: &str = "XBERG_ADMIN_CLEAR_CHILD_CASE";

        #[test]
        fn the_admin_token_clears_the_cache() {
            let cache = tempfile::tempdir().expect("cache directory");
            let module = module_path!().strip_prefix("xberg::").expect("crate module prefix");
            let test = format!("{module}::admin_clear_child");
            crate::utils::test_support::run_child_test(&test, CLEAR_CHILD_CASE, cache.path(), |command| {
                command.env("XBERG_CACHE_DIR", cache.path());
            });
        }

        #[tokio::test]
        #[ignore = "run in an isolated subprocess"]
        async fn admin_clear_child() {
            let Some(cache) = crate::utils::test_support::child_test_root(CLEAR_CHILD_CASE) else {
                return;
            };
            let entry = cache.join("extraction/entry.msgpack");
            std::fs::create_dir(cache.join("extraction")).unwrap();
            std::fs::write(&entry, b"cached").unwrap();

            let response = admin_router(Some(ADMIN))
                .oneshot(
                    Request::builder()
                        .method("DELETE")
                        .uri("/admin/cache/clear")
                        .header(header::AUTHORIZATION, ADMIN_BEARER)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();

            assert_eq!(response.status(), StatusCode::OK);
            let body = axum::body::to_bytes(response.into_body(), 4096).await.unwrap();
            let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(body["removed_files"], 1);
            assert!(!entry.exists());
        }

        #[tokio::test]
        async fn admin_routes_are_forbidden_without_an_admin_token() {
            let router = admin_router(None);
            for (method, uri) in cache_routes() {
                for credential in [None, Some("Bearer s3cret-token"), Some(ADMIN_BEARER)] {
                    assert_eq!(
                        status(&router, method, uri, credential).await,
                        StatusCode::FORBIDDEN,
                        "{method} {uri} {credential:?}"
                    );
                }
            }
        }

        #[cfg(feature = "prometheus")]
        #[tokio::test]
        async fn admin_metrics_takes_the_admin_token_only() {
            let router = admin_router(Some(ADMIN));
            for (credential, expected) in [
                (None, StatusCode::UNAUTHORIZED),
                (Some("Bearer s3cret-token"), StatusCode::FORBIDDEN),
                (Some(ADMIN_BEARER), StatusCode::OK),
            ] {
                assert_eq!(
                    status(&router, "GET", "/admin/metrics", credential).await,
                    expected,
                    "{credential:?}"
                );
            }

            let disabled = admin_router(None);
            for credential in [None, Some("Bearer s3cret-token"), Some(ADMIN_BEARER)] {
                assert_eq!(
                    status(&disabled, "GET", "/admin/metrics", credential).await,
                    StatusCode::FORBIDDEN,
                    "{credential:?}"
                );
            }
        }

        #[tokio::test]
        async fn the_old_cache_and_metrics_paths_are_gone() {
            let router = admin_router(Some(ADMIN));
            for (method, uri) in [
                ("DELETE", "/cache/clear"),
                ("DELETE", "/v2/cache/clear"),
                ("GET", "/v2/cache/stats"),
                ("GET", "/v2/metrics"),
            ] {
                assert_eq!(
                    status(&router, method, uri, Some(ADMIN_BEARER)).await,
                    StatusCode::NOT_FOUND,
                    "{method} {uri}"
                );
            }
        }

        #[tokio::test]
        async fn cache_mutations_queue_behind_the_concurrency_limit() {
            let router = admin_router(Some(ADMIN));
            let stalled_body =
                Body::from_stream(futures::stream::pending::<std::result::Result<Vec<u8>, Infallible>>());
            let holder = tokio::spawn(
                router.clone().oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/v2/extract")
                        .header(header::AUTHORIZATION, "Bearer s3cret-token")
                        .header("content-type", "multipart/form-data; boundary=x")
                        .body(stalled_body)
                        .unwrap(),
                ),
            );
            tokio::time::sleep(Duration::from_millis(100)).await;

            for (method, uri) in [("DELETE", "/admin/cache/clear"), ("POST", "/admin/cache/warm")] {
                let request = Request::builder()
                    .method(method)
                    .uri(uri)
                    .header(header::AUTHORIZATION, ADMIN_BEARER)
                    .body(Body::empty())
                    .unwrap();
                let queued = tokio::time::timeout(Duration::from_millis(300), router.clone().oneshot(request)).await;
                assert!(queued.is_err(), "{method} {uri} must wait for a free slot");
            }
            holder.abort();
        }

        #[tokio::test]
        async fn extract_and_openapi_require_the_token() {
            let router = router(&[], Some(TOKEN));
            let routes = [("POST", "/v2/extract"), ("GET", "/v2/openapi.json")];
            for (method, uri) in routes {
                assert_eq!(
                    status(&router, method, uri, None).await,
                    StatusCode::UNAUTHORIZED,
                    "{method} {uri}"
                );
            }
        }

        #[tokio::test]
        async fn alternate_methods_and_paths_never_bypass_auth() {
            let router = router(&[], Some(TOKEN));
            for (method, uri) in [
                ("HEAD", "/v2/version"),
                ("GET", "/v2/version/"),
                ("GET", "//v2/version"),
                ("GET", "/v2/%76ersion"),
            ] {
                assert_ne!(
                    status(&router, method, uri, None).await,
                    StatusCode::OK,
                    "{method} {uri}"
                );
            }
        }

        // tower-http's CORS layer answers every OPTIONS request itself, before auth runs, with an
        // empty body; that is by design and exposes no route data.
        #[tokio::test]
        async fn options_requests_never_return_protected_content() {
            let router = router(&[], Some(TOKEN));
            let response = router
                .clone()
                .oneshot(
                    Request::builder()
                        .method("OPTIONS")
                        .uri("/v2/version")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
            assert!(body.is_empty(), "{body:?}");
        }

        #[tokio::test]
        async fn malformed_authorization_headers_are_rejected() {
            let router = router(&[], Some(TOKEN));
            for authorization in ["Bearer  s3cret-token", "Bearer ", "Bearer"] {
                assert_eq!(
                    status(&router, "GET", "/v2/version", Some(authorization)).await,
                    StatusCode::UNAUTHORIZED,
                    "{authorization:?}"
                );
            }

            for headers in [
                ["Bearer s3cret-token", "Bearer wrong"],
                ["Bearer wrong", "Bearer s3cret-token"],
            ] {
                let response = router
                    .clone()
                    .oneshot(
                        Request::builder()
                            .uri("/v2/version")
                            .header(header::AUTHORIZATION, headers[0])
                            .header(header::AUTHORIZATION, headers[1])
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{headers:?}");
            }
        }

        #[tokio::test]
        async fn unauthenticated_requests_do_not_wait_for_a_slot() {
            let router = router(&[], Some(TOKEN));
            let stalled_body =
                Body::from_stream(futures::stream::pending::<std::result::Result<Vec<u8>, Infallible>>());
            let holder = tokio::spawn(
                router.clone().oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/v2/extract")
                        .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
                        .header("content-type", "multipart/form-data; boundary=x")
                        .body(stalled_body)
                        .unwrap(),
                ),
            );
            tokio::time::sleep(Duration::from_millis(100)).await;

            let rejected = tokio::time::timeout(Duration::from_secs(2), status(&router, "POST", "/v2/extract", None))
                .await
                .expect("an unauthenticated request must not queue behind the held slot");
            assert_eq!(rejected, StatusCode::UNAUTHORIZED);
            holder.abort();
        }

        #[tokio::test]
        async fn preflight_to_a_protected_route_is_answered_before_auth() {
            let router = router(&["https://app.example.com"], Some(TOKEN));

            let response = preflight(&router, "https://app.example.com").await;
            assert!(response.status().is_success(), "{}", response.status());
            assert_eq!(
                response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
                "https://app.example.com"
            );

            let real = router
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/v2/extract")
                        .header(header::ORIGIN, "https://app.example.com")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(real.status(), StatusCode::UNAUTHORIZED);
        }

        #[tokio::test]
        async fn simple_cross_origin_request_gets_no_cors_headers_by_default() {
            let router = router(&[], None);
            let response = router
                .clone()
                .oneshot(
                    Request::builder()
                        .uri("/v2/version")
                        .header(header::ORIGIN, "https://evil.example")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert!(!response.headers().contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));
        }

        async fn preflight(router: &Router, origin: &str) -> axum::response::Response {
            router
                .clone()
                .oneshot(
                    Request::builder()
                        .method("OPTIONS")
                        .uri("/v2/extract")
                        .header(header::ORIGIN, origin)
                        .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
                        .header(header::ACCESS_CONTROL_REQUEST_HEADERS, "authorization")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap()
        }

        #[tokio::test]
        async fn cors_is_denied_by_default() {
            let router = router(&[], Some(TOKEN));
            let response = preflight(&router, "https://evil.example").await;
            assert!(!response.headers().contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));
        }

        #[tokio::test]
        async fn cors_allows_only_listed_origins() {
            let router = router(&["https://app.example.com"], Some(TOKEN));

            let allowed = preflight(&router, "https://app.example.com").await;
            assert_eq!(
                allowed.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
                "https://app.example.com"
            );

            let denied = preflight(&router, "https://evil.example").await;
            assert!(!denied.headers().contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));
        }

        #[tokio::test]
        async fn cors_wildcard_is_an_explicit_opt_in() {
            let router = router(&["*"], Some(TOKEN));
            let response = preflight(&router, "https://anything.example").await;
            assert_eq!(response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
        }
    }

    #[tokio::test]
    async fn should_take_the_token_cors_origins_and_upload_limit_from_the_server_config() {
        use axum::{
            body::Body,
            http::{Request, StatusCode, header},
        };
        use tower::ServiceExt;

        let app = router(
            ExtractionConfig::default(),
            ServerConfig {
                api_token: Some("s3cret-token".to_string()),
                cors_origins: vec!["https://app.example.com".to_string()],
                max_request_body_bytes: 1024,
                ..ServerConfig::default()
            },
        )
        .expect("valid server configuration");
        let send = |request: Request<Body>| app.clone().oneshot(request);

        let anonymous = send(Request::builder().uri("/v2/version").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);

        let cross_origin = send(
            Request::builder()
                .uri("/health")
                .header(header::ORIGIN, "https://app.example.com")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(
            cross_origin.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
            "https://app.example.com"
        );

        let oversized = send(
            Request::builder()
                .method("POST")
                .uri("/v2/extract")
                .header(header::AUTHORIZATION, "Bearer s3cret-token")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::CONTENT_LENGTH, "2048")
                .body(Body::from(vec![b' '; 2048]))
                .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(oversized.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[cfg(feature = "api")]
    #[test]
    fn build_api_state_copies_job_timeout_secs_from_server_config() {
        let server_config = ServerConfig {
            job_timeout_secs: 42,
            ..ServerConfig::default()
        };
        let state = build_api_state(ExtractionConfig::default(), &server_config, 0, None);
        assert_eq!(state.job_timeout_secs, 42);
    }

    #[test]
    fn build_api_state_copies_the_caller_access_settings_from_server_config() {
        let server_config = ServerConfig {
            allow_local_uri_inputs: true,
            allow_caller_llm_env_credentials: true,
            ..ServerConfig::default()
        };

        let state = build_api_state(ExtractionConfig::default(), &server_config, 0, None);
        assert!(state.allow_local_uri_inputs);
        assert!(state.allow_caller_llm_env_credentials);

        let closed = build_api_state(ExtractionConfig::default(), &ServerConfig::default(), 0, None);
        assert!(!closed.allow_local_uri_inputs);
        assert!(!closed.allow_caller_llm_env_credentials);
    }

    const ROUTER_ENV_CHILD_CASE: &str = "XBERG_ROUTER_ENV_CHILD_CASE";

    #[test]
    fn should_refuse_an_unapplied_environment_token_and_never_read_it() {
        let module = module_path!().strip_prefix("xberg::").expect("crate module prefix");
        let test = format!("{module}::router_environment_child");
        crate::utils::test_support::run_child_test(&test, ROUTER_ENV_CHILD_CASE, "token", |command| {
            command.env("XBERG_API_TOKEN", "s3cret-token");
        });
    }

    #[tokio::test]
    #[ignore = "run in an isolated subprocess"]
    async fn router_environment_child() {
        use axum::{body::Body, http::Request, http::StatusCode};
        use tower::ServiceExt;

        if crate::utils::test_support::child_test_root(ROUTER_ENV_CHILD_CASE).is_none() {
            return;
        }

        let error = router(ExtractionConfig::default(), ServerConfig::default())
            .expect_err("the token was not applied")
            .to_string();
        assert!(
            error.starts_with("Validation error: XBERG_API_TOKEN is set but"),
            "{error}"
        );
        assert!(!error.contains("s3cret-token"), "{error}");

        let opted_out = ServerConfig {
            allow_unauthenticated: true,
            ..ServerConfig::default()
        };
        let response = router(ExtractionConfig::default(), opted_out)
            .expect("an opt-out needs no token")
            .oneshot(Request::builder().uri("/v2/version").body(Body::empty()).unwrap())
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
    }

    #[cfg(feature = "api")]
    #[tokio::test]
    async fn build_api_state_sizes_job_execution_slots_from_the_request_limit() {
        use std::time::Duration;

        let state = build_api_state(ExtractionConfig::default(), &ServerConfig::default(), 2, None);
        let store = &state.job_store;
        let job_ids: Vec<String> = (0..3).map(|_| store.create_job().expect("slot available")).collect();

        let first = store.acquire_execution_slot(&job_ids[0]).await.expect("first slot");
        let _second = store.acquire_execution_slot(&job_ids[1]).await.expect("second slot");
        let third = tokio::time::timeout(Duration::from_millis(200), store.acquire_execution_slot(&job_ids[2])).await;
        assert!(third.is_err(), "a third job must wait while two jobs run");

        drop(first);
        let third = tokio::time::timeout(Duration::from_secs(2), store.acquire_execution_slot(&job_ids[2])).await;
        assert!(third.expect("the third job takes the freed slot").is_some());
    }

    #[test]
    fn resolve_max_concurrent_requests_takes_the_configured_limit_or_a_bounded_default() {
        let resolve = |max_concurrent_requests| {
            resolve_max_concurrent_requests(&ServerConfig {
                max_concurrent_requests,
                ..ServerConfig::default()
            })
        };

        assert_eq!(resolve(Some(7)), 7);
        assert_eq!(resolve(Some(0)), 0);
        assert!((4..=32).contains(&resolve(None)));
    }

    #[tokio::test]
    async fn should_refuse_a_request_with_more_inputs_than_the_limit() {
        use axum::{body::Body, http::Request, http::StatusCode};
        use tower::ServiceExt;

        let router = build_router_with_bounds(
            ExtractionConfig::default(),
            ApiSizeLimits::default(),
            ServerConfig::default(),
            1,
            ApiAuth::default(),
            Readiness::ready(),
            RequestBounds {
                max_inputs: Some(2),
                ..RequestBounds::default()
            },
        );
        let post = |uri: &'static str, count: usize| {
            let router = router.clone();
            async move {
                let inputs = vec![r#"{"kind":"text","text":"a","mime_type":"text/plain"}"#; count].join(",");
                let request = Request::builder()
                    .method("POST")
                    .uri(uri)
                    .header("content-type", "application/json")
                    .body(Body::from(format!(r#"{{"inputs":[{inputs}]}}"#)))
                    .unwrap();
                router.oneshot(request).await.unwrap().status()
            }
        };

        assert_eq!(post("/v2/extract", 2).await, StatusCode::OK);
        assert_eq!(post("/v2/extract", 3).await, StatusCode::BAD_REQUEST);
        assert_eq!(post("/v2/extract-async", 2).await, StatusCode::ACCEPTED);
        assert_eq!(post("/v2/extract-async", 3).await, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn should_apply_the_request_deadline_to_extraction_routes_only() {
        use axum::{body::Body, http::Request, http::StatusCode};
        use std::{convert::Infallible, time::Duration};
        use tower::ServiceExt;

        let router = build_router_with_bounds(
            ExtractionConfig::default(),
            ApiSizeLimits::default(),
            ServerConfig::default(),
            2,
            ApiAuth::default().with_admin_token(Some("adm1n")),
            Readiness::ready(),
            RequestBounds {
                request_timeout: Some(Duration::from_millis(100)),
                ..RequestBounds::default()
            },
        );
        let stalled = |uri: &'static str| {
            let body = Body::from_stream(futures::stream::pending::<std::result::Result<Vec<u8>, Infallible>>());
            Request::builder()
                .method("POST")
                .uri(uri)
                .header("authorization", "Bearer adm1n")
                .header("content-type", "application/json")
                .body(body)
                .unwrap()
        };

        let extraction = tokio::time::timeout(Duration::from_secs(5), router.clone().oneshot(stalled("/v2/extract")))
            .await
            .expect("the deadline must answer /v2/extract")
            .unwrap();
        assert_eq!(extraction.status(), StatusCode::GATEWAY_TIMEOUT);
        let cache =
            tokio::time::timeout(Duration::from_millis(500), router.oneshot(stalled("/admin/cache/warm"))).await;
        assert!(cache.is_err(), "/admin/cache/warm must not take the request deadline");
    }

    #[tokio::test(start_paused = true)]
    async fn should_bound_the_body_read_of_cache_warm() {
        use axum::{body::Body, http::Request, http::StatusCode};
        use std::convert::Infallible;
        use tower::ServiceExt;

        let router = build_router_with_bounds(
            ExtractionConfig::default(),
            ApiSizeLimits::default(),
            ServerConfig::default(),
            1,
            ApiAuth::default().with_admin_token(Some("adm1n")),
            Readiness::ready(),
            RequestBounds::default(),
        );
        let request = Request::builder()
            .method("POST")
            .uri("/admin/cache/warm")
            .header("authorization", "Bearer adm1n")
            .header("content-type", "application/json")
            .body(Body::from_stream(futures::stream::pending::<
                std::result::Result<Vec<u8>, Infallible>,
            >()))
            .unwrap();

        let response = router.oneshot(request).await.unwrap();

        assert_eq!(response.status(), StatusCode::REQUEST_TIMEOUT);
    }

    #[tokio::test(start_paused = true)]
    async fn should_refuse_detection_requests_beyond_the_detection_slots() {
        use super::super::admission::{AdmissionPermit, run_holding_admission};
        use axum::{body::Body, http::Request, http::StatusCode};
        use std::time::Duration;
        use tower::ServiceExt;

        /// Keeps its slot after the deadline has answered the request.
        async fn hold(permit: Option<axum::Extension<AdmissionPermit>>) {
            let permit = permit.map(|axum::Extension(permit)| permit);
            let _never_finishes = run_holding_admission(permit, std::future::pending::<()>()).await;
        }

        let (router, _) = apply_admission(
            Router::new().route("/v2/extract", post(|| async {})),
            Router::new().route("/v2/detect", post(hold)),
            Router::new(),
            1,
            RequestBounds {
                request_timeout: Some(Duration::from_millis(100)),
                ..RequestBounds::default()
            },
        );
        let router = router.with_state(build_api_state(
            ExtractionConfig::default(),
            &ServerConfig::default(),
            1,
            None,
        ));
        let post_to = |uri: &'static str| {
            let router = router.clone();
            async move {
                let request = Request::builder().method("POST").uri(uri).body(Body::empty()).unwrap();
                router.oneshot(request).await.unwrap().status()
            }
        };

        assert_eq!(post_to("/v2/detect").await, StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(post_to("/v2/detect").await, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(post_to("/v2/extract").await, StatusCode::OK);
    }

    #[tokio::test]
    async fn should_refuse_more_than_64_inputs_by_default() {
        use axum::{body::Body, http::Request, http::StatusCode};
        use tower::ServiceExt;

        let router = build_router_with_bounds(
            ExtractionConfig::default(),
            ApiSizeLimits::default(),
            ServerConfig::default(),
            1,
            ApiAuth::default(),
            Readiness::ready(),
            RequestBounds::default(),
        );
        let inputs = vec![r#"{"kind":"text","text":"a","mime_type":"text/plain"}"#; 65].join(",");
        let request = Request::builder()
            .method("POST")
            .uri("/v2/extract")
            .header("content-type", "application/json")
            .body(Body::from(format!(r#"{{"inputs":[{inputs}]}}"#)))
            .unwrap();

        let response = router.oneshot(request).await.unwrap();

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            error_body(response).await.message,
            "Validation error: Too many inputs: 65 exceeds the limit of 64 per request"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn should_apply_the_default_deadline_to_a_body_that_does_not_end() {
        use axum::{body::Body, http::Request, http::StatusCode};
        use std::convert::Infallible;
        use tower::ServiceExt;

        let router = build_router_with_bounds(
            ExtractionConfig::default(),
            ApiSizeLimits::default(),
            ServerConfig::default(),
            1,
            ApiAuth::default(),
            Readiness::ready(),
            RequestBounds::default(),
        );
        for (uri, content_type) in [
            ("/v2/extract", "application/json"),
            ("/v2/detect", "multipart/form-data; boundary=x"),
        ] {
            let body = Body::from_stream(futures::stream::pending::<std::result::Result<Vec<u8>, Infallible>>());
            let request = Request::builder()
                .method("POST")
                .uri(uri)
                .header("content-type", content_type)
                .body(body)
                .unwrap();
            let started = tokio::time::Instant::now();

            let response = router.clone().oneshot(request).await.unwrap();

            assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT, "{uri}");
            assert_eq!(started.elapsed().as_secs(), 300, "{uri}");
        }
    }

    const DOC_SLOT_DEADLINE_CASE: &str = "XBERG_DOCUMENT_SLOT_DEADLINE_CASE";
    const DOC_SLOT_DEADLINE_CHILD: &str =
        "api::router::tests::document_slot_wait_answers_504_at_request_deadline_child";

    struct DocumentSlotProbe {
        calls: std::sync::atomic::AtomicUsize,
        entered: std::sync::atomic::AtomicBool,
        release: std::sync::atomic::AtomicBool,
    }

    impl crate::plugins::Plugin for DocumentSlotProbe {
        fn name(&self) -> &str {
            "document-slot-deadline-probe"
        }
    }

    #[async_trait::async_trait]
    impl crate::plugins::PostProcessor for DocumentSlotProbe {
        fn processing_stage(&self) -> crate::plugins::ProcessingStage {
            crate::plugins::ProcessingStage::Early
        }

        async fn process(
            &self,
            result: &mut crate::types::ExtractedDocument,
            _config: &crate::ExtractionConfig,
        ) -> crate::Result<()> {
            use std::sync::atomic::Ordering;

            if !result.content.contains("document-slot-probe") {
                return Ok(());
            }
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.entered.store(true, Ordering::SeqCst);
            while !self.release.load(Ordering::SeqCst) {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            Ok(())
        }

        fn should_process(&self, result: &crate::types::ExtractedDocument, _config: &crate::ExtractionConfig) -> bool {
            result.content.contains("document-slot-probe")
        }
    }

    struct DocumentSlotProbeHandle(Arc<DocumentSlotProbe>);

    impl crate::plugins::Plugin for DocumentSlotProbeHandle {
        fn name(&self) -> &str {
            "document-slot-deadline-probe"
        }
    }

    #[async_trait::async_trait]
    impl crate::plugins::PostProcessor for DocumentSlotProbeHandle {
        fn processing_stage(&self) -> crate::plugins::ProcessingStage {
            crate::plugins::ProcessingStage::Early
        }

        async fn process(
            &self,
            result: &mut crate::types::ExtractedDocument,
            config: &crate::ExtractionConfig,
        ) -> crate::Result<()> {
            crate::plugins::PostProcessor::process(&*self.0, result, config).await
        }

        fn should_process(&self, result: &crate::types::ExtractedDocument, config: &crate::ExtractionConfig) -> bool {
            crate::plugins::PostProcessor::should_process(&*self.0, result, config)
        }
    }

    #[test]
    fn document_slot_wait_answers_504_at_request_deadline() {
        crate::utils::test_support::run_child_test(
            DOC_SLOT_DEADLINE_CHILD,
            DOC_SLOT_DEADLINE_CASE,
            "document-slot-deadline",
            |_| {},
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "run in an isolated subprocess by document_slot_wait_answers_504_at_request_deadline"]
    async fn document_slot_wait_answers_504_at_request_deadline_child() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::time::Duration;
        use web_time::Instant;

        use axum::{body::Body, http::Request, http::StatusCode};
        use tower::ServiceExt;

        if crate::utils::test_support::child_test_root(DOC_SLOT_DEADLINE_CASE).is_none() {
            return;
        }
        crate::configure_runtime(&crate::core::config::ConcurrencyConfig {
            max_threads: Some(1),
            max_concurrent_ocr: None,
        })
        .expect("one document slot");
        let probe = Arc::new(DocumentSlotProbe {
            calls: AtomicUsize::new(0),
            entered: AtomicBool::new(false),
            release: AtomicBool::new(false),
        });
        crate::plugins::register_post_processor(Arc::new(DocumentSlotProbeHandle(Arc::clone(&probe)))).unwrap();
        let hold_config = ExtractionConfig {
            use_cache: false,
            extraction_timeout_secs: 0,
            postprocessor: Some(crate::core::config::PostProcessorConfig {
                enabled_processors: Some(vec!["document-slot-deadline-probe".into()]),
                ..Default::default()
            }),
            ..Default::default()
        };
        let first_config = hold_config.clone();
        let first = tokio::spawn(async move {
            crate::core::extractor::extract_bytes(b"hold document-slot-probe", "text/plain", &first_config).await
        });
        tokio::time::timeout(Duration::from_secs(10), async {
            while !probe.entered.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the first extraction must hold the only document slot");

        let router = build_router_with_bounds(
            hold_config,
            ApiSizeLimits::default(),
            ServerConfig::default(),
            8,
            ApiAuth::default(),
            Readiness::ready(),
            RequestBounds {
                request_timeout: Some(Duration::from_millis(200)),
                ..RequestBounds::default()
            },
        );
        let started = Instant::now();
        let response = tokio::time::timeout(
            Duration::from_secs(5),
            router.oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v2/extract")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"inputs":[{"kind":"text","text":"wait document-slot-probe","mime_type":"text/plain"}]}"#,
                    ))
                    .unwrap(),
            ),
        )
        .await
        .expect("the request deadline must answer while waiting for a document slot")
        .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::GATEWAY_TIMEOUT,
            "an admitted request waiting for the process-wide document slot at its deadline answers 504"
        );
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "the request returned after {:?}",
            started.elapsed()
        );
        assert_eq!(probe.calls.load(Ordering::SeqCst), 1);

        probe.release.store(true, Ordering::SeqCst);
        first
            .await
            .expect("held extraction task must not panic")
            .expect("held extraction returns its document");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            probe.calls.load(Ordering::SeqCst),
            1,
            "the timed-out request must not start once the document slot frees"
        );
    }

    #[tokio::test]
    async fn should_serve_the_native_routes_under_v2_only() {
        use axum::{body::Body, http::Request, http::StatusCode};
        use tower::ServiceExt;

        let router = router(ExtractionConfig::default(), ServerConfig::default()).expect("valid server configuration");
        let status = |method: &'static str, uri: &'static str, body: &'static str| {
            let router = router.clone();
            async move {
                let request = Request::builder()
                    .method(method)
                    .uri(uri)
                    .header("content-type", "application/json")
                    .body(Body::from(body))
                    .unwrap();
                router.oneshot(request).await.unwrap().status()
            }
        };
        let input = r#"{"inputs":[{"kind":"text","text":"a","mime_type":"text/plain"}]}"#;

        assert_eq!(status("POST", "/v2/extract", input).await, StatusCode::OK);
        assert_eq!(status("POST", "/v2/extract-async", input).await, StatusCode::ACCEPTED);
        for uri in ["/v2/formats", "/v2/version", "/v2/openapi.json", "/health"] {
            assert_eq!(status("GET", uri, "").await, StatusCode::OK, "{uri}");
        }

        for (method, uri) in [
            ("POST", "/extract"),
            ("POST", "/extract-async"),
            ("POST", "/jobs/some-job"),
            ("POST", "/detect"),
            ("GET", "/formats"),
            ("GET", "/version"),
            ("GET", "/openapi.json"),
            ("GET", "/cache/stats"),
            ("GET", "/cache/manifest"),
            ("POST", "/cache/warm"),
            ("DELETE", "/cache/clear"),
            ("GET", "/metrics"),
            ("GET", "/info"),
            ("GET", "/v2/info"),
            ("GET", "/v2/health"),
            ("POST", "/v2/process"),
        ] {
            assert_eq!(
                status(method, uri, input).await,
                StatusCode::NOT_FOUND,
                "{method} {uri}"
            );
        }

        // Without an admin token the admin routes are refused rather than absent.
        assert_eq!(status("GET", "/admin/cache/stats", "").await, StatusCode::FORBIDDEN);

        // An unknown job is a 404 too, so the job route is identified by the method it refuses.
        assert_eq!(
            status("POST", "/v2/jobs/some-job", "").await,
            StatusCode::METHOD_NOT_ALLOWED
        );
        for (method, uri) in [
            ("PUT", "/process"),
            ("POST", "/v1/convert/file"),
            ("POST", "/v1/convert/file/async"),
        ] {
            assert_eq!(
                status(method, uri, "").await != StatusCode::NOT_FOUND,
                cfg!(feature = "api-compat"),
                "{method} {uri}"
            );
        }
    }

    async fn error_body(response: axum::response::Response) -> crate::api::ErrorResponse {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice(&bytes).expect("an error response carries an ErrorResponse body")
    }

    #[tokio::test]
    async fn error_bodies_carry_the_request_id_of_the_response() {
        use axum::{body::Body, http::Request};
        use tower::ServiceExt;

        let router = build_router(
            ExtractionConfig::default(),
            ApiSizeLimits::default(),
            ServerConfig::default(),
            1,
            ApiAuth::new(Some("s3cret-token"), false),
        );

        for (uri, code) in [
            ("/no-such-route", ErrorCode::NotFound),
            ("/v2/version", ErrorCode::Unauthorized),
        ] {
            for sent in [None, Some("abc")] {
                let mut request = Request::builder().uri(uri);
                if let Some(id) = sent {
                    request = request.header("x-request-id", id);
                }
                let response = router
                    .clone()
                    .oneshot(request.body(Body::empty()).unwrap())
                    .await
                    .unwrap();
                let header = response.headers()["x-request-id"].to_str().unwrap().to_owned();
                let body = error_body(response).await;

                assert_eq!(body.code, code, "{uri}");
                assert_eq!(body.request_id.as_deref(), Some(header.as_str()), "{uri}");
                if let Some(id) = sent {
                    assert_eq!(header, id, "{uri}");
                }
            }
        }
    }

    fn small_field_router() -> Router {
        let limits = ApiSizeLimits {
            max_request_body_bytes: 1 << 20,
            max_multipart_field_bytes: 1024,
        };
        build_router(
            ExtractionConfig::default(),
            limits,
            ServerConfig::default(),
            1,
            ApiAuth::default(),
        )
    }

    async fn post_multipart_field(uri: &str, name: &str, value: &str) -> axum::response::Response {
        post_multipart_fields(uri, &[(name, value.as_bytes())]).await
    }

    /// A `config` field is sent as text; every other field as a `text/plain` file.
    async fn post_multipart_fields(uri: &str, fields: &[(&str, &[u8])]) -> axum::response::Response {
        use axum::{body::Body, http::Request};
        use tower::ServiceExt;

        let mut body = Vec::new();
        for (name, value) in fields {
            let filename = if *name == "config" {
                ""
            } else {
                "; filename=\"a.txt\"\r\nContent-Type: text/plain"
            };
            body.extend_from_slice(
                format!("--b\r\nContent-Disposition: form-data; name=\"{name}\"{filename}\r\n\r\n").as_bytes(),
            );
            body.extend_from_slice(value);
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(b"--b--\r\n");
        let request = Request::builder()
            .method("POST")
            .uri(uri)
            .header("content-type", "multipart/form-data; boundary=b")
            .body(Body::from(body))
            .unwrap();
        small_field_router().oneshot(request).await.unwrap()
    }

    #[tokio::test]
    async fn a_multipart_text_field_that_is_not_utf8_is_answered_with_400() {
        let response = post_multipart_fields("/v2/extract", &[("config", b"{\xff}")]).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = error_body(response).await;
        assert_eq!(body.code, ErrorCode::Validation);
        assert_eq!(
            body.message,
            "Validation error: invalid utf-8 sequence of 1 bytes from index 1"
        );
    }

    #[tokio::test]
    async fn a_multipart_text_field_may_start_with_a_byte_order_mark() {
        let config = "\u{feff}{\"use_cache\":false}";
        let response = post_multipart_fields("/v2/extract", &[("file", b"text"), ("config", config.as_bytes())]).await;
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn a_multipart_field_over_the_field_limit_is_answered_with_413() {
        let oversized = "a".repeat(2048);
        let padded_config = format!("{{\"use_cache\":false{}}}", " ".repeat(2048));
        let mut cases = vec![
            ("/v2/extract", "file", &oversized),
            ("/v2/extract-async", "file", &oversized),
            ("/v2/detect", "file", &oversized),
            ("/v2/extract", "config", &padded_config),
        ];
        if cfg!(feature = "api-compat") {
            cases.extend([
                ("/v1/convert/file", "files", &oversized),
                ("/v1/convert/file/async", "files", &oversized),
                ("/v1/convert/file", "config", &padded_config),
            ]);
        }
        for (uri, name, value) in cases {
            let response = post_multipart_field(uri, name, value).await;
            assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE, "{uri} {name}");
            let body = error_body(response).await;
            assert_eq!(body.code, ErrorCode::PayloadTooLarge, "{uri} {name}");
            assert_eq!(
                body.message,
                format!("multipart field '{name}' exceeds the limit of 1024 bytes"),
                "{uri}"
            );
        }
    }

    #[tokio::test]
    async fn a_multipart_field_within_the_field_limit_is_accepted() {
        for size in [512, 1024] {
            let value = "a".repeat(size);
            let mut cases = vec![("/v2/extract", "file"), ("/v2/detect", "file")];
            if cfg!(feature = "api-compat") {
                cases.push(("/v1/convert/file", "files"));
            }
            for (uri, name) in cases {
                let response = post_multipart_field(uri, name, &value).await;
                assert_eq!(response.status(), StatusCode::OK, "{uri} {size}");
            }
        }
    }

    #[tokio::test]
    async fn an_oversized_body_and_a_wrong_method_get_json_errors() {
        use axum::{body::Body, http::Request};
        use tower::ServiceExt;

        let limits = ApiSizeLimits {
            max_request_body_bytes: 16,
            ..ApiSizeLimits::default()
        };
        let router = build_router(
            ExtractionConfig::default(),
            limits,
            ServerConfig::default(),
            1,
            ApiAuth::default(),
        );

        let oversized = Request::builder()
            .method("POST")
            .uri("/v2/detect")
            .header("content-length", "64")
            .body(Body::from(vec![b'x'; 64]))
            .unwrap();
        let response = router.clone().oneshot(oversized).await.unwrap();
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
        let header = response.headers()["x-request-id"].to_str().unwrap().to_owned();
        let body = error_body(response).await;
        assert_eq!(body.code, ErrorCode::PayloadTooLarge);
        assert_eq!(body.message, "request body exceeds the configured limit");
        assert_eq!(body.request_id, Some(header));

        let wrong_method = Request::builder().uri("/v2/extract").body(Body::empty()).unwrap();
        let response = router.oneshot(wrong_method).await.unwrap();
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert!(response.headers().contains_key("allow"));
        assert_eq!(error_body(response).await.code, ErrorCode::MethodNotAllowed);
    }

    #[tokio::test]
    async fn a_panicking_handler_gets_a_fixed_json_error() {
        use axum::{body::Body, http::Request};
        use tower::ServiceExt;

        async fn panics() -> &'static str {
            panic!("sentinel")
        }
        let router: Router = apply_outer_layers(
            Router::new().route("/panics", get(panics)),
            ApiSizeLimits::default(),
            CorsLayer::new(),
        );

        let response = router
            .oneshot(Request::builder().uri("/panics").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("sentinel"));
        let body: crate::api::ErrorResponse = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body.code, ErrorCode::InternalPanic);
        assert_eq!(body.message, "internal server error");
        assert!(body.request_id.is_some());
    }
}

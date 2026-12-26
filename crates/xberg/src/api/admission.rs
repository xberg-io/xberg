//! Request admission: the slot a request holds under `ServerConfig::max_concurrent_requests`.

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use axum::response::IntoResponse;

use super::types::ErrorCode;
use crate::core::ServerConfig;

/// How long a route without a request deadline waits for the whole request body.
const BODY_READ_TIMEOUT: Duration = Duration::from_secs(30);

/// Operator limits on what one request, or the async queue, may hold. `None` is unlimited.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RequestBounds {
    pub(crate) request_timeout: Option<Duration>,
    pub(crate) max_inputs: Option<usize>,
    pub(crate) max_queued_job_bytes: Option<usize>,
}

impl Default for RequestBounds {
    fn default() -> Self {
        Self::from_server(&ServerConfig::default())
    }
}

impl RequestBounds {
    /// The limits of `server`; `0` removes one.
    pub(crate) fn from_server(server: &ServerConfig) -> Self {
        let limit = |value: usize| (value > 0).then_some(value);
        Self {
            request_timeout: (server.request_timeout_secs > 0)
                .then(|| Duration::from_secs(server.request_timeout_secs)),
            max_inputs: limit(server.max_inputs_per_request),
            max_queued_job_bytes: limit(server.max_queued_job_bytes),
        }
    }
}

/// The request's input-count limit, handed to the body extractor through the request extensions.
#[derive(Debug, Clone, Copy)]
pub(crate) struct MaxInputs(pub(crate) usize);

/// What [`admit`] enforces on a route.
#[derive(Clone)]
pub(super) struct Admission {
    pub(super) slots: Option<Arc<tokio::sync::Semaphore>>,
    pub(super) timeout: Option<Duration>,
    pub(super) max_inputs: Option<usize>,
}

/// A request's slot under `ServerConfig::max_concurrent_requests`, shared through the request extensions
/// so a handler can keep it past its own future.
#[derive(Clone)]
pub(crate) struct AdmissionPermit(
    #[allow(dead_code, reason = "held only so its drop frees the slot")] Arc<tokio::sync::OwnedSemaphorePermit>,
);

/// Run `work` on its own task that holds `permit` until `work` returns.
///
/// Dropping the handler future (client disconnect) stops its `await` but not blocking work the
/// extraction already started; that stops at the next cancellation checkpoint. The slot frees
/// only then, so connect-and-abort cannot run more extractions than the limit allows.
pub(crate) async fn run_holding_admission<F>(
    permit: Option<AdmissionPermit>,
    work: F,
) -> Result<F::Output, super::error::ApiError>
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    use tracing::Instrument;

    let task = tokio::spawn(
        async move {
            let _permit = permit;
            work.await
        }
        .in_current_span(),
    );
    match task.await {
        Ok(output) => Ok(output),
        Err(join_error) => match join_error.try_into_panic() {
            Ok(payload) => std::panic::resume_unwind(payload),
            Err(_) => Err(super::error::ApiError::internal(crate::error::XbergError::Other(
                "extraction task was cancelled".into(),
            ))),
        },
    }
}

/// Wait for a slot and run the request, both within the deadline.
///
/// A request still queued on request admission at the deadline is shed with 503 before its body is
/// read. An admitted request that hits the deadline — running, or waiting for the process-wide
/// document slot inside its handler — is answered with 504 and its handler future is dropped,
/// which cancels the extraction; the admission slot stays taken until that work stops (see
/// [`run_holding_admission`]).
pub(super) async fn admit(
    axum::extract::State(admission): axum::extract::State<Admission>,
    mut request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let deadline = deadline_after(admission.timeout);
    let Ok(permit) = slot(admission.slots, deadline).await else {
        return busy();
    };
    if let Some(permit) = permit {
        request.extensions_mut().insert(AdmissionPermit(Arc::new(permit)));
    }
    if let Some(max_inputs) = admission.max_inputs {
        request.extensions_mut().insert(MaxInputs(max_inputs));
    }
    match before(deadline, next.run(request)).await {
        Ok(response) => response,
        Err(_elapsed) => timed_out(),
    }
}

/// Read the whole body within [`BODY_READ_TIMEOUT`] before the handler runs, for a route whose
/// handler takes no deadline.
pub(super) async fn read_body_in_time(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    match tokio::time::timeout(BODY_READ_TIMEOUT, buffered(request)).await {
        Ok(Ok((parts, body))) => {
            next.run(axum::extract::Request::from_parts(parts, axum::body::Body::from(body)))
                .await
        }
        Ok(Err(refused)) => refused,
        Err(_elapsed) => rejection(
            StatusCode::REQUEST_TIMEOUT,
            ErrorCode::RequestTimeout,
            "request body did not arrive in time",
        ),
    }
}

/// The request's head and its whole body, read under the router's body limit; the error is the
/// response to answer with.
async fn buffered(
    request: axum::extract::Request,
) -> Result<(axum::http::request::Parts, axum::body::Bytes), axum::response::Response> {
    use axum::extract::{FromRequest, Request};

    let (parts, body) = request.into_parts();
    let read = axum::body::Bytes::from_request(Request::from_parts(parts.clone(), body), &()).await;
    match read {
        Ok(body) => Ok((parts, body)),
        Err(refused) if refused.status() == StatusCode::PAYLOAD_TOO_LARGE => Err(refused.into_response()),
        Err(_) => Err(super::error::ApiError::new(
            StatusCode::BAD_REQUEST,
            crate::error::XbergError::Other("Failed to read request body".to_string()),
        )
        .into_response()),
    }
}

/// [`admit`] for the MCP transport, which reads the body itself: a `tools/call` of one of the
/// given tools is held to the slot and deadline only while its body is read.
///
/// The MCP server bounds those tools. The response to such a call can start only when the tool
/// ends, so a deadline on the response would replace the tool's own outcome, and a held slot
/// would make other requests wait for the tool.
#[cfg(feature = "mcp-http")]
pub(super) async fn admit_mcp(
    axum::extract::State((admission, self_bounded_tools)): axum::extract::State<(Admission, &'static [&'static str])>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::extract::Request;

    let deadline = deadline_after(admission.timeout);
    let Ok(permit) = slot(admission.slots, deadline).await else {
        return busy();
    };
    let (parts, body) = match before(deadline, buffered(request)).await {
        Ok(Ok(read)) => read,
        Ok(Err(refused)) => return refused,
        Err(_elapsed) => return timed_out(),
    };
    let self_bounded = calls_tool(&body, self_bounded_tools);
    let request = Request::from_parts(parts, axum::body::Body::from(body));
    if self_bounded {
        drop(permit);
        return next.run(request).await;
    }
    match before(deadline, next.run(request)).await {
        Ok(response) => response,
        Err(_elapsed) => timed_out(),
    }
}

/// Whether `body` is a `tools/call` of one of `tools`.
#[cfg(feature = "mcp-http")]
fn calls_tool(body: &[u8], tools: &[&str]) -> bool {
    #[derive(serde::Deserialize)]
    struct Message {
        method: String,
        params: Params,
    }
    #[derive(serde::Deserialize)]
    struct Params {
        name: String,
    }
    serde_json::from_slice::<Message>(body)
        .is_ok_and(|message| message.method == "tools/call" && tools.contains(&message.params.name.as_str()))
}

fn deadline_after(timeout: Option<Duration>) -> Option<tokio::time::Instant> {
    timeout.and_then(|timeout| tokio::time::Instant::now().checked_add(timeout))
}

/// A slot from `slots`, waiting until the deadline; `None` when unlimited.
async fn slot(
    slots: Option<Arc<tokio::sync::Semaphore>>,
    deadline: Option<tokio::time::Instant>,
) -> Result<Option<tokio::sync::OwnedSemaphorePermit>, tokio::time::error::Elapsed> {
    let Some(slots) = slots else {
        return Ok(None);
    };
    // The router never closes the semaphore; a closed one means no limit applies.
    before(deadline, slots.acquire_owned()).await.map(Result::ok)
}

fn busy() -> axum::response::Response {
    rejection(
        StatusCode::SERVICE_UNAVAILABLE,
        ErrorCode::ServiceUnavailable,
        "server is busy; try again later",
    )
}

fn timed_out() -> axum::response::Response {
    rejection(
        StatusCode::GATEWAY_TIMEOUT,
        ErrorCode::RequestTimeout,
        "request exceeded its deadline",
    )
}

async fn before<F: std::future::Future>(
    deadline: Option<tokio::time::Instant>,
    future: F,
) -> Result<F::Output, tokio::time::error::Elapsed> {
    match deadline {
        Some(deadline) => tokio::time::timeout_at(deadline, future).await,
        None => Ok(future.await),
    }
}

fn rejection(status: StatusCode, code: ErrorCode, message: &str) -> axum::response::Response {
    tracing::error!(status = status.as_u16(), error = message, "API request failed");
    super::error::ApiError::with_message(status, code, message).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn dropped_request_keeps_its_slot_until_the_work_stops() {
        use std::sync::{
            Barrier,
            atomic::{AtomicBool, Ordering},
        };

        let slots = Arc::new(tokio::sync::Semaphore::new(1));
        let permit = AdmissionPermit(Arc::new(Arc::clone(&slots).acquire_owned().await.unwrap()));
        let release = Arc::new(Barrier::new(2));
        let started = Arc::new(AtomicBool::new(false));

        let work = {
            let (release, started) = (Arc::clone(&release), Arc::clone(&started));
            async move {
                tokio::task::spawn_blocking(move || {
                    started.store(true, Ordering::SeqCst);
                    release.wait();
                })
                .await
                .unwrap();
            }
        };
        let handler = tokio::spawn(run_holding_admission(Some(permit), work));
        while !started.load(Ordering::SeqCst) {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }

        handler.abort();
        let _ = handler.await;
        let held = slots.available_permits() == 0;
        release.wait();
        assert!(held, "the slot must stay taken while the dropped request's work runs");

        let regained = tokio::time::timeout(std::time::Duration::from_secs(5), slots.acquire()).await;
        assert!(regained.is_ok(), "the slot must free once the work stops");
    }

    #[tokio::test]
    async fn admission_middleware_hands_the_permit_to_the_handler() {
        use axum::{body::Body, http::Request, routing::get};
        use tower::ServiceExt;

        async fn probe(permit: Option<axum::Extension<AdmissionPermit>>) -> &'static str {
            if permit.is_some() { "permit" } else { "none" }
        }
        let router = axum::Router::new()
            .route("/p", get(probe))
            .layer(axum::middleware::from_fn_with_state(
                Admission {
                    slots: Some(Arc::new(tokio::sync::Semaphore::new(1))),
                    timeout: None,
                    max_inputs: None,
                },
                admit,
            ));

        let response = router
            .oneshot(Request::builder().uri("/p").body(Body::empty()).unwrap())
            .await
            .unwrap();
        let body = axum::body::to_bytes(response.into_body(), 64).await.unwrap();
        assert_eq!(&body[..], b"permit");
    }

    fn admission_router(admission: Admission, handler: axum::routing::MethodRouter) -> axum::Router {
        axum::Router::new()
            .route("/p", handler)
            .layer(axum::middleware::from_fn_with_state(admission, admit))
    }

    async fn status_of(router: axum::Router) -> StatusCode {
        use tower::ServiceExt;

        let request = axum::http::Request::builder()
            .uri("/p")
            .body(axum::body::Body::empty())
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), router.oneshot(request))
            .await
            .expect("the deadline must answer the request")
            .unwrap()
            .status()
    }

    #[tokio::test]
    async fn should_shed_a_request_still_queued_at_its_deadline() {
        let ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let handler = {
            let ran = Arc::clone(&ran);
            axum::routing::get(move || async move { ran.store(true, std::sync::atomic::Ordering::SeqCst) })
        };
        let admission = Admission {
            slots: Some(Arc::new(tokio::sync::Semaphore::new(0))),
            timeout: Some(Duration::from_millis(50)),
            max_inputs: None,
        };

        assert_eq!(
            status_of(admission_router(admission, handler)).await,
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert!(!ran.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test]
    async fn should_drop_and_answer_504_when_a_running_request_passes_its_deadline() {
        let token = crate::cancellation::CancellationToken::default();
        let handler = {
            let token = token.clone();
            axum::routing::get(move || {
                let token = token.clone();
                async move {
                    let _cancel_on_drop = crate::cancellation::CancelOnDrop::new();
                    let installed = _cancel_on_drop.token();
                    tokio::spawn(async move {
                        while !installed.is_cancelled() {
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                        token.cancel();
                    });
                    std::future::pending::<()>().await;
                }
            })
        };
        let slots = Arc::new(tokio::sync::Semaphore::new(1));
        let admission = Admission {
            slots: Some(Arc::clone(&slots)),
            timeout: Some(Duration::from_millis(50)),
            max_inputs: None,
        };
        let observed = token.clone();

        assert_eq!(
            status_of(admission_router(admission, handler)).await,
            StatusCode::GATEWAY_TIMEOUT
        );
        assert_eq!(slots.available_permits(), 1);
        tokio::time::timeout(Duration::from_secs(5), async {
            while !observed.is_cancelled() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the dropped request must cancel its extraction");
    }

    #[tokio::test(start_paused = true)]
    async fn should_answer_504_only_past_the_default_deadline() {
        use tower::ServiceExt;

        for (seconds, expected) in [(299, StatusCode::OK), (301, StatusCode::GATEWAY_TIMEOUT)] {
            let handler = axum::routing::get(move || tokio::time::sleep(Duration::from_secs(seconds)));
            let admission = Admission {
                slots: None,
                timeout: RequestBounds::default().request_timeout,
                max_inputs: None,
            };
            let request = axum::http::Request::builder()
                .uri("/p")
                .body(axum::body::Body::empty())
                .unwrap();

            let response = admission_router(admission, handler).oneshot(request).await.unwrap();

            assert_eq!(response.status(), expected, "handler running for {seconds} s");
        }
    }

    fn body_read_router(handler: axum::routing::MethodRouter) -> axum::Router {
        axum::Router::new().route("/p", handler.layer(axum::middleware::from_fn(read_body_in_time)))
    }

    #[tokio::test(start_paused = true)]
    async fn should_answer_408_when_a_body_does_not_arrive_in_time() {
        use tower::ServiceExt;

        let body =
            axum::body::Body::from_stream(futures::stream::pending::<Result<Vec<u8>, std::convert::Infallible>>());
        let request = axum::http::Request::builder()
            .method("POST")
            .uri("/p")
            .body(body)
            .unwrap();
        let started = tokio::time::Instant::now();

        let response = body_read_router(axum::routing::post(|| async {}))
            .oneshot(request)
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::REQUEST_TIMEOUT);
        assert_eq!(started.elapsed().as_secs(), 30);
    }

    #[tokio::test]
    async fn should_answer_a_failed_body_read_with_a_json_error() {
        use tower::ServiceExt;

        let body = axum::body::Body::from_stream(futures::stream::iter([Err::<Vec<u8>, _>(std::io::Error::other(
            "connection lost",
        ))]));
        let request = axum::http::Request::builder()
            .method("POST")
            .uri("/p")
            .body(body)
            .unwrap();

        let response = body_read_router(axum::routing::post(|| async {}))
            .oneshot(request)
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response.headers()["content-type"], "application/json");
        let body = axum::body::to_bytes(response.into_body(), 1024).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["message"], "Failed to read request body");
    }

    #[tokio::test(start_paused = true)]
    async fn should_leave_the_handler_unbounded_once_the_body_is_read() {
        use tower::ServiceExt;

        let handler = axum::routing::post(|body: String| async move {
            tokio::time::sleep(Duration::from_secs(3600)).await;
            body
        });
        let request = axum::http::Request::builder()
            .method("POST")
            .uri("/p")
            .body(axum::body::Body::from("payload"))
            .unwrap();

        let response = body_read_router(handler).oneshot(request).await.unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 64).await.unwrap();
        assert_eq!(&body[..], b"payload");
    }

    #[test]
    fn should_take_request_bounds_from_the_server_config_with_zero_removing_a_limit() {
        let unset = RequestBounds::default();
        assert_eq!(unset.request_timeout, Some(Duration::from_secs(300)));
        assert_eq!(unset.max_inputs, Some(64));
        assert_eq!(unset.max_queued_job_bytes, Some(1024 * 1024 * 1024));

        let set = RequestBounds::from_server(&ServerConfig {
            request_timeout_secs: 30,
            max_inputs_per_request: 16,
            max_queued_job_bytes: 0,
            ..ServerConfig::default()
        });
        assert_eq!(set.request_timeout, Some(Duration::from_secs(30)));
        assert_eq!(set.max_inputs, Some(16));
        assert_eq!(set.max_queued_job_bytes, None);

        let removed = RequestBounds::from_server(&ServerConfig {
            request_timeout_secs: 0,
            max_inputs_per_request: 0,
            ..ServerConfig::default()
        });
        assert_eq!(removed.request_timeout, None);
        assert_eq!(removed.max_inputs, None);
    }
}

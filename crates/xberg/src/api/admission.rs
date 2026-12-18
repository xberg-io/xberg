//! Request admission: the slot a request holds under `XBERG_MAX_CONCURRENT_REQUESTS`.

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use axum::response::IntoResponse;

/// Deadline, in seconds, for one extraction request, including its wait for a slot.
const REQUEST_TIMEOUT_ENV: &str = "XBERG_REQUEST_TIMEOUT_SECS";
/// Most inputs one extraction request may carry.
const MAX_INPUTS_ENV: &str = "XBERG_MAX_INPUTS_PER_REQUEST";
/// Byte budget for the inputs of pending and running async jobs.
const MAX_QUEUED_JOB_BYTES_ENV: &str = "XBERG_MAX_QUEUED_JOB_BYTES";
const DEFAULT_MAX_QUEUED_JOB_BYTES: usize = 1024 * 1024 * 1024;

/// Operator limits on what one request, or the async queue, may hold. `None` is unlimited.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RequestBounds {
    pub(crate) request_timeout: Option<Duration>,
    pub(crate) max_inputs: Option<usize>,
    pub(crate) max_queued_job_bytes: Option<usize>,
}

impl Default for RequestBounds {
    fn default() -> Self {
        Self {
            request_timeout: None,
            max_inputs: None,
            max_queued_job_bytes: Some(DEFAULT_MAX_QUEUED_JOB_BYTES),
        }
    }
}

impl RequestBounds {
    pub(crate) fn from_env() -> Self {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// An unset or unparsable variable keeps the default; `0` removes the limit.
    fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Self {
        let read = |name: &str, default: Option<usize>| match lookup(name) {
            Some(value) => match value.trim().parse::<usize>() {
                Ok(limit) => (limit > 0).then_some(limit),
                Err(_) => {
                    tracing::warn!("{name}={value:?} is not a valid usize; using the default");
                    default
                }
            },
            None => default,
        };
        let defaults = Self::default();
        Self {
            request_timeout: read(REQUEST_TIMEOUT_ENV, None).map(|secs| Duration::from_secs(secs as u64)),
            max_inputs: read(MAX_INPUTS_ENV, defaults.max_inputs),
            max_queued_job_bytes: read(MAX_QUEUED_JOB_BYTES_ENV, defaults.max_queued_job_bytes),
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

/// A request's slot under `XBERG_MAX_CONCURRENT_REQUESTS`, shared through the request extensions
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
/// A request still queued at the deadline is shed with 503 before its body is read. One still
/// running is answered with 504 and its handler future is dropped, which cancels the extraction;
/// the slot stays taken until that work stops (see [`run_holding_admission`]).
pub(super) async fn admit(
    axum::extract::State(admission): axum::extract::State<Admission>,
    mut request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let deadline = admission
        .timeout
        .and_then(|timeout| tokio::time::Instant::now().checked_add(timeout));
    if let Some(slots) = admission.slots {
        let Ok(acquired) = before(deadline, slots.acquire_owned()).await else {
            return rejection(StatusCode::SERVICE_UNAVAILABLE, "server is busy; try again later");
        };
        // The router never closes the semaphore; a closed one means no limit applies.
        if let Ok(permit) = acquired {
            request.extensions_mut().insert(AdmissionPermit(Arc::new(permit)));
        }
    }
    if let Some(max_inputs) = admission.max_inputs {
        request.extensions_mut().insert(MaxInputs(max_inputs));
    }
    match before(deadline, next.run(request)).await {
        Ok(response) => response,
        Err(_elapsed) => rejection(StatusCode::GATEWAY_TIMEOUT, "request exceeded its deadline"),
    }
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

fn rejection(status: StatusCode, message: &str) -> axum::response::Response {
    super::error::ApiError::new(status, crate::error::XbergError::Other(message.into())).into_response()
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
                let mut config = crate::ExtractionConfig {
                    cancel_token: Some(token.clone()),
                    ..Default::default()
                };
                async move {
                    let _cancel_on_drop = crate::cancellation::CancelOnDrop::install(&mut config);
                    let installed = config.cancel_token.clone().expect("token installed");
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

    #[test]
    fn should_read_request_bounds_with_zero_removing_a_limit() {
        let unset = RequestBounds::from_lookup(|_| None);
        assert_eq!(unset.request_timeout, None);
        assert_eq!(unset.max_inputs, None);
        assert_eq!(unset.max_queued_job_bytes, Some(1024 * 1024 * 1024));

        let set = RequestBounds::from_lookup(|name| {
            Some(match name {
                "XBERG_REQUEST_TIMEOUT_SECS" => "30".into(),
                "XBERG_MAX_INPUTS_PER_REQUEST" => "16".into(),
                _ => "0".into(),
            })
        });
        assert_eq!(set.request_timeout, Some(Duration::from_secs(30)));
        assert_eq!(set.max_inputs, Some(16));
        assert_eq!(set.max_queued_job_bytes, None);

        let invalid = RequestBounds::from_lookup(|_| Some("many".into()));
        assert_eq!(invalid.max_queued_job_bytes, Some(1024 * 1024 * 1024));
    }
}

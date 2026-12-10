//! Request admission: the slot a request holds under `XBERG_MAX_CONCURRENT_REQUESTS`.

use std::sync::Arc;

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

pub(super) async fn admit(
    axum::extract::State(slots): axum::extract::State<Arc<tokio::sync::Semaphore>>,
    mut request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    // The router never closes the semaphore; a closed one means no limit applies.
    if let Ok(permit) = slots.acquire_owned().await {
        request.extensions_mut().insert(AdmissionPermit(Arc::new(permit)));
    }
    next.run(request).await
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
                Arc::new(tokio::sync::Semaphore::new(1)),
                admit,
            ));

        let response = router
            .oneshot(Request::builder().uri("/p").body(Body::empty()).unwrap())
            .await
            .unwrap();
        let body = axum::body::to_bytes(response.into_body(), 64).await.unwrap();
        assert_eq!(&body[..], b"permit");
    }
}

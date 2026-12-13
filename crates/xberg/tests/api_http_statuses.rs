#![cfg(all(feature = "api", feature = "tokio-runtime"))]

use std::time::Duration;

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use tower::ServiceExt;

use xberg::{
    ExtractInput, ExtractedDocument, ExtractionConfig, XbergError,
    plugins::{DocumentExtractor, Plugin, register_document_extractor, unregister_document_extractor},
};

const MIME: &str = "text/plain";
const PLUGIN_NAME: &str = "http-status-test";
const DEADLINE: Duration = Duration::from_secs(10);

struct FailingExtractor;

impl Plugin for FailingExtractor {
    fn name(&self) -> &str {
        PLUGIN_NAME
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
impl DocumentExtractor for FailingExtractor {
    async fn extract(&self, _input: ExtractInput, _config: &ExtractionConfig) -> xberg::Result<ExtractedDocument> {
        Err(XbergError::Timeout {
            elapsed_ms: 2,
            limit_ms: 1,
        })
    }

    fn supported_mime_types(&self) -> &[&str] {
        &[MIME]
    }

    fn priority(&self) -> i32 {
        100
    }
}

struct Registered;

impl Drop for Registered {
    fn drop(&mut self) {
        unregister_document_extractor(PLUGIN_NAME).expect("test extractor unregistered");
    }
}

fn create_router() -> Router {
    xberg::api::create_router_with_auth(
        ExtractionConfig {
            use_cache: false,
            ..Default::default()
        },
        xberg::api::ApiSizeLimits::default(),
        xberg::api::ApiAuth::new(None, false),
    )
}

async fn json_body(response: axum::response::Response) -> serde_json::Value {
    let bytes = to_bytes(response.into_body(), usize::MAX).await.expect("response body");
    serde_json::from_slice(&bytes).expect("response JSON")
}

fn post(path: &str) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({"inputs": [{"text": "body", "mime_type": MIME}]}).to_string(),
        ))
        .expect("valid request")
}

#[tokio::test]
async fn failed_async_job_still_returns_200_with_the_error_recorded() {
    register_document_extractor(std::sync::Arc::new(FailingExtractor)).expect("test extractor registered");
    let _registration = Registered;
    let app = create_router();

    tokio::time::timeout(DEADLINE, async {
        let response = app.clone().oneshot(post("/extract-async")).await.expect("submitted");
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        let job_id = json_body(response).await["job_id"].as_str().expect("job id").to_owned();

        loop {
            let poll = Request::builder()
                .uri(format!("/jobs/{job_id}"))
                .body(Body::empty())
                .expect("valid poll");
            let response = app.clone().oneshot(poll).await.expect("polled");
            assert_eq!(
                response.status(),
                StatusCode::OK,
                "a job record is always read with 200"
            );
            let status = json_body(response).await;
            if matches!(status["state"].as_str(), Some("pending" | "running")) {
                tokio::task::yield_now().await;
                continue;
            }
            let errors = status["result"]["errors"]
                .as_array()
                .expect("errors recorded in the job record");
            assert_eq!(errors.len(), 1, "exactly the one failed input: {status}");
            assert_eq!(
                errors[0]["error_type"], "timeout",
                "the FailingExtractor timeout is recorded: {status}"
            );
            break;
        }
    })
    .await
    .expect("job must reach a terminal state within the deadline");
}

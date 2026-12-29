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
    xberg::api::router(
        ExtractionConfig {
            use_cache: false,
            ..Default::default()
        },
        xberg::ServerConfig::default(),
    )
    .expect("valid server configuration")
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
        let response = app.clone().oneshot(post("/v2/extract-async")).await.expect("submitted");
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        let job_id = json_body(response).await["job_id"].as_str().expect("job id").to_owned();

        loop {
            let poll = Request::builder()
                .uri(format!("/v2/jobs/{job_id}"))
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

#[cfg(feature = "url-ingestion")]
#[tokio::test]
async fn extract_keeps_a_failed_url_as_a_typed_error_beside_successful_text() {
    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/missing.txt"))
        .respond_with(ResponseTemplate::new(404))
        .expect(1..)
        .mount(&server)
        .await;

    let mut operator = ExtractionConfig {
        use_cache: false,
        ..Default::default()
    };
    operator.url.mode = xberg::UrlExtractionMode::Document;
    operator.url.crawl = crawlberg::CrawlConfig::builder()
        .allow_private_networks(true)
        .respect_robots_txt(false)
        .build();
    operator.url.crawl.download_documents = true;

    let request = Request::builder()
        .method("POST")
        .uri("/v2/extract")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "inputs": [
                    {"uri": format!("{}/missing.txt", server.uri())},
                    {"text": "Observatory notes", "mime_type": "text/asciidoc"}
                ]
            })
            .to_string(),
        ))
        .unwrap();

    let app = xberg::api::router(operator, xberg::ServerConfig::default()).expect("valid server configuration");
    let response = tokio::time::timeout(DEADLINE, app.oneshot(request))
        .await
        .expect("local batch completed before its test deadline")
        .expect("batch response");
    assert_eq!(response.status(), StatusCode::OK);

    let body = json_body(response).await;
    let results = body["results"].as_array().expect("batch results");
    let errors = body["errors"].as_array().expect("per-input errors");
    assert_eq!(results.len(), 1);
    assert!(results[0]["content"].as_str().unwrap().contains("Observatory notes"));
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0]["index"], 0);
    assert_eq!(errors[0]["code"], 1023);
    assert_eq!(errors[0]["error_type"], "network");
}

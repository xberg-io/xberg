//! Integration tests for the OpenWebUI compatibility endpoints.

#![cfg(feature = "api-compat")]

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use tower::ServiceExt;

use xberg::{
    ExtractionConfig,
    api::{DoclingCompatResponse, OpenWebDocumentResponse},
};

/// Test successful extraction via the external engine endpoint.
#[tokio::test]
async fn test_openweb_process_text_file() {
    let app = create_router(ExtractionConfig::default());

    let response = app
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/process")
                .header("content-type", "text/plain")
                .header("X-Filename", "hello.txt")
                .body(Body::from("Hello, world!"))
                .expect("Failed to create HTTP request body"),
        )
        .await
        .expect("Failed to send HTTP request");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read HTTP response body");
    let doc: OpenWebDocumentResponse = serde_json::from_slice(&body).expect("Failed to deserialize JSON response");

    assert!(
        doc.page_content.contains("Hello, world"),
        "Expected extracted text to contain 'Hello, world', got: {}",
        doc.page_content
    );
    assert_eq!(doc.metadata.source, "hello.txt");
}

/// Test that a URL-encoded filename in X-Filename is decoded correctly.
#[tokio::test]
async fn test_openweb_process_url_encoded_filename() {
    let app = create_router(ExtractionConfig::default());

    let response = app
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/process")
                .header("content-type", "text/plain")
                .header("X-Filename", "my%20document%20%281%29.txt")
                .body(Body::from("content"))
                .expect("Failed to create HTTP request body"),
        )
        .await
        .expect("Failed to send HTTP request");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read HTTP response body");
    let doc: OpenWebDocumentResponse = serde_json::from_slice(&body).expect("Failed to deserialize JSON response");

    assert_eq!(doc.metadata.source, "my document (1).txt");
}

/// Test that the external endpoint returns 400 on empty body.
#[tokio::test]
async fn test_openweb_process_empty_body_returns_400() {
    let app = create_router(ExtractionConfig::default());

    let response = app
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/process")
                .header("content-type", "text/plain")
                .body(Body::empty())
                .expect("Failed to create HTTP request body"),
        )
        .await
        .expect("Failed to send HTTP request");

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

/// Test fallback when no X-Filename header is provided.
#[tokio::test]
async fn test_openweb_process_missing_filename_defaults_to_unknown() {
    let app = create_router(ExtractionConfig::default());

    let response = app
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/process")
                .header("content-type", "text/plain")
                .body(Body::from("some text"))
                .expect("Failed to create HTTP request body"),
        )
        .await
        .expect("Failed to send HTTP request");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read HTTP response body");
    let doc: OpenWebDocumentResponse = serde_json::from_slice(&body).expect("Failed to deserialize JSON response");

    assert_eq!(doc.metadata.source, "unknown");
}

/// Test MIME type detection from filename when Content-Type is octet-stream.
#[tokio::test]
async fn test_openweb_process_octet_stream_detects_mime_from_filename() {
    let app = create_router(ExtractionConfig::default());

    let response = app
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/process")
                .header("content-type", "application/octet-stream")
                .header("X-Filename", "readme.txt")
                .body(Body::from("Plain text content"))
                .expect("Failed to create HTTP request body"),
        )
        .await
        .expect("Failed to send HTTP request");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read HTTP response body");
    let doc: OpenWebDocumentResponse = serde_json::from_slice(&body).expect("Failed to deserialize JSON response");

    assert!(doc.page_content.contains("Plain text content"));
}

/// Test successful extraction via the docling-compatible endpoint.
#[tokio::test]
async fn test_openweb_docling_text_file() {
    let app = create_router(ExtractionConfig::default());

    let boundary = "----boundary";
    let body_content = format!(
        "--{boundary}\r\n\
         Content-Disposition: form-data; name=\"files\"; filename=\"test.txt\"\r\n\
         Content-Type: text/plain\r\n\
         \r\n\
         Hello from docling!\r\n\
         --{boundary}--\r\n"
    );

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/convert/file")
                .header("content-type", format!("multipart/form-data; boundary={}", boundary))
                .body(Body::from(body_content))
                .expect("Failed to create HTTP request body"),
        )
        .await
        .expect("Failed to send HTTP request");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read HTTP response body");
    let resp: DoclingCompatResponse = serde_json::from_slice(&body).expect("Failed to deserialize JSON response");

    assert_eq!(resp.status, "success");
    assert!(
        resp.document.md_content.contains("Hello from docling"),
        "Expected md_content to contain 'Hello from docling', got: {}",
        resp.document.md_content
    );
}

/// Test that the docling endpoint returns 400 when no files field is provided.
#[tokio::test]
async fn test_openweb_docling_no_file_returns_400() {
    let app = create_router(ExtractionConfig::default());

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/convert/file")
                .header("content-type", "multipart/form-data; boundary=testboundary")
                .body(Body::from("--testboundary--\r\n"))
                .expect("Failed to create HTTP request body"),
        )
        .await
        .expect("Failed to send HTTP request");

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

/// Test that the docling endpoint detects MIME from filename when Content-Type is octet-stream.
#[tokio::test]
async fn test_openweb_docling_octet_stream_detects_mime() {
    let app = create_router(ExtractionConfig::default());

    let boundary = "----boundary";
    let body_content = format!(
        "--{boundary}\r\n\
         Content-Disposition: form-data; name=\"files\"; filename=\"data.txt\"\r\n\
         Content-Type: application/octet-stream\r\n\
         \r\n\
         Some plain text\r\n\
         --{boundary}--\r\n"
    );

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/convert/file")
                .header("content-type", format!("multipart/form-data; boundary={}", boundary))
                .body(Body::from(body_content))
                .expect("Failed to create HTTP request body"),
        )
        .await
        .expect("Failed to send HTTP request");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read HTTP response body");
    let resp: DoclingCompatResponse = serde_json::from_slice(&body).expect("Failed to deserialize JSON response");

    assert_eq!(resp.status, "success");
    assert!(resp.document.md_content.contains("Some plain text"));
}

/// Test that the response JSON structure matches what OpenWebUI expects.
#[tokio::test]
async fn test_openweb_docling_response_structure() {
    let app = create_router(ExtractionConfig::default());

    let boundary = "----boundary";
    let body_content = format!(
        "--{boundary}\r\n\
         Content-Disposition: form-data; name=\"files\"; filename=\"test.txt\"\r\n\
         Content-Type: text/plain\r\n\
         \r\n\
         content\r\n\
         --{boundary}--\r\n"
    );

    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/convert/file")
                .header("content-type", format!("multipart/form-data; boundary={}", boundary))
                .body(Body::from(body_content))
                .expect("Failed to create HTTP request body"),
        )
        .await
        .expect("Failed to send HTTP request");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read HTTP response body");
    let json: serde_json::Value = serde_json::from_slice(&body).expect("Failed to deserialize JSON response");

    assert!(json["document"].is_object(), "Expected 'document' object");
    assert!(
        json["document"]["md_content"].is_string(),
        "Expected 'document.md_content' string"
    );
    assert!(json["status"].is_string(), "Expected 'status' string");
}

/// Fixture extractor + guard used to prove that the OpenWebUI-compatible
/// routes honor a caller-configured `extraction_timeout_secs` rather than a
/// hardcoded default. See #1273.
mod slow_fixture_extractor {
    use async_trait::async_trait;
    use std::sync::Arc;
    use xberg::plugins::{DocumentExtractor, Plugin};
    use xberg::{ExtractInput, ExtractedDocument, ExtractionConfig, Result};

    /// Must be a MIME type that `validate_mime_type` actually accepts. This was a made-up
    /// `image/*` subtype until f58a0666a8 removed the `image/` prefix short-circuit, after
    /// which the request was rejected before ever reaching extraction and the timeout under
    /// test could not be exercised. `text/prs.fallenstein.rst` is a real supported type that
    /// no other test in this file posts, so the fixture's `priority = i32::MAX` shadows the
    /// built-in extractor only for the duration of this `#[serial]` test, and `FixtureGuard`
    /// unregisters it on drop. ~keep
    pub(crate) const SLOW_FIXTURE_MIME: &str = "text/prs.fallenstein.rst";
    const SLOW_FIXTURE_NAME: &str = "router-test-slow-fixture-1273";

    /// Never finishes, so only the router's enforced timeout can end a request: the
    /// response depends on which limit fired, not on how fast the machine is.
    struct SlowFixtureExtractor;

    impl Plugin for SlowFixtureExtractor {
        fn name(&self) -> &str {
            SLOW_FIXTURE_NAME
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> Result<()> {
            Ok(())
        }
    }

    #[async_trait]
    impl DocumentExtractor for SlowFixtureExtractor {
        async fn extract(&self, _input: ExtractInput, _config: &ExtractionConfig) -> Result<ExtractedDocument> {
            std::future::pending::<()>().await;
            // `ExtractedDocument` has crate-private fields, so it cannot be built with
            // struct-literal `..Default::default()` from outside `xberg`. Start from
            // `Default::default()` and mutate the public fields instead. ~keep
            let mut document = ExtractedDocument::default();
            document.content = "slow fixture output".to_string();
            document.mime_type = SLOW_FIXTURE_MIME.into();
            Ok(document)
        }

        fn supported_mime_types(&self) -> &[&str] {
            &[SLOW_FIXTURE_MIME]
        }

        fn priority(&self) -> i32 {
            i32::MAX
        }
    }

    const FAILING_FIXTURE_NAME: &str = "router-test-failing-fixture-4282";

    /// Fails every extraction with the error it was built with.
    struct FailingFixtureExtractor(fn() -> xberg::XbergError);

    impl Plugin for FailingFixtureExtractor {
        fn name(&self) -> &str {
            FAILING_FIXTURE_NAME
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> Result<()> {
            Ok(())
        }
    }

    #[async_trait]
    impl DocumentExtractor for FailingFixtureExtractor {
        async fn extract(&self, _input: ExtractInput, _config: &ExtractionConfig) -> Result<ExtractedDocument> {
            Err((self.0)())
        }

        fn supported_mime_types(&self) -> &[&str] {
            &[SLOW_FIXTURE_MIME]
        }

        fn priority(&self) -> i32 {
            i32::MAX
        }
    }

    /// Unregisters the failing fixture on drop, like [`FixtureGuard`].
    pub(crate) struct FailingFixtureGuard;

    impl FailingFixtureGuard {
        pub(crate) fn register(error: fn() -> xberg::XbergError) -> Self {
            xberg::plugins::register_document_extractor(Arc::new(FailingFixtureExtractor(error)))
                .expect("failing fixture extractor registration must succeed");
            Self
        }
    }

    impl Drop for FailingFixtureGuard {
        fn drop(&mut self) {
            let _ = xberg::plugins::unregister_document_extractor(FAILING_FIXTURE_NAME);
        }
    }

    /// RAII guard that unregisters the fixture extractor even if an assertion
    /// panics, so a failing test run can't leak global registry state into
    /// tests that follow it.
    pub(crate) struct FixtureGuard;

    impl FixtureGuard {
        pub(crate) fn register() -> Self {
            xberg::plugins::register_document_extractor(Arc::new(SlowFixtureExtractor))
                .expect("slow fixture extractor registration must succeed");
            Self
        }
    }

    impl Drop for FixtureGuard {
        fn drop(&mut self) {
            let _ = xberg::plugins::unregister_document_extractor(SLOW_FIXTURE_NAME);
        }
    }
}

/// Regression test for #1273: `xberg serve`'s OpenWebUI-compatible routes
/// returned HTTP 500 after ~60s on large/slow (VLM) documents because the
/// hard `extraction_timeout_secs` default fired regardless of what a
/// deployment configured. This proves `router` threads a
/// caller-supplied `extraction_timeout_secs` all the way through to the
/// timeout actually enforced around extraction on the `/process` route — not
/// a hardcoded default — by configuring a timeout (1s) far below both the
/// pre-fix (60s) and post-fix (600s) hard defaults. The mock extractor never
/// finishes, so the request can only end by a timeout, and the error message
/// names the limit that fired: it must be the configured 1000 ms. A router that
/// enforced any other value, default or not, reports a different limit or
/// runs into the test's failsafe.
#[serial_test::serial]
#[tokio::test]
async fn test_openweb_process_honors_configured_extraction_timeout_not_hard_default() {
    use slow_fixture_extractor::{FixtureGuard, SLOW_FIXTURE_MIME};

    // Far above the configured 1s and below the 60s and 600s defaults, so a router stuck on a
    // default fails here instead of hanging the suite.
    const FAILSAFE: std::time::Duration = std::time::Duration::from_secs(30);

    let _guard = FixtureGuard::register();

    let config = ExtractionConfig {
        extraction_timeout_secs: 1,
        ..ExtractionConfig::default()
    };
    let app = create_router(config);

    let request = app.oneshot(
        Request::builder()
            .method("PUT")
            .uri("/process")
            .header("content-type", SLOW_FIXTURE_MIME)
            .header("X-Filename", "slow.bin")
            .body(Body::from(vec![0u8; 16]))
            .expect("Failed to create HTTP request body"),
    );
    let response = tokio::time::timeout(FAILSAFE, request)
        .await
        .expect("no timeout fired within the failsafe: the configured 1s limit was not enforced")
        .expect("Failed to send HTTP request");

    assert_eq!(
        response.status(),
        StatusCode::GATEWAY_TIMEOUT,
        "a 1s configured extraction_timeout_secs must end the never-finishing extraction"
    );

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read HTTP response body");
    let json: serde_json::Value = serde_json::from_slice(&body).expect("Failed to deserialize JSON response");
    assert_eq!(json["code"], "timeout");
    let message = json["message"].as_str().expect("the error carries a message");
    assert!(
        message.contains("(limit: 1000ms)"),
        "the limit that fired must be the configured 1s: {message}"
    );
}

/// A security-limit refusal from an extractor reaches `PUT /process` as 422, not 500.
#[serial_test::serial]
#[tokio::test]
async fn test_openweb_process_maps_a_security_refusal_to_422() {
    use slow_fixture_extractor::{FailingFixtureGuard, SLOW_FIXTURE_MIME};

    let _guard = FailingFixtureGuard::register(|| xberg::XbergError::security("zip bomb"));
    let app = create_router(ExtractionConfig::default());

    let response = app
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/process")
                .header("content-type", SLOW_FIXTURE_MIME)
                .header("X-Filename", "refused.bin")
                .body(Body::from(vec![0u8; 16]))
                .expect("Failed to create HTTP request body"),
        )
        .await
        .expect("Failed to send HTTP request");

    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read HTTP response body");
    let json: serde_json::Value = serde_json::from_slice(&body).expect("Failed to deserialize JSON response");
    assert_eq!(json["code"], "security");
}

/// A missing optional dependency reaches `POST /v1/convert/file` as 501, not 500.
#[serial_test::serial]
#[tokio::test]
async fn test_openweb_docling_maps_a_missing_dependency_to_501() {
    use slow_fixture_extractor::{FailingFixtureGuard, SLOW_FIXTURE_MIME};

    let _guard = FailingFixtureGuard::register(|| xberg::XbergError::MissingDependency("tesseract".to_string()));
    let app = create_router(ExtractionConfig::default());

    let boundary = "----boundary";
    let body_content = format!(
        "--{boundary}\r\n\
         Content-Disposition: form-data; name=\"files\"; filename=\"refused.bin\"\r\n\
         Content-Type: {SLOW_FIXTURE_MIME}\r\n\
         \r\n\
         body\r\n\
         --{boundary}--\r\n"
    );
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/convert/file")
                .header("content-type", format!("multipart/form-data; boundary={boundary}"))
                .body(Body::from(body_content))
                .expect("Failed to create HTTP request body"),
        )
        .await
        .expect("Failed to send HTTP request");

    assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read HTTP response body");
    let json: serde_json::Value = serde_json::from_slice(&body).expect("Failed to deserialize JSON response");
    assert_eq!(json["code"], "missing_dependency");
}

/// Test that the external engine response structure matches what OpenWebUI expects.
#[tokio::test]
async fn test_openweb_process_response_structure() {
    let app = create_router(ExtractionConfig::default());

    let response = app
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/process")
                .header("content-type", "text/plain")
                .header("X-Filename", "test.txt")
                .body(Body::from("content"))
                .expect("Failed to create HTTP request body"),
        )
        .await
        .expect("Failed to send HTTP request");

    assert_eq!(response.status(), StatusCode::OK);

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read HTTP response body");
    let json: serde_json::Value = serde_json::from_slice(&body).expect("Failed to deserialize JSON response");

    assert!(json["page_content"].is_string(), "Expected 'page_content' string");
    assert!(json["metadata"].is_object(), "Expected 'metadata' object");
    assert!(
        json["metadata"]["source"].is_string(),
        "Expected 'metadata.source' string"
    );
}

fn docling_async_body_with(
    boundary: &str,
    filename: &str,
    content_type: &str,
    content: &str,
    extra_fields: &[(&str, &str)],
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"files\"; filename=\"{filename}\"\r\nContent-Type: {content_type}\r\n\r\n{content}\r\n"
        )
        .as_bytes(),
    );
    for (name, value) in extra_fields {
        body.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes(),
        );
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    body
}

fn docling_async_body(boundary: &str, extra_fields: &[(&str, &str)]) -> Vec<u8> {
    docling_async_body_with(
        boundary,
        "async.txt",
        "text/plain",
        "Hello from async docling!",
        extra_fields,
    )
}

fn docling_async_post_request_with(boundary: &str, filename: &str, content_type: &str, content: &str) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri("/v1/convert/file/async")
        .header("content-type", format!("multipart/form-data; boundary={boundary}"))
        .body(Body::from(docling_async_body_with(
            boundary,
            filename,
            content_type,
            content,
            &[],
        )))
        .expect("Failed to create HTTP request body")
}

fn docling_async_post_request(boundary: &str, extra_fields: &[(&str, &str)]) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri("/v1/convert/file/async")
        .header("content-type", format!("multipart/form-data; boundary={boundary}"))
        .body(Body::from(docling_async_body(boundary, extra_fields)))
        .expect("Failed to create HTTP request body")
}

async fn get_with_optional_header(
    app: &axum::Router,
    uri: &str,
    header: Option<(&str, &str)>,
) -> axum::response::Response {
    let mut request = Request::builder().uri(uri);
    if let Some((name, value)) = header {
        request = request.header(name, value);
    }
    app.clone()
        .oneshot(request.body(Body::empty()).expect("Failed to create HTTP request body"))
        .await
        .expect("Failed to send HTTP request")
}

async fn wait_for_docling_task(app: &axum::Router, task_id: &str, header: Option<(&str, &str)>) -> serde_json::Value {
    for _ in 0..1000 {
        let response = get_with_optional_header(app, &format!("/v1/status/poll/{task_id}"), header).await;
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("Failed to read HTTP response body");
        let json: serde_json::Value = serde_json::from_slice(&bytes).expect("Failed to deserialize JSON response");
        assert_eq!(json["task_id"], task_id);
        match json["task_status"].as_str() {
            Some("pending" | "started") => tokio::time::sleep(std::time::Duration::from_millis(10)).await,
            Some(_) => return json,
            None => panic!("task_status missing from poll response: {json}"),
        }
    }
    panic!("task {task_id} did not finish within the poll window");
}

#[tokio::test]
async fn test_openweb_docling_async_flow_and_result_shape() {
    let app = create_router(ExtractionConfig::default());
    let boundary = "asyncboundary";
    let response = app
        .clone()
        .oneshot(docling_async_post_request(
            boundary,
            &[
                ("to_formats", "md"),
                ("image_export_mode", "placeholder"),
                ("md_page_break_placeholder", "\u{000c}"),
            ],
        ))
        .await
        .expect("Failed to send HTTP request");
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read HTTP response body");
    let accepted: serde_json::Value = serde_json::from_slice(&bytes).expect("Failed to deserialize JSON response");
    let task_id = accepted["task_id"]
        .as_str()
        .expect("async response must include task_id");
    assert!(!task_id.is_empty());
    assert_eq!(accepted["task_type"], "convert");
    assert_eq!(accepted["task_status"], "pending");

    let status = wait_for_docling_task(&app, task_id, None).await;
    assert_eq!(status["task_status"], "success");
    assert!(status.get("error_message").is_none());

    let response = get_with_optional_header(&app, &format!("/v1/result/{task_id}"), None).await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read HTTP response body");
    let result: serde_json::Value = serde_json::from_slice(&bytes).expect("Failed to deserialize JSON response");
    assert_eq!(result["status"], "success");
    assert!(result["document"].is_object());
    assert!(
        result["document"]["md_content"]
            .as_str()
            .expect("document.md_content must be a string")
            .contains("Hello from async docling")
    );
    let parsed: DoclingCompatResponse =
        serde_json::from_slice(&bytes).expect("result must deserialize as DoclingCompatResponse");
    assert_eq!(parsed.status, "success");
    assert!(parsed.document.md_content.contains("Hello from async docling"));
}

#[tokio::test]
async fn test_openweb_docling_async_unknown_task_returns_404() {
    let app = create_router(ExtractionConfig::default());
    for uri in ["/v1/status/poll/missing-task", "/v1/result/missing-task"] {
        let response = app
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .expect("Failed to send HTTP request");
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("Failed to read HTTP response body");
        let json: serde_json::Value = serde_json::from_slice(&bytes).expect("Failed to deserialize JSON response");
        assert_eq!(json["code"], "not_found", "{uri}");
    }
}

#[tokio::test]
async fn test_openweb_docling_async_requires_and_accepts_x_api_key() {
    const TOKEN: &str = "s3cret-token";
    let server = xberg::ServerConfig {
        api_token: Some(TOKEN.to_string()),
        ..Default::default()
    };
    let app = xberg::api::router(ExtractionConfig::default(), server).expect("valid server configuration");
    let boundary = "authedboundary";

    let unauthenticated = app
        .clone()
        .oneshot(docling_async_post_request(boundary, &[]))
        .await
        .expect("Failed to send HTTP request");
    assert_eq!(unauthenticated.status(), StatusCode::UNAUTHORIZED);

    let wrong_key = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/convert/file/async")
                .header("content-type", format!("multipart/form-data; boundary={boundary}"))
                .header("X-Api-Key", "wrong")
                .body(Body::from(docling_async_body(boundary, &[])))
                .unwrap(),
        )
        .await
        .expect("Failed to send HTTP request");
    assert_eq!(wrong_key.status(), StatusCode::UNAUTHORIZED);

    let accepted = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/convert/file/async")
                .header("content-type", format!("multipart/form-data; boundary={boundary}"))
                .header("X-Api-Key", TOKEN)
                .body(Body::from(docling_async_body(boundary, &[])))
                .unwrap(),
        )
        .await
        .expect("Failed to send HTTP request");
    assert_eq!(accepted.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(accepted.into_body(), usize::MAX)
        .await
        .expect("Failed to read HTTP response body");
    let json: serde_json::Value = serde_json::from_slice(&bytes).expect("Failed to deserialize JSON response");
    let task_id = json["task_id"].as_str().expect("task_id").to_string();

    let poll_without_key = get_with_optional_header(&app, &format!("/v1/status/poll/{task_id}"), None).await;
    assert_eq!(poll_without_key.status(), StatusCode::UNAUTHORIZED);
    let status = wait_for_docling_task(&app, &task_id, Some(("X-Api-Key", TOKEN))).await;
    assert_eq!(status["task_status"], "success");

    let result = get_with_optional_header(&app, &format!("/v1/result/{task_id}"), Some(("X-Api-Key", TOKEN))).await;
    assert_eq!(result.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(result.into_body(), usize::MAX)
        .await
        .expect("Failed to read HTTP response body");
    let result: serde_json::Value = serde_json::from_slice(&bytes).expect("Failed to deserialize JSON response");
    assert_eq!(result["status"], "success");
    assert!(
        result["document"]["md_content"]
            .as_str()
            .expect("md_content")
            .contains("Hello from async docling")
    );
}

#[serial_test::serial]
#[tokio::test]
async fn test_openweb_docling_async_failed_task_status_and_result() {
    use slow_fixture_extractor::{FailingFixtureGuard, SLOW_FIXTURE_MIME};

    let _guard = FailingFixtureGuard::register(|| xberg::XbergError::parsing("cannot parse input"));
    let app = create_router(ExtractionConfig::default());
    let boundary = "failedboundary";
    let response = app
        .clone()
        .oneshot(docling_async_post_request_with(
            boundary,
            "bad.bin",
            SLOW_FIXTURE_MIME,
            "body",
        ))
        .await
        .expect("Failed to send HTTP request");
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read HTTP response body");
    let accepted: serde_json::Value = serde_json::from_slice(&bytes).expect("Failed to deserialize JSON response");
    let task_id = accepted["task_id"].as_str().expect("task_id").to_string();

    let status = wait_for_docling_task(&app, &task_id, None).await;
    assert_eq!(status["task_status"], "failure");
    assert!(
        status["error_message"]
            .as_str()
            .is_some_and(|message| message.contains("cannot parse input")),
        "failure status must carry the extraction error: {status}"
    );

    let response = get_with_optional_header(&app, &format!("/v1/result/{task_id}"), None).await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read HTTP response body");
    let result: serde_json::Value = serde_json::from_slice(&bytes).expect("Failed to deserialize JSON response");
    assert_eq!(result["status"], "failure");
    assert_eq!(result["document"]["md_content"], "");
    assert!(
        result["errors"][0]["error_message"]
            .as_str()
            .is_some_and(|message| message.contains("cannot parse input")),
        "failure result must carry errors: {result}"
    );
    let parsed: DoclingCompatResponse =
        serde_json::from_slice(&bytes).expect("failed result must deserialize as DoclingCompatResponse");
    assert_eq!(parsed.status, "failure");
    assert_eq!(parsed.errors.len(), 1);
    assert!(parsed.errors[0].error_message.contains("cannot parse input"));
}

#[serial_test::serial]
#[tokio::test]
async fn test_openweb_docling_async_cancelled_task_status_and_result() {
    use slow_fixture_extractor::{FixtureGuard, SLOW_FIXTURE_MIME};

    let _guard = FixtureGuard::register();
    let app = create_router(ExtractionConfig::default());
    let boundary = "cancelledboundary";
    let response = app
        .clone()
        .oneshot(docling_async_post_request_with(
            boundary,
            "slow.bin",
            SLOW_FIXTURE_MIME,
            "slow body",
        ))
        .await
        .expect("Failed to send HTTP request");
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read HTTP response body");
    let accepted: serde_json::Value = serde_json::from_slice(&bytes).expect("Failed to deserialize JSON response");
    let task_id = accepted["task_id"].as_str().expect("task_id").to_string();

    let cancel = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/v2/jobs/{task_id}"))
                .body(Body::empty())
                .expect("valid cancel request"),
        )
        .await
        .expect("Failed to send HTTP request");
    assert_eq!(cancel.status(), StatusCode::OK);

    let status = wait_for_docling_task(&app, &task_id, None).await;
    assert_eq!(status["task_status"], "failure");
    assert_eq!(status["error_message"], "conversion was cancelled");

    let response = get_with_optional_header(&app, &format!("/v1/result/{task_id}"), None).await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read HTTP response body");
    let result: serde_json::Value = serde_json::from_slice(&bytes).expect("Failed to deserialize JSON response");
    assert_eq!(result["status"], "failure");
    assert_eq!(result["document"]["md_content"], "");
    assert_eq!(result["errors"][0]["error_message"], "conversion was cancelled");
}

#[serial_test::serial]
#[tokio::test]
async fn test_openweb_docling_async_timeout_fails_task() {
    use slow_fixture_extractor::{FixtureGuard, SLOW_FIXTURE_MIME};

    let _guard = FixtureGuard::register();
    let config = ExtractionConfig {
        extraction_timeout_secs: 1,
        ..ExtractionConfig::default()
    };
    let app = create_router(config);
    let boundary = "timeoutboundary";
    let response = app
        .clone()
        .oneshot(docling_async_post_request_with(
            boundary,
            "slow.bin",
            SLOW_FIXTURE_MIME,
            "slow body",
        ))
        .await
        .expect("Failed to send HTTP request");
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read HTTP response body");
    let accepted: serde_json::Value = serde_json::from_slice(&bytes).expect("Failed to deserialize JSON response");
    let task_id = accepted["task_id"].as_str().expect("task_id").to_string();

    let status = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        wait_for_docling_task(&app, &task_id, None),
    )
    .await
    .expect("the configured 1s timeout must fail the task within the failsafe");
    assert_eq!(status["task_status"], "failure");
    let message = status["error_message"]
        .as_str()
        .expect("timeout failure must carry a message");
    assert!(message.contains("timed out"), "unexpected timeout message: {message}");

    let response = get_with_optional_header(&app, &format!("/v1/result/{task_id}"), None).await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read HTTP response body");
    let result: serde_json::Value = serde_json::from_slice(&bytes).expect("Failed to deserialize JSON response");
    assert_eq!(result["status"], "failure");
    assert!(
        result["errors"][0]["error_message"]
            .as_str()
            .is_some_and(|message| message.contains("timed out")),
        "timeout result must carry the timeout error: {result}"
    );
}

mod docling_async_limits {
    use super::*;
    use slow_fixture_extractor::{FixtureGuard, SLOW_FIXTURE_MIME};
    use xberg_child_test::{child_test_root, run_child_test};

    const CHILD_ROOT: &str = "XBERG_TEST_DOCLING_ASYNC_LIMITS_CHILD";
    /// Mirrors `MAX_ACTIVE_JOBS` in `crates/xberg/src/api/jobs.rs`.
    const ACTIVE_JOB_LIMIT: usize = 100;

    #[test]
    fn byte_budget_returns_429() {
        run_child_test(
            "docling_async_limits::byte_budget_child",
            CHILD_ROOT,
            "byte_budget",
            |command| {
                command.env("XBERG_MAX_QUEUED_JOB_BYTES", "1");
            },
        );
    }

    #[tokio::test]
    #[ignore = "run in an isolated subprocess"]
    async fn byte_budget_child() {
        let Some(root) = child_test_root(CHILD_ROOT) else {
            return;
        };
        assert_eq!(root.as_os_str(), "byte_budget");

        let _guard = FixtureGuard::register();
        let mut server = xberg::ServerConfig::default();
        server.apply_env_overrides().expect("valid server environment");
        server.api_token = None;
        let app = xberg::api::router(ExtractionConfig::default(), server).expect("valid server configuration");
        let boundary = "budgetboundary";
        let first = app
            .clone()
            .oneshot(docling_async_post_request_with(
                boundary,
                "slow.bin",
                SLOW_FIXTURE_MIME,
                "slow body",
            ))
            .await
            .expect("Failed to send HTTP request");
        assert_eq!(first.status(), StatusCode::OK);

        let second = app
            .clone()
            .oneshot(docling_async_post_request_with(
                boundary,
                "slow-2.bin",
                SLOW_FIXTURE_MIME,
                "slow body",
            ))
            .await
            .expect("Failed to send HTTP request");
        assert_eq!(second.status(), StatusCode::TOO_MANY_REQUESTS);
        let bytes = axum::body::to_bytes(second.into_body(), usize::MAX)
            .await
            .expect("Failed to read HTTP response body");
        let error: serde_json::Value = serde_json::from_slice(&bytes).expect("Failed to deserialize JSON response");
        assert_eq!(error["code"], "too_many_requests");
        assert!(
            error["message"]
                .as_str()
                .is_some_and(|message| message.contains("byte limit")),
            "unexpected 429 body: {error}"
        );
    }

    #[test]
    fn active_limit_returns_429() {
        run_child_test(
            "docling_async_limits::active_limit_child",
            CHILD_ROOT,
            "active_limit",
            |command| {
                command.env_remove("XBERG_MAX_QUEUED_JOB_BYTES");
            },
        );
    }

    #[tokio::test]
    #[ignore = "run in an isolated subprocess"]
    async fn active_limit_child() {
        let Some(root) = child_test_root(CHILD_ROOT) else {
            return;
        };
        assert_eq!(root.as_os_str(), "active_limit");

        let _guard = FixtureGuard::register();
        let app = create_router(ExtractionConfig::default());
        let boundary = "activeboundary";
        for index in 0..ACTIVE_JOB_LIMIT {
            let response = app
                .clone()
                .oneshot(docling_async_post_request_with(
                    boundary,
                    "slow.bin",
                    SLOW_FIXTURE_MIME,
                    &format!("slow body {index}"),
                ))
                .await
                .expect("Failed to send HTTP request");
            assert_eq!(response.status(), StatusCode::OK, "job {index} must be accepted");
        }
        let rejected = app
            .clone()
            .oneshot(docling_async_post_request_with(
                boundary,
                "slow-over-limit.bin",
                SLOW_FIXTURE_MIME,
                "slow body over limit",
            ))
            .await
            .expect("Failed to send HTTP request");
        assert_eq!(rejected.status(), StatusCode::TOO_MANY_REQUESTS);
        let bytes = axum::body::to_bytes(rejected.into_body(), usize::MAX)
            .await
            .expect("Failed to read HTTP response body");
        let error: serde_json::Value = serde_json::from_slice(&bytes).expect("Failed to deserialize JSON response");
        assert_eq!(error["code"], "too_many_requests");
        assert!(
            error["message"]
                .as_str()
                .is_some_and(|message| message.contains("too many concurrent jobs")),
            "unexpected 429 body: {error}"
        );
    }
}

async fn error_response(request: Request<Body>) -> (StatusCode, serde_json::Value, serde_json::Value) {
    let response = create_router(ExtractionConfig::default())
        .oneshot(request)
        .await
        .expect("Failed to send HTTP request");
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("Failed to read HTTP response body");
    let mut error: serde_json::Value = serde_json::from_slice(&body).expect("Failed to deserialize error response");
    (status, error["code"].take(), error["message"].take())
}

/// The config parses, so only `ExtractionConfig::validate` can refuse it.
#[tokio::test]
async fn a_config_that_fails_validation_gets_the_same_error_on_process_as_on_extract() {
    let config = r#"{"max_concurrent_extractions":0}"#;
    let extract = Request::builder()
        .method("POST")
        .uri("/v2/extract")
        .header("content-type", "application/json")
        .body(Body::from(format!(
            r#"{{"inputs":[{{"text":"Hello","mime_type":"text/plain"}}],"config":{config}}}"#
        )))
        .expect("Failed to create HTTP request body");
    let process = Request::builder()
        .method("PUT")
        .uri("/process")
        .header("content-type", "text/plain")
        .header("X-Config", config)
        .body(Body::from("Hello"))
        .expect("Failed to create HTTP request body");

    let expected = error_response(extract).await;
    let actual = error_response(process).await;

    assert_eq!(expected.0, StatusCode::BAD_REQUEST);
    assert_eq!(
        expected.2,
        "Validation error: max_concurrent_extractions must be greater than zero"
    );
    assert_eq!(actual, expected);
}

fn create_router(config: ExtractionConfig) -> axum::Router {
    xberg::api::router(config, xberg::ServerConfig::default()).expect("valid server configuration")
}

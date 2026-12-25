//! Regression tests for #830: extraction_timeout_secs silently ignored in single-file paths.

mod helpers;
use helpers::{extract_bytes_document, extract_uri_document};

#[cfg(feature = "tokio-runtime")]
use std::time::{Duration, Instant};
use xberg::XbergError;
use xberg::core::config::ExtractionConfig;
#[cfg(feature = "tokio-runtime")]
use xberg::plugins::{DocumentExtractor, Plugin, register_document_extractor};
#[cfg(feature = "tokio-runtime")]
use xberg::{ExtractInput, ExtractedDocument};

/// Stands in for a format that never finishes within its limit.
#[cfg(feature = "tokio-runtime")]
struct SlowExtractor;

#[cfg(feature = "tokio-runtime")]
const SLOW_MIME: &str = "text/x-djot";
#[cfg(feature = "tokio-runtime")]
const SLOW_DURATION: Duration = Duration::from_secs(3);

#[cfg(feature = "tokio-runtime")]
impl Plugin for SlowExtractor {
    fn name(&self) -> &str {
        "slow-timeout-test"
    }
}

#[cfg(feature = "tokio-runtime")]
#[async_trait::async_trait]
impl DocumentExtractor for SlowExtractor {
    async fn extract(&self, _input: ExtractInput, _config: &ExtractionConfig) -> xberg::Result<ExtractedDocument> {
        tokio::time::sleep(SLOW_DURATION).await;
        let mut document = ExtractedDocument::default();
        document.content = "finished".to_owned();
        document.mime_type = SLOW_MIME.into();
        Ok(document)
    }

    fn supported_mime_types(&self) -> &[&str] {
        &[SLOW_MIME]
    }

    fn priority(&self) -> i32 {
        100
    }
}

#[cfg(feature = "tokio-runtime")]
fn slow_config(extraction_timeout_secs: u64) -> ExtractionConfig {
    static REGISTER: std::sync::Once = std::sync::Once::new();
    REGISTER.call_once(|| {
        register_document_extractor(std::sync::Arc::new(SlowExtractor)).expect("test extractor registered");
    });
    ExtractionConfig {
        extraction_timeout_secs,
        use_cache: false,
        ..Default::default()
    }
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn test_extract_bytes_past_the_limit_returns_timeout_error() {
    let result = extract_bytes_document(b"slow", SLOW_MIME, &slow_config(1)).await;

    match result {
        Err(XbergError::Timeout { limit_ms, .. }) => assert_eq!(limit_ms, 1000),
        other => panic!("Expected Timeout, got: {other:?}"),
    }
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn test_extract_file_past_the_limit_returns_timeout_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("slow.dj");
    std::fs::write(&path, b"slow").expect("write");

    let result = extract_uri_document(&path, Some(SLOW_MIME), &slow_config(1)).await;

    match result {
        Err(XbergError::Timeout { limit_ms, .. }) => assert_eq!(limit_ms, 1000),
        other => panic!("Expected Timeout, got: {other:?}"),
    }
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn test_extract_bytes_zero_means_no_limit() {
    let document = extract_bytes_document(b"slow", SLOW_MIME, &slow_config(0))
        .await
        .expect("a 0 limit must not expire");
    assert_eq!(document.content, "finished");
}

/// When no timeout is configured, extraction should succeed normally.
#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn test_extract_bytes_no_timeout_succeeds() {
    let config = ExtractionConfig::default();
    let content = b"No timeout configured.";
    let result = extract_bytes_document(content, "text/plain", &config).await;
    assert!(result.is_ok(), "extraction without timeout should succeed: {result:?}");
}

/// When no timeout is configured, file extraction should succeed normally.
#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn test_extract_file_no_timeout_succeeds() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("test.txt");
    std::fs::write(&path, b"No timeout configured.").expect("write");

    let config = ExtractionConfig::default();
    let result = extract_uri_document(&path, None, &config).await;
    assert!(result.is_ok(), "extraction without timeout should succeed: {result:?}");
}

/// A `Timeout` reports the configured limit and no more elapsed time than the call actually took
/// (a lower bound, so load cannot fail it).
#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn test_extract_bytes_timeout_reports_the_elapsed_time_it_measured() {
    let config = slow_config(1);
    let start = Instant::now();
    let result = extract_bytes_document(b"slow", SLOW_MIME, &config).await;
    let wall_ms = start.elapsed().as_millis() as u64;
    match result {
        Err(XbergError::Timeout { elapsed_ms, limit_ms }) => {
            assert_eq!(limit_ms, 1000);
            assert!(
                elapsed_ms <= wall_ms,
                "the error reports {elapsed_ms}ms, more than the {wall_ms}ms the call took"
            );
        }
        other => panic!("Expected Timeout, got: {other:?}"),
    }
}

/// When no tokio-runtime is available, setting a timeout should return a Validation error.
#[cfg(not(feature = "tokio-runtime"))]
#[tokio::test]
async fn test_extract_bytes_timeout_without_tokio_returns_validation_error() {
    let config = ExtractionConfig {
        extraction_timeout_secs: 5,
        ..Default::default()
    };
    let content = b"testing";
    let result = extract_bytes_document(content, "text/plain", &config).await;
    match result {
        Err(XbergError::Validation { message, .. }) => {
            assert!(message.contains("requires the 'tokio-runtime' feature"));
        }
        other => panic!("Expected Validation error, got {other:?}"),
    }
}

/// When no tokio-runtime is available, setting a timeout should return a Validation error.
#[cfg(not(feature = "tokio-runtime"))]
#[tokio::test]
async fn test_extract_file_timeout_without_tokio_returns_validation_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file_path = dir.path().join("test.txt");
    std::fs::write(&file_path, b"testing").unwrap();

    let config = ExtractionConfig {
        extraction_timeout_secs: 5,
        ..Default::default()
    };
    let result = extract_uri_document(&file_path, Some("text/plain"), &config).await;
    match result {
        Err(XbergError::Validation { message, .. }) => {
            assert!(message.contains("requires the 'tokio-runtime' feature"));
        }
        other => panic!("Expected Validation error, got {other:?}"),
    }
}

/// A synchronous parser on a current-thread runtime: the limit can only expire if the parse runs
/// off the async worker, and the parse can only stop if it polls the token.
#[cfg(all(feature = "tokio-runtime", feature = "xml"))]
#[tokio::test]
async fn test_extract_a_large_docbook_document_past_the_limit_returns_timeout_error() {
    let mut body = String::from("<article xmlns=\"http://docbook.org/ns/docbook\">");
    for index in 0..400_000 {
        body.push_str("<para>Paragraph <emphasis>");
        body.push_str(&index.to_string());
        body.push_str("</emphasis> of a generated document.</para>");
    }
    body.push_str("</article>");
    let config = ExtractionConfig {
        extraction_timeout_secs: 1,
        use_cache: false,
        ..Default::default()
    };

    let result = extract_bytes_document(body.as_bytes(), "application/docbook+xml", &config).await;

    match result {
        Err(XbergError::Timeout { limit_ms, .. }) => assert_eq!(limit_ms, 1000),
        other => panic!(
            "Expected Timeout, got: {:?}",
            other.map(|document| document.content.len())
        ),
    }
}

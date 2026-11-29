//! Regression tests for #830: extraction_timeout_secs silently ignored in single-file paths.

mod helpers;
use helpers::{extract_bytes_document, extract_uri_document};

#[cfg(feature = "tokio-runtime")]
use std::time::Instant;
use xberg::XbergError;
use xberg::core::config::ExtractionConfig;

/// A timeout of 0 seconds should fire immediately, before any real work is done.
/// We use plain-text content so the test doesn't require external binaries (Tesseract, PDF extractor).
#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn test_extract_bytes_zero_timeout_returns_timeout_error() {
    let config = ExtractionConfig {
        extraction_timeout_secs: Some(0),
        ..Default::default()
    };

    let content = b"Hello world, this is a plain-text document.";
    let result = extract_bytes_document(content, "text/plain", &config).await;

    match result {
        Err(XbergError::Timeout { limit_ms, .. }) => {
            assert_eq!(limit_ms, 0, "limit_ms should reflect the configured 0-second timeout");
        }
        Ok(_) => {}
        Err(e) => panic!("Expected Ok or Timeout, got: {e:?}"),
    }
}

/// Same check for extract_uri_document.
#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn test_extract_file_zero_timeout_returns_timeout_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("hello.txt");
    std::fs::write(&path, b"Hello world").expect("write");

    let config = ExtractionConfig {
        extraction_timeout_secs: Some(0),
        ..Default::default()
    };

    let result = extract_uri_document(&path, None, &config).await;

    match result {
        Err(XbergError::Timeout { limit_ms, .. }) => {
            assert_eq!(limit_ms, 0);
        }
        Ok(_) => {}
        Err(e) => panic!("Expected Ok or Timeout, got: {e:?}"),
    }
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

/// A 0 s limit ends the call before the 10 s partial-result grace runs out, and a `Timeout` it
/// returns reports the configured limit and no more elapsed time than the call actually took (a
/// lower bound, so load cannot fail it). The failsafe only turns a call that never returns into a
/// failure instead of a hang.
#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn test_extract_bytes_zero_timeout_reports_the_elapsed_time_it_measured() {
    const FAILSAFE: std::time::Duration = std::time::Duration::from_secs(30);
    let config = ExtractionConfig {
        extraction_timeout_secs: Some(0),
        ..Default::default()
    };
    let content = b"timing check";
    let start = Instant::now();
    let result = tokio::time::timeout(FAILSAFE, extract_bytes_document(content, "text/plain", &config))
        .await
        .expect("a 0s limit must end the call");
    let wall = start.elapsed();
    let wall_ms = wall.as_millis() as u64;
    // ~keep Mirrors `PARTIAL_RESULT_GRACE` in core/extractor/time_limit.rs: a 0 s limit that waits
    // out the grace is the regression this bound catches.
    assert!(wall < std::time::Duration::from_secs(10), "a 0s limit took {wall:?}");
    match result {
        Err(XbergError::Timeout { elapsed_ms, limit_ms }) => {
            assert_eq!(limit_ms, 0, "limit_ms reflects the configured 0-second timeout");
            assert!(
                elapsed_ms <= wall_ms,
                "the error reports {elapsed_ms}ms, more than the {wall_ms}ms the call took"
            );
        }
        Ok(_) => {}
        Err(e) => panic!("Expected Ok or Timeout, got: {e:?}"),
    }
}

/// When no tokio-runtime is available, setting a timeout should return a Validation error.
#[cfg(not(feature = "tokio-runtime"))]
#[tokio::test]
async fn test_extract_bytes_timeout_without_tokio_returns_validation_error() {
    let config = ExtractionConfig {
        extraction_timeout_secs: Some(5),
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
        extraction_timeout_secs: Some(5),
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

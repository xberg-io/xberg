//! Internal extraction implementation.
//!
//! Public extraction orchestration lives in [`crate::core::extract`]. This module
//! contains the private file and bytes implementation details used by that
//! public API and by internal extractors. Batch orchestration lives in
//! [`crate::engine::extract_impl`], reached via [`crate::extract_batch`].

mod bytes;
pub(crate) mod cache_context;
pub(crate) mod cache_key;
pub(crate) mod cacheability;
mod deadline;
mod document_slot;
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(crate) use document_slot::inherit_slot;
mod file;
mod lenient;
mod mime_resolution;
mod supplement;
#[cfg(feature = "url-ingestion")]
pub(crate) use bytes::extract_bytes_supplemented;
#[cfg_attr(not(feature = "url-ingestion"), allow(unused_imports))]
pub(crate) use supplement::DocumentSupplement;
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(crate) mod time_limit;

#[allow(unused_imports)]
pub(crate) use bytes::{
    extract_bytes, extract_bytes_with_layout_pages, extract_bytes_with_source, extract_shared_bytes_with_layout_pages,
};
#[cfg(test)]
pub(crate) use file::extract_file;
#[cfg(all(test, feature = "ocr", feature = "pdf", not(target_arch = "wasm32")))]
pub(crate) use file::extract_file_cached;
pub(crate) use file::{PendingEntry, extract_file_deferring_write};

/// Whether any OCR feature is compiled into this build.
///
/// The PDF OCR routes compile only with `ocr` or `ocr-pipeline`; `ocr-wasm` also provides
/// image OCR. Without any of them, a forced-OCR request has no route to run.
pub(crate) const OCR_SUPPORT_COMPILED: bool =
    cfg!(any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline"));

/// Validation error for a forced-OCR request in a build without OCR support.
pub(crate) const OCR_SUPPORT_UNAVAILABLE_MESSAGE: &str = concat!(
    "ocr_mode forces OCR, but this build was compiled without OCR support ",
    "(enable the `ocr` or `ocr-pipeline` feature)"
);

/// Reject a forced-OCR request that contradicts a disabled OCR configuration or cannot run in a
/// build without OCR support.
pub(crate) fn validate_forced_ocr(config: &crate::core::config::ExtractionConfig) -> crate::Result<()> {
    if config.requests_forced_ocr() && config.effective_disable_ocr() {
        return Err(crate::XbergError::Validation {
            message: "ocr_mode forces OCR, but OCR is disabled".to_string(),
            source: None,
        });
    }
    if config.requests_forced_ocr() && !OCR_SUPPORT_COMPILED {
        return Err(crate::XbergError::Validation {
            message: OCR_SUPPORT_UNAVAILABLE_MESSAGE.to_string(),
            source: None,
        });
    }
    if config.requests_scanned_pages() && config.effective_disable_ocr() {
        return Err(crate::XbergError::Validation {
            message: "ocr_mode selects scanned pages for OCR, but OCR is disabled".to_string(),
            source: None,
        });
    }
    Ok(())
}

#[cfg(all(
    test,
    feature = "pdf",
    feature = "ocr-pipeline",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]
mod tessdata_model_tests;

#[cfg(all(test, feature = "tokio-runtime", not(target_arch = "wasm32")))]
mod shared_route_tests;

#[cfg(all(test, feature = "tokio-runtime", not(target_arch = "wasm32")))]
mod tests {
    use super::mime_resolution::{MimeSource, resolve_mime};
    use super::*;
    use crate::core::config::{ExtractionConfig, MimeDetectionPolicy};
    use serial_test::serial;
    use std::fs::File;
    use std::io::Write;
    use std::sync::Arc;
    use tempfile::tempdir;

    fn assert_text_content(actual: &str, expected: &str) {
        assert_eq!(actual.trim_end_matches('\n'), expected);
    }

    enum Expected {
        Mime(&'static str),
        Unsupported(&'static str),
    }

    fn assert_resolution(actual: crate::Result<String>, expected: &Expected, row: &str) {
        match (actual, expected) {
            (Ok(mime), Expected::Mime(expected)) => assert_eq!(mime, *expected, "{row}"),
            (Err(crate::XbergError::UnsupportedFormat(mime)), Expected::Unsupported(expected)) => {
                assert_eq!(mime, *expected, "{row}")
            }
            (actual, _) => panic!("{row}: unexpected resolution {actual:?}"),
        }
    }

    /// The MIME type each route resolves for the same hint and content. The routes differ on
    /// purpose where only a path has an extension to read.
    #[tokio::test]
    async fn should_resolve_the_mime_type_of_bytes_and_path_inputs() {
        const GENERIC: Option<&str> = Some("application/octet-stream");
        const TEXT: &[u8] = b"hello world";
        const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";
        let default = ExtractionConfig::default();
        let with_policy = |mime_detection_policy| ExtractionConfig {
            mime_detection_policy,
            ..Default::default()
        };
        let trust_extension = with_policy(MimeDetectionPolicy::TrustExtension);
        let content_only = with_policy(MimeDetectionPolicy::ContentOnly);
        #[cfg_attr(not(feature = "tree-sitter"), allow(unused_mut))]
        let mut rows = vec![
            (
                "explicit type",
                "a.txt",
                Some("text/plain"),
                TEXT,
                &default,
                Expected::Mime("text/plain"),
                Expected::Mime("text/plain"),
            ),
            (
                "explicit unknown type",
                "a.txt",
                Some("application/unknown"),
                TEXT,
                &default,
                Expected::Unsupported("application/unknown"),
                Expected::Unsupported("application/unknown"),
            ),
            (
                "explicit type with case, padding and parameter",
                "a.txt",
                Some(" Text/Plain; charset=utf-8 "),
                TEXT,
                &default,
                Expected::Mime("text/plain"),
                Expected::Mime("text/plain"),
            ),
            (
                "generic hint, text file",
                "a.txt",
                GENERIC,
                TEXT,
                &default,
                Expected::Mime("text/plain"),
                Expected::Mime("text/plain"),
            ),
            (
                "generic hint, markdown file",
                "a.md",
                GENERIC,
                TEXT,
                &default,
                Expected::Mime("text/plain"),
                Expected::Mime("text/markdown"),
            ),
            (
                "generic hint, PNG signature",
                "a.bin",
                GENERIC,
                PNG,
                &default,
                Expected::Mime("image/png"),
                Expected::Mime("image/png"),
            ),
            (
                "no hint, text file",
                "a.txt",
                None,
                TEXT,
                &default,
                Expected::Mime("text/plain"),
                Expected::Mime("text/plain"),
            ),
            (
                "preferred content, PNG signature in a text file",
                "a.txt",
                GENERIC,
                PNG,
                &default,
                Expected::Mime("image/png"),
                Expected::Mime("image/png"),
            ),
            (
                "trusted extension, PNG signature in a text file",
                "a.txt",
                GENERIC,
                PNG,
                &trust_extension,
                Expected::Mime("image/png"),
                Expected::Mime("text/plain"),
            ),
            (
                "content only, markdown file",
                "a.md",
                None,
                TEXT,
                &content_only,
                Expected::Mime("text/plain"),
                Expected::Mime("text/plain"),
            ),
            (
                "content only, explicit type",
                "a.bin",
                Some("text/markdown"),
                PNG,
                &content_only,
                Expected::Mime("text/markdown"),
                Expected::Mime("text/markdown"),
            ),
        ];
        #[cfg(feature = "tree-sitter")]
        let tree_sitter = ExtractionConfig {
            tree_sitter: Some(Default::default()),
            ..Default::default()
        };
        #[cfg(feature = "tree-sitter")]
        rows.push((
            "generic hint, script in a text file",
            "a.txt",
            GENERIC,
            b"#!/usr/bin/env python3\nprint(1)\n",
            &tree_sitter,
            Expected::Mime("text/x-source-code"),
            Expected::Mime("text/x-source-code"),
        ));

        let directory = tempdir().unwrap();
        for (row, file_name, hint, content, config, from_bytes, from_path) in rows {
            let actual = resolve_mime(MimeSource::Bytes(content), hint, config).await;
            assert_resolution(actual, &from_bytes, row);
            let path = directory.path().join(file_name);
            std::fs::write(&path, content).unwrap();
            let actual = resolve_mime(MimeSource::Path(&path), hint, config).await;
            assert_resolution(actual, &from_path, row);
        }
    }

    #[tokio::test]
    async fn test_extract_file_basic() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("test.txt");
        let mut file = File::create(&file_path).unwrap();
        file.write_all(b"Hello, world!").unwrap();

        let config = ExtractionConfig::default();
        let result = extract_file(&file_path, None, &config).await;

        assert!(result.is_ok());
        let result = result.unwrap();
        assert_text_content(&result.content, "Hello, world\\!");
        assert_eq!(result.mime_type, "text/plain");
    }

    #[tokio::test]
    async fn test_extract_file_with_mime_override() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("test.dat");
        let mut file = File::create(&file_path).unwrap();
        file.write_all(b"test content").unwrap();

        let config = ExtractionConfig::default();
        let result = extract_file(&file_path, Some("text/plain"), &config).await;

        assert!(result.is_ok());
        let result = result.unwrap();
        assert_eq!(result.mime_type, "text/plain");
    }

    #[cfg(not(any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline")))]
    #[tokio::test]
    async fn forced_ocr_without_ocr_support_is_rejected() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("scan.pdf");
        std::fs::write(&path, b"not a pdf").unwrap();
        let configs = [
            (
                "force",
                ExtractionConfig {
                    ocr_mode: crate::core::config::OcrMode::Force,
                    ..Default::default()
                },
            ),
            (
                "force_pages",
                ExtractionConfig {
                    ocr_mode: crate::core::config::OcrMode::ForcePages { pages: vec![1] },
                    ..Default::default()
                },
            ),
            (
                "legacy force_ocr_pages",
                serde_json::from_value(serde_json::json!({"force_ocr_pages": [1]})).unwrap(),
            ),
        ];

        for (name, config) in configs {
            let file_error = extract_file(&path, Some("application/pdf"), &config)
                .await
                .expect_err("a build without OCR must reject forced OCR on a file");
            assert!(
                matches!(file_error, crate::XbergError::Validation { ref message, .. }
                    if message == super::OCR_SUPPORT_UNAVAILABLE_MESSAGE),
                "{name}: got: {file_error:?}"
            );

            let bytes_error = extract_bytes(b"not a pdf", "application/pdf", &config)
                .await
                .expect_err("a build without OCR must reject forced OCR on bytes");
            assert!(
                matches!(bytes_error, crate::XbergError::Validation { ref message, .. }
                    if message == super::OCR_SUPPORT_UNAVAILABLE_MESSAGE),
                "{name}: got: {bytes_error:?}"
            );
        }
    }

    #[tokio::test]
    async fn test_extract_file_nonexistent() {
        let config = ExtractionConfig::default();
        let result = extract_file("/nonexistent/file.txt", None, &config).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_extract_bytes_basic() {
        let config = ExtractionConfig::default();
        let result = extract_bytes(b"test content", "text/plain", &config).await;

        assert!(result.is_ok());
        let result = result.unwrap();
        assert_text_content(&result.content, "test content");
        assert_eq!(result.mime_type, "text/plain");
    }

    #[tokio::test]
    async fn test_extract_bytes_invalid_mime() {
        let config = ExtractionConfig::default();
        let result = extract_bytes(b"test", "invalid/mime", &config).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_extractor_cache() {
        let config = ExtractionConfig::default();

        let result1 = extract_bytes(b"test 1", "text/plain", &config).await;
        assert!(result1.is_ok());
        let result1 = result1.unwrap();

        let result2 = extract_bytes(b"test 2", "text/plain", &config).await;
        assert!(result2.is_ok());
        let result2 = result2.unwrap();

        assert_text_content(&result1.content, "test 1");
        assert_text_content(&result2.content, "test 2");

        let result3 = extract_bytes(b"# test 3", "text/markdown", &config).await;
        assert!(result3.is_ok());
    }

    #[tokio::test]
    async fn test_extract_file_empty() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("empty.txt");
        File::create(&file_path).unwrap();

        let config = ExtractionConfig::default();
        let result = extract_file(&file_path, None, &config).await;

        assert!(result.is_ok());
        let result = result.unwrap();
        assert_eq!(result.content, "");
    }

    #[tokio::test]
    async fn test_extract_bytes_empty() {
        let config = ExtractionConfig::default();
        let result = extract_bytes(b"", "text/plain", &config).await;

        assert!(result.is_ok());
        let result = result.unwrap();
        assert_eq!(result.content, "");
    }

    #[tokio::test]
    async fn test_extract_file_whitespace_only() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("whitespace.txt");
        File::create(&file_path).unwrap().write_all(b"   \n\t  \n  ").unwrap();

        let config = ExtractionConfig::default();
        let result = extract_file(&file_path, None, &config).await;

        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_extract_file_very_long_path() {
        let dir = tempdir().unwrap();
        let long_name = "a".repeat(200);
        let file_path = dir.path().join(format!("{}.txt", long_name));

        if let Ok(mut f) = File::create(&file_path) {
            f.write_all(b"content").unwrap();
            let config = ExtractionConfig::default();
            let result = extract_file(&file_path, None, &config).await;

            // A 204-byte filename is well under every common filesystem's 255-byte
            // component limit, so `File::create` above already succeeded; nothing in
            // `detect_or_validate`/`extract_file` imposes a length limit of its own, so
            // this must extract exactly like any other `.txt` file.
            let result = result.expect("a 204-byte filename is under every common filesystem limit");
            assert_text_content(&result.content, "content");
            assert_eq!(result.mime_type, "text/plain");
        }
    }

    #[tokio::test]
    async fn test_extract_file_special_characters_in_path() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("test with spaces & symbols!.txt");
        File::create(&file_path).unwrap().write_all(b"content").unwrap();

        let config = ExtractionConfig::default();
        let result = extract_file(&file_path, None, &config).await;

        assert!(result.is_ok());
        let result = result.unwrap();
        assert_text_content(&result.content, "content");
    }

    #[tokio::test]
    async fn test_extract_file_unicode_filename() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("测试文件名.txt");
        File::create(&file_path).unwrap().write_all(b"content").unwrap();

        let config = ExtractionConfig::default();
        let result = extract_file(&file_path, None, &config).await;

        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_extract_bytes_unsupported_mime() {
        let config = ExtractionConfig::default();
        let result = extract_bytes(b"test", "application/x-unknown-format", &config).await;

        assert!(result.is_err());
        use crate::XbergError;
        assert!(matches!(result.unwrap_err(), XbergError::UnsupportedFormat(_)));
    }

    #[tokio::test]
    async fn test_extract_bytes_very_large() {
        let large_content = vec![b'a'; 10_000_000];
        let config = ExtractionConfig::default();
        let result = extract_bytes(&large_content, "text/plain", &config).await;

        assert!(result.is_ok());
        let result = result.unwrap();
        let trimmed_len = result.content.trim_end_matches('\n').len();
        assert_eq!(trimmed_len, 10_000_000);
    }

    #[tokio::test]
    async fn test_extract_file_mime_detection_fallback() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("testfile");
        File::create(&file_path)
            .unwrap()
            .write_all(b"plain text content")
            .unwrap();

        let config = ExtractionConfig::default();
        let result = extract_file(&file_path, None, &config)
            .await
            .expect("extensionless plain text should route by content");

        assert_text_content(&result.content, "plain text content");
        assert_eq!(result.mime_type, "text/plain");
    }

    #[tokio::test]
    async fn test_extract_file_wrong_mime_override() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("test.txt");
        File::create(&file_path).unwrap().write_all(b"plain text").unwrap();

        let config = ExtractionConfig::default();
        let result = extract_file(&file_path, Some("application/pdf"), &config).await;

        // `Some("application/pdf")` skips detection entirely (`detect_or_validate` only
        // validates a caller-supplied MIME, it never sniffs against it). Which error comes
        // back therefore depends on whether a PDF extractor is registered at all, so the
        // assertion is split by feature rather than asserting one build's behaviour
        // unconditionally -- a `--no-default-features --features excel` leg registers no PDF
        // extractor and returns `UnsupportedFormat` long before any parser runs.
        let error = result.expect_err("plain text has no PDF structure, extraction must fail");
        use crate::XbergError;

        // With `pdf`: the PDF extractor runs directly on ten bytes of plain text with no
        // `%PDF` header, and `NativeDocument::open_bytes_with_passwords`
        // (crates/xberg/src/pdf/native/mod.rs) wraps `xberg_native_pdf`'s parse failure as
        // `XbergError::Parsing`. See `security_validation.rs::assert_rejected_as_invalid_pdf`
        // for the same contract.
        #[cfg(feature = "pdf")]
        {
            assert!(
                matches!(error, XbergError::Parsing { .. }),
                "expected a Parsing error, got: {error:?}"
            );
            assert!(
                error.to_string().contains("xberg_native_pdf"),
                "error must name the failing parser, got: {error}"
            );
        }

        // Without `pdf`: no extractor claims the MIME, so the registry rejects it by name.
        #[cfg(not(feature = "pdf"))]
        {
            assert!(
                matches!(&error, XbergError::UnsupportedFormat(mime) if mime == "application/pdf"),
                "expected UnsupportedFormat naming the overridden MIME, got: {error:?}"
            );
        }
    }

    #[tokio::test]
    async fn test_concurrent_extractions_same_mime() {
        use tokio::task::JoinSet;

        let config = Arc::new(ExtractionConfig::default());
        let mut tasks = JoinSet::new();

        for i in 0..50 {
            let config_clone = Arc::clone(&config);
            tasks.spawn(async move {
                let content = format!("test content {}", i);
                extract_bytes(content.as_bytes(), "text/plain", &config_clone).await
            });
        }

        let mut success_count = 0;
        while let Some(task_result) = tasks.join_next().await {
            if let Ok(Ok(_)) = task_result {
                success_count += 1;
            }
        }

        assert_eq!(success_count, 50);
    }

    #[serial]
    #[tokio::test]
    async fn test_concurrent_extractions_different_mimes() {
        use tokio::task::JoinSet;

        let config = Arc::new(ExtractionConfig::default());
        let mut tasks = JoinSet::new();

        let mime_types = ["text/plain", "text/markdown"];

        for i in 0..30 {
            let config_clone = Arc::clone(&config);
            let mime = mime_types[i % mime_types.len()];
            tasks.spawn(async move {
                let content = format!("test {}", i);
                extract_bytes(content.as_bytes(), mime, &config_clone).await
            });
        }

        let mut success_count = 0;
        while let Some(task_result) = tasks.join_next().await {
            if let Ok(Ok(_)) = task_result {
                success_count += 1;
            }
        }

        assert_eq!(success_count, 30);
    }

    #[test]
    fn test_with_file_overrides_single_field() {
        let base = ExtractionConfig::default();
        assert!(!base.ocr_mode.forces_all());

        let overrides = crate::FileExtractionConfig {
            ocr_mode: Some(crate::OcrMode::Force),
            ..Default::default()
        };
        let resolved = base.with_file_overrides(&overrides);
        assert!(resolved.ocr_mode.forces_all());
        assert_eq!(resolved.use_cache, base.use_cache);
        assert_eq!(resolved.enable_quality_processing, base.enable_quality_processing);
    }

    #[test]
    fn test_with_file_overrides_none_keeps_default() {
        let base = ExtractionConfig::default();
        let overrides = crate::FileExtractionConfig::default();
        let resolved = base.with_file_overrides(&overrides);
        assert_eq!(resolved.use_cache, base.use_cache);
        assert_eq!(resolved.ocr_mode.forces_all(), base.ocr_mode.forces_all());
        assert_eq!(resolved.enable_quality_processing, base.enable_quality_processing);
        assert_eq!(resolved.include_document_structure, base.include_document_structure);
    }

    #[test]
    fn test_with_file_overrides_batch_fields_unaffected() {
        let base = ExtractionConfig {
            max_concurrent_extractions: Some(42),
            use_cache: false,
            ..Default::default()
        };

        let overrides = crate::FileExtractionConfig {
            ocr_mode: Some(crate::OcrMode::Force),
            ..Default::default()
        };
        let resolved = base.with_file_overrides(&overrides);
        assert_eq!(resolved.max_concurrent_extractions, Some(42));
        assert!(!resolved.use_cache);
        assert!(resolved.ocr_mode.forces_all());
    }
}

/// A plugin that extracts from inside an outer document slot must not wait for a second permit
/// when its nested extraction runs on the engine's shared large-stack task.
#[cfg(all(test, feature = "tokio-runtime", not(target_arch = "wasm32")))]
mod slot_reentrancy_tests {
    use std::borrow::Cow;
    use std::sync::Arc;
    use std::time::Duration;

    use async_trait::async_trait;

    use crate::core::config::{ConcurrencyConfig, ExtractInput, ExtractionConfig};
    use crate::plugins::{DocumentExtractor, Plugin, register_document_extractor, unregister_document_extractor};
    use crate::types::ExtractedDocument;

    const CASE: &str = "XBERG_DOCUMENT_SLOT_REENTRANCY_CASE";
    const CHILD: &str = "core::extractor::slot_reentrancy_tests::nested_plugin_extraction_reuses_the_outer_slot_child";
    const MIME: &str = "application/x-quarto";
    const NAME: &str = "nested-slot-reentrancy-probe";

    struct NestedExtractor;

    impl Plugin for NestedExtractor {
        fn name(&self) -> &str {
            NAME
        }
    }

    #[async_trait]
    impl DocumentExtractor for NestedExtractor {
        async fn extract(&self, _input: ExtractInput, config: &ExtractionConfig) -> crate::Result<ExtractedDocument> {
            let nested_config = ExtractionConfig {
                use_cache: false,
                ..config.clone()
            };
            let single = crate::extract(
                ExtractInput::from_bytes(&b"nested single"[..], "text/plain", None),
                &nested_config,
            )
            .await?;
            let batch = crate::extract_batch(
                vec![ExtractInput::from_bytes(&b"nested batch"[..], "text/plain", None)],
                &nested_config,
            )
            .await?;
            Ok(ExtractedDocument {
                content: format!(
                    "{}|{}",
                    single.results[0].content.trim(),
                    batch.results[0].content.trim()
                ),
                mime_type: Cow::Borrowed(MIME),
                ..Default::default()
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
            let _ = unregister_document_extractor(NAME);
        }
    }

    #[test]
    fn nested_plugin_extraction_reuses_the_outer_slot() {
        crate::utils::test_support::run_child_test(CHILD, CASE, "nested-slot", |_| {});
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "run in an isolated subprocess by nested_plugin_extraction_reuses_the_outer_slot"]
    async fn nested_plugin_extraction_reuses_the_outer_slot_child() {
        if crate::utils::test_support::child_test_root(CASE).is_none() {
            return;
        }
        crate::configure_runtime(&ConcurrencyConfig {
            max_threads: Some(1),
            max_concurrent_ocr: None,
        })
        .expect("one document slot");
        crate::extractors::ensure_initialized().unwrap();
        register_document_extractor(Arc::new(NestedExtractor)).unwrap();
        let _registered = Registered;
        let config = ExtractionConfig {
            use_cache: false,
            ..Default::default()
        };

        let result = tokio::time::timeout(
            Duration::from_secs(10),
            crate::extract(ExtractInput::from_bytes(&b"outer document"[..], MIME, None), &config),
        )
        .await
        .expect("nested extraction must not wait on the outer document's only slot")
        .expect("nested plugin extraction succeeds");
        assert_eq!(result.results[0].content.trim(), "nested single|nested batch");
    }
}

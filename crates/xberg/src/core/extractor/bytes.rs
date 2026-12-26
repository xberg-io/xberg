//! Byte array extraction operations.
//!
//! This module handles extraction from in-memory byte arrays, including:
//! - MIME type validation
//! - Legacy format conversion (DOC, PPT)
//! - Extraction pipeline orchestration

#[cfg(feature = "url-ingestion")]
use super::DocumentSupplement;
use super::mime_resolution::{MimeSource, reject_legacy_office_without_feature, resolve_mime};
use super::supplement::DocumentHooks;
use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::types::ExtractedDocument;
use crate::types::internal::InternalDocument;

/// Extract content from a byte array.
///
/// This is the main entry point for in-memory extraction. It performs the following steps:
/// 1. Validate MIME type
/// 2. Handle legacy format conversion if needed
/// 3. Select appropriate extractor from registry
/// 4. Extract content
/// 5. Run post-processing pipeline
///
/// # Arguments
///
/// * `content` - The byte array to extract
/// * `mime_type` - MIME type of the content
/// * `config` - Extraction configuration
///
/// # Returns
///
/// An `ExtractedDocument` containing the extracted content and metadata.
///
/// # Errors
///
/// Returns `XbergError::Validation` if MIME type is invalid.
/// Returns `XbergError::UnsupportedFormat` if MIME type is not supported.
///
/// # Example
///
/// This function is crate-internal; the public entry point that reaches it is
/// [`crate::extract`] with a bytes input.
///
/// ```rust,no_run
/// use xberg::{ExtractInput, ExtractionConfig, extract};
///
/// # async fn example() -> xberg::Result<()> {
/// let config = ExtractionConfig::default();
/// let input = ExtractInput::from_bytes(b"Hello, world!".to_vec(), "text/plain", None);
/// let output = extract(input, &config).await?;
/// println!("Content: {}", output.results[0].content);
/// # Ok(())
/// # }
/// ```
#[cfg_attr(
    not(any(feature = "office", feature = "archives", feature = "email", test)),
    allow(
        dead_code,
        reason = "only embedded-document and archive extractors call the borrowed-slice entry"
    )
)]
#[cfg_attr(feature = "otel", tracing::instrument(
    skip(config, content),
    fields(
        { crate::telemetry::conventions::OPERATION } = crate::telemetry::conventions::operations::EXTRACT_BYTES,
        { crate::telemetry::conventions::DOCUMENT_MIME_TYPE } = mime_type,
        { crate::telemetry::conventions::DOCUMENT_SIZE_BYTES } = content.len(),
        { crate::telemetry::conventions::OTEL_STATUS_CODE } = tracing::field::Empty,
        { crate::telemetry::conventions::ERROR_TYPE } = tracing::field::Empty,
        { crate::telemetry::conventions::ERROR_MESSAGE } = tracing::field::Empty,
    )
))]
pub(crate) async fn extract_bytes(
    content: &[u8],
    mime_type: &str,
    config: &ExtractionConfig,
) -> Result<ExtractedDocument> {
    extract_bytes_with_layout_pages(content, mime_type, config, None).await
}

/// [`extract_bytes`] for a caller that already holds the payload as shared [`bytes::Bytes`].
///
/// The handle reaches the extractor's [`extract_shared`](crate::plugins::InternalDocumentExtractor::extract_shared)
/// entry point, so one that moves its input onto a blocking task or into a native engine
/// shares the buffer instead of copying it.
pub(crate) async fn extract_shared_bytes_with_layout_pages(
    content: &bytes::Bytes,
    mime_type: &str,
    config: &ExtractionConfig,
    pages: Option<&crate::core::layout_pages::LayoutPageSelection>,
) -> Result<ExtractedDocument> {
    extract_bytes_impl(
        content,
        Some(content),
        mime_type,
        config,
        pages,
        DocumentHooks::default(),
    )
    .await
}

#[cfg_attr(
    not(any(feature = "office", feature = "archives", feature = "email", test)),
    allow(dead_code, reason = "only called through extract_bytes")
)]
pub(crate) async fn extract_bytes_with_layout_pages(
    content: &[u8],
    mime_type: &str,
    config: &ExtractionConfig,
    pages: Option<&crate::core::layout_pages::LayoutPageSelection>,
) -> Result<ExtractedDocument> {
    extract_bytes_impl(content, None, mime_type, config, pages, DocumentHooks::default()).await
}

/// [`extract_bytes`] that also returns the extractor's document as it was before the pipeline
/// rendered it, for a caller that embeds its elements in another document. `None` when no
/// extractor document exists, as after a plain-text recovery.
#[cfg_attr(not(feature = "email"), allow(dead_code, reason = "only email inlines attachments"))]
pub(crate) async fn extract_bytes_with_source(
    content: &[u8],
    mime_type: &str,
    config: &ExtractionConfig,
) -> Result<(ExtractedDocument, Option<InternalDocument>)> {
    let mut source = None;
    let hooks = DocumentHooks {
        keep_document: Some(&mut source),
        ..Default::default()
    };
    let result = extract_bytes_impl(content, None, mime_type, config, None, hooks).await?;
    Ok((result, source))
}

/// Extraction of a payload whose caller holds more of the document than the payload does, such as
/// the links of a fetched page. `supplement` goes through the pipeline with the document.
#[cfg(feature = "url-ingestion")]
pub(crate) async fn extract_bytes_supplemented(
    content: &[u8],
    shared: Option<&bytes::Bytes>,
    mime_type: &str,
    config: &ExtractionConfig,
    supplement: &DocumentSupplement,
) -> Result<ExtractedDocument> {
    let hooks = DocumentHooks {
        supplement: Some(supplement),
        ..Default::default()
    };
    extract_bytes_impl(content, shared, mime_type, config, None, hooks).await
}

async fn extract_bytes_impl(
    content: &[u8],
    shared: Option<&bytes::Bytes>,
    mime_type: &str,
    config: &ExtractionConfig,
    pages: Option<&crate::core::layout_pages::LayoutPageSelection>,
    hooks: DocumentHooks<'_>,
) -> Result<ExtractedDocument> {
    let config_with_tessdata_model = config.resolved_for_extraction();
    let config: &ExtractionConfig = config_with_tessdata_model.as_deref().unwrap_or(config);

    // `token.cancel()` below needs a token to signal, but `config.runtime.cancel_token` is
    // `None` on every binding-driven and CLI-driven call (see
    // `ExtractionConfig::ensure_cancel_token`) — install an internal fallback so a
    // timeout actually stops the extraction instead of merely returning
    // `Err(Timeout)` while the spawned work keeps running. A caller-supplied token
    // is always left untouched. Gated identically to the timeout block below: on
    // wasm32 / without `tokio-runtime` there is no timeout to enforce, so no token
    // is ever needed.
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    let owned_config_with_cancel_token = super::time_limit::for_entry_point(config);
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    let config: &ExtractionConfig = owned_config_with_cancel_token.as_deref().unwrap_or(config);

    let ungated = extract_bytes_ungated(content, shared, mime_type, config, pages, hooks);
    let work: super::deadline::TimedWork<'_> = Box::pin(super::document_slot::scoped(config, ungated));
    let result = super::deadline::run_with_time_limit(config, work).await;

    #[cfg(feature = "otel")]
    if let Err(ref e) = result {
        crate::telemetry::spans::record_error_on_current_span(e);
    }

    result
}

async fn extract_bytes_ungated(
    content: &[u8],
    shared: Option<&bytes::Bytes>,
    mime_type: &str,
    config: &ExtractionConfig,
    pages: Option<&crate::core::layout_pages::LayoutPageSelection>,
    hooks: DocumentHooks<'_>,
) -> Result<ExtractedDocument> {
    let extraction_future = Box::pin(run_byte_extraction(content, shared, mime_type, config, pages, hooks));
    // Type-erase before adding the OCR scope to bound the Send proof for native batches. ~keep
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    let extraction_future: std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<ExtractedDocument>> + Send + '_>,
    > = extraction_future;
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    let extraction_future = Box::pin(super::cacheability::with_ocr_request(
        config.runtime.cancel_token.as_ref(),
        config.use_cache && config.cache_ttl_secs != Some(0),
        extraction_future,
    ));

    extraction_future.await
}

/// Validate the configuration, resolve the MIME type, and run the extractor chain.
///
/// Split out of [`extract_bytes`] so the timeout and cancellation wrapper there stays
/// readable; the returned future is still only polled at the original await point.
async fn run_byte_extraction(
    content: &[u8],
    shared: Option<&bytes::Bytes>,
    mime_type: &str,
    config: &ExtractionConfig,
    pages: Option<&crate::core::layout_pages::LayoutPageSelection>,
    hooks: DocumentHooks<'_>,
) -> Result<ExtractedDocument> {
    super::validate_forced_ocr(config)?;

    let limits = config.security_limits.clone().unwrap_or_default();
    crate::core::mime::reject_encrypted_ooxml(std::io::Cursor::new(content), mime_type, &limits)?;
    let validated_mime = resolve_mime(MimeSource::Bytes(content), Some(mime_type), config).await?;
    let scoped_config = config.without_pdf_limit_for_other_formats(&validated_mime);
    let config = scoped_config.as_deref().unwrap_or(config);

    reject_legacy_office_without_feature(&validated_mime)?;

    if pages.is_some() && validated_mime != "application/pdf" {
        return Err(crate::XbergError::validation(
            "explicit layout-page selection accepts PDF input only".to_string(),
        ));
    }
    Box::pin(super::file::extract_bytes_with_extractor_and_layout_pages(
        content,
        shared,
        &validated_mime,
        config,
        pages,
        hooks,
    ))
    .await
}

#[cfg(test)]
mod declared_type_tests;

#[cfg(all(test, feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
mod ocr_cache_ttl_tests {
    use crate::core::config::{ExtractionConfig, OcrConfig};
    use crate::core::extractor::cacheability::ocr_result_cache_disabled;
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::ExtractedDocument;
    use serial_test::serial;
    use std::sync::{Arc, Mutex};

    const NAME: &str = "result-cache-recording-ocr";

    /// Records, on every recognition, whether the request turned the OCR result cache off.
    #[derive(Default)]
    struct Recording {
        disabled: Mutex<Vec<bool>>,
    }

    impl Plugin for Recording {
        fn name(&self) -> &str {
            NAME
        }
    }

    #[async_trait::async_trait]
    impl OcrBackend for Recording {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }

        fn supports_language(&self, _: &str) -> bool {
            true
        }

        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            self.disabled.lock().unwrap().push(ocr_result_cache_disabled());
            Ok(ExtractedDocument {
                content: "recognized text".to_string(),
                ..Default::default()
            })
        }
    }

    /// A PNG no earlier run can have cached: decoders ignore the bytes after its end.
    fn unique_png() -> Vec<u8> {
        let mut png = Vec::new();
        image::DynamicImage::new_rgb8(64, 64)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        png.extend_from_slice(&nonce.to_le_bytes());
        png
    }

    #[tokio::test]
    #[serial]
    async fn a_zero_cache_ttl_turns_the_ocr_result_cache_off_for_bytes_and_files() {
        let directory = tempfile::tempdir().unwrap();

        for (cache_ttl_secs, disabled) in [(Some(0), true), (Some(60), false)] {
            let config = ExtractionConfig {
                use_cache: true,
                cache_ttl_secs,
                ocr: Some(OcrConfig {
                    backend: NAME.to_string(),
                    ..Default::default()
                }),
                ..Default::default()
            };

            for from_file in [false, true] {
                let backend = Arc::new(Recording::default());
                let png = unique_png();
                let path = directory.path().join("page.png");
                std::fs::write(&path, &png).unwrap();

                let config = config
                    .clone()
                    .with_plugin_set(crate::plugins::set::PluginSet::with_cached_ocr_stand_in(
                        backend.clone(),
                    ));
                let read = if from_file {
                    crate::core::extractor::extract_file(&path, Some("image/png"), &config).await
                } else {
                    super::extract_bytes(&png, "image/png", &config).await
                };
                read.expect("image OCR succeeds");

                let seen = backend.disabled.lock().unwrap().clone();
                assert!(!seen.is_empty(), "the OCR backend must run, from_file: {from_file}");
                assert!(
                    seen.iter().all(|value| *value == disabled),
                    "ttl {cache_ttl_secs:?}, from_file {from_file}: {seen:?}"
                );
            }
        }
    }
}

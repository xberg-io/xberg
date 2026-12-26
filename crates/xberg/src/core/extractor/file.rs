//! File-based extraction operations.
//!
//! This module handles extraction from filesystem paths, including:
//! - MIME type detection and validation
//! - Legacy format conversion (DOC, PPT)
//! - File validation and reading
//! - Extraction pipeline orchestration

use super::cache_context::{CacheDependency, apply_context, context_unchanged, fingerprint};
use super::cache_key::{config_fingerprint, lifecycle_registry_generations, plugins_unchanged_since};
use super::mime_resolution::{MimeSource, reject_legacy_office_without_feature, resolve_mime};
use crate::Result;
use crate::XbergError;
use crate::core::config::ExtractionConfig;
use crate::engine::seams::{CacheBackend, CacheKey};
use crate::plugins::InternalDocumentExtractor;
use crate::plugins::registry::RegisteredDocumentExtractor;
use crate::types::ExtractedDocument;
use std::fs::File;
use std::path::Path;
use std::sync::Arc;
#[cfg(feature = "otel")]
use tracing::Instrument;

pub(super) fn ensure_builtin_extraction_method(doc: &mut crate::types::internal::InternalDocument, is_builtin: bool) {
    if !is_builtin {
        return;
    }

    let method = doc
        .metadata
        .additional
        .get(crate::types::metadata_keys::EXTRACTION_METHOD)
        .and_then(serde_json::Value::as_str)
        .and_then(crate::types::ExtractionMethod::from_metadata_value);
    if method.is_none() {
        doc.metadata.additional.insert(
            std::borrow::Cow::Borrowed(crate::types::metadata_keys::EXTRACTION_METHOD),
            serde_json::Value::String(crate::types::ExtractionMethod::Native.as_str().to_string()),
        );
    }
}

/// [`extract_file_deferring_write`] that publishes its own entry.
#[cfg(test)]
pub(crate) async fn extract_file_cached(
    path: impl AsRef<Path>,
    mime_type: Option<&str>,
    config: &ExtractionConfig,
    cache: Option<&Arc<dyn CacheBackend>>,
) -> Result<ExtractedDocument> {
    let mut unpublished = None;
    let result = extract_file_deferring_write(path, mime_type, config, cache, &mut unpublished).await;
    if let Some(entry) = unpublished {
        entry.publish(config).await;
    }
    result
}

/// [`extract_file_cached`] with the cache a default engine installs.
#[cfg(test)]
pub(crate) async fn extract_file(
    path: impl AsRef<Path>,
    mime_type: Option<&str>,
    config: &ExtractionConfig,
) -> Result<ExtractedDocument> {
    let cache: Arc<dyn CacheBackend> = Arc::new(crate::engine::seams::DiskCache::new());
    extract_file_cached(path, mime_type, config, Some(&cache)).await
}

/// Extract content from a file.
///
/// This is the main entry point for file-based extraction. It performs the following steps:
/// 1. Check `cache` for an existing result (if caching enabled)
/// 2. Detect or validate MIME type
/// 3. Select appropriate extractor from registry
/// 4. Extract content
/// 5. Run post-processing pipeline
/// 6. Hand the entry to store in `cache` back through `unpublished` (if caching enabled)
///
/// The write is left to the caller so that it happens outside `extraction_timeout_secs`, a batch
/// item's timer and the document slot: a slow backend must not fail a finished extraction.
///
/// # Arguments
///
/// * `path` - Path to the file to extract
/// * `mime_type` - Optional MIME type override. If None, will be auto-detected
/// * `config` - Extraction configuration
///
/// # Returns
///
/// An `ExtractedDocument` containing the extracted content and metadata.
///
/// # Errors
///
/// Returns `XbergError::Io` if the file doesn't exist (NotFound) or for other file I/O errors.
/// Returns `XbergError::UnsupportedFormat` if MIME type is not supported.
///
/// # Example
///
/// This function is crate-internal; the public entry point that reaches it is
/// [`crate::extract`] with a URI input.
///
/// ```rust,no_run
/// use xberg::{ExtractInput, ExtractionConfig, extract};
///
/// # async fn example() -> xberg::Result<()> {
/// let config = ExtractionConfig::default();
/// let output = extract(ExtractInput::from_uri("document.pdf"), &config).await?;
/// println!("Content: {}", output.results[0].content);
/// # Ok(())
/// # }
/// ```
#[cfg_attr(feature = "otel", tracing::instrument(
    name = "extract_file",
    skip(config, path, cache, unpublished),
    fields(
        { crate::telemetry::conventions::OPERATION } = crate::telemetry::conventions::operations::EXTRACT_FILE,
        { crate::telemetry::conventions::DOCUMENT_FILENAME } = tracing::field::Empty,
        { crate::telemetry::conventions::OTEL_STATUS_CODE } = tracing::field::Empty,
        { crate::telemetry::conventions::ERROR_TYPE } = tracing::field::Empty,
        { crate::telemetry::conventions::ERROR_MESSAGE } = tracing::field::Empty,
    )
))]
pub(crate) async fn extract_file_deferring_write(
    path: impl AsRef<Path>,
    mime_type: Option<&str>,
    config: &ExtractionConfig,
    cache: Option<&Arc<dyn CacheBackend>>,
    unpublished: &mut Option<PendingEntry>,
) -> Result<ExtractedDocument> {
    let path = path.as_ref();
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

    let ungated = extract_file_ungated(path, mime_type, config, cache, unpublished);
    let work: super::deadline::TimedWork<'_> = Box::pin(super::document_slot::scoped(config, ungated));
    let result = super::deadline::run_with_time_limit(config, work).await;
    if result.is_err() {
        *unpublished = None;
    }

    #[cfg(feature = "otel")]
    if let Err(ref e) = result {
        crate::telemetry::spans::record_error_on_current_span(e);
    }

    result
}

async fn extract_file_ungated(
    path: &Path,
    mime_type: Option<&str>,
    config: &ExtractionConfig,
    cache: Option<&Arc<dyn CacheBackend>>,
    unpublished: &mut Option<PendingEntry>,
) -> Result<ExtractedDocument> {
    #[cfg(feature = "otel")]
    {
        let span = tracing::Span::current();
        span.record(
            crate::telemetry::conventions::DOCUMENT_FILENAME,
            crate::telemetry::spans::sanitize_path(path),
        );
    }

    let detected_mime = Box::pin(resolve_mime(MimeSource::Path(path), mime_type, config)).await?;
    reject_legacy_office_without_feature(&detected_mime)?;

    let scoped_config = config.without_pdf_limit_for_other_formats(&detected_mime);
    let config = scoped_config.as_deref().unwrap_or(config);
    let mime = detected_mime.as_str();
    crate::core::runtime::pin_boxed(move || stage_file_with_extractor(path, mime, config, cache, unpublished)).await
}

/// [`stage_file_with_extractor`] that publishes its own entry.
// Callers are feature-gated, so a narrow build compiles this with no users. ~keep
#[allow(dead_code)]
#[cfg(test)]
pub(in crate::core::extractor) async fn extract_file_with_extractor(
    path: &Path,
    mime_type: &str,
    config: &ExtractionConfig,
    cache: Option<&Arc<dyn CacheBackend>>,
) -> Result<ExtractedDocument> {
    let mut unpublished = None;
    let result = stage_file_with_extractor(path, mime_type, config, cache, &mut unpublished).await;
    if let Some(entry) = unpublished {
        entry.publish(config).await;
    }
    result
}

/// Extract a file of a resolved MIME type, serving it from `cache` or leaving in `unpublished` the
/// entry to store there.
async fn stage_file_with_extractor(
    path: &Path,
    mime_type: &str,
    config: &ExtractionConfig,
    cache: Option<&Arc<dyn CacheBackend>>,
    unpublished: &mut Option<PendingEntry>,
) -> Result<ExtractedDocument> {
    crate::core::runtime::pin_boxed(move || {
        super::cacheability::scope(extract_file_and_stage(path, mime_type, config, cache, unpublished))
    })
    .await
}

/// The entry a path input missed, to publish once its extraction has returned.
pub(crate) struct PendingEntry {
    backend: Arc<dyn CacheBackend>,
    digest: String,
    data: Vec<u8>,
}

impl PendingEntry {
    /// Store the entry. `config` is the one of the request that produced it.
    pub(crate) async fn publish(self, config: &ExtractionConfig) {
        let key = CacheKey::for_request(&self.digest, config);
        self.backend.put(&key, self.data, key.max_age).await;
        tracing::debug!(cache_key = %self.digest, "Extraction cache write");
    }
}

async fn extract_file_and_stage(
    path: &Path,
    mime_type: &str,
    config: &ExtractionConfig,
    cache: Option<&Arc<dyn CacheBackend>>,
    unpublished: &mut Option<PendingEntry>,
) -> Result<ExtractedDocument> {
    let extraction = Box::pin(extract_file_scoped(path, mime_type, config, cache));
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    let extraction = Box::pin(super::cacheability::with_ocr_request(
        config.runtime.cancel_token.as_ref(),
        config.use_cache && config.cache_ttl_secs != Some(0),
        extraction,
    ));
    let (document, pending) = extraction.await?;

    // The OCR request validates the model files as it ends, so this check waits for it. ~keep
    *unpublished = pending.filter(|_| super::cacheability::can_publish_outer_result());

    Ok(document)
}

/// Run blocking cache I/O off the async runtime's workers.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
async fn run_cache_io<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(work).await.map_err(|error| {
        tracing::error!(%error, "extraction cache I/O task failed");
        XbergError::Other("Extraction cache I/O task failed".to_string())
    })
}

#[cfg(any(not(feature = "tokio-runtime"), target_arch = "wasm32"))]
async fn run_cache_io<T>(work: impl FnOnce() -> T) -> Result<T> {
    Ok(work())
}

/// The key a path input is cached under: its content, the config, the file name, which extractors
/// read (a source file's language comes from its extension), and the cache version, since a
/// [`CacheBackend`] gets the digest as it is and may outlive the release that wrote an entry. The
/// directory, size and modification time are left out, so identical files of one name share an
/// entry.
fn path_cache_key(path: &Path, content_hash: &str, config_hash: &blake3::Hash) -> String {
    let mut request = blake3::Hasher::new();
    request.update(crate::cache::version::cache_version_tag().as_bytes());
    request.update(config_hash.as_bytes());
    request.update(path.file_name().unwrap_or_default().as_encoded_bytes());
    format!("{content_hash}_{}", request.finalize().to_hex())
}

/// [`extract_file_uncached`] for an input that has no cache key.
async fn extract_unpublished(
    path: &Path,
    mime_type: &str,
    config: &ExtractionConfig,
) -> Result<(ExtractedDocument, Option<PendingEntry>)> {
    let result = crate::core::runtime::pin_boxed(|| extract_file_uncached(path, mime_type, config)).await?;
    Ok((result, None))
}

async fn extract_file_scoped(
    path: &Path,
    mime_type: &str,
    config: &ExtractionConfig,
    cache: Option<&Arc<dyn CacheBackend>>,
) -> Result<(ExtractedDocument, Option<PendingEntry>)> {
    let config = config.normalized();
    let config = config.as_ref();
    let Some(cache) = cache.filter(|_| config.use_cache && config.cache_ttl_secs != Some(0)) else {
        return extract_unpublished(path, mime_type, config).await;
    };

    // The key names the registered built-ins, so they are registered before it is derived. ~keep
    crate::core::pipeline::prepare_extraction_cache_lifecycle(config).await?;
    let plugins = lifecycle_registry_generations(config.plugins());

    let Some(config_hash) = config_fingerprint(config, Some(mime_type)) else {
        return extract_unpublished(path, mime_type, config).await;
    };

    let hash_path = path.to_path_buf();
    let content_hash = run_cache_io(move || crate::cache::blake3_hash_file(&hash_path)).await??;
    let dependencies = [CacheDependency::for_config(config, Some(mime_type))];
    let context = fingerprint(&dependencies, config.runtime.cancel_token.as_ref()).await?;
    let Some(cache_key) = apply_context(Some(path_cache_key(path, &content_hash, &config_hash)), &context) else {
        return extract_unpublished(path, mime_type, config).await;
    };

    let cached = cache.get_or_miss(&CacheKey::for_request(&cache_key, config)).await;
    if let Some(data) = cached {
        match deserialize_extraction_cache_entry(&data) {
            Ok(entry) => {
                if super::cacheability::is_cacheable() {
                    tracing::debug!(cache_key = %cache_key, "Extraction cache hit");
                    return Ok((entry.result, None));
                }
            }
            Err(error) => {
                tracing::warn!(
                    { crate::telemetry::conventions::OPERATION } =
                        crate::telemetry::conventions::operations::CACHE_LOOKUP,
                    { crate::telemetry::conventions::CACHE_KEY } = cache_key.as_str(),
                    error = %error,
                    "Failed to decode extraction cache entry; re-extracting and replacing it"
                );
            }
        }
    }

    let result = crate::core::runtime::pin_boxed(|| extract_file_uncached(path, mime_type, config)).await?;

    // A soft stop at the time limit leaves a partial document, which must not be served later. ~keep
    let stopped_early = config
        .runtime
        .cancel_token
        .as_ref()
        .is_some_and(crate::cancellation::CancellationToken::result_is_partial);
    let mut pending = None;
    if super::cacheability::can_publish_outer_result()
        && !stopped_early
        && plugins_unchanged_since(config.plugins(), plugins)
        && context_unchanged(&dependencies, config.runtime.cancel_token.as_ref(), &context).await
        && super::cacheability::can_publish_outer_result()
    {
        match serialize_extraction_cache_entry(&result) {
            Ok(data) => {
                pending = Some(PendingEntry {
                    backend: Arc::clone(cache),
                    digest: cache_key,
                    data,
                });
            }
            Err(error) => {
                tracing::warn!(
                    { crate::telemetry::conventions::OPERATION } =
                        crate::telemetry::conventions::operations::CACHE_WRITE,
                    { crate::telemetry::conventions::CACHE_KEY } = cache_key.as_str(),
                    error = %error,
                    "Failed to encode extraction cache entry; the result will not be cached"
                );
            }
        }
    }

    Ok((result, pending))
}

#[derive(serde::Deserialize)]
struct ExtractionCacheEntry {
    result: ExtractedDocument,
}

#[derive(serde::Serialize)]
struct ExtractionCacheEntryRef<'a> {
    result: &'a ExtractedDocument,
}

fn serialize_extraction_cache_entry(
    result: &ExtractedDocument,
) -> std::result::Result<Vec<u8>, rmp_serde::encode::Error> {
    // Named fields preserve internally tagged document nodes. Schema-version changes make earlier bare
    // payloads unreachable. ~keep
    rmp_serde::to_vec_named(&ExtractionCacheEntryRef { result })
}

fn deserialize_extraction_cache_entry(
    data: &[u8],
) -> std::result::Result<ExtractionCacheEntry, rmp_serde::decode::Error> {
    let mut entry: ExtractionCacheEntry = rmp_serde::from_slice(data)?;
    crate::rendering::table_math::drop_invalid_cached_annotations(&mut entry.result);
    Ok(entry)
}

/// Whether an extractor failure is eligible for the extractor fallback chain (#217).
///
/// Only failures indicating that *this* extractor could not handle the input in a
/// way another registered extractor for the same MIME type plausibly could are
/// eligible:
///
/// - [`XbergError::UnsupportedFormat`] — the extractor determined, past MIME-based
///   selection, that it does not actually support this content (e.g. a container
///   format that only handles some of its own sub-variants).
/// - [`XbergError::Plugin`] — a third-party extractor's own reported failure. That
///   is a property of the plugin, not necessarily of the document.
/// - [`XbergError::Inference`] and [`XbergError::AsyncRuntime`] — the extractor's own model or
///   worker task failed, which says nothing about the document.
/// - An all-page OCR failure previously reported as a plugin failure.
///
/// Other errors are treated as hard failures and are *not* retried with a
/// lower-priority extractor. In particular [`XbergError::Parsing`] (a corrupt
/// archive) and [`XbergError::Encrypted`] mean the document itself is the
/// problem: every other extractor registered for the same MIME type would
/// almost certainly fail identically, so cascading through them would only add
/// latency before producing a confusing final error (e.g. a generic archive
/// extractor's error swallowing the specific "wrong password" message from the
/// primary one).
fn is_extractor_fallback_eligible(error: &XbergError) -> bool {
    matches!(
        error,
        XbergError::UnsupportedFormat(_)
            | XbergError::Plugin { .. }
            | XbergError::Inference { .. }
            | XbergError::AsyncRuntime { .. }
    ) || error.is_all_page_ocr_failure()
}

/// Reads the head of `path` for plain-text recovery, bounded by the content budget.
fn read_for_recovery(path: &Path, config: &ExtractionConfig) -> Option<bytes::Bytes> {
    use std::io::Read;
    let mut content = Vec::new();
    File::open(path)
        .and_then(|file| file.take(super::lenient::read_budget(config)).read_to_end(&mut content))
        .ok()?;
    Some(content.into())
}

/// Extract without caching logic.
///
/// Fetches extractor candidates for `mime_type` from the
/// [`crate::plugins::registry::DocumentExtractorRegistry`] of the config's plugin set and delegates the
/// dispatch/fallback logic to [`extract_with_candidates`].
async fn extract_file_uncached(path: &Path, mime_type: &str, config: &ExtractionConfig) -> Result<ExtractedDocument> {
    crate::core::config::concurrency::init_thread_pools(None);

    crate::extractors::ensure_initialized_in(config.plugins())?;

    let candidates = {
        let registry = config.plugins().extractors();
        let registry_read = registry.read();
        registry_read.get_candidates(path, mime_type)
    };

    extract_with_candidates(DocumentSource::Path(path), mime_type, config, candidates).await
}

/// What the extractor candidates read.
pub(super) enum DocumentSource<'a> {
    /// A file on disk.
    Path(&'a Path),
    /// An in-memory payload.
    Bytes {
        content: &'a [u8],
        /// The same payload as a shared handle, when the caller holds one.
        shared: Option<&'a bytes::Bytes>,
        /// Receives the extractor's document as it was before the pipeline rendered it.
        keep_document: Option<&'a mut Option<crate::types::internal::InternalDocument>>,
        /// Added to the extractor's document before the pipeline runs.
        supplement: Option<&'a super::DocumentSupplement>,
    },
}

/// Tries every extractor `candidates` in order (highest priority first,
/// see [`crate::plugins::registry::DocumentExtractorRegistry::get_candidates`]),
/// falling back to the next candidate only when the failure is
/// [fallback-eligible](is_extractor_fallback_eligible) (#217). A
/// `ProcessingWarning` records which extractor ultimately ran and why whenever a
/// higher-priority extractor was tried and failed first. The last failure may still be
/// recovered as plain text (see [`super::lenient`]).
///
/// Parameterized on `candidates` rather than fetching them itself so callers
/// (in particular tests) can supply candidates from a local registry instead
/// of the process-global one, without racing concurrently running extraction
/// paths that self-heal the global registry only when it is observed
/// completely empty (see `crate::extractors::ensure_initialized`).
pub(super) async fn extract_with_candidates(
    mut source: DocumentSource<'_>,
    mime_type: &str,
    config: &ExtractionConfig,
    candidates: Vec<RegisteredDocumentExtractor>,
) -> Result<ExtractedDocument> {
    if candidates.is_empty() {
        return Err(XbergError::UnsupportedFormat(mime_type.to_string()));
    }

    let candidate_count = candidates.len();
    let mut last_error = None;

    for (index, candidate) in candidates.into_iter().enumerate() {
        let extractor: Arc<dyn InternalDocumentExtractor> = Arc::new(candidate.clone());
        #[cfg(feature = "otel")]
        let extractor: Arc<dyn InternalDocumentExtractor> = Arc::new(
            crate::plugins::extractor::instrumented::InstrumentedExtractor::new(extractor),
        );

        let run_extractor = || async {
            match &source {
                DocumentSource::Path(path) => extractor.extract_path(path, mime_type, config).await,
                DocumentSource::Bytes {
                    shared: Some(shared), ..
                } => extractor.extract_shared((*shared).clone(), mime_type, config).await,
                DocumentSource::Bytes { content, .. } => extractor.extract_content(content, mime_type, config).await,
            }
        };
        // The extraction stage span wraps only the extractor invocation — post-processing
        // is covered by `run_pipeline` below and must not be nested inside it.
        let extraction = async {
            #[cfg(feature = "otel")]
            {
                let stage_span = crate::telemetry::spans::extraction_stage_span(extractor.name(), extractor.priority());
                Box::pin(run_extractor()).instrument(stage_span).await
            }
            #[cfg(not(feature = "otel"))]
            Box::pin(run_extractor()).await
        };
        let extraction = async {
            crate::core::runtime::contain_panic("extractor", extraction)
                .await
                .and_then(|result| result)
        };
        #[cfg(all(
            feature = "pdf",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        let (extraction, placement) = crate::extraction::image_ocr::pdf_gap::capture(
            candidate.is_builtin()
                && mime_type == "application/pdf"
                && (crate::extraction::image_ocr::pdf_gap::eligible(config) || config.runs_ocr_on_embedded_images()),
            extraction,
        )
        .await;
        #[cfg(not(all(
            feature = "pdf",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        )))]
        let extraction = extraction.await;

        match extraction {
            Ok(mut doc) => {
                ensure_builtin_extraction_method(&mut doc, candidate.is_builtin());
                if index > 0 {
                    let name = candidate.plugin().name();
                    crate::core::diagnostics::push_warning(
                        &mut doc.processing_warnings,
                        "extractor-fallback",
                        format!(
                            "extractor '{name}' handled this document for MIME type '{mime_type}' after \
                             {index} higher-priority extractor(s) failed"
                        ),
                    );
                }
                if let DocumentSource::Bytes {
                    keep_document: Some(keep),
                    ..
                } = &mut source
                {
                    **keep = Some(doc.clone());
                }
                if let DocumentSource::Bytes {
                    supplement: Some(supplement),
                    ..
                } = &source
                {
                    supplement.apply(&mut doc);
                }
                let builtin_extractor = candidate.is_builtin().then(|| candidate.builtin_kind());
                let result = crate::core::runtime::pin_boxed(|| {
                    crate::core::pipeline::run_pipeline_from_extractor(
                        doc,
                        config,
                        builtin_extractor,
                        #[cfg(all(
                            feature = "pdf",
                            feature = "ocr",
                            feature = "tokio-runtime",
                            not(target_arch = "wasm32")
                        ))]
                        placement,
                    )
                })
                .await?;
                return Ok(result);
            }
            Err(e) if index + 1 < candidate_count && is_extractor_fallback_eligible(&e) => {
                tracing::debug!(
                    "Extractor '{}' failed for MIME type '{}' with a fallback-eligible error, \
                     trying the next candidate: {}",
                    candidate.plugin().name(),
                    mime_type,
                    e
                );
                last_error = Some(e);
            }
            Err(e) => {
                let Some(reason) = super::lenient::recovery_reason(&e, mime_type, config) else {
                    return Err(e);
                };
                return match source {
                    DocumentSource::Path(path) => match read_for_recovery(path, config) {
                        Some(content) => {
                            super::lenient::extract_plain_text(
                                &content,
                                Some(&content),
                                mime_type,
                                config,
                                &reason,
                                None,
                            )
                            .await
                        }
                        None => Err(e),
                    },
                    DocumentSource::Bytes {
                        content,
                        shared,
                        supplement,
                        ..
                    } => {
                        super::lenient::extract_plain_text(content, shared, mime_type, config, &reason, supplement)
                            .await
                    }
                };
            }
        }
    }

    Err(last_error.unwrap_or_else(|| XbergError::UnsupportedFormat(mime_type.to_string())))
}

#[cfg(all(test, feature = "tokio-runtime", not(target_arch = "wasm32")))]
mod recording_cache {
    use super::{CacheBackend, CacheKey, Result};

    /// An in-memory [`CacheBackend`] that counts the writes it receives.
    #[derive(Default)]
    pub(super) struct RecordingCache {
        entries: std::sync::Mutex<std::collections::HashMap<String, Vec<u8>>>,
        puts: std::sync::atomic::AtomicUsize,
    }

    impl RecordingCache {
        pub(super) fn digests(&self) -> Vec<String> {
            self.entries.lock().unwrap().keys().cloned().collect()
        }

        #[cfg(feature = "ocr")]
        pub(super) fn puts(&self) -> usize {
            self.puts.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    #[async_trait::async_trait]
    impl CacheBackend for RecordingCache {
        async fn get(&self, key: &CacheKey<'_>) -> Result<Option<bytes::Bytes>> {
            let entries = self.entries.lock().unwrap();
            Ok(entries.get(key.digest).cloned().map(bytes::Bytes::from))
        }

        async fn put(&self, key: &CacheKey<'_>, value: Vec<u8>, _ttl: Option<std::time::Duration>) {
            self.puts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.entries.lock().unwrap().insert(key.digest.to_string(), value);
        }
    }
}

#[cfg(all(test, feature = "tokio-runtime", not(target_arch = "wasm32")))]
mod tests {
    #[tokio::test]
    async fn cache_io_runs_off_the_calling_thread() {
        let caller = std::thread::current().id();
        let worker = super::run_cache_io(|| std::thread::current().id()).await.unwrap();
        assert_ne!(worker, caller);
    }

    #[tokio::test]
    async fn offloaded_file_hash_matches_the_direct_hash() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("doc.txt");
        std::fs::write(&file, b"hash me off the runtime").unwrap();

        let direct = crate::cache::blake3_hash_file(&file).unwrap();
        let owned = file.clone();
        let offloaded = super::run_cache_io(move || crate::cache::blake3_hash_file(&owned))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(offloaded, direct);
    }

    use super::recording_cache::RecordingCache;

    #[tokio::test]
    async fn a_path_digest_names_the_cache_version() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("doc.txt");
        std::fs::write(&file, "versioned digest").unwrap();
        // A set of its own, so a plugin another test registers does not turn caching off.
        let config = ExtractionConfig {
            use_cache: true,
            ..Default::default()
        }
        .with_plugin_set(std::sync::Arc::new(crate::plugins::set::PluginSet::cached_for_test()));
        let recording = std::sync::Arc::new(RecordingCache::default());
        let cache: std::sync::Arc<dyn CacheBackend> = recording.clone();

        super::extract_file_cached(&file, Some("text/plain"), &config, Some(&cache))
            .await
            .unwrap();

        let normalized = config.normalized();
        let config_hash = super::config_fingerprint(normalized.as_ref(), Some("text/plain")).unwrap();
        let mut request = blake3::Hasher::new();
        request.update(crate::cache::version::cache_version_tag().as_bytes());
        request.update(config_hash.as_bytes());
        request.update(b"doc.txt");
        let content_hash = crate::cache::blake3_hash_file(&file).unwrap();
        let key = format!("{content_hash}_{}", request.finalize().to_hex());
        let dependencies = [super::CacheDependency::for_config(
            normalized.as_ref(),
            Some("text/plain"),
        )];
        let context = super::fingerprint(&dependencies, None).await.unwrap();
        assert_eq!(
            recording.digests(),
            [super::apply_context(Some(key), &context).unwrap()]
        );
    }

    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn file_cache_publication_waits_for_request_model_validation() {
        use crate::core::config::ExtractInput;
        use crate::plugins::{DocumentExtractor, Plugin};

        const MIME: &str = "application/x-xberg-model-validation-cache-test";
        const NAME: &str = "model-validation-cache-test-extractor";

        /// Reads a model through the request, then optionally replaces it before the request ends.
        struct ReadsModel {
            model: std::path::PathBuf,
            change: bool,
        }

        impl Plugin for ReadsModel {
            fn name(&self) -> &str {
                NAME
            }
        }

        #[async_trait::async_trait]
        impl DocumentExtractor for ReadsModel {
            async fn extract(&self, _input: ExtractInput, _config: &ExtractionConfig) -> Result<ExtractedDocument> {
                crate::core::extractor::cacheability::request_model_digest(&self.model)?;
                if self.change {
                    std::fs::write(&self.model, b"two")?;
                }
                Ok(ExtractedDocument {
                    content: "read".to_string(),
                    mime_type: Cow::Borrowed("text/plain"),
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

        let directory = tempdir().unwrap();
        let model = directory.path().join("eng.traineddata");
        let path = directory.path().join("input.bin");
        std::fs::write(&path, b"model validation").unwrap();
        let plugins = std::sync::Arc::new(crate::plugins::set::PluginSet::cached_for_test());
        let config = ExtractionConfig {
            use_cache: true,
            ..Default::default()
        }
        .with_plugin_set(plugins.clone());

        for (change, puts) in [(false, 1), (true, 0)] {
            std::fs::write(&model, b"one").unwrap();
            plugins
                .register_document_extractor(std::sync::Arc::new(ReadsModel {
                    model: model.clone(),
                    change,
                }))
                .unwrap();
            let recording = std::sync::Arc::new(RecordingCache::default());
            let cache: std::sync::Arc<dyn CacheBackend> = recording.clone();

            let result = extract_file_with_extractor(&path, MIME, &config, Some(&cache)).await;
            plugins.unregister_document_extractor(NAME).unwrap();

            assert_eq!(result.unwrap().content, "read");
            assert_eq!(recording.puts(), puts, "model changed during the run: {change}");
        }
    }

    #[cfg(all(feature = "redaction", feature = "tokio-runtime"))]
    #[tokio::test]
    async fn should_reread_the_findings_file_when_the_same_file_is_extracted_again() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("doc.txt");
        std::fs::write(&file, "alpha bravo charlie").unwrap();
        let findings = directory.path().join("findings.json");
        let config = ExtractionConfig {
            cache_namespace: Some(format!("findings-reread-{}", std::process::id())),
            redaction: Some(crate::core::config::redaction::RedactionConfig {
                findings_path: Some(findings.clone()),
                ..Default::default()
            }),
            ..Default::default()
        };

        std::fs::write(&findings, r#"[{"label":"secret","text":"alpha"}]"#).unwrap();
        let first = crate::core::extractor::extract_file(&file, Some("text/plain"), &config)
            .await
            .unwrap();
        assert!(!first.content.contains("alpha"), "{}", first.content);
        assert!(first.content.contains("bravo"), "{}", first.content);

        std::fs::write(&findings, r#"[{"label":"secret","text":"bravo"}]"#).unwrap();
        let second = crate::core::extractor::extract_file(&file, Some("text/plain"), &config)
            .await
            .unwrap();
        assert!(!second.content.contains("bravo"), "{}", second.content);
        assert!(second.content.contains("alpha"), "{}", second.content);
    }

    use super::*;
    use crate::cache::GenericCache;
    use crate::types::{ContentLayer, DocumentNode, DocumentStructure, GridCell, NodeContent, Table, TableGrid};
    use std::borrow::Cow;
    use tempfile::tempdir;

    fn structured_table_document() -> ExtractedDocument {
        let grid = TableGrid {
            rows: 2,
            cols: 2,
            cells: vec![GridCell {
                content: "Name".to_string(),
                row: 0,
                col: 0,
                row_span: 1,
                col_span: 1,
                is_header: true,
                bbox: None,
                heading_level: None,
                style_name: None,
            }],
        };

        ExtractedDocument {
            content: "| Name | Age |\n| --- | --- |\n| Ada | 36 |".to_string(),
            mime_type: Cow::Borrowed("application/pdf"),
            tables: vec![std::sync::Arc::new(Table {
                cells: vec![vec!["Name".to_string(), "Age".to_string()]],
                page_number: 1,
                ..Default::default()
            })],
            document: Some(DocumentStructure {
                nodes: vec![DocumentNode {
                    id: "table-0".to_string(),
                    content: NodeContent::Table { grid },
                    parent: None,
                    children: Vec::new(),
                    content_layer: ContentLayer::Body,
                    page: Some(1),
                    page_end: None,
                    bbox: None,
                    annotations: Vec::new(),
                    attributes: None,
                }],
                source_format: Some("pdf".to_string()),
                relationships: Vec::new(),
                node_types: vec!["table".to_string()],
            }),
            ..Default::default()
        }
    }

    #[test]
    fn should_read_structured_table_document_from_written_extraction_cache_entry() {
        let directory = tempdir().unwrap();
        let cache = GenericCache::new(
            "extraction-regression".to_string(),
            Some(directory.path().to_string_lossy().into_owned()),
            1.0,
            10.0,
            0.0,
        )
        .unwrap();
        let expected = structured_table_document();
        let encoded = serialize_extraction_cache_entry(&expected).unwrap();
        cache.set_default("structured-table", encoded, None).unwrap();

        let stored = cache
            .get_default("structured-table", None)
            .unwrap()
            .expect("the disk-backed cache entry should exist");
        let actual = deserialize_extraction_cache_entry(&stored)
            .expect("a written structured extraction result should be a cache hit");

        assert_eq!(actual.result.content, expected.content);
        assert_eq!(actual.result.document, expected.document);
        assert_eq!(actual.result.tables[0].cells, expected.tables[0].cells);
    }

    #[test]
    fn a_cached_file_result_drops_cell_annotations_that_do_not_fit_their_table() {
        use crate::rendering::table_math::test_support::superscript_table;

        let written = ExtractedDocument {
            tables: vec![
                std::sync::Arc::new(superscript_table(1)),
                std::sync::Arc::new(superscript_table(0)),
            ],
            ..Default::default()
        };
        let encoded = serialize_extraction_cache_entry(&written).unwrap();

        let actual = deserialize_extraction_cache_entry(&encoded).expect("the written entry reads back");

        assert_eq!(actual.result.tables[0].cell_annotations, Vec::new());
        assert_eq!(
            actual.result.tables[1].cell_annotations,
            superscript_table(0).cell_annotations
        );
    }

    #[test]
    fn a_torn_extraction_cache_entry_decodes_to_a_miss() {
        let directory = tempdir().unwrap();
        let cache = GenericCache::new(
            "extraction-torn".to_string(),
            Some(directory.path().to_string_lossy().into_owned()),
            1.0,
            10.0,
            0.0,
        )
        .unwrap();
        let encoded = serialize_extraction_cache_entry(&structured_table_document()).unwrap();
        assert!(deserialize_extraction_cache_entry(&encoded).is_ok());
        for keep in [0, 1, encoded.len() / 2, encoded.len() - 1] {
            cache.set_default("torn", encoded[..keep].to_vec(), None).unwrap();
            let stored = cache
                .get_default("torn", None)
                .unwrap()
                .expect("the torn file is present");
            assert!(
                deserialize_extraction_cache_entry(&stored).is_err(),
                "a {keep}-byte prefix decoded as a cache hit"
            );
        }
    }

    #[test]
    fn should_reject_compact_entry_and_read_named_replacement() {
        let directory = tempdir().unwrap();
        let cache = GenericCache::new(
            "extraction-migration".to_string(),
            Some(directory.path().to_string_lossy().into_owned()),
            1.0,
            10.0,
            0.0,
        )
        .unwrap();
        let expected = ExtractedDocument {
            content: "legacy compact entry".to_string(),
            mime_type: Cow::Borrowed("text/plain"),
            ..Default::default()
        };
        cache
            .set_default("legacy-compact", rmp_serde::to_vec(&expected).unwrap(), None)
            .unwrap();

        let legacy = cache.get_default("legacy-compact", None).unwrap().unwrap();
        assert!(deserialize_extraction_cache_entry(&legacy).is_err());

        cache
            .set_default(
                "legacy-compact",
                serialize_extraction_cache_entry(&expected).unwrap(),
                None,
            )
            .unwrap();
        let replacement = cache.get_default("legacy-compact", None).unwrap().unwrap();
        let actual = deserialize_extraction_cache_entry(&replacement).unwrap();

        assert_eq!(actual.result.content, expected.content);
        assert_eq!(actual.result.mime_type, expected.mime_type);
    }

    #[test]
    fn a_cached_result_returns_the_kept_text_layer() {
        let page = |page_number: u32, native_content: Option<&str>| crate::types::PageContent {
            page_number,
            content: format!("page {page_number} text"),
            tables: Vec::new(),
            image_indices: Vec::new(),
            image_preprocessing: None,
            hierarchy: None,
            is_blank: None,
            layout_regions: Vec::new(),
            speaker_notes: None,
            section_name: None,
            sheet_name: None,
            ocr_confidence: None,
            native_content: native_content.map(str::to_string),
            geometry: None,
            viewports: Vec::new(),
        };
        let expected = ExtractedDocument {
            content: "page 1 text\n\npage 2 text".to_string(),
            mime_type: Cow::Borrowed("application/pdf"),
            pages: Some(vec![page(1, Some("Ref KX-204")), page(2, None)]),
            ..Default::default()
        };

        let encoded = serialize_extraction_cache_entry(&expected).unwrap();
        let actual = deserialize_extraction_cache_entry(&encoded).expect("the written entry reads back");

        let pages = actual.result.pages.expect("the cached result has pages");
        assert_eq!(pages[0].native_content.as_deref(), Some("Ref KX-204"));
        assert_eq!(pages[1].native_content, None);
        assert_eq!(pages[1].content, "page 2 text");
    }

    #[cfg(feature = "redaction")]
    #[tokio::test]
    async fn an_edited_findings_file_applies_to_a_path_input_with_caching_on() {
        let directory = tempdir().unwrap();
        let document = directory.path().join("document.txt");
        let findings = directory.path().join("findings.json");
        std::fs::write(&document, "Zarnak Quorlim").unwrap();
        let config = ExtractionConfig {
            use_cache: true,
            cache_namespace: Some(format!("findings-file-{}", std::process::id())),
            redaction: Some(crate::core::config::RedactionConfig {
                findings_path: Some(findings.clone()),
                ..Default::default()
            }),
            ..Default::default()
        }
        .with_plugin_set(std::sync::Arc::new(crate::plugins::set::PluginSet::cached_for_test()));

        std::fs::write(&findings, r#"[{"label":"PERSON","text":"Zarnak"}]"#).unwrap();
        let first = extract_file(&document, Some("text/plain"), &config).await.unwrap();
        std::fs::write(&findings, r#"[{"label":"PERSON","text":"Quorlim"}]"#).unwrap();
        let second = extract_file(&document, Some("text/plain"), &config).await.unwrap();

        assert_eq!(first.content.trim_end(), "[REDACTED] Quorlim");
        assert_eq!(second.content.trim_end(), "Zarnak [REDACTED]");
    }

    #[tokio::test]
    async fn should_reject_non_regular_file_before_extraction() {
        let directory = tempdir().unwrap();
        let config = ExtractionConfig::default();

        let error = extract_file(directory.path(), Some("text/plain"), &config)
            .await
            .expect_err("a directory is not a document file");

        assert!(matches!(
            error,
            XbergError::Validation { message, .. } if message == "Extraction input must be a regular file"
        ));
    }

    #[tokio::test]
    async fn should_report_missing_file_before_invalid_ocr_configuration() {
        let directory = tempdir().unwrap();
        let missing_file = directory.path().join("missing.txt");
        let config = ExtractionConfig {
            ocr_mode: crate::OcrMode::Force,
            ocr: Some(crate::OcrConfig {
                enabled: false,
                ..Default::default()
            }),
            ..Default::default()
        };

        let error = extract_file(&missing_file, None, &config)
            .await
            .expect_err("a missing file must fail before OCR configuration validation");

        assert!(matches!(
            error,
            XbergError::Io(source) if source.kind() == std::io::ErrorKind::NotFound
        ));
    }

    const DEPENDENCY_CHECK_CHILD_ROOT: &str = "XBERG_FILE_DEPENDENCY_CHECK_CHILD";

    /// A late post-processor that cancels the caller's token once armed, so only the dependency
    /// check made after extraction sees a cancelled token.
    #[derive(Default)]
    struct CancelsArmedToken(std::sync::Mutex<Option<crate::cancellation::CancellationToken>>);

    impl crate::plugins::Plugin for CancelsArmedToken {
        fn name(&self) -> &str {
            "cancels-the-caller-token-for-a-file"
        }
    }

    #[async_trait::async_trait]
    impl crate::plugins::PostProcessor for CancelsArmedToken {
        async fn process(&self, _result: &mut ExtractedDocument, _config: &ExtractionConfig) -> Result<()> {
            if let Some(token) = self.0.lock().unwrap().as_ref() {
                token.cancel();
            }
            Ok(())
        }

        fn processing_stage(&self) -> crate::plugins::ProcessingStage {
            crate::plugins::ProcessingStage::Late
        }
    }

    #[test]
    fn a_failed_dependency_check_keeps_the_file_result_and_skips_the_cache_write() {
        let module = module_path!().split_once("::").expect("crate module prefix").1;
        let child = format!("{module}::a_failed_dependency_check_keeps_the_file_result_child");
        let root = tempdir().unwrap();
        crate::utils::test_support::run_child_test(&child, DEPENDENCY_CHECK_CHILD_ROOT, root.path(), |command| {
            command.env("XBERG_CACHE_DIR", root.path());
        });
    }

    #[tokio::test]
    #[ignore = "run in an isolated subprocess by the file dependency-check test"]
    async fn a_failed_dependency_check_keeps_the_file_result_child() {
        let Some(root) = crate::utils::test_support::child_test_root(DEPENDENCY_CHECK_CHILD_ROOT) else {
            return;
        };
        let entries = || {
            std::fs::read_dir(root.join("extraction"))
                .unwrap()
                .filter(|entry| {
                    entry
                        .as_ref()
                        .unwrap()
                        .path()
                        .extension()
                        .is_some_and(|ext| ext == "msgpack")
                })
                .count()
        };
        let processor = std::sync::Arc::new(CancelsArmedToken::default());
        let plugins = std::sync::Arc::new(crate::plugins::set::PluginSet::cached_for_test());
        plugins.register_post_processor(processor.clone()).unwrap();
        let token = crate::cancellation::CancellationToken::new();
        let config = ExtractionConfig {
            use_cache: true,
            runtime: crate::core::config::ExtractionRuntime::with_token(token.clone()),
            ..Default::default()
        };
        let mut config = config;
        config.runtime.plugins = Some(plugins.clone());
        let stored = root.join("stored.txt");
        std::fs::write(&stored, "stored file").unwrap();
        let unchecked = root.join("unchecked.txt");
        std::fs::write(&unchecked, "unchecked file").unwrap();

        extract_file(&stored, Some("text/plain"), &config).await.unwrap();
        assert_eq!(entries(), 1, "the file route writes when the check passes");

        *processor.0.lock().unwrap() = Some(token.clone());
        let document = extract_file(&unchecked, Some("text/plain"), &config)
            .await
            .expect("a failed dependency check must not discard a file result");
        assert!(token.is_cancelled());
        assert_eq!(document.content.trim(), "unchecked file");
        assert_eq!(entries(), 1);
    }
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
fn borrowed_csv_offloads(content: &[u8], mime_type: &str) -> bool {
    super::lenient::is_csv_mime(mime_type)
        && crate::extractors::csv::offloads_borrowed(content.len())
        && crate::core::runtime::current_global_runtime().is_some()
}

#[cfg(not(all(feature = "tokio-runtime", not(target_arch = "wasm32"))))]
fn borrowed_csv_offloads(_content: &[u8], _mime_type: &str) -> bool {
    false
}

pub(in crate::core::extractor) async fn extract_bytes_with_extractor_and_layout_pages(
    content: &[u8],
    shared: Option<&bytes::Bytes>,
    mime_type: &str,
    config: &ExtractionConfig,
    pages: Option<&crate::core::layout_pages::LayoutPageSelection>,
    hooks: super::supplement::DocumentHooks<'_>,
) -> Result<ExtractedDocument> {
    let config = config.normalized();
    let config = config.as_ref();

    crate::core::config::concurrency::init_thread_pools(None);

    crate::extractors::ensure_initialized_in(config.plugins())?;

    // An explicit page selection names one extractor's capability, so it has no fallback.
    let candidates = {
        let registry = config.plugins().extractors();
        let registry_read = registry.read();
        match pages {
            Some(pages) => vec![registry_read.get_registered(mime_type)?.with_layout_pages(pages)?],
            None => registry_read.get_candidates_for_mime(mime_type),
        }
    };

    // CSV copies a large borrowed payload for its blocking task; hold that one copy as the shared
    // handle so plain-text recovery reuses it instead of copying the payload a second time.
    let materialized_shared = if shared.is_none() && borrowed_csv_offloads(content, mime_type) {
        Some(crate::core::io::owned_or_copy(None, content))
    } else {
        None
    };
    let shared = shared.or(materialized_shared.as_ref());

    let document_source = DocumentSource::Bytes {
        content,
        shared,
        keep_document: hooks.keep_document,
        supplement: hooks.supplement,
    };
    Box::pin(extract_with_candidates(document_source, mime_type, config, candidates)).await
}

#[cfg(test)]
mod extraction_method_tests {
    use super::ensure_builtin_extraction_method;

    #[test]
    fn should_default_builtin_extraction_method_to_native() {
        let mut document = crate::types::internal::InternalDocument::new("text");

        ensure_builtin_extraction_method(&mut document, true);

        assert_eq!(
            document.metadata.additional.get("extraction_method"),
            Some(&serde_json::Value::String("native".to_string()))
        );
    }

    #[test]
    fn should_leave_custom_plugin_extraction_method_unspecified() {
        let mut document = crate::types::internal::InternalDocument::new("custom");

        ensure_builtin_extraction_method(&mut document, false);

        assert!(!document.metadata.additional.contains_key("extraction_method"));
    }

    #[test]
    fn should_preserve_recognized_builtin_extraction_method() {
        let mut document = crate::types::internal::InternalDocument::new("pdf");
        document.metadata.additional.insert(
            std::borrow::Cow::Borrowed("extraction_method"),
            serde_json::Value::String("mixed".to_string()),
        );

        ensure_builtin_extraction_method(&mut document, true);

        assert_eq!(
            document.metadata.additional.get("extraction_method"),
            Some(&serde_json::Value::String("mixed".to_string()))
        );
    }

    #[test]
    fn should_replace_unrecognized_builtin_extraction_method_with_native() {
        let mut document = crate::types::internal::InternalDocument::new("doc");
        document.metadata.additional.insert(
            std::borrow::Cow::Borrowed("extraction_method"),
            serde_json::Value::String("native_ole".to_string()),
        );

        ensure_builtin_extraction_method(&mut document, true);

        assert_eq!(
            document.metadata.additional.get("extraction_method"),
            Some(&serde_json::Value::String("native".to_string()))
        );
    }
}

/// #217: extractor fallback chain behavior.
#[cfg(all(test, feature = "tokio-runtime", not(target_arch = "wasm32")))]
mod issue_217_fallback_tests {
    use super::recording_cache::RecordingCache;
    use super::*;
    use crate::core::config::{ExtractInput, ExtractionConfig};
    use crate::plugins::registry::DocumentExtractorRegistry;
    use crate::plugins::{DocumentExtractor, Plugin};
    use crate::types::ExtractedDocument;
    use std::borrow::Cow;
    use std::sync::Arc;
    use tempfile::tempdir;

    const FALLBACK_MIME: &str = "application/x-issue-217-fallback";

    /// A `DocumentExtractor` whose `extract` outcome is a plain function pointer,
    /// so each test can script a distinct sequence of successes/failures without
    /// a new type per scenario.
    struct ScriptedExtractor {
        name: &'static str,
        priority: i32,
        outcome: fn() -> Result<ExtractedDocument>,
        mime_types: &'static [&'static str],
    }

    impl Plugin for ScriptedExtractor {
        fn name(&self) -> &str {
            self.name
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

    #[async_trait::async_trait]
    impl DocumentExtractor for ScriptedExtractor {
        async fn extract(&self, _input: ExtractInput, _config: &ExtractionConfig) -> Result<ExtractedDocument> {
            (self.outcome)()
        }

        fn supported_mime_types(&self) -> &[&str] {
            self.mime_types
        }

        fn priority(&self) -> i32 {
            self.priority
        }
    }

    fn ok_result() -> Result<ExtractedDocument> {
        Ok(ExtractedDocument {
            content: "fallback succeeded".to_string(),
            mime_type: Cow::Borrowed(FALLBACK_MIME),
            ..Default::default()
        })
    }

    fn unsupported_format_error() -> Result<ExtractedDocument> {
        Err(XbergError::UnsupportedFormat(
            "this extractor declines this specific variant".to_string(),
        ))
    }

    fn parsing_error() -> Result<ExtractedDocument> {
        Err(XbergError::Parsing {
            message: "corrupt or encrypted content".to_string(),
            source: None,
        })
    }

    fn write_temp_file() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("doc.bin");
        std::fs::write(&file_path, b"irrelevant bytes").unwrap();
        (dir, file_path)
    }

    fn panicking() -> Result<ExtractedDocument> {
        panic!("boom")
    }

    type ScriptedOutcome = fn() -> Result<ExtractedDocument>;

    /// Candidates holding one scripted extractor per `(name, priority, outcome)`.
    fn scripted_candidates(extractors: &[(&'static str, i32, ScriptedOutcome)]) -> Vec<RegisteredDocumentExtractor> {
        let mut registry = DocumentExtractorRegistry::new();
        for &(name, priority, outcome) in extractors {
            registry
                .register(Arc::new(ScriptedExtractor {
                    name,
                    priority,
                    outcome,
                    mime_types: &[FALLBACK_MIME],
                }))
                .unwrap();
        }
        registry.get_candidates_for_mime(FALLBACK_MIME)
    }

    #[tokio::test]
    async fn a_panicking_extractor_returns_an_error_on_the_path_and_bytes_routes() {
        let (_dir, file) = write_temp_file();
        let config = ExtractionConfig {
            use_cache: false,
            ..Default::default()
        };
        let source = |by_path: bool| {
            if by_path {
                DocumentSource::Path(&file)
            } else {
                DocumentSource::Bytes {
                    content: b"irrelevant bytes",
                    shared: None,
                    keep_document: None,
                    supplement: None,
                }
            }
        };

        for by_path in [true, false] {
            let candidates = scripted_candidates(&[("panicking", 100, panicking), ("lower", 50, ok_result)]);
            let result = extract_with_candidates(source(by_path), FALLBACK_MIME, &config, candidates).await;
            assert!(
                matches!(&result, Err(XbergError::Other(text)) if text == "internal error in extractor: boom"),
                "by_path {by_path}: {result:?}"
            );

            let candidates = scripted_candidates(&[("working", 100, ok_result)]);
            let next = extract_with_candidates(source(by_path), FALLBACK_MIME, &config, candidates)
                .await
                .expect("the next extraction on the same runtime succeeds");
            assert_eq!(next.content, "fallback succeeded");
        }
    }

    fn inference_error() -> Result<ExtractedDocument> {
        Err(XbergError::inference("layout", "model failed"))
    }

    #[tokio::test]
    async fn an_inference_failure_falls_back_to_the_next_extractor() {
        let mut registry = DocumentExtractorRegistry::new();
        for (name, priority, outcome) in [
            ("broken-model", 90, inference_error as fn() -> Result<ExtractedDocument>),
            ("working", 10, ok_result),
        ] {
            registry
                .register(Arc::new(ScriptedExtractor {
                    name,
                    priority,
                    outcome,
                    mime_types: &[FALLBACK_MIME],
                }))
                .unwrap();
        }
        let (_dir, file) = write_temp_file();
        let candidates = registry.get_candidates(&file, FALLBACK_MIME);
        assert_eq!(candidates.len(), 2);
        let config = ExtractionConfig {
            use_cache: false,
            ..Default::default()
        };

        let result = extract_with_candidates(DocumentSource::Path(&file), FALLBACK_MIME, &config, candidates)
            .await
            .expect("the second extractor must run");

        assert_eq!(result.content, "fallback succeeded");
    }

    /// A [`XbergError::UnsupportedFormat`] failure from the highest-priority
    /// extractor must fall through to the next-priority candidate, and the
    /// success must be recorded in `processing_warnings` naming which extractor
    /// ran and why.
    #[tokio::test]
    async fn fallback_eligible_error_tries_next_extractor_and_warns() {
        let mut registry = DocumentExtractorRegistry::new();
        registry
            .register(Arc::new(ScriptedExtractor {
                name: "picky-217",
                priority: 100,
                outcome: unsupported_format_error,
                mime_types: &[FALLBACK_MIME],
            }))
            .unwrap();
        registry
            .register(Arc::new(ScriptedExtractor {
                name: "fallback-217",
                priority: 50,
                outcome: ok_result,
                mime_types: &[FALLBACK_MIME],
            }))
            .unwrap();

        let (_dir, file_path) = write_temp_file();
        let config = ExtractionConfig::default();
        let candidates = registry.get_candidates(&file_path, FALLBACK_MIME);
        let result = extract_with_candidates(DocumentSource::Path(&file_path), FALLBACK_MIME, &config, candidates)
            .await
            .expect("the lower-priority extractor must still succeed");

        assert_eq!(result.content, "fallback succeeded");
        assert_eq!(result.processing_warnings.len(), 1);
        assert_eq!(result.processing_warnings[0].source, "extractor-fallback");
        assert!(
            result.processing_warnings[0].message.contains("fallback-217"),
            "warning must name the extractor that actually ran: {}",
            result.processing_warnings[0].message
        );
    }

    /// A hard failure ([`XbergError::Parsing`] — the shape a corrupt archive
    /// surfaces as) must NOT cascade to a lower-priority
    /// extractor: the document itself is the problem, so retrying would only add
    /// latency before producing a confusing error.
    #[tokio::test]
    async fn non_eligible_error_does_not_cascade_to_lower_priority_extractor() {
        let mut registry = DocumentExtractorRegistry::new();
        registry
            .register(Arc::new(ScriptedExtractor {
                name: "hard-failure-217",
                priority: 100,
                outcome: parsing_error,
                mime_types: &[FALLBACK_MIME],
            }))
            .unwrap();
        registry
            .register(Arc::new(ScriptedExtractor {
                name: "never-reached-217",
                priority: 50,
                outcome: ok_result,
                mime_types: &[FALLBACK_MIME],
            }))
            .unwrap();

        let (_dir, file_path) = write_temp_file();
        let config = ExtractionConfig::default();
        let candidates = registry.get_candidates(&file_path, FALLBACK_MIME);
        let source = DocumentSource::Path(&file_path);
        let result = extract_with_candidates(source, FALLBACK_MIME, &config, candidates).await;

        match result {
            Err(XbergError::Parsing { message, .. }) => {
                assert_eq!(message, "corrupt or encrypted content");
            }
            other => panic!("a hard failure must propagate directly, not cascade: {other:?}"),
        }
    }

    /// Name, priority and outcome of a scripted extractor.
    type ScriptedEntry = (&'static str, i32, fn() -> Result<ExtractedDocument>);

    /// Extracts an in-memory payload through a local registry holding the two scripted extractors.
    async fn extract_bytes_through(extractors: [ScriptedEntry; 2]) -> Result<ExtractedDocument> {
        let mut registry = DocumentExtractorRegistry::new();
        for (name, priority, outcome) in extractors {
            registry
                .register(Arc::new(ScriptedExtractor {
                    name,
                    priority,
                    outcome,
                    mime_types: &[FALLBACK_MIME],
                }))
                .unwrap();
        }
        let candidates = registry.get_candidates_for_mime(FALLBACK_MIME);
        assert_eq!(candidates.len(), 2);
        let config = ExtractionConfig {
            use_cache: false,
            ..Default::default()
        };
        let source = DocumentSource::Bytes {
            content: b"irrelevant bytes",
            shared: None,
            keep_document: None,
            supplement: None,
        };
        extract_with_candidates(source, FALLBACK_MIME, &config, candidates).await
    }

    #[tokio::test]
    async fn an_inference_failure_on_bytes_falls_back_to_the_next_extractor() {
        let result = extract_bytes_through([("broken-model", 90, inference_error), ("working", 10, ok_result)])
            .await
            .expect("the second extractor must run");

        assert_eq!(result.content, "fallback succeeded");
    }

    #[tokio::test]
    async fn a_fallback_eligible_error_on_bytes_tries_next_extractor_and_warns() {
        let result = extract_bytes_through([
            ("picky-217", 100, unsupported_format_error),
            ("fallback-217", 50, ok_result),
        ])
        .await
        .expect("the lower-priority extractor must still succeed");

        assert_eq!(result.content, "fallback succeeded");
        assert_eq!(result.processing_warnings.len(), 1);
        assert_eq!(result.processing_warnings[0].source, "extractor-fallback");
        assert_eq!(
            result.processing_warnings[0].message,
            format!(
                "extractor 'fallback-217' handled this document for MIME type '{FALLBACK_MIME}' after \
                 1 higher-priority extractor(s) failed"
            )
        );
    }

    #[tokio::test]
    async fn a_non_eligible_error_on_bytes_does_not_cascade() {
        let result = extract_bytes_through([
            ("hard-failure-217", 100, parsing_error),
            ("never-reached-217", 50, ok_result),
        ])
        .await;

        match result {
            Err(XbergError::Parsing { message, .. }) => assert_eq!(message, "corrupt or encrypted content"),
            other => panic!("a hard failure must propagate directly, not cascade: {other:?}"),
        }
    }

    #[cfg(all(feature = "pdf", feature = "ocr"))]
    #[tokio::test]
    async fn pdf_ocr_failure_allows_extractor_fallback_but_backend_cancellation_is_terminal() {
        use crate::core::config::OcrConfig;
        use crate::extractors::pdf::PdfExtractor;
        use crate::extractors::pdf::ocr::build_minimal_two_page_pdf_with_sizes;
        use crate::plugins::{OcrBackend, OcrBackendType};
        use std::sync::atomic::{AtomicUsize, Ordering};

        const PDF_MIME: &str = "application/pdf";
        const BACKEND: &str = "pdf-extractor-chain-ocr-backend";
        const FALLBACK_TEXT: &str = "The alternate PDF extractor read this document.";

        static FALLBACK_CALLS: AtomicUsize = AtomicUsize::new(0);

        struct FailingBackend {
            cancel_second_page: bool,
            calls: Arc<AtomicUsize>,
        }

        impl Plugin for FailingBackend {
            fn name(&self) -> &str {
                BACKEND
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

        #[async_trait::async_trait]
        impl OcrBackend for FailingBackend {
            fn backend_type(&self) -> OcrBackendType {
                OcrBackendType::Custom
            }
            fn supports_language(&self, _: &str) -> bool {
                true
            }
            async fn process_image(&self, _: &[u8], _: &OcrConfig) -> Result<ExtractedDocument> {
                let call = self.calls.fetch_add(1, Ordering::SeqCst);
                match (self.cancel_second_page, call) {
                    (true, 0) => Ok(ExtractedDocument {
                        content: "The OCR backend successfully read the first page.".into(),
                        ..Default::default()
                    }),
                    (true, _) => Err(XbergError::Cancelled),
                    (false, _) => Err(XbergError::ocr("the OCR backend failed")),
                }
            }
        }

        let mut registry = DocumentExtractorRegistry::new();
        registry.register_internal(Arc::new(PdfExtractor::new())).unwrap();
        registry
            .register(Arc::new(ScriptedExtractor {
                name: "test-alternate-pdf-extractor",
                priority: 0,
                outcome: || {
                    FALLBACK_CALLS.fetch_add(1, Ordering::SeqCst);
                    Ok(ExtractedDocument {
                        content: FALLBACK_TEXT.to_string(),
                        mime_type: Cow::Borrowed(PDF_MIME),
                        ..Default::default()
                    })
                },
                mime_types: &[PDF_MIME],
            }))
            .unwrap();

        let dir = tempdir().unwrap();
        let path = dir.path().join("scanned.pdf");
        let pdf = build_minimal_two_page_pdf_with_sizes((612.0, 792.0), (504.0, 504.0));
        std::fs::write(&path, pdf).unwrap();
        let config = ExtractionConfig {
            ocr_mode: crate::OcrMode::Force,
            use_cache: false,
            runtime: crate::core::config::ExtractionRuntime {
                max_threads: Some(1),
                ..Default::default()
            },
            ocr: Some(OcrConfig {
                backend: BACKEND.to_string(),
                ..Default::default()
            }),
            ..Default::default()
        };

        for cancel_second_page in [false, true] {
            FALLBACK_CALLS.store(0, Ordering::SeqCst);
            let calls = Arc::new(AtomicUsize::new(0));
            let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(FailingBackend {
                cancel_second_page,
                calls: Arc::clone(&calls),
            })]);
            let config = config.clone().with_plugin_set(plugins);
            let candidates = registry.get_candidates(&path, PDF_MIME);
            let result = extract_with_candidates(DocumentSource::Path(&path), PDF_MIME, &config, candidates).await;
            assert_eq!(calls.load(Ordering::SeqCst), 2, "both source pages were attempted");
            if cancel_second_page {
                assert!(matches!(result, Err(XbergError::Cancelled)), "got: {result:?}");
                assert_eq!(FALLBACK_CALLS.load(Ordering::SeqCst), 0);
            } else {
                assert_eq!(FALLBACK_CALLS.load(Ordering::SeqCst), 1);
                let result = result.expect("the alternate PDF extractor should handle the OCR failure");
                assert_eq!(result.content, FALLBACK_TEXT);
                assert!(
                    result.processing_warnings.iter().any(|warning| {
                        warning.source == "extractor-fallback"
                            && warning.message.contains("test-alternate-pdf-extractor")
                    }),
                    "got: {:?}",
                    result.processing_warnings
                );
            }
        }
    }

    mod time_limit_cache {
        use super::*;
        use crate::cancellation::CancellationToken;
        use crate::core::config::ExtractInput;
        use crate::plugins::set::PluginSet;
        use crate::plugins::{DocumentExtractor, Plugin};
        use async_trait::async_trait;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        const MIME: &str = "application/x-xberg-time-limit-cache-test";
        const NAME: &str = "time-limit-cache-test-extractor";

        /// How a stopped run leaves its document.
        #[derive(Clone, Copy)]
        enum Cut {
            Nothing,
            PageUnread,
            StageDropped,
        }

        /// Stands in for a page loop: on every run it asks for the time-limit stop on the
        /// extraction's token, and `cut` says what the stop took from the document.
        struct Stopping {
            calls: Arc<AtomicUsize>,
            cut: Cut,
        }

        impl Plugin for Stopping {
            fn name(&self) -> &str {
                NAME
            }
        }

        #[async_trait]
        impl DocumentExtractor for Stopping {
            async fn extract(&self, _input: ExtractInput, config: &ExtractionConfig) -> Result<ExtractedDocument> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                let token = config.runtime.cancel_token.as_ref().expect("the test supplies a token");
                token.request_stop();
                match self.cut {
                    Cut::Nothing => {}
                    Cut::PageUnread => token.note_unread_page(2),
                    Cut::StageDropped => token.note_stage_cut(),
                }
                Ok(ExtractedDocument {
                    content: "pages read".to_string(),
                    mime_type: Cow::Borrowed("text/plain"),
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

        /// A set of its own that holds `extractor`.
        fn set_with(extractor: Stopping) -> Arc<PluginSet> {
            let plugins = Arc::new(PluginSet::cached_for_test());
            plugins.register_document_extractor(Arc::new(extractor)).unwrap();
            plugins
        }

        /// Extract the same file twice, each time on a fresh token, and return how often the
        /// extractor ran: once means the second call was served from the file cache.
        async fn extractor_runs_for_two_calls(cut: Cut, unique: &str) -> usize {
            let calls = Arc::new(AtomicUsize::new(0));
            let plugins = set_with(Stopping {
                calls: Arc::clone(&calls),
                cut,
            });
            let directory = tempdir().unwrap();
            let path = directory.path().join("input.bin");
            // The cache outlives the test process, so each run needs content no earlier run cached.
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            std::fs::write(&path, format!("time limit cache test {unique} {nonce}")).unwrap();
            let cache: Arc<dyn CacheBackend> = Arc::new(RecordingCache::default());

            for _ in 0..2 {
                let config = ExtractionConfig {
                    // A requested stop also cuts the post-processing stages, which makes any result
                    // partial; with none enabled, only the page conjunct decides. ~keep
                    postprocessor: Some(crate::core::config::PostProcessorConfig {
                        enabled: false,
                        ..Default::default()
                    }),
                    use_cache: true,
                    cache_namespace: Some(format!("time-limit-cache-{unique}")),
                    runtime: crate::core::config::ExtractionRuntime::with_token(CancellationToken::new()),
                    ..Default::default()
                }
                .with_plugin_set(plugins.clone());
                // The OCR request scope around this call keeps out every result of a stopped token,
                // which would hide whether the document itself counts as partial. ~keep
                let (_, entry) = extract_file_scoped(&path, MIME, &config, Some(&cache))
                    .await
                    .expect("the stub extractor succeeds");
                if let Some(entry) = entry {
                    entry.publish(&config).await;
                }
            }
            calls.load(Ordering::SeqCst)
        }

        #[tokio::test]
        async fn a_result_cut_short_by_the_time_limit_is_not_written_to_the_file_cache() {
            assert_eq!(
                extractor_runs_for_two_calls(Cut::PageUnread, "unread").await,
                2,
                "a partial document must be extracted again, not served from the cache"
            );
        }

        #[tokio::test]
        async fn a_result_whose_post_processing_stage_was_dropped_is_not_written_to_the_file_cache() {
            assert_eq!(
                extractor_runs_for_two_calls(Cut::StageDropped, "stage-dropped").await,
                2,
                "a document missing a stage's output must be extracted again, not served from the cache"
            );
        }

        #[tokio::test]
        async fn a_stop_that_left_no_page_unread_still_writes_the_file_cache() {
            assert_eq!(
                extractor_runs_for_two_calls(Cut::Nothing, "complete").await,
                1,
                "a stop that cut nothing short leaves a complete document, which is cached"
            );
        }
    }

    mod path_key_cache {
        use super::*;
        use crate::core::config::ExtractInput;
        use crate::plugins::set::PluginSet;
        use crate::plugins::{DocumentExtractor, Plugin};
        use async_trait::async_trait;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::{Duration, SystemTime};

        const MIME: &str = "application/x-xberg-path-key-cache-test";
        const NAME: &str = "path-key-cache-test-extractor";

        struct Counting(Arc<AtomicUsize>);

        impl Plugin for Counting {
            fn name(&self) -> &str {
                NAME
            }
        }

        #[async_trait]
        impl DocumentExtractor for Counting {
            async fn extract(&self, _input: ExtractInput, _config: &ExtractionConfig) -> Result<ExtractedDocument> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(ExtractedDocument {
                    content: "counted".to_string(),
                    mime_type: Cow::Borrowed("text/plain"),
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

        /// A set of its own that holds `extractor`.
        fn set_with(extractor: Counting) -> Arc<PluginSet> {
            let plugins = Arc::new(PluginSet::cached_for_test());
            plugins.register_document_extractor(Arc::new(extractor)).unwrap();
            plugins
        }

        /// Write the same bytes to each path, extract them in order, and return how often the
        /// extractor ran.
        async fn extractor_runs(namespace: &std::path::Path, paths: &[std::path::PathBuf]) -> usize {
            let calls = Arc::new(AtomicUsize::new(0));
            let plugins = set_with(Counting(Arc::clone(&calls)));
            let namespace = format!("path-key-{}", namespace.file_name().unwrap().to_str().unwrap());
            let cache: Arc<dyn CacheBackend> = Arc::new(RecordingCache::default());
            for (age, path) in paths.iter().enumerate() {
                if !path.exists() {
                    std::fs::write(path, b"path key cache test").unwrap();
                    let modified = SystemTime::now() - Duration::from_secs(3600 * (age as u64 + 1));
                    std::fs::File::options()
                        .write(true)
                        .open(path)
                        .unwrap()
                        .set_modified(modified)
                        .unwrap();
                }
                let config = ExtractionConfig {
                    use_cache: true,
                    cache_namespace: Some(namespace.clone()),
                    ..Default::default()
                }
                .with_plugin_set(plugins.clone());
                extract_file_with_extractor(path, MIME, &config, Some(&cache))
                    .await
                    .expect("the stub extractor succeeds");
            }
            calls.load(Ordering::SeqCst)
        }

        #[tokio::test]
        async fn identical_files_of_one_name_share_an_entry_whatever_their_modification_times() {
            let (first, second) = (tempdir().unwrap(), tempdir().unwrap());
            let a = first.path().join("same.bin");
            let b = second.path().join("same.bin");

            assert_eq!(extractor_runs(first.path(), &[a.clone(), b.clone(), a, b]).await, 1);
        }

        #[tokio::test]
        async fn identical_bytes_under_another_file_name_are_extracted_again() {
            let directory = tempdir().unwrap();
            let paths = [directory.path().join("x.py"), directory.path().join("x.rb")];
            // Equal size and modification time, so only the name tells the two apart.
            for path in &paths {
                std::fs::write(path, b"path key cache test").unwrap();
                std::fs::File::options()
                    .write(true)
                    .open(path)
                    .unwrap()
                    .set_modified(SystemTime::UNIX_EPOCH)
                    .unwrap();
            }

            assert_eq!(extractor_runs(directory.path(), &paths).await, 2);
        }
    }

    /// A token a caller reuses must not carry the stop an earlier timed extraction requested on it:
    /// both routes scope the caller's token before arming the limit.
    mod token_reuse {
        use super::*;
        use crate::cancellation::CancellationToken;
        use crate::core::config::{ExtractInput, PostProcessorConfig};
        use crate::plugins::{DocumentExtractor, Plugin};
        use async_trait::async_trait;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        /// A type `validate_mime_type` accepts and no other test uses; the
        /// entry points reject a MIME type that is not in the supported set before reaching the registry.
        const MIME: &str = "application/vnd.ms-excel.addin.macroEnabled";
        const NAME: &str = "token-reuse-test-extractor";
        const CONTENT: &[u8] = b"token reuse test";

        #[derive(Default)]
        struct Seen {
            calls: AtomicUsize,
            later_call_saw_stop: AtomicBool,
            later_call_saw_unread_page: AtomicBool,
        }

        /// The first call stops the way a page loop cut short by the time limit does; later calls
        /// record what state their token arrived in.
        struct Stopping {
            seen: Arc<Seen>,
        }

        impl Plugin for Stopping {
            fn name(&self) -> &str {
                NAME
            }
        }

        #[async_trait]
        impl DocumentExtractor for Stopping {
            async fn extract(&self, _input: ExtractInput, config: &ExtractionConfig) -> Result<ExtractedDocument> {
                let token = config
                    .runtime
                    .cancel_token
                    .as_ref()
                    .expect("the entry point supplies a token");
                if self.seen.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    token.request_stop();
                    token.note_unread_page(2);
                } else {
                    self.seen
                        .later_call_saw_stop
                        .fetch_or(token.stop_requested(), Ordering::SeqCst);
                    self.seen
                        .later_call_saw_unread_page
                        .fetch_or(token.first_unread_page().is_some(), Ordering::SeqCst);
                }
                Ok(ExtractedDocument {
                    content: "pages read".to_string(),
                    mime_type: Cow::Borrowed("text/plain"),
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

        #[derive(Clone, Copy)]
        enum Route {
            File,
            Bytes,
        }

        fn timeout_warning(document: &ExtractedDocument) -> Option<&crate::types::ProcessingWarning> {
            document
                .processing_warnings
                .iter()
                .find(|warning| warning.source == "timeout")
        }

        async fn assert_reused_token_starts_unstopped(route: Route) {
            let seen = Arc::new(Seen::default());
            let plugins = crate::plugins::set::PluginSet::isolated();
            plugins
                .register_document_extractor(Arc::new(Stopping {
                    seen: Arc::clone(&seen),
                }))
                .unwrap();
            let directory = tempdir().unwrap();
            let path = directory.path().join("input.bin");
            std::fs::write(&path, CONTENT).unwrap();

            let caller_token = CancellationToken::new();
            let config = ExtractionConfig {
                // A requested stop also cuts the post-processing stages; with none enabled, only the
                // page loop's unread page marks the result. ~keep
                postprocessor: Some(PostProcessorConfig {
                    enabled: false,
                    ..Default::default()
                }),
                use_cache: false,
                extraction_timeout_secs: 600,
                runtime: crate::core::config::ExtractionRuntime::with_token(caller_token.clone()),
                ..Default::default()
            }
            .with_plugin_set(plugins);

            let mut results = Vec::new();
            for _ in 0..2 {
                let result = match route {
                    Route::File => extract_file(&path, Some(MIME), &config).await,
                    Route::Bytes => crate::core::extractor::bytes::extract_bytes(CONTENT, MIME, &config).await,
                };
                results.push(result.expect("the stub extractor succeeds"));
            }
            let [first, second] = &results[..] else {
                unreachable!("two extractions ran");
            };

            assert_eq!(
                seen.calls.load(Ordering::SeqCst),
                2,
                "each call must reach the extractor"
            );
            let warning = timeout_warning(first).expect("the first result reports the page it did not read");
            assert!(warning.message.contains("page 2"), "{}", warning.message);
            assert!(
                !caller_token.is_cancelled(),
                "a partial result leaves the caller's token usable"
            );
            assert!(
                !caller_token.stop_requested(),
                "the stop belongs to the extraction's scoped token, not the caller's"
            );
            assert_eq!(caller_token.first_unread_page(), None);
            assert!(
                !seen.later_call_saw_stop.load(Ordering::SeqCst),
                "the second call's token arrived with the first call's stop"
            );
            assert!(
                !seen.later_call_saw_unread_page.load(Ordering::SeqCst),
                "the second call's token arrived with the first call's unread page"
            );
            assert!(timeout_warning(second).is_none(), "{:?}", second.processing_warnings);
        }

        #[tokio::test]
        async fn a_token_reused_after_a_partial_file_result_starts_unstopped() {
            assert_reused_token_starts_unstopped(Route::File).await;
        }

        #[tokio::test]
        async fn a_token_reused_after_a_partial_bytes_result_starts_unstopped() {
            assert_reused_token_starts_unstopped(Route::Bytes).await;
        }
    }
}

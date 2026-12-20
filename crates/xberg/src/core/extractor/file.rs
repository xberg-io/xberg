//! File-based extraction operations.
//!
//! This module handles extraction from filesystem paths, including:
//! - MIME type detection and validation
//! - Legacy format conversion (DOC, PPT)
//! - File validation and reading
//! - Extraction pipeline orchestration

use super::cache_context::{CacheDependency, apply_context, fingerprint};
use crate::Result;
use crate::XbergError;
use crate::core::config::{ExtractionConfig, MimeDetectionPolicy};
use crate::core::mime::{LEGACY_POWERPOINT_MIME_TYPE, LEGACY_WORD_MIME_TYPE};
use crate::plugins::InternalDocumentExtractor;
use crate::plugins::registry::RegisteredDocumentExtractor;
use crate::types::ExtractedDocument;
use std::fs::{File, OpenOptions};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
#[cfg(feature = "otel")]
use tracing::Instrument;

pub(super) fn ensure_builtin_extraction_method(doc: &mut crate::types::internal::InternalDocument, is_builtin: bool) {
    if !is_builtin {
        return;
    }

    let method = doc
        .metadata
        .additional
        .get("extraction_method")
        .and_then(serde_json::Value::as_str)
        .and_then(crate::types::ExtractionMethod::from_metadata_value);
    if method.is_none() {
        doc.metadata.additional.insert(
            std::borrow::Cow::Borrowed("extraction_method"),
            serde_json::Value::String(crate::types::ExtractionMethod::Native.as_str().to_string()),
        );
    }
}

#[derive(Clone, Copy)]
struct FileDetectionChecks {
    force_ocr_conflict: bool,
    scanned_pages_ocr_conflict: bool,
}

fn open_regular_file(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        // ~keep: NONBLOCK prevents a FIFO open from pinning the detection task before handle metadata rejects it.
        options.custom_flags(libc::O_NONBLOCK);
    }

    let file = options.open(path).map_err(XbergError::from)?;
    if !file.metadata().map_err(XbergError::from)?.is_file() {
        return Err(XbergError::validation(
            "Extraction input must be a regular file".to_string(),
        ));
    }
    Ok(file)
}

fn detect_file_mime_blocking(
    path: &Path,
    mime_type: Option<&str>,
    policy: MimeDetectionPolicy,
    checks: FileDetectionChecks,
) -> Result<String> {
    let mut file = open_regular_file(path)?;
    if checks.force_ocr_conflict {
        return Err(XbergError::validation(
            "ocr_mode forces OCR, but OCR is disabled".to_string(),
        ));
    }
    if checks.scanned_pages_ocr_conflict {
        return Err(XbergError::validation(
            "ocr_mode selects scanned pages for OCR, but OCR is disabled".to_string(),
        ));
    }
    crate::core::mime::detect_or_validate_file(path, &mut file, mime_type, policy)
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
async fn detect_file_mime(
    path: &Path,
    mime_type: Option<&str>,
    policy: MimeDetectionPolicy,
    checks: FileDetectionChecks,
) -> Result<String> {
    let owned_path = path.to_path_buf();
    let owned_mime_type = mime_type.map(str::to_owned);
    tokio::task::spawn_blocking(move || {
        detect_file_mime_blocking(&owned_path, owned_mime_type.as_deref(), policy, checks)
    })
    .await
    .map_err(|error| {
        tracing::error!(%error, "file MIME detection task failed");
        XbergError::Other("File MIME detection task failed".to_string())
    })?
}

#[cfg(any(not(feature = "tokio-runtime"), target_arch = "wasm32"))]
async fn detect_file_mime(
    path: &Path,
    mime_type: Option<&str>,
    policy: MimeDetectionPolicy,
    checks: FileDetectionChecks,
) -> Result<String> {
    detect_file_mime_blocking(path, mime_type, policy, checks)
}

/// Extract content from a file.
///
/// This is the main entry point for file-based extraction. It performs the following steps:
/// 1. Check cache for existing result (if caching enabled)
/// 2. Detect or validate MIME type
/// 3. Select appropriate extractor from registry
/// 4. Extract content
/// 5. Run post-processing pipeline
/// 6. Store result in cache (if caching enabled)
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
    skip(config, path),
    fields(
        { crate::telemetry::conventions::OPERATION } = crate::telemetry::conventions::operations::EXTRACT_FILE,
        { crate::telemetry::conventions::DOCUMENT_FILENAME } = tracing::field::Empty,
        { crate::telemetry::conventions::OTEL_STATUS_CODE } = tracing::field::Empty,
        { crate::telemetry::conventions::ERROR_TYPE } = tracing::field::Empty,
        { crate::telemetry::conventions::ERROR_MESSAGE } = tracing::field::Empty,
    )
))]
pub(crate) async fn extract_file(
    path: impl AsRef<Path>,
    mime_type: Option<&str>,
    config: &ExtractionConfig,
) -> Result<ExtractedDocument> {
    let path = path.as_ref();

    let config_with_tessdata_model = config.resolved_for_extraction();
    let config: &ExtractionConfig = config_with_tessdata_model.as_deref().unwrap_or(config);

    #[cfg(feature = "otel")]
    {
        let span = tracing::Span::current();
        span.record(
            crate::telemetry::conventions::DOCUMENT_FILENAME,
            crate::telemetry::spans::sanitize_path(path),
        );
    }

    // `token.cancel()` below needs a token to signal, but `config.cancel_token` is
    // `None` on every binding-driven and CLI-driven call (see
    // `ExtractionConfig::ensure_cancel_token`) — install an internal fallback so a
    // timeout actually stops the extraction instead of merely returning
    // `Err(Timeout)` while the spawned work keeps running. A caller-supplied token
    // is always left untouched. Gated identically to the timeout block below: on
    // wasm32 / without `tokio-runtime` there is no timeout to enforce, so no token
    // is ever needed.
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    let owned_config_with_cancel_token;
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    let config: &ExtractionConfig = if config.extraction_timeout_secs.is_some() {
        // ~keep Boxed: held across the awaits below, it would put ~10 KiB in this future, which `instrument` copies.
        let mut owned = Box::new(config.clone());
        owned.ensure_cancel_token();
        // Each timed extraction gets its own soft-stop state, so a caller's token that is
        // reused for another extraction never starts out stopped.
        owned.cancel_token = owned
            .cancel_token
            .as_ref()
            .map(crate::cancellation::CancellationToken::scoped);
        super::time_limit::arm(
            owned.cancel_token.as_ref(),
            owned.extraction_timeout_secs.unwrap_or_default(),
        );
        owned_config_with_cancel_token = owned;
        &owned_config_with_cancel_token
    } else {
        config
    };

    let extraction_future = Box::pin(async {
        let ocr_disabled = config.effective_disable_ocr();
        let checks = FileDetectionChecks {
            force_ocr_conflict: config.requests_forced_ocr() && ocr_disabled,
            scanned_pages_ocr_conflict: config.requests_scanned_pages() && ocr_disabled,
        };
        let detected_mime = detect_file_mime(path, mime_type, config.mime_detection_policy, checks).await?;

        #[cfg(not(feature = "office"))]
        match detected_mime.as_str() {
            LEGACY_WORD_MIME_TYPE => {
                return Err(XbergError::UnsupportedFormat(
                    "Legacy Word extraction requires the `office` feature".to_string(),
                ));
            }
            LEGACY_POWERPOINT_MIME_TYPE => {
                return Err(XbergError::UnsupportedFormat(
                    "Legacy PowerPoint extraction requires the `office` feature".to_string(),
                ));
            }
            _ => {}
        }

        #[cfg(feature = "office")]
        {
            let _ = LEGACY_WORD_MIME_TYPE;
            let _ = LEGACY_POWERPOINT_MIME_TYPE;
        }

        let scoped_config = config.without_pdf_limit_for_other_formats(&detected_mime);
        let config = scoped_config.as_deref().unwrap_or(config);
        crate::core::runtime::pin_boxed(|| extract_file_with_extractor(path, &detected_mime, config)).await
    });
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    let extraction_future = Box::pin(super::cacheability::with_ocr_request(
        config.cancel_token.as_ref(),
        config.use_cache,
        extraction_future,
    ));

    // without a JS/WASI shim), which aborts the whole module with an uncatchable
    // `unreachable` trap. `tokio-runtime` can be enabled transitively on that target
    // (e.g. by `layout-tract` inside `wasm-target`), so gating on the feature alone is
    // not enough — explicitly exclude wasm32 here, matching `run_timed_extraction` in
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    let result = if let Some(secs) = config.extraction_timeout_secs {
        let started = web_time::Instant::now();
        let mut extraction_future = extraction_future;
        match tokio::time::timeout(std::time::Duration::from_secs(secs), &mut extraction_future).await {
            Ok(inner) => {
                if let Some(token) = config.cancel_token.as_ref().filter(|token| token.time_limit_reached()) {
                    super::time_limit::finish_grace(Ok(inner), token, secs, started)
                } else {
                    inner
                }
            }
            Err(_elapsed) => match super::time_limit::begin_grace(config.cancel_token.as_ref(), secs, started) {
                Ok(token) => {
                    let outcome =
                        tokio::time::timeout(super::time_limit::PARTIAL_RESULT_GRACE, &mut extraction_future).await;
                    super::time_limit::finish_grace(outcome, token, secs, started)
                }
                Err(timeout) => Err(timeout),
            },
        }
    } else {
        extraction_future.await
    };

    #[cfg(any(not(feature = "tokio-runtime"), target_arch = "wasm32"))]
    let result = {
        // Without a usable tokio timer (no 'tokio-runtime' feature, or the WASM build,
        // where `std::time::Instant::now()` panics) there is no timer to enforce a
        // timeout, but the default ExtractionConfig sets extraction_timeout_secs, so
        // erroring here would reject every default call. Ignore the unenforceable
        // limit and run the extraction instead. ~keep
        if config.extraction_timeout_secs.is_some() {
            tracing::debug!(
                "extraction_timeout_secs is ignored on this target (no usable tokio timer); running without a timeout"
            );
        }
        extraction_future.await
    };

    #[cfg(feature = "otel")]
    if let Err(ref e) = result {
        crate::telemetry::spans::record_error_on_current_span(e);
    }

    result
}

pub(in crate::core::extractor) async fn extract_file_with_extractor(
    path: &Path,
    mime_type: &str,
    config: &ExtractionConfig,
) -> Result<ExtractedDocument> {
    crate::core::runtime::pin_boxed(|| super::cacheability::scope(extract_file_scoped(path, mime_type, config))).await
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

async fn extract_file_scoped(path: &Path, mime_type: &str, config: &ExtractionConfig) -> Result<ExtractedDocument> {
    let config = config.normalized();
    let config = config.as_ref();

    if !config.use_cache || config.cache_ttl_secs == Some(0) {
        return extract_file_uncached(path, mime_type, config).await;
    }

    crate::core::pipeline::prepare_extraction_cache_lifecycle(config).await?;

    let hash_path = path.to_path_buf();
    let content_hash = run_cache_io(move || crate::cache::blake3_hash_file(&hash_path)).await??;
    let config_hash = hash_extraction_config(config, mime_type);
    let dependencies = [CacheDependency::for_config(config, Some(mime_type))];
    let context = fingerprint(&dependencies, config.cancel_token.as_ref()).await?;
    let Some(cache_key) = apply_context(Some(format!("{content_hash}_{config_hash}")), &context) else {
        return extract_file_uncached(path, mime_type, config).await;
    };

    let namespace = config.cache_namespace.as_deref();

    let cached = match get_extraction_cache() {
        Some(cache) => {
            let key = cache_key.clone();
            let source = path.to_str().map(str::to_owned);
            let lookup_namespace = namespace.map(str::to_owned);
            let ttl = config.cache_ttl_secs;
            run_cache_io(move || cache.get(&key, source.as_deref(), lookup_namespace.as_deref(), ttl))
                .await
                .ok()
                .and_then(std::result::Result::ok)
                .flatten()
        }
        None => None,
    };
    if let Some(data) = cached {
        match deserialize_extraction_cache_entry(&data) {
            Ok(entry) => {
                let (post_processor_generation, validator_generation) = lifecycle_registry_generations();
                if entry.post_processor_generation == post_processor_generation
                    && entry.validator_generation == validator_generation
                    && super::cacheability::is_cacheable()
                {
                    tracing::debug!(cache_key = %cache_key, "Extraction cache hit");
                    return Ok(entry.result);
                }
                tracing::debug!(cache_key = %cache_key, "Extraction cache entry has stale plugin lifecycle state");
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

    let lifecycle_generations_before = lifecycle_registry_generations();
    let result = crate::core::runtime::pin_boxed(|| extract_file_uncached(path, mime_type, config)).await?;
    let lifecycle_generations_after = lifecycle_registry_generations();

    // A soft stop at the time limit leaves a partial document, which must not be served later. ~keep
    let stopped_early = config
        .cancel_token
        .as_ref()
        .is_some_and(crate::cancellation::CancellationToken::result_is_partial);
    if super::cacheability::can_publish_outer_result()
        && !stopped_early
        && lifecycle_generations_before == lifecycle_generations_after
        && context == fingerprint(&dependencies, config.cancel_token.as_ref()).await?
        && super::cacheability::can_publish_outer_result()
        && let Some(cache) = get_extraction_cache()
    {
        match serialize_extraction_cache_entry(&result, lifecycle_generations_after) {
            Ok(data) => {
                let source = path.to_str().map(str::to_owned);
                let namespace = namespace.map(str::to_owned);
                let ttl = config.cache_ttl_secs;
                publish_file_cache_when_validated(move || {
                    if cache
                        .set(&cache_key, data, source.as_deref(), namespace.as_deref(), ttl)
                        .is_ok()
                    {
                        tracing::debug!(cache_key = %cache_key, "Extraction cache write");
                    }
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

    Ok(result)
}

fn publish_file_cache_when_validated(write: impl FnOnce() + Send + 'static) {
    let publish = move || {
        if super::cacheability::can_publish_outer_result() {
            write();
        }
    };
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    super::cacheability::defer_outer_cache_write(publish);
    #[cfg(not(all(feature = "ocr", not(target_arch = "wasm32"))))]
    publish();
}

#[derive(serde::Deserialize)]
struct ExtractionCacheEntry {
    result: ExtractedDocument,
    post_processor_generation: u64,
    validator_generation: u64,
}

#[derive(serde::Serialize)]
struct ExtractionCacheEntryRef<'a> {
    result: &'a ExtractedDocument,
    post_processor_generation: u64,
    validator_generation: u64,
}

fn lifecycle_registry_generations() -> (u64, u64) {
    let post_processor_generation = crate::plugins::registry::get_post_processor_registry()
        .read()
        .generation();
    let validator_generation = crate::plugins::registry::get_validator_registry().read().generation();
    (post_processor_generation, validator_generation)
}

fn serialize_extraction_cache_entry(
    result: &ExtractedDocument,
    (post_processor_generation, validator_generation): (u64, u64),
) -> std::result::Result<Vec<u8>, rmp_serde::encode::Error> {
    // Named fields preserve internally tagged document nodes and keep the lifecycle generations alongside
    // the result. Schema-version changes make earlier bare payloads unreachable. ~keep
    rmp_serde::to_vec_named(&ExtractionCacheEntryRef {
        result,
        post_processor_generation,
        validator_generation,
    })
}

fn deserialize_extraction_cache_entry(
    data: &[u8],
) -> std::result::Result<ExtractionCacheEntry, rmp_serde::decode::Error> {
    rmp_serde::from_slice(data)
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
/// - An all-page OCR failure previously reported as a plugin failure.
///
/// Other errors are treated as hard failures and are *not* retried with a
/// lower-priority extractor. In particular [`XbergError::Parsing`] — the variant
/// an encrypted file or a corrupt archive surfaces as — means the document itself
/// is the problem: every other extractor registered for the same MIME type would
/// almost certainly fail identically, so cascading through them would only add
/// latency before producing a confusing final error (e.g. a generic archive
/// extractor's error swallowing the specific "wrong password" message from the
/// primary one).
fn is_extractor_fallback_eligible(error: &XbergError) -> bool {
    matches!(error, XbergError::UnsupportedFormat(_) | XbergError::Plugin { .. }) || error.is_all_page_ocr_failure()
}

/// Reads the head of `path` for plain-text recovery, bounded by the content budget.
fn read_for_recovery(path: &Path, config: &ExtractionConfig) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut content = Vec::new();
    File::open(path)
        .and_then(|file| file.take(super::lenient::read_budget(config)).read_to_end(&mut content))
        .ok()?;
    Some(content)
}

/// Extract without caching logic.
///
/// Fetches extractor candidates for `mime_type` from the process-global
/// [`crate::plugins::registry::DocumentExtractorRegistry`] and delegates the
/// dispatch/fallback logic to [`extract_with_candidates`].
async fn extract_file_uncached(path: &Path, mime_type: &str, config: &ExtractionConfig) -> Result<ExtractedDocument> {
    crate::core::config::concurrency::init_thread_pools(config.concurrency.as_ref());

    crate::extractors::ensure_initialized()?;

    let candidates = {
        let registry = crate::plugins::registry::get_document_extractor_registry();
        let registry_read = registry.read();
        registry_read.get_candidates(path, mime_type)
    };

    extract_with_candidates(path, mime_type, config, candidates).await
}

/// Tries every extractor `candidates` in order (highest priority first,
/// see [`crate::plugins::registry::DocumentExtractorRegistry::get_candidates`]),
/// falling back to the next candidate only when the failure is
/// [fallback-eligible](is_extractor_fallback_eligible) (#217). A
/// `ProcessingWarning` records which extractor ultimately ran and why whenever a
/// higher-priority extractor was tried and failed first.
///
/// Parameterized on `candidates` rather than fetching them itself so callers
/// (in particular tests) can supply candidates from a local registry instead
/// of the process-global one, without racing concurrently running extraction
/// paths that self-heal the global registry only when it is observed
/// completely empty (see `crate::extractors::ensure_initialized`).
pub(crate) async fn extract_with_candidates(
    path: &Path,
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
        // The extraction stage span wraps only the extractor invocation — post-processing
        // is covered by `run_pipeline` below and must not be nested inside it.
        let extraction = async {
            #[cfg(feature = "otel")]
            {
                let stage_span = crate::telemetry::spans::extraction_stage_span(
                    candidate.plugin().name(),
                    candidate.plugin().priority(),
                );
                candidate
                    .extract_path(path, mime_type, config)
                    .instrument(stage_span)
                    .await
            }
            #[cfg(not(feature = "otel"))]
            candidate.extract_path(path, mime_type, config).await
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
                let builtin_extractor = candidate.is_builtin().then(|| candidate.plugin().name());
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
                if let Some(reason) = super::lenient::recovery_reason(&e, mime_type, config)
                    && let Some(content) = read_for_recovery(path, config)
                {
                    return super::lenient::extract_plain_text(&content, mime_type, config, &reason).await;
                }
                return Err(e);
            }
        }
    }

    Err(last_error.unwrap_or_else(|| XbergError::UnsupportedFormat(mime_type.to_string())))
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

    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn file_cache_publication_waits_for_request_model_validation() {
        use crate::core::extractor::cacheability;
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };

        let directory = tempfile::tempdir().unwrap();
        let model = directory.path().join("eng.traineddata");
        let published = Arc::new(AtomicBool::new(false));
        for changed in [false, true] {
            published.store(false, Ordering::Release);
            std::fs::write(&model, b"one").unwrap();
            cacheability::with_ocr_cancellation(None, async {
                cacheability::request_model_digest(&model).unwrap();
                let flag = Arc::clone(&published);
                super::publish_file_cache_when_validated(move || flag.store(true, Ordering::Release));
                assert!(!published.load(Ordering::Acquire));
                if changed {
                    std::fs::write(&model, b"two").unwrap();
                }
            })
            .await;
            assert_eq!(published.load(Ordering::Acquire), !changed);
        }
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
        let encoded = serialize_extraction_cache_entry(&expected, lifecycle_registry_generations()).unwrap();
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
        let encoded =
            serialize_extraction_cache_entry(&structured_table_document(), lifecycle_registry_generations()).unwrap();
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
                serialize_extraction_cache_entry(&expected, lifecycle_registry_generations()).unwrap(),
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
            layout_regions: None,
            speaker_notes: None,
            section_name: None,
            sheet_name: None,
            ocr_confidence: None,
            native_content: native_content.map(str::to_string),
            geometry: None,
            viewports: None,
        };
        let expected = ExtractedDocument {
            content: "page 1 text\n\npage 2 text".to_string(),
            mime_type: Cow::Borrowed("application/pdf"),
            pages: Some(vec![page(1, Some("Ref KX-204")), page(2, None)]),
            ..Default::default()
        };

        let encoded = serialize_extraction_cache_entry(&expected, lifecycle_registry_generations()).unwrap();
        let actual = deserialize_extraction_cache_entry(&encoded).expect("the written entry reads back");

        let pages = actual.result.pages.expect("the cached result has pages");
        assert_eq!(pages[0].native_content.as_deref(), Some("Ref KX-204"));
        assert_eq!(pages[1].native_content, None);
        assert_eq!(pages[1].content, "page 2 text");
    }

    /// Pages are returned only when requested, so a cached result without them must not be
    /// served to a request for pages, nor the reverse.
    #[test]
    fn extract_pages_changes_the_cache_key() {
        let config = |extract_pages: bool| ExtractionConfig {
            pages: Some(crate::core::config::PageConfig {
                extract_pages,
                ..Default::default()
            }),
            ..Default::default()
        };

        assert_ne!(
            hash_extraction_config(&config(false), "application/pdf"),
            hash_extraction_config(&config(true), "application/pdf"),
        );
        assert_ne!(
            hash_extraction_config(&ExtractionConfig::default(), "application/pdf"),
            hash_extraction_config(&config(true), "application/pdf"),
        );
    }

    #[test]
    fn keep_native_content_changes_the_cache_key() {
        let pages = |keep_native_content: bool| ExtractionConfig {
            pages: Some(crate::core::config::PageConfig {
                extract_pages: true,
                keep_native_content,
                ..Default::default()
            }),
            ..Default::default()
        };

        let off = hash_extraction_config(&pages(false), "application/pdf");
        let on = hash_extraction_config(&pages(true), "application/pdf");

        assert_ne!(
            off, on,
            "a result with the kept text must not be served for a config without it"
        );
        assert_eq!(off, hash_extraction_config(&pages(false), "application/pdf"));
    }

    /// A result carrying page geometry must never be served for a config that did not ask
    /// for it, nor the reverse. The key hashes the whole config, so this pins that the new
    /// option reaches it.
    #[test]
    #[cfg(feature = "pdf")]
    fn extract_vector_geometry_changes_the_cache_key() {
        let config = |extract_vector_geometry: bool| ExtractionConfig {
            pdf_options: Some(crate::core::config::PdfConfig {
                extract_vector_geometry,
                ..Default::default()
            }),
            ..Default::default()
        };

        let off = hash_extraction_config(&config(false), "application/pdf");
        let on = hash_extraction_config(&config(true), "application/pdf");

        assert_ne!(
            off, on,
            "a result with page geometry must not be served for a config without it"
        );
        assert_eq!(off, hash_extraction_config(&config(false), "application/pdf"));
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
}

/// Clear the cache-control field on an `LlmConfig` before it is folded into the
/// extraction-cache key.
///
/// `LlmConfig::cache` configures liter-llm's own response cache — whether *it* caches,
/// not what the extraction produces — so it must be excluded from the key exactly like
/// `ocr.tesseract_config.use_cache` (see [`hash_extraction_config`]). `LlmConfig` is
/// embedded in `ExtractionConfig` at ten separate places (VLM OCR direct and pipeline-stage
/// configs, structured extraction, NER, summarization, translation, page classification,
/// chunk classification, captioning, and chunking's LLM-routed embedding model), so this is
/// centralized here rather than repeated at each call site.
fn normalize_llm_config_for_cache_key(llm: &mut crate::core::config::LlmConfig) {
    llm.cache = None;
}

/// Hash ExtractionConfig fields that affect extraction output.
///
/// Excludes cache-control fields (use_cache, cache_namespace, cache_ttl_secs,
/// the nested `ocr.tesseract_config.use_cache`, and every embedded `LlmConfig::cache` —
/// see [`normalize_llm_config_for_cache_key`]) since they don't affect the extraction
/// result. Uses a clone-and-normalize approach to ensure determinism: cache fields are
/// zeroed, then the struct is serialized to canonical JSON via serde_json's sorted-keys
/// representation.
fn hash_extraction_config(config: &ExtractionConfig, mime_type: &str) -> String {
    let mut normalized = config.clone();
    normalized.use_cache = true;
    normalized.cache_namespace = None;
    normalized.cache_ttl_secs = None;
    // ~keep An unset set, the default one and a set named on the top level or in the `ocr`
    // section run the same OCR, so they hash as the effective set.
    let tessdata_model = normalized.effective_tessdata_model();
    normalized.tessdata_model = Some(tessdata_model);
    if let Some(ocr) = normalized.ocr.as_mut() {
        ocr.tessdata_model = Some(tessdata_model);
        if let Some(tesseract_config) = ocr.tesseract_config.as_mut() {
            tesseract_config.use_cache = true;
        }
        if let Some(vlm_config) = ocr.vlm_config.as_mut() {
            normalize_llm_config_for_cache_key(vlm_config);
        }
        if let Some(pipeline) = ocr.pipeline.as_mut() {
            for stage in &mut pipeline.stages {
                if let Some(vlm_config) = stage.vlm_config.as_mut() {
                    normalize_llm_config_for_cache_key(vlm_config);
                }
            }
        }
    }
    if let Some(structured_extraction) = normalized.structured_extraction.as_mut() {
        normalize_llm_config_for_cache_key(&mut structured_extraction.llm);
    }
    if let Some(ner) = normalized.ner.as_mut()
        && let Some(llm) = ner.llm.as_mut()
    {
        normalize_llm_config_for_cache_key(llm);
    }
    if let Some(summarization) = normalized.summarization.as_mut()
        && let Some(llm) = summarization.llm.as_mut()
    {
        normalize_llm_config_for_cache_key(llm);
    }
    if let Some(translation) = normalized.translation.as_mut() {
        normalize_llm_config_for_cache_key(&mut translation.llm);
    }
    if let Some(page_classification) = normalized.page_classification.as_mut() {
        normalize_llm_config_for_cache_key(&mut page_classification.llm);
    }
    if let Some(chunk_classification) = normalized.chunk_classification.as_mut() {
        normalize_llm_config_for_cache_key(&mut chunk_classification.llm);
    }
    if let Some(captioning) = normalized.captioning.as_mut() {
        normalize_llm_config_for_cache_key(&mut captioning.llm);
    }
    if let Some(image_classification) = normalized.image_classification.as_mut() {
        normalize_llm_config_for_cache_key(&mut image_classification.llm);
    }
    if let Some(chunking) = normalized.chunking.as_mut()
        && let Some(embedding) = chunking.embedding.as_mut()
        && let crate::core::config::EmbeddingModelType::Llm { llm } = &mut embedding.model
    {
        normalize_llm_config_for_cache_key(llm);
    }

    let mut hasher = blake3::Hasher::new();
    hasher.update(mime_type.as_bytes());
    if let Ok(bytes) = rmp_serde::to_vec(&normalized) {
        hasher.update(&bytes);
    }

    // Include request state that affects the output but is omitted from serialization.
    if let Some(limit) = normalized.cancel_token.as_ref().and_then(|token| token.pdf_page_limit) {
        hasher.update(b"\x00pdf_page_limit_v2\x00");
        hasher.update(&(limit as u64).to_le_bytes());
    }
    hasher.update(b"\x00source_name\x00");
    if let Some(name) = normalized.source_name.as_deref() {
        hasher.update(name.as_bytes());
    }
    hasher.update(b"\x00tessdata\x00");
    if let Some(ocr) = normalized.ocr.as_ref()
        && let Some(tessdata) = ocr.tessdata_bytes.as_ref()
    {
        hasher.update(&tessdata_digest(tessdata));
    }

    let hash = hasher.finalize();
    hex::encode(&hash.as_bytes()[..16])
}

/// Digest of a caller-supplied tessdata map (keys, lengths and contents), memoised per `Arc`.
///
/// Hashing several megabytes of traineddata with blake3 on every request is wasted work when the
/// same map is reused across requests (the `Arc` is shared by every config clone). Entries hold a
/// `Weak` so the model bytes are not kept alive, and `Arc::get_mut` cannot succeed while a `Weak`
/// exists, so a memoised map is immutable for as long as its entry is live.
fn tessdata_digest(tessdata: &std::sync::Arc<std::collections::HashMap<String, bytes::Bytes>>) -> [u8; 32] {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, Weak};

    type Map = HashMap<String, bytes::Bytes>;
    const MAX_MEMOISED: usize = 8;
    static MEMO: Mutex<Vec<(Weak<Map>, [u8; 32])>> = Mutex::new(Vec::new());

    {
        let mut memo = MEMO.lock().unwrap_or_else(|e| e.into_inner());
        memo.retain(|(weak, _)| weak.strong_count() > 0);
        if let Some((_, digest)) = memo
            .iter()
            .find(|(weak, _)| std::ptr::eq(weak.as_ptr(), Arc::as_ptr(tessdata)))
        {
            return *digest;
        }
    }

    let mut hasher = blake3::Hasher::new();
    let mut keys: Vec<&String> = tessdata.keys().collect();
    keys.sort();
    for key in keys {
        hasher.update(key.as_bytes());
        hasher.update(&(tessdata[key].len() as u64).to_le_bytes());
        hasher.update(&tessdata[key]);
    }
    let digest = *hasher.finalize().as_bytes();

    let mut memo = MEMO.lock().unwrap_or_else(|e| e.into_inner());
    if memo.len() >= MAX_MEMOISED {
        memo.remove(0);
    }
    memo.push((Arc::downgrade(tessdata), digest));
    digest
}

/// Get or initialize the global extraction cache.
fn get_extraction_cache() -> Option<&'static crate::cache::GenericCache> {
    use std::sync::OnceLock;
    static CACHE: OnceLock<Option<crate::cache::GenericCache>> = OnceLock::new();

    CACHE
        .get_or_init(|| crate::cache::GenericCache::new("extraction".to_string(), None, 30.0, 2000.0, 500.0).ok())
        .as_ref()
}

pub(in crate::core::extractor) async fn extract_bytes_with_extractor_and_layout_pages(
    content: &[u8],
    shared: Option<&bytes::Bytes>,
    mime_type: &str,
    config: &ExtractionConfig,
    pages: Option<&crate::core::layout_pages::LayoutPageSelection>,
) -> Result<ExtractedDocument> {
    let config = config.normalized();
    let config = config.as_ref();

    crate::core::config::concurrency::init_thread_pools(config.concurrency.as_ref());

    crate::extractors::ensure_initialized()?;

    let (extractor, is_builtin) = super::helpers::get_extractor_with_layout_pages(mime_type, pages)?;

    let run_extractor = || async {
        match shared {
            Some(shared) => extractor.extract_shared(shared.clone(), mime_type, config).await,
            None => extractor.extract_content(content, mime_type, config).await,
        }
    };
    let extraction = async {
        #[cfg(feature = "otel")]
        {
            let stage_span = crate::telemetry::spans::extraction_stage_span(extractor.name(), extractor.priority());
            Box::pin(run_extractor()).instrument(stage_span).await
        }
        #[cfg(not(feature = "otel"))]
        Box::pin(run_extractor()).await
    };
    #[cfg(all(
        feature = "pdf",
        feature = "ocr",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    let (extraction, placement) = crate::extraction::image_ocr::pdf_gap::capture(
        is_builtin
            && pages.is_none()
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

    let mut doc = match extraction {
        Ok(doc) => doc,
        Err(e) => {
            return match super::lenient::recovery_reason(&e, mime_type, config) {
                Some(reason) => super::lenient::extract_plain_text(content, mime_type, config, &reason).await,
                None => Err(e),
            };
        }
    };

    ensure_builtin_extraction_method(&mut doc, is_builtin);

    let builtin_extractor = is_builtin.then(|| extractor.name());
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
    Ok(result)
}

#[cfg(test)]
mod cache_key_tests {
    use super::{ensure_builtin_extraction_method, hash_extraction_config};
    use crate::core::config::ExtractionConfig;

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

    #[test]
    fn pdf_page_prefixes_have_distinct_file_and_bytes_cache_config_keys() {
        let key = |limit| {
            let mut token = crate::cancellation::CancellationToken::new();
            token.pdf_page_limit = limit;
            let config = ExtractionConfig {
                cancel_token: Some(token),
                ..Default::default()
            };
            hash_extraction_config(&config, "application/pdf")
        };
        assert_ne!(key(None), key(Some(1)));
        assert_ne!(key(Some(1)), key(Some(2)));
        assert_ne!(key(None), key(Some(2)));
    }

    #[test]
    fn source_name_changes_the_cache_key() {
        let a = ExtractionConfig {
            source_name: Some("snippet.py".to_string()),
            ..Default::default()
        };
        let b = ExtractionConfig {
            source_name: Some("snippet.rb".to_string()),
            ..Default::default()
        };
        assert_ne!(
            hash_extraction_config(&a, "text/x-source-code"),
            hash_extraction_config(&b, "text/x-source-code"),
            "source_name (serde-skipped) must be part of the cache key"
        );
    }

    #[test]
    fn tessdata_digest_is_memoised_per_shared_map_and_tracks_content() {
        use std::collections::HashMap;
        use std::sync::Arc;

        let map = |b: &'static [u8]| Arc::new(HashMap::from([("eng".to_string(), bytes::Bytes::from_static(b))]));
        let a = map(&[1, 2, 3]);
        let first = super::tessdata_digest(&a);
        assert_eq!(
            first,
            super::tessdata_digest(&Arc::clone(&a)),
            "a shared map keeps its digest"
        );
        assert_eq!(
            first,
            super::tessdata_digest(&map(&[1, 2, 3])),
            "equal content hashes equal"
        );
        assert_ne!(
            first,
            super::tessdata_digest(&map(&[3, 2, 1])),
            "different content hashes differently"
        );
    }

    #[test]
    #[cfg(feature = "ocr")]
    fn tessdata_bytes_changes_the_cache_key() {
        use crate::core::config::OcrConfig;
        use std::collections::HashMap;

        let mut eng = HashMap::new();
        eng.insert("eng".to_string(), bytes::Bytes::from_static(&[1u8, 2, 3]));
        let mut deu = HashMap::new();
        deu.insert("eng".to_string(), bytes::Bytes::from_static(&[9u8, 9, 9]));

        let a = ExtractionConfig {
            ocr: Some(OcrConfig {
                tessdata_bytes: Some(std::sync::Arc::new(eng)),
                ..OcrConfig::default()
            }),
            ..Default::default()
        };
        let b = ExtractionConfig {
            ocr: Some(OcrConfig {
                tessdata_bytes: Some(std::sync::Arc::new(deu)),
                ..OcrConfig::default()
            }),
            ..Default::default()
        };
        assert_ne!(
            hash_extraction_config(&a, "image/png"),
            hash_extraction_config(&b, "image/png"),
            "tessdata_bytes (serde-skipped) must be part of the cache key"
        );
    }

    #[test]
    fn every_spelling_of_one_effective_tessdata_model_shares_a_cache_key() {
        use crate::core::config::{OcrConfig, TessdataModel};

        let (fast, best) = (Some(TessdataModel::Fast), Some(TessdataModel::Best));
        let key = |top_level, section: Option<Option<TessdataModel>>| {
            let config = ExtractionConfig {
                tessdata_model: top_level,
                ocr: section.map(|tessdata_model| OcrConfig {
                    tessdata_model,
                    ..OcrConfig::default()
                }),
                ..Default::default()
            };
            hash_extraction_config(&config, "application/pdf")
        };

        assert_eq!(key(None, None), key(fast, None), "an unset set is the default one");
        assert_ne!(key(None, None), key(best, None));
        let section_fast = key(None, Some(None));
        for (top_level, section) in [(fast, None), (None, fast), (fast, fast), (best, fast)] {
            assert_eq!(section_fast, key(top_level, Some(section)), "{top_level:?} {section:?}");
        }
        let section_best = key(best, Some(None));
        assert_ne!(section_fast, section_best);
        for (top_level, section) in [(None, best), (fast, best), (best, best)] {
            assert_eq!(section_best, key(top_level, Some(section)), "{top_level:?} {section:?}");
        }
    }

    #[test]
    #[cfg(feature = "ocr")]
    fn tesseract_use_cache_does_not_change_the_cache_key() {
        use crate::core::config::OcrConfig;
        use crate::types::TesseractConfig;

        let cache_on = ExtractionConfig {
            ocr: Some(OcrConfig {
                tesseract_config: Some(TesseractConfig {
                    use_cache: true,
                    ..TesseractConfig::default()
                }),
                ..OcrConfig::default()
            }),
            ..Default::default()
        };
        let cache_off = ExtractionConfig {
            ocr: Some(OcrConfig {
                tesseract_config: Some(TesseractConfig {
                    use_cache: false,
                    ..TesseractConfig::default()
                }),
                ..OcrConfig::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            hash_extraction_config(&cache_on, "image/png"),
            hash_extraction_config(&cache_off, "image/png"),
            "ocr.tesseract_config.use_cache is a cache-control field and must not affect the \
             extraction-cache key (#693)"
        );
    }

    #[test]
    #[cfg(feature = "ocr")]
    fn tesseract_psm_changes_the_cache_key() {
        use crate::core::config::OcrConfig;
        use crate::types::TesseractConfig;

        let psm_auto = ExtractionConfig {
            ocr: Some(OcrConfig {
                tesseract_config: Some(TesseractConfig {
                    psm: Some(3),
                    ..TesseractConfig::default()
                }),
                ..OcrConfig::default()
            }),
            ..Default::default()
        };
        let psm_sparse = ExtractionConfig {
            ocr: Some(OcrConfig {
                tesseract_config: Some(TesseractConfig {
                    psm: Some(11),
                    ..TesseractConfig::default()
                }),
                ..OcrConfig::default()
            }),
            ..Default::default()
        };
        assert_ne!(
            hash_extraction_config(&psm_auto, "image/png"),
            hash_extraction_config(&psm_sparse, "image/png"),
            "psm changes Tesseract's recognized output and must be part of the cache key"
        );
    }

    #[test]
    fn ocr_mode_changes_the_cache_key() {
        let auto = ExtractionConfig::default();
        let scanned = ExtractionConfig {
            ocr_mode: crate::OcrMode::ScannedPages { min_confidence: 0.7 },
            ..Default::default()
        };
        assert_ne!(
            hash_extraction_config(&auto, "application/pdf"),
            hash_extraction_config(&scanned, "application/pdf"),
            "ocr_mode selects different pages for OCR and must be part of the cache key"
        );
    }

    #[test]
    fn scanned_pages_min_confidence_changes_the_cache_key() {
        let lenient = ExtractionConfig {
            ocr_mode: crate::OcrMode::ScannedPages { min_confidence: 0.6 },
            ..Default::default()
        };
        let strict = ExtractionConfig {
            ocr_mode: crate::OcrMode::ScannedPages { min_confidence: 0.9 },
            ..Default::default()
        };
        assert_ne!(
            hash_extraction_config(&lenient, "application/pdf"),
            hash_extraction_config(&strict, "application/pdf"),
            "min_confidence selects different pages for OCR and must be part of the cache key"
        );
    }

    /// Build two `LlmConfig`s that are identical except for `cache`: one with a populated
    /// `LlmCacheConfig`, one with `None`. Shared by every `*_llm_cache_does_not_change_the_cache_key`
    /// test below, one per struct in which `LlmConfig` is embedded.
    fn llm_configs_differing_only_in_cache() -> (crate::core::config::LlmConfig, crate::core::config::LlmConfig) {
        use crate::core::config::{LlmCacheConfig, LlmConfig};

        let cache_on = LlmConfig {
            model: "openai/gpt-4o".to_string(),
            cache: Some(Box::new(LlmCacheConfig {
                backend: Some("memory".to_string()),
                max_entries: Some(512),
                ..LlmCacheConfig::default()
            })),
            ..LlmConfig::default()
        };
        let cache_off = LlmConfig {
            model: "openai/gpt-4o".to_string(),
            cache: None,
            ..LlmConfig::default()
        };
        (cache_on, cache_off)
    }

    #[test]
    #[cfg(feature = "ocr")]
    fn ocr_vlm_config_llm_cache_does_not_change_the_cache_key() {
        use crate::core::config::OcrConfig;

        let (cache_on, cache_off) = llm_configs_differing_only_in_cache();
        let a = ExtractionConfig {
            ocr: Some(OcrConfig {
                vlm_config: Some(cache_on),
                ..OcrConfig::default()
            }),
            ..Default::default()
        };
        let b = ExtractionConfig {
            ocr: Some(OcrConfig {
                vlm_config: Some(cache_off),
                ..OcrConfig::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            hash_extraction_config(&a, "application/pdf"),
            hash_extraction_config(&b, "application/pdf"),
            "ocr.vlm_config.cache is a cache-control field and must not affect the extraction-cache key"
        );
    }

    #[test]
    #[cfg(feature = "ocr")]
    fn ocr_pipeline_stage_vlm_config_llm_cache_does_not_change_the_cache_key() {
        use crate::core::config::{OcrConfig, OcrPipelineConfig, OcrPipelineStage, OcrQualityThresholds};

        fn stage(vlm_config: crate::core::config::LlmConfig) -> OcrPipelineStage {
            OcrPipelineStage {
                backend: "vlm".to_string(),
                priority: 100,
                language: None,
                tesseract_config: None,
                paddle_ocr_settings: None,
                vlm_config: Some(vlm_config),
                backend_options: None,
            }
        }

        let (cache_on, cache_off) = llm_configs_differing_only_in_cache();
        let a = ExtractionConfig {
            ocr: Some(OcrConfig {
                pipeline: Some(OcrPipelineConfig {
                    stages: vec![stage(cache_on)],
                    quality_thresholds: OcrQualityThresholds::default(),
                }),
                ..OcrConfig::default()
            }),
            ..Default::default()
        };
        let b = ExtractionConfig {
            ocr: Some(OcrConfig {
                pipeline: Some(OcrPipelineConfig {
                    stages: vec![stage(cache_off)],
                    quality_thresholds: OcrQualityThresholds::default(),
                }),
                ..OcrConfig::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            hash_extraction_config(&a, "application/pdf"),
            hash_extraction_config(&b, "application/pdf"),
            "ocr.pipeline.stages[].vlm_config.cache is a cache-control field and must not \
             affect the extraction-cache key"
        );
    }

    #[test]
    fn structured_extraction_llm_cache_does_not_change_the_cache_key() {
        use crate::core::config::StructuredExtractionConfig;

        let (cache_on, cache_off) = llm_configs_differing_only_in_cache();
        let build = |llm| StructuredExtractionConfig {
            schema: serde_json::json!({"type": "object"}),
            schema_name: StructuredExtractionConfig::default_schema_name(),
            schema_description: None,
            strict: false,
            prompt: None,
            llm,
        };
        let a = ExtractionConfig {
            structured_extraction: Some(build(cache_on)),
            ..Default::default()
        };
        let b = ExtractionConfig {
            structured_extraction: Some(build(cache_off)),
            ..Default::default()
        };
        assert_eq!(
            hash_extraction_config(&a, "text/plain"),
            hash_extraction_config(&b, "text/plain"),
            "structured_extraction.llm.cache is a cache-control field and must not affect the \
             extraction-cache key"
        );
    }

    #[test]
    fn ner_llm_cache_does_not_change_the_cache_key() {
        use crate::core::config::NerConfig;

        let (cache_on, cache_off) = llm_configs_differing_only_in_cache();
        let a = ExtractionConfig {
            ner: Some(NerConfig {
                llm: Some(cache_on),
                ..NerConfig::default()
            }),
            ..Default::default()
        };
        let b = ExtractionConfig {
            ner: Some(NerConfig {
                llm: Some(cache_off),
                ..NerConfig::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            hash_extraction_config(&a, "text/plain"),
            hash_extraction_config(&b, "text/plain"),
            "ner.llm.cache is a cache-control field and must not affect the extraction-cache key"
        );
    }

    #[test]
    fn summarization_llm_cache_does_not_change_the_cache_key() {
        use crate::core::config::SummarizationConfig;

        let (cache_on, cache_off) = llm_configs_differing_only_in_cache();
        let a = ExtractionConfig {
            summarization: Some(SummarizationConfig {
                llm: Some(cache_on),
                ..SummarizationConfig::default()
            }),
            ..Default::default()
        };
        let b = ExtractionConfig {
            summarization: Some(SummarizationConfig {
                llm: Some(cache_off),
                ..SummarizationConfig::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            hash_extraction_config(&a, "text/plain"),
            hash_extraction_config(&b, "text/plain"),
            "summarization.llm.cache is a cache-control field and must not affect the extraction-cache key"
        );
    }

    #[test]
    fn translation_llm_cache_does_not_change_the_cache_key() {
        use crate::core::config::TranslationConfig;

        let (cache_on, cache_off) = llm_configs_differing_only_in_cache();
        let build = |llm| TranslationConfig {
            target_lang: "de".to_string(),
            source_lang: None,
            preserve_markup: false,
            llm,
        };
        let a = ExtractionConfig {
            translation: Some(build(cache_on)),
            ..Default::default()
        };
        let b = ExtractionConfig {
            translation: Some(build(cache_off)),
            ..Default::default()
        };
        assert_eq!(
            hash_extraction_config(&a, "text/plain"),
            hash_extraction_config(&b, "text/plain"),
            "translation.llm.cache is a cache-control field and must not affect the extraction-cache key"
        );
    }

    #[test]
    fn page_classification_llm_cache_does_not_change_the_cache_key() {
        use crate::core::config::PageClassificationConfig;

        let (cache_on, cache_off) = llm_configs_differing_only_in_cache();
        let build = |llm| PageClassificationConfig {
            prompt_template: None,
            labels: vec!["invoice".to_string(), "receipt".to_string()],
            multi_label: false,
            llm,
        };
        let a = ExtractionConfig {
            page_classification: Some(build(cache_on)),
            ..Default::default()
        };
        let b = ExtractionConfig {
            page_classification: Some(build(cache_off)),
            ..Default::default()
        };
        assert_eq!(
            hash_extraction_config(&a, "text/plain"),
            hash_extraction_config(&b, "text/plain"),
            "page_classification.llm.cache is a cache-control field and must not affect the \
             extraction-cache key"
        );
    }

    #[test]
    fn chunk_classification_llm_cache_does_not_change_the_cache_key() {
        use crate::core::config::{ChunkClassificationConfig, ChunkClassificationDefinition};

        let (cache_on, cache_off) = llm_configs_differing_only_in_cache();
        let build = |llm| ChunkClassificationConfig {
            prompt_template: None,
            definitions: vec![ChunkClassificationDefinition {
                label: "topic".to_string(),
                description: "the chunk's topic".to_string(),
            }],
            llm,
            batch_size: ChunkClassificationConfig::default_batch_size(),
            max_concurrency: ChunkClassificationConfig::default_max_concurrency(),
        };
        let a = ExtractionConfig {
            chunk_classification: Some(build(cache_on)),
            ..Default::default()
        };
        let b = ExtractionConfig {
            chunk_classification: Some(build(cache_off)),
            ..Default::default()
        };
        assert_eq!(
            hash_extraction_config(&a, "text/plain"),
            hash_extraction_config(&b, "text/plain"),
            "chunk_classification.llm.cache is a cache-control field and must not affect the \
             extraction-cache key"
        );
    }

    #[test]
    fn captioning_llm_cache_does_not_change_the_cache_key() {
        use crate::core::config::CaptioningConfig;

        let (cache_on, cache_off) = llm_configs_differing_only_in_cache();
        let build = |llm| CaptioningConfig {
            llm,
            prompt: None,
            min_image_area: CaptioningConfig::default_min_image_area(),
            alt_text: Default::default(),
        };
        let a = ExtractionConfig {
            captioning: Some(build(cache_on)),
            ..Default::default()
        };
        let b = ExtractionConfig {
            captioning: Some(build(cache_off)),
            ..Default::default()
        };
        assert_eq!(
            hash_extraction_config(&a, "image/png"),
            hash_extraction_config(&b, "image/png"),
            "captioning.llm.cache is a cache-control field and must not affect the extraction-cache key"
        );
    }

    #[test]
    fn image_classification_llm_cache_does_not_change_the_cache_key() {
        use crate::core::config::ImageClassificationConfig;

        let (cache_on, cache_off) = llm_configs_differing_only_in_cache();
        let build = |llm| ImageClassificationConfig {
            llm,
            labels: ImageClassificationConfig::default_labels(),
            prompt: None,
            min_image_area: ImageClassificationConfig::default_min_image_area(),
            classify_below_confidence: ImageClassificationConfig::default_classify_below_confidence(),
        };
        let a = ExtractionConfig {
            image_classification: Some(build(cache_on)),
            ..Default::default()
        };
        let b = ExtractionConfig {
            image_classification: Some(build(cache_off)),
            ..Default::default()
        };
        assert_eq!(
            hash_extraction_config(&a, "image/png"),
            hash_extraction_config(&b, "image/png"),
            "image_classification.llm.cache is a cache-control field and must not affect the extraction-cache key"
        );
    }

    #[test]
    fn captioning_alt_text_mode_changes_the_cache_key() {
        use crate::core::config::{CaptionAltTextMode, CaptioningConfig};

        let build = |alt_text| ExtractionConfig {
            captioning: Some(CaptioningConfig {
                llm: crate::core::config::LlmConfig::default(),
                prompt: None,
                min_image_area: CaptioningConfig::default_min_image_area(),
                alt_text,
            }),
            ..Default::default()
        };

        assert_ne!(
            hash_extraction_config(&build(CaptionAltTextMode::Preserve), "image/png"),
            hash_extraction_config(&build(CaptionAltTextMode::Replace), "image/png"),
            "captioning alt-text precedence changes rendered output and must affect the cache key"
        );
    }

    #[test]
    fn chunking_embedding_llm_cache_does_not_change_the_cache_key() {
        use crate::core::config::{ChunkingConfig, EmbeddingConfig, EmbeddingModelType};

        let (cache_on, cache_off) = llm_configs_differing_only_in_cache();
        let build = |llm| ExtractionConfig {
            chunking: Some(ChunkingConfig {
                embedding: Some(EmbeddingConfig {
                    model: EmbeddingModelType::Llm { llm: Box::new(llm) },
                    ..EmbeddingConfig::default()
                }),
                ..ChunkingConfig::default()
            }),
            ..Default::default()
        };
        let a = build(cache_on);
        let b = build(cache_off);
        assert_eq!(
            hash_extraction_config(&a, "text/plain"),
            hash_extraction_config(&b, "text/plain"),
            "chunking.embedding.model (EmbeddingModelType::Llm).cache is a cache-control field \
             and must not affect the extraction-cache key"
        );
    }

    /// Pinning test, not proof of the fix: an `LlmConfig` field that genuinely changes
    /// extraction output (the model routed to) must still change the cache key.
    #[test]
    fn structured_extraction_llm_model_changes_the_cache_key() {
        use crate::core::config::{LlmConfig, StructuredExtractionConfig};

        let build = |model: &str| StructuredExtractionConfig {
            schema: serde_json::json!({"type": "object"}),
            schema_name: StructuredExtractionConfig::default_schema_name(),
            schema_description: None,
            strict: false,
            prompt: None,
            llm: LlmConfig {
                model: model.to_string(),
                ..LlmConfig::default()
            },
        };
        let a = ExtractionConfig {
            structured_extraction: Some(build("openai/gpt-4o-mini")),
            ..Default::default()
        };
        let b = ExtractionConfig {
            structured_extraction: Some(build("openai/gpt-4o")),
            ..Default::default()
        };
        assert_ne!(
            hash_extraction_config(&a, "text/plain"),
            hash_extraction_config(&b, "text/plain"),
            "the routed model changes the LLM output and must be part of the extraction-cache key"
        );
    }
}

/// #217: extractor fallback chain behavior.
#[cfg(all(test, feature = "tokio-runtime", not(target_arch = "wasm32")))]
mod issue_217_fallback_tests {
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
        let result = extract_with_candidates(&file_path, FALLBACK_MIME, &config, candidates)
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

    /// A hard failure ([`XbergError::Parsing`] — the shape an encrypted file or a
    /// corrupt archive surfaces as) must NOT cascade to a lower-priority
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
        let result = extract_with_candidates(&file_path, FALLBACK_MIME, &config, candidates).await;

        match result {
            Err(XbergError::Parsing { message, .. }) => {
                assert_eq!(message, "corrupt or encrypted content");
            }
            other => panic!("a hard failure must propagate directly, not cascade: {other:?}"),
        }
    }

    #[cfg(all(feature = "pdf", feature = "ocr"))]
    #[tokio::test]
    #[serial_test::serial]
    async fn pdf_ocr_failure_allows_extractor_fallback_but_backend_cancellation_is_terminal() {
        use crate::core::config::{ConcurrencyConfig, OcrConfig};
        use crate::extractors::pdf::PdfExtractor;
        use crate::extractors::pdf::ocr::build_minimal_two_page_pdf_with_sizes;
        use crate::plugins::{OcrBackend, OcrBackendType, register_ocr_backend, unregister_ocr_backend};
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
            concurrency: Some(ConcurrencyConfig {
                max_threads: Some(1),
                ..Default::default()
            }),
            ocr: Some(OcrConfig {
                backend: BACKEND.to_string(),
                ..Default::default()
            }),
            ..Default::default()
        };

        for cancel_second_page in [false, true] {
            FALLBACK_CALLS.store(0, Ordering::SeqCst);
            let calls = Arc::new(AtomicUsize::new(0));
            register_ocr_backend(Arc::new(FailingBackend {
                cancel_second_page,
                calls: Arc::clone(&calls),
            }))
            .unwrap();
            let candidates = registry.get_candidates(&path, PDF_MIME);
            let result = extract_with_candidates(&path, PDF_MIME, &config, candidates).await;
            unregister_ocr_backend(BACKEND).unwrap();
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
        use crate::plugins::{DocumentExtractor, Plugin};
        use async_trait::async_trait;
        use serial_test::serial;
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
                let token = config.cancel_token.as_ref().expect("the test supplies a token");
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

        struct Registered;

        impl Registered {
            fn new(calls: &Arc<AtomicUsize>, cut: Cut) -> Self {
                crate::plugins::registry::get_document_extractor_registry()
                    .write()
                    .register(Arc::new(Stopping {
                        calls: Arc::clone(calls),
                        cut,
                    }))
                    .unwrap();
                Self
            }
        }

        impl Drop for Registered {
            fn drop(&mut self) {
                let _ = crate::plugins::registry::get_document_extractor_registry()
                    .write()
                    .remove(NAME);
            }
        }

        /// Extract the same file twice, each time on a fresh token, and return how often the
        /// extractor ran: once means the second call was served from the file cache.
        async fn extractor_runs_for_two_calls(cut: Cut, unique: &str) -> usize {
            let calls = Arc::new(AtomicUsize::new(0));
            let _registered = Registered::new(&calls, cut);
            let directory = tempdir().unwrap();
            let path = directory.path().join("input.bin");
            // The cache outlives the test process, so each run needs content no earlier run cached.
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            std::fs::write(&path, format!("time limit cache test {unique} {nonce}")).unwrap();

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
                    cancel_token: Some(CancellationToken::new()),
                    ..Default::default()
                };
                extract_file_scoped(&path, MIME, &config)
                    .await
                    .expect("the stub extractor succeeds");
            }
            calls.load(Ordering::SeqCst)
        }

        #[tokio::test]
        #[serial]
        async fn a_result_cut_short_by_the_time_limit_is_not_written_to_the_file_cache() {
            assert_eq!(
                extractor_runs_for_two_calls(Cut::PageUnread, "unread").await,
                2,
                "a partial document must be extracted again, not served from the cache"
            );
        }

        #[tokio::test]
        #[serial]
        async fn a_result_whose_post_processing_stage_was_dropped_is_not_written_to_the_file_cache() {
            assert_eq!(
                extractor_runs_for_two_calls(Cut::StageDropped, "stage-dropped").await,
                2,
                "a document missing a stage's output must be extracted again, not served from the cache"
            );
        }

        #[tokio::test]
        #[serial]
        async fn a_stop_that_left_no_page_unread_still_writes_the_file_cache() {
            assert_eq!(
                extractor_runs_for_two_calls(Cut::Nothing, "complete").await,
                1,
                "a stop that cut nothing short leaves a complete document, which is cached"
            );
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
        use serial_test::serial;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        /// Aliases the xlam MIME type, which `validate_mime_type` accepts and no other test uses; the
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
                let token = config.cancel_token.as_ref().expect("the entry point supplies a token");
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

        struct Registered;

        impl Registered {
            fn new(seen: &Arc<Seen>) -> Self {
                crate::plugins::registry::get_document_extractor_registry()
                    .write()
                    .register(Arc::new(Stopping { seen: Arc::clone(seen) }))
                    .unwrap();
                Self
            }
        }

        impl Drop for Registered {
            fn drop(&mut self) {
                let _ = crate::plugins::registry::get_document_extractor_registry()
                    .write()
                    .remove(NAME);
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
            let _registered = Registered::new(&seen);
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
                extraction_timeout_secs: Some(600),
                cancel_token: Some(caller_token.clone()),
                ..Default::default()
            };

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
        #[serial]
        async fn a_token_reused_after_a_partial_file_result_starts_unstopped() {
            assert_reused_token_starts_unstopped(Route::File).await;
        }

        #[tokio::test]
        #[serial]
        async fn a_token_reused_after_a_partial_bytes_result_starts_unstopped() {
            assert_reused_token_starts_unstopped(Route::Bytes).await;
        }
    }
}

//! Engine-internal extraction implementation.
//!
//! This module holds the extraction internals moved verbatim from
//! `core/extract/mod.rs`. The public free functions `crate::extract` /
//! `crate::extract_batch` delegate here via a process-global default
//! [`crate::engine::Engine`].

use crate::cancellation::check_cancelled;
use crate::core::extractor::cache_context::{CacheDependency, apply_context, context_unchanged, fingerprint};
use crate::core::extractor::cache_key::{
    RegistryGenerations, canonical_json, config_fingerprint, lifecycle_registry_generations, plugins_unchanged_since,
};
use crate::core::extractor::{cacheability, validate_forced_ocr};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
#[cfg(feature = "otel")]
use tracing::Instrument;

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
use crate::core::extractor::time_limit;
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
use std::future::Future;
use std::sync::Arc;
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
use std::time::Duration;
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
use web_time::Instant;

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
type PendingBatchItem = (usize, ExtractInput, String);

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
async fn scope_batch_input_progress<F, T>(
    progress: Arc<dyn crate::engine::seams::ProgressSink>,
    index: usize,
    future: F,
) -> T
where
    F: Future<Output = T>,
{
    crate::engine::seams::scope_progress(progress, Some(index), future).await
}

#[cfg(feature = "url-ingestion")]
use crawlberg::{CrawlConfig, CrawlEngine, CrawlPageResult, DownloadedDocument, ScrapeResult};

#[cfg(feature = "url-ingestion")]
use crate::core::config::UrlExtractionMode;
use crate::core::config::{
    ExtractInput, ExtractInputKind, ExtractionConfig, ExtractionErrorItem, ExtractionErrorType, ExtractionResult,
    ExtractionSummary,
};
#[cfg(feature = "url-ingestion")]
use crate::error::map_crawl_error;
#[cfg(feature = "url-ingestion")]
use crate::types::ExtractedUri;
use crate::types::{ExtractedDocument, SourceInfo, UriKind};
use crate::{Result, XbergError};

#[cfg(feature = "url-ingestion")]
use crate::core::extractor::{DocumentSupplement, extract_bytes_supplemented};
use crate::core::extractor::{PendingEntry, extract_file_deferring_write};
use crate::engine::seams::{CacheBackend, CacheKey, ProgressEvent};

const HTTP_SCHEME: &str = "http://";
const HTTPS_SCHEME: &str = "https://";
const FILE_SCHEME: &str = "file://";

/// Stable progress-sink stage labels for the single-input [`extract`] entry point.
///
/// Chosen at coarse, stable lifecycle points only (session start, cache hit,
/// completion, error) — never per-page or per-chunk — per the [`ProgressSink`]
/// "coarse progress" contract (`crate::engine::seams::ProgressSink`).
const PROGRESS_STAGE_START: &str = "extract_start";
const PROGRESS_STAGE_CACHE_HIT: &str = "extract_cache_hit";
const PROGRESS_STAGE_COMPLETE: &str = "extract_complete";
const PROGRESS_STAGE_ERROR: &str = "extract_error";
const BATCH_PROGRESS_STAGE_START: &str = "extract_batch_start";
const BATCH_PROGRESS_STAGE_CACHE_HIT: &str = "extract_batch_cache_hit";
const BATCH_PROGRESS_STAGE_COMPLETE: &str = "extract_batch_complete";
const BATCH_PROGRESS_STAGE_ERROR: &str = "extract_batch_error";

/// Namespace prefix mixed into the content-hash cache key so a future,
/// incompatible key derivation can never collide with entries this version wrote.
const CACHE_KEY_NAMESPACE: &[u8] = b"xberg-engine-extract-v3";
const BATCH_CACHE_KEY_NAMESPACE: &[u8] = b"xberg-engine-extract-batch-item-v1";

/// Extract content from a single bytes or URI input.
///
/// Honours the injected [`CacheBackend`](crate::engine::seams::CacheBackend) and
/// [`ProgressSink`](crate::engine::seams::ProgressSink) seams: a content-hash cache
/// hit for a bytes input (keyed on the raw bytes plus the resolved
/// [`ExtractionConfig`]) returns the cached [`ExtractionResult`] and skips
/// extraction entirely; a miss runs extraction as before and, on success,
/// populates the cache for next time. A local path input is cached in the same
/// backend, one document per file, by `extract_file_deferring_write`. The cache defaults to
/// [`DiskCache`](crate::engine::seams::DiskCache) and is consulted only when
/// [`ExtractionConfig::use_cache`] is set; progress defaults to
/// [`NoopProgressSink`](crate::engine::seams::NoopProgressSink).
pub(crate) async fn extract(
    inner: &super::EngineInner,
    input: ExtractInput,
    config: &ExtractionConfig,
) -> Result<ExtractionResult> {
    let operation = crate::core::runtime::pin_boxed(|| cacheability::scope(extract_scoped(inner, input, config)));
    #[cfg(all(feature = "liter-llm", not(target_arch = "wasm32")))]
    let operation = crate::llm::transport::scoped(inner.llm_client.clone(), operation);
    operation.await
}

async fn extract_scoped(
    inner: &super::EngineInner,
    input: ExtractInput,
    config: &ExtractionConfig,
) -> Result<ExtractionResult> {
    inner.progress.emit(ProgressEvent {
        stage: PROGRESS_STAGE_START.to_string(),
        message: None,
        fraction: Some(0.0),
    });

    // Every failure after the start event goes through here, so none ends without an error event. ~keep
    match extract_started(inner, input, config).await {
        Ok((output, stage)) => {
            inner.progress.emit(ProgressEvent {
                stage: stage.to_string(),
                message: None,
                fraction: Some(1.0),
            });
            Ok(output)
        }
        Err(error) => {
            emit_error(inner, PROGRESS_STAGE_ERROR, &error);
            Err(error)
        }
    }
}

/// [`extract_scoped`] between its progress events. A success carries the stage it is reported as.
async fn extract_started(
    inner: &super::EngineInner,
    input: ExtractInput,
    config: &ExtractionConfig,
) -> Result<(ExtractionResult, &'static str)> {
    config
        .validate()
        .and_then(|()| validate_input_options(std::iter::once(&input)))
        .and_then(|()| check_cancelled(config.runtime.cancel_token.as_ref()))
        .and_then(|()| validate_effective_inputs(std::iter::once(&input), config))?;

    prepare_cache_key_plugins(std::slice::from_ref(&input), config).await?;
    let (hit, write) = lookup_cached_result(inner, &input, config, content_cache_key).await?;
    if let Some(cached) = hit {
        return Ok((cached, PROGRESS_STAGE_CACHE_HIT));
    }

    // Type-erased so `extract`'s future does not nest `extract_uncached`'s whole
    // (already very deep) future type inside its own. Without this the compiler
    // exceeds the recursion limit proving `Send` for the combined future, and any
    // caller doing `tokio::spawn(xberg::extract(..))` — the canonical usage — fails
    // to compile with E0275. ~keep
    //
    // No `+ Send` on wasm32: extractor futures are `!Send` there (`async_trait(?Send)`,
    // see `plugins/extractor/trait.rs`), and the JS-backed futures pulled in through
    // crawlberg/reqwest's wasm backend (`JsFuture`, wasm-bindgen closures) are never
    // `Send` either. wasm32 has no OS threads and no `tokio::spawn`, so nothing needs
    // the bound there — mirrors the `extract_batch` split below. ~keep
    #[cfg(not(target_arch = "wasm32"))]
    let uncached: std::pin::Pin<Box<dyn std::future::Future<Output = Result<ExtractionResult>> + Send>> =
        crate::core::runtime::pin_boxed(|| extract_uncached(input, config, &inner.cache));
    #[cfg(target_arch = "wasm32")]
    let uncached: std::pin::Pin<Box<dyn std::future::Future<Output = Result<ExtractionResult>>>> =
        crate::core::runtime::pin_boxed(|| extract_uncached(input, config, &inner.cache));
    let result = uncached.await;
    publish_result(inner.cache.as_ref(), write.as_ref(), &result, config).await;

    Ok((result?, PROGRESS_STAGE_COMPLETE))
}

#[cfg(all(feature = "pdf", feature = "layout-detection"))]
pub(crate) async fn extract_with_layout_pages(
    inner: &super::EngineInner,
    input: ExtractInput,
    config: &ExtractionConfig,
    pages: &crate::core::layout_pages::LayoutPageSelection,
) -> Result<ExtractionResult> {
    inner.progress.emit(ProgressEvent {
        stage: PROGRESS_STAGE_START.to_string(),
        message: None,
        fraction: Some(0.0),
    });
    let operation = async {
        if input.kind != ExtractInputKind::Bytes {
            return Err(XbergError::validation(
                "explicit layout-page selection accepts one PDF bytes input; read URI input first".to_string(),
            ));
        }
        let mut resolved = resolve_explicit_layout_page_config(&input, config)?;
        if pages.region_text.is_some() {
            resolved.pages.get_or_insert_with(Default::default).extract_pages = true;
            resolved.pdf_options.get_or_insert_with(Default::default).reading_order = true;
        }
        extract_bytes_input_with_layout_pages(input, &resolved, 0, Some(pages)).await
    };
    #[cfg(all(feature = "liter-llm", not(target_arch = "wasm32")))]
    let operation = crate::llm::transport::scoped(inner.llm_client.clone(), operation);
    let result = operation.await;
    inner.progress.emit(ProgressEvent {
        stage: if result.is_ok() {
            PROGRESS_STAGE_COMPLETE
        } else {
            PROGRESS_STAGE_ERROR
        }
        .to_string(),
        message: result.as_ref().err().map(ToString::to_string),
        fraction: None,
    });
    result
}

#[cfg(all(feature = "pdf", feature = "layout-detection"))]
fn resolve_explicit_layout_page_config(input: &ExtractInput, config: &ExtractionConfig) -> Result<ExtractionConfig> {
    config.validate()?;
    let mut resolved = resolve_input_config(input, config)?;
    resolved.validate()?;
    resolved.output_format.require_renderer(resolved.plugins())?;
    validate_forced_ocr(&resolved)?;
    // ~keep Explicit page selection opts into layout even when the ordinary native route leaves it disabled.
    // The injected layout is not validated: the plaintext-with-layout rejection is for a caller's own `layout`,
    // and a default config must keep working with explicit page selection.
    resolved.use_layout_for_markdown = true;
    resolved.layout.get_or_insert_with(Default::default);
    resolved.use_cache = false;
    check_cancelled(resolved.runtime.cancel_token.as_ref())?;
    Ok(resolved)
}

/// The extraction path proper, unwrapped from cache/progress bookkeeping so
/// [`extract`] can wrap it uniformly for both the cache-hit and cache-miss cases.
async fn extract_uncached(
    input: ExtractInput,
    config: &ExtractionConfig,
    path_cache: &Arc<dyn CacheBackend>,
) -> Result<ExtractionResult> {
    let mut state = RecursiveUrlState::from_inputs(std::iter::once(&input));
    let origins = [state.register_scope(&input, config)];
    let mut output = crate::core::runtime::pin_boxed(|| extract_one(input, config, 0, Some(path_cache))).await?;

    follow_recursive_document_urls(&mut output, &origins, &mut state).await?;

    Ok(output)
}

fn input_cache_dependency(input: &ExtractInput, config: &ExtractionConfig) -> CacheDependency {
    let mime = match input.mime_type.as_deref() {
        Some(mime) if !crate::core::mime::is_generic_mime_type(mime) => {
            match crate::core::mime::validate_mime_type(mime) {
                Ok(mime) => Some(mime),
                Err(_) => return CacheDependency::default(),
            }
        }
        _ => None,
    };
    let Ok(config) = effective_input_config(input, config) else {
        return CacheDependency::default();
    };
    CacheDependency::for_config(&config, mime.as_deref())
}

fn emit_error(inner: &super::EngineInner, stage: &str, error: &crate::XbergError) {
    inner.progress.emit(ProgressEvent {
        stage: stage.to_string(),
        message: Some(error.to_string()),
        fraction: None,
    });
}

/// Register the built-in post-processors before a key that names them is derived. Only `bytes`
/// inputs are keyed here.
async fn prepare_cache_key_plugins(inputs: &[ExtractInput], config: &ExtractionConfig) -> Result<()> {
    if config.use_cache && inputs.iter().any(|input| input.kind == ExtractInputKind::Bytes) {
        crate::core::pipeline::prepare_extraction_cache_lifecycle(config).await?;
    }
    Ok(())
}

/// Derive a content-hash cache key for `input`, or `None` when the input is not
/// eligible for caching.
///
/// Only `bytes` inputs have a key here: a `uri` input's content is not yet known
/// at this point without reading it. A local path is keyed where it is read, by
/// `extract_file_deferring_write`. The key mixes the byte length and content, the
/// filename hint and the [`config_fingerprint`] of the fully-resolved
/// [`ExtractionConfig`] (base config merged with any per-input override) and MIME
/// hint, so a config or override change is a guaranteed cache miss. The shared
/// extraction cache version applies to both single and batch keys through this
/// item key.
fn content_cache_key(input: &ExtractInput, base_config: &ExtractionConfig) -> Option<String> {
    if !base_config.use_cache || base_config.cache_ttl_secs == Some(0) || input.kind != ExtractInputKind::Bytes {
        return None;
    }
    let bytes = input.bytes.as_deref()?;
    let resolved_config = effective_input_config(input, base_config).ok()?;
    let fingerprint = config_fingerprint(&resolved_config, input.mime_type.as_deref())?;

    let mut hasher = blake3::Hasher::new();
    hasher.update(CACHE_KEY_NAMESPACE);
    hasher.update(crate::cache::version::cache_version_tag().as_bytes());
    hasher.update(&(bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
    hasher.update(input.filename.as_deref().unwrap_or_default().as_bytes());
    hasher.update(b"\0");
    hasher.update(fingerprint.as_bytes());
    Some(hasher.finalize().to_hex().to_string())
}

/// The key one input of a batch is cached under. It has a namespace of its own because the entry
/// [`extract`] writes for the same input also holds the documents followed from its URLs, which a
/// batch entry leaves out.
fn batch_item_cache_key(input: &ExtractInput, base_config: &ExtractionConfig) -> Option<String> {
    let item_key = content_cache_key(input, base_config)?;
    let mut hasher = blake3::Hasher::new();
    hasher.update(BATCH_CACHE_KEY_NAMESPACE);
    hasher.update(item_key.as_bytes());
    Some(hasher.finalize().to_hex().to_string())
}

/// The cache state of one batch, per input position. Both vectors are empty for a batch that is not
/// looked up, and an input that cannot be cached has neither a hit nor a write.
#[derive(Default)]
struct BatchCache {
    /// The result the backend already holds.
    hits: Vec<Option<ExtractionResult>>,
    /// Where the result of an input that missed is published.
    writes: Vec<Option<CacheWrite>>,
}

/// The entry one input missed, and the dependency state its key was derived under.
struct CacheWrite {
    digest: String,
    dependency: CacheDependency,
    context: Option<String>,
    /// The plugin registrations the key was derived under.
    plugins: RegistryGenerations,
}

/// Look up every input of a batch on its own.
async fn lookup_batch_items(
    inner: &super::EngineInner,
    inputs: &[ExtractInput],
    config: &ExtractionConfig,
) -> Result<BatchCache> {
    let mut cache = BatchCache::default();
    prepare_cache_key_plugins(inputs, config).await?;
    for (index, input) in inputs.iter().enumerate() {
        let (mut hit, write) = lookup_cached_result(inner, input, config, batch_item_cache_key).await?;
        // The entry may have been written at another position.
        for result in hit.iter_mut().flat_map(|cached| &mut cached.results) {
            if let Some(source) = result.metadata.source.as_mut() {
                source.index = index as u64;
            }
        }
        cache.hits.push(hit);
        cache.writes.push(write);
    }
    Ok(cache)
}

/// The cached result of `input` under the key `cache_key` derives for it, or else where to publish
/// the one extracted for it. Both are `None` for an input that cannot be cached.
async fn lookup_cached_result(
    inner: &super::EngineInner,
    input: &ExtractInput,
    config: &ExtractionConfig,
    cache_key: fn(&ExtractInput, &ExtractionConfig) -> Option<String>,
) -> Result<(Option<ExtractionResult>, Option<CacheWrite>)> {
    let plugins = lifecycle_registry_generations(config.plugins());
    let Some(key) = cache_key(input, config) else {
        return Ok((None, None));
    };
    let dependency = input_cache_dependency(input, config);
    let context = fingerprint(std::slice::from_ref(&dependency), config.runtime.cancel_token.as_ref()).await?;
    let Some(digest) = apply_context(Some(key), &context) else {
        return Ok((None, None));
    };
    if let Some(cached_bytes) = inner.cache.get_or_miss(&CacheKey::for_request(&digest, config)).await
        && let Ok(cached) = decode_cached_result(&cached_bytes)
        && cacheability::is_cacheable()
    {
        return Ok((Some(cached), None));
    }
    let write = CacheWrite {
        digest,
        dependency,
        context,
        plugins,
    };
    Ok((None, Some(write)))
}

/// Publish the result of one input under the key it missed. For a batch item, call it inside that
/// input's own cacheability scope, so a failure in another input does not keep this one out of the
/// cache.
async fn publish_result(
    backend: &dyn CacheBackend,
    write: Option<&CacheWrite>,
    result: &Result<ExtractionResult>,
    config: &ExtractionConfig,
) {
    let (Some(write), Ok(output)) = (write, result) else {
        return;
    };
    if output.errors.is_empty()
        && cacheability::can_publish_outer_result()
        && plugins_unchanged_since(config.plugins(), write.plugins)
        && context_unchanged(
            std::slice::from_ref(&write.dependency),
            config.runtime.cancel_token.as_ref(),
            &write.context,
        )
        .await
        && cacheability::can_publish_outer_result()
        && let Ok(serialized) = encode_cached_result(output)
    {
        let key = CacheKey::for_request(&write.digest, config);
        backend.put(&key, serialized, key.max_age).await;
    }
}

/// Extract content from multiple bytes or URI inputs.
pub(super) async fn extract_batch(
    inner: &super::EngineInner,
    inputs: Vec<ExtractInput>,
    config: &ExtractionConfig,
) -> Result<ExtractionResult> {
    let operation = cacheability::scope(extract_batch_scoped(inner, inputs, config));
    #[cfg(all(feature = "liter-llm", not(target_arch = "wasm32")))]
    let operation = crate::llm::transport::scoped(inner.llm_client.clone(), operation);
    operation.await
}

async fn extract_batch_scoped(
    inner: &super::EngineInner,
    inputs: Vec<ExtractInput>,
    config: &ExtractionConfig,
) -> Result<ExtractionResult> {
    inner.progress.emit(ProgressEvent {
        stage: BATCH_PROGRESS_STAGE_START.to_string(),
        message: None,
        fraction: Some(0.0),
    });

    if let Err(error) = config
        .validate()
        .and_then(|()| validate_input_options(inputs.iter()))
        .and_then(|()| check_cancelled(config.runtime.cancel_token.as_ref()))
        .and_then(|()| validate_effective_inputs(inputs.iter(), config))
    {
        inner.progress.emit(ProgressEvent {
            stage: BATCH_PROGRESS_STAGE_ERROR.to_string(),
            message: Some(error.to_string()),
            fraction: None,
        });
        return Err(error);
    }

    let cache = lookup_batch_items(inner, &inputs, config)
        .await
        .inspect_err(|error| emit_error(inner, BATCH_PROGRESS_STAGE_ERROR, error))?;
    let all_cached = !cache.hits.is_empty() && cache.hits.iter().all(Option::is_some);

    let result = extract_batch_items(inner, inputs, config, cache).await;
    match &result {
        Ok(_) => {
            let stage = if all_cached {
                BATCH_PROGRESS_STAGE_CACHE_HIT
            } else {
                BATCH_PROGRESS_STAGE_COMPLETE
            };
            inner.progress.emit(ProgressEvent {
                stage: stage.to_string(),
                message: None,
                fraction: Some(1.0),
            });
        }
        Err(error) => {
            inner.progress.emit(ProgressEvent {
                stage: BATCH_PROGRESS_STAGE_ERROR.to_string(),
                message: Some(error.to_string()),
                fraction: None,
            });
        }
    }
    result
}

/// Extract a batch, handing each input's output to `on_item` the moment it completes instead of
/// collecting the whole batch.
///
/// Outputs arrive in completion order, so a consumer maps them back to inputs through each
/// result's `metadata.source.index` and each error's `index`. Nothing is read from or written to the
/// batch cache. Shared-URL inputs are fetched in windows and a window is delivered together, so
/// a URL can wait for the others in its window. A config that follows document URLs recursively
/// needs every result of a pass in hand to find the next URLs, so inputs run in windows of
/// [`RECURSIVE_STREAM_WINDOW`] and each window is delivered as one combined output; URLs found
/// by a window are numbered after the original inputs.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(super) async fn extract_batch_streaming(
    inner: &super::EngineInner,
    inputs: Vec<ExtractInput>,
    config: &ExtractionConfig,
    mut on_item: Box<BatchItemSink>,
) -> Result<()> {
    let operation = cacheability::scope(async {
        config
            .validate()
            .and_then(|()| validate_input_options(inputs.iter()))
            .and_then(|()| check_cancelled(config.runtime.cancel_token.as_ref()))
            .and_then(|()| validate_effective_inputs(inputs.iter(), config))?;
        if inputs
            .iter()
            .any(|input| follows_document_urls(&follow_config(input, config)))
        {
            return extract_batch_streaming_in_windows(inner, inputs, config, on_item).await;
        }
        let batch: std::pin::Pin<Box<dyn Future<Output = Result<ExtractionResult>> + Send + '_>> = Box::pin(
            extract_batch_concurrent(inner, inputs, config, Some(&mut *on_item), None, BatchCache::default()),
        );
        batch.await.map(drop)
    });
    #[cfg(all(feature = "liter-llm", not(target_arch = "wasm32")))]
    let operation = crate::llm::transport::scoped(inner.llm_client.clone(), operation);
    operation.await
}

/// Inputs extracted per buffered pass when document URLs are followed recursively, which needs
/// every result of a pass in hand to find the next URLs. Bounds the results held at once.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
const RECURSIVE_STREAM_WINDOW: usize = 16;

/// Run the buffered path over windows of [`RECURSIVE_STREAM_WINDOW`] inputs and deliver each
/// window's combined output, with indices rewritten to positions in the whole input list.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
async fn extract_batch_streaming_in_windows(
    inner: &super::EngineInner,
    inputs: Vec<ExtractInput>,
    config: &ExtractionConfig,
    mut on_item: Box<BatchItemSink>,
) -> Result<()> {
    let total = inputs.len();
    // One state for the whole call so the URL budget, de-duplication and domain filter see every
    // original input, as the buffered path does; discovered URLs number from `total` onward so
    // they never share an index with an original input.
    let mut state = RecursiveUrlState {
        next_index: Some(total),
        ..RecursiveUrlState::from_inputs(inputs.iter())
    };
    let mut remaining = inputs.into_iter();
    let mut offset = 0;
    loop {
        let window: Vec<ExtractInput> = remaining.by_ref().take(RECURSIVE_STREAM_WINDOW).collect();
        if window.is_empty() {
            return Ok(());
        }
        let count = window.len();
        check_cancelled(config.runtime.cancel_token.as_ref())?;
        let batch: std::pin::Pin<Box<dyn Future<Output = Result<ExtractionResult>> + Send + '_>> = Box::pin(
            extract_batch_concurrent(inner, window, config, None, Some(&mut state), BatchCache::default()),
        );
        let mut output = batch.await?;
        for result in &mut output.results {
            if let Some(source) = result.metadata.source.as_mut()
                && source.index < count as u64
            {
                source.index += offset as u64;
            }
        }
        for error in output.errors.iter_mut().filter(|error| error.index < count) {
            error.index += offset;
        }
        on_item(output);
        offset += count;
    }
}

/// Extract the inputs of a batch that `cache` has no result for and merge them with those it has.
async fn extract_batch_items(
    inner: &super::EngineInner,
    inputs: Vec<ExtractInput>,
    config: &ExtractionConfig,
    cache: BatchCache,
) -> Result<ExtractionResult> {
    #[cfg(feature = "otel")]
    let batch_span = crate::telemetry::spans::batch_span(inputs.len());
    // `Instant::now()` panics on wasm32 (no usable timer there, see the wasm32 note on
    // `extract_file_uncached`'s timeout handling), so the batch counter/histogram pair is
    // skipped on that target rather than risking a panic for a metrics-only side effect. ~keep
    #[cfg(all(feature = "otel", not(target_arch = "wasm32")))]
    let batch_started = web_time::Instant::now();

    // `extract_batch_concurrent` spawns tasks on `tokio::task::JoinSet`, which requires `Send`
    // futures; extractor futures are `!Send` on wasm32 (async_trait(?Send), see
    // plugins/extractor/trait.rs) and wasm32 has no OS threads to run them on regardless. Use
    // the sequential path there even though `tokio-runtime` is active (it's pulled in by
    // `chunking-tokenizers`/`static-embeddings`, not concurrency support). ~keep
    // Type-erased for the same reason as the single-extract path above: leaving the
    // inner future's concrete type visible here makes callers that `tokio::spawn` a
    // batch exceed the recursion limit proving `Send`. That bit the generated
    // xberg-node binding (`run_bounded_batch_tasks`), which cannot carry a
    // `#![recursion_limit]` of its own because it is regenerated from scratch. ~keep
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    let batch: std::pin::Pin<Box<dyn std::future::Future<Output = Result<ExtractionResult>> + Send>> =
        Box::pin(extract_batch_concurrent(inner, inputs, config, None, None, cache));

    // No `+ Send` on wasm32: extractor futures are `!Send` there (async_trait(?Send)). ~keep
    #[cfg(any(not(feature = "tokio-runtime"), target_arch = "wasm32"))]
    let batch: std::pin::Pin<Box<dyn std::future::Future<Output = Result<ExtractionResult>>>> =
        Box::pin(extract_batch_sequential(inner, inputs, config, cache));

    #[cfg(feature = "otel")]
    let result = batch.instrument(batch_span).await;
    #[cfg(not(feature = "otel"))]
    let result = batch.await;

    #[cfg(all(feature = "otel", not(target_arch = "wasm32")))]
    record_batch_metrics(batch_started.elapsed(), &result);

    result
}

/// Emit the batch-level counter and duration histogram (#332).
///
/// Unlike the per-extraction metrics recorded in `plugins::extractor::instrumented`, there is
/// exactly one batch span per call, so this carries no per-item attributes — only the
/// overall `status` of the batch as a whole (an individual item's failure is captured in
/// `ExtractionResult::errors`, not here).
#[cfg(all(feature = "otel", not(target_arch = "wasm32")))]
fn record_batch_metrics(elapsed: std::time::Duration, result: &Result<ExtractionResult>) {
    let metrics = crate::telemetry::metrics::get_metrics();
    let status = if result.is_ok() { "ok" } else { "error" };
    let attrs = [opentelemetry::KeyValue::new("status", status)];

    metrics.batch_total.add(1, &attrs);
    metrics.batch_duration_ms.record(elapsed.as_secs_f64() * 1000.0, &[]);
}

#[cfg(any(not(feature = "tokio-runtime"), target_arch = "wasm32"))]
async fn extract_batch_sequential(
    inner: &super::EngineInner,
    inputs: Vec<ExtractInput>,
    config: &ExtractionConfig,
    cache: BatchCache,
) -> Result<ExtractionResult> {
    let BatchCache { mut hits, writes } = cache;
    let mut state = RecursiveUrlState::from_inputs(inputs.iter());
    let origins: Vec<usize> = inputs.iter().map(|input| state.register_scope(input, config)).collect();
    let mut output = ExtractionResult {
        summary: ExtractionSummary {
            inputs: inputs.len(),
            ..Default::default()
        },
        ..Default::default()
    };

    for (index, input) in inputs.into_iter().enumerate() {
        if let Some(hit) = hits.get_mut(index).and_then(Option::take) {
            append_extraction_output(&mut output, hit);
            continue;
        }
        let source = input_source(&input);
        let resolved_config = resolve_input_config(&input, config)?;
        let write = writes.get(index).and_then(Option::as_ref);
        let item = Box::pin(cacheability::scope_batch_item(async {
            let mut unpublished = None;
            let result =
                extract_one_resolved(input, &resolved_config, index, Some(&inner.cache), &mut unpublished).await;
            if let Some(entry) = unpublished {
                entry.publish(&resolved_config).await;
            }
            publish_result(inner.cache.as_ref(), write, &result, config).await;
            result
        }));

        #[cfg(feature = "otel")]
        let item_result = item.instrument(crate::telemetry::spans::batch_item_span(index)).await;
        #[cfg(not(feature = "otel"))]
        let item_result = item.await;

        match item_result {
            Ok(item_output) => append_extraction_output(&mut output, item_output),
            Err(error) => output.errors.push(error_item(index, source, &error)),
        }
    }

    output.refresh_counts();
    follow_recursive_document_urls(&mut output, &origins, &mut state).await?;
    Ok(output)
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
async fn extract_batch_concurrent(
    inner: &super::EngineInner,
    inputs: Vec<ExtractInput>,
    config: &ExtractionConfig,
    sink: Option<&mut BatchItemSink>,
    shared_state: Option<&mut RecursiveUrlState>,
    cache: BatchCache,
) -> Result<ExtractionResult> {
    let BatchCache { mut hits, writes } = cache;
    let streaming = sink.is_some();
    let sink = sink.map(std::sync::Mutex::new);
    let sink = sink.as_ref();
    let input_count = inputs.len();
    let mut own_state;
    let state = match shared_state {
        Some(state) => state,
        None => {
            own_state = RecursiveUrlState::from_inputs(inputs.iter());
            &mut own_state
        }
    };
    let origins: Vec<usize> = inputs.iter().map(|input| state.register_scope(input, config)).collect();
    let mut output = ExtractionResult {
        summary: ExtractionSummary {
            inputs: input_count,
            ..Default::default()
        },
        ..Default::default()
    };

    if input_count == 0 {
        return Ok(output);
    }

    // Batch workers each receive a divided per-document budget, but Rayon is global and
    // immutable after first initialization, so the pools take the whole batch budget here
    // rather than the smaller share the first worker to start would otherwise install.
    crate::core::config::concurrency::init_thread_pools(None);
    let base_config = Arc::new(config.clone());
    let mut pending: VecDeque<PendingBatchItem> = VecDeque::with_capacity(input_count);

    let mut items: Vec<Option<BatchItemResult>> = Vec::with_capacity(input_count);
    items.resize_with(input_count, || None);

    #[cfg(feature = "url-ingestion")]
    let mut shared_items: Vec<SharedUrlItem> = Vec::new();
    #[cfg(feature = "url-ingestion")]
    let base_crawl_fingerprint = super::crawl_handle::crawl_fingerprint(&base_config.url.crawl);
    // Read before the inputs are moved out below. ~keep
    #[cfg(feature = "url-ingestion")]
    let workload_with_urls = inputs
        .iter()
        .any(|input| shared_group_uri(input).is_some())
        .then(|| classify_layout_batch(config, inputs.iter()));

    for (index, input) in inputs.into_iter().enumerate() {
        let source = input_source(&input);

        if let Some(hit) = hits.get_mut(index).and_then(Option::take) {
            items[index] = Some(BatchItemResult {
                index,
                source,
                result: Ok(hit),
            });
            continue;
        }

        #[cfg(feature = "url-ingestion")]
        {
            if let Some(uri) = shared_group_uri(&input) {
                let resolved_config = resolve_input_config(&input, &base_config)?;
                if resolved_config.url.mode == base_config.url.mode
                    && super::crawl_handle::crawl_fingerprint(&resolved_config.url.crawl) == base_crawl_fingerprint
                {
                    shared_items.push(SharedUrlItem {
                        index,
                        source,
                        uri,
                        config: resolved_config,
                    });
                    continue;
                }
            }
        }

        pending.push_back((index, input, source));
    }

    #[cfg(not(feature = "url-ingestion"))]
    let execution_plan = resolve_pending_batch_execution_plan(config, &pending);
    #[cfg(feature = "url-ingestion")]
    let execution_plan = resolve_url_batch_execution_plan(config, &pending, &mut shared_items, workload_with_urls);
    let pending = if should_prioritize_pending_batch_items(pending.len(), execution_plan.workers) {
        prioritize_pending_batch_items(pending, config).await
    } else {
        pending
    };
    let task_config = resolve_batch_base_config(&base_config, execution_plan.thread_budget);
    let progress = Arc::clone(&inner.progress);
    // Both groups draw from this one budget: `workers * thread_budget` is the host allowance, so
    // running a worker's worth of per-item extractions plus a URL conversion would exceed it.
    let budget = Arc::new(tokio::sync::Semaphore::new(execution_plan.workers));
    // The shared-URL group and the per-item group run concurrently; the group writes into its own slots
    // because both phases would otherwise need `items` mutably at once.
    #[cfg(feature = "url-ingestion")]
    let mut url_items: Vec<Option<BatchItemResult>> = Vec::new();
    #[cfg(feature = "url-ingestion")]
    url_items.resize_with(input_count, || None);
    let item_budget = Arc::clone(&budget);
    let writes = Arc::new(writes);
    let backend = Arc::clone(&inner.cache);
    let per_item_phase = run_bounded_batch_tasks_with(
        pending,
        execution_plan.workers,
        |(index, _, source): &PendingBatchItem| (*index, source.clone()),
        move |(index, input, source)| {
            let base_config = Arc::clone(&task_config);
            let progress = Arc::clone(&progress);
            let budget = Arc::clone(&item_budget);
            let writes = Arc::clone(&writes);
            let backend = Arc::clone(&backend);
            async move {
                let _permit = acquire_budget_permit(&budget).await;
                let resolved_config =
                    match resolve_batch_input_config(&input, &base_config, execution_plan.thread_budget) {
                        Ok(config) => config,
                        Err(error) => {
                            return BatchItemResult {
                                index,
                                source,
                                result: Err(error),
                            };
                        }
                    };
                let timeout_secs = resolved_config.extraction_timeout_secs;
                let cancel_token = resolved_config.runtime.cancel_token.clone();
                let path_cache = Arc::clone(&backend);
                let item_config = Arc::clone(&resolved_config);
                // A path input's write waits here, outside the item's timer. ~keep
                let mut unpublished = None;
                let unpublished_slot = &mut unpublished;
                let item = run_batch_item(index, source, timeout_secs, cancel_token, || async move {
                    // Type-erased, not merely boxed. `run_bounded_batch_tasks` requires the
                    // enclosing async block to be `Send`, and proving that walks the whole
                    // nested future type -- which reaches h2/hyper/slab through reqwest and
                    // overflows rustc's 128 auto-trait recursion limit (E0275) in the
                    // alef-generated binding crates, which cannot carry `#![recursion_limit]`.
                    // A bare `Box::pin` does not help: it yields `Pin<Box<ConcreteFuture>>`,
                    // so the concrete type stays in the proof. Coercing to `dyn Future` cuts
                    // the chain here. ~keep
                    let extraction: std::pin::Pin<Box<dyn Future<Output = Result<ExtractionResult>> + Send + '_>> =
                        Box::pin(extract_one_resolved(
                            input,
                            &item_config,
                            index,
                            Some(&path_cache),
                            unpublished_slot,
                        ));
                    scope_batch_input_progress(progress, index, extraction).await
                });

                #[cfg(feature = "otel")]
                let item = item.instrument(crate::telemetry::spans::batch_item_span(index)).await;
                #[cfg(not(feature = "otel"))]
                let item = item.await;

                // Type-erased for the `Send` proof, like the extraction above. ~keep
                let write = writes.get(index).and_then(Option::as_ref);
                let publication: std::pin::Pin<Box<dyn Future<Output = ()> + Send + '_>> =
                    Box::pin(publish_result(backend.as_ref(), write, &item.result, &base_config));
                publication.await;
                if let Some(entry) = unpublished
                    && item.result.is_ok()
                {
                    let publication: std::pin::Pin<Box<dyn Future<Output = ()> + Send + '_>> =
                        Box::pin(entry.publish(&resolved_config));
                    publication.await;
                }
                item
            }
        },
        sink,
    );

    #[cfg(feature = "url-ingestion")]
    let completed = {
        let url_phase = async {
            match sink {
                None if !shared_items.is_empty() => {
                    let workers = execution_plan.workers;
                    run_shared_url_group(inner, &base_config, shared_items, workers, &budget, &mut url_items).await;
                }
                None => {}
                Some(sink) => {
                    // The crawl engine returns a group's results together, so a streamed batch
                    // fetches the URLs in windows and hands each window over before the next.
                    while !shared_items.is_empty() {
                        let rest = shared_items.split_off(SHARED_URL_STREAM_WINDOW.min(shared_items.len()));
                        let window = std::mem::replace(&mut shared_items, rest);
                        let indices: Vec<usize> = window.iter().map(|shared| shared.index).collect();
                        if check_cancelled(base_config.runtime.cancel_token.as_ref()).is_err() {
                            for shared in window {
                                deliver_to_sink(
                                    sink,
                                    BatchItemResult {
                                        index: shared.index,
                                        source: shared.source,
                                        result: Err(XbergError::Cancelled),
                                    },
                                );
                            }
                            continue;
                        }
                        let workers = execution_plan.workers;
                        run_shared_url_group(inner, &base_config, window, workers, &budget, &mut url_items).await;
                        for item in indices.into_iter().filter_map(|index| url_items[index].take()) {
                            deliver_to_sink(sink, item);
                        }
                    }
                }
            }
        };
        let (completed, ()) = tokio::join!(per_item_phase, url_phase);
        completed?
    };
    #[cfg(not(feature = "url-ingestion"))]
    let completed = per_item_phase.await?;

    if streaming {
        return Ok(output);
    }

    #[cfg(feature = "url-ingestion")]
    for (slot, url_item) in items.iter_mut().zip(url_items) {
        if url_item.is_some() {
            *slot = url_item;
        }
    }

    for item in completed {
        let index = item.index;
        if index < items.len() {
            items[index] = Some(item);
        } else {
            return Err(XbergError::Other(format!("batch task returned invalid index: {index}")));
        }
    }

    #[cfg(not(feature = "url-ingestion"))]
    let _ = inner;

    append_batch_items(&mut output, items);
    output.refresh_counts();
    follow_recursive_document_urls(&mut output, &origins, state).await?;
    Ok(output)
}

#[cfg(all(test, feature = "tokio-runtime", not(target_arch = "wasm32")))]
fn resolve_engine_batch_execution_plan(
    config: &ExtractionConfig,
    inputs: &[ExtractInput],
) -> crate::core::config::concurrency::BatchExecutionPlan {
    resolve_engine_batch_execution_plan_for(config, classify_layout_batch(config, inputs), inputs.len())
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
fn resolve_pending_batch_execution_plan(
    config: &ExtractionConfig,
    pending: &VecDeque<PendingBatchItem>,
) -> crate::core::config::concurrency::BatchExecutionPlan {
    resolve_engine_batch_execution_plan_for(
        config,
        classify_layout_batch(config, pending.iter().map(|(_, input, _)| input)),
        pending.len(),
    )
}

/// The plan of a batch with shared-URL inputs. Their conversions run beside the per-item
/// extractions, so both count toward the workers that divide the thread budget, and each
/// shared-URL input gets the divided budget. `workload` is `None` for a batch without them.
#[cfg(all(feature = "tokio-runtime", feature = "url-ingestion", not(target_arch = "wasm32")))]
fn resolve_url_batch_execution_plan(
    config: &ExtractionConfig,
    pending: &VecDeque<PendingBatchItem>,
    shared_items: &mut [SharedUrlItem],
    workload: Option<crate::core::config::concurrency::LayoutBatchWorkload>,
) -> crate::core::config::concurrency::BatchExecutionPlan {
    let Some(workload) = workload.filter(|_| !shared_items.is_empty()) else {
        return resolve_pending_batch_execution_plan(config, pending);
    };
    let plan = resolve_engine_batch_execution_plan_for(config, workload, pending.len() + shared_items.len());
    for shared in shared_items {
        shared.config.runtime.max_threads = Some(plan.thread_budget);
    }
    plan
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
fn should_prioritize_pending_batch_items(pending_count: usize, workers: usize) -> bool {
    workers > 1 && pending_count > workers
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
async fn prioritize_pending_batch_items(
    pending: VecDeque<PendingBatchItem>,
    base_config: &ExtractionConfig,
) -> VecDeque<PendingBatchItem> {
    const MAX_CONCURRENT_SIZE_HINTS: usize = 16;
    const SIZE_HINT_BUDGET: std::time::Duration = std::time::Duration::from_millis(25);

    let mut costs = vec![None; pending.len()];
    let mut local_paths = Vec::new();

    for (position, (_, input, _)) in pending.iter().enumerate() {
        match input.kind {
            ExtractInputKind::Bytes => {
                costs[position] = input.bytes.as_ref().map(|bytes| bytes.len() as u64);
            }
            ExtractInputKind::Uri => {
                let Ok(effective_config) = effective_input_config(input, base_config) else {
                    continue;
                };
                let cancelled = effective_config
                    .runtime
                    .cancel_token
                    .as_ref()
                    .is_some_and(crate::cancellation::CancellationToken::is_cancelled);
                if !cancelled && let Some(path) = local_batch_path(input, &effective_config) {
                    local_paths.push((position, path));
                }
            }
        }
    }

    let collect_costs = async {
        let mut pending_paths: VecDeque<_> = local_paths.into();
        let mut probes = tokio::task::JoinSet::new();
        while probes.len() < MAX_CONCURRENT_SIZE_HINTS {
            let Some((position, path)) = pending_paths.pop_front() else {
                break;
            };
            probes.spawn(metadata_size_hint(position, path));
        }

        while let Some(result) = probes.join_next().await {
            match result {
                Ok((position, Some(cost))) => costs[position] = Some(cost),
                Ok((position, None)) => {
                    tracing::debug!(position, "batch input size hint unavailable; preserving FIFO slot");
                }
                Err(error) => {
                    tracing::debug!(%error, "batch input size hint task failed; preserving FIFO slot");
                }
            }

            if let Some((position, path)) = pending_paths.pop_front() {
                probes.spawn(metadata_size_hint(position, path));
            }
        }
    };
    if tokio::time::timeout(SIZE_HINT_BUDGET, collect_costs).await.is_err() {
        tracing::debug!("batch input size hint budget exhausted; preserving unfinished FIFO slots");
    }

    reorder_pending_batch_items(pending, &costs)
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
async fn metadata_size_hint(position: usize, path: PathBuf) -> (usize, Option<u64>) {
    let cost = tokio::fs::metadata(path).await.ok().map(|metadata| metadata.len());
    (position, cost)
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
fn local_batch_path(input: &ExtractInput, config: &ExtractionConfig) -> Option<PathBuf> {
    let uri = input.uri.as_deref()?;
    if uri.starts_with(HTTP_SCHEME) || uri.starts_with(HTTPS_SCHEME) {
        return None;
    }
    if uri.starts_with(FILE_SCHEME) {
        return config.url.allow_file_uris.then(|| file_uri_to_path(uri).ok()).flatten();
    }
    if uri.contains("://") {
        return None;
    }
    config.url.allow_local_file_inputs.then(|| PathBuf::from(uri))
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
fn reorder_pending_batch_items(
    pending: VecDeque<PendingBatchItem>,
    costs: &[Option<u64>],
) -> VecDeque<PendingBatchItem> {
    let mut prioritized = Vec::new();
    let mut prioritized_positions = Vec::new();
    let mut scheduled = Vec::with_capacity(pending.len());

    for (position, item) in pending.into_iter().enumerate() {
        if let Some(cost) = costs.get(position).copied().flatten() {
            prioritized_positions.push(position);
            prioritized.push((cost, position, item));
            scheduled.push(None);
        } else {
            scheduled.push(Some(item));
        }
    }

    prioritized.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| left.1.cmp(&right.1)));
    for (position, (_, _, item)) in prioritized_positions.into_iter().zip(prioritized) {
        scheduled[position] = Some(item);
    }

    scheduled.into_iter().flatten().collect()
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
fn classify_layout_batch<'a>(
    config: &ExtractionConfig,
    inputs: impl IntoIterator<Item = &'a ExtractInput>,
) -> crate::core::config::concurrency::LayoutBatchWorkload {
    #[cfg(layout_detection)]
    {
        use crate::core::config::concurrency::LayoutBatchWorkload;

        let mut any_layout_work = false;
        let mut all_markdown_pdf = true;
        let mut input_count = 0;
        for input in inputs {
            input_count += 1;
            let Ok(effective) = effective_input_config(input, config) else {
                continue;
            };
            let pdf_evidence = pdf_batch_evidence(input);
            let markdown_pdf = effective.layout.is_some()
                && effective.use_layout_for_markdown
                && pdf_evidence == PdfBatchEvidence::Likely;
            all_markdown_pdf &= markdown_pdf;

            let ocr_layout_may_run = effective.layout.is_some() && !effective.ocr_mode.is_disabled();
            let markdown_layout_may_run = effective.layout.is_some()
                && effective.use_layout_for_markdown
                && pdf_evidence != PdfBatchEvidence::Unlikely;
            any_layout_work |= ocr_layout_may_run || markdown_layout_may_run;
        }

        if input_count > 0 && all_markdown_pdf {
            LayoutBatchWorkload::All
        } else if any_layout_work {
            LayoutBatchWorkload::Mixed
        } else {
            LayoutBatchWorkload::None
        }
    }
    #[cfg(not(layout_detection))]
    {
        let _ = (config, inputs);
        crate::core::config::concurrency::LayoutBatchWorkload::None
    }
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32"), layout_detection))]
#[derive(Clone, Copy, PartialEq, Eq)]
enum PdfBatchEvidence {
    Likely,
    Unlikely,
    Unknown,
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32"), layout_detection))]
fn pdf_batch_evidence(input: &ExtractInput) -> PdfBatchEvidence {
    const PDF_HEADER_MAGIC: &[u8] = b"%PDF-";

    if input.kind == ExtractInputKind::Bytes
        && input
            .bytes
            .as_deref()
            .is_some_and(|bytes| bytes.starts_with(PDF_HEADER_MAGIC))
    {
        return PdfBatchEvidence::Likely;
    }
    if input.mime_type.as_deref().is_some_and(is_pdf_mime) {
        return PdfBatchEvidence::Likely;
    }
    if input.mime_type.is_some() {
        return PdfBatchEvidence::Unlikely;
    }

    match input.kind {
        ExtractInputKind::Bytes => match input.bytes.as_deref() {
            Some(_) => PdfBatchEvidence::Unlikely,
            None => PdfBatchEvidence::Unknown,
        },
        ExtractInputKind::Uri => input
            .uri
            .as_deref()
            .map(uri_pdf_evidence)
            .unwrap_or(PdfBatchEvidence::Unknown),
    }
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32"), layout_detection))]
fn is_pdf_mime(mime_type: &str) -> bool {
    mime_type
        .split(';')
        .next()
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("application/pdf"))
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32"), layout_detection))]
fn uri_pdf_evidence(uri: &str) -> PdfBatchEvidence {
    let path = uri.split(['?', '#']).next().unwrap_or(uri);
    match std::path::Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
    {
        Some(extension) if extension.eq_ignore_ascii_case("pdf") => PdfBatchEvidence::Likely,
        Some(_) => PdfBatchEvidence::Unlikely,
        None => PdfBatchEvidence::Unknown,
    }
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
fn resolve_engine_batch_execution_plan_for(
    config: &ExtractionConfig,
    layout_workload: crate::core::config::concurrency::LayoutBatchWorkload,
    input_count: usize,
) -> crate::core::config::concurrency::BatchExecutionPlan {
    crate::core::config::concurrency::resolve_batch_execution_plan(
        config.thread_budget(),
        layout_workload,
        input_count,
        config.max_concurrent_extractions,
    )
}

/// Wait for one slot of the batch's shared concurrency budget; `None` only if the semaphore is closed,
/// which never happens while the batch owns it, and then the work proceeds unbounded rather than failing.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
async fn acquire_budget_permit(budget: &tokio::sync::Semaphore) -> Option<tokio::sync::SemaphorePermit<'_>> {
    budget.acquire().await.ok()
}

#[cfg(all(test, feature = "tokio-runtime", not(target_arch = "wasm32")))]
async fn run_bounded_batch_tasks<F, Fut>(
    pending: VecDeque<usize>,
    max_concurrent: usize,
    task: F,
) -> Result<Vec<BatchItemResult>>
where
    F: FnMut(usize) -> Fut,
    Fut: Future<Output = BatchItemResult> + Send + 'static,
{
    run_bounded_batch_tasks_with(
        pending,
        max_concurrent,
        |item: &usize| (*item, item.to_string()),
        task,
        None,
    )
    .await
}

/// Per-item sink of a streamed batch: receives each item's output the moment it completes.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(super) type BatchItemSink = dyn FnMut(ExtractionResult) + Send;

/// The output a finished batch item contributes: its extraction output, or a result carrying
/// only its error.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
fn batch_item_output(item: BatchItemResult) -> ExtractionResult {
    match item.result {
        Ok(output) => output,
        Err(error) => {
            let mut output = ExtractionResult {
                errors: vec![error_item(item.index, item.source, &error)],
                ..Default::default()
            };
            output.summary.inputs = 1;
            output.refresh_counts();
            output
        }
    }
}

/// Shared-URL inputs fetched per crawl-engine call of a streamed batch.
#[cfg(all(feature = "tokio-runtime", feature = "url-ingestion", not(target_arch = "wasm32")))]
const SHARED_URL_STREAM_WINDOW: usize = 16;

/// Hand one finished item to the batch sink. The per-item and shared-URL phases share the sink;
/// the lock is never held across an await.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
fn deliver_to_sink(sink: &std::sync::Mutex<&mut BatchItemSink>, item: BatchItemResult) {
    let mut sink = sink.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    (*sink)(batch_item_output(item));
}

/// Like [`run_bounded_batch_tasks`], but when `sink` is set each item is handed to it as it
/// completes and is not retained, so the returned vector is empty. `identity` names the index and
/// source of an item, which report its task when the task itself fails to join.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
async fn run_bounded_batch_tasks_with<T, I, F, Fut>(
    mut pending: VecDeque<T>,
    max_concurrent: usize,
    identity: I,
    mut task: F,
    sink: Option<&std::sync::Mutex<&mut BatchItemSink>>,
) -> Result<Vec<BatchItemResult>>
where
    T: Send + 'static,
    I: Fn(&T) -> (usize, String),
    F: FnMut(T) -> Fut,
    Fut: Future<Output = BatchItemResult> + Send + 'static,
{
    use tokio::task::JoinSet;

    let mut tasks = JoinSet::new();
    let mut identities = HashMap::new();
    let max_concurrent = max_concurrent.max(1);
    let mut completed = Vec::with_capacity(pending.len());
    loop {
        while tasks.len() < max_concurrent {
            let Some(item) = pending.pop_front() else {
                break;
            };
            let identity = identity(&item);
            let future = task(item);
            let handle = tasks.spawn(cacheability::inherit_batch_item(crate::core::extractor::inherit_slot(
                future,
            )));
            identities.insert(handle.id(), identity);
        }
        let Some(joined) = tasks.join_next_with_id().await else {
            break;
        };
        let item = match joined {
            Ok((id, item)) => {
                identities.remove(&id);
                item
            }
            Err(error) => {
                let Some((index, source)) = identities.remove(&error.id()) else {
                    return Err(XbergError::Other(format!("batch task failed to join: {error}")));
                };
                let error = if error.is_panic() {
                    XbergError::contained_panic("batch item", error.into_panic().as_ref())
                } else {
                    XbergError::Other(format!("batch task failed to join: {error}"))
                };
                BatchItemResult {
                    index,
                    source,
                    result: Err(error),
                }
            }
        };
        match sink {
            Some(sink) => deliver_to_sink(sink, item),
            None => completed.push(item),
        }
    }
    Ok(completed)
}

/// Owned http(s) URI of an input eligible for the shared-URL batch group.
///
/// Returns `None` for non-URI inputs and for URIs that are not http(s) (bytes,
/// file paths, `file://`, and other schemes stay on the per-item path).
#[cfg(all(feature = "tokio-runtime", feature = "url-ingestion", not(target_arch = "wasm32")))]
fn shared_group_uri(input: &ExtractInput) -> Option<String> {
    if !matches!(input.kind, ExtractInputKind::Uri) {
        return None;
    }
    let uri = input.uri.as_deref()?;
    if uri.starts_with(HTTP_SCHEME) || uri.starts_with(HTTPS_SCHEME) {
        Some(uri.to_string())
    } else {
        None
    }
}

/// One http(s) URL routed through the shared crawl engine, carrying everything
/// needed to map the (completion-order) batch result back to its input slot.
#[cfg(all(feature = "tokio-runtime", feature = "url-ingestion", not(target_arch = "wasm32")))]
#[derive(Clone)]
struct SharedUrlItem {
    index: usize,
    source: String,
    uri: String,
    config: ExtractionConfig,
}

/// What the group fetch returned for one URL.
#[cfg(all(feature = "tokio-runtime", feature = "url-ingestion", not(target_arch = "wasm32")))]
enum SharedFetch {
    Scraped(Box<ScrapeResult>),
    Crawled(Box<crawlberg::CrawlResult>),
    Failed(XbergError),
}

#[cfg(all(feature = "tokio-runtime", feature = "url-ingestion", not(target_arch = "wasm32")))]
async fn convert_shared_fetch(fetch: SharedFetch, config: &ExtractionConfig, index: usize) -> Result<ExtractionResult> {
    match fetch {
        SharedFetch::Scraped(scrape) => output_from_scrape(*scrape, config, index).await,
        SharedFetch::Crawled(crawl) => output_from_crawl(*crawl, config, index).await,
        SharedFetch::Failed(error) => Err(error),
    }
}

/// Run the shared-URL group through ONE crawlberg engine and write each result
/// back into its input slot. Up to `workers` fetched results are converted at a time, each holding
/// a permit of the batch's `budget`.
///
/// Timeout semantics in batch mode: the actual network fetch happens inside
/// crawlberg's `batch_scrape` / `batch_crawl`, which manages concurrency and
/// per-request timeouts internally via the shared [`crawlberg::CrawlConfig`]
/// (e.g. `request_timeout_ms`, `rate_limit_ms`). The per-item
/// `extraction_timeout_secs` therefore governs only the *conversion* stage
/// (the [`extract_bytes_supplemented`] pipeline run by `output_from_scrape` /
/// `output_from_crawl`), which is what [`finalize_shared_item`] wraps. This is
/// the precise nuance that differs from the per-item path, where the same
/// timeout also bounds the fetch.
#[cfg(all(feature = "tokio-runtime", feature = "url-ingestion", not(target_arch = "wasm32")))]
async fn run_shared_url_group(
    inner: &super::EngineInner,
    base_config: &ExtractionConfig,
    shared_items: Vec<SharedUrlItem>,
    workers: usize,
    budget: &Arc<tokio::sync::Semaphore>,
    items: &mut [Option<BatchItemResult>],
) {
    let engine = match inner.crawl_engine_for(&base_config.url.crawl) {
        Ok(engine) => engine,
        Err(error) => {
            for shared in &shared_items {
                items[shared.index] = Some(BatchItemResult {
                    index: shared.index,
                    source: shared.source.clone(),
                    result: Err(duplicate_construction_error(&error)),
                });
            }
            return;
        }
    };

    let mut positions_for_url: HashMap<&str, VecDeque<usize>> = HashMap::new();
    for (position, shared) in shared_items.iter().enumerate() {
        positions_for_url
            .entry(shared.uri.as_str())
            .or_default()
            .push_back(position);
    }
    let urls: Vec<&str> = shared_items.iter().map(|shared| shared.uri.as_str()).collect();

    let request_timeout = base_config.url.crawl.request_timeout;
    let mut unmatched_errors: VecDeque<XbergError> = VecDeque::new();
    let batch_started = Instant::now();
    // The time limit of an item covers its conversion only, so the group fetch has none. ~keep
    let token = base_config.runtime.cancel_token.as_ref();
    let cancel_every_item = |items: &mut [Option<BatchItemResult>]| {
        for shared in &shared_items {
            items[shared.index] = Some(BatchItemResult {
                index: shared.index,
                source: shared.source.clone(),
                result: Err(XbergError::Cancelled),
            });
        }
    };

    let fetched: Result<Vec<(String, SharedFetch)>> = match base_config.url.mode {
        UrlExtractionMode::Auto | UrlExtractionMode::Document => await_fetch(engine.batch_scrape(&urls), token, None)
            .await
            .map(|results| {
                results
                    .into_iter()
                    .map(|(url, result)| match result {
                        Ok(scrape) => (url, SharedFetch::Scraped(Box::new(scrape))),
                        Err(error) => (url, SharedFetch::Failed(map_crawl_error(error, request_timeout))),
                    })
                    .collect()
            }),
        UrlExtractionMode::Crawl => await_fetch(engine.batch_crawl(&urls), token, None)
            .await
            .map(|results| {
                results
                    .into_iter()
                    .map(|(url, result)| match result {
                        Ok(crawl) => (url, SharedFetch::Crawled(Box::new(crawl))),
                        Err(error) => (url, SharedFetch::Failed(map_crawl_error(error, request_timeout))),
                    })
                    .collect()
            }),
    };
    let Ok(fetched) = fetched else {
        cancel_every_item(items);
        return;
    };

    let mut conversions = VecDeque::with_capacity(fetched.len());
    for (url, fetch) in fetched {
        let Some(position) = positions_for_url.get_mut(url.as_str()).and_then(VecDeque::pop_front) else {
            if let SharedFetch::Failed(error) = fetch {
                unmatched_errors.push_back(error);
            }
            continue;
        };
        conversions.push_back((shared_items[position].clone(), fetch));
    }

    let progress = Arc::clone(&inner.progress);
    let budget = Arc::clone(budget);
    let converted = run_bounded_batch_tasks_with(
        conversions,
        workers,
        |(shared, _): &(SharedUrlItem, SharedFetch)| (shared.index, shared.source.clone()),
        move |(shared, fetch)| {
            let budget = Arc::clone(&budget);
            let progress = Arc::clone(&progress);
            async move {
                let _permit = acquire_budget_permit(&budget).await;
                // Type-erased for the `Send` proof, like the per-item extraction. ~keep
                let conversion: std::pin::Pin<Box<dyn Future<Output = Result<ExtractionResult>> + Send + '_>> =
                    Box::pin(convert_shared_fetch(fetch, &shared.config, shared.index));
                let item = finalize_shared_item(&shared, batch_started, conversion);
                scope_batch_input_progress(progress, shared.index, item).await
            }
        },
        None,
    )
    .await;
    match converted {
        Ok(converted) => {
            for item in converted {
                let index = item.index;
                items[index] = Some(item);
            }
        }
        Err(error) => unmatched_errors.push_back(error),
    }

    fill_dropped_shared_slots(&shared_items, items, unmatched_errors);
}

/// Guarantee every shared input yields exactly one result-or-error.
///
/// Any slot still `None` after the batch results were drained means a returned
/// pair did not map back to it (e.g. a panicked task's empty-URL pair). Without
/// this the final reduce in [`extract_batch`] skips the `None` slot, so the
/// input would vanish from BOTH `results` and `errors` while `summary.inputs`
/// still counts it. Re-attach a captured unmatched error when one is available
/// (FIFO), otherwise synthesize one carrying the input's URL.
#[cfg(all(feature = "tokio-runtime", feature = "url-ingestion", not(target_arch = "wasm32")))]
fn fill_dropped_shared_slots(
    shared_items: &[SharedUrlItem],
    items: &mut [Option<BatchItemResult>],
    mut unmatched_errors: VecDeque<XbergError>,
) {
    for shared in shared_items {
        if items[shared.index].is_none() {
            let error = unmatched_errors
                .pop_front()
                .unwrap_or_else(|| XbergError::Other(format!("no batch result returned for URL: {}", shared.uri)));
            items[shared.index] = Some(BatchItemResult {
                index: shared.index,
                source: shared.source.clone(),
                result: Err(error),
            });
        }
    }
}

/// Apply batch-mode context, the per-item conversion timeout, and duration
/// metadata to a shared-URL conversion future, mirroring `run_batch_item`.
///
/// `batch_started` precedes the shared fetch, so reported duration covers both
/// fetch and conversion. The timeout still starts immediately before conversion.
#[cfg(all(feature = "tokio-runtime", feature = "url-ingestion", not(target_arch = "wasm32")))]
async fn finalize_shared_item<Fut>(shared: &SharedUrlItem, batch_started: Instant, conversion: Fut) -> BatchItemResult
where
    Fut: Future<Output = Result<ExtractionResult>>,
{
    let conversion_started = Instant::now();
    let mut future = Box::pin(crate::core::batch_mode::with_batch_mode(conversion));

    let mut result = match crate::core::config::timeout::timeout_from_secs(shared.config.extraction_timeout_secs) {
        Some(limit) => match tokio::time::timeout(outer_limit(limit), &mut future).await {
            Ok(inner) => inner,
            Err(_elapsed) => {
                if let Some(ref token) = shared.config.runtime.cancel_token {
                    token.cancel();
                }
                Err(XbergError::Timeout {
                    elapsed_ms: conversion_started.elapsed().as_millis() as u64,
                    limit_ms: limit.as_millis() as u64,
                })
            }
        },
        None => future.await,
    };

    if let Ok(ref mut item_output) = result {
        let elapsed_ms = batch_started.elapsed().as_millis() as u64;
        for extraction_result in &mut item_output.results {
            extraction_result.metadata.extraction_duration_ms = Some(elapsed_ms);
        }
    }

    BatchItemResult {
        index: shared.index,
        source: shared.source.clone(),
        result,
    }
}

/// Rebuild a non-cloneable crawl-engine construction error so the identical
/// failure can be isolated into every shared-URL error slot.
#[cfg(all(feature = "tokio-runtime", feature = "url-ingestion", not(target_arch = "wasm32")))]
fn duplicate_construction_error(error: &XbergError) -> XbergError {
    match error {
        XbergError::Validation { message, .. } => XbergError::validation(message.clone()),
        XbergError::UnsupportedFormat(message) => XbergError::UnsupportedFormat(message.clone()),
        XbergError::Security { message, .. } => XbergError::security(message.clone()),
        XbergError::Network { message, status, .. } => XbergError::Network {
            message: message.clone(),
            status: *status,
            source: None,
        },
        other => XbergError::Other(other.to_string()),
    }
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
struct BatchItemResult {
    index: usize,
    source: String,
    result: Result<ExtractionResult>,
}

/// The wait of a batch timer around one input. The extraction runs under the same `limit` and
/// returns the pages it holds within the grace, so this timer is only the backstop for work that
/// limit does not reach, such as a URL fetch.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
fn outer_limit(limit: Duration) -> Duration {
    limit.saturating_add(time_limit::PARTIAL_RESULT_GRACE)
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
async fn run_batch_item<F, Fut>(
    index: usize,
    source: String,
    timeout_secs: u64,
    cancel_token: Option<crate::cancellation::CancellationToken>,
    extract_fn: F,
) -> BatchItemResult
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<ExtractionResult>>,
{
    let start = Instant::now();
    let mut extraction_future = Box::pin(crate::core::batch_mode::with_batch_mode(Box::pin(extract_fn())));

    let mut result = match crate::core::config::timeout::timeout_from_secs(timeout_secs) {
        Some(limit) => match tokio::time::timeout(outer_limit(limit), &mut extraction_future).await {
            Ok(inner) => inner,
            Err(_elapsed) => {
                if let Some(ref token) = cancel_token {
                    token.cancel();
                }
                Err(XbergError::Timeout {
                    elapsed_ms: start.elapsed().as_millis() as u64,
                    limit_ms: limit.as_millis() as u64,
                })
            }
        },
        None => extraction_future.await,
    };

    if let Ok(ref mut item_output) = result {
        let elapsed_ms = start.elapsed().as_millis() as u64;
        for extraction_result in &mut item_output.results {
            extraction_result.metadata.extraction_duration_ms = Some(elapsed_ms);
        }
    }

    BatchItemResult { index, source, result }
}

/// Merge the finished items of a batch into `output` in input order.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
fn append_batch_items(output: &mut ExtractionResult, items: Vec<Option<BatchItemResult>>) {
    for item in items.into_iter().flatten() {
        match item.result {
            Ok(item_output) => append_extraction_output(output, item_output),
            Err(error) => output.errors.push(error_item(item.index, item.source, &error)),
        }
    }
}

fn append_extraction_output(output: &mut ExtractionResult, mut item_output: ExtractionResult) {
    output.summary.remote_urls += item_output.summary.remote_urls;
    output.summary.pages_crawled += item_output.summary.pages_crawled;
    output.summary.documents_downloaded += item_output.summary.documents_downloaded;
    output.results.append(&mut item_output.results);
    output.errors.append(&mut item_output.errors);
    merge_crawl_summary(
        output,
        item_output.crawl_final_urls,
        item_output.crawl_redirect_count,
        item_output.crawl_unique_normalized_urls,
    );
}

async fn extract_one(
    input: ExtractInput,
    base_config: &ExtractionConfig,
    index: usize,
    path_cache: Option<&Arc<dyn CacheBackend>>,
) -> Result<ExtractionResult> {
    let config = resolve_input_config(&input, base_config)?;
    let mut unpublished = None;
    let result = extract_one_resolved(input, &config, index, path_cache, &mut unpublished).await;
    if let Some(entry) = unpublished {
        entry.publish(&config).await;
    }
    result
}

fn validate_input_options<'a>(inputs: impl IntoIterator<Item = &'a ExtractInput>) -> Result<()> {
    for input in inputs {
        validated_pdf_page_limit(input.pdf_page_limit)?;
    }
    Ok(())
}

fn validated_pdf_page_limit(limit: Option<i64>) -> Result<Option<usize>> {
    let Some(limit) = limit else {
        return Ok(None);
    };
    if limit <= 0 {
        return Err(XbergError::validation("pdf_page_limit must be greater than zero"));
    }
    usize::try_from(limit)
        .map(Some)
        .map_err(|_| XbergError::validation("pdf_page_limit exceeds the supported page range"))
}

/// Validate the config each input resolves to, so an override cannot bring in a setting that the
/// batch config would be rejected for.
///
/// The renderer of the output format is required here and not by `ExtractionConfig::validate`, which
/// also runs when a config is loaded, before the renderer may be registered.
fn validate_effective_inputs<'a>(
    inputs: impl IntoIterator<Item = &'a ExtractInput>,
    base_config: &ExtractionConfig,
) -> Result<()> {
    for input in inputs {
        let resolved = effective_input_config(input, base_config)?;
        if input.config.is_some() {
            resolved.validate()?;
        }
        resolved.output_format.require_renderer(resolved.plugins())?;
        validate_forced_ocr(&resolved)?;
    }
    Ok(())
}

fn resolve_input_config(input: &ExtractInput, base_config: &ExtractionConfig) -> Result<ExtractionConfig> {
    let mut resolved = effective_input_config(input, base_config)?.into_owned();
    scope_item_token(&mut resolved);
    Ok(resolved)
}

/// Give one input a cancellation token of its own, so its time limit does not cancel the caller's
/// token or the other inputs. The batch timers cancel this token too, so the extractor checkpoints
/// under them must observe it; a timed input without a caller's token gets a fresh one.
fn scope_item_token(config: &mut ExtractionConfig) {
    config.runtime.cancel_token = match config.runtime.cancel_token.take() {
        Some(parent) => Some(parent.child()),
        None => (config.extraction_timeout_secs > 0).then(crate::cancellation::CancellationToken::new),
    };
}

fn effective_input_config<'a>(
    input: &'a ExtractInput,
    base_config: &'a ExtractionConfig,
) -> Result<Cow<'a, ExtractionConfig>> {
    let mut resolved = match input.config.as_ref() {
        Some(overrides) => Cow::Owned(base_config.with_file_overrides(overrides)),
        None => Cow::Borrowed(base_config),
    };
    if let Some(limit) = validated_pdf_page_limit(input.pdf_page_limit)? {
        resolved
            .to_mut()
            .runtime
            .cancel_token
            .get_or_insert_with(Default::default)
            .pdf_page_limit = Some(limit);
    }
    if let Some(use_layout_for_markdown) = input.use_layout_for_markdown {
        resolved.to_mut().use_layout_for_markdown = use_layout_for_markdown;
    }
    Ok(resolved)
}

/// Resolve config for batch items, taking Arc<ExtractionConfig> to avoid unnecessary clones.
/// When there are no per-item overrides, this returns Arc::clone (cheap reference increment)
/// rather than cloning the inner ExtractionConfig.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
fn resolve_input_config_arc(
    input: &ExtractInput,
    base_config: &Arc<ExtractionConfig>,
) -> Result<Arc<ExtractionConfig>> {
    Ok(match effective_input_config(input, base_config)? {
        Cow::Owned(resolved) => Arc::new(resolved),
        Cow::Borrowed(_) => Arc::clone(base_config),
    })
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
fn resolve_batch_input_config(
    input: &ExtractInput,
    base_config: &Arc<ExtractionConfig>,
    thread_budget: usize,
) -> Result<Arc<ExtractionConfig>> {
    let resolved = resolve_input_config_arc(input, base_config)?;
    let needs_thread_budget = resolved.thread_budget() != thread_budget;
    let needs_cancel_scope = resolved.runtime.cancel_token.is_some() || resolved.extraction_timeout_secs > 0;
    if !needs_thread_budget && !needs_cancel_scope {
        return Ok(resolved);
    }

    let mut resolved = Arc::unwrap_or_clone(resolved);
    if needs_thread_budget {
        resolved.runtime.max_threads = Some(thread_budget);
    }
    scope_item_token(&mut resolved);
    Ok(Arc::new(resolved))
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
fn resolve_batch_base_config(base_config: &Arc<ExtractionConfig>, thread_budget: usize) -> Arc<ExtractionConfig> {
    if base_config.thread_budget() == thread_budget {
        return Arc::clone(base_config);
    }

    let mut resolved = (**base_config).clone();
    resolved.runtime.max_threads = Some(thread_budget);
    Arc::new(resolved)
}

async fn extract_one_resolved(
    input: ExtractInput,
    config: &ExtractionConfig,
    index: usize,
    path_cache: Option<&Arc<dyn CacheBackend>>,
    unpublished: &mut Option<PendingEntry>,
) -> Result<ExtractionResult> {
    // Type-erased per arm. An inline `.await` embeds BOTH arms' coroutines in this
    // function's state, and that state is inlined into `extract_one`, which is
    // alloca'd at four `Box::pin` sites and embedded again in `extract_uncached` --
    // so every byte here is paid many times over. Boxing leaves an 8-byte pointer and
    // makes the two arms mutually exclusive in memory as well as in control flow.
    //
    // No `+ Send` on wasm32; see the `extract` entry point above. ~keep
    #[cfg(not(target_arch = "wasm32"))]
    let resolved: std::pin::Pin<Box<dyn std::future::Future<Output = Result<ExtractionResult>> + Send + '_>> =
        match input.kind {
            ExtractInputKind::Bytes => crate::core::runtime::pin_boxed(|| extract_bytes_input(input, config, index)),
            ExtractInputKind::Uri => {
                crate::core::runtime::pin_boxed(|| extract_uri_input(input, config, index, path_cache, unpublished))
            }
        };
    #[cfg(target_arch = "wasm32")]
    let resolved: std::pin::Pin<Box<dyn std::future::Future<Output = Result<ExtractionResult>> + '_>> = match input.kind
    {
        ExtractInputKind::Bytes => crate::core::runtime::pin_boxed(|| extract_bytes_input(input, config, index)),
        ExtractInputKind::Uri => {
            crate::core::runtime::pin_boxed(|| extract_uri_input(input, config, index, path_cache, unpublished))
        }
    };
    resolved.await
}

async fn extract_bytes_input(input: ExtractInput, config: &ExtractionConfig, index: usize) -> Result<ExtractionResult> {
    extract_bytes_input_with_layout_pages(input, config, index, None).await
}

async fn extract_bytes_input_with_layout_pages(
    input: ExtractInput,
    config: &ExtractionConfig,
    index: usize,
    pages: Option<&crate::core::layout_pages::LayoutPageSelection>,
) -> Result<ExtractionResult> {
    let filename = input.filename;
    let mime_type = input.mime_type;
    let bytes = input
        .bytes
        .ok_or_else(|| XbergError::validation("extract input kind 'bytes' requires the 'bytes' field".to_string()))?;
    let (bytes, mime_type) = resolve_owned_bytes_mime(bytes, mime_type, filename.clone(), config).await?;
    let mut cfg = config.clone();
    cfg.runtime.source_name.clone_from(&filename);
    let mut result = Box::pin(crate::core::extractor::extract_shared_bytes_with_layout_pages(
        &bytes, &mime_type, &cfg, pages,
    ))
    .await?;
    annotate_source(
        &mut result,
        "bytes",
        filename.as_deref().unwrap_or("<bytes>"),
        filename.as_deref().unwrap_or("<bytes>"),
        index,
    );
    Ok(ExtractionResult::single(result))
}

async fn extract_uri_input(
    input: ExtractInput,
    config: &ExtractionConfig,
    index: usize,
    path_cache: Option<&Arc<dyn CacheBackend>>,
    unpublished: &mut Option<PendingEntry>,
) -> Result<ExtractionResult> {
    let uri = input
        .uri
        .ok_or_else(|| XbergError::validation("extract input kind 'uri' requires the 'uri' field".to_string()))?;

    if uri.starts_with(HTTP_SCHEME) || uri.starts_with(HTTPS_SCHEME) {
        // Type-erased, not merely boxed, and for a stack reason rather than a `Send`-proof one.
        // This branch is not taken for the overwhelmingly common local-path/`file://` input, yet
        // an inline `.await` folds the entire URL-ingestion subtree — `extract_remote_uri` (which
        // holds a `CrawlConfig` by value plus a crawlberg engine future), `output_from_scrape`,
        // `output_from_crawl`, `extract_downloaded_document` and `run_url_page_pipeline`, the last
        // two each embedding a full unboxed `extract_bytes` pipeline — into this coroutine's TYPE.
        // That type is paid unconditionally: it inflates `extract_one_resolved` -> `extract_one`,
        // and `extract_one` is materialised in an `alloca` at every `Box::pin(extract_one(..))`
        // call site (rust-lang/rust#54628), so the cost lands on the stack of every extraction,
        // remote or not. A bare `Box::pin` does NOT fix this: `Pin<Box<Concrete>>` keeps the
        // concrete coroutine as a type parameter. Coercing to `dyn Future` turns the whole subtree
        // into a 16-byte pointer here and moves its materialisation into a frame cost paid only
        // when an HTTP(S) URI is actually seen. ~keep
        //
        // No `+ Send` on wasm32, for the same reason as `extract`/`extract_batch` above: extractor
        // futures are `!Send` there (`async_trait(?Send)`), as are crawlberg/reqwest's JS-backed
        // wasm futures, and wasm32 has no `tokio::spawn` that would need the bound. ~keep
        #[cfg(not(target_arch = "wasm32"))]
        let remote: std::pin::Pin<Box<dyn std::future::Future<Output = Result<ExtractionResult>> + Send + '_>> =
            crate::core::runtime::pin_boxed(|| extract_remote_uri(&uri, config, index));
        #[cfg(target_arch = "wasm32")]
        let remote: std::pin::Pin<Box<dyn std::future::Future<Output = Result<ExtractionResult>> + '_>> =
            crate::core::runtime::pin_boxed(|| extract_remote_uri(&uri, config, index));
        return remote.await;
    }

    if uri.contains("://") && !uri.starts_with(FILE_SCHEME) {
        return Err(XbergError::UnsupportedFormat(format!(
            "unsupported URI scheme for extraction input: {uri}"
        )));
    }

    let path = if uri.starts_with(FILE_SCHEME) {
        if !config.url.allow_local_file_inputs || !config.url.allow_file_uris {
            return Err(XbergError::validation(
                "file:// URI inputs are disabled by configuration".to_string(),
            ));
        }
        file_uri_to_path(&uri)?
    } else {
        if !config.url.allow_local_file_inputs {
            return Err(XbergError::validation(
                "local filesystem path inputs are disabled by configuration".to_string(),
            ));
        }
        PathBuf::from(&uri)
    };

    let mime_type = input.mime_type.as_deref();
    let mut result = crate::core::runtime::pin_boxed(|| {
        extract_file_deferring_write(&path, mime_type, config, path_cache, unpublished)
    })
    .await?;
    annotate_source(&mut result, "uri", &uri, path.to_string_lossy().as_ref(), index);
    Ok(ExtractionResult::single(result))
}

async fn resolve_owned_bytes_mime(
    bytes: impl Into<bytes::Bytes>,
    mime_type: Option<String>,
    filename: Option<String>,
    config: &ExtractionConfig,
) -> Result<(bytes::Bytes, String)> {
    let limits = config.security_limits.clone().unwrap_or_default();
    crate::core::mime::resolve_owned_bytes_mime(bytes, filename, mime_type, config.mime_detection_policy, limits).await
}

#[cfg(all(test, feature = "tokio-runtime"))]
fn resolve_bytes_mime_type(
    mime_type: Option<&str>,
    filename: Option<&str>,
    bytes: &[u8],
    config: &ExtractionConfig,
) -> Result<String> {
    let explicit = mime_type.filter(|mime| *mime != "application/octet-stream");
    let limits = config.security_limits.clone().unwrap_or_default();
    crate::core::mime::detect_or_validate_bytes(bytes, filename, explicit, config.mime_detection_policy, &limits)
}

fn file_uri_to_path(uri: &str) -> Result<PathBuf> {
    let parsed = url::Url::parse(uri)
        .map_err(|error| XbergError::validation(format!("invalid file URI for extraction input: {error}")))?;
    if parsed.scheme() != "file" {
        return Err(XbergError::UnsupportedFormat(format!(
            "unsupported URI scheme for local file extraction: {}",
            parsed.scheme()
        )));
    }

    if let Some(host) = parsed.host_str().filter(|host| !host.is_empty())
        && !host.eq_ignore_ascii_case("localhost")
    {
        return Err(XbergError::UnsupportedFormat(format!(
            "unsupported non-local file URI host: {host}"
        )));
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        parsed
            .to_file_path()
            .map_err(|()| XbergError::UnsupportedFormat(format!("unsupported file URI path: {uri}")))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = parsed;
        Err(XbergError::UnsupportedFormat(format!(
            "file URIs are not supported on this platform: {uri}"
        )))
    }
}

fn annotate_source(result: &mut ExtractedDocument, source_kind: &str, source_uri: &str, final_uri: &str, index: usize) {
    result.metadata.source = Some(SourceInfo {
        index: index as u64,
        uri: source_uri.to_string(),
        kind: source_kind.to_string(),
        final_uri: final_uri.to_string(),
    });
}

fn input_source(input: &ExtractInput) -> String {
    match input.kind {
        ExtractInputKind::Bytes => input.filename.clone().unwrap_or_else(|| "<bytes>".to_string()),
        ExtractInputKind::Uri => input.uri.clone().unwrap_or_else(|| "<uri>".to_string()),
    }
}

#[cfg(feature = "url-ingestion")]
async fn extract_remote_uri(uri: &str, config: &ExtractionConfig, index: usize) -> Result<ExtractionResult> {
    let crawl_config = crawlberg_config(config)?;
    let request_timeout = crawl_config.request_timeout;
    let map_error = |error| map_crawl_error(error, request_timeout);
    let engine = CrawlEngine::builder().config(crawl_config).build().map_err(map_error)?;
    let token = config.runtime.cancel_token.as_ref();
    let limit = crate::core::config::timeout::timeout_from_secs(config.extraction_timeout_secs);

    match config.url.mode {
        UrlExtractionMode::Auto | UrlExtractionMode::Document => {
            let scrape = await_fetch(engine.scrape(uri), token, limit)
                .await?
                .map_err(map_error)?;
            output_from_scrape(scrape, config, index).await
        }
        UrlExtractionMode::Crawl => {
            let crawl = await_fetch(engine.crawl(uri), token, limit).await?.map_err(map_error)?;
            output_from_crawl(crawl, config, index).await
        }
    }
}

/// How often a pending fetch is checked against its cancellation token and time limit.
#[cfg(all(feature = "url-ingestion", feature = "tokio-runtime", not(target_arch = "wasm32")))]
const FETCH_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Await `fetch`, dropping it once `token` is cancelled or `limit` has passed.
#[cfg(all(feature = "url-ingestion", feature = "tokio-runtime", not(target_arch = "wasm32")))]
async fn await_fetch<F: Future>(
    fetch: F,
    token: Option<&crate::cancellation::CancellationToken>,
    limit: Option<Duration>,
) -> Result<F::Output> {
    check_cancelled(token)?;
    let started = Instant::now();
    tokio::pin!(fetch);
    loop {
        tokio::select! {
            output = &mut fetch => return Ok(output),
            () = tokio::time::sleep(FETCH_POLL_INTERVAL) => {}
        }
        check_cancelled(token)?;
        if let Some(limit) = limit
            && started.elapsed() >= limit
        {
            return Err(XbergError::Timeout {
                elapsed_ms: started.elapsed().as_millis() as u64,
                limit_ms: limit.as_millis() as u64,
            });
        }
    }
}

/// Without a usable tokio timer only a cancellation that came before the fetch is seen.
#[cfg(all(
    feature = "url-ingestion",
    any(not(feature = "tokio-runtime"), target_arch = "wasm32")
))]
async fn await_fetch<F: std::future::Future>(
    fetch: F,
    token: Option<&crate::cancellation::CancellationToken>,
    _limit: Option<std::time::Duration>,
) -> Result<F::Output> {
    check_cancelled(token)?;
    Ok(fetch.await)
}

#[cfg(not(feature = "url-ingestion"))]
async fn extract_remote_uri(uri: &str, _config: &ExtractionConfig, _index: usize) -> Result<ExtractionResult> {
    Err(XbergError::UnsupportedFormat(format!(
        "HTTP(S) URI extraction requires the 'url-ingestion' feature: {uri}"
    )))
}

#[cfg(feature = "url-ingestion")]
fn crawlberg_config(config: &ExtractionConfig) -> Result<CrawlConfig> {
    let crawl_config = config.url.crawl.clone();
    crawl_config
        .validate()
        .map_err(|error| map_crawl_error(error, crawl_config.request_timeout))?;
    Ok(crawl_config)
}

#[cfg(feature = "url-ingestion")]
async fn output_from_scrape(scrape: ScrapeResult, config: &ExtractionConfig, index: usize) -> Result<ExtractionResult> {
    let final_url = scrape.final_url.clone();
    let mut output = ExtractionResult {
        summary: ExtractionSummary {
            inputs: 1,
            remote_urls: 1,
            ..Default::default()
        },
        ..Default::default()
    };

    if let Some(document) = scrape.downloaded_document {
        let result = extract_downloaded_document(document, config, index, 0).await?;
        output.results.push(result);
        output.summary.documents_downloaded = 1;
    } else {
        output
            .results
            .push(result_from_scrape_page(scrape, config, index).await?);
        output.summary.pages_crawled = 1;
    }

    merge_crawl_summary(&mut output, vec![final_url], 0, Vec::new());
    output.refresh_counts();
    Ok(output)
}

#[cfg(feature = "url-ingestion")]
async fn output_from_crawl(
    crawl: crawlberg::CrawlResult,
    config: &ExtractionConfig,
    index: usize,
) -> Result<ExtractionResult> {
    let final_url = crawl.final_url.clone();
    let redirect_count = crawl.redirect_count;
    // Derived from `pages`, not from the deprecated `CrawlResult::normalized_urls`.
    // That field is no longer populated upstream — crawlberg 1.2.x keeps it only to
    // avoid a breaking field removal and `CrawlResult::new` drops the value on the
    // floor — so reading it yielded an always-empty `Vec` and silently lost every
    // crawled URL from the summary. `CrawlResult::unique_normalized_urls()` is the
    // documented replacement but returns a *count*; `merge_crawl_summary` needs the
    // strings themselves, so mirror that method's own derivation instead. Dedup here
    // matches its `AHashSet` semantics while preserving first-seen order. ~keep
    let unique_normalized_urls = {
        let mut seen = std::collections::HashSet::new();
        crawl
            .pages
            .iter()
            .filter(|page| seen.insert(page.normalized_url.as_str()))
            .map(|page| page.normalized_url.clone())
            .collect::<Vec<String>>()
    };
    let crawl_error = crawl.error.clone();
    let mut output = ExtractionResult {
        summary: ExtractionSummary {
            inputs: 1,
            remote_urls: 1,
            pages_crawled: crawl.pages.len(),
            ..Default::default()
        },
        ..Default::default()
    };

    for page in crawl.pages {
        check_cancelled(config.runtime.cancel_token.as_ref())?;
        if let Some(document) = page.downloaded_document.clone() {
            match extract_downloaded_document(document, config, index, page.depth).await {
                Ok(result) => {
                    output.results.push(result);
                    output.summary.documents_downloaded += 1;
                }
                Err(error) => output.errors.push(error_item(index, page.url.clone(), &error)),
            }
        } else {
            let page_source = page.url.clone();
            match result_from_crawl_page(page, config, index).await {
                Ok(result) => output.results.push(result),
                Err(error) => output.errors.push(error_item(index, page_source, &error)),
            }
        }
    }

    if let Some(error) = crawl_error {
        output.errors.push(ExtractionErrorItem {
            index,
            code: 1099,
            error_type: ExtractionErrorType::Crawl,
            source: final_url.clone(),
            message: error,
        });
    }

    merge_crawl_summary(&mut output, vec![final_url], redirect_count, unique_normalized_urls);
    output.refresh_counts();
    Ok(output)
}

fn merge_crawl_summary(
    output: &mut ExtractionResult,
    final_urls: Vec<String>,
    redirect_count: usize,
    unique_normalized_urls: Vec<String>,
) {
    if final_urls.is_empty() && redirect_count == 0 && unique_normalized_urls.is_empty() {
        return;
    }

    output.crawl_redirect_count += redirect_count;
    for url in final_urls {
        if !output.crawl_final_urls.contains(&url) {
            output.crawl_final_urls.push(url);
        }
    }
    for url in unique_normalized_urls {
        if !output.crawl_unique_normalized_urls.contains(&url) {
            output.crawl_unique_normalized_urls.push(url);
        }
    }
}

#[cfg(feature = "url-ingestion")]
async fn extract_downloaded_document(
    document: DownloadedDocument,
    config: &ExtractionConfig,
    index: usize,
    crawl_depth: usize,
) -> Result<ExtractedDocument> {
    let mime_hint = Some(document.mime_type.clone().into_owned());
    let filename_hint = document.filename.as_deref().map(str::to_owned);
    let (content, mime_type) = resolve_owned_bytes_mime(document.content, mime_hint, filename_hint, config).await?;
    let mut cfg = config.clone();
    if crawl_depth > 0
        && let Some(token) = cfg.runtime.cancel_token.as_mut()
    {
        token.pdf_page_limit = None;
    }
    cfg.runtime.source_name = document.filename.as_deref().map(str::to_string);
    // The server names the file, so the name is processed with the document. ~keep
    let supplement = DocumentSupplement {
        additional: document
            .filename
            .as_deref()
            .map(|filename| ("filename", serde_json::json!(filename)))
            .into_iter()
            .collect(),
        ..Default::default()
    };
    let mut result = Box::pin(extract_bytes_supplemented(
        &content,
        Some(&content),
        &mime_type,
        &cfg,
        &supplement,
    ))
    .await?;
    annotate_source(&mut result, "url_document", &document.url, &document.url, index);
    result
        .metadata
        .additional
        .insert("downloaded_size".into(), serde_json::json!(document.size));
    result
        .metadata
        .additional
        .insert("content_hash".into(), serde_json::json!(document.content_hash));
    Ok(result)
}

#[cfg(feature = "url-ingestion")]
async fn result_from_scrape_page(
    mut scrape: ScrapeResult,
    config: &ExtractionConfig,
    index: usize,
) -> Result<ExtractedDocument> {
    let final_url = scrape.final_url.clone();
    let status_code = scrape.status_code;
    let browser_used = scrape.browser_used;
    let content_type = scrape.content_type.clone();
    let markdown_content = scrape
        .markdown
        .as_mut()
        .map(|markdown| std::mem::take(&mut markdown.content))
        .filter(|content| !content.is_empty());
    let content = match markdown_content {
        Some(markdown) => Cow::Owned(markdown),
        None => Cow::Borrowed(scrape.html.as_str()),
    };
    let mut result = run_url_page_pipeline(
        content,
        scrape.markdown.is_some(),
        &content_type,
        &scrape.html,
        links_to_uris(scrape.links.iter().map(|link| (&link.url, &link.text))),
        &final_url,
        config,
    )
    .await?;
    annotate_source(&mut result, "url_page", &final_url, &final_url, index);
    result
        .metadata
        .additional
        .insert("status_code".into(), serde_json::json!(status_code));
    result
        .metadata
        .additional
        .insert("browser_used".into(), serde_json::json!(browser_used));
    Ok(result)
}

#[cfg(feature = "url-ingestion")]
async fn result_from_crawl_page(
    mut page: CrawlPageResult,
    config: &ExtractionConfig,
    index: usize,
) -> Result<ExtractedDocument> {
    let url = page.url.clone();
    let normalized_url = page.normalized_url.clone();
    let status_code = page.status_code;
    let depth = page.depth;
    let browser_used = page.browser_used;
    let content_type = page.content_type.clone();
    let markdown_content = page
        .markdown
        .as_mut()
        .map(|markdown| std::mem::take(&mut markdown.content))
        .filter(|content| !content.is_empty());
    let content = match markdown_content {
        Some(markdown) => Cow::Owned(markdown),
        None => Cow::Borrowed(page.html.as_str()),
    };
    let mut result = run_url_page_pipeline(
        content,
        page.markdown.is_some(),
        &content_type,
        &page.html,
        links_to_uris(page.links.iter().map(|link| (&link.url, &link.text))),
        &url,
        config,
    )
    .await?;
    annotate_source(&mut result, "url_page", &url, &normalized_url, index);
    result
        .metadata
        .additional
        .insert("status_code".into(), serde_json::json!(status_code));
    result
        .metadata
        .additional
        .insert("crawl_depth".into(), serde_json::json!(depth));
    result
        .metadata
        .additional
        .insert("browser_used".into(), serde_json::json!(browser_used));
    Ok(result)
}

#[cfg(feature = "url-ingestion")]
async fn run_url_page_pipeline<'a>(
    content: impl Into<Cow<'a, str>>,
    is_markdown: bool,
    content_type: &str,
    source_html: &str,
    uris: Vec<ExtractedUri>,
    page_url: &str,
    config: &ExtractionConfig,
) -> Result<ExtractedDocument> {
    #[cfg(not(feature = "html"))]
    let _ = source_html;
    let content = content.into();
    let source_mime_type = normalized_content_type(content_type);
    let extraction_mime_type = if is_markdown {
        "text/markdown".to_string()
    } else {
        source_mime_type.clone()
    };
    #[cfg(feature = "html")]
    let is_html_source = source_mime_type.starts_with("text/html");
    // ~keep The result is restamped `text/html` below, so a consumer reading `metadata.format.html`
    // is entitled to find it. When crawlberg supplied pre-rendered markdown the extraction runs as
    // `text/markdown`, so the HTML extractor never produces it (CI E2E `test_metadata_access`):
    // recover it from the page HTML. The page's links and metadata go in before the pipeline runs,
    // so every processing stage covers them.
    let supplement = DocumentSupplement {
        uris,
        base_url: url::Url::parse(page_url).ok(),
        #[cfg(feature = "html")]
        html: (is_html_source && !source_html.is_empty())
            .then(|| crate::extraction::html::extract_html_metadata_only(source_html))
            .flatten(),
        ..Default::default()
    };
    let mut result =
        extract_bytes_supplemented(content.as_bytes(), None, &extraction_mime_type, config, &supplement).await?;
    result.mime_type = source_mime_type.into();

    Ok(result)
}

#[cfg(feature = "url-ingestion")]
fn normalized_content_type(content_type: &str) -> String {
    crate::core::mime::validate_mime_type(content_type).unwrap_or_else(|_| "text/html".to_string())
}

#[cfg(feature = "url-ingestion")]
fn links_to_uris<'a>(links: impl Iterator<Item = (&'a String, &'a String)>) -> Vec<ExtractedUri> {
    links
        .map(|(url, text)| ExtractedUri {
            url: url.clone(),
            label: if text.is_empty() { None } else { Some(text.clone()) },
            page: None,
            kind: crate::types::uri::classify_uri(url),
        })
        .collect()
}

/// Follow the URLs the results of each input link to. `origins` holds the scope of every input by
/// its position, so a URL is followed, and its document extracted, under the config of the input
/// that led to it.
async fn follow_recursive_document_urls(
    output: &mut ExtractionResult,
    origins: &[usize],
    state: &mut RecursiveUrlState,
) -> Result<()> {
    let mut patterns = Vec::with_capacity(state.scopes.len());
    for scope in &state.scopes {
        let pattern = scope
            .config
            .url
            .document_url_pattern
            .as_deref()
            .filter(|_| follows_document_urls(&scope.config))
            .map(regex::Regex::new)
            .transpose()
            .map_err(|error| XbergError::validation(format!("invalid document_url_pattern regex: {error}")))?;
        patterns.push(pattern);
    }

    let mut queue = VecDeque::new();
    for result in &output.results {
        let Some(&scope) = result
            .metadata
            .source
            .as_ref()
            .and_then(|source| origins.get(source.index as usize))
        else {
            continue;
        };
        let config = Arc::clone(&state.scopes[scope].config);
        if follows_document_urls(&config) {
            state.scope = scope;
            let mut found = VecDeque::new();
            enqueue_links(
                links_of_result(result, &config),
                &config,
                &patterns[scope],
                state,
                &mut found,
                1,
            );
            queue.extend(found.into_iter().map(|(url, depth)| (scope, url, depth)));
        }
    }

    while let Some((scope, uri, queued_depth)) = queue.pop_front() {
        let config = state.scopes[scope].config_for(&uri);
        check_cancelled(config.runtime.cancel_token.as_ref())?;
        let depth = state
            .depths
            .get(&(scope, uri.clone()))
            .map_or(queued_depth, |known| queued_depth.min(*known));
        let index = state.next_index.as_mut().map_or(output.summary.inputs, |next| {
            let index = *next;
            *next += 1;
            index
        });
        output.summary.inputs += 1;

        // Discovered URLs are remote, so there is no path to cache. ~keep
        match Box::pin(extract_one(ExtractInput::from_uri(uri.clone()), &config, index, None)).await {
            Ok(mut item_output) => {
                state.scope = scope;
                record_fetched_links(state, &uri, &item_output, &config);
                if depth < document_url_depth(&config) {
                    let mut found = VecDeque::new();
                    enqueue_discovered_urls(&item_output, &config, &patterns[scope], state, &mut found, depth + 1);
                    queue.extend(found.into_iter().map(|(url, depth)| (scope, url, depth)));
                }
                output.summary.remote_urls += item_output.summary.remote_urls;
                output.summary.pages_crawled += item_output.summary.pages_crawled;
                output.summary.documents_downloaded += item_output.summary.documents_downloaded;
                output.results.append(&mut item_output.results);
                output.errors.append(&mut item_output.errors);
            }
            Err(error) => output.errors.push(error_item(index, uri, &error)),
        }
        check_cancelled(config.runtime.cancel_token.as_ref())?;
    }

    output.refresh_counts();
    Ok(())
}

/// Queue the URLs `output` links to. A URL already followed is not fetched again, but when this
/// discovery is shallower than the one that followed it, its saved links are expanded at the new
/// depth, so a later window can still reach what a deeper discovery left unexpanded.
fn enqueue_discovered_urls(
    output: &ExtractionResult,
    config: &ExtractionConfig,
    pattern: &Option<regex::Regex>,
    state: &mut RecursiveUrlState,
    queue: &mut VecDeque<(String, u32)>,
    depth: u32,
) {
    enqueue_links(discovered_links(output, config), config, pattern, state, queue, depth);
}

/// [`enqueue_discovered_urls`] over links already collected, in the current scope of `state`.
fn enqueue_links(
    links: Vec<String>,
    config: &ExtractionConfig,
    pattern: &Option<regex::Regex>,
    state: &mut RecursiveUrlState,
    queue: &mut VecDeque<(String, u32)>,
    depth: u32,
) {
    let max_total = config.url.max_total_urls.unwrap_or(1_000) as usize;
    let mut pending: VecDeque<(String, u32)> = links.into_iter().map(|url| (url, depth)).collect();

    while let Some((url, depth)) = pending.pop_front() {
        if !should_follow_discovered_url(&url, config, pattern, &state.seed_hosts) {
            continue;
        }
        let key = (state.scope, url.clone());
        match state.depths.get(&key).copied() {
            None if state.seen.contains(&url) => {}
            None => {
                if state.seen.len() + state.depths.len() >= max_total {
                    continue;
                }
                state.depths.insert(key, depth);
                queue.push_back((url, depth));
            }
            Some(known) if depth < known => {
                state.depths.insert(key.clone(), depth);
                // Known depths never exceed the maximum, so a strictly shallower one is below it.
                if let Some(links) = state.links.get(&key) {
                    pending.extend(links.iter().map(|link| (link.clone(), depth + 1)));
                }
            }
            Some(_) => {}
        }
    }
}

fn record_fetched_links(
    state: &mut RecursiveUrlState,
    url: &str,
    output: &ExtractionResult,
    config: &ExtractionConfig,
) {
    state
        .links
        .insert((state.scope, url.to_string()), discovered_links(output, config));
}

fn discovered_links(output: &ExtractionResult, config: &ExtractionConfig) -> Vec<String> {
    output
        .results
        .iter()
        .flat_map(|result| links_of_result(result, config))
        .collect()
}

fn links_of_result(result: &ExtractedDocument, config: &ExtractionConfig) -> Vec<String> {
    let max_per_result = config.url.max_document_urls_per_result.unwrap_or(100) as usize;
    urls_from_result(result).into_iter().take(max_per_result).collect()
}

fn urls_from_result(result: &ExtractedDocument) -> Vec<String> {
    let mut urls = Vec::new();
    if let Some(uris) = &result.uris {
        urls.extend(
            uris.iter()
                .filter(|uri| matches!(uri.kind, UriKind::Hyperlink | UriKind::Reference | UriKind::Citation))
                .map(|uri| uri.url.clone()),
        );
    }

    static TEXT_URL_RE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r#"https?://[^\s<>"')\]]+"#).expect("static URL regex is valid"));
    urls.extend(TEXT_URL_RE.find_iter(&result.content).map(|matched| {
        matched
            .as_str()
            .trim_end_matches(['.', ',', ';', ':', '!', '?'])
            .to_string()
    }));
    urls
}

fn should_follow_discovered_url(
    url: &str,
    config: &ExtractionConfig,
    pattern: &Option<regex::Regex>,
    seed_hosts: &HashSet<String>,
) -> bool {
    if !(url.starts_with(HTTP_SCHEME) || url.starts_with(HTTPS_SCHEME)) {
        return false;
    }
    if let Some(pattern) = pattern
        && !pattern.is_match(url)
    {
        return false;
    }
    if stay_on_domain(config)
        && !seed_hosts.is_empty()
        && let Some(host) = http_host(url)
    {
        return seed_hosts.contains(&host)
            || (allow_subdomains(config) && seed_hosts.iter().any(|seed| host.ends_with(&format!(".{seed}"))));
    }
    true
}

/// Whether the results extracted under `config` have their document URLs followed.
fn follows_document_urls(config: &ExtractionConfig) -> bool {
    follow_document_urls(config) && document_url_depth(config) > 0
}

/// What tells the per-input settings of `input` apart, or `None` when part of them is not
/// serialized, so they cannot be compared.
fn scope_key(input: &ExtractInput) -> Option<Vec<u8>> {
    let overrides = input.config.as_ref();
    if overrides
        .and_then(|config| config.ocr.as_ref())
        .is_some_and(|ocr| ocr.acceleration.is_some() || ocr.security_limits.is_some() || ocr.tessdata_bytes.is_some())
    {
        return None;
    }
    #[cfg(feature = "html")]
    if overrides
        .and_then(|config| config.html_options.as_ref())
        .is_some_and(|options| options.visitor.is_some())
    {
        return None;
    }
    let mut key = serde_json::to_value((&input.config, input.use_layout_for_markdown)).ok()?;
    // `categories` is a set: its serialized order differs between two equal values. ~keep
    if let Some(serde_json::Value::Array(categories)) = key.pointer_mut("/0/redaction/categories") {
        categories.sort_by_cached_key(ToString::to_string);
    }
    canonical_json(&key)
}

/// The config the documents linked from `input` are followed and extracted under: what `input`
/// resolves to, without its PDF page limit, which counts pages of the input itself.
fn follow_config(input: &ExtractInput, base_config: &ExtractionConfig) -> ExtractionConfig {
    let mut config = match input.config.as_ref() {
        Some(overrides) => base_config.with_file_overrides(overrides),
        None => base_config.clone(),
    };
    if let Some(use_layout_for_markdown) = input.use_layout_for_markdown {
        config.use_layout_for_markdown = use_layout_for_markdown;
    }
    config
}

fn follow_document_urls(config: &ExtractionConfig) -> bool {
    #[cfg(feature = "url-ingestion")]
    {
        config.url.crawl.follow_document_urls
    }
    #[cfg(not(feature = "url-ingestion"))]
    {
        let _ = config;
        false
    }
}

fn document_url_depth(config: &ExtractionConfig) -> u32 {
    #[cfg(feature = "url-ingestion")]
    {
        config
            .url
            .crawl
            .document_url_depth
            .or_else(|| config.url.crawl.max_depth.map(|depth| depth as u32))
            .unwrap_or(1)
    }
    #[cfg(not(feature = "url-ingestion"))]
    {
        let _ = config;
        0
    }
}

fn stay_on_domain(config: &ExtractionConfig) -> bool {
    #[cfg(feature = "url-ingestion")]
    {
        config.url.crawl.stay_on_domain
    }
    #[cfg(not(feature = "url-ingestion"))]
    {
        let _ = config;
        false
    }
}

fn allow_subdomains(config: &ExtractionConfig) -> bool {
    #[cfg(feature = "url-ingestion")]
    {
        config.url.crawl.allow_subdomains
    }
    #[cfg(not(feature = "url-ingestion"))]
    {
        let _ = config;
        false
    }
}

/// URLs already requested and hosts that count as the seed for domain filtering, shared by every
/// pass that belongs to one batch call.
struct RecursiveUrlState {
    /// The URLs of the inputs themselves.
    seen: HashSet<String>,
    seed_hosts: HashSet<String>,
    /// The distinct configs the inputs are followed under.
    scopes: Vec<FollowScope>,
    /// The scope that links are being queued or recorded for.
    scope: usize,
    /// Shallowest depth each followed URL was discovered at, per scope: a URL reached under two
    /// configs is extracted under each.
    depths: HashMap<(usize, String), u32>,
    /// Links found in each fetched URL, kept so a shallower rediscovery can expand them.
    links: HashMap<(usize, String), Vec<String>>,
    /// Index of the next discovered URL; `None` numbers them after the current output's inputs.
    next_index: Option<usize>,
}

struct FollowScope {
    /// The per-input settings the scope was built from; `None` when they cannot be compared.
    key: Option<Vec<u8>>,
    config: Arc<ExtractionConfig>,
    /// The origins of the URL inputs followed under `config`.
    #[cfg_attr(not(feature = "url-ingestion"), allow(dead_code))]
    origins: HashSet<url::Origin>,
}

impl FollowScope {
    /// The config a followed `url` is fetched and extracted under. The request credentials of
    /// `config` belong to the inputs' own origins and are left out for any other.
    fn config_for(&self, url: &str) -> Arc<ExtractionConfig> {
        #[cfg(feature = "url-ingestion")]
        {
            let crawl = &self.config.url.crawl;
            let has_credentials = crawl.auth.is_some() || !crawl.custom_headers.is_empty();
            if has_credentials && !http_origin(url).is_some_and(|origin| self.origins.contains(&origin)) {
                let mut config = (*self.config).clone();
                config.url.crawl.auth = None;
                config.url.crawl.custom_headers.clear();
                return Arc::new(config);
            }
        }
        #[cfg(not(feature = "url-ingestion"))]
        let _ = url;
        Arc::clone(&self.config)
    }
}

impl RecursiveUrlState {
    /// The scope of `input`, shared with every input that has the same per-input settings.
    fn register_scope(&mut self, input: &ExtractInput, base_config: &ExtractionConfig) -> usize {
        let key = scope_key(input);
        let known = key
            .is_some()
            .then(|| self.scopes.iter().position(|scope| scope.key == key))
            .flatten();
        let scope = known.unwrap_or_else(|| {
            self.scopes.push(FollowScope {
                key,
                config: Arc::new(follow_config(input, base_config)),
                origins: HashSet::new(),
            });
            self.scopes.len() - 1
        });
        self.scopes[scope]
            .origins
            .extend(input.uri.as_deref().and_then(http_origin));
        scope
    }

    fn from_inputs<'a>(inputs: impl IntoIterator<Item = &'a ExtractInput> + Clone) -> Self {
        Self {
            seen: initial_seen_urls(inputs.clone()),
            seed_hosts: initial_seed_hosts(inputs),
            scopes: Vec::new(),
            scope: 0,
            depths: HashMap::new(),
            links: HashMap::new(),
            next_index: None,
        }
    }
}

fn initial_seen_urls<'a>(inputs: impl IntoIterator<Item = &'a ExtractInput>) -> HashSet<String> {
    inputs
        .into_iter()
        .filter_map(|input| input.uri.clone())
        .filter(|uri| uri.starts_with(HTTP_SCHEME) || uri.starts_with(HTTPS_SCHEME))
        .collect()
}

fn initial_seed_hosts<'a>(inputs: impl IntoIterator<Item = &'a ExtractInput>) -> HashSet<String> {
    inputs
        .into_iter()
        .filter_map(|input| input.uri.as_deref().and_then(http_host))
        .collect()
}

fn http_origin(uri: &str) -> Option<url::Origin> {
    let parsed = url::Url::parse(uri).ok()?;
    matches!(parsed.scheme(), "http" | "https").then(|| parsed.origin())
}

fn http_host(uri: &str) -> Option<String> {
    let parsed = url::Url::parse(uri).ok()?;
    match parsed.scheme() {
        "http" | "https" => parsed.host_str().map(|host| host.to_ascii_lowercase()),
        _ => None,
    }
}

fn error_item(index: usize, source: String, error: &XbergError) -> ExtractionErrorItem {
    ExtractionErrorItem {
        index,
        code: error_code(error),
        error_type: error_type(error),
        source,
        message: error.to_string(),
    }
}

fn error_code(error: &XbergError) -> u32 {
    error.code()
}

fn error_type(error: &XbergError) -> ExtractionErrorType {
    error.kind().into()
}

/// Encode a result for the engine cache as named-field msgpack, so image bytes stay binary
/// instead of becoming JSON arrays of numbers (about 3.5x their size).
pub(super) fn encode_cached_result(
    result: &ExtractionResult,
) -> std::result::Result<Vec<u8>, rmp_serde::encode::Error> {
    rmp_serde::to_vec_named(result)
}

/// Decode an engine-cache payload; a payload in any other encoding (such as a JSON entry written
/// before this format) fails to decode and is treated as a miss by the callers.
pub(super) fn decode_cached_result(bytes: &[u8]) -> std::result::Result<ExtractionResult, rmp_serde::decode::Error> {
    let mut output: ExtractionResult = rmp_serde::from_slice(bytes)?;
    for result in &mut output.results {
        crate::rendering::table_math::drop_invalid_cached_annotations(result);
    }
    Ok(output)
}

#[cfg(all(test, feature = "tokio-runtime"))]
mod tests;

#[cfg(test)]
mod input_options_tests;

#[cfg(all(test, feature = "office", feature = "tokio-runtime"))]
mod sniff_limit_tests {
    use super::*;
    use crate::core::mime::{DOCX_MIME_TYPE, docx_only_package_inspection_recognises};
    use crate::extractors::security::SecurityLimits;

    #[tokio::test]
    async fn owned_bytes_are_sniffed_under_the_configured_limits() {
        let one_file = SecurityLimits {
            max_files_in_archive: 1,
            ..Default::default()
        };

        for (security_limits, expected) in [(None, DOCX_MIME_TYPE), (Some(one_file), "application/zip")] {
            let config = ExtractionConfig {
                security_limits,
                ..Default::default()
            };
            let (_, mime_type) = resolve_owned_bytes_mime(
                docx_only_package_inspection_recognises(),
                Some("application/octet-stream".to_string()),
                None,
                &config,
            )
            .await
            .unwrap();

            assert_eq!(mime_type, expected);
        }
    }
}

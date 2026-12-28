//! Rust-only extraction engine.
//!
//! [`Engine`] owns the extraction internals that previously lived as free
//! functions in [`mod@crate::core::extract`]. The crate-level [`crate::extract`]
//! and [`crate::extract_batch`] functions delegate to a process-global default
//! [`Engine`].
//!
//! This is a Rust-only API. Language bindings expose the crate-level extraction
//! functions instead.

use std::borrow::Cow;
use std::sync::Arc;

use crate::Result;
use crate::cancellation::ExtractOptions;
#[cfg(all(feature = "redaction", feature = "tokio-runtime"))]
use crate::core::config::ExtractInputKind;
use crate::core::config::{ConcurrencyConfig, ExtractInput, ExtractionConfig, ExtractionResult};
#[cfg(feature = "redaction")]
use crate::core::config::{ExternalRedactionFinding, RedactionOffsetEncoding};
use crate::plugins::set::{PluginSet, default_plugin_set};
use crate::plugins::{OcrBackend, PostProcessor};

#[cfg(all(feature = "url-ingestion", feature = "tokio-runtime", not(target_arch = "wasm32")))]
mod crawl_handle;
mod extract_impl;

#[cfg(all(feature = "pdf", feature = "layout-detection"))]
pub(crate) mod layout_region_text;
#[cfg(all(feature = "pdf", feature = "layout-detection"))]
pub use layout_region_text::{LayoutRegionText, LayoutRegionTextExtraction};
pub mod seams;

/// Generic, MIT-clean structured-extraction mechanism (rasterize, chunk, schema,
/// citations, prompts). Gated on `heuristics` because the mechanism speaks in
/// heuristics call-mode / confidence types; individual submodules carry further
/// gates for their own hard dependencies (`pdf`, `presets`). Not part of the
/// binding surface — see `alef.toml` `[crates.exclude]`.
#[cfg(feature = "heuristics")]
#[doc(hidden)]
pub mod structured;

#[cfg(all(feature = "liter-llm", not(target_arch = "wasm32")))]
use seams::LlmClient;
use seams::{CacheBackend, DiskCache, NoopProgressSink, ProgressSink};

/// Internal engine state.
///
/// Holds the process-shared, fingerprinted crawl-engine memo so that multi-URL
/// batch extraction can reuse a single [`crawlberg::CrawlEngine`] (and its
/// shared middleware/cache/rate-limiter) across all URLs in a batch, plus the
/// injected seams. The single-URL `extract` path does not
/// touch the crawl state.
struct EngineInner {
    /// Single-slot, fingerprinted memo of the last-built crawl engine. The slot
    /// is reused when the incoming [`crawlberg::CrawlConfig`] fingerprint
    /// matches, otherwise a fresh engine is built and stored.
    #[cfg(all(feature = "url-ingestion", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    crawl: parking_lot::Mutex<Option<crawl_handle::CrawlHandleMemo>>,

    /// Content-addressed byte cache. Default: [`DiskCache`].
    cache: Arc<dyn CacheBackend>,
    /// Progress event sink. Default: [`NoopProgressSink`].
    progress: Arc<dyn ProgressSink>,
    /// Thread budget of a call whose [`ExtractOptions`] name none.
    default_max_threads: Option<usize>,
    /// The plugins of this engine.
    plugins: Arc<PluginSet>,
    /// Host-injected LLM transport. `None` means the in-core default.
    #[cfg(all(feature = "liter-llm", not(target_arch = "wasm32")))]
    llm_client: Option<Arc<dyn LlmClient>>,
}

/// A reusable, cheaply-cloneable extraction engine.
///
/// Cloning an [`Engine`] shares the same underlying state via [`Arc`].
#[derive(Clone)]
pub struct Engine {
    inner: Arc<EngineInner>,
}

impl Engine {
    /// Start building an [`Engine`].
    pub fn builder() -> EngineBuilder {
        EngineBuilder::default()
    }

    /// Construct an [`Engine`] with default configuration.
    pub fn new_default() -> Self {
        EngineBuilder::default().build()
    }

    /// The plugins of this engine: the default set unless the builder was given another one.
    #[cfg_attr(alef, alef(skip))]
    pub fn plugins(&self) -> &Arc<PluginSet> {
        &self.inner.plugins
    }

    /// Extract content from a single bytes or URI input.
    ///
    /// Honours the injected [`CacheBackend`] and [`ProgressSink`] seams: a bytes
    /// or local path input whose content-hash cache key already has an entry is
    /// served from the backend without extracting again, and every call emits coarse
    /// `ProgressEvent`s: start, then completion, cache hit or error. The cache-hit
    /// stage is reported only for a bytes input; a path input served from the
    /// backend reports completion. The cache defaults to [`DiskCache`] and is consulted
    /// only when [`ExtractionConfig::use_cache`] is set; progress defaults to
    /// [`NoopProgressSink`].
    ///
    /// The work runs as a task on the shared 16 MiB-stack runtime, so a caller on a small host thread (an FFI
    /// caller of 1 to 2 MB) cannot overflow it. The task keeps the caller's tracing span and subscriber, but
    /// the caller's tokio task-locals do not cross into the extraction. It costs one task spawn and one clone
    /// of `config` per call.
    ///
    /// `options` carries the per-call cancellation token, render admission hook and thread budget;
    /// pass `&ExtractOptions::default()` for none.
    #[cfg_attr(alef, alef(skip))]
    pub async fn extract(
        &self,
        input: ExtractInput,
        config: &ExtractionConfig,
        options: &ExtractOptions,
    ) -> Result<ExtractionResult> {
        let config = self.call_config(options, config)?;
        #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
        let result = {
            let work = crate::core::runtime::pin_boxed(|| {
                let (engine, config) = (self.clone(), config.into_owned());
                async move { crate::core::runtime::pin_boxed(|| engine.extract_on_current_stack(input, &config)).await }
            });
            #[cfg(test)]
            let work = inherit_test_task_locals(work);
            #[cfg(feature = "liter-llm")]
            let work = crate::llm::transport::inherit(work);
            let work = crate::core::extractor::inherit_slot(work);
            crate::core::runtime::run_on_large_stack(work).await?
        };

        #[cfg(not(all(feature = "tokio-runtime", not(target_arch = "wasm32"))))]
        let result = self.extract_on_current_stack(input, &config).await;

        result
    }

    /// The configuration one call runs with: `config` with the call's token, hook and thread
    /// budget and, for an engine with its own plugins, the plugin set installed.
    fn call_config<'a>(
        &self,
        options: &ExtractOptions,
        config: &'a ExtractionConfig,
    ) -> Result<Cow<'a, ExtractionConfig>> {
        let max_threads = options.max_threads.or(self.inner.default_max_threads);
        if max_threads == Some(0) {
            return Err(crate::XbergError::validation(
                "max_threads must be at least 1".to_string(),
            ));
        }
        let mut resolved = options.apply(config);
        if let Some(max_threads) = max_threads {
            resolved.to_mut().runtime.max_threads = Some(max_threads);
        }
        // A config that already carries a set keeps it under the default engine, so a nested
        // call made with it stays on the same plugins.
        if !Arc::ptr_eq(&self.inner.plugins, default_plugin_set()) {
            resolved.to_mut().runtime.plugins = Some(Arc::clone(&self.inner.plugins));
        }
        Ok(resolved)
    }

    /// The body of [`Engine::extract`], polled on the caller's stack.
    ///
    /// Callers that already run on the 16 MiB runtime, or that scope a task-local around the call, use this
    /// directly: a hop to a new task would not inherit the task-local.
    async fn extract_on_current_stack(
        &self,
        input: ExtractInput,
        config: &ExtractionConfig,
    ) -> Result<ExtractionResult> {
        #[cfg(feature = "tokio-runtime")]
        return crate::core::runtime::pin_boxed(|| {
            seams::scope_progress(
                Arc::clone(&self.inner.progress),
                None,
                extract_impl::extract(&self.inner, input, config),
            )
        })
        .await;

        #[cfg(not(feature = "tokio-runtime"))]
        extract_impl::extract(&self.inner, input, config).await
    }

    /// Extract one PDF bytes input using request-owned explicit layout-page selection. ~keep
    /// Enables the native layout path and bypasses both caches after resolving per-input overrides.
    /// `options.cancel` cancels this call when requested.
    #[cfg(all(feature = "pdf", feature = "layout-detection"))]
    #[cfg_attr(alef, alef(skip))]
    pub async fn extract_with_layout_pages(
        &self,
        input: ExtractInput,
        config: &ExtractionConfig,
        pages: Vec<u32>,
        options: &ExtractOptions,
    ) -> Result<ExtractionResult> {
        let selection = crate::core::layout_pages::LayoutPageSelection::new(pages);
        // ~keep Keep the native layout future off the public entrypoint's state machine.
        Box::pin(self.extract_with_layout_selection(input, &*self.call_config(options, config)?, &selection)).await
    }

    /// Extract one PDF bytes input and collect source-proven text for explicitly selected layout pages.
    ///
    /// This enables page extraction and native layout reading order, and bypasses both caches.
    /// Unsupported pages, unproved regions and redaction requests yield no region text.
    /// `options.cancel` cancels this call when requested.
    #[cfg(all(feature = "pdf", feature = "layout-detection"))]
    #[cfg_attr(alef, alef(skip))]
    pub async fn extract_with_layout_region_text(
        &self,
        input: ExtractInput,
        config: &ExtractionConfig,
        pages: Vec<u32>,
        options: &ExtractOptions,
    ) -> Result<LayoutRegionTextExtraction> {
        let mut selection = crate::core::layout_pages::LayoutPageSelection::new(pages);
        let pending: layout_region_text::RegionTextCollector = Default::default();
        selection.region_text = Some(Arc::clone(&pending));
        let extraction =
            Box::pin(self.extract_with_layout_selection(input, &*self.call_config(options, config)?, &selection))
                .await?;
        let pending = std::mem::take(&mut *pending.lock());
        Ok(layout_region_text::finish(extraction, pending))
    }

    #[cfg(all(feature = "pdf", feature = "layout-detection"))]
    async fn extract_with_layout_selection(
        &self,
        input: ExtractInput,
        config: &ExtractionConfig,
        selection: &crate::core::layout_pages::LayoutPageSelection,
    ) -> Result<ExtractionResult> {
        #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
        let result = {
            let (engine, config, selection) = (self.clone(), config.clone(), selection.clone());
            let work = async move {
                Box::pin(engine.extract_with_layout_selection_on_current_stack(input, &config, &selection)).await
            };
            #[cfg(test)]
            let work = inherit_test_task_locals(work);
            #[cfg(feature = "liter-llm")]
            let work = crate::llm::transport::inherit(work);
            let work = crate::core::extractor::inherit_slot(work);
            crate::core::runtime::run_on_large_stack(work).await?
        };

        #[cfg(not(all(feature = "tokio-runtime", not(target_arch = "wasm32"))))]
        let result = self
            .extract_with_layout_selection_on_current_stack(input, config, selection)
            .await;

        result
    }

    #[cfg(all(feature = "pdf", feature = "layout-detection"))]
    async fn extract_with_layout_selection_on_current_stack(
        &self,
        input: ExtractInput,
        config: &ExtractionConfig,
        selection: &crate::core::layout_pages::LayoutPageSelection,
    ) -> Result<ExtractionResult> {
        // ~keep The native PDF future is large; erase it before progress/public wrappers embed its state.
        #[cfg(not(target_arch = "wasm32"))]
        let operation: std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<ExtractionResult>> + Send + '_>,
        > = Box::pin(extract_impl::extract_with_layout_pages(
            &self.inner,
            input,
            config,
            selection,
        ));
        #[cfg(target_arch = "wasm32")]
        let operation: std::pin::Pin<Box<dyn std::future::Future<Output = Result<ExtractionResult>> + '_>> = Box::pin(
            extract_impl::extract_with_layout_pages(&self.inner, input, config, selection),
        );
        #[cfg(feature = "tokio-runtime")]
        return seams::scope_progress(Arc::clone(&self.inner.progress), None, operation).await;
        #[cfg(not(feature = "tokio-runtime"))]
        operation.await
    }

    /// Extract one bytes input and apply request-scoped external redaction findings.
    ///
    /// The findings run in the existing Late redaction stage, before an output
    /// renderer packages DOCX or PDF bytes. Scoped extraction bypasses both
    /// extraction caches because the findings intentionally do not become part
    /// of [`ExtractionConfig`]. `max_findings` defaults to 10,000 when omitted.
    #[cfg(feature = "redaction")]
    #[cfg_attr(alef, alef(skip))]
    pub async fn extract_with_external_redaction(
        &self,
        input: ExtractInput,
        config: &ExtractionConfig,
        findings: Vec<ExternalRedactionFinding>,
        offset_encoding: RedactionOffsetEncoding,
        max_findings: Option<u32>,
        options: &ExtractOptions,
    ) -> Result<ExtractionResult> {
        #[cfg(not(feature = "tokio-runtime"))]
        {
            let _ = (input, config, findings, offset_encoding, max_findings, options);
            Err(crate::XbergError::validation(
                "external redaction extraction requires the tokio-runtime feature".to_string(),
            ))
        }

        #[cfg(feature = "tokio-runtime")]
        {
            let max_findings = max_findings.unwrap_or(crate::text::redaction::external::DEFAULT_MAX_FINDINGS);
            let default_limits = crate::extractors::security::SecurityLimits::default();
            let security_max = crate::text::redaction::external::security_finding_limit(
                config.security_limits.as_ref().unwrap_or(&default_limits),
            );
            if input.kind != ExtractInputKind::Bytes {
                return Err(crate::XbergError::validation(
                    "external redaction extraction accepts one bytes input; read URI input first".to_string(),
                ));
            }
            if findings.len() > max_findings as usize {
                return Err(crate::XbergError::validation(format!(
                    "redaction findings exceed maximum of {max_findings}"
                )));
            }
            if findings.len() > security_max {
                return Err(crate::XbergError::validation(format!(
                    "redaction findings exceed the effective redaction finding limit ({security_max})"
                )));
            }

            let include_configured_sources = config.redaction.is_some()
                || input
                    .config
                    .as_ref()
                    .is_some_and(|input_config| input_config.redaction.is_some());
            let request = crate::text::redaction::external::ExternalRedactionRequest::new(
                findings,
                offset_encoding,
                max_findings,
                include_configured_sources,
            );
            let mut uncached_config = self.call_config(options, config)?.into_owned();
            uncached_config.use_cache = false;
            let engine = self.clone();
            let work = async move {
                let result = crate::text::redaction::external::scope_external_redaction(
                    request.clone(),
                    engine.extract_on_current_stack(input, &uncached_config),
                )
                .await;
                if result.is_ok() && !request.was_consumed() {
                    return Err(crate::XbergError::validation(
                        "external redaction request did not reach the Late processor".to_string(),
                    ));
                }
                result
            };
            // The poll chain of this future exceeds the ~2 MB stack of an FFI host thread or a default tokio
            // worker, so it runs as a task on the shared 16 MiB runtime. wasm32 has no threads to spawn onto.
            #[cfg(not(target_arch = "wasm32"))]
            {
                let work: std::pin::Pin<Box<dyn std::future::Future<Output = Result<ExtractionResult>> + Send>> =
                    Box::pin(work);
                #[cfg(feature = "liter-llm")]
                let work = crate::llm::transport::inherit(work);
                let work = crate::core::extractor::inherit_slot(work);
                crate::core::runtime::run_on_large_stack(work).await?
            }
            #[cfg(target_arch = "wasm32")]
            work.await
        }
    }

    /// Extract content from multiple bytes or URI inputs.
    ///
    /// Honours the injected [`CacheBackend`] and [`ProgressSink`] seams. Each bytes or local
    /// path input is cached on its own by content and configuration; remote inputs, failed
    /// inputs and documents found by following URLs are not cached.
    ///
    /// One `options.cancel` token cancels every input of the batch.
    #[cfg_attr(alef, alef(skip))]
    pub async fn extract_batch(
        &self,
        inputs: Vec<ExtractInput>,
        config: &ExtractionConfig,
        options: &ExtractOptions,
    ) -> Result<ExtractionResult> {
        let config = self.call_config(options, config)?;
        #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
        let result = {
            let (engine, config) = (self.clone(), config.into_owned());
            let work = async move {
                Box::pin(seams::scope_progress(
                    Arc::clone(&engine.inner.progress),
                    None,
                    extract_impl::extract_batch(&engine.inner, inputs, &config),
                ))
                .await
            };
            #[cfg(test)]
            let work = inherit_test_task_locals(work);
            #[cfg(feature = "liter-llm")]
            let work = crate::llm::transport::inherit(work);
            let work = crate::core::extractor::inherit_slot(work);
            crate::core::runtime::run_on_large_stack(work).await?
        };

        #[cfg(all(feature = "tokio-runtime", target_arch = "wasm32"))]
        let result = seams::scope_progress(
            Arc::clone(&self.inner.progress),
            None,
            extract_impl::extract_batch(&self.inner, inputs, &config),
        )
        .await;

        #[cfg(not(feature = "tokio-runtime"))]
        let result = extract_impl::extract_batch(&self.inner, inputs, &config).await;

        result
    }

    /// Extract a batch and hand each input's output to `on_item` as soon as it finishes.
    ///
    /// Peak memory is bounded by the items in flight rather than the whole batch. Outputs
    /// arrive in completion order; `metadata.source.index` on each result and `index` on each
    /// error identify the input. The batch cache for bytes inputs is not consulted; local path inputs
    /// are cached as in [`Engine::extract`]. Shared-URL inputs are fetched in
    /// windows and delivered a window at a time, so a URL can wait for the others in its window.
    /// A config that follows document URLs recursively extracts in windows of 16 inputs and
    /// delivers each window as one combined output; URLs a window discovers are indexed after
    /// the original inputs. One `options.cancel` token cancels every input of the batch.
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    pub async fn extract_batch_streaming(
        &self,
        inputs: Vec<ExtractInput>,
        config: &ExtractionConfig,
        on_item: impl FnMut(ExtractionResult) + Send + 'static,
        options: &ExtractOptions,
    ) -> Result<()> {
        let (engine, config) = (self.clone(), self.call_config(options, config)?.into_owned());
        let on_item: Box<extract_impl::BatchItemSink> = Box::new(on_item);
        let work = async move {
            Box::pin(seams::scope_progress(
                Arc::clone(&engine.inner.progress),
                None,
                extract_impl::extract_batch_streaming(&engine.inner, inputs, &config, on_item),
            ))
            .await
        };
        #[cfg(test)]
        let work = inherit_test_task_locals(work);
        #[cfg(feature = "liter-llm")]
        let work = crate::llm::transport::inherit(work);
        let work = crate::core::extractor::inherit_slot(work);
        crate::core::runtime::run_on_large_stack(work).await?
    }

    /// The [`CacheBackend`] seam (default: [`DiskCache`]).
    pub fn cache_backend(&self) -> &Arc<dyn CacheBackend> {
        &self.inner.cache
    }

    /// The injected [`ProgressSink`] seam (default: [`NoopProgressSink`]).
    pub fn progress_sink(&self) -> &Arc<dyn ProgressSink> {
        &self.inner.progress
    }

    /// The injected [`LlmClient`] seam, `None` when the engine uses the in-core default.
    #[cfg(all(feature = "liter-llm", not(target_arch = "wasm32")))]
    pub fn llm_client(&self) -> Option<&Arc<dyn LlmClient>> {
        self.inner.llm_client.as_ref()
    }
}

/// Builder for [`Engine`].
///
/// [`build`](EngineBuilder::build) fills an unset cache with [`DiskCache`] and an unset progress
/// sink with [`NoopProgressSink`]. An unset LLM client means `engine::seams::LiterLlmClient`.
#[derive(Default)]
pub struct EngineBuilder {
    cache: Option<Arc<dyn CacheBackend>>,
    progress: Option<Arc<dyn ProgressSink>>,
    default_max_threads: Option<usize>,
    plugins: Option<Arc<PluginSet>>,
    /// A builder method has put a plugin into `plugins`, so another set would lose it.
    holds_builder_plugin: bool,
    #[cfg(all(feature = "liter-llm", not(target_arch = "wasm32")))]
    llm_client: Option<Arc<dyn LlmClient>>,
}

impl EngineBuilder {
    /// Inject a [`CacheBackend`], overriding the [`DiskCache`] default. It serves bytes and local
    /// path inputs; [`seams::NoopCache`] turns the content cache off for both.
    #[must_use]
    pub fn with_cache_backend(mut self, cache: Arc<dyn CacheBackend>) -> Self {
        self.cache = Some(cache);
        self
    }

    /// Inject a [`ProgressSink`], overriding the [`NoopProgressSink`] default.
    #[must_use]
    pub fn with_progress_sink(mut self, progress: Arc<dyn ProgressSink>) -> Self {
        self.progress = Some(progress);
        self
    }

    /// Extract with `plugins` instead of the default set. See [`PluginSet`] for what a set owns.
    ///
    /// This replaces the set of the builder, so call it before
    /// [`EngineBuilder::with_ocr_backend`] and [`EngineBuilder::with_post_processor`].
    ///
    /// # Errors
    ///
    /// Returns a validation error after either of those two, because `plugins` does not hold what
    /// they put into the set of the builder.
    #[cfg_attr(alef, alef(skip))]
    pub fn with_plugins(mut self, plugins: Arc<PluginSet>) -> Result<Self> {
        if self.holds_builder_plugin {
            return Err(crate::XbergError::validation(
                "call EngineBuilder::with_plugins before with_ocr_backend and with_post_processor".to_string(),
            ));
        }
        self.plugins = Some(plugins);
        Ok(self)
    }

    /// Put `backend` into the set of this engine, replacing an OCR backend of the same name, a
    /// built-in one included.
    ///
    /// Without [`EngineBuilder::with_plugins`] the engine gets a new [`PluginSet`], so no other
    /// engine sees the backend. With it, the given set is changed, for every engine that holds it.
    /// A configuration selects the backend by its name in `OcrConfig::backend`.
    ///
    /// # Errors
    ///
    /// Returns the error of [`PluginSet::new`] or [`PluginSet::replace_ocr_backend`].
    #[cfg_attr(alef, alef(skip))]
    pub fn with_ocr_backend(mut self, backend: Arc<dyn OcrBackend>) -> Result<Self> {
        self.own_plugins()?.replace_ocr_backend(backend)?;
        Ok(self)
    }

    /// Put `processor` into the set of this engine, replacing a processor of the same name.
    ///
    /// Without [`EngineBuilder::with_plugins`] the engine gets a new [`PluginSet`], so no other
    /// engine sees the processor. With it, the given set is changed, for every engine that holds it.
    ///
    /// # Errors
    ///
    /// Returns the error of [`PluginSet::new`] or [`PluginSet::replace_post_processor`].
    #[cfg_attr(alef, alef(skip))]
    pub fn with_post_processor(mut self, processor: Arc<dyn PostProcessor>) -> Result<Self> {
        self.own_plugins()?.replace_post_processor(processor)?;
        Ok(self)
    }

    /// The set of this builder, a new one when none was given, for a caller that puts a plugin
    /// into it.
    fn own_plugins(&mut self) -> Result<&PluginSet> {
        let plugins = match self.plugins.take() {
            Some(plugins) => plugins,
            None => Arc::new(PluginSet::new()?),
        };
        self.holds_builder_plugin = true;
        Ok(self.plugins.insert(plugins))
    }

    /// The thread budget of every call of this engine whose [`ExtractOptions::max_threads`] is
    /// unset. It wins over the configuration and, like the per-call option, sizes fan-out only.
    /// Zero fails those calls with a validation error.
    #[cfg_attr(alef, alef(skip))]
    #[must_use]
    pub fn with_default_max_threads(mut self, max_threads: usize) -> Self {
        self.default_max_threads = Some(max_threads);
        self
    }

    /// Size the runtime through [`configure_runtime`](crate::configure_runtime).
    ///
    /// The sizing is process-wide, not a property of this engine: every engine in the process
    /// shares it.
    ///
    /// # Errors
    ///
    /// Returns the error of [`configure_runtime`](crate::configure_runtime).
    #[cfg_attr(alef, alef(skip))]
    pub fn with_concurrency(self, concurrency: ConcurrencyConfig) -> Result<Self> {
        crate::core::config::concurrency::configure_runtime(&concurrency)?;
        Ok(self)
    }

    /// Inject an [`LlmClient`] that carries the LLM requests of this engine's extractions.
    ///
    /// The client is scoped to each extraction call, including the tasks the engine spawns for it.
    /// A public function such as `embed_texts` that runs during an extraction, from a plugin for
    /// instance, uses it too. The same function uses the default client when it is called outside
    /// an extraction or from inside the injected client.
    /// [`crate::llm::structured::complete_with_json_schema`] and
    /// [`crate::llm::text_completion::complete_text`] always use the default client. A task that a
    /// plugin spawns itself starts outside the extraction. The [`doctor`](crate::doctor()) probe of
    /// the VLM OCR backend checks the configuration against the default client and sends no request.
    ///
    /// The client is not part of any cache key: a host that reroutes requests sets
    /// [`ExtractionConfig::cache_namespace`].
    #[cfg(all(feature = "liter-llm", not(target_arch = "wasm32")))]
    #[must_use]
    pub fn with_llm_client(mut self, client: Arc<dyn LlmClient>) -> Self {
        self.llm_client = Some(client);
        self
    }

    /// Finalize the builder into an [`Engine`].
    #[must_use]
    pub fn build(self) -> Engine {
        let inner = EngineInner {
            #[cfg(all(feature = "url-ingestion", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            crawl: parking_lot::Mutex::new(None),
            cache: self.cache.unwrap_or_else(|| Arc::new(DiskCache::new())),
            progress: self.progress.unwrap_or_else(|| Arc::new(NoopProgressSink)),
            default_max_threads: self.default_max_threads,
            plugins: self.plugins.unwrap_or_else(|| Arc::clone(default_plugin_set())),
            #[cfg(all(feature = "liter-llm", not(target_arch = "wasm32")))]
            llm_client: self.llm_client,
        };
        Engine { inner: Arc::new(inner) }
    }
}

/// Carries test-only task-locals scoped around an engine call across the hop to the large-stack runtime.
#[cfg(all(test, feature = "tokio-runtime", not(target_arch = "wasm32")))]
fn inherit_test_task_locals<F>(
    future: F,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = F::Output> + Send + 'static>>
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    // Boxed at each step: unoptimized builds otherwise stack the wrappers' states by value on the test thread.
    let future: std::pin::Pin<Box<dyn std::future::Future<Output = F::Output> + Send>> = Box::pin(future);
    #[cfg(all(feature = "pdf", feature = "layout-detection"))]
    let future = Box::pin(crate::extractors::pdf::inherit_test_selected_page_detections(future));
    // The external-redaction scope never crosses a spawn in production; tests that scope it around a layout call do.
    #[cfg(feature = "redaction")]
    let future = {
        let request = crate::text::redaction::external::current_external_redaction();
        Box::pin(async move {
            match request {
                Some(request) => crate::text::redaction::external::scope_external_redaction(request, future).await,
                None => future.await,
            }
        })
    };
    future
}

#[cfg(all(
    test,
    feature = "pdf",
    feature = "ocr",
    feature = "tokio-runtime",
    feature = "bundle-tessdata-eng",
    not(target_arch = "wasm32")
))]
mod time_limit_tests;

#[cfg(all(test, feature = "tokio-runtime", not(target_arch = "wasm32")))]
mod plugin_set_tests;

#[cfg(all(test, feature = "tokio-runtime"))]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use super::*;
    use crate::types::ExtractedDocument;
    use seams::{CacheKey, ProgressEvent};

    #[test]
    fn cached_result_round_trips_image_bytes_without_json_array_bloat() {
        use base64::Engine as _;

        let data = bytes::Bytes::from(vec![0xAB_u8; 4096]);
        let result = ExtractionResult::single(ExtractedDocument {
            content: "with image".to_string(),
            images: vec![crate::types::ExtractedImage {
                data: data.clone(),
                format: "png".into(),
                ..Default::default()
            }],
            ..Default::default()
        });

        let encoded = extract_impl::encode_cached_result(&result).unwrap();
        let json = serde_json::to_vec(&result).unwrap();
        assert!(encoded.len() < 5_000, "msgpack payload was {} bytes", encoded.len());
        assert!(
            encoded.windows(data.len()).any(|window| window == data.as_ref()),
            "msgpack must hold the image bytes unencoded"
        );
        let json: serde_json::Value = serde_json::from_slice(&json).unwrap();
        assert_eq!(
            json["results"][0]["images"][0]["data"],
            base64::engine::general_purpose::STANDARD.encode(&data)
        );

        let decoded = extract_impl::decode_cached_result(&encoded).unwrap();
        assert_eq!(decoded.results[0].content, "with image");
        assert_eq!(decoded.results[0].images[0].data, data);
    }

    #[test]
    fn cached_result_drops_cell_annotations_that_do_not_fit_their_table() {
        use crate::rendering::table_math::test_support::superscript_table;

        let tables = || vec![Arc::new(superscript_table(1)), Arc::new(superscript_table(0))];
        let nested = || ExtractedDocument {
            tables: tables(),
            ..Default::default()
        };
        let cached = ExtractionResult::single(ExtractedDocument {
            tables: tables(),
            pages: vec![crate::types::PageContent {
                page_number: 1,
                content: String::new(),
                tables: tables(),
                image_indices: Vec::new(),
                image_preprocessing: None,
                hierarchy: None,
                is_blank: None,
                layout_regions: Vec::new(),
                speaker_notes: None,
                section_name: None,
                sheet_name: None,
                ocr_confidence: None,
                native_content: None,
                geometry: None,
                viewports: Vec::new(),
            }],
            images: vec![crate::types::ExtractedImage {
                format: "png".into(),
                ocr_result: Some(Box::new(nested())),
                ..Default::default()
            }],
            children: vec![crate::types::ArchiveEntry {
                path: "a.txt".to_string(),
                mime_type: "text/plain".to_string(),
                result: Box::new(nested()),
            }],
            ..Default::default()
        });

        let encoded = extract_impl::encode_cached_result(&cached).unwrap();
        let decoded = extract_impl::decode_cached_result(&encoded).unwrap();

        let result = &decoded.results[0];
        let image_result = result.images[0].ocr_result.as_ref().unwrap();
        let child_result = &result.children.as_slice()[0].result;
        for tables in [
            &result.tables,
            &result.pages[0].tables,
            &image_result.tables,
            &child_result.tables,
        ] {
            assert_eq!(tables[0].cell_annotations, Vec::new());
            assert_eq!(tables[1].cell_annotations, superscript_table(0).cell_annotations);
        }
    }

    #[test]
    fn json_encoded_cache_entry_is_a_decode_miss() {
        let json = serde_json::to_vec(&ExtractionResult::single(ExtractedDocument::default())).unwrap();
        assert!(extract_impl::decode_cached_result(&json).is_err());
    }

    const DISK_CACHE_CHILD_ROOT: &str = "XBERG_ENGINE_DISK_CACHE_CHILD";

    #[test]
    fn the_default_engine_writes_a_disk_entry_only_when_asked() {
        let module = module_path!().split_once("::").expect("crate module prefix").1;
        let child = format!("{module}::the_default_engine_writes_a_disk_entry_only_when_asked_child");
        let root = tempfile::tempdir().unwrap();
        crate::utils::test_support::run_child_test(&child, DISK_CACHE_CHILD_ROOT, root.path(), |command| {
            command.env("XBERG_CACHE_DIR", root.path());
        });
    }

    #[tokio::test]
    #[ignore = "run in an isolated subprocess by the engine disk-cache test"]
    async fn the_default_engine_writes_a_disk_entry_only_when_asked_child() {
        let Some(root) = crate::utils::test_support::child_test_root(DISK_CACHE_CHILD_ROOT) else {
            return;
        };
        let engine = Engine::new_default();
        let extraction = root.join("extraction");

        engine
            .extract(
                text_input("kept in memory"),
                &ExtractionConfig::default(),
                &Default::default(),
            )
            .await
            .unwrap();
        assert!(!extraction.exists(), "a default request writes nothing");

        let config = ExtractionConfig {
            use_cache: true,
            ..Default::default()
        };
        let entries = || -> Vec<String> {
            std::fs::read_dir(&extraction)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .filter(|name| name.ends_with(".msgpack"))
                .collect()
        };
        engine
            .extract(text_input("written to disk"), &config, &Default::default())
            .await
            .unwrap();

        let written = entries();
        assert_eq!(written.len(), 1, "{written:?}");
        let tag = crate::cache::cache_version_tag();
        assert!(written[0].starts_with(&format!("{tag}-")), "{written:?}");

        let path = root.join("document.txt");
        std::fs::write(&path, "read from a path").unwrap();
        engine
            .extract(
                ExtractInput::from_uri(path.to_string_lossy()),
                &config,
                &Default::default(),
            )
            .await
            .unwrap();
        assert_eq!(entries().len(), 2, "a path input writes its own entry");
    }

    /// A [`ProgressSink`] that records the stage of every emitted event, in order.
    #[derive(Default)]
    struct RecordingProgressSink {
        stages: Mutex<Vec<String>>,
    }

    impl RecordingProgressSink {
        fn take(&self) -> Vec<String> {
            std::mem::take(&mut *self.stages.lock().expect("recording sink mutex poisoned"))
        }
    }

    impl ProgressSink for RecordingProgressSink {
        fn emit(&self, event: ProgressEvent) {
            self.stages
                .lock()
                .expect("recording sink mutex poisoned")
                .push(event.stage);
        }
    }

    /// A [`ProgressSink`] that records the thread each event is emitted on.
    #[derive(Default)]
    struct ThreadRecordingSink {
        threads: Mutex<Vec<std::thread::ThreadId>>,
    }

    impl ProgressSink for ThreadRecordingSink {
        fn emit(&self, _event: ProgressEvent) {
            self.threads
                .lock()
                .expect("thread sink mutex poisoned")
                .push(std::thread::current().id());
        }
    }

    fn text_input(text: &str) -> ExtractInput {
        ExtractInput::from_bytes(text.as_bytes().to_vec(), "text/plain", None)
    }

    fn cancelled_token() -> crate::cancellation::CancellationToken {
        let token = crate::cancellation::CancellationToken::new();
        token.cancel();
        token
    }

    #[tokio::test]
    async fn cancelling_the_options_token_fails_a_single_extraction_with_cancelled() {
        let options = ExtractOptions::new().with_cancel(cancelled_token());

        let error = Engine::new_default()
            .extract(text_input("hello"), &ExtractionConfig::default(), &options)
            .await
            .unwrap_err();

        assert!(matches!(error, crate::XbergError::Cancelled), "got {error:?}");
    }

    #[tokio::test]
    async fn one_options_token_cancels_every_input_of_a_batch() {
        let options = ExtractOptions::new().with_cancel(cancelled_token());
        let inputs = vec![text_input("one"), text_input("two"), text_input("three")];

        let output = Engine::new_default()
            .extract_batch(inputs, &ExtractionConfig::default(), &options)
            .await;

        let (results, errors) = match output {
            Ok(output) => (output.results.len(), output.errors),
            Err(crate::XbergError::Cancelled) => return,
            Err(other) => panic!("unexpected error {other:?}"),
        };
        assert_eq!(results, 0, "no input of a cancelled batch may succeed");
        assert_eq!(errors.len(), 3);
        assert!(errors.iter().all(|item| item.error_type == "cancelled"), "{errors:?}");
    }

    #[tokio::test]
    async fn options_token_takes_precedence_over_a_config_token() {
        let config = ExtractionConfig {
            runtime: crate::core::config::ExtractionRuntime::with_token(cancelled_token()),
            ..Default::default()
        };
        let options = ExtractOptions::new().with_cancel(crate::cancellation::CancellationToken::new());

        let output = Engine::new_default()
            .extract(text_input("hello"), &config, &options)
            .await
            .expect("a live options token must replace the cancelled config token");

        assert_eq!(output.results[0].content, "hello\n");
    }

    #[tokio::test]
    async fn a_config_token_still_cancels_when_no_options_token_is_given() {
        let config = ExtractionConfig {
            runtime: crate::core::config::ExtractionRuntime::with_token(cancelled_token()),
            ..Default::default()
        };

        let error = Engine::new_default()
            .extract(text_input("hello"), &config, &Default::default())
            .await
            .unwrap_err();

        assert!(matches!(error, crate::XbergError::Cancelled), "got {error:?}");
    }

    #[test]
    fn a_new_engine_resolves_the_registries_of_the_free_functions() {
        let engine = Engine::new_default();
        let plugins = engine.plugins();

        assert!(Arc::ptr_eq(plugins, default_plugin_set()));
        assert!(Arc::ptr_eq(
            &plugins.ocr(),
            &crate::plugins::registry::get_ocr_backend_registry()
        ));
    }

    #[test]
    fn the_call_thread_budget_wins_over_the_engine_default_and_the_config() {
        let engine = Engine::builder().with_default_max_threads(3).build();
        let mut config = ExtractionConfig {
            runtime: crate::core::config::ExtractionRuntime {
                max_threads: Some(5),
                ..Default::default()
            },
            ..Default::default()
        };
        let option = ExtractOptions::new().with_max_threads(2);
        let none = ExtractOptions::new();

        assert_eq!(engine.call_config(&option, &config).unwrap().thread_budget(), 2);
        assert_eq!(engine.call_config(&none, &config).unwrap().thread_budget(), 3);
        assert_eq!(
            Engine::new_default()
                .call_config(&none, &config)
                .unwrap()
                .thread_budget(),
            5
        );
        assert_eq!(
            config.runtime.max_threads,
            Some(5),
            "the caller's config is not modified"
        );

        config.runtime.max_threads = Some(7);
        let inherited = Engine::new_default().call_config(&none, &config).unwrap();
        assert_eq!(
            inherited.thread_budget(),
            7,
            "a nested call keeps the budget it was given"
        );
    }

    #[tokio::test]
    async fn every_entry_point_rejects_a_zero_thread_budget() {
        let engine = Engine::new_default();
        let config = ExtractionConfig::default();
        let options = ExtractOptions::new().with_max_threads(0);
        let expect_rejected = |error: crate::XbergError| {
            assert!(error.to_string().contains("max_threads must be at least 1"), "{error}");
        };

        expect_rejected(
            engine
                .extract(text_input("hello"), &config, &options)
                .await
                .unwrap_err(),
        );
        expect_rejected(
            engine
                .extract_batch(vec![text_input("hello")], &config, &options)
                .await
                .unwrap_err(),
        );
        #[cfg(not(target_arch = "wasm32"))]
        expect_rejected(
            engine
                .extract_batch_streaming(vec![text_input("hello")], &config, |_| {}, &options)
                .await
                .unwrap_err(),
        );
        #[cfg(all(feature = "pdf", feature = "layout-detection"))]
        {
            expect_rejected(
                engine
                    .extract_with_layout_pages(text_input("hello"), &config, vec![1], &options)
                    .await
                    .unwrap_err(),
            );
            expect_rejected(
                engine
                    .extract_with_layout_region_text(text_input("hello"), &config, vec![1], &options)
                    .await
                    .unwrap_err(),
            );
        }
        #[cfg(feature = "redaction")]
        expect_rejected(
            engine
                .extract_with_external_redaction(
                    text_input("hello"),
                    &config,
                    Vec::new(),
                    crate::core::config::RedactionOffsetEncoding::Utf8Bytes,
                    None,
                    &options,
                )
                .await
                .unwrap_err(),
        );
        let by_default = Engine::builder().with_default_max_threads(0).build();
        expect_rejected(
            by_default
                .extract(text_input("hello"), &config, &Default::default())
                .await
                .unwrap_err(),
        );
    }

    #[tokio::test]
    async fn extract_without_options_is_never_cancelled() {
        let engine = Engine::new_default();
        let config = ExtractionConfig::default();

        let single = engine
            .extract(text_input("hello"), &config, &Default::default())
            .await
            .unwrap();
        let batch = engine
            .extract_batch(vec![text_input("hello")], &config, &Default::default())
            .await
            .unwrap();

        assert_eq!(single.results[0].content, "hello\n");
        assert!(batch.errors.is_empty());
        assert!(
            config.runtime.cancel_token.is_none(),
            "the caller's config must not gain a token"
        );
    }

    #[tokio::test]
    async fn a_cancelled_token_is_not_reused_by_the_next_call() {
        let engine = Engine::new_default();
        let config = ExtractionConfig::default();
        let options = ExtractOptions::new().with_cancel(cancelled_token());

        engine
            .extract(text_input("hello"), &config, &options)
            .await
            .unwrap_err();
        let next = engine
            .extract(text_input("hello"), &config, &ExtractOptions::new())
            .await
            .expect("a call without a token must not inherit the earlier cancellation");

        assert_eq!(next.results[0].content, "hello\n");
        assert!(
            config.runtime.cancel_token.is_none(),
            "the engine must not leave a token on the caller's config"
        );
    }

    // A current-thread runtime stands in for an FFI host thread: every await runs on the caller's own stack.
    // Reverting `Engine::extract` to call `extract_on_current_stack` directly makes the first assertion fail.
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[test]
    fn extract_and_batch_run_on_the_large_stack_runtime_not_the_callers_thread() {
        let caller = std::thread::current().id();
        let sink = Arc::new(ThreadRecordingSink::default());
        let engine = Engine::builder().with_progress_sink(sink.clone()).build();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let input = || ExtractInput::from_bytes(b"hello stack".to_vec(), "text/plain", None);

        runtime
            .block_on(engine.extract(input(), &ExtractionConfig::default(), &Default::default()))
            .unwrap();
        let single = std::mem::take(&mut *sink.threads.lock().unwrap());
        assert!(!single.is_empty(), "extract emitted no progress events");
        assert!(
            single.iter().all(|thread| *thread != caller),
            "extract polled on the caller's thread"
        );

        runtime
            .block_on(engine.extract_batch(vec![input()], &ExtractionConfig::default(), &Default::default()))
            .unwrap();
        let batch = std::mem::take(&mut *sink.threads.lock().unwrap());
        assert!(!batch.is_empty(), "extract_batch emitted no progress events");
        assert!(
            batch.iter().all(|thread| *thread != caller),
            "extract_batch polled on the caller's thread"
        );

        runtime
            .block_on(engine.extract_on_current_stack(input(), &ExtractionConfig::default()))
            .unwrap();
        let direct = sink.threads.lock().unwrap().clone();
        assert!(
            direct.iter().all(|thread| *thread == caller),
            "the on-current-stack variant must stay on the caller's thread"
        );
    }

    // Revert line: change `Engine::extract` back to
    // `extract_impl::extract(input, config).await` (dropping `&self.inner`) to make
    // this test fail — `RecordingProgressSink::emit` is then never called and
    // `stages` stays empty. ~keep
    #[tokio::test]
    async fn should_emit_start_then_complete_progress_events_for_a_successful_bytes_extraction() {
        let sink = Arc::new(RecordingProgressSink::default());
        let engine = Engine::builder().with_progress_sink(sink.clone()).build();

        let output = engine
            .extract(
                ExtractInput::from_bytes(b"hello progress".to_vec(), "text/plain", None),
                &ExtractionConfig::default(),
                &Default::default(),
            )
            .await
            .unwrap();

        assert_eq!(output.results.len(), 1);
        assert_eq!(
            *sink.stages.lock().expect("recording sink mutex poisoned"),
            vec!["extract_start".to_string(), "extract_complete".to_string()],
            "expected exactly a start event followed by a complete event, in that order"
        );
    }

    #[tokio::test]
    async fn should_emit_start_then_error_progress_events_for_a_failed_extraction() {
        let sink = Arc::new(RecordingProgressSink::default());
        let engine = Engine::builder().with_progress_sink(sink.clone()).build();

        let error = engine
            .extract(
                ExtractInput::from_uri("s3://bucket/file.txt"),
                &ExtractionConfig::default(),
                &Default::default(),
            )
            .await
            .unwrap_err();

        assert!(error.to_string().contains("unsupported URI scheme"));
        assert_eq!(
            *sink.stages.lock().expect("recording sink mutex poisoned"),
            vec!["extract_start".to_string(), "extract_error".to_string()],
            "expected exactly a start event followed by an error event, in that order"
        );
    }

    /// Caching on, in a set of its own: a plugin another test registers in the default set turns
    /// the default set's caching off.
    fn caching_config() -> ExtractionConfig {
        with_own_plugins(ExtractionConfig {
            use_cache: true,
            ..Default::default()
        })
    }

    fn with_own_plugins(config: ExtractionConfig) -> ExtractionConfig {
        config.with_plugin_set(Arc::new(PluginSet::cached_for_test()))
    }

    /// A [`CacheBackend`] that always serves one fixed payload and counts lookups,
    /// so a test can prove a hit was actually consulted (not just that the result
    /// happens to match).
    struct StubCacheBackend {
        cached_payload: Vec<u8>,
        gets: AtomicUsize,
        puts: AtomicUsize,
    }

    #[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
    #[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
    impl CacheBackend for StubCacheBackend {
        async fn get(&self, _key: &CacheKey<'_>) -> crate::Result<Option<bytes::Bytes>> {
            self.gets.fetch_add(1, Ordering::SeqCst);
            Ok(Some(bytes::Bytes::from(self.cached_payload.clone())))
        }

        async fn put(&self, _key: &CacheKey<'_>, _value: Vec<u8>, _ttl: Option<Duration>) {
            self.puts.fetch_add(1, Ordering::SeqCst);
        }
    }

    // Revert line: change `content_cache_key` in `extract_impl.rs` to always
    // `return None;` to make this test fail — with no cache key, `extract` never
    // calls `inner.cache.get`, `gets` stays 0, and the real (uncached) extraction
    // result ("this is not the cached content") is returned instead.
    #[tokio::test]
    async fn should_return_cached_result_and_skip_extraction_on_cache_hit() {
        let cached_result = ExtractionResult::single(ExtractedDocument {
            content: "CACHED-RESULT-NOT-REEXTRACTED".to_string(),
            ..Default::default()
        });
        let cache = Arc::new(StubCacheBackend {
            cached_payload: extract_impl::encode_cached_result(&cached_result).unwrap(),
            gets: AtomicUsize::new(0),
            puts: AtomicUsize::new(0),
        });
        let engine = Engine::builder().with_cache_backend(cache.clone()).build();

        let output = engine
            .extract(
                ExtractInput::from_bytes(b"this is not the cached content".to_vec(), "text/plain", None),
                &caching_config(),
                &Default::default(),
            )
            .await
            .unwrap();

        assert_eq!(output.results.len(), 1);
        assert_eq!(output.results[0].content, "CACHED-RESULT-NOT-REEXTRACTED");
        assert_eq!(
            cache.gets.load(Ordering::SeqCst),
            1,
            "the cache backend must be consulted exactly once"
        );
        assert_eq!(
            cache.puts.load(Ordering::SeqCst),
            0,
            "a hit must not also write back to the cache"
        );
    }

    /// A [`CacheBackend`] backed by a real `HashMap`, so hit/miss behavior reflects
    /// actual key derivation (content hash + config) rather than a scripted response.
    #[derive(Default)]
    struct InMemoryCacheBackend {
        store: Mutex<std::collections::HashMap<String, Vec<u8>>>,
        gets: AtomicUsize,
        puts: AtomicUsize,
        ttls: Mutex<Vec<Option<Duration>>>,
    }

    #[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
    #[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
    impl CacheBackend for InMemoryCacheBackend {
        async fn get(&self, key: &CacheKey<'_>) -> crate::Result<Option<bytes::Bytes>> {
            self.gets.fetch_add(1, Ordering::SeqCst);
            Ok(self
                .store
                .lock()
                .expect("in-memory cache mutex poisoned")
                .get(key.digest)
                .cloned()
                .map(bytes::Bytes::from))
        }

        async fn put(&self, key: &CacheKey<'_>, value: Vec<u8>, ttl: Option<Duration>) {
            self.puts.fetch_add(1, Ordering::SeqCst);
            self.ttls.lock().expect("in-memory cache mutex poisoned").push(ttl);
            self.store
                .lock()
                .expect("in-memory cache mutex poisoned")
                .insert(key.digest.to_string(), value);
        }
    }

    /// A [`CacheBackend`] whose reads always fail, counting lookups and writes.
    struct FailingCacheBackend {
        gets: AtomicUsize,
        puts: AtomicUsize,
    }

    #[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
    #[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
    impl CacheBackend for FailingCacheBackend {
        async fn get(&self, _key: &CacheKey<'_>) -> crate::Result<Option<bytes::Bytes>> {
            self.gets.fetch_add(1, Ordering::SeqCst);
            Err(crate::XbergError::Other("cache backend unreachable".to_string()))
        }

        async fn put(&self, _key: &CacheKey<'_>, _value: Vec<u8>, _ttl: Option<Duration>) {
            self.puts.fetch_add(1, Ordering::SeqCst);
        }
    }

    // Revert line: in `CacheBackend::get_or_miss`, return the error instead of mapping
    // `Err` to `None` (e.g. `?` through a `Result`) and these tests fail.
    #[tokio::test]
    async fn should_treat_cache_read_error_as_miss_and_still_extract() {
        let cache = Arc::new(FailingCacheBackend {
            gets: AtomicUsize::new(0),
            puts: AtomicUsize::new(0),
        });
        let engine = Engine::builder().with_cache_backend(cache.clone()).build();
        let input = ExtractInput::from_bytes(b"fresh content".to_vec(), "text/plain", None);

        let output = engine
            .extract(input, &caching_config(), &Default::default())
            .await
            .unwrap();

        assert_eq!(output.results.len(), 1);
        assert!(output.results[0].content.contains("fresh content"));
        assert_eq!(
            cache.gets.load(Ordering::SeqCst),
            1,
            "the failing backend must be consulted"
        );
        assert_eq!(
            cache.puts.load(Ordering::SeqCst),
            1,
            "the fresh result is still written back"
        );
    }

    #[tokio::test]
    async fn should_treat_cache_read_error_as_miss_in_batch_extraction() {
        let cache = Arc::new(FailingCacheBackend {
            gets: AtomicUsize::new(0),
            puts: AtomicUsize::new(0),
        });
        let engine = Engine::builder().with_cache_backend(cache.clone()).build();
        let inputs = vec![ExtractInput::from_bytes(b"batch content".to_vec(), "text/plain", None)];

        let output = engine
            .extract_batch(inputs, &caching_config(), &Default::default())
            .await
            .unwrap();

        assert_eq!(output.results.len(), 1);
        assert!(output.results[0].content.contains("batch content"));
        assert!(cache.gets.load(Ordering::SeqCst) >= 1);
    }

    // The current key derivation minus only the cache version tag, so that dropping the tag from
    // `content_cache_key` makes the seeded entries hit. ~keep
    fn legacy_item_key(input: &ExtractInput, config: &ExtractionConfig) -> String {
        let bytes = input.bytes.as_deref().unwrap();
        let mut hash = blake3::Hasher::new();
        hash.update(b"xberg-engine-extract-v3");
        hash.update(&(bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
        hash.update(input.filename.as_deref().unwrap_or_default().as_bytes());
        hash.update(b"\0");
        let fingerprint =
            crate::core::extractor::cache_key::config_fingerprint(config, input.mime_type.as_deref()).unwrap();
        hash.update(fingerprint.as_bytes());
        hash.finalize().to_hex().to_string()
    }

    fn legacy_batch_key(item: &str) -> String {
        let mut hash = blake3::Hasher::new();
        hash.update(b"xberg-engine-extract-batch-item-v1");
        hash.update(item.as_bytes());
        hash.finalize().to_hex().to_string()
    }

    #[tokio::test]
    async fn single_and_batch_extraction_ignore_pre_version_cache_entries_and_reuse_current_ones() {
        const TEXT: &str = "Current text from the source bytes.";
        const STALE: &str = "Legacy cached output that must be ignored.";

        let config = caching_config();
        let input = ExtractInput::from_bytes(TEXT.as_bytes().to_vec(), "text/plain", None);

        let legacy_single = legacy_item_key(&input, &config);
        let legacy_batch = legacy_batch_key(&legacy_single);
        let stale = extract_impl::encode_cached_result(&ExtractionResult::single(ExtractedDocument {
            content: STALE.to_owned(),
            ..Default::default()
        }))
        .unwrap();
        let cache = Arc::new(InMemoryCacheBackend::default());
        cache.store.lock().unwrap().extend([
            (legacy_single.clone(), stale.clone()),
            (legacy_batch.clone(), stale.clone()),
        ]);
        let engine = Engine::builder().with_cache_backend(cache.clone()).build();

        let single = engine
            .extract(input.clone(), &config, &Default::default())
            .await
            .unwrap();
        let batch = engine
            .extract_batch(vec![input.clone()], &config, &Default::default())
            .await
            .unwrap();
        assert_eq!(
            single.results[0].content.trim(),
            TEXT,
            "single misses pre-version entry"
        );
        assert_eq!(batch.results[0].content.trim(), TEXT, "batch misses pre-version entry");
        assert_eq!(cache.gets.load(Ordering::SeqCst), 2);
        assert_eq!(cache.puts.load(Ordering::SeqCst), 2);

        let warm_single = engine
            .extract(input.clone(), &config, &Default::default())
            .await
            .unwrap();
        let warm_batch = engine
            .extract_batch(vec![input], &config, &Default::default())
            .await
            .unwrap();
        assert_eq!(
            serde_json::to_value(warm_single).unwrap(),
            serde_json::to_value(single).unwrap()
        );
        assert_eq!(
            serde_json::to_value(warm_batch).unwrap(),
            serde_json::to_value(batch).unwrap()
        );
        assert_eq!(cache.gets.load(Ordering::SeqCst), 4);
        assert_eq!(cache.puts.load(Ordering::SeqCst), 2);
        let entries = cache.store.lock().unwrap();
        assert_eq!(entries.len(), 4);
        assert_eq!(entries.get(&legacy_single), Some(&stale));
        assert_eq!(entries.get(&legacy_batch), Some(&stale));
    }

    #[tokio::test]
    async fn an_injected_backend_serves_path_inputs_only_when_caching_is_on() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("document.txt");
        std::fs::write(&path, "served from the injected backend").unwrap();
        let input = || ExtractInput::from_uri(path.to_string_lossy());

        for batch in [false, true] {
            let cache = Arc::new(InMemoryCacheBackend::default());
            let sink = Arc::new(RecordingProgressSink::default());
            let engine = Engine::builder()
                .with_cache_backend(cache.clone())
                .with_progress_sink(sink.clone())
                .build();
            let run = |config: ExtractionConfig| {
                let engine = engine.clone();
                let input = input();
                async move {
                    let output = if batch {
                        engine.extract_batch(vec![input], &config, &Default::default()).await
                    } else {
                        engine.extract(input, &config, &Default::default()).await
                    }
                    .unwrap();
                    assert!(output.errors.is_empty(), "{:?}", output.errors);
                    output.results[0].content.trim().to_string()
                }
            };
            let calls = || (cache.gets.load(Ordering::SeqCst), cache.puts.load(Ordering::SeqCst));

            assert_eq!(
                run(ExtractionConfig::default()).await,
                "served from the injected backend"
            );
            assert_eq!(calls(), (0, 0), "batch: {batch}");
            assert_eq!(run(caching_config()).await, "served from the injected backend");
            assert_eq!(calls(), (1, 1), "batch: {batch}");
            sink.take();
            assert_eq!(run(caching_config()).await, "served from the injected backend");
            assert_eq!(calls(), (2, 1), "batch: {batch}");
            let stages = if batch {
                ["extract_batch_start", "extract_batch_complete"]
            } else {
                ["extract_start", "extract_complete"]
            };
            assert_eq!(sink.take(), stages, "a path hit reports completion");
        }
    }

    /// A [`CacheBackend`] whose writes stall, counting the ones that finish.
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    struct StallingCacheBackend {
        stall: Duration,
        puts: AtomicUsize,
    }

    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[async_trait::async_trait]
    impl CacheBackend for StallingCacheBackend {
        async fn get(&self, _key: &CacheKey<'_>) -> crate::Result<Option<bytes::Bytes>> {
            Ok(None)
        }

        async fn put(&self, _key: &CacheKey<'_>, _value: Vec<u8>, _ttl: Option<Duration>) {
            tokio::time::sleep(self.stall).await;
            self.puts.fetch_add(1, Ordering::SeqCst);
        }
    }

    // The stall outlasts the limit and its grace, which is also the batch item's timer. ~keep
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn a_stalled_cache_write_does_not_time_out_a_path_extraction() {
        const LIMIT_SECS: u64 = 3;
        const TEXT: &str = "finished before the backend stored it";
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("document.txt");
        std::fs::write(&path, TEXT).unwrap();
        let cache = Arc::new(StallingCacheBackend {
            stall: Duration::from_secs(LIMIT_SECS + 1) + crate::core::extractor::time_limit::PARTIAL_RESULT_GRACE,
            puts: AtomicUsize::new(0),
        });
        let engine = Engine::builder().with_cache_backend(cache.clone()).build();
        let config = ExtractionConfig {
            extraction_timeout_secs: LIMIT_SECS,
            ..caching_config()
        };
        let input = || ExtractInput::from_uri(path.to_string_lossy());

        let options = Default::default();
        let (single, batch) = tokio::join!(
            engine.extract(input(), &config, &options),
            engine.extract_batch(vec![input()], &config, &options),
        );

        for output in [single.unwrap(), batch.unwrap()] {
            assert!(output.errors.is_empty(), "{:?}", output.errors);
            assert_eq!(output.results[0].content.trim(), TEXT);
        }
        assert_eq!(cache.puts.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn single_and_batch_extraction_report_miss_hit_and_error_stages_in_order() {
        let sink = Arc::new(RecordingProgressSink::default());
        let engine = Engine::builder()
            .with_cache_backend(Arc::new(InMemoryCacheBackend::default()))
            .with_progress_sink(sink.clone())
            .build();
        let config = caching_config();

        for stage in ["extract_complete", "extract_cache_hit"] {
            engine
                .extract(text_input("single stages"), &config, &Default::default())
                .await
                .unwrap();
            assert_eq!(sink.take(), ["extract_start", stage]);
        }
        engine
            .extract(
                ExtractInput::from_uri("s3://bucket/file.txt"),
                &config,
                &Default::default(),
            )
            .await
            .unwrap_err();
        assert_eq!(sink.take(), ["extract_start", "extract_error"]);

        for stage in ["extract_batch_complete", "extract_batch_cache_hit"] {
            engine
                .extract_batch(vec![text_input("batch stages")], &config, &Default::default())
                .await
                .unwrap();
            assert_eq!(sink.take(), ["extract_batch_start", stage]);
        }
        let mut invalid = caching_config();
        invalid.url.document_url_pattern = Some("(".to_string());
        engine
            .extract_batch(vec![text_input("batch stages")], &invalid, &Default::default())
            .await
            .unwrap_err();
        assert_eq!(sink.take(), ["extract_batch_start", "extract_batch_error"]);
    }

    #[tokio::test]
    async fn should_reject_an_invalid_document_url_pattern_before_any_batch_item_starts() {
        let cache = Arc::new(InMemoryCacheBackend::default());
        let engine = Engine::builder().with_cache_backend(cache.clone()).build();
        let mut config = caching_config();
        config.url.document_url_pattern = Some("(".to_string());
        let inputs = [b"one".to_vec(), b"two".to_vec()]
            .map(|bytes| ExtractInput::from_bytes(bytes, "text/plain", None))
            .to_vec();

        let error = engine
            .extract_batch(inputs, &config, &Default::default())
            .await
            .expect_err("the pattern must be rejected");

        assert!(
            matches!(error, crate::XbergError::Validation { ref message, .. }
                if message.starts_with("invalid document_url_pattern regex: ")),
            "{error}"
        );
        assert_eq!(cache.gets.load(Ordering::SeqCst), 0);
    }

    // Revert line: remove the `backend.put(...)` call in
    // `extract_impl::publish_result` to make this test fail -- `puts` stays 0 after the first
    // (miss) extraction, and the second identical extract also misses (still 0 entries
    // in the store), so `puts` never reaches 1 either. ~keep
    #[tokio::test]
    async fn should_populate_cache_on_miss_and_skip_reextraction_on_identical_second_call() {
        let cache = Arc::new(InMemoryCacheBackend::default());
        let engine = Engine::builder().with_cache_backend(cache.clone()).build();
        let config = caching_config();
        let bytes = b"identical bytes for cache".to_vec();

        let first = engine
            .extract(
                ExtractInput::from_bytes(bytes.clone(), "text/plain", None),
                &config,
                &Default::default(),
            )
            .await
            .unwrap();

        assert_eq!(
            cache.gets.load(Ordering::SeqCst),
            1,
            "the first extract must consult the cache exactly once (a miss)"
        );
        assert_eq!(
            cache.puts.load(Ordering::SeqCst),
            1,
            "a successful cache-miss extraction must populate the cache exactly once"
        );

        let second = engine
            .extract(
                ExtractInput::from_bytes(bytes, "text/plain", None),
                &config,
                &Default::default(),
            )
            .await
            .unwrap();

        assert_eq!(
            cache.gets.load(Ordering::SeqCst),
            2,
            "the second identical extract must also consult the cache"
        );
        assert_eq!(
            cache.puts.load(Ordering::SeqCst),
            1,
            "a cache hit must short-circuit extraction and must not write back to the cache again"
        );
        assert_eq!(
            first.results[0].content, second.results[0].content,
            "the cache-hit result must equal the originally-extracted content"
        );
    }

    // Revert line: change `content_cache_key` in `extract_impl.rs` to drop
    // the config fingerprint from the hash to make this test fail -- both configs would then
    // derive the same key, the second extract would hit the first extract's cache
    // entry, and `puts` would stay at 1 instead of reaching 2.
    #[tokio::test]
    async fn should_miss_cache_when_extraction_config_changes_for_identical_bytes() {
        let cache = Arc::new(InMemoryCacheBackend::default());
        let engine = Engine::builder().with_cache_backend(cache.clone()).build();
        let bytes = b"same bytes different config".to_vec();

        let config_a = caching_config();
        engine
            .extract(
                ExtractInput::from_bytes(bytes.clone(), "text/plain", None),
                &config_a,
                &Default::default(),
            )
            .await
            .unwrap();

        let config_b = with_own_plugins(ExtractionConfig {
            use_cache: true,
            enable_quality_processing: !config_a.enable_quality_processing,
            ..Default::default()
        });
        engine
            .extract(
                ExtractInput::from_bytes(bytes, "text/plain", None),
                &config_b,
                &Default::default(),
            )
            .await
            .unwrap();

        assert_eq!(
            cache.gets.load(Ordering::SeqCst),
            2,
            "both extracts must consult the cache once each"
        );
        assert_eq!(
            cache.puts.load(Ordering::SeqCst),
            2,
            "a config change must derive a different cache key, forcing a second miss and a second write"
        );
    }

    #[tokio::test]
    async fn two_in_memory_tessdata_models_do_not_share_a_cache_entry() {
        let cache = Arc::new(InMemoryCacheBackend::default());
        let engine = Engine::builder().with_cache_backend(cache.clone()).build();
        let config = |model: &'static [u8]| {
            with_own_plugins(ExtractionConfig {
                use_cache: true,
                ocr: Some(crate::OcrConfig {
                    tessdata_bytes: Some(
                        std::collections::HashMap::from([("eng".to_string(), bytes::Bytes::from_static(model))]).into(),
                    ),
                    ..Default::default()
                }),
                ..Default::default()
            })
        };

        for model in [b"first model".as_slice(), b"second model".as_slice()] {
            engine
                .extract(text_input("same text"), &config(model), &Default::default())
                .await
                .unwrap();
        }

        assert_eq!(cache.puts.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn cache_ttl_secs_reaches_the_backend_from_single_and_batch_extraction() {
        for (cache_ttl_secs, ttl) in [(None, None), (Some(60), Some(Duration::from_secs(60)))] {
            let cache = Arc::new(InMemoryCacheBackend::default());
            let engine = Engine::builder().with_cache_backend(cache.clone()).build();
            let config = with_own_plugins(ExtractionConfig {
                use_cache: true,
                cache_ttl_secs,
                ..Default::default()
            });

            engine
                .extract(text_input("single"), &config, &Default::default())
                .await
                .unwrap();
            engine
                .extract_batch(vec![text_input("batch")], &config, &Default::default())
                .await
                .unwrap();

            assert_eq!(*cache.ttls.lock().unwrap(), vec![ttl, ttl]);
        }
    }

    /// The namespace, max age and digest of one [`CacheKey`].
    type RecordedKey = (Option<String>, Option<Duration>, String);

    /// Records every key it is asked for and never hits.
    #[derive(Default)]
    struct KeyRecordingCacheBackend {
        gets: Mutex<Vec<RecordedKey>>,
        puts: Mutex<Vec<RecordedKey>>,
    }

    fn owned_key(key: &CacheKey<'_>) -> RecordedKey {
        (key.namespace.map(str::to_string), key.max_age, key.digest.to_string())
    }

    #[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
    #[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
    impl CacheBackend for KeyRecordingCacheBackend {
        async fn get(&self, key: &CacheKey<'_>) -> crate::Result<Option<bytes::Bytes>> {
            self.gets.lock().unwrap().push(owned_key(key));
            Ok(None)
        }

        async fn put(&self, key: &CacheKey<'_>, _value: Vec<u8>, _ttl: Option<Duration>) {
            self.puts.lock().unwrap().push(owned_key(key));
        }
    }

    #[tokio::test]
    async fn the_cache_namespace_and_max_age_reach_the_backend_from_single_and_batch_extraction() {
        for (cache_namespace, cache_ttl_secs, max_age) in [
            (None, None, None),
            (Some("tenant-a"), Some(60), Some(Duration::from_secs(60))),
        ] {
            let cache = Arc::new(KeyRecordingCacheBackend::default());
            let engine = Engine::builder().with_cache_backend(cache.clone()).build();
            let config = with_own_plugins(ExtractionConfig {
                use_cache: true,
                cache_namespace: cache_namespace.map(str::to_string),
                cache_ttl_secs,
                ..Default::default()
            });

            engine
                .extract(text_input("single"), &config, &Default::default())
                .await
                .unwrap();
            engine
                .extract_batch(vec![text_input("batch")], &config, &Default::default())
                .await
                .unwrap();

            let gets = cache.gets.lock().unwrap().clone();
            assert_eq!(gets.len(), 2);
            assert_eq!(*cache.puts.lock().unwrap(), gets);
            for (namespace, age, _) in &gets {
                assert_eq!(namespace.as_deref(), cache_namespace);
                assert_eq!(*age, max_age);
            }
        }
    }

    #[tokio::test]
    async fn a_zero_cache_ttl_neither_reads_nor_writes_the_backend() {
        let cache = Arc::new(InMemoryCacheBackend::default());
        let engine = Engine::builder().with_cache_backend(cache.clone()).build();
        let config = with_own_plugins(ExtractionConfig {
            use_cache: true,
            cache_ttl_secs: Some(0),
            ..Default::default()
        });

        engine
            .extract(text_input("single"), &config, &Default::default())
            .await
            .unwrap();
        engine
            .extract_batch(vec![text_input("batch")], &config, &Default::default())
            .await
            .unwrap();

        assert_eq!(cache.gets.load(Ordering::SeqCst), 0);
        assert_eq!(cache.puts.load(Ordering::SeqCst), 0);
    }

    // Revert line: move the `PROGRESS_STAGE_CACHE_HIT` emit in `extract_impl.rs` so it
    // no longer runs before the early `return Ok(cached_result)` to make this test fail
    // -- `stages` would then read only `["extract_start"]` instead of including the
    // cache-hit stage. ~keep
    #[tokio::test]
    async fn should_emit_start_then_cache_hit_progress_events_on_a_cache_hit() {
        let sink = Arc::new(RecordingProgressSink::default());
        let cached_result = ExtractionResult::single(ExtractedDocument {
            content: "CACHED".to_string(),
            ..Default::default()
        });
        let cache = Arc::new(StubCacheBackend {
            cached_payload: extract_impl::encode_cached_result(&cached_result).unwrap(),
            gets: AtomicUsize::new(0),
            puts: AtomicUsize::new(0),
        });
        let engine = Engine::builder()
            .with_progress_sink(sink.clone())
            .with_cache_backend(cache)
            .build();

        engine
            .extract(
                ExtractInput::from_bytes(b"progress on cache hit".to_vec(), "text/plain", None),
                &caching_config(),
                &Default::default(),
            )
            .await
            .unwrap();

        assert_eq!(
            *sink.stages.lock().expect("recording sink mutex poisoned"),
            vec!["extract_start".to_string(), "extract_cache_hit".to_string()],
            "a cache hit must emit start then cache_hit, not complete"
        );
    }

    #[tokio::test]
    async fn should_cache_an_identical_bytes_batch_and_emit_batch_progress() {
        let sink = Arc::new(RecordingProgressSink::default());
        let cache = Arc::new(InMemoryCacheBackend::default());
        let engine = Engine::builder()
            .with_progress_sink(sink.clone())
            .with_cache_backend(cache.clone())
            .build();
        let config = caching_config();
        let inputs = vec![
            ExtractInput::from_bytes(b"first batch item".to_vec(), "text/plain", None),
            ExtractInput::from_bytes(b"second batch item".to_vec(), "text/plain", None),
        ];

        let first = engine
            .extract_batch(inputs.clone(), &config, &Default::default())
            .await
            .unwrap();
        let second = engine
            .extract_batch(inputs, &config, &Default::default())
            .await
            .unwrap();

        assert_eq!(first.results.len(), 2);
        assert_eq!(second.results.len(), 2);
        assert_eq!(cache.gets.load(Ordering::SeqCst), 4);
        assert_eq!(cache.puts.load(Ordering::SeqCst), 2);
        assert_eq!(
            *sink.stages.lock().expect("recording sink mutex poisoned"),
            vec![
                "extract_batch_start".to_string(),
                "extract_batch_complete".to_string(),
                "extract_batch_start".to_string(),
                "extract_batch_cache_hit".to_string(),
            ]
        );
    }

    #[tokio::test]
    async fn should_not_consult_injected_cache_when_config_disables_caching() {
        let cache = Arc::new(InMemoryCacheBackend::default());
        let engine = Engine::builder().with_cache_backend(cache.clone()).build();
        let config = with_own_plugins(ExtractionConfig {
            use_cache: false,
            ..Default::default()
        });

        let single = engine
            .extract(
                ExtractInput::from_bytes(b"uncached single input".to_vec(), "text/plain", None),
                &config,
                &Default::default(),
            )
            .await
            .unwrap();
        let batch = engine
            .extract_batch(
                vec![
                    ExtractInput::from_bytes(b"uncached batch item one".to_vec(), "text/plain", None),
                    ExtractInput::from_bytes(b"uncached batch item two".to_vec(), "text/plain", None),
                ],
                &config,
                &Default::default(),
            )
            .await
            .unwrap();

        assert_eq!(single.results.len(), 1);
        assert_eq!(batch.results.len(), 2);
        assert_eq!(
            cache.gets.load(Ordering::SeqCst),
            0,
            "cache-disabled single and batch extraction must not consult an injected backend"
        );
        assert_eq!(
            cache.puts.load(Ordering::SeqCst),
            0,
            "cache-disabled single and batch extraction must not write to an injected backend"
        );
    }

    /// The trimmed content and source index of every result, in output order.
    fn contents_and_positions(output: &ExtractionResult) -> Vec<(&str, Option<u64>)> {
        output
            .results
            .iter()
            .map(|result| {
                let position = result.metadata.source.as_ref().map(|source| source.index);
                (result.content.trim(), position)
            })
            .collect()
    }

    #[tokio::test]
    async fn a_reordered_batch_is_served_from_the_cache_at_its_new_positions() {
        let sink = Arc::new(RecordingProgressSink::default());
        let cache = Arc::new(InMemoryCacheBackend::default());
        let engine = Engine::builder()
            .with_progress_sink(sink.clone())
            .with_cache_backend(cache.clone())
            .build();
        let config = caching_config();

        engine
            .extract_batch(
                vec![text_input("alpha"), text_input("beta")],
                &config,
                &Default::default(),
            )
            .await
            .unwrap();
        let reversed = engine
            .extract_batch(
                vec![text_input("beta"), text_input("alpha")],
                &config,
                &Default::default(),
            )
            .await
            .unwrap();

        assert_eq!(
            contents_and_positions(&reversed),
            vec![("beta", Some(0)), ("alpha", Some(1))]
        );
        assert_eq!(cache.gets.load(Ordering::SeqCst), 4);
        assert_eq!(cache.puts.load(Ordering::SeqCst), 2);
        assert_eq!(
            *sink.stages.lock().expect("recording sink mutex poisoned"),
            vec![
                "extract_batch_start".to_string(),
                "extract_batch_complete".to_string(),
                "extract_batch_start".to_string(),
                "extract_batch_cache_hit".to_string(),
            ]
        );
    }

    #[tokio::test]
    async fn a_partly_cached_batch_extracts_only_the_new_input() {
        let sink = Arc::new(RecordingProgressSink::default());
        let cache = Arc::new(InMemoryCacheBackend::default());
        let engine = Engine::builder()
            .with_progress_sink(sink.clone())
            .with_cache_backend(cache.clone())
            .build();
        let config = caching_config();

        engine
            .extract_batch(
                vec![text_input("alpha"), text_input("beta")],
                &config,
                &Default::default(),
            )
            .await
            .unwrap();
        let second = engine
            .extract_batch(
                vec![text_input("gamma"), text_input("alpha")],
                &config,
                &Default::default(),
            )
            .await
            .unwrap();

        assert_eq!(
            contents_and_positions(&second),
            vec![("gamma", Some(0)), ("alpha", Some(1))]
        );
        assert_eq!(second.summary.inputs, 2);
        assert_eq!(cache.gets.load(Ordering::SeqCst), 4);
        assert_eq!(cache.puts.load(Ordering::SeqCst), 3);
        assert_eq!(
            sink.stages.lock().expect("recording sink mutex poisoned").last(),
            Some(&"extract_batch_complete".to_string())
        );
    }

    #[tokio::test]
    async fn a_uri_input_does_not_keep_the_bytes_inputs_of_its_batch_out_of_the_cache() {
        let cache = Arc::new(InMemoryCacheBackend::default());
        let engine = Engine::builder().with_cache_backend(cache.clone()).build();
        let config = caching_config();
        let inputs = vec![ExtractInput::from_uri("s3://bucket/file.txt"), text_input("alpha")];

        engine
            .extract_batch(inputs.clone(), &config, &Default::default())
            .await
            .unwrap();
        let second = engine
            .extract_batch(inputs, &config, &Default::default())
            .await
            .unwrap();

        assert_eq!(contents_and_positions(&second), vec![("alpha", Some(1))]);
        assert_eq!(second.errors.len(), 1);
        assert_eq!(cache.gets.load(Ordering::SeqCst), 2);
        assert_eq!(cache.puts.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_batch_with_a_per_input_error_caches_only_the_successful_items() {
        let cache = Arc::new(InMemoryCacheBackend::default());
        let engine = Engine::builder().with_cache_backend(cache.clone()).build();
        let inputs = vec![
            ExtractInput::from_bytes(b"valid batch item".to_vec(), "text/plain", None),
            ExtractInput::from_bytes(b"invalid batch item".to_vec(), "", None),
        ];
        let config = caching_config();

        let first = engine
            .extract_batch(inputs.clone(), &config, &Default::default())
            .await
            .unwrap();

        assert_eq!(first.results.len(), 1);
        assert_eq!(first.errors.len(), 1);
        assert_eq!(cache.gets.load(Ordering::SeqCst), 2);
        assert_eq!(cache.puts.load(Ordering::SeqCst), 1);

        let second = engine
            .extract_batch(inputs, &config, &Default::default())
            .await
            .unwrap();

        assert_eq!(contents_and_positions(&second), vec![("valid batch item", Some(0))]);
        assert_eq!(second.errors.len(), 1);
        assert_eq!(second.errors[0].index, 1);
        assert_eq!(cache.gets.load(Ordering::SeqCst), 4);
        assert_eq!(cache.puts.load(Ordering::SeqCst), 1);
    }

    #[cfg(not(any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline")))]
    #[tokio::test]
    async fn forced_ocr_without_ocr_support_is_rejected_before_single_and_batch_cache_lookups() {
        let cached_result = ExtractionResult::single(ExtractedDocument {
            content: "STALE-FORCED-OCR".to_string(),
            ..Default::default()
        });
        let payload = extract_impl::encode_cached_result(&cached_result).unwrap();
        let cache = Arc::new(StubCacheBackend {
            cached_payload: payload,
            gets: AtomicUsize::new(0),
            puts: AtomicUsize::new(0),
        });
        let engine = Engine::builder().with_cache_backend(cache.clone()).build();
        let forced = with_own_plugins(ExtractionConfig {
            use_cache: true,
            ocr_mode: crate::OcrMode::Force,
            ..Default::default()
        });

        let single_error = engine
            .extract(text_input("single"), &forced, &Default::default())
            .await
            .expect_err("a build without OCR must reject forced OCR before a cache hit");
        assert!(
            matches!(single_error, crate::XbergError::Validation { ref message, .. }
                if message == crate::core::extractor::OCR_SUPPORT_UNAVAILABLE_MESSAGE),
            "got: {single_error:?}"
        );

        let overridden = ExtractInput {
            config: Some(crate::core::config::FileExtractionConfig {
                ocr_mode: Some(crate::OcrMode::ForcePages { pages: vec![1] }),
                ..Default::default()
            }),
            ..text_input("single override")
        };
        let override_error = engine
            .extract(overridden.clone(), &caching_config(), &Default::default())
            .await
            .expect_err("a per-input page-selection override must be validated before the cache");
        assert!(
            matches!(override_error, crate::XbergError::Validation { ref message, .. }
                if message == crate::core::extractor::OCR_SUPPORT_UNAVAILABLE_MESSAGE),
            "got: {override_error:?}"
        );

        let batch_error = engine
            .extract_batch(vec![overridden], &caching_config(), &Default::default())
            .await
            .expect_err("batch extraction must validate per-input overrides before the cache");
        assert!(
            matches!(batch_error, crate::XbergError::Validation { ref message, .. }
                if message == crate::core::extractor::OCR_SUPPORT_UNAVAILABLE_MESSAGE),
            "got: {batch_error:?}"
        );
        assert_eq!(
            cache.gets.load(Ordering::SeqCst),
            0,
            "a rejected forced-OCR request must not consult the injected cache"
        );
        assert_eq!(
            cache.puts.load(Ordering::SeqCst),
            0,
            "a rejected forced-OCR request must not write to the injected cache"
        );
    }

    #[tokio::test]
    async fn should_validate_config_before_single_and_batch_extraction() {
        let sink = Arc::new(RecordingProgressSink::default());
        let cache = Arc::new(InMemoryCacheBackend::default());
        let engine = Engine::builder()
            .with_progress_sink(sink.clone())
            .with_cache_backend(cache.clone())
            .build();
        let config = with_own_plugins(ExtractionConfig {
            use_cache: true,
            csv: Some(crate::core::config::CsvConfig {
                delimiter: Some(String::new()),
                ..Default::default()
            }),
            ..Default::default()
        });
        let input = ExtractInput::from_bytes(b"invalid config".to_vec(), "text/plain", None);

        let single_error = engine
            .extract(input.clone(), &config, &Default::default())
            .await
            .unwrap_err();
        let batch_error = engine
            .extract_batch(vec![input], &config, &Default::default())
            .await
            .unwrap_err();

        assert!(matches!(single_error, crate::XbergError::Validation { .. }));
        assert!(matches!(batch_error, crate::XbergError::Validation { .. }));
        assert_eq!(cache.gets.load(Ordering::SeqCst), 0);
        assert_eq!(cache.puts.load(Ordering::SeqCst), 0);
        assert_eq!(
            *sink.stages.lock().expect("recording sink mutex poisoned"),
            vec![
                "extract_start".to_string(),
                "extract_error".to_string(),
                "extract_batch_start".to_string(),
                "extract_batch_error".to_string(),
            ]
        );
    }

    /// A late post-processor that cancels the caller's token once armed, so only the dependency
    /// check made after extraction sees a cancelled token.
    #[derive(Default)]
    struct CancelsArmedToken(Mutex<Option<crate::cancellation::CancellationToken>>);

    impl crate::plugins::Plugin for CancelsArmedToken {
        fn name(&self) -> &str {
            "cancels-the-caller-token"
        }
    }

    #[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
    #[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
    impl crate::plugins::PostProcessor for CancelsArmedToken {
        async fn process(&self, _result: &mut ExtractedDocument, _config: &ExtractionConfig) -> crate::Result<()> {
            if let Some(token) = self.0.lock().expect("armed token mutex poisoned").as_ref() {
                token.cancel();
            }
            Ok(())
        }

        fn processing_stage(&self) -> crate::plugins::ProcessingStage {
            crate::plugins::ProcessingStage::Late
        }
    }

    const DEPENDENCY_CHECK_CHILD_ROOT: &str = "XBERG_ENGINE_DEPENDENCY_CHECK_CHILD";

    #[test]
    fn a_failed_dependency_check_keeps_the_result_and_skips_the_cache_write() {
        let module = module_path!().split_once("::").expect("crate module prefix").1;
        let child = format!("{module}::a_failed_dependency_check_keeps_the_result_and_skips_the_cache_write_child");
        crate::utils::test_support::run_child_test(&child, DEPENDENCY_CHECK_CHILD_ROOT, "child", |_| {});
    }

    #[tokio::test]
    #[ignore = "run in an isolated subprocess by the engine dependency-check test"]
    async fn a_failed_dependency_check_keeps_the_result_and_skips_the_cache_write_child() {
        if crate::utils::test_support::child_test_root(DEPENDENCY_CHECK_CHILD_ROOT).is_none() {
            return;
        }
        let processor = Arc::new(CancelsArmedToken::default());
        let plugins = Arc::new(PluginSet::cached_for_test());
        plugins.register_post_processor(processor.clone()).unwrap();
        let cache = Arc::new(InMemoryCacheBackend::default());
        let engine = Engine::builder().with_cache_backend(cache.clone()).build();
        let token = crate::cancellation::CancellationToken::new();
        let mut config = ExtractionConfig {
            use_cache: true,
            runtime: crate::core::config::ExtractionRuntime::with_token(token.clone()),
            ..Default::default()
        };
        config.runtime.plugins = Some(plugins.clone());

        engine
            .extract(text_input("stored single"), &config, &Default::default())
            .await
            .unwrap();
        engine
            .extract_batch(vec![text_input("stored batch")], &config, &Default::default())
            .await
            .unwrap();
        assert_eq!(
            cache.puts.load(Ordering::SeqCst),
            2,
            "both routes write when the check passes"
        );

        *processor.0.lock().unwrap() = Some(token.clone());
        let single = engine
            .extract(text_input("unchecked single"), &config, &Default::default())
            .await
            .expect("a failed dependency check must not discard a single result");
        assert!(token.is_cancelled());
        assert_eq!(single.results[0].content, "unchecked single\n");
        assert_eq!(cache.puts.load(Ordering::SeqCst), 2);

        let batch_token = crate::cancellation::CancellationToken::new();
        let mut batch_config = ExtractionConfig {
            use_cache: true,
            runtime: crate::core::config::ExtractionRuntime::with_token(batch_token.clone()),
            ..Default::default()
        };
        batch_config.runtime.plugins = Some(plugins.clone());
        *processor.0.lock().unwrap() = Some(batch_token.clone());
        let batch = engine
            .extract_batch(vec![text_input("unchecked batch")], &batch_config, &Default::default())
            .await
            .expect("a failed dependency check must not discard a batch result");
        assert!(batch_token.is_cancelled());
        assert!(batch.errors.is_empty(), "{:?}", batch.errors);
        assert_eq!(batch.results[0].content, "unchecked batch\n");
        assert_eq!(cache.puts.load(Ordering::SeqCst), 2);
    }
}

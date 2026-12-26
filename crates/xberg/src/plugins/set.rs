//! The plugin state one engine resolves its plugins from: the eight plugin registries, the
//! post-processor lifecycle state and the record of the built-in extractor seeding.
//!
//! A set built by [`PluginSet::new`] owns all eight registries.

use std::sync::{Arc, LazyLock};

use once_cell::sync::OnceCell;
use parking_lot::RecursiveRwLock as RwLock;

use crate::Result;
use crate::core::pipeline::ProcessorLifecycle;
use crate::plugins::registry::{
    DOCUMENT_EXTRACTOR_REGISTRY, DocumentExtractorRegistry, EMBEDDING_BACKEND_REGISTRY, EmbeddingBackendRegistry,
    OCR_BACKEND_REGISTRY, OcrBackendRegistry, POST_PROCESSOR_REGISTRY, PostProcessorRegistry, RENDERER_REGISTRY,
    RERANKER_BACKEND_REGISTRY, RendererRegistry, RerankerBackendRegistry, TOKENIZER_BACKEND_REGISTRY,
    TokenizerBackendRegistry, VALIDATOR_REGISTRY, ValidatorRegistry,
};
use crate::plugins::registry::{
    RegisteredBackend, RegisteredDocumentExtractor, RegisteredRenderer, clear_gated, clear_unlocked, register_gated,
    register_unlocked, replace_gated, replace_unlocked, unregister_gated, unregister_unlocked,
};
use crate::plugins::{
    DocumentExtractor, EmbeddingBackend, OcrBackend, PostProcessor, Renderer, RerankerBackend, TokenizerBackend,
    Validator,
};

/// A registry that is built on first use: building some of them initializes their built-in
/// plugins, so reaching one kind must not build the others.
type Registry<T> = LazyLock<Arc<RwLock<T>>, fn() -> Arc<RwLock<T>>>;

/// The plugins an [`Engine`](crate::engine::Engine) extracts with.
///
/// An engine holds the default set, which the free functions such as
/// [`register_post_processor`](crate::plugins::register_post_processor) act on, unless
/// [`EngineBuilder`](crate::engine::EngineBuilder) gives it another one. A set built by
/// [`PluginSet::new`] has its own OCR backends, document extractors, post-processors, validators,
/// embedding backends, reranker backends, tokenizer backends and renderers, starting from the
/// built-ins: what is registered in it is invisible to every other set, and what is registered in
/// the default set is invisible to it. Its built-in OCR backends are instances of its own, so one
/// that keeps loaded models, such as PaddleOCR, holds them once per set.
///
/// The extractions of an engine look these plugins up in its set. A function that takes no
/// engine, such as the standalone embedding, reranking and chunking functions, uses the default
/// set, also when a plugin of another set calls it. No extraction step reranks, so nothing calls a
/// reranker backend registered in a set of its own.
///
/// Extractions of a set of its own are not cached unless [`PluginSet::with_cache_identity`] names
/// it. A plugin that passes the configuration it was given to [`extract`](crate::extract) stays on
/// its set, so its plugins, the caller among them, run again; a configuration built from scratch
/// uses the default set. Dropping a set does not shut its plugins down; call
/// [`PluginSet::shutdown_all`].
#[cfg_attr(alef, alef(skip))]
pub struct PluginSet {
    ocr: Registry<OcrBackendRegistry>,
    embedding: Registry<EmbeddingBackendRegistry>,
    reranker: Registry<RerankerBackendRegistry>,
    tokenizer: Registry<TokenizerBackendRegistry>,
    extractors: Registry<DocumentExtractorRegistry>,
    processors: Registry<PostProcessorRegistry>,
    validators: Registry<ValidatorRegistry>,
    renderers: Registry<RendererRegistry>,
    pub(crate) lifecycle: ProcessorLifecycle,
    pub(crate) extractors_initialized: OnceCell<()>,
    cache_identity: Option<String>,
}

/// The set the free registration functions and the crate-level extraction functions use. Its
/// registries are the public `*_REGISTRY` statics.
pub(crate) fn default_plugin_set() -> &'static Arc<PluginSet> {
    static DEFAULT_PLUGIN_SET: LazyLock<Arc<PluginSet>> = LazyLock::new(|| {
        Arc::new(PluginSet {
            ocr: LazyLock::new(|| Arc::clone(&OCR_BACKEND_REGISTRY)),
            embedding: LazyLock::new(|| Arc::clone(&EMBEDDING_BACKEND_REGISTRY)),
            reranker: LazyLock::new(|| Arc::clone(&RERANKER_BACKEND_REGISTRY)),
            tokenizer: LazyLock::new(|| Arc::clone(&TOKENIZER_BACKEND_REGISTRY)),
            extractors: LazyLock::new(|| Arc::clone(&DOCUMENT_EXTRACTOR_REGISTRY)),
            processors: LazyLock::new(|| Arc::clone(&POST_PROCESSOR_REGISTRY)),
            validators: LazyLock::new(|| Arc::clone(&VALIDATOR_REGISTRY)),
            renderers: LazyLock::new(|| Arc::clone(&RENDERER_REGISTRY)),
            lifecycle: ProcessorLifecycle::new(true),
            extractors_initialized: OnceCell::new(),
            cache_identity: None,
        })
    });
    &DEFAULT_PLUGIN_SET
}

#[cfg_attr(alef, alef(skip))]
impl PluginSet {
    /// A set with registries of its own, holding the built-in OCR backends, document extractors,
    /// post-processors and renderers, and nothing of the other four kinds.
    ///
    /// # Errors
    ///
    /// Returns the error of a built-in post-processor that fails to register.
    pub fn new() -> Result<Self> {
        let set = Self {
            ocr: LazyLock::new(|| Arc::new(RwLock::new(OcrBackendRegistry::new()))),
            embedding: LazyLock::new(|| Arc::new(RwLock::new(EmbeddingBackendRegistry::new()))),
            reranker: LazyLock::new(|| Arc::new(RwLock::new(RerankerBackendRegistry::new()))),
            tokenizer: LazyLock::new(|| Arc::new(RwLock::new(TokenizerBackendRegistry::new()))),
            extractors: LazyLock::new(|| Arc::new(RwLock::new(DocumentExtractorRegistry::new()))),
            processors: LazyLock::new(|| Arc::new(RwLock::new(PostProcessorRegistry::new()))),
            validators: LazyLock::new(|| Arc::new(RwLock::new(ValidatorRegistry::new()))),
            renderers: LazyLock::new(|| Arc::new(RwLock::new(RendererRegistry::new()))),
            lifecycle: ProcessorLifecycle::new(false),
            extractors_initialized: OnceCell::new(),
            cache_identity: None,
        };
        crate::plugins::processor::builtin::register_built_ins_into(&mut set.processors().write())?;
        Ok(set)
    }

    /// Let the extractions of this set use the cache, under keys that carry `identity`.
    ///
    /// The identity stands for the behavior of the extractors, post-processors and validators of
    /// the set, which no key can derive: two sets that share a cache and an identity share
    /// entries. Change it whenever one of those plugins changes what it returns. A custom OCR
    /// backend or renderer of the set, or a configuration that selects a plugin embedding or
    /// tokenizer backend, still turns caching off.
    #[must_use]
    pub fn with_cache_identity(mut self, identity: impl Into<String>) -> Self {
        self.cache_identity = Some(identity.into());
        self
    }

    pub(crate) fn cache_identity(&self) -> Option<&str> {
        self.cache_identity.as_deref()
    }

    pub(crate) fn is_default(&self) -> bool {
        std::ptr::eq(self, Arc::as_ptr(default_plugin_set()))
    }

    /// [`register_ocr_backend`](crate::plugins::register_ocr_backend) for this set.
    ///
    /// # Errors
    ///
    /// Returns the errors of that function.
    pub fn register_ocr_backend(&self, backend: Arc<dyn OcrBackend>) -> Result<()> {
        register_unlocked(&self.ocr(), backend)
    }

    /// [`replace_ocr_backend`](crate::plugins::replace_ocr_backend) for this set.
    ///
    /// # Errors
    ///
    /// Returns the errors of that function.
    pub fn replace_ocr_backend(&self, backend: Arc<dyn OcrBackend>) -> Result<bool> {
        replace_unlocked(&self.ocr(), backend)
    }

    /// [`unregister_ocr_backend`](crate::plugins::unregister_ocr_backend) for this set.
    ///
    /// # Errors
    ///
    /// Returns the errors of that function.
    pub fn unregister_ocr_backend(&self, name: &str) -> Result<()> {
        unregister_unlocked(&self.ocr(), name)
    }

    /// The names of the OCR backends of this set.
    pub fn list_ocr_backends(&self) -> Vec<String> {
        self.ocr().read().list()
    }

    /// [`register_document_extractor`](crate::plugins::register_document_extractor) for this set.
    ///
    /// # Errors
    ///
    /// Returns the errors of that function.
    pub fn register_document_extractor(&self, extractor: Arc<dyn DocumentExtractor>) -> Result<()> {
        if self.is_default() {
            return crate::plugins::register_document_extractor(extractor);
        }
        // The built-in names must count as taken before the first extraction. ~keep
        crate::extractors::seed_once(self)?;
        register_unlocked(&self.extractors(), RegisteredDocumentExtractor::public(extractor))
    }

    /// [`replace_document_extractor`](crate::plugins::replace_document_extractor) for this set.
    ///
    /// # Errors
    ///
    /// Returns the errors of that function.
    pub fn replace_document_extractor(&self, extractor: Arc<dyn DocumentExtractor>) -> Result<bool> {
        if self.is_default() {
            return crate::plugins::replace_document_extractor(extractor);
        }
        crate::extractors::seed_once(self)?;
        replace_unlocked(&self.extractors(), RegisteredDocumentExtractor::public(extractor))
    }

    /// [`unregister_document_extractor`](crate::plugins::unregister_document_extractor) for this set.
    ///
    /// # Errors
    ///
    /// Returns the errors of that function.
    pub fn unregister_document_extractor(&self, name: &str) -> Result<()> {
        if self.is_default() {
            return crate::plugins::unregister_document_extractor(name);
        }
        crate::extractors::seed_once(self)?;
        unregister_unlocked(&self.extractors(), name)
    }

    /// The names of the document extractors of this set. The built-ins of a set appear once it
    /// has extracted or changed an extractor.
    pub fn list_document_extractors(&self) -> Vec<String> {
        self.extractors().read().list()
    }

    /// [`register_post_processor`](crate::plugins::register_post_processor) for this set.
    ///
    /// # Errors
    ///
    /// Returns the errors of that function.
    pub fn register_post_processor(&self, processor: Arc<dyn PostProcessor>) -> Result<()> {
        if self.is_default() {
            return crate::plugins::register_post_processor(processor);
        }
        let name = processor.name().to_string();
        register_gated(&self.processors(), processor, |commit| {
            self.lifecycle.with_post_processor_enabled(&name, commit)
        })
    }

    /// [`replace_post_processor`](crate::plugins::replace_post_processor) for this set.
    ///
    /// # Errors
    ///
    /// Returns the errors of that function.
    pub fn replace_post_processor(&self, processor: Arc<dyn PostProcessor>) -> Result<bool> {
        if self.is_default() {
            return crate::plugins::replace_post_processor(processor);
        }
        let name = processor.name().to_string();
        replace_gated(&self.processors(), processor, |commit| {
            self.lifecycle.with_post_processor_enabled(&name, commit)
        })
    }

    /// [`unregister_post_processor`](crate::plugins::unregister_post_processor) for this set.
    ///
    /// # Errors
    ///
    /// Returns the errors of that function.
    pub fn unregister_post_processor(&self, name: &str) -> Result<()> {
        if self.is_default() {
            return crate::plugins::unregister_post_processor(name);
        }
        unregister_gated(&self.processors(), name, |commit| {
            self.lifecycle.with_post_processor_suppressed(name, commit)
        })
    }

    /// The names of the post-processors of this set. The default set lists its built-ins once
    /// they are loaded.
    pub fn list_post_processors(&self) -> Vec<String> {
        self.processors().read().list()
    }

    /// [`register_validator`](crate::plugins::register_validator) for this set.
    ///
    /// # Errors
    ///
    /// Returns the errors of that function.
    pub fn register_validator(&self, validator: Arc<dyn Validator>) -> Result<()> {
        register_unlocked(&self.validators(), validator)
    }

    /// [`replace_validator`](crate::plugins::replace_validator) for this set.
    ///
    /// # Errors
    ///
    /// Returns the errors of that function.
    pub fn replace_validator(&self, validator: Arc<dyn Validator>) -> Result<bool> {
        replace_unlocked(&self.validators(), validator)
    }

    /// [`unregister_validator`](crate::plugins::unregister_validator) for this set.
    ///
    /// # Errors
    ///
    /// Returns the errors of that function.
    pub fn unregister_validator(&self, name: &str) -> Result<()> {
        unregister_unlocked(&self.validators(), name)
    }

    /// The names of the validators of this set.
    pub fn list_validators(&self) -> Vec<String> {
        self.validators().read().list()
    }

    /// [`register_embedding_backend`](crate::plugins::register_embedding_backend) for this set.
    ///
    /// # Errors
    ///
    /// Returns the errors of that function.
    pub fn register_embedding_backend(&self, backend: Arc<dyn EmbeddingBackend>) -> Result<()> {
        register_unlocked(&self.embedding(), RegisteredBackend { backend, dimensions: 0 })
    }

    /// [`replace_embedding_backend`](crate::plugins::replace_embedding_backend) for this set.
    ///
    /// # Errors
    ///
    /// Returns the errors of that function.
    pub fn replace_embedding_backend(&self, backend: Arc<dyn EmbeddingBackend>) -> Result<bool> {
        replace_unlocked(&self.embedding(), RegisteredBackend { backend, dimensions: 0 })
    }

    /// [`unregister_embedding_backend`](crate::plugins::unregister_embedding_backend) for this set.
    ///
    /// # Errors
    ///
    /// Returns the errors of that function.
    pub fn unregister_embedding_backend(&self, name: &str) -> Result<()> {
        unregister_unlocked(&self.embedding(), name)
    }

    /// The names of the embedding backends of this set.
    pub fn list_embedding_backends(&self) -> Vec<String> {
        self.embedding().read().list()
    }

    /// [`register_reranker_backend`](crate::plugins::register_reranker_backend) for this set.
    ///
    /// # Errors
    ///
    /// Returns the errors of that function.
    pub fn register_reranker_backend(&self, backend: Arc<dyn RerankerBackend>) -> Result<()> {
        register_unlocked(&self.reranker(), backend)
    }

    /// [`replace_reranker_backend`](crate::plugins::replace_reranker_backend) for this set.
    ///
    /// # Errors
    ///
    /// Returns the errors of that function.
    pub fn replace_reranker_backend(&self, backend: Arc<dyn RerankerBackend>) -> Result<bool> {
        replace_unlocked(&self.reranker(), backend)
    }

    /// [`unregister_reranker_backend`](crate::plugins::unregister_reranker_backend) for this set.
    ///
    /// # Errors
    ///
    /// Returns the errors of that function.
    pub fn unregister_reranker_backend(&self, name: &str) -> Result<()> {
        unregister_unlocked(&self.reranker(), name)
    }

    /// The names of the reranker backends of this set.
    pub fn list_reranker_backends(&self) -> Vec<String> {
        self.reranker().read().list()
    }

    /// [`register_tokenizer_backend`](crate::plugins::register_tokenizer_backend) for this set.
    ///
    /// # Errors
    ///
    /// Returns the errors of that function.
    pub fn register_tokenizer_backend(&self, backend: Arc<dyn TokenizerBackend>) -> Result<()> {
        register_unlocked(&self.tokenizer(), backend)
    }

    /// [`replace_tokenizer_backend`](crate::plugins::replace_tokenizer_backend) for this set.
    ///
    /// # Errors
    ///
    /// Returns the errors of that function.
    pub fn replace_tokenizer_backend(&self, backend: Arc<dyn TokenizerBackend>) -> Result<bool> {
        replace_unlocked(&self.tokenizer(), backend)
    }

    /// [`unregister_tokenizer_backend`](crate::plugins::unregister_tokenizer_backend) for this set.
    ///
    /// # Errors
    ///
    /// Returns the errors of that function.
    pub fn unregister_tokenizer_backend(&self, name: &str) -> Result<()> {
        unregister_unlocked(&self.tokenizer(), name)
    }

    /// The names of the tokenizer backends of this set.
    pub fn list_tokenizer_backends(&self) -> Vec<String> {
        self.tokenizer().read().list()
    }

    /// [`register_renderer`](crate::plugins::register_renderer) for this set.
    ///
    /// # Errors
    ///
    /// Returns the errors of that function.
    pub fn register_renderer(&self, renderer: Arc<dyn Renderer>) -> Result<()> {
        register_unlocked(&self.renderers(), RegisteredRenderer::public(renderer))
    }

    /// [`replace_renderer`](crate::plugins::replace_renderer) for this set.
    ///
    /// # Errors
    ///
    /// Returns the errors of that function.
    pub fn replace_renderer(&self, renderer: Arc<dyn Renderer>) -> Result<bool> {
        replace_unlocked(&self.renderers(), RegisteredRenderer::public(renderer))
    }

    /// [`unregister_renderer`](crate::plugins::unregister_renderer) for this set.
    ///
    /// # Errors
    ///
    /// Returns the errors of that function.
    pub fn unregister_renderer(&self, name: &str) -> Result<()> {
        unregister_unlocked(&self.renderers(), name)
    }

    /// The names of the renderers of this set.
    pub fn list_renderers(&self) -> Vec<String> {
        self.renderers().read().list()
    }

    /// Shut down and remove every plugin of this set, built-ins included. The process-wide
    /// registries are left alone unless this is the default set, which behaves as the `clear_*`
    /// functions of the eight kinds do.
    ///
    /// The stored Tesseract OCR results are the exception: every set shares them, and shutting
    /// down a Tesseract backend that has run, here or by replacing or unregistering it, removes
    /// them.
    ///
    /// A set of its own does not get its built-in post-processors back, neither here nor after
    /// [`PluginSet::unregister_post_processor`] removes one: build a new set instead. Its
    /// built-in extractors are loaded again by an extraction that finds it holding no extractor,
    /// its built-in OCR backends by an OCR read that finds the default one missing, and its
    /// built-in renderers by the next rendering that looks one up by name.
    ///
    /// # Errors
    ///
    /// Every plugin is shut down; the first error is returned.
    pub fn shutdown_all(&self) -> Result<()> {
        let results = if self.is_default() {
            [
                crate::plugins::clear_ocr_backends(),
                crate::plugins::clear_document_extractors(),
                crate::plugins::clear_post_processors(),
                crate::plugins::clear_validators(),
                crate::plugins::clear_embedding_backends(),
                crate::plugins::clear_reranker_backends(),
                crate::plugins::clear_tokenizer_backends(),
                crate::plugins::clear_renderers(),
            ]
        } else {
            [
                clear_unlocked(&self.ocr()),
                clear_unlocked(&self.extractors()),
                clear_gated(&self.processors(), |commit| {
                    self.lifecycle.with_builtin_registration_recovery(commit)
                }),
                clear_unlocked(&self.validators()),
                clear_unlocked(&self.embedding()),
                clear_unlocked(&self.reranker()),
                clear_unlocked(&self.tokenizer()),
                clear_unlocked(&self.renderers()),
            ]
        };
        results.into_iter().collect()
    }

    /// A set that shares no state with the default set and registers no built-in post-processor.
    #[cfg(test)]
    pub(crate) fn isolated() -> Arc<Self> {
        Arc::new(Self {
            ocr: LazyLock::new(|| Arc::new(RwLock::new(OcrBackendRegistry::new()))),
            embedding: LazyLock::new(|| Arc::new(RwLock::new(EmbeddingBackendRegistry::new()))),
            reranker: LazyLock::new(|| Arc::new(RwLock::new(RerankerBackendRegistry::new()))),
            tokenizer: LazyLock::new(|| Arc::new(RwLock::new(TokenizerBackendRegistry::new()))),
            extractors: LazyLock::new(|| Arc::new(RwLock::new(DocumentExtractorRegistry::new()))),
            processors: LazyLock::new(|| Arc::new(RwLock::new(PostProcessorRegistry::new()))),
            validators: LazyLock::new(|| Arc::new(RwLock::new(ValidatorRegistry::new()))),
            renderers: LazyLock::new(|| Arc::new(RwLock::new(RendererRegistry::new()))),
            lifecycle: ProcessorLifecycle::new(false),
            extractors_initialized: OnceCell::new(),
            cache_identity: None,
        })
    }

    /// A set of its own with the built-ins, whose extractions are cached. A test that observes the
    /// cache uses one, because a plugin another test registers in the default set turns the default
    /// set's caching off.
    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn cached_for_test() -> Self {
        Self::new()
            .expect("the built-ins register")
            .with_cache_identity("cached-test-set")
    }

    /// A set of its own whose only OCR backend is `backend`. As any caller's backend does, it turns
    /// caching off.
    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn with_only_ocr_backend(backend: Arc<dyn OcrBackend>) -> Arc<Self> {
        let set = Self::without_ocr_backends();
        set.register_ocr_backend(backend).expect("the test backend registers");
        set
    }

    /// [`PluginSet::with_only_ocr_backend`] whose results are cached, for a test that observes the
    /// cache: the set's cache identity stands for `backend`.
    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn with_cached_ocr_stand_in(backend: Arc<dyn OcrBackend>) -> Arc<Self> {
        let set = Self::with_only_ocr_backend(backend);
        set.ocr().write().identified_for_test = true;
        set
    }

    /// A set of its own with the built-ins and `backends` beside them.
    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn with_ocr_backends<const N: usize>(backends: [Arc<dyn OcrBackend>; N]) -> Arc<Self> {
        let set = Self::cached_for_test();
        for backend in backends {
            set.register_ocr_backend(backend).expect("the test backend registers");
        }
        Arc::new(set)
    }

    /// [`PluginSet::cached_for_test`] with no OCR backend.
    #[cfg(test)]
    #[allow(dead_code)]
    pub(crate) fn without_ocr_backends() -> Arc<Self> {
        let mut set = Self::cached_for_test();
        set.ocr = LazyLock::new(|| Arc::new(RwLock::new(OcrBackendRegistry::new_empty())));
        Arc::new(set)
    }

    pub(crate) fn ocr(&self) -> Arc<RwLock<OcrBackendRegistry>> {
        Arc::clone(&self.ocr)
    }

    pub(crate) fn embedding(&self) -> Arc<RwLock<EmbeddingBackendRegistry>> {
        Arc::clone(&self.embedding)
    }

    pub(crate) fn reranker(&self) -> Arc<RwLock<RerankerBackendRegistry>> {
        Arc::clone(&self.reranker)
    }

    pub(crate) fn tokenizer(&self) -> Arc<RwLock<TokenizerBackendRegistry>> {
        Arc::clone(&self.tokenizer)
    }

    pub(crate) fn extractors(&self) -> Arc<RwLock<DocumentExtractorRegistry>> {
        Arc::clone(&self.extractors)
    }

    pub(crate) fn processors(&self) -> Arc<RwLock<PostProcessorRegistry>> {
        Arc::clone(&self.processors)
    }

    pub(crate) fn validators(&self) -> Arc<RwLock<ValidatorRegistry>> {
        Arc::clone(&self.validators)
    }

    pub(crate) fn renderers(&self) -> Arc<RwLock<RendererRegistry>> {
        Arc::clone(&self.renderers)
    }
}

/// Plugin names only. A registry that is locked for writing shows as `None`.
impl std::fmt::Debug for PluginSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginSet")
            .field("ocr", &self.ocr.try_read().map(|registry| registry.list()))
            .field("embedding", &self.embedding.try_read().map(|registry| registry.list()))
            .field("reranker", &self.reranker.try_read().map(|registry| registry.list()))
            .field("tokenizer", &self.tokenizer.try_read().map(|registry| registry.list()))
            .field(
                "extractors",
                &self.extractors.try_read().map(|registry| registry.list()),
            )
            .field(
                "processors",
                &self.processors.try_read().map(|registry| registry.list()),
            )
            .field(
                "validators",
                &self.validators.try_read().map(|registry| registry.list()),
            )
            .field("renderers", &self.renderers.try_read().map(|registry| registry.list()))
            .finish()
    }
}

#[cfg(test)]
impl crate::core::config::ExtractionConfig {
    /// This configuration resolving its plugins from `plugins`.
    #[allow(dead_code)]
    pub(crate) fn with_plugin_set(mut self, plugins: Arc<PluginSet>) -> Self {
        self.runtime.plugins = Some(plugins);
        self
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn same_registries(left: &PluginSet, right: &PluginSet) -> [bool; 8] {
        [
            Arc::ptr_eq(&left.ocr(), &right.ocr()),
            Arc::ptr_eq(&left.embedding(), &right.embedding()),
            Arc::ptr_eq(&left.reranker(), &right.reranker()),
            Arc::ptr_eq(&left.tokenizer(), &right.tokenizer()),
            Arc::ptr_eq(&left.extractors(), &right.extractors()),
            Arc::ptr_eq(&left.processors(), &right.processors()),
            Arc::ptr_eq(&left.validators(), &right.validators()),
            Arc::ptr_eq(&left.renderers(), &right.renderers()),
        ]
    }

    #[test]
    fn the_default_set_serves_the_process_registries() {
        let set = default_plugin_set();

        assert!(Arc::ptr_eq(&set.ocr(), &OCR_BACKEND_REGISTRY));
        assert!(Arc::ptr_eq(&set.embedding(), &EMBEDDING_BACKEND_REGISTRY));
        assert!(Arc::ptr_eq(&set.reranker(), &RERANKER_BACKEND_REGISTRY));
        assert!(Arc::ptr_eq(&set.tokenizer(), &TOKENIZER_BACKEND_REGISTRY));
        assert!(Arc::ptr_eq(&set.extractors(), &DOCUMENT_EXTRACTOR_REGISTRY));
        assert!(Arc::ptr_eq(&set.processors(), &POST_PROCESSOR_REGISTRY));
        assert!(Arc::ptr_eq(&set.validators(), &VALIDATOR_REGISTRY));
        assert!(Arc::ptr_eq(&set.renderers(), &RENDERER_REGISTRY));
    }

    #[test]
    fn an_isolated_set_shares_no_registry_with_the_default_set() {
        let isolated = PluginSet::isolated();

        assert_eq!(same_registries(&isolated, default_plugin_set()), [false; 8]);
        assert_eq!(same_registries(&isolated, &isolated), [true; 8]);
    }

    #[test]
    fn seeding_an_isolated_set_fills_only_its_own_extractors() {
        let isolated = PluginSet::isolated();
        let mut built_ins = DocumentExtractorRegistry::new();
        crate::extractors::register_built_ins(&mut built_ins).unwrap();
        let sorted = |mut names: Vec<String>| {
            names.sort();
            names
        };

        crate::extractors::seed_once(&isolated).unwrap();

        assert_eq!(sorted(isolated.extractors().read().list()), sorted(built_ins.list()));
        assert!(isolated.extractors_initialized.get().is_some());
    }

    #[test]
    fn a_new_set_shares_no_registry_with_the_default_set() {
        let set = PluginSet::new().unwrap();

        assert_eq!(same_registries(&set, default_plugin_set()), [false; 8]);
        assert!(!set.is_default());
        assert!(default_plugin_set().is_default());
        assert!(!set.processors().read().has_custom(), "built-ins are not custom");
        assert_eq!(set.list_validators(), Vec::<String>::new());
    }

    #[test]
    fn shutting_down_a_set_reaches_its_own_plugins() {
        let set = PluginSet::new().unwrap();
        let shutdowns = Arc::new(AtomicUsize::new(0));
        set.register_post_processor(Arc::new(CountingShutdown(Arc::clone(&shutdowns))))
            .unwrap();
        set.register_validator(Arc::new(CountingShutdown(Arc::clone(&shutdowns))))
            .unwrap();
        set.register_ocr_backend(Arc::new(CountingShutdown(Arc::clone(&shutdowns))))
            .unwrap();

        set.shutdown_all().unwrap();

        assert_eq!(shutdowns.load(Ordering::SeqCst), 3);
        assert_eq!(set.list_ocr_backends(), Vec::<String>::new());
        assert_eq!(set.list_post_processors(), Vec::<String>::new());
        assert_eq!(set.list_validators(), Vec::<String>::new());
    }

    #[test]
    fn an_ocr_backend_of_a_set_stays_in_it() {
        let set = PluginSet::new().unwrap();
        let shutdowns = Arc::new(AtomicUsize::new(0));
        let plugin = || Arc::new(CountingShutdown(Arc::clone(&shutdowns)));
        let name = "counting-shutdown".to_string();

        set.register_ocr_backend(plugin()).unwrap();
        set.register_ocr_backend(plugin()).expect_err("the name is in use");

        assert!(set.list_ocr_backends().contains(&name));
        assert!(!OCR_BACKEND_REGISTRY.read().list().contains(&name));
        assert!(set.replace_ocr_backend(plugin()).unwrap());
        set.unregister_ocr_backend(&name).unwrap();
        assert_eq!(shutdowns.load(Ordering::SeqCst), 2);
        assert!(!set.list_ocr_backends().contains(&name));
    }

    #[test]
    fn a_name_taken_in_a_set_is_rejected_until_replaced() {
        let set = PluginSet::new().unwrap();
        let shutdowns = Arc::new(AtomicUsize::new(0));
        let plugin = || Arc::new(CountingShutdown(Arc::clone(&shutdowns)));
        set.register_post_processor(plugin()).unwrap();

        set.register_post_processor(plugin()).expect_err("the name is in use");
        assert_eq!(shutdowns.load(Ordering::SeqCst), 0);
        assert!(set.replace_post_processor(plugin()).unwrap());

        assert_eq!(shutdowns.load(Ordering::SeqCst), 1);
        set.unregister_post_processor("counting-shutdown").unwrap();
        assert!(!set.list_post_processors().contains(&"counting-shutdown".to_string()));
    }

    #[test]
    fn an_embedding_reranker_tokenizer_or_renderer_of_a_set_stays_in_it() {
        let set = PluginSet::new().unwrap();
        let shutdowns = Arc::new(AtomicUsize::new(0));
        let plugin = || Arc::new(CountingShutdown(Arc::clone(&shutdowns)));
        let name = "counting-shutdown".to_string();

        set.register_embedding_backend(plugin()).unwrap();
        set.register_reranker_backend(plugin()).unwrap();
        set.register_tokenizer_backend(plugin()).unwrap();
        set.register_renderer(plugin()).unwrap();

        assert_eq!(set.list_embedding_backends(), vec![name.clone()]);
        assert_eq!(set.list_reranker_backends(), vec![name.clone()]);
        assert_eq!(set.list_tokenizer_backends(), vec![name.clone()]);
        assert!(set.list_renderers().contains(&name));
        assert!(!EMBEDDING_BACKEND_REGISTRY.read().list().contains(&name));
        assert!(!RERANKER_BACKEND_REGISTRY.read().list().contains(&name));
        assert!(!TOKENIZER_BACKEND_REGISTRY.read().list().contains(&name));
        assert!(!RENDERER_REGISTRY.read().list().contains(&name));

        assert!(set.replace_embedding_backend(plugin()).unwrap());
        assert!(set.replace_reranker_backend(plugin()).unwrap());
        assert!(set.replace_tokenizer_backend(plugin()).unwrap());
        assert!(set.replace_renderer(plugin()).unwrap());
        assert_eq!(shutdowns.load(Ordering::SeqCst), 4);

        set.unregister_embedding_backend(&name).unwrap();
        set.unregister_reranker_backend(&name).unwrap();
        set.unregister_tokenizer_backend(&name).unwrap();
        set.unregister_renderer(&name).unwrap();
        assert_eq!(shutdowns.load(Ordering::SeqCst), 8);
        assert_eq!(set.list_embedding_backends(), Vec::<String>::new());
        assert_eq!(set.list_reranker_backends(), Vec::<String>::new());
        assert_eq!(set.list_tokenizer_backends(), Vec::<String>::new());
        assert!(!set.list_renderers().contains(&name));
    }

    #[test]
    fn a_built_in_extractor_name_is_taken_before_the_first_extraction() {
        let set = PluginSet::new().unwrap();

        set.register_document_extractor(Arc::new(NamedPlainText))
            .expect_err("the built-in holds the name");

        assert!(
            set.list_document_extractors()
                .contains(&"plain-text-extractor".to_string())
        );
    }

    #[test]
    fn replacing_a_built_in_extractor_stays_in_its_set() {
        let set = PluginSet::new().unwrap();

        assert!(set.replace_document_extractor(Arc::new(NamedPlainText)).unwrap());

        let own = set.extractors().read().get(SET_TEST_MIME).unwrap();
        assert_eq!(own.name(), "plain-text-extractor");
        assert!(DOCUMENT_EXTRACTOR_REGISTRY.read().get(SET_TEST_MIME).is_err());
    }

    #[test]
    fn a_built_in_extractor_unregistered_before_the_first_extraction_stays_removed() {
        let set = PluginSet::new().unwrap();

        set.unregister_document_extractor("plain-text-extractor").unwrap();
        crate::extractors::ensure_initialized_in(&set).unwrap();

        let names = set.list_document_extractors();
        assert!(!names.is_empty());
        assert!(!names.contains(&"plain-text-extractor".to_string()), "{names:?}");
    }

    #[test]
    fn a_validator_of_a_set_can_be_replaced_and_unregistered() {
        let set = PluginSet::new().unwrap();
        let shutdowns = Arc::new(AtomicUsize::new(0));
        let plugin = || Arc::new(CountingShutdown(Arc::clone(&shutdowns)));
        set.register_validator(plugin()).unwrap();

        assert!(set.replace_validator(plugin()).unwrap());
        assert_eq!(set.list_validators(), vec!["counting-shutdown".to_string()]);
        set.unregister_validator("counting-shutdown").unwrap();

        assert_eq!(set.list_validators(), Vec::<String>::new());
        assert_eq!(shutdowns.load(Ordering::SeqCst), 2);
    }

    const SET_TEST_MIME: &str = "application/x-plugin-set-test";

    /// A caller's extractor under the name of a built-in one.
    struct NamedPlainText;

    impl crate::plugins::Plugin for NamedPlainText {
        fn name(&self) -> &str {
            "plain-text-extractor"
        }
    }

    #[async_trait::async_trait]
    impl DocumentExtractor for NamedPlainText {
        async fn extract(
            &self,
            _input: crate::core::config::ExtractInput,
            _config: &crate::core::config::ExtractionConfig,
        ) -> Result<crate::types::ExtractedDocument> {
            Ok(crate::types::ExtractedDocument::default())
        }

        fn supported_mime_types(&self) -> &[&str] {
            &[SET_TEST_MIME]
        }
    }

    struct CountingShutdown(Arc<AtomicUsize>);

    #[async_trait::async_trait]
    impl EmbeddingBackend for CountingShutdown {
        fn dimensions(&self) -> usize {
            1
        }

        async fn embed(&self, texts: Vec<String>) -> Result<Vec<Vec<f32>>> {
            Ok(vec![vec![1.0]; texts.len()])
        }
    }

    #[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
    #[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
    impl RerankerBackend for CountingShutdown {
        async fn rerank(&self, _query: String, documents: Vec<String>) -> Result<Vec<f32>> {
            Ok(vec![1.0; documents.len()])
        }
    }

    impl TokenizerBackend for CountingShutdown {
        fn count_tokens(&self, text: &str) -> usize {
            text.len()
        }
    }

    impl Renderer for CountingShutdown {}

    #[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
    #[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
    impl OcrBackend for CountingShutdown {
        fn backend_type(&self) -> crate::plugins::OcrBackendType {
            crate::plugins::OcrBackendType::Custom
        }

        fn supports_language(&self, _: &str) -> bool {
            true
        }

        async fn process_image(
            &self,
            _: &[u8],
            _: &crate::core::config::OcrConfig,
        ) -> Result<crate::types::ExtractedDocument> {
            Ok(crate::types::ExtractedDocument::default())
        }
    }

    impl crate::plugins::Plugin for CountingShutdown {
        fn name(&self) -> &str {
            "counting-shutdown"
        }

        fn shutdown(&self) -> Result<()> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[async_trait::async_trait]
    impl PostProcessor for CountingShutdown {
        async fn process(
            &self,
            _result: &mut crate::types::ExtractedDocument,
            _config: &crate::core::config::ExtractionConfig,
        ) -> Result<()> {
            Ok(())
        }

        fn processing_stage(&self) -> crate::plugins::ProcessingStage {
            crate::plugins::ProcessingStage::Late
        }
    }

    #[async_trait::async_trait]
    impl Validator for CountingShutdown {
        async fn validate(
            &self,
            _result: &crate::types::ExtractedDocument,
            _config: &crate::core::config::ExtractionConfig,
        ) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn debug_lists_the_registered_names_and_marks_a_locked_registry() {
        let isolated = PluginSet::isolated();

        let processors = isolated.processors();
        let _write = processors.write();
        let printed = format!("{isolated:?}");

        assert!(printed.contains("validators: Some([])"), "{printed}");
        assert!(printed.contains("processors: None"), "{printed}");
    }
}

//! Plugin registration and discovery.
//!
//! This module provides registries for managing plugins of different types.
//! Each plugin type (OcrBackend, DocumentExtractor, etc.) has its own registry
//! with type-safe registration and lookup.

mod embedding;
mod extractor;
mod named;
mod ocr;
mod processor;
mod renderer;
mod reranker;
mod tokenizer;
mod validator;

pub use embedding::EmbeddingBackendRegistry;
pub(crate) use embedding::RegisteredBackend;
pub use extractor::DocumentExtractorRegistry;
pub(crate) use extractor::RegisteredDocumentExtractor;
pub(crate) use named::{
    clear_gated, clear_unlocked, register_gated, register_unlocked, replace_gated, replace_unlocked, unregister_gated,
    unregister_unlocked,
};
pub use ocr::OcrBackendRegistry;
#[cfg(any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline"))]
pub(crate) use ocr::ocr_backend_answers_in_markdown;
pub(crate) use ocr::{builtin_ocr_backend_names, canonical_ocr_backend_name};
pub use processor::PostProcessorRegistry;
pub(crate) use renderer::RegisteredRenderer;
pub use renderer::RendererRegistry;
// ~keep Read only by the redaction engine and the PDF extractor; see
// `renderer::DOCX_RENDERER_NAME` (GH#1951).
#[allow(unused_imports)]
pub(crate) use renderer::{holds_encoded_package, renders_structure};
pub use reranker::RerankerBackendRegistry;
pub use tokenizer::TokenizerBackendRegistry;
pub use validator::ValidatorRegistry;

use crate::plugins::set::default_plugin_set;
use crate::{Result, XbergError};
use parking_lot::RwLock;
use std::sync::Arc;
use std::sync::LazyLock;

/// Validate a plugin name before registration.
///
/// # Rules
///
/// - Name cannot be empty
/// - Name cannot contain whitespace
/// - Name should follow kebab-case convention (lowercase with hyphens)
///
/// # Errors
///
/// Returns `ValidationError` if the name is invalid.
pub(super) fn validate_plugin_name(name: &str) -> Result<()> {
    if name.is_empty() {
        return Err(XbergError::Validation {
            message: "Plugin name cannot be empty".to_string(),
            source: None,
        });
    }

    if name.contains(char::is_whitespace) {
        return Err(XbergError::Validation {
            message: format!("Plugin name '{}' cannot contain whitespace", name),
            source: None,
        });
    }

    Ok(())
}

/// Global OCR backend registry singleton.
pub static OCR_BACKEND_REGISTRY: LazyLock<Arc<RwLock<OcrBackendRegistry>>> =
    LazyLock::new(|| Arc::new(RwLock::new(OcrBackendRegistry::new())));

/// Global embedding backend registry singleton.
pub static EMBEDDING_BACKEND_REGISTRY: LazyLock<Arc<RwLock<EmbeddingBackendRegistry>>> =
    LazyLock::new(|| Arc::new(RwLock::new(EmbeddingBackendRegistry::new())));

/// Global reranker backend registry singleton.
///
pub static RERANKER_BACKEND_REGISTRY: LazyLock<Arc<RwLock<RerankerBackendRegistry>>> =
    LazyLock::new(|| Arc::new(RwLock::new(RerankerBackendRegistry::new())));

/// Global tokenizer backend registry singleton.
pub static TOKENIZER_BACKEND_REGISTRY: LazyLock<Arc<RwLock<TokenizerBackendRegistry>>> =
    LazyLock::new(|| Arc::new(RwLock::new(TokenizerBackendRegistry::new())));

/// Global document extractor registry singleton.
pub static DOCUMENT_EXTRACTOR_REGISTRY: LazyLock<Arc<RwLock<DocumentExtractorRegistry>>> =
    LazyLock::new(|| Arc::new(RwLock::new(DocumentExtractorRegistry::new())));

/// Global post-processor registry singleton.
pub static POST_PROCESSOR_REGISTRY: LazyLock<Arc<RwLock<PostProcessorRegistry>>> =
    LazyLock::new(|| Arc::new(RwLock::new(PostProcessorRegistry::new())));

/// Global validator registry singleton.
pub static VALIDATOR_REGISTRY: LazyLock<Arc<RwLock<ValidatorRegistry>>> =
    LazyLock::new(|| Arc::new(RwLock::new(ValidatorRegistry::new())));

/// Global renderer registry singleton.
pub static RENDERER_REGISTRY: LazyLock<Arc<RwLock<RendererRegistry>>> =
    LazyLock::new(|| Arc::new(RwLock::new(RendererRegistry::new())));

#[cfg(all(test, feature = "pdf", feature = "ocr-pipeline"))]
tokio::task_local! {
    static TEST_OCR_BACKEND_REGISTRY: Arc<RwLock<OcrBackendRegistry>>;
}

#[cfg(all(test, feature = "pdf", feature = "ocr-pipeline"))]
pub(crate) async fn with_test_ocr_backend<F: std::future::Future>(
    backend: Arc<dyn crate::plugins::OcrBackend>,
    future: F,
) -> F::Output {
    let mut registry = OcrBackendRegistry::new_empty();
    registry.register(backend).expect("register isolated test backend");
    TEST_OCR_BACKEND_REGISTRY
        .scope(Arc::new(RwLock::new(registry)), future)
        .await
}

#[cfg(all(test, feature = "pdf", feature = "ocr-pipeline", feature = "tokio-runtime"))]
pub(crate) fn inherit_test_ocr_backend<F: std::future::Future>(
    future: F,
) -> impl std::future::Future<Output = F::Output> {
    let registry = TEST_OCR_BACKEND_REGISTRY.try_with(Arc::clone).ok();
    async move {
        match registry {
            Some(registry) => TEST_OCR_BACKEND_REGISTRY.scope(registry, future).await,
            None => future.await,
        }
    }
}

/// Runs `work` with an OCR registry that holds no backend, in this thread only.
#[cfg(all(test, feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
pub(crate) fn without_test_ocr_backends<R>(work: impl FnOnce() -> R) -> R {
    TEST_OCR_BACKEND_REGISTRY.sync_scope(Arc::new(RwLock::new(OcrBackendRegistry::new_empty())), work)
}

/// Carries the test registry of the calling task into `work`, which runs on another thread.
#[cfg(all(test, feature = "pdf", feature = "ocr-pipeline", feature = "tokio-runtime"))]
pub(crate) fn carry_test_ocr_backend<R, W>(work: W) -> impl FnOnce() -> R + Send + 'static
where
    W: FnOnce() -> R + Send + 'static,
{
    let registry = TEST_OCR_BACKEND_REGISTRY.try_with(Arc::clone).ok();
    move || match registry {
        Some(registry) => TEST_OCR_BACKEND_REGISTRY.sync_scope(registry, work),
        None => work(),
    }
}

/// Get the global OCR backend registry.
#[cfg_attr(alef, alef(skip))]
pub fn get_ocr_backend_registry() -> Arc<RwLock<OcrBackendRegistry>> {
    #[cfg(all(test, feature = "pdf", feature = "ocr-pipeline"))]
    if let Ok(registry) = TEST_OCR_BACKEND_REGISTRY.try_with(Arc::clone) {
        return registry;
    }
    default_plugin_set().ocr()
}

/// Whether the OCR backend an AUTOMATIC trigger would use is actually registered.
///
/// `ocr-pipeline` can be enabled with no backend at all -- `ocr` implies
/// `ocr-pipeline`, not the reverse -- and a host application can clear the registry at
/// runtime. In such a build an automatic trigger has nothing to run, and attempting it
/// turned an ordinary extraction that never requested OCR into a hard `Plugin` error
/// naming a backend the caller never chose.
///
/// EXPLICIT requests deliberately do not consult this. `force_ocr`, `force_ocr_pages`,
/// `ocr_inline_images` and a caller-supplied `ocr` config all asked for something this
/// build cannot do, and must be told so rather than silently given native text. The
/// `ocr_*` opt-ins on `ExtractionConfig` (GH#1752) are automatic triggers for this
/// purpose: they name a behaviour, not a backend, so they consult this like any other.
///
/// A configured pipeline resolves each of its own stage backends internally, so this
/// reports available for it and leaves that route's behaviour unchanged. See GH#1610. ~keep
///
/// Lives here rather than in `extractors/pdf` because the PDF page routes and the
/// container embedded-image route (`extraction::image_ocr`) must answer this one
/// question the same way. ~keep
#[cfg(all(
    feature = "ocr-pipeline",
    any(feature = "pdf", all(feature = "ocr", feature = "tokio-runtime"))
))]
pub(crate) fn automatic_ocr_backend_is_registered() -> bool {
    let ocr_config = crate::core::config::OcrConfig::default();
    if ocr_config.pipeline.is_some() {
        return true;
    }
    let registry = get_ocr_backend_registry();
    let registry = registry.read();
    registry.get(&ocr_config.backend).is_ok()
}

/// Get the global embedding backend registry.
#[cfg_attr(alef, alef(skip))]
pub fn get_embedding_backend_registry() -> Arc<RwLock<EmbeddingBackendRegistry>> {
    default_plugin_set().embedding()
}

/// Get the global reranker backend registry.
///
#[cfg_attr(alef, alef(skip))]
pub fn get_reranker_backend_registry() -> Arc<RwLock<RerankerBackendRegistry>> {
    default_plugin_set().reranker()
}

/// Get the global tokenizer backend registry.
#[cfg_attr(alef, alef(skip))]
pub fn get_tokenizer_backend_registry() -> Arc<RwLock<TokenizerBackendRegistry>> {
    default_plugin_set().tokenizer()
}

/// Get the global document extractor registry.
#[cfg_attr(alef, alef(skip))]
pub fn get_document_extractor_registry() -> Arc<RwLock<DocumentExtractorRegistry>> {
    default_plugin_set().extractors()
}

/// Get the global post-processor registry.
#[cfg_attr(alef, alef(skip))]
pub fn get_post_processor_registry() -> Arc<RwLock<PostProcessorRegistry>> {
    default_plugin_set().processors()
}

/// Get the global validator registry.
#[cfg_attr(alef, alef(skip))]
pub fn get_validator_registry() -> Arc<RwLock<ValidatorRegistry>> {
    default_plugin_set().validators()
}

/// Get the global renderer registry.
#[cfg_attr(alef, alef(skip))]
pub fn get_renderer_registry() -> Arc<RwLock<RendererRegistry>> {
    default_plugin_set().renderers()
}

/// Setup/teardown support for tests that exercise a process-global plugin registry.
///
/// Each global registry is shared mutable state for the whole test binary, and every plugin type
/// exposes a `clear_*` function that wipes all of it. Tests for one registry live in several
/// modules, so unique per-test plugin names are not enough on their own: a `clear_*` call can
/// land between another test's registration and the assertion that reads the registry back, and a
/// test that panics mid-way leaves its plugin registered for whatever runs next. Both failure
/// modes are order- and timing-dependent, so they surface as flakes rather than reproducible
/// breaks.
#[cfg(test)]
pub(crate) mod test_support {
    /// Defines a guard type that serializes access to one global registry and leaves it empty on
    /// both entry and exit.
    ///
    /// Each registry gets its own lock, so this only serializes tests that explicitly acquire
    /// the *same* guard type against each other; tests for a different plugin type acquire a
    /// different lock and are unaffected. Critically, this lock is *not* held by, and does not
    /// serialize against, code paths that read the same global registry without acquiring this
    /// guard at all — for example a self-healing consumer that repopulates a registry only when
    /// it observes the registry as completely empty (see `extractors::ensure_initialized`), or
    /// one that checks for its own specific entry by name instead of emptiness (see
    /// `keywords::ensure_initialized`, #317: a `OnceCell`-guarded registrar that never re-runs
    /// once initialized would otherwise leave its plugin permanently missing after any later
    /// `PostProcessorRegistryGuard` cycle). A by-name check is more robust than an
    /// emptiness check when the registry is shared by unrelated registrants (post-processors
    /// include built-ins, the keyword extractor, etc.): a guard holding only foreign entries
    /// still reads as "my entry is missing" and self-heals correctly. An emptiness check does
    /// not have this property — while a guard is held with only mock/foreign entries
    /// registered, the registry is non-empty, so such a self-heal is skipped; any concurrently
    /// running, non-guarded consumer that expects the real registrations to be present can then
    /// fail. Either way, guard holders must therefore either register everything a concurrent
    /// unguarded consumer could need, or (better) avoid mutating the global registry at all and
    /// use a local `DocumentExtractorRegistry::new()` (or equivalent) instead.
    /// Maximum attempts before a registry clear is treated as genuinely stuck.
    const REGISTRY_CLEAR_ATTEMPTS: usize = 100;

    /// Delay between attempts, long enough for a concurrent extraction to drop its snapshot lease.
    const REGISTRY_CLEAR_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(20);

    /// Run a registry clear, retrying while it reports the registry is in use.
    ///
    /// `with_registration_update` refuses a lifecycle mutation whenever a processor snapshot lease
    /// is live, and documents that refusal as *retryable*. These guards serialize only against each
    /// other, so they cannot assume exclusivity: any non-`#[serial]` test in this binary may be
    /// mid-extraction and holding a lease. `.expect()`ing the refusal turned that ordinary race
    /// into a teardown failure attributed to whichever unrelated test happened to be running. ~keep
    pub(crate) fn retry_registry_clear(clear: impl Fn() -> crate::Result<()>) -> crate::Result<()> {
        for _ in 0..REGISTRY_CLEAR_ATTEMPTS {
            match clear() {
                Err(crate::XbergError::RegistryBusy { .. }) => {
                    std::thread::sleep(REGISTRY_CLEAR_RETRY_DELAY);
                }
                other => return other,
            }
        }
        clear()
    }

    macro_rules! registry_guard {
        ($guard:ident, $lock:ident, $clear:path, $what:literal) => {
            /// Holds this registry's lock for the lifetime of a test and leaves the registry
            /// empty both on entry and on exit, so every test sees a known-empty registry no
            /// matter what ran before it — and a failing assertion cannot leak a registration.
            // ~keep Liveness is configuration-dependent: the only consumers are compiled out on
            // narrow feature legs, so `-D dead-code` fires there and nowhere else. A hand-kept
            // union-of-consumers `cfg` is what drifted here and failed the 1.3.0 publish (GH#1951).
            #[allow(dead_code)]
            pub(crate) struct $guard(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

            #[allow(dead_code)]
            impl $guard {
                pub(crate) fn acquire() -> Self {
                    static $lock: std::sync::Mutex<()> = std::sync::Mutex::new(());
                    // A test that panics while holding the lock poisons it. The guarded data is
                    // `()`, so there is no inconsistent state to protect against and recovering
                    // is correct.
                    let lock = $lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    retry_registry_clear($clear).expect(concat!($what, " registry setup must succeed"));
                    Self(lock)
                }
            }

            impl Drop for $guard {
                fn drop(&mut self) {
                    // Runs before the inner `MutexGuard` field is dropped, so teardown still
                    // holds the lock and cannot race the next test's setup.
                    // While already unwinding, take a single attempt: the retry's sleeps would
                    // only delay the real failure that is being reported. ~keep
                    let cleared = if std::thread::panicking() {
                        $clear()
                    } else {
                        retry_registry_clear($clear)
                    };
                    // Panicking inside `drop` while the thread is already unwinding aborts the
                    // process and hides the assertion failure that caused it, so only surface a
                    // teardown error when the test itself passed.
                    if !std::thread::panicking() {
                        cleared.expect(concat!($what, " registry teardown must succeed"));
                    }
                }
            }
        };
    }

    registry_guard!(
        RerankerRegistryGuard,
        RERANKER_REGISTRY_LOCK,
        crate::plugins::clear_reranker_backends,
        "reranker"
    );
    registry_guard!(
        EmbeddingRegistryGuard,
        EMBEDDING_REGISTRY_LOCK,
        crate::plugins::clear_embedding_backends,
        "embedding"
    );
    registry_guard!(
        TokenizerRegistryGuard,
        TOKENIZER_REGISTRY_LOCK,
        crate::plugins::clear_tokenizer_backends,
        "tokenizer"
    );
    // The renderer registry is the one global registry seeded with built-ins, so its guard
    // restores those defaults instead of leaving it empty — an empty renderer registry would
    // break every later test that renders through the global registry.
    registry_guard!(
        RendererRegistryGuard,
        RENDERER_REGISTRY_LOCK,
        reset_renderers_to_defaults,
        "renderer"
    );

    fn reset_renderers_to_defaults() -> crate::Result<()> {
        let registry = super::get_renderer_registry();
        let mut registry = registry.write();
        registry.reset_to_defaults()
    }
    // `DocumentExtractorRegistryGuard` (which serialized tests via
    // `crate::plugins::clear_document_extractors`) was removed: it had no remaining callers
    // after the document-extractor tests were rewritten to use local
    // `DocumentExtractorRegistry` instances instead of mutating the global registry (see
    // `core::extractor::file::issue_217_fallback_tests` and `plugins::extractor::tests`). ~keep
    registry_guard!(
        PostProcessorRegistryGuard,
        POST_PROCESSOR_REGISTRY_LOCK,
        crate::plugins::clear_post_processors,
        "post-processor"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_global_registry_access() {
        let ocr_registry = get_ocr_backend_registry();
        let _ = ocr_registry.read().list();

        let extractor_registry = get_document_extractor_registry();
        let _ = extractor_registry.read().list();

        let processor_registry = get_post_processor_registry();
        let _ = processor_registry.read().list();

        let validator_registry = get_validator_registry();
        let _ = validator_registry.read().list();

        let renderer_registry = get_renderer_registry();
        let _ = renderer_registry.read().list();
    }
}

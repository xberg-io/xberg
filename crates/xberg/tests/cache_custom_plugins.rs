//! A plugin name does not identify what the plugin does, so no result is cached while a plugin the
//! caller registered can shape it.
#![cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serial_test::serial;
use xberg::core::config::{ExtractInput, ExtractionConfig, OcrConfig};
use xberg::engine::Engine;
use xberg::engine::seams::{CacheBackend, CacheKey};
use xberg::plugins::{
    DocumentExtractor, OcrBackend, OcrBackendType, Plugin, PluginSet, PostProcessor, ProcessingStage, Renderer,
    Validator, register_document_extractor, register_ocr_backend, register_post_processor, register_renderer,
    register_validator, unregister_document_extractor, unregister_ocr_backend, unregister_post_processor,
    unregister_renderer, unregister_validator,
};
use xberg::{ExtractedDocument, Result};

const PROCESSOR: &str = "cache-custom-processor";
const VALIDATOR: &str = "cache-custom-validator";
const EXTRACTOR: &str = "cache-custom-extractor";
const RENDERER: &str = "cache-custom-renderer";
const OCR_BACKEND: &str = "cache-custom-ocr";
#[cfg(feature = "chunking-tokenizers")]
const TOKENIZER: &str = "cache-custom-tokenizer";

#[derive(Default)]
struct RecordingCache {
    values: Mutex<HashMap<String, Vec<u8>>>,
    gets: AtomicUsize,
    puts: AtomicUsize,
    /// Runs during the lookup, which is after the key is derived.
    on_get: Option<Box<dyn Fn() -> Result<()> + Send + Sync>>,
}

impl RecordingCache {
    fn running_on_get(on_get: impl Fn() -> Result<()> + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            on_get: Some(Box::new(on_get)),
            ..Default::default()
        })
    }

    fn counts(&self) -> (usize, usize) {
        (self.gets.load(Ordering::SeqCst), self.puts.load(Ordering::SeqCst))
    }
}

#[async_trait]
impl CacheBackend for RecordingCache {
    async fn get(&self, key: &CacheKey<'_>) -> Result<Option<bytes::Bytes>> {
        self.gets.fetch_add(1, Ordering::SeqCst);
        if let Some(on_get) = &self.on_get {
            on_get()?;
        }
        Ok(self
            .values
            .lock()
            .unwrap()
            .get(key.digest)
            .cloned()
            .map(bytes::Bytes::from))
    }

    async fn put(&self, key: &CacheKey<'_>, value: Vec<u8>, _ttl: Option<std::time::Duration>) {
        self.puts.fetch_add(1, Ordering::SeqCst);
        self.values.lock().unwrap().insert(key.digest.to_string(), value);
    }
}

/// Unregisters every plugin of this file, also when an assertion fails.
struct Cleanup;

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = unregister_post_processor(PROCESSOR);
        let _ = unregister_validator(VALIDATOR);
        let _ = unregister_document_extractor(EXTRACTOR);
        let _ = unregister_renderer(RENDERER);
        let _ = unregister_ocr_backend(OCR_BACKEND);
        #[cfg(feature = "chunking-tokenizers")]
        let _ = xberg::plugins::unregister_tokenizer_backend(TOKENIZER);
    }
}

struct AppendingProcessor(&'static str);

impl Plugin for AppendingProcessor {
    fn name(&self) -> &str {
        PROCESSOR
    }
}

#[async_trait]
impl PostProcessor for AppendingProcessor {
    async fn process(&self, result: &mut ExtractedDocument, _config: &ExtractionConfig) -> Result<()> {
        result.content.push_str(self.0);
        Ok(())
    }

    fn processing_stage(&self) -> ProcessingStage {
        ProcessingStage::Late
    }
}

struct CountingValidator(Arc<AtomicUsize>);

impl Plugin for CountingValidator {
    fn name(&self) -> &str {
        VALIDATOR
    }
}

#[async_trait]
impl Validator for CountingValidator {
    async fn validate(&self, _result: &ExtractedDocument, _config: &ExtractionConfig) -> Result<()> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

struct UnusedExtractor;

impl Plugin for UnusedExtractor {
    fn name(&self) -> &str {
        EXTRACTOR
    }
}

#[async_trait]
impl DocumentExtractor for UnusedExtractor {
    async fn extract(&self, _input: ExtractInput, _config: &ExtractionConfig) -> Result<ExtractedDocument> {
        Ok(ExtractedDocument::default())
    }

    fn supported_mime_types(&self) -> &[&str] {
        &["application/x-cache-custom"]
    }
}

struct UnusedRenderer;

impl Plugin for UnusedRenderer {
    fn name(&self) -> &str {
        RENDERER
    }
}

impl Renderer for UnusedRenderer {}

struct UnusedOcrBackend;

impl Plugin for UnusedOcrBackend {
    fn name(&self) -> &str {
        OCR_BACKEND
    }
}

#[async_trait]
impl OcrBackend for UnusedOcrBackend {
    async fn process_image(&self, _image: &[u8], _config: &OcrConfig) -> Result<ExtractedDocument> {
        Ok(ExtractedDocument::default())
    }

    fn supports_language(&self, _language: &str) -> bool {
        true
    }

    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
}

fn engine_with(cache: &Arc<RecordingCache>) -> Engine {
    Engine::builder().with_cache_backend(cache.clone()).build()
}

fn caching_config() -> ExtractionConfig {
    ExtractionConfig {
        use_cache: true,
        ..Default::default()
    }
}

fn text_input() -> ExtractInput {
    ExtractInput::from_bytes(b"cached text".to_vec(), "text/plain", None)
}

async fn extract(engine: &Engine) -> String {
    let mut output = engine
        .extract(text_input(), &caching_config(), &Default::default())
        .await
        .expect("extraction succeeds");
    assert!(output.errors.is_empty(), "{:?}", output.errors);
    output.results.remove(0).content.trim_end().to_string()
}

async fn extract_batch(engine: &Engine, input: ExtractInput) -> ExtractedDocument {
    let mut output = engine
        .extract_batch(vec![input], &caching_config(), &Default::default())
        .await
        .expect("batch succeeds");
    assert!(output.errors.is_empty(), "{:?}", output.errors);
    output.results.remove(0)
}

#[tokio::test]
#[serial]
async fn a_replaced_custom_post_processor_runs_and_the_cache_is_not_consulted() {
    let _cleanup = Cleanup;
    let cache = Arc::new(RecordingCache::default());
    let engine = engine_with(&cache);

    register_post_processor(Arc::new(AppendingProcessor(" A"))).unwrap();
    assert!(extract(&engine).await.ends_with(" A"));
    unregister_post_processor(PROCESSOR).unwrap();
    register_post_processor(Arc::new(AppendingProcessor(" B"))).unwrap();
    assert!(extract(&engine).await.ends_with(" B"));

    assert_eq!(cache.counts(), (0, 0));
}

#[tokio::test]
#[serial]
async fn a_validator_registered_between_two_calls_runs_on_the_second() {
    let _cleanup = Cleanup;
    let cache = Arc::new(RecordingCache::default());
    let engine = engine_with(&cache);
    let calls = Arc::new(AtomicUsize::new(0));

    extract(&engine).await;
    assert_eq!(cache.counts(), (1, 1));
    register_validator(Arc::new(CountingValidator(Arc::clone(&calls)))).unwrap();
    extract(&engine).await;

    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(cache.counts(), (1, 1));
}

#[tokio::test]
#[serial]
async fn a_custom_extractor_renderer_or_ocr_backend_bypasses_the_cache() {
    let _cleanup = Cleanup;
    let cache = Arc::new(RecordingCache::default());
    let engine = engine_with(&cache);

    register_document_extractor(Arc::new(UnusedExtractor)).unwrap();
    extract(&engine).await;
    unregister_document_extractor(EXTRACTOR).unwrap();
    assert_eq!(cache.counts(), (0, 0), "extractor");

    register_renderer(Arc::new(UnusedRenderer)).unwrap();
    extract(&engine).await;
    unregister_renderer(RENDERER).unwrap();
    assert_eq!(cache.counts(), (0, 0), "renderer");

    register_ocr_backend(Arc::new(UnusedOcrBackend)).unwrap();
    extract(&engine).await;
    unregister_ocr_backend(OCR_BACKEND).unwrap();
    assert_eq!(cache.counts(), (0, 0), "OCR backend");
}

#[tokio::test]
#[serial]
async fn caching_resumes_once_every_custom_plugin_is_unregistered() {
    let _cleanup = Cleanup;
    let cache = Arc::new(RecordingCache::default());
    let engine = engine_with(&cache);

    register_post_processor(Arc::new(AppendingProcessor(" A"))).unwrap();
    extract(&engine).await;
    assert_eq!(cache.counts(), (0, 0));
    unregister_post_processor(PROCESSOR).unwrap();

    assert_eq!(extract(&engine).await, "cached text");
    assert_eq!(extract(&engine).await, "cached text");
    assert_eq!(cache.counts(), (2, 1));
}

#[tokio::test]
#[serial]
async fn a_validator_registered_during_extraction_keeps_the_result_out_of_the_cache() {
    let _cleanup = Cleanup;
    let calls = Arc::new(AtomicUsize::new(0));
    let registered = Arc::clone(&calls);
    let cache = RecordingCache::running_on_get(move || {
        register_validator(Arc::new(CountingValidator(Arc::clone(&registered))))
    });
    let engine = engine_with(&cache);

    extract(&engine).await;

    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(cache.counts(), (1, 0));
}

/// Leaves no custom plugin behind, so only the registration generation tells the change.
fn register_and_remove_a_validator() -> Result<()> {
    register_validator(Arc::new(CountingValidator(Arc::default())))?;
    unregister_validator(VALIDATOR)
}

#[tokio::test]
#[serial]
async fn a_registration_undone_during_extraction_keeps_the_result_out_of_the_cache() {
    let _cleanup = Cleanup;
    let cache = RecordingCache::running_on_get(register_and_remove_a_validator);
    let engine = engine_with(&cache);

    extract(&engine).await;

    assert_eq!(cache.counts(), (1, 0));
}

#[tokio::test]
#[serial]
async fn a_registration_undone_during_a_batch_keeps_the_result_out_of_the_cache() {
    let _cleanup = Cleanup;
    let undisturbed = Arc::new(RecordingCache::default());
    extract_batch(&engine_with(&undisturbed), text_input()).await;
    assert_eq!(undisturbed.counts(), (1, 1));

    let cache = RecordingCache::running_on_get(register_and_remove_a_validator);
    extract_batch(&engine_with(&cache), text_input()).await;

    assert_eq!(cache.counts(), (1, 0));
}

#[tokio::test]
#[serial]
async fn a_plugin_registered_and_removed_during_extraction_keeps_the_result_out_of_the_cache() {
    type Registration = (&'static str, fn() -> Result<()>);
    let registrations: [Registration; 3] = [
        ("extractor", || {
            register_document_extractor(Arc::new(UnusedExtractor))?;
            unregister_document_extractor(EXTRACTOR)
        }),
        ("renderer", || {
            register_renderer(Arc::new(UnusedRenderer))?;
            unregister_renderer(RENDERER)
        }),
        ("OCR backend", || {
            register_ocr_backend(Arc::new(UnusedOcrBackend))?;
            unregister_ocr_backend(OCR_BACKEND)
        }),
    ];
    let _cleanup = Cleanup;

    for (kind, register_and_remove) in registrations {
        let cache = RecordingCache::running_on_get(register_and_remove);

        extract(&engine_with(&cache)).await;

        assert_eq!(cache.counts(), (1, 0), "{kind}");
    }
}

#[tokio::test]
#[serial]
async fn a_plugin_set_is_cached_only_under_a_cache_identity() {
    let cache = Arc::new(RecordingCache::default());
    let engine = |identity: Option<&str>| {
        let plugins = PluginSet::new().unwrap();
        plugins
            .register_post_processor(Arc::new(AppendingProcessor(" A")))
            .unwrap();
        let plugins = match identity {
            Some(identity) => plugins.with_cache_identity(identity),
            None => plugins,
        };
        Engine::builder()
            .with_cache_backend(cache.clone())
            .with_plugins(Arc::new(plugins))
            .unwrap()
            .build()
    };

    assert!(extract(&engine(None)).await.ends_with(" A"));
    assert_eq!(cache.counts(), (0, 0));

    let identified = engine(Some("appends-a"));
    assert!(extract(&identified).await.ends_with(" A"));
    assert!(extract(&identified).await.ends_with(" A"));
    assert_eq!(cache.counts(), (2, 1));

    assert_eq!(extract(&engine_with(&cache)).await, "cached text");
    assert_eq!(cache.counts(), (3, 2), "the default set has an entry of its own");
}

#[cfg(feature = "ner")]
#[tokio::test]
#[serial]
async fn registering_a_built_in_post_processor_again_keeps_results_cacheable() {
    let cache = Arc::new(RecordingCache::default());
    let engine = engine_with(&cache);

    xberg::plugins::processor::builtin::ner::register().unwrap();
    extract(&engine).await;
    extract(&engine).await;
    let counts = cache.counts();
    // Restores the built-ins for the tests that run after this one.
    xberg::plugins::clear_post_processors().unwrap();

    assert_eq!(counts, (2, 1));
}

#[cfg(feature = "chunking-tokenizers")]
mod tokenizer_registered_during_extraction {
    use xberg::plugins::{TokenizerBackend, register_tokenizer_backend};
    use xberg::{ChunkSizing, ChunkerType, ChunkingConfig, FileExtractionConfig};

    use super::*;

    struct WordTokenizer;

    impl Plugin for WordTokenizer {
        fn name(&self) -> &str {
            TOKENIZER
        }
    }

    impl TokenizerBackend for WordTokenizer {
        fn count_tokens(&self, text: &str) -> usize {
            text.split_whitespace().count().max(1)
        }
    }

    fn chunking() -> ChunkingConfig {
        ChunkingConfig {
            max_size: 20,
            overlap: 0,
            chunker_type: ChunkerType::Text,
            sizing: ChunkSizing::Tokenizer {
                model: TOKENIZER.to_string(),
                cache_dir: None,
            },
            ..Default::default()
        }
    }

    fn cache_registering_the_tokenizer() -> Arc<RecordingCache> {
        RecordingCache::running_on_get(|| register_tokenizer_backend(Arc::new(WordTokenizer)))
    }

    #[tokio::test]
    #[serial]
    async fn the_result_it_shaped_is_not_cached() {
        let _cleanup = Cleanup;
        let cache = cache_registering_the_tokenizer();
        let config = ExtractionConfig {
            chunking: Some(chunking()),
            ..caching_config()
        };

        let output = engine_with(&cache)
            .extract(text_input(), &config, &Default::default())
            .await
            .expect("extraction succeeds");

        assert_eq!(output.results[0].chunks.as_ref().map(Vec::len), Some(1));
        assert_eq!(cache.counts(), (1, 0));
    }

    #[tokio::test]
    #[serial]
    async fn removing_it_again_before_publication_does_not_publish_the_result() {
        let _cleanup = Cleanup;
        let cache = RecordingCache::running_on_get(|| {
            register_tokenizer_backend(Arc::new(WordTokenizer))?;
            xberg::plugins::unregister_tokenizer_backend(TOKENIZER)
        });

        extract(&engine_with(&cache)).await;

        assert_eq!(cache.counts(), (1, 0));
    }

    #[tokio::test]
    #[serial]
    async fn a_batch_input_that_selects_it_by_override_is_not_cached() {
        let _cleanup = Cleanup;
        let cache = cache_registering_the_tokenizer();
        let mut input = text_input();
        input.config = Some(FileExtractionConfig {
            chunking: Some(chunking()),
            ..Default::default()
        });

        let document = extract_batch(&engine_with(&cache), input).await;

        assert_eq!(document.chunks.map(|chunks| chunks.len()), Some(1));
        assert_eq!(cache.counts(), (1, 0));
    }
}

#[cfg(feature = "quality")]
#[tokio::test]
#[serial]
async fn unregistering_a_built_in_post_processor_misses_the_cache() {
    let cache = Arc::new(RecordingCache::default());
    let engine = engine_with(&cache);

    extract(&engine).await;
    assert_eq!(cache.counts(), (1, 1));
    unregister_post_processor("quality-processing").unwrap();
    extract(&engine).await;
    let missed = cache.counts();
    extract(&engine).await;
    let repeated = cache.counts();
    // Restores the built-ins for the tests that run after this one.
    xberg::plugins::clear_post_processors().unwrap();

    assert_eq!(missed, (2, 2));
    assert_eq!(repeated, (3, 2));
}

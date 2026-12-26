use std::borrow::Cow;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;

use super::*;
#[cfg(feature = "chunking-tokenizers")]
use crate::core::config::ChunkSizing;
#[cfg(any(feature = "chunking-tokenizers", all(feature = "chunking", feature = "embeddings")))]
use crate::core::config::ChunkingConfig;
#[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
use crate::core::config::{EmbeddingConfig, EmbeddingModelType};
use crate::core::config::{FileExtractionConfig, OutputFormat, merge::merge_config_json};
use crate::core::extractor::cache_key::{
    config_fingerprint, has_custom_plugins, lifecycle_registry_generations, set_has_custom_plugins,
};
#[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
use crate::plugins::EmbeddingBackend;
#[cfg(feature = "reranker")]
use crate::plugins::RerankerBackend;
use crate::plugins::{
    DocumentExtractor, Plugin, PostProcessor, ProcessingStage, Renderer, TokenizerBackend, Validator,
};
use crate::types::ExtractedDocument;

const EXTRACTOR_CONTENT: &str = "from the isolated set";
const REJECTION: &str = "rejected by the isolated set";

fn engine_with(plugins: &Arc<PluginSet>) -> Engine {
    let mut engine = Engine::new_default();
    Arc::get_mut(&mut engine.inner)
        .expect("a new engine is not shared")
        .plugins = Arc::clone(plugins);
    engine
}

fn text_input() -> ExtractInput {
    ExtractInput::from_bytes(b"hello".to_vec(), "text/plain", None)
}

async fn content_of(engine: &Engine) -> String {
    let output = engine
        .extract(text_input(), &ExtractionConfig::default(), &Default::default())
        .await
        .expect("extraction succeeds");
    output.results[0].content.trim_end().to_string()
}

#[derive(Default)]
struct IsolatedExtractor {
    calls: AtomicUsize,
}

impl Plugin for IsolatedExtractor {
    fn name(&self) -> &str {
        "plugin-set-extractor"
    }
}

#[async_trait]
impl DocumentExtractor for IsolatedExtractor {
    async fn extract(&self, _input: ExtractInput, _config: &ExtractionConfig) -> Result<ExtractedDocument> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(ExtractedDocument {
            content: EXTRACTOR_CONTENT.to_string(),
            mime_type: Cow::Borrowed("text/plain"),
            ..Default::default()
        })
    }

    fn supported_mime_types(&self) -> &[&str] {
        &["text/plain"]
    }

    fn priority(&self) -> i32 {
        1000
    }
}

struct Suffix;

impl Plugin for Suffix {
    fn name(&self) -> &str {
        "plugin-set-suffix"
    }
}

#[async_trait]
impl PostProcessor for Suffix {
    async fn process(&self, result: &mut ExtractedDocument, _config: &ExtractionConfig) -> Result<()> {
        result.content = format!("{}|isolated", result.content.trim_end());
        Ok(())
    }

    fn processing_stage(&self) -> ProcessingStage {
        ProcessingStage::Early
    }
}

struct Reject;

impl Plugin for Reject {
    fn name(&self) -> &str {
        "plugin-set-reject"
    }
}

#[async_trait]
impl Validator for Reject {
    async fn validate(&self, _result: &ExtractedDocument, _config: &ExtractionConfig) -> Result<()> {
        Err(crate::XbergError::validation(REJECTION.to_string()))
    }
}

#[tokio::test]
async fn an_extractor_of_an_isolated_set_runs_only_for_its_engine() {
    let plugins = PluginSet::isolated();
    let extractor = Arc::new(IsolatedExtractor::default());
    plugins.extractors().write().register(extractor.clone()).unwrap();

    assert_eq!(content_of(&engine_with(&plugins)).await, EXTRACTOR_CONTENT);
    assert_eq!(content_of(&Engine::new_default()).await, "hello");
    assert_eq!(extractor.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_post_processor_of_an_isolated_set_runs_only_for_its_engine() {
    let plugins = PluginSet::isolated();
    plugins.processors().write().register(Arc::new(Suffix)).unwrap();

    assert_eq!(content_of(&engine_with(&plugins)).await, "hello|isolated");
    assert_eq!(content_of(&Engine::new_default()).await, "hello");
}

#[tokio::test]
async fn a_validator_of_an_isolated_set_runs_only_for_its_engine() {
    let plugins = PluginSet::isolated();
    plugins.validators().write().register(Arc::new(Reject)).unwrap();

    let error = engine_with(&plugins)
        .extract(text_input(), &ExtractionConfig::default(), &Default::default())
        .await
        .expect_err("the isolated validator rejects the result");

    assert!(error.to_string().contains(REJECTION), "{error}");
    assert_eq!(content_of(&Engine::new_default()).await, "hello");
}

#[tokio::test]
async fn a_batch_item_with_its_own_overrides_keeps_the_plugin_set() {
    let plugins = PluginSet::isolated();
    plugins.processors().write().register(Arc::new(Suffix)).unwrap();
    let mut overridden = text_input();
    overridden.config = Some(FileExtractionConfig::default());

    let output = engine_with(&plugins)
        .extract_batch(
            vec![text_input(), overridden],
            &ExtractionConfig::default(),
            &Default::default(),
        )
        .await
        .expect("batch extraction succeeds");

    let contents: Vec<&str> = output.results.iter().map(|result| result.content.trim_end()).collect();
    assert_eq!(contents, ["hello|isolated", "hello|isolated"]);
}

struct Append(&'static str);

impl Plugin for Append {
    fn name(&self) -> &str {
        "plugin-set-append"
    }
}

#[async_trait]
impl PostProcessor for Append {
    async fn process(&self, result: &mut ExtractedDocument, _config: &ExtractionConfig) -> Result<()> {
        result.content = format!("{}|{}", result.content.trim_end(), self.0);
        Ok(())
    }

    fn processing_stage(&self) -> ProcessingStage {
        ProcessingStage::Late
    }
}

#[tokio::test]
async fn two_built_engines_run_their_own_post_processor_of_one_name() {
    let build = |marker| {
        Engine::builder()
            .with_post_processor(Arc::new(Append(marker)))
            .unwrap()
            .build()
    };
    let (first, second) = (build("A"), build("B"));

    let (a, b) = tokio::join!(content_of(&first), content_of(&second));

    assert_eq!((a.as_str(), b.as_str()), ("hello|A", "hello|B"));
    assert_eq!(content_of(&Engine::new_default()).await, "hello");
    let default_names = default_plugin_set().list_post_processors();
    assert!(
        !default_names.contains(&"plugin-set-append".to_string()),
        "{default_names:?}"
    );
}

#[tokio::test]
async fn a_post_processor_replaces_the_one_of_the_given_set() {
    let plugins = Arc::new(PluginSet::new().unwrap());
    plugins.register_post_processor(Arc::new(Append("old"))).unwrap();

    let engine = Engine::builder()
        .with_plugins(Arc::clone(&plugins))
        .unwrap()
        .with_post_processor(Arc::new(Append("new")))
        .unwrap()
        .build();

    assert!(Arc::ptr_eq(engine.plugins(), &plugins));
    assert_eq!(content_of(&engine).await, "hello|new");
}

/// Records the digests an engine looks up and publishes.
#[derive(Default)]
struct DigestCache {
    gets: std::sync::Mutex<Vec<String>>,
    puts: std::sync::Mutex<Vec<String>>,
}

#[async_trait]
impl seams::CacheBackend for DigestCache {
    async fn get(&self, key: &seams::CacheKey<'_>) -> Result<Option<bytes::Bytes>> {
        self.gets.lock().unwrap().push(key.digest.to_string());
        Ok(None)
    }

    async fn put(&self, key: &seams::CacheKey<'_>, _value: Vec<u8>, _ttl: Option<std::time::Duration>) {
        self.puts.lock().unwrap().push(key.digest.to_string());
    }
}

const DEFAULT_SET_CACHE_CHILD_ROOT: &str = "XBERG_PLUGIN_SET_CACHE_CHILD";

/// Runs in a process of its own: a plugin another test registers in the default set turns the
/// default set's caching off.
#[test]
fn only_a_set_with_a_cache_identity_uses_the_cache() {
    let module = module_path!().split_once("::").expect("crate module prefix").1;
    let child = format!("{module}::only_a_set_with_a_cache_identity_uses_the_cache_child");
    crate::utils::test_support::run_child_test(&child, DEFAULT_SET_CACHE_CHILD_ROOT, "child", |_| {});
}

#[tokio::test]
#[ignore = "run in an isolated subprocess by the plugin-set cache test"]
async fn only_a_set_with_a_cache_identity_uses_the_cache_child() {
    if crate::utils::test_support::child_test_root(DEFAULT_SET_CACHE_CHILD_ROOT).is_none() {
        return;
    }
    let cache = Arc::new(DigestCache::default());
    let config = ExtractionConfig {
        use_cache: true,
        ..Default::default()
    };
    let engine = |plugins: Option<PluginSet>| {
        let builder = Engine::builder().with_cache_backend(cache.clone());
        match plugins {
            Some(plugins) => builder.with_plugins(Arc::new(plugins)).unwrap().build(),
            None => builder.build(),
        }
    };
    let identified = |identity: &str| PluginSet::new().unwrap().with_cache_identity(identity);

    engine(Some(PluginSet::new().unwrap()))
        .extract(text_input(), &config, &Default::default())
        .await
        .unwrap();
    assert_eq!(cache.gets.lock().unwrap().len(), 0);
    assert_eq!(cache.puts.lock().unwrap().len(), 0);

    for plugins in [None, Some(identified("one")), Some(identified("two"))] {
        engine(plugins)
            .extract(text_input(), &config, &Default::default())
            .await
            .unwrap();
    }

    let puts = cache.puts.lock().unwrap().clone();
    assert_eq!(
        puts.iter().collect::<std::collections::HashSet<_>>().len(),
        3,
        "{puts:?}"
    );
}

#[test]
fn override_resolution_and_merging_keep_the_plugin_set() {
    let plugins = PluginSet::isolated();
    let base = ExtractionConfig::default();
    let engine = engine_with(&plugins);
    let config = engine.call_config(&ExtractOptions::new(), &base).unwrap().into_owned();

    assert!(Arc::ptr_eq(config.plugins(), &plugins));
    let overridden = config.with_file_overrides(&FileExtractionConfig::default());
    assert!(Arc::ptr_eq(overridden.plugins(), &plugins));
    let merged = merge_config_json(&config, r#"{"use_cache": false}"#).unwrap();
    assert!(Arc::ptr_eq(merged.plugins(), &plugins));
    let nested = Engine::new_default()
        .call_config(&ExtractOptions::new(), &config)
        .unwrap();
    assert!(Arc::ptr_eq(nested.plugins(), &plugins));

    let untouched = Engine::new_default()
        .call_config(&ExtractOptions::new(), &base)
        .unwrap();
    assert!(untouched.runtime.plugins.is_none());
    assert!(Arc::ptr_eq(untouched.plugins(), default_plugin_set()));
}

#[test]
fn cache_generations_follow_the_registries_of_the_plugin_set() {
    let plugins = PluginSet::isolated();
    let before = lifecycle_registry_generations(&plugins);

    plugins.validators().write().register(Arc::new(Reject)).unwrap();
    let after = lifecycle_registry_generations(&plugins);

    // Post-processors, validators, extractors, OCR, renderers, tokenizers.
    assert_eq!([after[0], after[2]], [before[0], before[2]]);
    assert_ne!(after[1], before[1]);
    assert!(has_custom_plugins(&plugins));

    plugins.register_renderer(Arc::new(FixedRendering)).unwrap();
    plugins.register_tokenizer_backend(Arc::new(WordTokenizer)).unwrap();
    let with_retrieval = lifecycle_registry_generations(&plugins);

    assert_ne!(with_retrieval[4], after[4]);
    assert_ne!(with_retrieval[5], after[5]);
}

fn identified_set() -> Arc<PluginSet> {
    Arc::new(PluginSet::new().unwrap().with_cache_identity("identified"))
}

fn config_of(plugins: &Arc<PluginSet>, config: &ExtractionConfig) -> ExtractionConfig {
    engine_with(plugins)
        .call_config(&ExtractOptions::new(), config)
        .unwrap()
        .into_owned()
}

#[test]
fn a_custom_renderer_of_an_identified_set_turns_caching_off() {
    let plugins = identified_set();
    let config = config_of(&plugins, &ExtractionConfig::default());
    assert!(config_fingerprint(&config, None).is_some());
    assert!(!set_has_custom_plugins(&plugins));

    plugins.register_renderer(Arc::new(FixedRendering)).unwrap();

    assert!(set_has_custom_plugins(&plugins));
    assert!(config_fingerprint(&config, None).is_none());
}

#[cfg(feature = "chunking-tokenizers")]
#[test]
fn a_tokenizer_selected_from_an_identified_set_turns_caching_off() {
    let plugins = identified_set();
    plugins.register_tokenizer_backend(Arc::new(WordTokenizer)).unwrap();
    let base = ExtractionConfig {
        chunking: Some(ChunkingConfig {
            sizing: ChunkSizing::Tokenizer {
                model: "plugin-set-tokenizer".to_string(),
                cache_dir: None,
            },
            ..Default::default()
        }),
        ..Default::default()
    };

    assert!(config_fingerprint(&config_of(&plugins, &base), None).is_none());
    assert!(config_fingerprint(&config_of(&identified_set(), &base), None).is_some());
}

const RENDERER_NAME: &str = "plugin-set-format";
const RENDERING: &str = "rendered by the isolated set";

struct FixedRendering;

impl Plugin for FixedRendering {
    fn name(&self) -> &str {
        RENDERER_NAME
    }
}

impl Renderer for FixedRendering {
    fn render_result(&self, _result: &ExtractedDocument) -> Result<String> {
        Ok(RENDERING.to_string())
    }
}

/// A renderer that takes the name of the built-in Markdown one.
struct OwnMarkdown;

impl Plugin for OwnMarkdown {
    fn name(&self) -> &str {
        "markdown"
    }
}

impl Renderer for OwnMarkdown {
    fn render_result(&self, _result: &ExtractedDocument) -> Result<String> {
        Ok(RENDERING.to_string())
    }
}

#[tokio::test]
async fn a_renderer_of_an_isolated_set_is_known_only_to_its_engine() {
    let plugins = PluginSet::isolated();
    plugins.register_renderer(Arc::new(FixedRendering)).unwrap();
    let config = ExtractionConfig {
        output_format: OutputFormat::Custom(RENDERER_NAME.to_string()),
        ..Default::default()
    };

    let output = engine_with(&plugins)
        .extract(text_input(), &config, &Default::default())
        .await
        .unwrap();

    assert_eq!(output.results[0].content, RENDERING);
    assert_eq!(output.results[0].metadata.output_format.as_deref(), Some(RENDERER_NAME));
    let error = Engine::new_default()
        .extract(text_input(), &config, &Default::default())
        .await
        .expect_err("the default set has no such renderer");
    assert!(error.to_string().contains("unknown output format"), "{error}");
}

#[tokio::test]
async fn a_built_in_renderer_replaced_in_a_set_is_replaced_only_there() {
    let plugins = PluginSet::isolated();
    assert!(plugins.replace_renderer(Arc::new(OwnMarkdown)).unwrap());
    let config = ExtractionConfig {
        output_format: OutputFormat::Markdown,
        ..Default::default()
    };

    let own = engine_with(&plugins)
        .extract(text_input(), &config, &Default::default())
        .await
        .unwrap();
    let default = Engine::new_default()
        .extract(text_input(), &config, &Default::default())
        .await
        .unwrap();

    assert_eq!(own.results[0].content, RENDERING);
    assert_eq!(default.results[0].content.trim_end(), "hello");
}

struct WordTokenizer;

impl Plugin for WordTokenizer {
    fn name(&self) -> &str {
        "plugin-set-tokenizer"
    }
}

impl TokenizerBackend for WordTokenizer {
    fn count_tokens(&self, text: &str) -> usize {
        // Five per word, so the count cannot be a character count or another tokenizer's.
        5 * text.split_whitespace().count()
    }
}

#[cfg(feature = "chunking-tokenizers")]
#[tokio::test]
async fn a_tokenizer_of_an_isolated_set_sizes_the_chunks_of_its_engine() {
    let plugins = PluginSet::isolated();
    plugins.register_tokenizer_backend(Arc::new(WordTokenizer)).unwrap();
    let config = ExtractionConfig {
        chunking: Some(ChunkingConfig {
            sizing: ChunkSizing::Tokenizer {
                model: "plugin-set-tokenizer".to_string(),
                cache_dir: None,
            },
            ..Default::default()
        }),
        ..Default::default()
    };

    let output = engine_with(&plugins)
        .extract(text_input(), &config, &Default::default())
        .await
        .unwrap();

    let chunks = output.results[0].chunks.as_ref().expect("the document is chunked");
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].metadata.token_count, Some(5));
}

#[cfg(any(feature = "embeddings", feature = "static-embeddings", feature = "reranker"))]
struct FixedModel;

#[cfg(any(feature = "embeddings", feature = "static-embeddings", feature = "reranker"))]
impl Plugin for FixedModel {
    fn name(&self) -> &str {
        "plugin-set-model"
    }
}

#[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
#[async_trait]
impl EmbeddingBackend for FixedModel {
    fn dimensions(&self) -> usize {
        2
    }

    async fn embed(&self, texts: Vec<String>) -> Result<Vec<Vec<f32>>> {
        Ok(vec![vec![0.25, 0.75]; texts.len()])
    }
}

#[cfg(all(feature = "chunking", feature = "embeddings"))]
#[tokio::test(flavor = "multi_thread")]
async fn an_embedding_backend_of_an_isolated_set_embeds_the_chunks_of_its_engine() {
    let plugins = PluginSet::isolated();
    plugins.register_embedding_backend(Arc::new(FixedModel)).unwrap();
    let config = ExtractionConfig {
        chunking: Some(ChunkingConfig {
            embedding: Some(EmbeddingConfig {
                model: EmbeddingModelType::Plugin {
                    name: "plugin-set-model".to_string(),
                },
                normalize: false,
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    };

    let own = engine_with(&plugins)
        .extract(text_input(), &config, &Default::default())
        .await
        .unwrap();
    let default = Engine::new_default()
        .extract(text_input(), &config, &Default::default())
        .await
        .unwrap();

    let embedding_of = |output: &ExtractionResult| output.results[0].chunks.as_ref().unwrap()[0].embedding.clone();
    assert_eq!(embedding_of(&own), Some(vec![0.25, 0.75]));
    assert_eq!(embedding_of(&default), None);
}

#[cfg(all(
    feature = "tokio-runtime",
    any(feature = "embeddings", feature = "static-embeddings")
))]
#[tokio::test]
async fn an_async_embedding_call_looks_its_backend_up_in_the_given_set() {
    let plugins = PluginSet::isolated();
    plugins.register_embedding_backend(Arc::new(FixedModel)).unwrap();
    let config = EmbeddingConfig {
        model: EmbeddingModelType::Plugin {
            name: "plugin-set-model".to_string(),
        },
        normalize: false,
        ..Default::default()
    };
    let role = crate::EmbedRole::Raw;

    let (vectors, _) = crate::embeddings::embed_texts_async_with_usage_in(&plugins, vec!["a"], &config, role)
        .await
        .unwrap();

    assert_eq!(vectors, [vec![0.25, 0.75]]);
    crate::embeddings::embed_texts_async_with_usage_in(default_plugin_set(), vec!["a"], &config, role)
        .await
        .expect_err("the default set has no such backend");
}

#[cfg(feature = "reranker")]
#[async_trait]
impl RerankerBackend for FixedModel {
    async fn rerank(&self, _query: String, documents: Vec<String>) -> Result<Vec<f32>> {
        Ok((0..documents.len()).map(|index| index as f32).collect())
    }
}

#[cfg(feature = "reranker")]
#[test]
fn a_rerank_call_looks_its_backend_up_in_the_given_set() {
    let plugins = PluginSet::isolated();
    plugins.reranker().write().register(Arc::new(FixedModel)).unwrap();
    let config = crate::core::config::RerankerConfig {
        model: crate::core::config::RerankerModelType::Plugin {
            name: "plugin-set-model".to_string(),
        },
        ..Default::default()
    };
    let documents = ["first".to_string(), "second".to_string()];

    let (ranked, _) =
        crate::reranking::rerank_with_usage_in(&plugins, "query".to_string(), &documents, &config).unwrap();

    let order: Vec<&str> = ranked.iter().map(|entry| entry.document.as_str()).collect();
    assert_eq!(order, ["second", "first"]);
    crate::reranking::rerank_with_usage_in(default_plugin_set(), "query".to_string(), &documents, &config)
        .expect_err("the default set has no such backend");
}

#[cfg(any(feature = "excel", feature = "excel-wasm", feature = "office"))]
#[test]
fn page_tables_are_kept_for_a_custom_post_processor_of_the_plugin_set() {
    let plugins = PluginSet::isolated();
    plugins.processors().write().register(Arc::new(Suffix)).unwrap();
    let config = engine_with(&plugins)
        .call_config(&ExtractOptions::new(), &ExtractionConfig::default())
        .unwrap()
        .into_owned();

    assert!(config.needs_page_tables());
}

#[cfg(feature = "ocr")]
mod ocr_validation {
    use super::*;
    use crate::core::config::OcrConfig;
    use crate::plugins::{OcrBackend, OcrBackendType};

    const NAME: &str = "plugin-set-ocr";
    const OCR_CONTENT: &str = "read by the isolated backend";

    #[derive(Default)]
    struct IsolatedOcr {
        calls: AtomicUsize,
    }

    impl Plugin for IsolatedOcr {
        fn name(&self) -> &str {
            NAME
        }
    }

    #[async_trait]
    impl OcrBackend for IsolatedOcr {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }

        fn supports_language(&self, _: &str) -> bool {
            true
        }

        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> Result<ExtractedDocument> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(ExtractedDocument {
                content: OCR_CONTENT.to_string(),
                mime_type: Cow::Borrowed("text/plain"),
                ..Default::default()
            })
        }
    }

    #[tokio::test]
    async fn an_ocr_backend_of_an_isolated_set_reads_the_images_of_its_engine() {
        let plugins = PluginSet::isolated();
        let backend = Arc::new(IsolatedOcr::default());
        plugins.ocr().write().register(backend.clone()).unwrap();
        let config = ExtractionConfig {
            ocr: Some(OcrConfig {
                backend: NAME.to_string(),
                ..Default::default()
            }),
            use_cache: false,
            ..Default::default()
        };
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(64, 64, image::Rgb([255, 255, 255]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let input = || ExtractInput::from_bytes(png.get_ref().clone(), "image/png", None);

        let own = engine_with(&plugins)
            .extract(input(), &config, &Default::default())
            .await
            .unwrap();
        let error = Engine::new_default()
            .extract(input(), &config, &Default::default())
            .await
            .expect_err("the default set has no such backend");

        assert_eq!(own.results[0].content.trim_end(), OCR_CONTENT);
        assert!(error.to_string().contains(NAME), "{error}");
        assert_eq!(backend.calls.load(Ordering::SeqCst), 1);
    }

    #[cfg(feature = "pdf")]
    #[tokio::test]
    async fn an_ocr_backend_of_an_isolated_set_reads_the_pdf_pages_of_its_engine() {
        const SCANNED_PDF: &[u8] = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/ocr/scanned_hello.pdf"
        ));
        let plugins = PluginSet::isolated();
        let backend = Arc::new(IsolatedOcr::default());
        plugins.ocr().write().register(backend.clone()).unwrap();
        let config = ExtractionConfig {
            ocr: Some(OcrConfig {
                backend: NAME.to_string(),
                ..Default::default()
            }),
            ocr_mode: crate::OcrMode::Force,
            use_cache: false,
            ..Default::default()
        };
        let input = || ExtractInput::from_bytes(SCANNED_PDF.to_vec(), "application/pdf", None);

        let own = engine_with(&plugins)
            .extract(input(), &config, &Default::default())
            .await
            .unwrap();
        let error = Engine::new_default()
            .extract(input(), &config, &Default::default())
            .await
            .expect_err("the default set has no such backend");

        assert_eq!(own.results[0].content.trim_end(), OCR_CONTENT);
        assert!(error.to_string().contains(NAME), "{error}");
        assert_eq!(backend.calls.load(Ordering::SeqCst), 1);
    }

    /// A backend that answers with its own text under the name both engines give it.
    struct NamedOcr(&'static str);

    impl Plugin for NamedOcr {
        fn name(&self) -> &str {
            "iso-ocr"
        }
    }

    #[async_trait]
    impl OcrBackend for NamedOcr {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }

        fn supports_language(&self, _: &str) -> bool {
            true
        }

        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> Result<ExtractedDocument> {
            Ok(ExtractedDocument {
                content: self.0.to_string(),
                mime_type: Cow::Borrowed("text/plain"),
                ..Default::default()
            })
        }
    }

    #[tokio::test]
    async fn two_built_engines_read_with_their_own_ocr_backend_of_one_name() {
        let build = |answer| {
            Engine::builder()
                .with_ocr_backend(Arc::new(NamedOcr(answer)))
                .unwrap()
                .build()
        };
        let (first, second) = (build("read by A"), build("read by B"));
        let config = ExtractionConfig {
            ocr: Some(OcrConfig {
                backend: "iso-ocr".to_string(),
                ..Default::default()
            }),
            use_cache: false,
            ..Default::default()
        };
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(64, 64, image::Rgb([255, 255, 255]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let input = || ExtractInput::from_bytes(png.get_ref().clone(), "image/png", None);

        let options = Default::default();
        let (a, b) = tokio::join!(
            first.extract(input(), &config, &options),
            second.extract(input(), &config, &options)
        );

        assert_eq!(a.unwrap().results[0].content.trim_end(), "read by A");
        assert_eq!(b.unwrap().results[0].content.trim_end(), "read by B");
        let process_wide = crate::plugins::list_ocr_backends().unwrap();
        assert!(!process_wide.contains(&"iso-ocr".to_string()), "{process_wide:?}");
    }

    #[tokio::test]
    async fn an_ocr_backend_put_into_a_builder_replaces_the_one_of_its_name() {
        let engine = Engine::builder()
            .with_ocr_backend(Arc::new(NamedOcr("old")))
            .unwrap()
            .with_ocr_backend(Arc::new(NamedOcr("new")))
            .unwrap()
            .build();
        let config = ExtractionConfig {
            ocr: Some(OcrConfig {
                backend: "iso-ocr".to_string(),
                ..Default::default()
            }),
            use_cache: false,
            ..Default::default()
        };
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(64, 64, image::Rgb([255, 255, 255]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let input = ExtractInput::from_bytes(png.into_inner(), "image/png", None);

        let result = engine.extract(input, &config, &Default::default()).await.unwrap();

        assert_eq!(result.results[0].content.trim_end(), "new");
    }

    #[test]
    fn a_set_given_after_a_builder_plugin_is_rejected() {
        let with_processor = Engine::builder().with_post_processor(Arc::new(Append("kept"))).unwrap();
        let with_ocr = Engine::builder()
            .with_plugins(Arc::new(PluginSet::new().unwrap()))
            .unwrap()
            .with_ocr_backend(Arc::new(IsolatedOcr::default()))
            .unwrap();

        for builder in [with_processor, with_ocr] {
            let error = builder
                .with_plugins(Arc::new(PluginSet::new().unwrap()))
                .err()
                .expect("the given set does not hold the builder's plugin");

            assert!(
                matches!(&error, crate::XbergError::Validation { message, .. } if message
                    == "call EngineBuilder::with_plugins before with_ocr_backend and with_post_processor"),
                "{error:?}"
            );
        }
    }

    #[test]
    fn an_ocr_backend_of_a_set_counts_as_a_custom_plugin_of_that_set_only() {
        let plugins = PluginSet::isolated();
        let other = PluginSet::isolated();
        let before = lifecycle_registry_generations(&plugins);
        assert!(!has_custom_plugins(&plugins));

        plugins
            .ocr()
            .write()
            .register(Arc::new(IsolatedOcr::default()))
            .unwrap();
        let after = lifecycle_registry_generations(&plugins);

        // Index 3 is the OCR registry.
        assert_ne!(after[3], before[3]);
        assert_eq!([&after[..3], &after[4..]], [&before[..3], &before[4..]]);
        assert!(has_custom_plugins(&plugins));
        assert!(!set_has_custom_plugins(&plugins));
        assert!(!has_custom_plugins(&other));
    }

    #[test]
    fn a_config_accepts_the_ocr_backend_names_of_its_plugin_set() {
        let plugins = PluginSet::isolated();
        plugins
            .ocr()
            .write()
            .register(Arc::new(IsolatedOcr::default()))
            .unwrap();
        let config = ExtractionConfig {
            ocr: Some(OcrConfig {
                backend: NAME.to_string(),
                ..Default::default()
            }),
            ..Default::default()
        };

        let isolated = engine_with(&plugins)
            .call_config(&ExtractOptions::new(), &config)
            .unwrap()
            .into_owned();

        isolated.validate().expect("the set registers the backend");
        let error = config.validate().expect_err("the default set does not");
        assert!(error.to_string().contains("Invalid OCR backend"), "{error}");
    }
}

/// Every plugin kind is resolved from a plugin set, so library code must not reach for the default
/// set's registries.
#[test]
fn only_default_set_wrappers_name_the_default_plugin_registries() {
    const DEFAULT_SET: &str = "default_plugin_set()";
    const PATTERNS: [&str; 9] = [
        "get_document_extractor_registry()",
        "get_ocr_backend_registry()",
        "get_post_processor_registry()",
        "get_validator_registry()",
        "get_embedding_backend_registry()",
        "get_reranker_backend_registry()",
        "get_tokenizer_backend_registry()",
        "get_renderer_registry()",
        DEFAULT_SET,
    ];
    // Registration into the default set, diagnostics of it, and the public wrappers over it.
    const ALLOWED: [&str; 12] = [
        "plugins/",
        "doctor/",
        "api/startup.rs",
        "core/mime.rs",
        "keywords/mod.rs",
        "engine/mod.rs",
        "extractors/mod.rs",
        "core/pipeline/cache.rs",
        "core/pipeline/initialization/mod.rs",
        "core/config/extraction/core.rs",
        "core/config/ocr.rs",
        "core/config_validation/sections.rs",
    ];

    // Public functions that take no engine: they may name the default set, not its registries.
    const DEFAULT_SET_WRAPPERS: [&str; 5] = [
        "chunking/core.rs",
        "core/pipeline/format.rs",
        "embeddings/mod.rs",
        "extraction/derive/mod.rs",
        "reranking/mod.rs",
    ];

    fn without_test_modules(source: &str) -> String {
        let lines: Vec<&str> = source.lines().collect();
        let end = lines
            .iter()
            .enumerate()
            .position(|(index, line)| {
                (line.starts_with("#[cfg(test)]") || line.starts_with("#[cfg(all(test"))
                    && lines[index + 1..]
                        .iter()
                        .find(|next| !next.starts_with("#["))
                        .is_some_and(|next| next.contains("mod ") && next.ends_with('{'))
            })
            .unwrap_or(lines.len());
        lines[..end]
            .iter()
            .filter(|line| !line.trim_start().starts_with("//"))
            .copied()
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn scan(root: &Path, directory: &Path, scanned: &mut usize, offenders: &mut Vec<String>) {
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            let relative = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            if relative.contains("test") {
                continue;
            }
            if path.is_dir() {
                scan(root, &path, scanned, offenders);
                continue;
            }
            if !relative.ends_with(".rs") || ALLOWED.iter().any(|allowed| relative.starts_with(allowed)) {
                continue;
            }
            *scanned += 1;
            let source = without_test_modules(&std::fs::read_to_string(&path).unwrap());
            for pattern in PATTERNS {
                let wrapper = pattern == DEFAULT_SET && DEFAULT_SET_WRAPPERS.contains(&relative.as_str());
                if source.contains(pattern) && !wrapper {
                    offenders.push(format!("{relative}: {pattern}"));
                }
            }
        }
    }

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut scanned = 0;
    let mut offenders = Vec::new();
    scan(&root, &root, &mut scanned, &mut offenders);
    offenders.sort();

    assert!(scanned > 100, "scanned only {scanned} files");
    assert_eq!(offenders, Vec::<String>::new());
}

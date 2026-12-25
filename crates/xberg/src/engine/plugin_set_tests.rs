use std::borrow::Cow;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;

use super::*;
use crate::core::config::{FileExtractionConfig, merge::merge_config_json};
use crate::core::extractor::cache_key::{has_custom_plugins, lifecycle_registry_generations};
use crate::plugins::{DocumentExtractor, Plugin, PostProcessor, ProcessingStage, Validator};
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
        .extract(text_input(), &ExtractionConfig::default())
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
        .extract(text_input(), &ExtractionConfig::default())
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
        .extract_batch(vec![text_input(), overridden], &ExtractionConfig::default())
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

#[tokio::test]
async fn only_a_set_with_a_cache_identity_uses_the_cache() {
    let cache = Arc::new(DigestCache::default());
    let config = ExtractionConfig {
        use_cache: true,
        ..Default::default()
    };
    let engine = |plugins: Option<PluginSet>| {
        let builder = Engine::builder().with_cache_backend(cache.clone());
        match plugins {
            Some(plugins) => builder.with_plugins(Arc::new(plugins)).build(),
            None => builder.build(),
        }
    };
    let identified = |identity: &str| PluginSet::new().unwrap().with_cache_identity(identity);

    engine(Some(PluginSet::new().unwrap()))
        .extract(text_input(), &config)
        .await
        .unwrap();
    assert_eq!(cache.gets.lock().unwrap().len(), 0);
    assert_eq!(cache.puts.lock().unwrap().len(), 0);

    for plugins in [None, Some(identified("one")), Some(identified("two"))] {
        engine(plugins).extract(text_input(), &config).await.unwrap();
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

    // Post-processors, validators, extractors; the other three are read from the default set.
    assert_eq!([after[0], after[2]], [before[0], before[2]]);
    assert_ne!(after[1], before[1]);
    assert!(has_custom_plugins(&plugins));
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

    struct IsolatedOcr;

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
            Ok(ExtractedDocument::default())
        }
    }

    #[test]
    fn a_config_accepts_the_ocr_backend_names_of_its_plugin_set() {
        let plugins = PluginSet::isolated();
        plugins.ocr().write().register(Arc::new(IsolatedOcr)).unwrap();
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

/// Extractors, post-processors and validators are resolved from the config's plugin set, so
/// library code must not reach for the default set's registries.
#[test]
fn only_default_set_wrappers_name_the_default_plugin_registries() {
    const PATTERNS: [&str; 4] = [
        "get_document_extractor_registry()",
        "get_post_processor_registry()",
        "get_validator_registry()",
        "default_plugin_set()",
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
                if source.contains(pattern) {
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

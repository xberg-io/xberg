//! Sparse (SPLADE) learned embeddings.
//!
//! Produces high-dimensional, mostly-zero vocabulary vectors from a
//! `BertForMaskedLM` ONNX model, stored as parallel `(indices, values)` arrays.
//! These enable hybrid dense+sparse retrieval: a sparse arm captures exact
//! lexical term importance that dense vectors smear away.
//!
//! Built on the shared [`crate::inference::ort::onnx`] model-loading helpers. The engine math is
//! in [`engine`].
//!

use std::sync::LazyLock;

pub use crate::types::ranking::{SparseEmbedding, SparseEmbeddingPreset};

#[cfg(feature = "sparse-embeddings")]
pub mod engine;

#[cfg(feature = "sparse-embeddings")]
use std::num::NonZeroUsize;
#[cfg(feature = "sparse-embeddings")]
use std::sync::Arc;

#[cfg(feature = "sparse-embeddings")]
use crate::deadline::Deadline;
#[cfg(feature = "sparse-embeddings")]
use engine::SparseEmbeddingEngine;

#[cfg(feature = "sparse-embeddings")]
use crate::inference::ort::onnx::family::{ModelFiles, RetrievalFamily};

/// Default ONNX file for a `Custom` SPLADE repo when none is specified.
#[cfg(feature = "sparse-embeddings")]
const DEFAULT_MODEL_FILE: &str = "onnx/model.onnx";

#[cfg(all(test, feature = "sparse-embeddings"))]
mod engine_cache_key_tests {
    use super::*;
    use crate::core::config::acceleration::{AccelerationConfig, ExecutionProviderType};
    use ahash::AHashMap;

    fn key(
        additional_files: &[String],
        max_length: usize,
        acceleration: &AccelerationConfig,
    ) -> SparseEmbeddingEngineCacheKey {
        key_at(Some("revision"), additional_files, max_length, acceleration)
    }

    fn key_at(
        revision: Option<&str>,
        additional_files: &[String],
        max_length: usize,
        acceleration: &AccelerationConfig,
    ) -> SparseEmbeddingEngineCacheKey {
        SparseEmbeddingEngineCacheKey::new(
            EngineModel {
                repo_name: "owner/model",
                model_file: "model.onnx",
                additional_files,
                max_length,
                revision: None,
            },
            revision,
            "cache-root".to_string(),
            crate::inference::ort::onnx::OnnxAccelerationCacheKey::from_resolved(
                acceleration.provider.clone(),
                acceleration.device_id,
            ),
        )
    }

    #[test]
    fn engine_cache_reuses_equal_configs_and_isolates_distinct_configs() {
        let cpu = AccelerationConfig {
            provider: ExecutionProviderType::Cpu,
            device_id: 0,
        };
        let cuda = AccelerationConfig {
            provider: ExecutionProviderType::Cuda,
            device_id: 1,
        };
        let files = vec!["config.json".to_string(), "weights.onnx.data".to_string()];
        let reversed_files = vec!["weights.onnx.data".to_string(), "config.json".to_string()];
        let original = key(&files, 512, &cpu);
        let equal = key(&files, 512, &cpu);
        let mut cache = AHashMap::new();
        cache.insert(original, 7_u8);

        assert_eq!(cache.get(&equal), Some(&7));
        assert_eq!(cache.get(&key(&files, 1024, &cpu)), None);
        assert_eq!(cache.get(&key(&files, 512, &cuda)), None);
        assert_eq!(cache.get(&key(&[], 512, &cpu)), None);
        assert_eq!(cache.get(&key(&reversed_files, 512, &cpu)), None);
    }

    #[test]
    fn engine_cache_key_tells_custom_revisions_apart() {
        let cpu = AccelerationConfig {
            provider: ExecutionProviderType::Cpu,
            device_id: 0,
        };
        let at = |revision| key_at(revision, &[], 512, &cpu);
        let mut cache = AHashMap::new();
        cache.insert(at(Some("v2")), 2_u8);
        cache.insert(at(None), 1_u8);

        assert_eq!(cache.get(&at(Some("v2"))), Some(&2));
        assert_eq!(cache.get(&at(Some("main"))), Some(&1));
        assert_ne!(at(Some("main")), at(Some("v2")));
    }
}

/// Bundled SPLADE presets.
///
/// Self-hosted on `xberg-io/sparse-embeddings` (weights unmodified from their
/// Apache-2.0 upstreams); pinned via the checked-in `presets.sha256sum` manifest.
/// Both produce MLM-logit `[B, S, vocab]` output that the SPLADE engine max-pools
/// into a 30522-dim sparse vector.
/// SHA-256 manifest pinning every hosted sparse-embedding preset file, verified
/// at download time by [`crate::inference::ort::onnx::download_model_files`].
#[cfg(any(feature = "sparse-embeddings", test))]
pub(crate) const SPARSE_EMBEDDING_SHA256_MANIFEST: &str = include_str!("presets.sha256sum");

#[cfg(feature = "sparse-embeddings")]
pub(crate) const SPARSE_EMBEDDING_REVISION: &str = "5b5bccdae54b24d5a117a9e621775ebf97596d20";

pub static SPARSE_EMBEDDING_PRESETS: LazyLock<Vec<SparseEmbeddingPreset>> = LazyLock::new(|| {
    vec![
        SparseEmbeddingPreset {
            name: "splade".to_string(),
            model_repo: "xberg-io/sparse-embeddings".to_string(),
            model_file: "splade/model.onnx".to_string(),
            additional_files: Vec::new(),
            max_length: 256,
            description: "SPLADE++ EN v1 — English learned sparse retrieval (Apache-2.0).".to_string(),
        },
        SparseEmbeddingPreset {
            name: "opensearch-v3-distill".to_string(),
            model_repo: "xberg-io/sparse-embeddings".to_string(),
            model_file: "opensearch-v3-distill/model.onnx".to_string(),
            additional_files: vec!["opensearch-v3-distill/model.onnx.data".to_string()],
            max_length: 512,
            description: "OpenSearch neural-sparse v3 distill (DistilBERT MLM, 2026-gen, Apache-2.0). \
                Exported with its MLM head; 30522-dim SPLADE sparse vectors, 512 max-len."
                .to_string(),
        },
    ]
});

/// Look up a bundled SPLADE preset by exact name.
///
#[cfg(any(feature = "sparse-embeddings-presets", feature = "sparse-embeddings"))]
#[cfg_attr(alef, alef(skip))]
pub fn get_preset(name: &str) -> Option<SparseEmbeddingPreset> {
    SPARSE_EMBEDDING_PRESETS.iter().find(|p| p.name == name).cloned()
}

/// List the names of all bundled SPLADE presets.
///
#[cfg(any(feature = "sparse-embeddings-presets", feature = "sparse-embeddings"))]
#[cfg_attr(alef, alef(skip))]
pub fn list_presets() -> Vec<String> {
    SPARSE_EMBEDDING_PRESETS.iter().map(|p| p.name.clone()).collect()
}

#[cfg(feature = "sparse-embeddings")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SparseEmbeddingEngineCacheKey {
    repo_name: String,
    model_file: String,
    additional_files: Vec<String>,
    revision: String,
    max_length: usize,
    cache_root: String,
    acceleration: crate::inference::ort::onnx::OnnxAccelerationCacheKey,
}

/// The model files and token limit that identify one sparse-embedding engine.
#[cfg(feature = "sparse-embeddings")]
#[derive(Clone, Copy)]
struct EngineModel<'a> {
    repo_name: &'a str,
    model_file: &'a str,
    additional_files: &'a [String],
    max_length: usize,
    /// The revision a `Custom` model asks for.
    revision: Option<&'a str>,
}

#[cfg(feature = "sparse-embeddings")]
impl SparseEmbeddingEngineCacheKey {
    fn new(
        model: EngineModel<'_>,
        revision: Option<&str>,
        cache_root: String,
        acceleration: crate::inference::ort::onnx::OnnxAccelerationCacheKey,
    ) -> Self {
        Self {
            repo_name: model.repo_name.to_string(),
            model_file: model.model_file.to_string(),
            additional_files: model.additional_files.to_vec(),
            revision: revision.unwrap_or("main").to_string(),
            max_length: model.max_length,
            cache_root,
            acceleration,
        }
    }
}

#[cfg(feature = "sparse-embeddings")]
static FAMILY: LazyLock<RetrievalFamily<SparseEmbeddingEngineCacheKey, SparseEmbeddingEngine>> = LazyLock::new(|| {
    RetrievalFamily::new(
        "xberg-io/sparse-embeddings",
        SPARSE_EMBEDDING_REVISION,
        SPARSE_EMBEDDING_SHA256_MANIFEST,
        sparse_err,
    )
});

#[cfg(feature = "sparse-embeddings")]
impl crate::inference::ort::onnx::family::EngineKey for SparseEmbeddingEngineCacheKey {
    fn repo_name(&self) -> &str {
        &self.repo_name
    }

    fn model_file(&self) -> &str {
        &self.model_file
    }
}

/// Module-tagged error constructor threaded into the shared onnx helpers.
#[cfg(feature = "sparse-embeddings")]
fn sparse_err(msg: String) -> crate::XbergError {
    crate::XbergError::embedding(msg)
}

/// Resolve `(repo, model_file, additional_files, max_length)` from a config model.
#[cfg(feature = "sparse-embeddings")]
fn resolve_model_info(
    model_type: &crate::core::config::SparseEmbeddingModelType,
    config_max_length: usize,
) -> crate::Result<(String, String, Vec<String>, usize)> {
    use crate::core::config::SparseEmbeddingModelType as M;
    match model_type {
        M::Preset { name } => {
            let preset =
                get_preset(name).ok_or_else(|| sparse_err(format!("Unknown sparse-embedding preset: {name}")))?;
            Ok((
                preset.model_repo,
                preset.model_file,
                preset.additional_files,
                preset.max_length,
            ))
        }
        M::Custom {
            model_id,
            model_file,
            additional_files,
            max_length,
            ..
        } => {
            let file = model_file.clone().unwrap_or_else(|| DEFAULT_MODEL_FILE.to_string());
            let max_len = match max_length {
                Some(v) if *v > 0 => *v as usize,
                _ => config_max_length,
            };
            Ok((model_id.clone(), file, additional_files.clone(), max_len))
        }
        M::Plugin { .. } => Err(sparse_err(
            "Plugin sparse-embedding backends are not yet supported; use Preset or Custom".to_string(),
        )),
    }
}

/// Whether the files a load of `config` resolves are cached. Reads no network.
#[cfg(all(feature = "sparse-embeddings", not(target_arch = "wasm32")))]
pub(crate) fn model_cached(config: &crate::core::config::SparseEmbeddingConfig) -> crate::Result<bool> {
    let (repo, model_file, additional_files, _) = resolve_model_info(&config.model, config.max_length)?;
    let revision = (repo == "xberg-io/sparse-embeddings").then_some(SPARSE_EMBEDDING_REVISION);
    crate::models::download::hf_model_cached(
        &repo,
        &model_file,
        &additional_files,
        revision,
        config.cache_dir.as_deref(),
    )
    .map_err(|error| sparse_err(error.to_string()))
}

/// Get or initialize a sparse-embedding engine from cache.
#[cfg(feature = "sparse-embeddings")]
fn get_or_init_engine(
    model: EngineModel<'_>,
    cache_dir: Option<std::path::PathBuf>,
    progress: crate::core::config::DownloadProgress,
    accel: Option<crate::core::config::acceleration::AccelerationConfig>,
) -> crate::Result<Arc<SparseEmbeddingEngine>> {
    let EngineModel {
        repo_name,
        model_file,
        additional_files,
        max_length,
        revision,
    } = model;
    let (revision, manifest) = FAMILY.pinned_source(repo_name, revision)?;
    let engine_key = SparseEmbeddingEngineCacheKey::new(
        model,
        revision,
        crate::models::download::hf_cache_key(cache_dir.as_deref()),
        crate::inference::ort::onnx::OnnxAccelerationCacheKey::new(accel.as_ref()),
    );

    let files = ModelFiles {
        repo_name,
        model_file,
        additional_files,
        revision,
        manifest,
    };
    FAMILY.get_or_init(engine_key, files, cache_dir.as_deref(), progress, |files| {
        let tokenizer = crate::inference::ort::onnx::load_tokenizer(files, max_length, sparse_err)?;
        let sessions = crate::inference::ort::onnx::build_session_pool(&files.model, accel.as_ref(), sparse_err)?;

        Ok(SparseEmbeddingEngine::pooled(tokenizer, sessions))
    })
}

/// Fetch or build the cached engine for `config`; embedding and warming share it so both resolve
/// the same cache key.
#[cfg(feature = "sparse-embeddings")]
fn engine_for(config: &crate::core::config::SparseEmbeddingConfig) -> crate::Result<Arc<SparseEmbeddingEngine>> {
    let (repo, model_file, additional, max_len) = resolve_model_info(&config.model, config.max_length)?;
    let revision = match &config.model {
        crate::core::config::SparseEmbeddingModelType::Custom { revision, .. } => revision.as_deref(),
        _ => None,
    };
    get_or_init_engine(
        EngineModel {
            repo_name: &repo,
            model_file: &model_file,
            additional_files: &additional,
            max_length: max_len,
            revision,
        },
        config.cache_dir.clone(),
        config.into(),
        config.acceleration.clone(),
    )
}

/// Load the engine an embedding with `config` will request; see [`crate::models::warm`].
#[cfg(feature = "sparse-embeddings")]
pub(crate) fn warm_engine(config: &crate::core::config::SparseEmbeddingConfig) -> crate::Result<()> {
    if matches!(
        config.model,
        crate::core::config::SparseEmbeddingModelType::Plugin { .. }
    ) {
        return Err(crate::XbergError::validation(
            "startup warming supports local preset and custom sparse-embedding models, not plugin backends",
        ));
    }
    engine_for(config).map(|_| ())
}

/// Resolve the repository and model file that identify `model` in the engine cache.
#[cfg(feature = "sparse-embeddings")]
fn resolve_model_identity(model: &crate::core::config::SparseEmbeddingModelType) -> crate::Result<(String, String)> {
    use crate::core::config::SparseEmbeddingModelType as M;
    match model {
        M::Preset { name } => {
            let preset =
                get_preset(name).ok_or_else(|| sparse_err(format!("Unknown sparse-embedding preset: {name}")))?;
            Ok((preset.model_repo, preset.model_file))
        }
        M::Custom {
            model_id, model_file, ..
        } => Ok((
            model_id.clone(),
            model_file.clone().unwrap_or_else(|| DEFAULT_MODEL_FILE.to_string()),
        )),
        M::Plugin { .. } => Err(sparse_err(
            "Plugin sparse-embedding backends keep no local model to evict; use Preset or Custom".to_string(),
        )),
    }
}

/// Drop every resident sparse-embedding engine loaded for `model` so its memory can be freed.
///
/// Engines are matched by repository and model file, whatever sequence length,
/// acceleration or cache directory they were loaded with. A caller that still
/// holds an engine keeps it alive until it drops its handle. Returns the number
/// of engines removed; `Ok(0)` means none was resident.
///
/// # Errors
///
/// - [`crate::XbergError::Embedding`] for an unknown preset or a `Plugin` model.
#[cfg(feature = "sparse-embeddings")]
#[cfg_attr(alef, alef(skip))]
pub fn evict_model(model: &crate::core::config::SparseEmbeddingModelType) -> crate::Result<usize> {
    let (repo_name, model_file) = resolve_model_identity(model)?;
    Ok(FAMILY.evict(&repo_name, &model_file))
}

/// Drop every resident sparse-embedding engine. Returns the number of engines removed.
#[cfg(feature = "sparse-embeddings")]
#[cfg_attr(alef, alef(skip))]
pub fn clear_engine_cache() -> usize {
    FAMILY.clear()
}

/// Bound the number of sparse-embedding engines kept resident, or lift the bound with `None`.
///
/// When a new engine would exceed the bound, the least recently used one is
/// dropped first. Lowering the bound drops engines at once. The default is 2 engines.
#[cfg(feature = "sparse-embeddings")]
#[cfg_attr(alef, alef(skip))]
pub fn set_engine_cache_limit(max_resident: Option<NonZeroUsize>) {
    FAMILY.set_limit(max_resident);
}

#[cfg(all(test, feature = "sparse-embeddings"))]
pub(crate) fn resident_limit() -> NonZeroUsize {
    FAMILY.limit()
}

#[cfg(feature = "sparse-embeddings")]
fn map_engine_err(e: engine::SparseEmbedError) -> crate::XbergError {
    use engine::SparseEmbedError as E;
    match e {
        E::Tokenizer(m) => sparse_err(format!("Tokenization failed: {m}")),
        E::Ort(err) => sparse_err(format!("Sparse-embedding inference failed: {err}")),
        E::Shape(m) => sparse_err(format!("Unexpected model output shape: {m}")),
        E::NoOutput => sparse_err("Sparse-embedding model produced no output".to_string()),
        E::Deadline(error) => error,
    }
}

/// Generate sparse (SPLADE) embeddings for a batch of texts.
///
/// Returns one [`SparseEmbedding`] per input text, in order.
///
/// # Errors
///
/// Returns an error if the model cannot be downloaded/loaded, if ONNX Runtime is
/// unavailable, or if a `Plugin` model is selected (not yet supported).
/// Returns [`XbergError::Timeout`](crate::XbergError::Timeout) if the call runs longer than
/// [`embed_timeout_secs`](crate::core::config::SparseEmbeddingConfig::embed_timeout_secs).
///
#[cfg_attr(alef, alef(skip))]
#[cfg(feature = "sparse-embeddings")]
pub fn embed_sparse(
    texts: &[String],
    config: &crate::core::config::SparseEmbeddingConfig,
) -> crate::Result<Vec<SparseEmbedding>> {
    embed_sparse_ref(texts, config)
}

/// [`embed_sparse`] for a caller that holds borrowed texts.
#[cfg(feature = "sparse-embeddings")]
pub(crate) fn embed_sparse_ref<T: AsRef<str>>(
    texts: &[T],
    config: &crate::core::config::SparseEmbeddingConfig,
) -> crate::Result<Vec<SparseEmbedding>> {
    embed_sparse_on(texts, config, engine_for)
}

/// [`embed_sparse_ref`] on the engine `load` returns for `config`.
#[cfg(feature = "sparse-embeddings")]
fn embed_sparse_on<T: AsRef<str>>(
    texts: &[T],
    config: &crate::core::config::SparseEmbeddingConfig,
    load: impl FnOnce(&crate::core::config::SparseEmbeddingConfig) -> crate::Result<Arc<SparseEmbeddingEngine>>,
) -> crate::Result<Vec<SparseEmbedding>> {
    if texts.is_empty() {
        return Ok(Vec::new());
    }

    check_config(config)?;

    let engine = load(config)?;
    let deadline = Deadline::start(config.embed_timeout_secs);
    embed_loaded(&engine, texts, config.batch_size, &deadline)
}

/// Reject a `config` no call can run with, before a model is loaded for it.
#[cfg(feature = "sparse-embeddings")]
fn check_config(config: &crate::core::config::SparseEmbeddingConfig) -> crate::Result<()> {
    if config.batch_size == 0 {
        return Err(crate::XbergError::validation("batch_size must be greater than zero"));
    }
    crate::core::config_validation::validate_timeout_secs("embed_timeout_secs", config.embed_timeout_secs)
}

/// Embed `texts` on a loaded engine, failing with [`crate::XbergError::Timeout`] once `deadline`
/// runs out between or after its batches.
#[cfg(feature = "sparse-embeddings")]
fn embed_loaded<T: AsRef<str>>(
    engine: &SparseEmbeddingEngine,
    texts: &[T],
    batch_size: usize,
    deadline: &Deadline,
) -> crate::Result<Vec<SparseEmbedding>> {
    let embeddings = engine.embed(texts, batch_size, deadline).map_err(map_engine_err)?;
    deadline.check()?;
    Ok(embeddings)
}

/// Async wrapper over [`embed_sparse`]: runs the blocking ONNX inference on a
/// bounded blocking-task pool so it does not stall the async runtime.
///
#[cfg(all(feature = "sparse-embeddings", feature = "tokio-runtime"))]
#[cfg_attr(alef, alef(skip))]
pub async fn embed_sparse_async(
    texts: Vec<String>,
    config: &crate::core::config::SparseEmbeddingConfig,
) -> crate::Result<Vec<SparseEmbedding>> {
    embed_sparse_async_on(texts, config, engine_for).await
}

/// [`embed_sparse_async`] on the engine `load` returns for `config`.
#[cfg(all(feature = "sparse-embeddings", feature = "tokio-runtime"))]
async fn embed_sparse_async_on(
    texts: Vec<String>,
    config: &crate::core::config::SparseEmbeddingConfig,
    load: impl FnOnce(&crate::core::config::SparseEmbeddingConfig) -> crate::Result<Arc<SparseEmbeddingEngine>>
    + Send
    + 'static,
) -> crate::Result<Vec<SparseEmbedding>> {
    if texts.is_empty() {
        return Ok(Vec::new());
    }

    check_config(config)?;

    let config = config.clone();
    let limit_secs = config.embed_timeout_secs;
    let batch_size = config.batch_size;
    crate::deadline::run_holding_permit(
        FAMILY.semaphore(),
        limit_secs,
        "Sparse-embedding",
        sparse_err,
        move || load(&config),
        move |engine, deadline| embed_loaded(&engine, &texts, batch_size, &deadline),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "sparse-embeddings")]
    #[test]
    fn preset_manifest_pins_only_the_owned_repository() {
        assert_eq!(FAMILY.pinned_source("org/custom", None).unwrap(), (None, None));
        assert_eq!(
            FAMILY.pinned_source("org/custom", Some("v2")).unwrap(),
            (Some("v2"), None)
        );
        assert_eq!(
            FAMILY
                .pinned_source("xberg-io/sparse-embeddings", Some(SPARSE_EMBEDDING_REVISION))
                .unwrap(),
            (Some(SPARSE_EMBEDDING_REVISION), Some(SPARSE_EMBEDDING_SHA256_MANIFEST))
        );
        assert!(matches!(
            FAMILY.pinned_source("xberg-io/sparse-embeddings", Some("main")),
            Err(crate::XbergError::Validation { .. })
        ));
        assert_eq!(
            FAMILY.pinned_source("xberg-io/sparse-embeddings", None).unwrap(),
            (Some(SPARSE_EMBEDDING_REVISION), Some(SPARSE_EMBEDDING_SHA256_MANIFEST))
        );
        for preset in SPARSE_EMBEDDING_PRESETS.iter() {
            assert_eq!(
                FAMILY.pinned_source(&preset.model_repo, None).unwrap().1,
                Some(SPARSE_EMBEDDING_SHA256_MANIFEST),
                "{}",
                preset.name
            );
        }
    }

    #[cfg(feature = "sparse-embeddings")]
    #[test]
    fn a_zero_batch_size_is_rejected_before_the_model_loads() {
        let config = crate::core::config::SparseEmbeddingConfig {
            batch_size: 0,
            ..Default::default()
        };

        let error = embed_sparse(&["text".to_string()], &config).expect_err("zero batch size");

        assert_eq!(
            error.to_string(),
            "Validation error: batch_size must be greater than zero"
        );
    }

    #[cfg(feature = "sparse-embeddings")]
    #[test]
    fn an_onnx_runtime_inference_error_stays_an_embedding_error_whatever_its_text() {
        // Building an `ort::Error` needs the runtime loaded.
        if crate::inference::discovery::test_ort_environment(
            "an_onnx_runtime_inference_error_stays_an_embedding_error_whatever_its_text",
        )
        .is_none()
        {
            return;
        }
        let cause = ort::Error::new("ORT: An error occurred while attempting to load libonnxruntime");

        let error = map_engine_err(engine::SparseEmbedError::Ort(cause));

        assert!(matches!(error, crate::XbergError::Embedding { .. }), "{error:?}");
        assert_eq!(
            error.to_string(),
            "Embedding error: Sparse-embedding inference failed: \
             ORT: An error occurred while attempting to load libonnxruntime"
        );
    }

    /// Fail-closed guarantee: every hosted sparse-embedding preset's weight file (and
    /// any external-data sibling) must be pinned in `presets.sha256sum`.
    #[test]
    fn every_preset_file_is_pinned_in_manifest() {
        let manifest = crate::models::download::parse_sha256_manifest(SPARSE_EMBEDDING_SHA256_MANIFEST).unwrap();
        let pinned: std::collections::HashSet<&str> = manifest.iter().map(|(p, _)| p.as_str()).collect();
        for preset in SPARSE_EMBEDDING_PRESETS.iter() {
            assert!(
                pinned.contains(preset.model_file.as_str()),
                "preset {} model_file {} is not pinned in presets.sha256sum",
                preset.name,
                preset.model_file
            );
            for sibling in &preset.additional_files {
                assert!(
                    pinned.contains(sibling.as_str()),
                    "preset {} additional file {} is not pinned in presets.sha256sum",
                    preset.name,
                    sibling
                );
            }

            let model_dir = std::path::Path::new(&preset.model_file)
                .parent()
                .and_then(|p| p.to_str())
                .filter(|s| !s.is_empty());
            let companion_path = |name: &str| match model_dir {
                Some(dir) => format!("{dir}/{name}"),
                None => name.to_string(),
            };
            for required in ["tokenizer.json", "config.json"] {
                let path = companion_path(required);
                assert!(
                    pinned.contains(path.as_str()),
                    "preset {} companion {} is not pinned in presets.sha256sum",
                    preset.name,
                    path
                );
            }
        }
    }

    #[test]
    fn preset_catalog_is_nonempty_and_lookup_works() {
        assert!(!SPARSE_EMBEDDING_PRESETS.is_empty());
        assert!(list_presets().contains(&"splade".to_string()));
        let p = get_preset("splade").expect("splade preset present");
        assert_eq!(p.model_repo, "xberg-io/sparse-embeddings");
        assert_eq!(p.model_file, "splade/model.onnx");
        assert!(get_preset("does-not-exist").is_none());
    }

    #[test]
    fn sparse_embedding_serde_roundtrip() {
        let se = SparseEmbedding {
            indices: vec![3, 17, 200],
            values: vec![0.5, 0.25, 0.1],
        };
        let json = serde_json::to_string(&se).unwrap();
        let back: SparseEmbedding = serde_json::from_str(&json).unwrap();
        assert_eq!(se, back);
    }

    #[cfg(feature = "sparse-embeddings")]
    #[test]
    fn embed_sparse_rejects_a_time_limit_above_seven_days() {
        let config = crate::core::config::SparseEmbeddingConfig {
            model: crate::core::config::SparseEmbeddingModelType::Preset {
                name: "no-such-preset".to_string(),
            },
            embed_timeout_secs: 604_801,
            ..Default::default()
        };

        let error = embed_sparse(&["text".to_string()], &config).expect_err("limit above seven days");

        assert_eq!(
            error.to_string(),
            "Validation error: embed_timeout_secs must be at most 604800 seconds (0 disables the limit), got 604801"
        );
    }
}

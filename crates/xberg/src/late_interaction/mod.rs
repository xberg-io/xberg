//! ColBERT late-interaction (multi-vector) embeddings.
//!
//! Produces a *sequence* of per-token vectors per document (rather than a
//! single pooled vector) from a ColBERT-style ONNX model. Retrieval scores
//! documents against a query via MaxSim — for every query token, take the
//! maximum similarity against any document token, then sum across query
//! tokens — which captures fine-grained term-level interaction that dense
//! single-vector embeddings smear away.
//!
//! Built on the shared [`crate::inference::ort::onnx`] model-loading helpers. The engine math
//! (tokenization, marker insertion, query augmentation, per-token
//! normalization) is in [`engine`].
//!

use std::sync::LazyLock;

pub use crate::types::ranking::{LateInteractionMatch, LateInteractionPreset, MultiVectorEmbedding};

#[cfg(feature = "late-interaction")]
pub mod engine;

#[cfg(feature = "late-interaction")]
use std::num::NonZeroUsize;
#[cfg(feature = "late-interaction")]
use std::sync::Arc;

#[cfg(feature = "late-interaction")]
use crate::deadline::Deadline;
#[cfg(feature = "late-interaction")]
use engine::LateInteractionEngine;

#[cfg(feature = "late-interaction")]
use crate::inference::ort::onnx::family::{ModelFiles, RetrievalFamily};

/// Default ONNX file for a `Custom` ColBERT repo when none is specified.
#[cfg(feature = "late-interaction")]
const DEFAULT_MODEL_FILE: &str = "onnx/model.onnx";

#[cfg(all(test, feature = "late-interaction"))]
mod engine_cache_key_tests {
    use super::*;
    use crate::core::config::acceleration::{AccelerationConfig, ExecutionProviderType};
    use ahash::AHashMap;

    fn key(
        additional_files: &[String],
        max_length: usize,
        query_max_length: usize,
        acceleration: &AccelerationConfig,
    ) -> LateInteractionEngineCacheKey {
        key_at(
            Some("revision"),
            additional_files,
            max_length,
            query_max_length,
            acceleration,
        )
    }

    fn key_at(
        revision: Option<&str>,
        additional_files: &[String],
        max_length: usize,
        query_max_length: usize,
        acceleration: &AccelerationConfig,
    ) -> LateInteractionEngineCacheKey {
        LateInteractionEngineCacheKey::new(
            EngineModel {
                repo_name: "owner/model",
                model_file: "model.onnx",
                additional_files,
                max_length,
                query_max_length,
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
        let original = key(&files, 512, 32, &cpu);
        let equal = key(&files, 512, 32, &cpu);
        let mut cache = AHashMap::new();
        cache.insert(original, 7_u8);

        assert_eq!(cache.get(&equal), Some(&7));
        assert_eq!(cache.get(&key(&files, 1024, 32, &cpu)), None);
        assert_eq!(cache.get(&key(&files, 512, 64, &cpu)), None);
        assert_eq!(cache.get(&key(&files, 512, 32, &cuda)), None);
        assert_eq!(cache.get(&key(&[], 512, 32, &cpu)), None);
        assert_eq!(cache.get(&key(&reversed_files, 512, 32, &cpu)), None);
    }

    #[test]
    fn engine_cache_key_tells_custom_revisions_apart() {
        let cpu = AccelerationConfig {
            provider: ExecutionProviderType::Cpu,
            device_id: 0,
        };
        let at = |revision| key_at(revision, &[], 512, 32, &cpu);
        let mut cache = AHashMap::new();
        cache.insert(at(Some("v2")), 2_u8);
        cache.insert(at(None), 1_u8);

        assert_eq!(cache.get(&at(Some("v2"))), Some(&2));
        assert_eq!(cache.get(&at(Some("main"))), Some(&1));
        assert_ne!(at(Some("main")), at(Some("v2")));
    }
}

#[cfg(all(test, feature = "late-interaction"))]
mod role_marker_tests {
    use super::*;
    use tokenizers::models::wordlevel::WordLevel;

    fn tokenizer_with_every_marker() -> tokenizers::Tokenizer {
        let vocab = ["[UNK]", "[unused0]", "[unused1]", "[Q] ", "[D] ", "[Q]", "[D]"];
        let model = WordLevel::builder()
            .vocab(
                vocab
                    .iter()
                    .zip(0_u32..)
                    .map(|(token, id)| (token.to_string(), id))
                    .collect(),
            )
            .unk_token("[UNK]".into())
            .build()
            .expect("word-level vocabulary");
        tokenizers::Tokenizer::new(model)
    }

    #[test]
    fn each_preset_takes_its_own_models_markers_and_other_models_keep_q_and_d() {
        let tokenizer = tokenizer_with_every_marker();
        let preset_ids = |name: &str| {
            let preset = LATE_INTERACTION_PRESETS
                .iter()
                .find(|preset| preset.name == name)
                .expect("preset");
            role_marker_ids(&tokenizer, &preset.model_repo, &preset.model_file)
        };

        assert_eq!(preset_ids("colbert"), (Some(1), Some(2)));
        assert_eq!(preset_ids("gte-moderncolbert"), (Some(3), Some(4)));
        assert_eq!(
            role_marker_ids(&tokenizer, "someone/own-colbert", DEFAULT_MODEL_FILE),
            (Some(5), Some(6))
        );
        for preset in LATE_INTERACTION_PRESETS.iter() {
            assert_ne!(
                role_marker_tokens(&preset.model_repo, &preset.model_file),
                ("[Q]", "[D]"),
                "{} has no marker entry",
                preset.name
            );
        }
    }
}

impl MultiVectorEmbedding {
    /// Iterate over this embedding's per-token vectors as `&[f32]` slices.
    ///
    /// Internal helper for MaxSim scoring; not part of the FFI-facing surface.
    /// Panic-safe on `dim == 0` (`chunks_exact(0)` would panic): a zero-dim
    /// value yields an empty iterator. Callers should still validate via
    /// [`Self::is_well_formed`] to get a meaningful row count.
    pub(crate) fn rows(&self) -> impl Iterator<Item = &[f32]> {
        let dim = self.dim as usize;
        let (data, step): (&[f32], usize) = if dim == 0 { (&[], 1) } else { (&self.data, dim) };
        data.chunks_exact(step)
    }
}

/// Bundled ColBERT presets.
///
/// Self-hosted on `xberg-io/late-interaction-models` (mirror of the Apache-2.0
/// `answerdotai/answerai-colbert-small-v1`, weights unmodified); pinned via the
/// checked-in `presets.sha256sum` manifest.
/// SHA-256 manifest pinning every hosted late-interaction preset file, verified
/// at download time by [`crate::inference::ort::onnx::download_model_files`].
#[cfg(any(feature = "late-interaction", test))]
pub(crate) const LATE_INTERACTION_SHA256_MANIFEST: &str = include_str!("presets.sha256sum");

#[cfg(feature = "late-interaction")]
pub(crate) const LATE_INTERACTION_REVISION: &str = "bcaafd6b4e8f0e1da252661f80ca894c714d1f62";

pub static LATE_INTERACTION_PRESETS: LazyLock<Vec<LateInteractionPreset>> = LazyLock::new(|| {
    vec![
        LateInteractionPreset {
            name: "colbert".to_string(),
            model_repo: "xberg-io/late-interaction-models".to_string(),
            model_file: "colbert-small-v1/model.onnx".to_string(),
            additional_files: Vec::new(),
            max_length: 512,
            query_max_length: 32,
            dim: 96,
            description: "AnswerAI ColBERT small v1 — English multi-vector late-interaction retrieval (Apache-2.0)."
                .to_string(),
        },
        LateInteractionPreset {
            name: "gte-moderncolbert".to_string(),
            model_repo: "xberg-io/late-interaction-models".to_string(),
            model_file: "gte-moderncolbert-v1/model.onnx".to_string(),
            additional_files: Vec::new(),
            max_length: 512,
            query_max_length: 32,
            dim: 128,
            description: "LightOn GTE-ModernColBERT v1 — ModernBERT long-context multi-vector \
                late-interaction retrieval, 128-dim tokens (Apache-2.0)."
                .to_string(),
        },
    ]
});

/// Look up a bundled ColBERT preset by exact name.
///
#[cfg(any(feature = "late-interaction-presets", feature = "late-interaction"))]
#[cfg_attr(alef, alef(skip))]
pub fn get_preset(name: &str) -> Option<LateInteractionPreset> {
    LATE_INTERACTION_PRESETS.iter().find(|p| p.name == name).cloned()
}

/// List the names of all bundled ColBERT presets.
///
#[cfg(any(feature = "late-interaction-presets", feature = "late-interaction"))]
#[cfg_attr(alef, alef(skip))]
pub fn list_presets() -> Vec<String> {
    LATE_INTERACTION_PRESETS.iter().map(|p| p.name.clone()).collect()
}

/// Score a query against a document using ColBERT's MaxSim operator: for each
/// query token vector, take the maximum dot product against any document
/// token vector, then sum across query tokens.
///
/// Returns `0.0` if `query` and `doc` have mismatched dimensionality, if either
/// has zero tokens, or if either is not well-formed per
/// [`MultiVectorEmbedding::is_well_formed`] (its `data` length does not match
/// `num_tokens * dim`).
///
/// Pure CPU primitive — available without ONNX Runtime.
///
#[cfg(any(feature = "late-interaction-presets", feature = "late-interaction"))]
pub fn max_sim_score(query: &MultiVectorEmbedding, doc: &MultiVectorEmbedding) -> f64 {
    if query.dim != doc.dim
        || query.dim == 0
        || query.num_tokens == 0
        || doc.num_tokens == 0
        || !query.is_well_formed()
        || !doc.is_well_formed()
    {
        return 0.0;
    }

    query
        .rows()
        .map(|q_row| {
            doc.rows()
                .map(|d_row| q_row.iter().zip(d_row.iter()).map(|(a, b)| a * b).sum::<f32>())
                .fold(f32::NEG_INFINITY, f32::max)
        })
        .sum::<f32>() as f64
}

/// Rank a set of documents against a query by MaxSim score, descending.
///
/// Mirrors the sort/truncate shape of `crate::reranking`'s `build_results`,
/// minus top-k truncation (callers slice the returned `Vec` themselves).
///
/// Pure CPU primitive — available without ONNX Runtime.
///
#[cfg(any(feature = "late-interaction-presets", feature = "late-interaction"))]
pub fn max_sim_rank(query: &MultiVectorEmbedding, docs: &[MultiVectorEmbedding]) -> Vec<LateInteractionMatch> {
    let mut results: Vec<LateInteractionMatch> = docs
        .iter()
        .enumerate()
        .map(|(index, doc)| LateInteractionMatch {
            index,
            score: max_sim_score(query, doc) as f32,
        })
        .collect();

    results.sort_by(|a, b| crate::utils::cmp_desc_nan_last(a.score, b.score));
    results
}

#[cfg(feature = "late-interaction")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct LateInteractionEngineCacheKey {
    repo_name: String,
    model_file: String,
    additional_files: Vec<String>,
    revision: String,
    max_length: usize,
    query_max_length: usize,
    cache_root: String,
    acceleration: crate::inference::ort::onnx::OnnxAccelerationCacheKey,
}

/// The model files and token limits that identify one late-interaction engine.
#[cfg(feature = "late-interaction")]
#[derive(Clone, Copy)]
struct EngineModel<'a> {
    repo_name: &'a str,
    model_file: &'a str,
    additional_files: &'a [String],
    max_length: usize,
    query_max_length: usize,
    /// The revision a `Custom` model asks for.
    revision: Option<&'a str>,
}

#[cfg(feature = "late-interaction")]
impl LateInteractionEngineCacheKey {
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
            query_max_length: model.query_max_length,
            cache_root,
            acceleration,
        }
    }
}

#[cfg(feature = "late-interaction")]
static FAMILY: LazyLock<RetrievalFamily<LateInteractionEngineCacheKey, LateInteractionEngine>> = LazyLock::new(|| {
    RetrievalFamily::new(
        "xberg-io/late-interaction-models",
        LATE_INTERACTION_REVISION,
        LATE_INTERACTION_SHA256_MANIFEST,
        late_err,
    )
});

#[cfg(feature = "late-interaction")]
impl crate::inference::ort::onnx::family::EngineKey for LateInteractionEngineCacheKey {
    fn repo_name(&self) -> &str {
        &self.repo_name
    }

    fn model_file(&self) -> &str {
        &self.model_file
    }
}

/// Module-tagged error constructor threaded into the shared onnx helpers.
#[cfg(feature = "late-interaction")]
fn late_err(msg: String) -> crate::XbergError {
    crate::XbergError::embedding(msg)
}

/// Resolve `(repo, model_file, additional_files, max_length, query_max_length)`
/// from a config model.
#[cfg(feature = "late-interaction")]
fn resolve_model_info(
    model_type: &crate::core::config::LateInteractionModelType,
    config_max_length: usize,
    config_query_max_length: usize,
) -> crate::Result<(String, String, Vec<String>, usize, usize)> {
    use crate::core::config::LateInteractionModelType as M;
    match model_type {
        M::Preset { name } => {
            let preset =
                get_preset(name).ok_or_else(|| late_err(format!("Unknown late-interaction preset: {name}")))?;
            Ok((
                preset.model_repo,
                preset.model_file,
                preset.additional_files,
                preset.max_length,
                preset.query_max_length,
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
            Ok((
                model_id.clone(),
                file,
                additional_files.clone(),
                max_len,
                config_query_max_length,
            ))
        }
        M::Plugin { .. } => Err(late_err(
            "Plugin late-interaction backends are not yet supported; use Preset or Custom".to_string(),
        )),
    }
}

/// Whether the files a load of `config` resolves are cached. Reads no network.
#[cfg(all(feature = "late-interaction", not(target_arch = "wasm32")))]
pub(crate) fn model_cached(config: &crate::core::config::LateInteractionConfig) -> crate::Result<bool> {
    let (repo, model_file, additional_files, _, _) =
        resolve_model_info(&config.model, config.max_length, config.query_max_length)?;
    let revision = (repo == "xberg-io/late-interaction-models").then_some(LATE_INTERACTION_REVISION);
    crate::models::download::hf_model_cached(
        &repo,
        &model_file,
        &additional_files,
        revision,
        config.cache_dir.as_deref(),
    )
    .map_err(|error| late_err(error.to_string()))
}

/// The query and document marker tokens of `model_file` in `repo_name`. Each preset names the
/// tokens its model was trained with; any other model is read as defining `[Q]` and `[D]`.
#[cfg(feature = "late-interaction")]
fn role_marker_tokens(repo_name: &str, model_file: &str) -> (&'static str, &'static str) {
    match (repo_name, model_file) {
        ("xberg-io/late-interaction-models", "colbert-small-v1/model.onnx") => ("[unused0]", "[unused1]"),
        // The trailing space is part of the token. ~keep
        ("xberg-io/late-interaction-models", "gte-moderncolbert-v1/model.onnx") => ("[Q] ", "[D] "),
        _ => ("[Q]", "[D]"),
    }
}

/// The vocabulary ids of [`role_marker_tokens`], each `None` if the tokenizer lacks the token.
#[cfg(feature = "late-interaction")]
fn role_marker_ids(tokenizer: &tokenizers::Tokenizer, repo_name: &str, model_file: &str) -> (Option<u32>, Option<u32>) {
    let (query, document) = role_marker_tokens(repo_name, model_file);
    (tokenizer.token_to_id(query), tokenizer.token_to_id(document))
}

/// CoreML fails at inference for this pinned preset on macOS, although session creation succeeds.
/// Keep explicit provider requests and custom models on their requested routes.
#[cfg(feature = "late-interaction")]
fn use_cpu_for_preset(
    model: &crate::core::config::LateInteractionModelType,
    provider: crate::core::config::acceleration::ExecutionProviderType,
    is_macos: bool,
    revision: &str,
) -> bool {
    use crate::core::config::LateInteractionModelType;
    use crate::core::config::acceleration::ExecutionProviderType;

    is_macos
        && provider == ExecutionProviderType::Auto
        && matches!(model, LateInteractionModelType::Preset { name } if name == "gte-moderncolbert")
        && revision == "bcaafd6b4e8f0e1da252661f80ca894c714d1f62"
        && get_preset("gte-moderncolbert").is_some_and(|preset| {
            preset.model_repo == "xberg-io/late-interaction-models"
                && preset.model_file == "gte-moderncolbert-v1/model.onnx"
        })
}

#[cfg(all(test, feature = "late-interaction"))]
mod provider_selection_tests;

/// Get or initialize a late-interaction engine from cache.
#[cfg(feature = "late-interaction")]
fn get_or_init_engine(
    model: EngineModel<'_>,
    cache_dir: Option<std::path::PathBuf>,
    progress: crate::core::config::DownloadProgress,
    accel: Option<crate::core::config::acceleration::AccelerationConfig>,
    auto_cpu: bool,
) -> crate::Result<Arc<LateInteractionEngine>> {
    let EngineModel {
        repo_name,
        model_file,
        additional_files,
        max_length,
        query_max_length,
        revision,
    } = model;
    let (revision, manifest) = FAMILY.pinned_source(repo_name, revision)?;
    let engine_key = LateInteractionEngineCacheKey::new(
        model,
        revision,
        crate::models::download::hf_cache_key(cache_dir.as_deref()),
        if auto_cpu {
            crate::inference::ort::onnx::OnnxAccelerationCacheKey::from_resolved(
                crate::core::config::acceleration::ExecutionProviderType::Cpu,
                0,
            )
        } else {
            crate::inference::ort::onnx::OnnxAccelerationCacheKey::new(accel.as_ref())
        },
    );

    let files = ModelFiles {
        repo_name,
        model_file,
        additional_files,
        revision,
        manifest,
    };
    FAMILY.get_or_init(engine_key, files, cache_dir.as_deref(), progress, |files| {
        let tokenizer = crate::inference::ort::onnx::load_tokenizer(files, max_length, late_err)?;
        let sessions = if auto_cpu {
            crate::inference::ort::onnx::build_session_pool_with_auto_cpu(&files.model, accel.as_ref(), late_err, true)?
        } else {
            crate::inference::ort::onnx::build_session_pool(&files.model, accel.as_ref(), late_err)?
        };

        let (query_marker_id, doc_marker_id) = role_marker_ids(&tokenizer, repo_name, model_file);
        let mask_id = tokenizer.token_to_id("[MASK]");

        Ok(LateInteractionEngine::pooled(
            tokenizer,
            sessions,
            query_marker_id,
            doc_marker_id,
            mask_id,
            query_max_length,
        ))
    })
}

/// Fetch or build the cached engine for `config`; embedding and warming share it so both resolve
/// the same cache key.
#[cfg(feature = "late-interaction")]
fn engine_for(config: &crate::core::config::LateInteractionConfig) -> crate::Result<Arc<LateInteractionEngine>> {
    let (repo, model_file, additional, max_len, query_max_len) =
        resolve_model_info(&config.model, config.max_length, config.query_max_length)?;
    let revision = match &config.model {
        crate::core::config::LateInteractionModelType::Custom { revision, .. } => revision.as_deref(),
        _ => None,
    };
    let auto_cpu = use_cpu_for_preset(
        &config.model,
        crate::inference::discovery::resolve_execution_provider(config.acceleration.as_ref()),
        cfg!(target_os = "macos"),
        LATE_INTERACTION_REVISION,
    );
    if auto_cpu {
        tracing::debug!("using CPU for the pinned gte-moderncolbert preset on macOS");
    }
    get_or_init_engine(
        EngineModel {
            repo_name: &repo,
            model_file: &model_file,
            additional_files: &additional,
            max_length: max_len,
            query_max_length: query_max_len,
            revision,
        },
        config.cache_dir.clone(),
        config.into(),
        config.acceleration.clone(),
        auto_cpu,
    )
}

/// Load the engine an embedding with `config` will request; see [`crate::models::warm`].
#[cfg(feature = "late-interaction")]
pub(crate) fn warm_engine(config: &crate::core::config::LateInteractionConfig) -> crate::Result<()> {
    if matches!(
        config.model,
        crate::core::config::LateInteractionModelType::Plugin { .. }
    ) {
        return Err(crate::XbergError::validation(
            "startup warming supports local preset and custom late-interaction models, not plugin backends",
        ));
    }
    engine_for(config).map(|_| ())
}

/// Resolve the repository and model file that identify `model` in the engine cache.
#[cfg(feature = "late-interaction")]
fn resolve_model_identity(model: &crate::core::config::LateInteractionModelType) -> crate::Result<(String, String)> {
    use crate::core::config::LateInteractionModelType as M;
    match model {
        M::Preset { name } => {
            let preset =
                get_preset(name).ok_or_else(|| late_err(format!("Unknown late-interaction preset: {name}")))?;
            Ok((preset.model_repo, preset.model_file))
        }
        M::Custom {
            model_id, model_file, ..
        } => Ok((
            model_id.clone(),
            model_file.clone().unwrap_or_else(|| DEFAULT_MODEL_FILE.to_string()),
        )),
        M::Plugin { .. } => Err(late_err(
            "Plugin late-interaction backends keep no local model to evict; use Preset or Custom".to_string(),
        )),
    }
}

/// Drop every resident late-interaction engine loaded for `model` so its memory can be freed.
///
/// Engines are matched by repository and model file, whatever sequence lengths,
/// acceleration or cache directory they were loaded with. A caller that still
/// holds an engine keeps it alive until it drops its handle. Returns the number
/// of engines removed; `Ok(0)` means none was resident.
///
/// # Errors
///
/// - [`crate::XbergError::Embedding`] for an unknown preset or a `Plugin` model.
#[cfg(feature = "late-interaction")]
#[cfg_attr(alef, alef(skip))]
pub fn evict_model(model: &crate::core::config::LateInteractionModelType) -> crate::Result<usize> {
    let (repo_name, model_file) = resolve_model_identity(model)?;
    Ok(FAMILY.evict(&repo_name, &model_file))
}

/// Drop every resident late-interaction engine. Returns the number of engines removed.
#[cfg(feature = "late-interaction")]
#[cfg_attr(alef, alef(skip))]
pub fn clear_engine_cache() -> usize {
    FAMILY.clear()
}

/// Bound the number of late-interaction engines kept resident, or lift the bound with `None`.
///
/// When a new engine would exceed the bound, the least recently used one is
/// dropped first. Lowering the bound drops engines at once. The default is 2 engines.
#[cfg(feature = "late-interaction")]
#[cfg_attr(alef, alef(skip))]
pub fn set_engine_cache_limit(max_resident: Option<NonZeroUsize>) {
    FAMILY.set_limit(max_resident);
}

#[cfg(all(test, feature = "late-interaction"))]
pub(crate) fn resident_limit() -> NonZeroUsize {
    FAMILY.limit()
}

#[cfg(feature = "late-interaction")]
fn map_engine_err(e: engine::LateInteractionError) -> crate::XbergError {
    use engine::LateInteractionError as E;
    match e {
        E::Tokenizer(m) => late_err(format!("Tokenization failed: {m}")),
        E::Ort(err) => late_err(format!("Late-interaction inference failed: {err}")),
        E::Shape(m) => late_err(format!("Unexpected model output shape: {m}")),
        E::NoOutput => late_err("Late-interaction model produced no output".to_string()),
        E::Deadline(error) => error,
    }
}

/// Generate ColBERT multi-vector embeddings for a batch of texts.
///
/// `role` selects marker-token insertion: a query takes the model's query marker and fixed-length
/// query augmentation padding, a document takes its document marker, and
/// [`EmbedRole::Raw`](crate::EmbedRole::Raw) takes neither. The presets use the markers their models
/// define; a `Custom` model is read as defining `[Q]` and `[D]`.
///
/// Returns one [`MultiVectorEmbedding`] per input text, in order.
///
/// # Errors
///
/// Returns an error if the model cannot be downloaded/loaded, if ONNX Runtime
/// is unavailable, or if a `Plugin` model is selected (not yet supported).
/// Returns [`XbergError::Timeout`](crate::XbergError::Timeout) if the call runs longer than
/// [`embed_timeout_secs`](crate::core::config::LateInteractionConfig::embed_timeout_secs).
///
#[cfg(feature = "late-interaction")]
pub fn embed_multi_vector(
    texts: &[String],
    config: &crate::core::config::LateInteractionConfig,
    role: crate::core::config::EmbedRole,
) -> crate::Result<Vec<MultiVectorEmbedding>> {
    embed_multi_vector_ref(texts, config, role)
}

/// [`embed_multi_vector`] for a caller that holds borrowed texts.
#[cfg(feature = "late-interaction")]
pub(crate) fn embed_multi_vector_ref<T: AsRef<str>>(
    texts: &[T],
    config: &crate::core::config::LateInteractionConfig,
    role: crate::core::config::EmbedRole,
) -> crate::Result<Vec<MultiVectorEmbedding>> {
    embed_multi_vector_on(texts, config, role, engine_for)
}

/// [`embed_multi_vector_ref`] on the engine `load` returns for `config`.
#[cfg(feature = "late-interaction")]
fn embed_multi_vector_on<T: AsRef<str>>(
    texts: &[T],
    config: &crate::core::config::LateInteractionConfig,
    role: crate::core::config::EmbedRole,
    load: impl FnOnce(&crate::core::config::LateInteractionConfig) -> crate::Result<Arc<LateInteractionEngine>>,
) -> crate::Result<Vec<MultiVectorEmbedding>> {
    if texts.is_empty() {
        return Ok(Vec::new());
    }

    check_config(config)?;

    let engine = load(config)?;
    let deadline = Deadline::start(config.embed_timeout_secs);
    embed_loaded(&engine, texts, config.batch_size, role, &deadline)
}

/// Reject a `config` no call can run with, before a model is loaded for it.
#[cfg(feature = "late-interaction")]
fn check_config(config: &crate::core::config::LateInteractionConfig) -> crate::Result<()> {
    if config.batch_size == 0 {
        return Err(crate::XbergError::validation("batch_size must be greater than zero"));
    }
    crate::core::config_validation::validate_timeout_secs("embed_timeout_secs", config.embed_timeout_secs)
}

/// Embed `texts` on a loaded engine, failing with [`crate::XbergError::Timeout`] once `deadline`
/// runs out between or after its batches.
#[cfg(feature = "late-interaction")]
fn embed_loaded<T: AsRef<str>>(
    engine: &LateInteractionEngine,
    texts: &[T],
    batch_size: usize,
    role: crate::core::config::EmbedRole,
    deadline: &Deadline,
) -> crate::Result<Vec<MultiVectorEmbedding>> {
    let embeddings = engine
        .embed(texts, batch_size, role, deadline)
        .map_err(map_engine_err)?;
    deadline.check()?;
    Ok(embeddings)
}

/// Async wrapper over [`embed_multi_vector`]: runs the blocking ONNX inference
/// on a bounded blocking-task pool so it does not stall the async runtime.
///
#[cfg(all(feature = "late-interaction", feature = "tokio-runtime"))]
pub async fn embed_multi_vector_async(
    texts: Vec<String>,
    config: &crate::core::config::LateInteractionConfig,
    role: crate::core::config::EmbedRole,
) -> crate::Result<Vec<MultiVectorEmbedding>> {
    embed_multi_vector_async_on(texts, config, role, engine_for).await
}

/// [`embed_multi_vector_async`] on the engine `load` returns for `config`.
#[cfg(all(feature = "late-interaction", feature = "tokio-runtime"))]
async fn embed_multi_vector_async_on(
    texts: Vec<String>,
    config: &crate::core::config::LateInteractionConfig,
    role: crate::core::config::EmbedRole,
    load: impl FnOnce(&crate::core::config::LateInteractionConfig) -> crate::Result<Arc<LateInteractionEngine>>
    + Send
    + 'static,
) -> crate::Result<Vec<MultiVectorEmbedding>> {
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
        "Late-interaction",
        late_err,
        move || load(&config),
        move |engine, deadline| embed_loaded(&engine, &texts, batch_size, role, &deadline),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "late-interaction")]
    #[test]
    fn preset_manifest_pins_only_the_owned_repository() {
        assert_eq!(FAMILY.pinned_source("org/custom", None).unwrap(), (None, None));
        assert_eq!(
            FAMILY.pinned_source("org/custom", Some("v2")).unwrap(),
            (Some("v2"), None)
        );
        assert_eq!(
            FAMILY
                .pinned_source("xberg-io/late-interaction-models", Some(LATE_INTERACTION_REVISION))
                .unwrap(),
            (Some(LATE_INTERACTION_REVISION), Some(LATE_INTERACTION_SHA256_MANIFEST))
        );
        assert!(matches!(
            FAMILY.pinned_source("xberg-io/late-interaction-models", Some("main")),
            Err(crate::XbergError::Validation { .. })
        ));
        assert_eq!(
            FAMILY.pinned_source("xberg-io/late-interaction-models", None).unwrap(),
            (Some(LATE_INTERACTION_REVISION), Some(LATE_INTERACTION_SHA256_MANIFEST))
        );
        for preset in LATE_INTERACTION_PRESETS.iter() {
            assert_eq!(
                FAMILY.pinned_source(&preset.model_repo, None).unwrap().1,
                Some(LATE_INTERACTION_SHA256_MANIFEST),
                "{}",
                preset.name
            );
        }
    }

    #[cfg(feature = "late-interaction")]
    #[test]
    fn a_zero_batch_size_is_rejected_before_the_model_loads() {
        let config = crate::core::config::LateInteractionConfig {
            batch_size: 0,
            ..Default::default()
        };

        let error = embed_multi_vector(&["text".to_string()], &config, crate::core::config::EmbedRole::Document)
            .expect_err("zero batch size");

        assert_eq!(
            error.to_string(),
            "Validation error: batch_size must be greater than zero"
        );
    }

    #[cfg(feature = "late-interaction")]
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

        let error = map_engine_err(engine::LateInteractionError::Ort(cause));

        assert!(matches!(error, crate::XbergError::Embedding { .. }), "{error:?}");
        assert_eq!(
            error.to_string(),
            "Embedding error: Late-interaction inference failed: \
             ORT: An error occurred while attempting to load libonnxruntime"
        );
    }

    /// Fail-closed guarantee: every hosted late-interaction preset's weight file (and
    /// any external-data sibling) must be pinned in `presets.sha256sum`.
    #[test]
    fn every_preset_file_is_pinned_in_manifest() {
        let manifest = crate::models::download::parse_sha256_manifest(LATE_INTERACTION_SHA256_MANIFEST).unwrap();
        let pinned: std::collections::HashSet<&str> = manifest.iter().map(|(p, _)| p.as_str()).collect();
        for preset in LATE_INTERACTION_PRESETS.iter() {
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
        assert!(!LATE_INTERACTION_PRESETS.is_empty());
        assert!(list_presets().contains(&"colbert".to_string()));
        let p = get_preset("colbert").expect("colbert preset present");
        assert_eq!(p.model_repo, "xberg-io/late-interaction-models");
        assert_eq!(p.model_file, "colbert-small-v1/model.onnx");
        assert_eq!(p.query_max_length, 32);
        assert!(get_preset("does-not-exist").is_none());
    }

    #[test]
    fn multi_vector_embedding_serde_roundtrip() {
        let mv = MultiVectorEmbedding {
            num_tokens: 2,
            dim: 3,
            data: vec![0.1, 0.2, 0.3, 0.4, 0.5, 0.6],
        };
        let json = serde_json::to_string(&mv).unwrap();
        let back: MultiVectorEmbedding = serde_json::from_str(&json).unwrap();
        assert_eq!(mv, back);
    }

    #[test]
    fn rows_iterates_token_vectors() {
        let mv = MultiVectorEmbedding {
            num_tokens: 2,
            dim: 2,
            data: vec![1.0, 2.0, 3.0, 4.0],
        };
        let rows: Vec<&[f32]> = mv.rows().collect();
        assert_eq!(rows, vec![[1.0, 2.0].as_slice(), [3.0, 4.0].as_slice()]);
    }

    #[test]
    fn max_sim_score_sums_best_match_per_query_token() {
        let query = MultiVectorEmbedding {
            num_tokens: 2,
            dim: 2,
            data: vec![1.0, 0.0, 0.0, 1.0],
        };
        let doc = MultiVectorEmbedding {
            num_tokens: 2,
            dim: 2,
            data: vec![1.0, 0.0, 0.6, 0.8],
        };
        let score = max_sim_score(&query, &doc);
        assert!((score - 1.8).abs() < 1e-5, "expected 1.8, got {score}");
    }

    #[test]
    fn max_sim_score_zero_on_dim_mismatch() {
        let query = MultiVectorEmbedding {
            num_tokens: 1,
            dim: 2,
            data: vec![1.0, 0.0],
        };
        let doc = MultiVectorEmbedding {
            num_tokens: 1,
            dim: 3,
            data: vec![1.0, 0.0, 0.0],
        };
        assert_eq!(max_sim_score(&query, &doc), 0.0);
    }

    #[test]
    fn max_sim_score_zero_on_empty_tokens() {
        let query = MultiVectorEmbedding {
            num_tokens: 0,
            dim: 2,
            data: vec![],
        };
        let doc = MultiVectorEmbedding {
            num_tokens: 1,
            dim: 2,
            data: vec![1.0, 0.0],
        };
        assert_eq!(max_sim_score(&query, &doc), 0.0);
    }

    #[test]
    fn is_well_formed_checks_data_length_against_shape() {
        let ok = MultiVectorEmbedding {
            num_tokens: 2,
            dim: 3,
            data: vec![0.0; 6],
        };
        assert!(ok.is_well_formed());

        let short = MultiVectorEmbedding {
            num_tokens: 2,
            dim: 3,
            data: vec![0.0; 5],
        };
        assert!(!short.is_well_formed());

        let overflow = MultiVectorEmbedding {
            num_tokens: u32::MAX,
            dim: u32::MAX,
            data: vec![0.0; 1],
        };
        assert!(!overflow.is_well_formed());
    }

    #[test]
    fn max_sim_score_zero_on_malformed_buffer() {
        let query = MultiVectorEmbedding {
            num_tokens: 1,
            dim: 2,
            data: vec![1.0, 0.0],
        };
        let malformed_doc = MultiVectorEmbedding {
            num_tokens: 2,
            dim: 2,
            data: vec![1.0, 0.0, 0.6],
        };
        assert_eq!(max_sim_score(&query, &malformed_doc), 0.0);
    }

    #[test]
    fn max_sim_rank_sorts_descending_by_score() {
        let query = MultiVectorEmbedding {
            num_tokens: 1,
            dim: 2,
            data: vec![1.0, 0.0],
        };
        let docs = vec![
            MultiVectorEmbedding {
                num_tokens: 1,
                dim: 2,
                data: vec![0.5, 0.0],
            },
            MultiVectorEmbedding {
                num_tokens: 1,
                dim: 2,
                data: vec![1.0, 0.0],
            },
            MultiVectorEmbedding {
                num_tokens: 1,
                dim: 2,
                data: vec![0.1, 0.0],
            },
        ];
        let ranked = max_sim_rank(&query, &docs);
        assert_eq!(ranked.len(), 3);
        assert_eq!(ranked[0].index, 1);
        assert_eq!(ranked[1].index, 0);
        assert_eq!(ranked[2].index, 2);
        assert!(ranked[0].score >= ranked[1].score);
        assert!(ranked[1].score >= ranked[2].score);
    }

    #[cfg(feature = "late-interaction")]
    #[test]
    fn embed_multi_vector_rejects_a_time_limit_above_seven_days() {
        let config = crate::core::config::LateInteractionConfig {
            model: crate::core::config::LateInteractionModelType::Preset {
                name: "no-such-preset".to_string(),
            },
            embed_timeout_secs: 604_801,
            ..Default::default()
        };

        let error = embed_multi_vector(&["text".to_string()], &config, crate::core::config::EmbedRole::Document)
            .expect_err("limit above seven days");

        assert_eq!(
            error.to_string(),
            "Validation error: embed_timeout_secs must be at most 604800 seconds (0 disables the limit), got 604801"
        );
    }
}

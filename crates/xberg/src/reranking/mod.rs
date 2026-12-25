//! Cross-encoder reranking support.
//!
//! This module provides `(query, document)` pair scoring using ONNX cross-encoder
//! models. Reranking is the standard "second pass" in retrieval pipelines:
//! a first-pass embedding search retrieves a candidate set cheaply; reranking
//! rescores and reorders those candidates by true relevance to the query.
//!
//! Three backend variants are supported:
//! - **Local ONNX** — cross-encoder models (ms-marco, bge-reranker) via ONNX Runtime.
//! - **liter-llm** — provider-hosted rerankers (Cohere, Jina, Voyage) via an API.
//! - **In-process plugin** — caller-supplied backends registered via
//!   [`crate::plugins::register_reranker_backend`].
//!
//! # Download/cache machinery
//!
//! The ONNX path downloads models, loads the tokenizer, and builds the ORT
//! session through the shared [`crate::onnx`] helpers (enabled by the
//! `onnx-runtime` feature that `reranker` pulls in), so no download/lock or ORT
//! diagnostic code is duplicated here — the cross-encoder pair encoding is the
//! only reranker-specific step, applied at inference time via `EncodeInput::Dual`.
//!

#[cfg(feature = "reranker")]
pub mod engine;

use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

pub use crate::types::ranking::RerankedDocument;

#[cfg(feature = "reranker")]
use crate::deadline::Deadline;
#[cfg(feature = "reranker")]
use engine::RerankerEngine;
#[cfg(feature = "reranker")]
use std::num::NonZeroUsize;
#[cfg(feature = "reranker")]
use std::sync::Arc;

#[cfg(feature = "reranker")]
use crate::onnx::family::{ModelFiles, RetrievalFamily};

/// Path of the ONNX model inside a `Custom` reranker repository when none is given.
#[cfg(feature = "reranker")]
const CUSTOM_MODEL_FILE: &str = "onnx/model.onnx";

#[cfg(feature = "reranker")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct RerankerEngineCacheKey {
    repo_name: String,
    model_file: String,
    additional_files: Vec<String>,
    revision: String,
    max_length: usize,
    cache_root: String,
    acceleration: crate::onnx::OnnxAccelerationCacheKey,
    head: crate::core::config::reranker::RerankerHead,
}

#[cfg(all(test, feature = "reranker"))]
mod engine_cache_key_tests {
    use super::*;
    use crate::core::config::acceleration::{AccelerationConfig, ExecutionProviderType};
    use crate::core::config::reranker::RerankerHead;
    use ahash::AHashMap;

    fn key(
        additional_files: &[String],
        max_length: usize,
        acceleration: &AccelerationConfig,
        head: RerankerHead,
    ) -> RerankerEngineCacheKey {
        key_at(Some("revision"), additional_files, max_length, acceleration, head)
    }

    fn key_at(
        revision: Option<&str>,
        additional_files: &[String],
        max_length: usize,
        acceleration: &AccelerationConfig,
        head: RerankerHead,
    ) -> RerankerEngineCacheKey {
        RerankerEngineCacheKey::new(
            "owner/model",
            "model.onnx",
            additional_files,
            revision,
            max_length,
            "cache-root".to_string(),
            crate::onnx::OnnxAccelerationCacheKey::from_resolved(acceleration.provider.clone(), acceleration.device_id),
            head,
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
        let original = key(&files, 512, &cpu, RerankerHead::CrossEncoder);
        let equal = key(&files, 512, &cpu, RerankerHead::CrossEncoder);
        let mut cache = AHashMap::new();
        cache.insert(original, 7_u8);

        assert_eq!(cache.get(&equal), Some(&7));
        assert_eq!(cache.get(&key(&files, 1024, &cpu, RerankerHead::CrossEncoder)), None);
        assert_eq!(cache.get(&key(&files, 512, &cuda, RerankerHead::CrossEncoder)), None);
        assert_eq!(cache.get(&key(&[], 512, &cpu, RerankerHead::CrossEncoder)), None);
        assert_eq!(
            cache.get(&key(&reversed_files, 512, &cpu, RerankerHead::CrossEncoder)),
            None
        );
        assert_eq!(cache.get(&key(&files, 512, &cpu, RerankerHead::Qwen3Generative)), None);
    }

    #[test]
    fn engine_cache_key_tells_custom_revisions_apart() {
        let cpu = AccelerationConfig {
            provider: ExecutionProviderType::Cpu,
            device_id: 0,
        };
        let at = |revision| key_at(revision, &[], 512, &cpu, RerankerHead::CrossEncoder);
        let mut cache = AHashMap::new();
        cache.insert(at(Some("v2")), 2_u8);
        cache.insert(at(None), 1_u8);

        assert_eq!(cache.get(&at(Some("v2"))), Some(&2));
        assert_eq!(cache.get(&at(Some("main"))), Some(&1));
        assert_ne!(at(Some("main")), at(Some("v2")));
    }
}

#[cfg(feature = "reranker")]
impl RerankerEngineCacheKey {
    #[allow(clippy::too_many_arguments)]
    fn new(
        repo_name: &str,
        model_file: &str,
        additional_files: &[String],
        revision: Option<&str>,
        max_length: usize,
        cache_root: String,
        acceleration: crate::onnx::OnnxAccelerationCacheKey,
        head: crate::core::config::reranker::RerankerHead,
    ) -> Self {
        Self {
            repo_name: repo_name.to_string(),
            model_file: model_file.to_string(),
            additional_files: additional_files.to_vec(),
            revision: revision.unwrap_or("main").to_string(),
            max_length,
            cache_root,
            acceleration,
            head,
        }
    }
}

#[cfg(feature = "reranker")]
static FAMILY: LazyLock<RetrievalFamily<RerankerEngineCacheKey, RerankerEngine>> = LazyLock::new(|| {
    RetrievalFamily::new(
        "xberg-io/reranker-models",
        RERANKER_MODEL_REVISION,
        RERANKER_SHA256_MANIFEST,
        rerank_err,
    )
});

#[cfg(feature = "reranker")]
impl crate::onnx::family::EngineKey for RerankerEngineCacheKey {
    fn repo_name(&self) -> &str {
        &self.repo_name
    }

    fn model_file(&self) -> &str {
        &self.model_file
    }
}

/// Metadata for a bundled reranker preset.
///
/// All string fields are owned `String` for FFI compatibility — instances are
/// safe to clone and pass across language boundaries.
///
#[cfg(feature = "reranker-presets")]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RerankerPreset {
    /// Short identifier (catalog name, e.g. `"bge-reranker-base"`).
    pub name: String,
    /// HuggingFace repository name for the model.
    pub model_repo: String,
    /// Path to the ONNX model file within the repo.
    pub model_file: String,
    /// Sibling files that must be downloaded alongside `model_file`.
    ///
    /// Empty for most presets. Used by repos that split the weight blob —
    /// e.g. `rozgo/bge-reranker-v2-m3` ships the model in `model.onnx` plus a
    /// co-located `model.onnx.data` payload.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_files: Vec<String>,
    /// Maximum token sequence length the model supports.
    pub max_length: usize,
    /// Human-readable description of the preset's intended use case.
    pub description: String,
    /// Scoring head for the ONNX model's output tensor.
    ///
    /// Defaults to [`crate::core::config::reranker::RerankerHead::CrossEncoder`]
    /// for all existing presets. Set to `Qwen3Generative` for Qwen3
    /// generative-reranker checkpoints.
    #[serde(default)]
    pub head: crate::core::config::reranker::RerankerHead,
}

/// All available reranker presets.
///
/// **Source of truth**: mirrors the `RerankerModel` catalog of
/// [fastembed-rs](https://github.com/Anush008/fastembed-rs) verbatim. Every
/// `model_repo` + `model_file` + `additional_files` triple here is the path
/// fastembed-rs uses, which they keep verified against the live HuggingFace
/// hub. When fastembed-rs publishes a new catalog entry, mirror it here in
/// one PR; do not invent paths.
///
/// Refresh procedure: read fastembed-rs `src/models/reranking.rs` on the
/// `main` branch and update this list to match. The `live-hf` CI job will
/// fail loudly if any preset path 404s.
///
#[cfg(any(feature = "reranker", test))]
/// SHA-256 manifest pinning every hosted reranker preset file, verified at
/// download time by [`crate::onnx::download_model_files`].
pub(crate) const RERANKER_SHA256_MANIFEST: &str = include_str!("presets.sha256sum");

#[cfg(feature = "reranker")]
pub(crate) const RERANKER_MODEL_REVISION: &str = "3d655b40f2e1e087460434a143b11afac4947318";

/// Hosted models whose graph the CoreML execution provider cannot run: ONNX Runtime accepts the
/// session, then every inference fails with "Unable to compute the prediction using a neural
/// network model" (#2159). The failure is independent of CoreML's model format, compute units,
/// static-shape and subgraph options and of the graph optimization level, so these models stay
/// off CoreML until the cause is found. ~keep
#[cfg(feature = "reranker")]
const COREML_INCOMPATIBLE_MODELS: &[(&str, &str)] = &[("xberg-io/reranker-models", "ettin-reranker-150m/model.onnx")];

/// Keep a CoreML-incompatible model off CoreML when the provider was left to `Auto`.
///
/// An explicit `coreml` request is returned unchanged, so a caller who asked for it still gets
/// the real error. Other platforms are returned unchanged too: `Auto` does not pick CoreML there.
#[cfg(feature = "reranker")]
fn auto_acceleration_for_model(
    repo_name: &str,
    model_file: &str,
    accel: Option<crate::core::config::acceleration::AccelerationConfig>,
    on_macos: bool,
) -> Option<crate::core::config::acceleration::AccelerationConfig> {
    use crate::core::config::acceleration::{AccelerationConfig, ExecutionProviderType};

    let incompatible = COREML_INCOMPATIBLE_MODELS.contains(&(repo_name, model_file));
    let is_auto = accel.as_ref().is_none_or(|a| a.provider == ExecutionProviderType::Auto);
    if on_macos && incompatible && is_auto {
        tracing::debug!(model = model_file, "reranker: CoreML cannot run this model, using CPU");
        return Some(AccelerationConfig {
            provider: ExecutionProviderType::Cpu,
            device_id: accel.map_or(0, |a| a.device_id),
        });
    }
    accel
}

pub static RERANKER_PRESETS: LazyLock<Vec<RerankerPreset>> = LazyLock::new(|| {
    vec![
        RerankerPreset {
            name: "bge-reranker-base".to_string(),
            model_repo: "xberg-io/reranker-models".to_string(),
            model_file: "bge-reranker-base/model.onnx".to_string(),
            additional_files: Vec::new(),
            max_length: 512,
            description: "BGE cross-encoder base (~278M params, EN + ZH). Best for: \
                general-purpose RAG, production deployments, English or Chinese documents."
                .to_string(),
            head: crate::core::config::reranker::RerankerHead::CrossEncoder,
        },
        RerankerPreset {
            name: "bge-reranker-v2-m3".to_string(),
            model_repo: "xberg-io/reranker-models".to_string(),
            model_file: "bge-reranker-v2-m3/model.onnx".to_string(),
            additional_files: vec!["bge-reranker-v2-m3/model.onnx.data".to_string()],
            max_length: 8192,
            description: "BGE cross-encoder v2 M3 (568M params, 100+ languages, 8192 max-len). \
                Best for: international documents, mixed-language retrieval. \
                Mirror of the official BAAI model; the weight is split into model.onnx + model.onnx.data."
                .to_string(),
            head: crate::core::config::reranker::RerankerHead::CrossEncoder,
        },
        RerankerPreset {
            name: "jina-reranker-v1-turbo-en".to_string(),
            model_repo: "xberg-io/reranker-models".to_string(),
            model_file: "jina-reranker-v1-turbo-en/model.onnx".to_string(),
            additional_files: Vec::new(),
            max_length: 8192,
            description: "Jina reranker v1 turbo English (~37M params, 8192 max-len). \
                Best for: low-latency reranking, English documents, long-context retrieval."
                .to_string(),
            head: crate::core::config::reranker::RerankerHead::CrossEncoder,
        },
        // NOTE: `jina-reranker-v2-base-multilingual` was REMOVED — its license is
        RerankerPreset {
            name: "qwen3-reranker-0.6b".to_string(),
            model_repo: "xberg-io/reranker-models".to_string(),
            model_file: "qwen3-reranker-0.6b/model.onnx".to_string(),
            additional_files: vec!["qwen3-reranker-0.6b/model.onnx.data".to_string()],
            max_length: 512,
            description: "Qwen3 generative reranker (0.6B params, multilingual). Best for: \
                instruction-aware relevance judgment via a causal-LM yes/no head, higher quality \
                at higher latency than classic cross-encoders."
                .to_string(),
            head: crate::core::config::reranker::RerankerHead::Qwen3Generative,
        },
        RerankerPreset {
            name: "ettin-reranker-150m".to_string(),
            model_repo: "xberg-io/reranker-models".to_string(),
            model_file: "ettin-reranker-150m/model.onnx".to_string(),
            additional_files: Vec::new(),
            max_length: 7999,
            description: "Ettin cross-encoder (150M params, ModernBERT long-context, EN). Best for: \
                high-quality English reranking with long documents at cross-encoder latency."
                .to_string(),
            head: crate::core::config::reranker::RerankerHead::CrossEncoder,
        },
    ]
});

/// Friendly aliases mapped to catalog short-names.
///
/// `(alias, catalog_name)` pairs let callers say `"balanced"` or
/// `"multilingual"` and get a stable, opinionated default that may evolve
/// across releases. The catalog name is the underlying primitive — alias
/// resolution is single-hop (aliases cannot point at other aliases).
///
#[cfg(feature = "reranker-presets")]
const PRESET_ALIASES: &[(&str, &str)] = &[
    ("fast", "jina-reranker-v1-turbo-en"),
    ("balanced", "ettin-reranker-150m"),
    ("quality", "bge-reranker-v2-m3"),
    ("multilingual", "bge-reranker-v2-m3"),
];

/// Get a preset by name (returns an owned clone for FFI compatibility).
///
/// Lookup is case-sensitive. Checks the catalog literals first; falls back
/// to the alias table for the documented friendly names
/// (`fast` / `balanced` / `quality` / `multilingual`).
///
#[cfg(feature = "reranker-presets")]
pub(crate) fn get_preset(name: &str) -> Option<RerankerPreset> {
    if let Some(preset) = RERANKER_PRESETS.iter().find(|p| p.name == name) {
        return Some(preset.clone());
    }
    let resolved = PRESET_ALIASES.iter().find(|(alias, _)| *alias == name)?.1;
    RERANKER_PRESETS.iter().find(|p| p.name == resolved).cloned()
}

/// List all available reranker preset names (owned clones for FFI compatibility).
///
/// Returns the catalog short-names followed by the friendly aliases, so
/// `list_presets()[..5]` is the catalog and `list_presets()[5..]` is aliases.
///
#[cfg(feature = "reranker-presets")]
pub(crate) fn list_presets() -> Vec<String> {
    let mut out: Vec<String> = RERANKER_PRESETS.iter().map(|p| p.name.clone()).collect();
    out.extend(PRESET_ALIASES.iter().map(|(alias, _)| alias.to_string()));
    out
}

/// Module-tagged error constructor threaded into the shared onnx helpers.
#[cfg(feature = "reranker")]
fn rerank_err(msg: String) -> crate::XbergError {
    crate::XbergError::reranking(msg)
}

/// Resolve the single-token vocabulary id for an answer word (`"yes"`/`"no"`),
/// robust to how different tokenizers encode a leading word.
///
/// Qwen3's reference reranker looks up the bare `"yes"`/`"no"` vocab entry, which
/// works for its own checkpoint. BPE/SentencePiece tokenizers, however, may only
/// carry the word as a leading-space variant (`"Ġyes"`, `"▁yes"`) or capitalized,
/// so this tries those direct vocab hits before falling back to encoding the bare
/// word and taking its id when it tokenizes to exactly one token — mirroring how
/// the model actually sees the answer token in context.
#[cfg(feature = "reranker")]
fn resolve_answer_token_id(tokenizer: &tokenizers::Tokenizer, word: &str) -> Option<u32> {
    let capitalized = {
        let mut chars = word.chars();
        match chars.next() {
            Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
            None => word.to_string(),
        }
    };
    let variants = [
        word.to_string(),
        format!("\u{0120}{word}"),
        format!("\u{2581}{word}"),
        capitalized,
    ];
    for variant in &variants {
        if let Some(id) = tokenizer.token_to_id(variant) {
            return Some(id);
        }
    }
    let encoding = tokenizer.encode(word, false).ok()?;
    match encoding.get_ids() {
        [single] => Some(*single),
        _ => None,
    }
}

/// Resolve the tokenizer ids for "yes" / "no" used by the Qwen3 generative-reranker head.
///
/// Looked up from the tokenizer rather than hardcoded, since the exact ids are
/// checkpoint-specific. Returns `(true_id, false_id)`.
///
/// # Errors
///
/// Returns `XbergError::Reranking` if either token cannot be resolved — this
/// would indicate an incompatible checkpoint.
#[cfg(feature = "reranker")]
fn resolve_qwen3_token_ids(tokenizer: &tokenizers::Tokenizer) -> crate::Result<(u32, u32)> {
    let true_id = resolve_answer_token_id(tokenizer, "yes").ok_or_else(|| unresolved_answer_token_error("yes"))?;
    let false_id = resolve_answer_token_id(tokenizer, "no").ok_or_else(|| unresolved_answer_token_error("no"))?;
    Ok((true_id, false_id))
}

/// Build the error returned when an answer word cannot be resolved to a single vocabulary token.
#[cfg(feature = "reranker")]
fn unresolved_answer_token_error(word: &str) -> crate::XbergError {
    crate::XbergError::reranking(format!(
        "Qwen3 generative-reranker head could not resolve \"{word}\" to exactly one token in this \
         tokenizer's vocabulary (no direct vocab match and encoding it did not yield a single token id) \
         — this usually means the loaded tokenizer is incompatible with the Qwen3 generative-reranker \
         head's yes/no scoring path (wrong tokenizer, or a merged/multi-token \"yes\"/\"no\"); check that \
         the reranker checkpoint is the expected Qwen3 generative-reranker model"
    ))
}

/// Get or initialize a reranker engine from cache.
///
/// Downloads model files from HuggingFace if needed, loads the tokenizer,
/// creates an ORT session, and caches the engine for reuse.
#[cfg(feature = "reranker")]
#[allow(clippy::too_many_arguments)]
fn get_or_init_engine(
    repo_name: &str,
    model_file: &str,
    additional_files: &[String],
    revision: Option<&str>,
    max_length: usize,
    cache_dir: Option<std::path::PathBuf>,
    progress: crate::core::config::DownloadProgress,
    accel: Option<crate::core::config::acceleration::AccelerationConfig>,
    head: crate::core::config::reranker::RerankerHead,
) -> crate::Result<Arc<RerankerEngine>> {
    let accel = auto_acceleration_for_model(repo_name, model_file, accel, cfg!(target_os = "macos"));
    let (revision, manifest) = FAMILY.pinned_source(repo_name, revision)?;
    let engine_key = RerankerEngineCacheKey::new(
        repo_name,
        model_file,
        additional_files,
        revision,
        max_length,
        crate::model_download::hf_cache_key(cache_dir.as_deref()),
        crate::onnx::OnnxAccelerationCacheKey::new(accel.as_ref()),
        head,
    );

    let files = ModelFiles {
        repo_name,
        model_file,
        additional_files,
        revision,
        manifest,
    };
    FAMILY.get_or_init(engine_key, files, cache_dir.as_deref(), progress, |files| {
        build_engine(files, max_length, accel.as_ref(), head)
    })
}

/// Fetch or build the cached engine for a `Preset` or `Custom` `config`; reranking and warming
/// share it so both resolve the same cache key.
#[cfg(feature = "reranker")]
fn engine_for(
    config: &crate::core::config::RerankerConfig,
) -> crate::Result<(Arc<RerankerEngine>, crate::core::config::reranker::RerankerHead)> {
    let (repo, model_file, additional_files, max_length, head) = resolve_model_info(&config.model)?;
    let revision = match &config.model {
        crate::core::config::RerankerModelType::Custom { revision, .. } => revision.as_deref(),
        _ => None,
    };
    let engine = get_or_init_engine(
        &repo,
        &model_file,
        &additional_files,
        revision,
        max_length,
        config.cache_dir.clone(),
        config.into(),
        config.acceleration.clone(),
        head,
    )?;
    Ok((engine, head))
}

/// Load the engine a rerank with `config` will request; see [`crate::models::warm`].
#[cfg(feature = "reranker")]
pub(crate) fn warm_engine(config: &crate::core::config::RerankerConfig) -> crate::Result<()> {
    use crate::core::config::RerankerModelType as M;
    match config.model {
        M::Llm { .. } | M::Plugin { .. } => Err(crate::XbergError::validation(
            "startup warming supports local preset and custom reranker models, not hosted or plugin backends",
        )),
        M::Preset { .. } | M::Custom { .. } => engine_for(config).map(|_| ()),
    }
}

/// Load the tokenizer and ORT session from a model's downloaded files and build its engine.
#[cfg(feature = "reranker")]
fn build_engine(
    files: &crate::onnx::DownloadedModel,
    max_length: usize,
    accel: Option<&crate::core::config::acceleration::AccelerationConfig>,
    head: crate::core::config::reranker::RerankerHead,
) -> crate::Result<RerankerEngine> {
    let tokenizer = crate::onnx::load_tokenizer(files, max_length, rerank_err)?;
    if matches!(head, crate::core::config::reranker::RerankerHead::CrossEncoder) {
        crate::onnx::check_pair_truncation(&tokenizer, rerank_err)?;
    }
    let sessions = crate::onnx::build_session_pool(&files.model, accel, rerank_err)?;

    let (true_token_id, false_token_id) = match head {
        crate::core::config::reranker::RerankerHead::Qwen3Generative => {
            let (true_id, false_id) = resolve_qwen3_token_ids(&tokenizer)?;
            (Some(true_id), Some(false_id))
        }
        crate::core::config::reranker::RerankerHead::CrossEncoder => (None, None),
    };

    Ok(RerankerEngine::pooled(
        tokenizer,
        sessions,
        head,
        true_token_id,
        false_token_id,
    ))
}

/// Resolve the repository and model file that identify `model` in the engine cache.
#[cfg(feature = "reranker")]
fn resolve_model_identity(model: &crate::core::config::RerankerModelType) -> crate::Result<(String, String)> {
    use crate::core::config::RerankerModelType as M;
    match model {
        M::Preset { name } => {
            let preset = get_preset(name)
                .ok_or_else(|| crate::XbergError::reranking(format!("Unknown reranker preset: {name}")))?;
            Ok((preset.model_repo, preset.model_file))
        }
        M::Custom {
            model_id, model_file, ..
        } => Ok((
            model_id.clone(),
            model_file.clone().unwrap_or_else(|| CUSTOM_MODEL_FILE.to_string()),
        )),
        M::Llm { .. } => Err(crate::XbergError::reranking(
            "LLM rerankers keep no local model to evict; the provider serves them over HTTP.",
        )),
        M::Plugin { .. } => Err(crate::XbergError::reranking(
            "Plugin rerankers keep no local model to evict; the registered backend owns the model lifecycle.",
        )),
    }
}

/// Drop every resident reranker engine loaded for `model` so its memory can be freed.
///
/// Engines are matched by repository and model file, whatever sequence length,
/// acceleration or cache directory they were loaded with. A caller that still
/// holds an engine keeps it alive until it drops its handle. Returns the number
/// of engines removed; `Ok(0)` means none was resident.
///
/// # Errors
///
/// - [`crate::XbergError::Reranking`] for an unknown preset, or for an `Llm` or
///   `Plugin` model, which keep no local engine.
#[cfg(feature = "reranker")]
#[cfg_attr(alef, alef(skip))]
pub fn evict_model(model: &crate::core::config::RerankerModelType) -> crate::Result<usize> {
    let (repo_name, model_file) = resolve_model_identity(model)?;
    Ok(FAMILY.evict(&repo_name, &model_file))
}

/// Drop every resident reranker engine. Returns the number of engines removed.
#[cfg(feature = "reranker")]
#[cfg_attr(alef, alef(skip))]
pub fn clear_engine_cache() -> usize {
    FAMILY.clear()
}

/// Bound the number of reranker engines kept resident, or lift the bound with `None`.
///
/// When a new engine would exceed the bound, the least recently used one is
/// dropped first. Lowering the bound drops engines at once. The default is 2 engines.
#[cfg(feature = "reranker")]
#[cfg_attr(alef, alef(skip))]
pub fn set_engine_cache_limit(max_resident: Option<NonZeroUsize>) {
    FAMILY.set_limit(max_resident);
}

#[cfg(all(test, feature = "reranker"))]
pub(crate) fn resident_limit() -> NonZeroUsize {
    FAMILY.limit()
}

/// Resolve model info (repo, model file, additional_files, max_length, head) from a RerankerModelType config.
#[cfg(feature = "reranker")]
fn resolve_model_info(
    model_type: &crate::core::config::RerankerModelType,
) -> crate::Result<(
    String,
    String,
    Vec<String>,
    usize,
    crate::core::config::reranker::RerankerHead,
)> {
    match model_type {
        crate::core::config::RerankerModelType::Preset { name } => {
            let preset = get_preset(name)
                .ok_or_else(|| crate::XbergError::reranking(format!("Unknown reranker preset: {name}")))?;
            Ok((
                preset.model_repo,
                preset.model_file,
                preset.additional_files,
                preset.max_length,
                preset.head,
            ))
        }
        crate::core::config::RerankerModelType::Custom {
            model_id,
            model_file,
            additional_files,
            max_length,
            head,
            ..
        } => {
            let len = match max_length.unwrap_or(512) {
                n if n <= 0 => {
                    return Err(crate::XbergError::Validation {
                        message: format!("max_length must be positive, got {n}"),
                        source: None,
                    });
                }
                n => n as usize,
            };
            let file = model_file.clone().unwrap_or_else(|| CUSTOM_MODEL_FILE.to_string());
            Ok((model_id.clone(), file, additional_files.clone(), len, *head))
        }
        crate::core::config::RerankerModelType::Llm { .. } => Err(crate::XbergError::reranking(
            "LLM rerankers have no local model to warm or download — the provider serves them over HTTP.",
        )),
        crate::core::config::RerankerModelType::Plugin { .. } => Err(crate::XbergError::reranking(
            "Plugin rerankers have no local model to warm or download — the registered backend owns the model lifecycle.",
        )),
    }
}

/// Validate that a plugin backend returned the correct number of scores.
#[cfg(feature = "reranker")]
fn validate_reranker_output(scores: &[f32], expected_count: usize, backend_name: &str) -> crate::Result<()> {
    if scores.len() != expected_count {
        return Err(crate::XbergError::Validation {
            message: format!(
                "Reranker backend '{backend_name}' returned {got} scores for {expected} documents",
                got = scores.len(),
                expected = expected_count,
            ),
            source: None,
        });
    }
    Ok(())
}

/// Apply sigmoid to convert a raw logit to a `[0, 1]` score.
#[cfg(any(feature = "reranker", test))]
pub(crate) fn sigmoid_f32(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

/// Build the sorted, optionally truncated result vector from raw logits.
///
/// Always applies sigmoid — used by callers (the Plugin backend path) that are
/// guaranteed to hand back raw cross-encoder-style logits. The local ONNX path
/// uses [`build_results_for_head`] instead, since its Qwen3 head already
/// returns a `[0, 1]` probability that must NOT be sigmoided a second time.
#[cfg(any(feature = "reranker", test))]
fn build_results(documents: &[String], logits: Vec<f32>, top_k: Option<usize>) -> Vec<RerankedDocument> {
    build_results_from_scores(documents, logits, top_k, sigmoid_f32)
}

/// Build the sorted, optionally truncated result vector from the local ONNX
/// engine's raw output, applying the score transform appropriate to `head`.
///
/// - [`crate::core::config::reranker::RerankerHead::CrossEncoder`] — the engine
///   returns raw logits; sigmoid is applied here to reach `[0, 1]`, exactly as
///   the original single-head implementation did.
/// - [`crate::core::config::reranker::RerankerHead::Qwen3Generative`] — the
///   engine's `qwen3_scores` already performs a softmax internally and returns
///   `P(yes)` in `[0, 1]`. Applying sigmoid again here would double-transform
///   an already-bounded probability, compressing the score distribution toward
///   0.5 and corrupting ranking. This path is a pass-through (identity) instead.
#[cfg(any(feature = "reranker", test))]
fn build_results_for_head(
    documents: &[String],
    raw_scores: Vec<f32>,
    top_k: Option<usize>,
    head: crate::core::config::reranker::RerankerHead,
) -> Vec<RerankedDocument> {
    match head {
        crate::core::config::reranker::RerankerHead::CrossEncoder => {
            build_results_from_scores(documents, raw_scores, top_k, sigmoid_f32)
        }
        crate::core::config::reranker::RerankerHead::Qwen3Generative => {
            build_results_from_scores(documents, raw_scores, top_k, |already_a_probability| {
                already_a_probability
            })
        }
    }
}

/// Shared sort/truncate core for both [`build_results`] and [`build_results_for_head`].
///
/// Applies `transform` to each raw value to produce the final `[0, 1]` score,
/// then sorts descending and truncates to `top_k`.
///
/// When `top_k` is smaller than the survivor count, this partitions with
/// [`slice::select_nth_unstable_by`] (`O(n)`) to isolate the top-k elements and
/// sorts only that k-slice (`O(k log k)`), instead of fully sorting all `n`
/// results (`O(n log n)`) before truncating. The returned order is identical
/// to a full sort followed by `truncate(k)`: equal scores are ordered by input
/// index, so the unstable partition cannot reorder or swap out tied results.
/// A NaN score ranks after every finite score, so it can never take a top-k
/// slot from a finite result.
#[cfg(any(feature = "reranker", test))]
fn build_results_from_scores(
    documents: &[String],
    raw_scores: Vec<f32>,
    top_k: Option<usize>,
    transform: impl Fn(f32) -> f32,
) -> Vec<RerankedDocument> {
    let mut results: Vec<RerankedDocument> = documents
        .iter()
        .enumerate()
        .zip(raw_scores.iter())
        .map(|((index, document), &raw)| RerankedDocument {
            index,
            score: transform(raw),
            document: document.clone(),
        })
        .collect();

    let cmp_desc = |a: &RerankedDocument, b: &RerankedDocument| {
        crate::utils::cmp_desc_nan_last(a.score, b.score).then(a.index.cmp(&b.index))
    };

    match top_k {
        Some(k) if k < results.len() => {
            if k > 0 {
                results.select_nth_unstable_by(k - 1, cmp_desc);
            }
            results.truncate(k);
            results.sort_by(cmp_desc);
        }
        _ => {
            results.sort_by(cmp_desc);
            if let Some(k) = top_k {
                results.truncate(k);
            }
        }
    }

    results
}

/// Rerank a list of documents by relevance to a query.
///
/// Returns `RerankedDocument`s sorted descending by score. If `top_k` is set in
/// the config, only the top-k results are returned.
///
/// Returns an empty `Vec` for empty `documents` input (no error).
///
/// # Errors
///
/// - `XbergError::Validation` if `query` is blank or empty after trimming, or `config.batch_size`
///   is zero.
/// - `XbergError::MissingDependency` if ONNX Runtime is not installed (ONNX path).
/// - `XbergError::Reranking` if the preset name is unknown or model download fails.
/// - `XbergError::Timeout` if the call runs longer than
///   [`rerank_timeout_secs`](crate::core::config::RerankerConfig::rerank_timeout_secs).
///
/// For a failed request of an LLM model, `failure_kind()` on the error is `Transport`,
/// `RateLimited`, `Rejected` or `Timeout`, and `Decode` for a response that cannot be used.
///
#[cfg(feature = "reranker")]
pub fn rerank(
    query: String,
    documents: &[String],
    config: &crate::core::config::RerankerConfig,
) -> crate::Result<Vec<RerankedDocument>> {
    rerank_with_usage(query, documents, config).map(|(results, _)| results)
}

/// [`rerank`], also returning what the provider request was billed.
///
/// The usage is `None` for a local or plugin backend and for a provider that reports none. A failed
/// call returns no usage.
///
/// # Errors
///
/// The same as [`rerank`].
#[cfg(feature = "reranker")]
#[cfg_attr(alef, alef(skip))]
pub fn rerank_with_usage(
    query: String,
    documents: &[String],
    config: &crate::core::config::RerankerConfig,
) -> crate::Result<(Vec<RerankedDocument>, Option<crate::types::LlmUsage>)> {
    rerank_with_usage_in(crate::plugins::set::default_plugin_set(), query, documents, config)
}

/// [`rerank_with_usage`] with a plugin model looked up in `plugins`.
#[cfg(feature = "reranker")]
pub(crate) fn rerank_with_usage_in(
    plugins: &crate::plugins::set::PluginSet,
    query: String,
    documents: &[String],
    config: &crate::core::config::RerankerConfig,
) -> crate::Result<(Vec<RerankedDocument>, Option<crate::types::LlmUsage>)> {
    if documents.is_empty() {
        return Ok((Vec::new(), None));
    }

    if query.trim().is_empty() {
        return Err(crate::XbergError::Validation {
            message: "Reranker query must not be empty or blank".to_string(),
            source: None,
        });
    }

    if config.batch_size == 0 {
        return Err(crate::XbergError::validation("batch_size must be greater than zero"));
    }

    crate::core::config_validation::validate_timeout_secs("rerank_timeout_secs", config.rerank_timeout_secs)?;

    match &config.model {
        #[cfg(all(feature = "liter-llm", not(target_arch = "wasm32")))]
        crate::core::config::RerankerModelType::Llm { llm } => {
            let top_k = config.top_k;
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                if matches!(handle.runtime_flavor(), tokio::runtime::RuntimeFlavor::CurrentThread) {
                    return Err(crate::XbergError::reranking(
                        "Synchronous rerank() with an LLM backend cannot be called from a current-thread Tokio runtime. \
                         Use rerank_async() or build a multi-thread runtime.",
                    ));
                }
                tokio::task::block_in_place(|| {
                    handle.block_on(crate::deadline::within(
                        Deadline::start(config.rerank_timeout_secs),
                        crate::llm::rerank::rerank_via_llm(&query, documents, llm, top_k),
                    ))
                })
            } else {
                crate::core::runtime::global_runtime()?.block_on(crate::deadline::within(
                    Deadline::start(config.rerank_timeout_secs),
                    crate::llm::rerank::rerank_via_llm(&query, documents, llm, top_k),
                ))
            }
        }
        #[cfg(any(not(feature = "liter-llm"), target_arch = "wasm32"))]
        crate::core::config::RerankerModelType::Llm { .. } => Err(crate::XbergError::MissingDependency(
            "LLM reranking requires the 'liter-llm' feature. Rebuild with --features liter-llm".into(),
        )),
        crate::core::config::RerankerModelType::Plugin { name } => {
            let registry = plugins.reranker();
            let backend = {
                let guard = registry.read();
                guard.get(name)?
            };
            let expected_count = documents.len();
            let timeout = crate::core::config::timeout::timeout_from_secs(config.rerank_timeout_secs);

            let rerank_future = async {
                match timeout {
                    Some(dur) => {
                        let started = web_time::Instant::now();
                        tokio::time::timeout(dur, backend.rerank(query.clone(), documents.to_vec()))
                            .await
                            .map_err(|_| {
                                let limit_ms = dur.as_millis() as u64;
                                tracing::warn!(backend = %name, limit_ms, "reranker backend deadline expired");
                                crate::XbergError::Timeout {
                                    elapsed_ms: started.elapsed().as_millis() as u64,
                                    limit_ms,
                                }
                            })?
                    }
                    None => backend.rerank(query.clone(), documents.to_vec()).await,
                }
            };

            let logits = if let Ok(handle) = tokio::runtime::Handle::try_current() {
                if matches!(handle.runtime_flavor(), tokio::runtime::RuntimeFlavor::CurrentThread) {
                    return Err(crate::XbergError::reranking(
                        "Synchronous rerank() with a Plugin backend cannot be called from a current-thread Tokio runtime. \
                         Use rerank_async() or build a multi-thread runtime.",
                    ));
                }
                tokio::task::block_in_place(|| handle.block_on(rerank_future))
            } else {
                crate::core::runtime::global_runtime()?.block_on(rerank_future)
            }?;

            validate_reranker_output(&logits, expected_count, name)?;
            Ok((build_results(documents, logits, config.top_k), None))
        }
        crate::core::config::RerankerModelType::Preset { .. }
        | crate::core::config::RerankerModelType::Custom { .. } => {
            let results = rerank_local(&query, documents, config, engine_for)?;
            Ok((results, None))
        }
    }
}

/// Rerank `documents` on the engine `load` returns for `config`.
#[cfg(feature = "reranker")]
fn rerank_local(
    query: &str,
    documents: &[String],
    config: &crate::core::config::RerankerConfig,
    load: impl FnOnce(
        &crate::core::config::RerankerConfig,
    ) -> crate::Result<(Arc<RerankerEngine>, crate::core::config::reranker::RerankerHead)>,
) -> crate::Result<Vec<RerankedDocument>> {
    let (engine, head) = load(config)?;
    let deadline = Deadline::start(config.rerank_timeout_secs);
    rerank_loaded(&engine, head, query, documents, config, &deadline)
}

/// [`rerank_local`] on the blocking pool, under the family's permits.
#[cfg(all(feature = "reranker", feature = "tokio-runtime"))]
async fn rerank_local_async(
    query: String,
    documents: Vec<String>,
    config: &crate::core::config::RerankerConfig,
    load: impl FnOnce(
        &crate::core::config::RerankerConfig,
    ) -> crate::Result<(Arc<RerankerEngine>, crate::core::config::reranker::RerankerHead)>
    + Send
    + 'static,
) -> crate::Result<Vec<RerankedDocument>> {
    let config = std::sync::Arc::new(config.clone());
    let load_config = std::sync::Arc::clone(&config);
    crate::deadline::run_holding_permit(
        FAMILY.semaphore(),
        config.rerank_timeout_secs,
        "Reranker",
        rerank_err,
        move || load(&load_config),
        move |(engine, head), deadline| rerank_loaded(&engine, head, &query, &documents, &config, &deadline),
    )
    .await
}

/// Score `documents` on a loaded engine, failing with [`crate::XbergError::Timeout`] once
/// `deadline` runs out between or after its batches.
#[cfg(feature = "reranker")]
fn rerank_loaded(
    engine: &RerankerEngine,
    head: crate::core::config::reranker::RerankerHead,
    query: &str,
    documents: &[String],
    config: &crate::core::config::RerankerConfig,
    deadline: &Deadline,
) -> crate::Result<Vec<RerankedDocument>> {
    let doc_refs: Vec<&str> = documents.iter().map(|d| d.as_str()).collect();
    let raw_scores = engine
        .rerank(query, &doc_refs, config.batch_size, deadline)
        .map_err(|e| match e {
            engine::RerankError::Deadline(error) => error,
            e => crate::XbergError::reranking(format!("ONNX inference failed: {e}")),
        })?;
    deadline.check()?;
    Ok(build_results_for_head(documents, raw_scores, config.top_k, head))
}

/// Rerank documents asynchronously.
///
/// Async counterpart to [`rerank`]. Offloads blocking ONNX inference to a
/// dedicated blocking thread pool via Tokio's `spawn_blocking`, keeping the
/// async executor free.
///
/// # Errors
///
/// The same as [`rerank`]. For a failed request of an LLM model, `failure_kind()` on the error is
/// `Transport`, `RateLimited`, `Rejected` or `Timeout`, and `Decode` for a response that cannot be
/// used.
///
#[doc(alias = "rerank")]
#[cfg(all(feature = "reranker", feature = "tokio-runtime"))]
pub async fn rerank_async(
    query: String,
    documents: Vec<String>,
    config: &crate::core::config::RerankerConfig,
) -> crate::Result<Vec<RerankedDocument>> {
    rerank_async_with_usage(query, documents, config)
        .await
        .map(|(results, _)| results)
}

/// [`rerank_async`], also returning what the provider request was billed.
///
/// The usage is `None` for a local or plugin backend and for a provider that reports none. A failed
/// call returns no usage.
///
/// # Errors
///
/// The same as [`rerank_async`].
#[cfg(all(feature = "reranker", feature = "tokio-runtime"))]
#[cfg_attr(alef, alef(skip))]
pub async fn rerank_async_with_usage(
    query: String,
    documents: Vec<String>,
    config: &crate::core::config::RerankerConfig,
) -> crate::Result<(Vec<RerankedDocument>, Option<crate::types::LlmUsage>)> {
    rerank_async_with_usage_in(crate::plugins::set::default_plugin_set(), query, documents, config).await
}

/// [`rerank_async_with_usage`] with a plugin model looked up in `plugins`.
#[cfg(all(feature = "reranker", feature = "tokio-runtime"))]
pub(crate) async fn rerank_async_with_usage_in(
    plugins: &crate::plugins::set::PluginSet,
    query: String,
    documents: Vec<String>,
    config: &crate::core::config::RerankerConfig,
) -> crate::Result<(Vec<RerankedDocument>, Option<crate::types::LlmUsage>)> {
    if documents.is_empty() {
        return Ok((Vec::new(), None));
    }

    if query.trim().is_empty() {
        return Err(crate::XbergError::Validation {
            message: "Reranker query must not be empty or blank".to_string(),
            source: None,
        });
    }

    if config.batch_size == 0 {
        return Err(crate::XbergError::validation("batch_size must be greater than zero"));
    }

    crate::core::config_validation::validate_timeout_secs("rerank_timeout_secs", config.rerank_timeout_secs)?;

    match &config.model {
        #[cfg(all(feature = "liter-llm", not(target_arch = "wasm32")))]
        crate::core::config::RerankerModelType::Llm { llm } => {
            return crate::deadline::within(
                Deadline::start(config.rerank_timeout_secs),
                crate::llm::rerank::rerank_via_llm(&query, &documents, llm, config.top_k),
            )
            .await;
        }
        #[cfg(any(not(feature = "liter-llm"), target_arch = "wasm32"))]
        crate::core::config::RerankerModelType::Llm { .. } => {
            return Err(crate::XbergError::MissingDependency(
                "LLM reranking requires the 'liter-llm' feature. Rebuild with --features liter-llm".into(),
            ));
        }
        crate::core::config::RerankerModelType::Plugin { name } => {
            let registry = plugins.reranker();
            let backend = {
                let guard = registry.read();
                guard.get(name)?
            };
            let expected_count = documents.len();
            let timeout = crate::core::config::timeout::timeout_from_secs(config.rerank_timeout_secs);
            let logits = match timeout {
                Some(dur) => {
                    let started = web_time::Instant::now();
                    tokio::time::timeout(dur, backend.rerank(query, documents.clone()))
                        .await
                        .map_err(|_| {
                            let limit_ms = dur.as_millis() as u64;
                            tracing::warn!(backend = %name, limit_ms, "reranker backend deadline expired");
                            crate::XbergError::Timeout {
                                elapsed_ms: started.elapsed().as_millis() as u64,
                                limit_ms,
                            }
                        })??
                }
                None => backend.rerank(query, documents.clone()).await?,
            };
            validate_reranker_output(&logits, expected_count, name)?;
            return Ok((build_results(&documents, logits, config.top_k), None));
        }
        crate::core::config::RerankerModelType::Preset { .. }
        | crate::core::config::RerankerModelType::Custom { .. } => {}
    }

    let results = rerank_local_async(query, documents, config, engine_for).await?;
    Ok((results, None))
}

#[cfg(all(test, feature = "reranker"))]
mod coreml_pin_tests {
    use super::*;
    use crate::core::config::acceleration::{AccelerationConfig, ExecutionProviderType};

    const REPO: &str = "xberg-io/reranker-models";
    const ETTIN: &str = "ettin-reranker-150m/model.onnx";

    fn provider(accel: Option<AccelerationConfig>) -> ExecutionProviderType {
        accel.map(|a| a.provider).unwrap_or(ExecutionProviderType::Auto)
    }

    #[test]
    fn auto_acceleration_moves_an_incompatible_model_to_cpu_on_macos() {
        assert_eq!(
            provider(auto_acceleration_for_model(REPO, ETTIN, None, true)),
            ExecutionProviderType::Cpu
        );
        let auto = AccelerationConfig::default();
        assert_eq!(
            provider(auto_acceleration_for_model(REPO, ETTIN, Some(auto), true)),
            ExecutionProviderType::Cpu
        );
    }

    #[test]
    fn an_explicit_provider_request_is_left_alone() {
        for requested in [ExecutionProviderType::CoreMl, ExecutionProviderType::Cpu] {
            let accel = AccelerationConfig {
                provider: requested.clone(),
                device_id: 0,
            };
            assert_eq!(
                auto_acceleration_for_model(REPO, ETTIN, Some(accel.clone()), true),
                Some(accel)
            );
        }
    }

    #[test]
    fn other_models_and_other_platforms_keep_auto() {
        assert_eq!(
            auto_acceleration_for_model(REPO, "bge-reranker-base/model.onnx", None, true),
            None
        );
        assert_eq!(auto_acceleration_for_model("owner/ettin", ETTIN, None, true), None);
        assert_eq!(auto_acceleration_for_model(REPO, ETTIN, None, false), None);
    }
}

#[cfg(all(test, feature = "reranker", feature = "tokio-runtime", not(target_arch = "wasm32")))]
mod permit_tests {
    use super::*;
    use std::future::Future;
    use std::sync::Barrier;
    use std::task::Poll;

    async fn run_stub(
        semaphore: Arc<tokio::sync::Semaphore>,
        task: impl FnOnce() -> crate::Result<Vec<RerankedDocument>> + Send + 'static,
    ) -> crate::Result<Vec<RerankedDocument>> {
        crate::deadline::run_holding_permit(semaphore, 0, "Reranker", rerank_err, || Ok(()), move |(), _| task()).await
    }

    #[tokio::test]
    async fn permit_stays_with_the_blocking_task_when_the_waiter_is_cancelled() {
        let semaphore = Arc::new(tokio::sync::Semaphore::new(1));
        let release = Arc::new(Barrier::new(2));
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();

        let mut waiter = Box::pin(run_stub(Arc::clone(&semaphore), {
            let release = Arc::clone(&release);
            move || {
                let _ = started_tx.send(());
                release.wait();
                Ok(Vec::new())
            }
        }));

        let first = std::future::poll_fn(|cx| Poll::Ready(Future::poll(waiter.as_mut(), cx))).await;
        assert!(
            first.is_pending(),
            "the blocking task must still be running after the first poll"
        );
        started_rx.await.expect("the blocking task must have started");

        drop(waiter);

        // Observe first, release the barrier second, assert last. Asserting before the
        // `release.wait()` below parks the blocking-pool thread on the barrier forever when the
        // assertion fails, so the test binary never exits and the whole job dies on a timeout --
        // which CI reports as `cancelled`, not as this failure. ~keep
        let permit_withheld = Arc::clone(&semaphore).try_acquire_owned().is_err();

        release.wait();

        assert!(
            permit_withheld,
            "a cancelled waiter must not return the permit while its blocking task is still running"
        );
        let regained = tokio::time::timeout(std::time::Duration::from_secs(5), semaphore.acquire()).await;
        assert!(
            regained.is_ok(),
            "the permit must return once the blocking task finishes"
        );
    }

    #[tokio::test]
    async fn permit_is_returned_after_a_completed_call() {
        let semaphore = Arc::new(tokio::sync::Semaphore::new(1));

        let results = run_stub(Arc::clone(&semaphore), || Ok(Vec::new()))
            .await
            .expect("the task must succeed");

        assert_eq!(results.len(), 0, "the stub task returns no documents");
        assert_eq!(
            semaphore.available_permits(),
            1,
            "a completed call must release its permit"
        );
    }
}

#[cfg(all(test, feature = "reranker"))]
mod eviction_tests {
    use super::*;
    use crate::core::config::RerankerModelType;

    #[test]
    fn evict_model_reports_zero_when_the_model_is_not_resident() {
        let removed = evict_model(&RerankerModelType::Preset {
            name: "bge-reranker-base".to_string(),
        })
        .expect("a known preset resolves");
        assert_eq!(removed, 0);
    }

    #[test]
    fn evict_model_rejects_a_plugin_model_which_keeps_no_local_engine() {
        let err = evict_model(&RerankerModelType::Plugin {
            name: "custom".to_string(),
        })
        .unwrap_err();
        assert!(err.to_string().contains("no local model to evict"), "{err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "reranker")]
    #[test]
    fn preset_manifest_pins_only_the_owned_repository() {
        assert_eq!(FAMILY.pinned_source("org/custom", None).unwrap(), (None, None));
        assert_eq!(
            FAMILY.pinned_source("org/custom", Some("v2")).unwrap(),
            (Some("v2"), None)
        );
        assert_eq!(
            FAMILY
                .pinned_source("xberg-io/reranker-models", Some(RERANKER_MODEL_REVISION))
                .unwrap(),
            (Some(RERANKER_MODEL_REVISION), Some(RERANKER_SHA256_MANIFEST))
        );
        assert!(matches!(
            FAMILY.pinned_source("xberg-io/reranker-models", Some("main")),
            Err(crate::XbergError::Validation { .. })
        ));
        assert_eq!(
            FAMILY.pinned_source("xberg-io/reranker-models", None).unwrap(),
            (Some(RERANKER_MODEL_REVISION), Some(RERANKER_SHA256_MANIFEST))
        );
        for preset in RERANKER_PRESETS.iter() {
            assert_eq!(
                FAMILY.pinned_source(&preset.model_repo, None).unwrap().1,
                Some(RERANKER_SHA256_MANIFEST),
                "{}",
                preset.name
            );
        }
    }

    /// Fail-closed guarantee: every hosted reranker preset's weight file (and any
    /// external-data sibling) must be pinned in `presets.sha256sum`.
    #[test]
    fn every_preset_file_is_pinned_in_manifest() {
        let manifest = crate::model_download::parse_sha256_manifest(RERANKER_SHA256_MANIFEST).unwrap();
        let pinned: std::collections::HashSet<&str> = manifest.iter().map(|(p, _)| p.as_str()).collect();
        for preset in RERANKER_PRESETS.iter() {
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
    fn empty_documents_returns_empty_vec() {
        let results = build_results(&[], vec![], None);
        assert!(results.is_empty());
    }

    #[test]
    fn build_results_sorts_descending_by_score() {
        let documents = vec!["doc0".to_string(), "doc1".to_string(), "doc2".to_string()];
        let logits = vec![-1.0_f32, 2.0_f32, 0.5_f32];
        let results = build_results(&documents, logits, None);

        assert_eq!(results.len(), 3);
        assert_eq!(results[0].index, 1);
        assert!(results[0].score > results[1].score, "Results must be sorted descending");
        assert!(results[1].score > results[2].score, "Results must be sorted descending");
    }

    #[test]
    fn top_k_truncation_applies() {
        let documents = vec!["a".to_string(), "b".to_string(), "c".to_string(), "d".to_string()];
        let logits = vec![1.0_f32, 2.0_f32, 0.5_f32, 1.5_f32];
        let results = build_results(&documents, logits, Some(2));

        assert_eq!(results.len(), 2, "top_k=2 should truncate to 2 results");
        assert!(results[0].score >= results[1].score);
    }

    #[test]
    fn nan_scores_rank_after_every_finite_score() {
        let documents: Vec<String> = ["a", "b", "c", "d", "e"].iter().map(|s| s.to_string()).collect();
        let logits = vec![1.0_f32, f32::NAN, 3.0_f32, 0.5_f32, -f32::NAN];

        let all = build_results(&documents, logits.clone(), None);
        let order: Vec<usize> = all.iter().map(|r| r.index).collect();
        assert_eq!(&order[..3], &[2, 0, 3], "finite scores must come first, descending");
        assert!(
            all[3].score.is_nan() && all[4].score.is_nan(),
            "NaN scores must rank last"
        );

        for k in 1..=3 {
            let top = build_results(&documents, logits.clone(), Some(k));
            let order: Vec<usize> = top.iter().map(|r| r.index).collect();
            assert_eq!(order, [2, 0, 3][..k], "top_k={k} must be the best finite scores");
            assert!(top.iter().all(|r| !r.score.is_nan()), "top_k={k} must contain no NaN");
        }

        let wide = build_results(&documents, logits, Some(4));
        assert_eq!(wide.len(), 4);
        assert!(
            wide[3].score.is_nan(),
            "a NaN only fills a slot once finite scores run out"
        );
    }

    #[test]
    fn tied_scores_keep_input_order_with_and_without_top_k() {
        let documents: Vec<String> = (0..41).map(|i| format!("doc{i}")).collect();
        let logits: Vec<f32> = (0..41).map(|i| if i % 3 == 0 { 1.0 } else { 0.0 }).collect();

        let top = build_results(&documents, logits.clone(), Some(6));
        let order: Vec<usize> = top.iter().map(|r| r.index).collect();
        assert_eq!(order, [0, 3, 6, 9, 12, 15]);

        let all = build_results(&documents, logits, None);
        let order: Vec<usize> = all.iter().map(|r| r.index).take(15).collect();
        assert_eq!(order, [0, 3, 6, 9, 12, 15, 18, 21, 24, 27, 30, 33, 36, 39, 1]);
    }

    #[test]
    fn top_k_zero_returns_empty() {
        let documents = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        let logits = vec![1.0_f32, 2.0_f32, 0.5_f32];
        let results = build_results(&documents, logits, Some(0));
        assert!(results.is_empty(), "top_k=0 must return an empty vec");
    }

    #[test]
    fn top_k_larger_than_docs_returns_all() {
        let documents = vec!["a".to_string(), "b".to_string()];
        let logits = vec![1.0_f32, 0.5_f32];
        let results = build_results(&documents, logits, Some(100));
        assert_eq!(results.len(), 2, "top_k larger than docs.len() should return all docs");
    }

    #[test]
    fn build_results_preserves_document_text() {
        let documents = vec!["hello world".to_string(), "foo bar".to_string()];
        let logits = vec![0.0_f32, 1.0_f32];
        let results = build_results(&documents, logits, None);

        assert_eq!(results[0].document, "foo bar");
        assert_eq!(results[1].document, "hello world");
    }

    #[test]
    fn build_results_for_head_cross_encoder_applies_sigmoid() {
        use crate::core::config::reranker::RerankerHead;

        let documents = vec!["doc0".to_string(), "doc1".to_string()];
        let raw_logits = vec![0.0_f32, 2.0_f32];
        let results = build_results_for_head(&documents, raw_logits.clone(), None, RerankerHead::CrossEncoder);

        let expected = build_results(&documents, raw_logits, None);
        assert_eq!(results.len(), expected.len());
        for (a, b) in results.iter().zip(expected.iter()) {
            assert_eq!(a.index, b.index);
            assert!((a.score - b.score).abs() < 1e-9);
        }
        let doc0 = results.iter().find(|r| r.index == 0).unwrap();
        assert!(
            (doc0.score - 0.5).abs() < 1e-6,
            "cross-encoder head must sigmoid, got {}",
            doc0.score
        );
    }

    #[test]
    fn build_results_for_head_qwen3_does_not_double_sigmoid() {
        use crate::core::config::reranker::RerankerHead;

        let documents = vec!["doc0".to_string(), "doc1".to_string()];
        let already_probabilities = vec![0.9_f32, 0.1_f32];
        let results = build_results_for_head(
            &documents,
            already_probabilities.clone(),
            None,
            RerankerHead::Qwen3Generative,
        );

        let doc0 = results.iter().find(|r| r.index == 0).unwrap();
        let doc1 = results.iter().find(|r| r.index == 1).unwrap();
        assert!(
            (doc0.score - 0.9).abs() < 1e-6,
            "Qwen3 score must pass through unchanged, got {}",
            doc0.score
        );
        assert!(
            (doc1.score - 0.1).abs() < 1e-6,
            "Qwen3 score must pass through unchanged, got {}",
            doc1.score
        );

        let wrongly_double_sigmoided = sigmoid_f32(0.9);
        assert!(
            (doc0.score - wrongly_double_sigmoided).abs() > 0.01,
            "Qwen3 score must NOT be re-sigmoided"
        );

        assert!(doc0.score > doc1.score);
    }

    #[test]
    fn reranked_document_serde_roundtrip() {
        let doc = RerankedDocument {
            index: 3,
            score: 0.87,
            document: "test document".to_string(),
        };
        let json = serde_json::to_string(&doc).unwrap();
        let back: RerankedDocument = serde_json::from_str(&json).unwrap();
        assert_eq!(back.index, doc.index);
        assert!((back.score - doc.score).abs() < 1e-6);
        assert_eq!(back.document, doc.document);
    }

    #[cfg(feature = "reranker-presets")]
    #[test]
    fn preset_list_exposes_catalog_plus_aliases() {
        let presets = list_presets();
        assert_eq!(presets.len(), RERANKER_PRESETS.len() + PRESET_ALIASES.len());
        assert!(presets.iter().any(|n| n == "bge-reranker-base"));
        assert!(presets.iter().any(|n| n == "bge-reranker-v2-m3"));
        assert!(presets.iter().any(|n| n == "jina-reranker-v1-turbo-en"));
        assert!(presets.iter().any(|n| n == "qwen3-reranker-0.6b"));
        assert!(!presets.iter().any(|n| n == "jina-reranker-v2-base-multilingual"));
        for (alias, _) in PRESET_ALIASES {
            assert!(presets.iter().any(|n| n == *alias), "missing alias: {alias}");
        }
    }

    #[cfg(feature = "reranker-presets")]
    #[test]
    fn qwen3_preset_uses_generative_head() {
        use crate::core::config::reranker::RerankerHead;

        let preset = get_preset("qwen3-reranker-0.6b").expect("qwen3 preset must exist");
        assert_eq!(preset.model_repo, "xberg-io/reranker-models");
        assert_eq!(preset.head, RerankerHead::Qwen3Generative);

        for name in ["bge-reranker-base", "bge-reranker-v2-m3", "jina-reranker-v1-turbo-en"] {
            let preset = get_preset(name).expect(name);
            assert_eq!(
                preset.head,
                RerankerHead::CrossEncoder,
                "{name} must remain on the original cross-encoder head"
            );
        }
    }

    #[cfg(feature = "reranker-presets")]
    #[test]
    fn get_preset_case_sensitive() {
        assert!(get_preset("bge-reranker-base").is_some());
        assert!(
            get_preset("BGE-Reranker-Base").is_none(),
            "Preset lookup must be case-sensitive"
        );
        assert!(get_preset("nonexistent").is_none());
    }

    #[cfg(feature = "reranker-presets")]
    #[test]
    fn aliases_resolve_to_catalog_entries() {
        for (alias, catalog_name) in PRESET_ALIASES {
            let preset = get_preset(alias).expect("alias must resolve");
            assert_eq!(
                preset.name, *catalog_name,
                "alias {alias} should resolve to catalog entry {catalog_name}"
            );
        }
    }

    #[cfg(feature = "reranker-presets")]
    #[test]
    fn catalog_paths_are_stable() {
        let by_name = |n: &str| get_preset(n).expect(n);

        let base = by_name("bge-reranker-base");
        assert_eq!(base.model_repo, "xberg-io/reranker-models");
        assert_eq!(base.model_file, "bge-reranker-base/model.onnx");
        assert!(base.additional_files.is_empty());

        let m3 = by_name("bge-reranker-v2-m3");
        assert_eq!(m3.model_repo, "xberg-io/reranker-models");
        assert_eq!(m3.model_file, "bge-reranker-v2-m3/model.onnx");
        assert_eq!(
            m3.additional_files,
            vec!["bge-reranker-v2-m3/model.onnx.data".to_string()]
        );

        let turbo = by_name("jina-reranker-v1-turbo-en");
        assert_eq!(turbo.model_repo, "xberg-io/reranker-models");
        assert_eq!(turbo.model_file, "jina-reranker-v1-turbo-en/model.onnx");

        let qwen3 = by_name("qwen3-reranker-0.6b");
        assert_eq!(qwen3.model_repo, "xberg-io/reranker-models");
        assert_eq!(qwen3.model_file, "qwen3-reranker-0.6b/model.onnx");
        assert_eq!(
            qwen3.additional_files,
            vec!["qwen3-reranker-0.6b/model.onnx.data".to_string()]
        );
        assert_eq!(qwen3.head, crate::core::config::reranker::RerankerHead::Qwen3Generative);
    }

    #[cfg(feature = "reranker")]
    #[test]
    fn build_engine_rejects_a_max_length_below_a_text_pairs_special_tokens() {
        use crate::core::config::reranker::RerankerHead;
        use crate::onnx::test_models::{constant_outputs_model, cpu, model_files};

        let test = "build_engine_rejects_a_max_length_below_a_text_pairs_special_tokens";
        if crate::ort_discovery::test_ort_environment(test).is_none() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let files = model_files(dir.path(), &constant_outputs_model(&[("logits", &[1], &[0.0])]));
        let accel = cpu();

        // The test tokenizer adds two special tokens to a text and three to a pair: max_length 2
        // passes the single-text check and must fail the pair check.
        let message = match build_engine(&files, 2, Some(&accel), RerankerHead::CrossEncoder) {
            Ok(_) => panic!("max_length 2 cannot hold [CLS], [SEP] and [SEP]"),
            Err(error) => error.to_string(),
        };
        assert!(
            message.contains("at least 3") && message.contains("text pair"),
            "got {message}"
        );
        assert!(build_engine(&files, 3, Some(&accel), RerankerHead::CrossEncoder).is_ok());
    }

    #[cfg(feature = "reranker")]
    fn build_wordlevel_tokenizer(vocab: &[(&str, u32)], lowercase: bool) -> tokenizers::Tokenizer {
        use tokenizers::models::wordlevel::WordLevel;
        use tokenizers::normalizers::utils::Lowercase;
        use tokenizers::{AddedToken, Tokenizer};

        let vocab: ahash::AHashMap<String, u32> = vocab.iter().map(|(k, v)| (k.to_string(), *v)).collect();

        let model = WordLevel::builder()
            .vocab(vocab)
            .unk_token("[UNK]".to_string())
            .build()
            .expect("build WordLevel model");
        let mut tokenizer = Tokenizer::new(model);
        let _ = tokenizer.add_special_tokens([AddedToken::from("[UNK]", true)]);
        tokenizer.with_pre_tokenizer(Some(tokenizers::pre_tokenizers::whitespace::Whitespace {}));
        if lowercase {
            let _ = tokenizer.with_normalizer(Some(Lowercase));
        }
        tokenizer
    }

    #[cfg(feature = "reranker")]
    #[test]
    fn resolve_qwen3_token_ids_uses_direct_vocab_when_present() {
        let tokenizer = build_wordlevel_tokenizer(&[("[UNK]", 0), ("yes", 1), ("no", 2)], false);

        let (true_id, false_id) = resolve_qwen3_token_ids(&tokenizer).expect("must resolve both ids");

        assert_eq!(true_id, 1, "\"yes\" must resolve to its direct vocab id");
        assert_eq!(false_id, 2, "\"no\" must resolve to its direct vocab id");
    }

    #[cfg(feature = "reranker")]
    #[test]
    fn resolve_answer_token_id_falls_back_to_encoding_when_no_direct_vocab_entry() {
        let tokenizer = build_wordlevel_tokenizer(&[("[UNK]", 0), ("yes", 7), ("no", 9)], true);

        assert!(tokenizer.token_to_id("Yes").is_none());
        assert!(tokenizer.token_to_id("Ġyes").is_none());
        assert!(tokenizer.token_to_id("\u{2581}yes").is_none());
        assert!(tokenizer.token_to_id("YES").is_none());

        let true_id = resolve_answer_token_id(&tokenizer, "Yes").expect("encode fallback must resolve \"Yes\"");
        let false_id = resolve_answer_token_id(&tokenizer, "No").expect("encode fallback must resolve \"No\"");

        assert_eq!(
            true_id, 7,
            "\"Yes\" must resolve via the encode fallback to the lowercase vocab id"
        );
        assert_eq!(
            false_id, 9,
            "\"No\" must resolve via the encode fallback to the lowercase vocab id"
        );
    }

    #[cfg(feature = "reranker")]
    #[test]
    fn resolve_qwen3_token_ids_errors_with_actionable_message_when_word_is_unresolvable() {
        let tokenizer = build_wordlevel_tokenizer(&[("no", 1)], false);

        let error = resolve_qwen3_token_ids(&tokenizer).expect_err("\"yes\" is unresolvable and must error");
        let message = error.to_string();

        assert!(
            message.contains("\"yes\""),
            "error message must name the word that failed to resolve: {message}"
        );
        assert!(
            message.contains("Qwen3 generative-reranker head"),
            "error message must mention the Qwen3 generative-reranker head: {message}"
        );
        assert!(
            message.contains("incompatible"),
            "error message must suggest the checkpoint/tokenizer is incompatible: {message}"
        );
        assert!(
            message.contains("reranker checkpoint"),
            "error message must suggest checking the reranker checkpoint: {message}"
        );
    }

    #[cfg(feature = "reranker")]
    #[test]
    fn resolve_answer_token_id_encode_fallback_rejects_unk_mapped_word() {
        let tokenizer = build_wordlevel_tokenizer(&[("[UNK]", 0), ("no", 1)], false);

        assert!(tokenizer.token_to_id("yes").is_none());
        assert!(tokenizer.token_to_id("Ġyes").is_none());
        assert!(tokenizer.token_to_id("\u{2581}yes").is_none());
        assert!(tokenizer.token_to_id("Yes").is_none());

        let result = resolve_answer_token_id(&tokenizer, "yes");
        assert_eq!(
            result,
            Some(0),
            "encode fallback resolves the absent word to the shared [UNK] id \
             (current behavior — callers must not treat this as a genuine match)"
        );
    }

    #[cfg(all(feature = "reranker", feature = "tokio-runtime"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn plugin_backend_rerank_roundtrip() {
        use crate::core::config::RerankerConfig;
        use crate::plugins::registry::test_support::RerankerRegistryGuard;
        use crate::plugins::{Plugin, RerankerBackend, register_reranker_backend, unregister_reranker_backend};
        use async_trait::async_trait;
        use std::sync::Arc;

        struct MockPlugin {
            name: String,
        }

        impl Plugin for MockPlugin {
            fn name(&self) -> &str {
                &self.name
            }
            fn version(&self) -> String {
                "1.0.0".to_string()
            }
            fn initialize(&self) -> crate::Result<()> {
                Ok(())
            }
            fn shutdown(&self) -> crate::Result<()> {
                Ok(())
            }
        }

        #[async_trait]
        impl RerankerBackend for MockPlugin {
            async fn rerank(&self, _query: String, documents: Vec<String>) -> crate::Result<Vec<f32>> {
                Ok(documents
                    .iter()
                    .enumerate()
                    .map(|(i, _)| (documents.len() - i) as f32)
                    .collect())
            }
        }

        // Shares the global reranker registry with `plugins::reranker`'s tests, so it takes the
        // same lock: without it, that module's `clear_reranker_backends` can wipe this backend
        // between registration and the `rerank_async` call below. ~keep
        let _guard = RerankerRegistryGuard::acquire();
        let name = "test-mock-reranker".to_string();

        register_reranker_backend(Arc::new(MockPlugin { name: name.clone() })).unwrap();

        let config = RerankerConfig {
            model: crate::core::config::RerankerModelType::Plugin { name: name.clone() },
            top_k: Some(2),
            ..Default::default()
        };

        let results = rerank_async(
            "test query".to_string(),
            vec!["doc0".to_string(), "doc1".to_string(), "doc2".to_string()],
            &config,
        )
        .await
        .unwrap();

        assert_eq!(results.len(), 2, "top_k=2 should limit to 2 results");
        assert!(results[0].score >= results[1].score);

        unregister_reranker_backend(&name).unwrap();
    }

    #[cfg(all(feature = "reranker", feature = "tokio-runtime"))]
    struct SlowPlugin;

    #[cfg(all(feature = "reranker", feature = "tokio-runtime"))]
    impl crate::plugins::Plugin for SlowPlugin {
        fn name(&self) -> &str {
            "test-slow-reranker"
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    #[cfg(all(feature = "reranker", feature = "tokio-runtime"))]
    #[async_trait::async_trait]
    impl crate::plugins::RerankerBackend for SlowPlugin {
        async fn rerank(&self, _query: String, documents: Vec<String>) -> crate::Result<Vec<f32>> {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            Ok(vec![0.0; documents.len()])
        }
    }

    #[cfg(all(feature = "reranker", feature = "tokio-runtime"))]
    fn slow_plugin_config() -> crate::core::config::RerankerConfig {
        crate::core::config::RerankerConfig {
            model: crate::core::config::RerankerModelType::Plugin {
                name: "test-slow-reranker".to_string(),
            },
            rerank_timeout_secs: 1,
            ..Default::default()
        }
    }

    #[cfg(all(feature = "reranker", feature = "tokio-runtime"))]
    fn assert_retryable_deadline(err: crate::XbergError) {
        assert!(
            matches!(err, crate::XbergError::Timeout { limit_ms: 1000, .. }),
            "expected Timeout error, got {err:?}"
        );
        assert!(err.is_retryable());
    }

    #[cfg(all(feature = "reranker", feature = "tokio-runtime"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn plugin_backend_rerank_deadline_is_a_retryable_timeout() {
        use crate::plugins::registry::test_support::RerankerRegistryGuard;
        use crate::plugins::{register_reranker_backend, unregister_reranker_backend};

        let _guard = RerankerRegistryGuard::acquire();
        register_reranker_backend(std::sync::Arc::new(SlowPlugin)).unwrap();

        let err = rerank_async("query".to_string(), vec!["doc".to_string()], &slow_plugin_config())
            .await
            .expect_err("timeout should fire");
        assert_retryable_deadline(err);

        unregister_reranker_backend("test-slow-reranker").unwrap();
    }

    #[cfg(all(feature = "reranker", feature = "tokio-runtime"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn plugin_backend_sync_rerank_deadline_is_a_retryable_timeout() {
        use crate::plugins::registry::test_support::RerankerRegistryGuard;
        use crate::plugins::{register_reranker_backend, unregister_reranker_backend};

        let _guard = RerankerRegistryGuard::acquire();
        register_reranker_backend(std::sync::Arc::new(SlowPlugin)).unwrap();

        let err =
            rerank("query".to_string(), &["doc".to_string()], &slow_plugin_config()).expect_err("timeout should fire");
        assert_retryable_deadline(err);

        unregister_reranker_backend("test-slow-reranker").unwrap();
    }

    #[cfg(feature = "reranker")]
    fn over_limit_config() -> crate::core::config::RerankerConfig {
        crate::core::config::RerankerConfig {
            model: crate::core::config::RerankerModelType::Plugin {
                name: "unregistered".to_string(),
            },
            rerank_timeout_secs: 604_801,
            ..Default::default()
        }
    }

    #[cfg(feature = "reranker")]
    fn zero_batch_size_config() -> crate::core::config::RerankerConfig {
        crate::core::config::RerankerConfig {
            model: crate::core::config::RerankerModelType::Plugin {
                name: "unregistered".to_string(),
            },
            batch_size: 0,
            ..Default::default()
        }
    }

    #[cfg(feature = "reranker")]
    #[test]
    fn rerank_rejects_a_zero_batch_size() {
        let error = rerank(
            "query".to_string(),
            &["document".to_string()],
            &zero_batch_size_config(),
        )
        .expect_err("zero batch size");

        assert_eq!(
            error.to_string(),
            "Validation error: batch_size must be greater than zero"
        );
    }

    #[cfg(all(feature = "reranker", feature = "tokio-runtime"))]
    #[tokio::test]
    async fn rerank_async_rejects_a_zero_batch_size() {
        let error = rerank_async(
            "query".to_string(),
            vec!["document".to_string()],
            &zero_batch_size_config(),
        )
        .await
        .expect_err("zero batch size");

        assert_eq!(
            error.to_string(),
            "Validation error: batch_size must be greater than zero"
        );
    }

    #[cfg(feature = "reranker")]
    #[test]
    fn rerank_rejects_a_time_limit_above_seven_days() {
        let error = rerank("query".to_string(), &["document".to_string()], &over_limit_config())
            .expect_err("limit above seven days");

        assert_eq!(
            error.to_string(),
            "Validation error: rerank_timeout_secs must be at most 604800 seconds (0 disables the limit), got 604801"
        );
    }

    #[cfg(all(feature = "reranker", feature = "tokio-runtime"))]
    #[tokio::test]
    async fn rerank_async_rejects_a_time_limit_above_seven_days() {
        let error = rerank_async("query".to_string(), vec!["document".to_string()], &over_limit_config())
            .await
            .expect_err("limit above seven days");

        assert_eq!(
            error.to_string(),
            "Validation error: rerank_timeout_secs must be at most 604800 seconds (0 disables the limit), got 604801"
        );
    }
}

#[cfg(all(test, feature = "reranker", feature = "liter-llm", not(target_arch = "wasm32")))]
mod hosted_usage_tests {
    use super::*;
    use crate::core::config::{RerankerConfig, RerankerModelType};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    async fn billed_reranker() -> (MockServer, RerankerConfig) {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/rerank"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "rerank-1", "results": [{"index": 0, "relevance_score": 0.75}],
                "meta": {"billed_units": {"input_tokens": 7, "total_tokens": 9}}
            })))
            .expect(1)
            .mount(&server)
            .await;
        let llm = crate::core::config::LlmConfig {
            model: "cohere/rerank-english-v3.0".to_owned(),
            ..crate::llm::usage::test_support::config_for(&server)
        };
        let config = RerankerConfig {
            model: RerankerModelType::Llm { llm: Box::new(llm) },
            ..Default::default()
        };
        (server, config)
    }

    fn assert_billed(results: &[RerankedDocument], usage: Option<crate::types::LlmUsage>) {
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].score, 0.75);
        let usage = usage.expect("the request was billed");
        assert_eq!(usage.source, "reranking");
        assert_eq!(usage.input_tokens, Some(7));
        assert_eq!(usage.total_tokens, Some(9));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn llm_usage_is_returned_by_the_synchronous_rerank_call() {
        let (_server, config) = billed_reranker().await;

        let (results, usage) =
            rerank_with_usage("query".to_owned(), &["document".to_owned()], &config).expect("rerank succeeds");

        assert_billed(&results, usage);
    }

    #[cfg(feature = "tokio-runtime")]
    #[tokio::test]
    async fn llm_usage_is_returned_by_the_asynchronous_rerank_call() {
        let (_server, config) = billed_reranker().await;

        let (results, usage) = rerank_async_with_usage("query".to_owned(), vec!["document".to_owned()], &config)
            .await
            .expect("rerank succeeds");

        assert_billed(&results, usage);
    }

    async fn slow_reranker() -> (MockServer, RerankerConfig) {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/rerank"))
            .respond_with(ResponseTemplate::new(200).set_delay(std::time::Duration::from_secs(5)))
            .mount(&server)
            .await;
        let llm = crate::core::config::LlmConfig {
            model: "cohere/rerank-english-v3.0".to_owned(),
            ..crate::llm::usage::test_support::config_for(&server)
        };
        let config = RerankerConfig {
            model: RerankerModelType::Llm { llm: Box::new(llm) },
            rerank_timeout_secs: 1,
            ..Default::default()
        };
        (server, config)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_slow_hosted_reranker_meets_the_deadline_of_the_synchronous_call() {
        let (_server, config) = slow_reranker().await;

        let error = rerank("query".to_owned(), &["document".to_owned()], &config).expect_err("deadline");

        assert!(
            matches!(error, crate::XbergError::Timeout { limit_ms: 1000, .. }),
            "{error:?}"
        );
    }

    #[cfg(feature = "tokio-runtime")]
    #[tokio::test]
    async fn a_slow_hosted_reranker_meets_the_deadline_of_the_asynchronous_call() {
        let (_server, config) = slow_reranker().await;

        let error = rerank_async("query".to_owned(), vec!["document".to_owned()], &config)
            .await
            .expect_err("deadline");

        assert!(
            matches!(error, crate::XbergError::Timeout { limit_ms: 1000, .. }),
            "{error:?}"
        );
    }
}

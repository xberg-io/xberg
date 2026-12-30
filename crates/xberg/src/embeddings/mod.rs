//! Embedding generation support for RAG (Retrieval-Augmented Generation) systems.
//!
//! This module provides text embedding generation using ONNX models via a vendored
//! text embedding inference engine. Embeddings can be generated for text chunks to
//! enable semantic search and RAG pipelines.
//!
//! # Features
//!
//! - Multiple pre-configured models optimized for different use cases
//! - Preset configurations for common RAG scenarios
//! - Full customization of model location and parameters
//! - Batch processing for efficient embedding generation
//! - Thread-safe inference without mutex contention
//! - Optional GPU acceleration via ONNX Runtime execution providers
//!
//! # ONNX Runtime Requirement
//!
//! **CRITICAL**: This module requires ONNX Runtime to be installed on the system.
//! The `embeddings` feature uses dynamic loading (`ort-load-dynamic`), which detects
//! the ONNX Runtime library at runtime.
//!
//! ## Installation Instructions
//!
//! - **macOS**: `brew install onnxruntime`
//! - **Linux (Ubuntu/Debian)**: `apt install libonnxruntime libonnxruntime-dev`
//! - **Linux (Fedora)**: `dnf install onnxruntime onnxruntime-devel`
//! - **Linux (Arch)**: `pacman -S onnxruntime`
//! - **Windows (MSVC)**: Download from <https://github.com/microsoft/onnxruntime/releases> and add to PATH
//!
//! Alternatively, set the `ORT_DYLIB_PATH` environment variable to the ONNX Runtime library path.
//!
//! For Docker/containers, install via package manager in your base image.
//! Verified packages: Ubuntu 22.04+, Fedora 38+, Arch Linux.
//!
//! ## Platform Limitations
//!
//! **Windows MinGW builds are not supported**. ONNX Runtime requires the MSVC toolchain on Windows.
//! Please use Windows MSVC builds or disable the embeddings feature.
//!
//! # Static (model2vec) Embeddings
//!
//! The `"lightweight"` preset (and any future `Static`-backend preset) runs
//! through a pure-Rust model2vec engine instead of ONNX Runtime, gated behind
//! the `static-embeddings` feature. It requires no native ONNX dependency and is
//! the only dense-embedding backend available on `no-ort-target` (WASM, Android
//! x86_64 emulator). Select it the same way as any other preset:
//! `EmbeddingConfig { model: EmbeddingModelType::Preset { name: "lightweight".into() }, .. }`.
//!
//! # Example
//!
//! ```rust,ignore
//! use xberg::{extract, ChunkingConfig, EmbeddingConfig, ExtractInput, ExtractionConfig};
//!
//! let config = ExtractionConfig {
//!     chunking: Some(ChunkingConfig {
//!         preset: Some("balanced".to_string()),
//!         embedding: Some(EmbeddingConfig::default()),
//!         ..Default::default()
//!     }),
//!     ..Default::default()
//! };
//!
//! let output = extract(ExtractInput::from_uri("document.pdf"), &config).await?;
//! let result = output.results.into_iter().next().expect("one input yields one result");
//! for chunk in result.chunks {
//!     if let Some(embedding) = chunk.embedding {
//!         println!("Chunk has {} dimension embedding", embedding.len());
//!     }
//! }
//! ```

#[cfg(feature = "embeddings")]
/// Core ONNX embedding inference engine with thread-safe concurrent inference.
pub mod engine;

/// Pure-Rust static (model2vec) embedding inference engine — no ONNX Runtime.
/// The only dense-embedding backend available on `no-ort-target` (WASM/Android).
#[cfg(feature = "static-embeddings")]
pub mod static_engine;

use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

#[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
use crate::core::config::EmbedRole;
#[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
use crate::deadline::Deadline;

#[cfg(feature = "embeddings")]
use engine::EmbeddingEngine;
#[cfg(any(
    feature = "embeddings",
    all(feature = "static-embeddings", feature = "tokio-runtime")
))]
use std::sync::Arc;

#[cfg(feature = "embeddings")]
use crate::inference::ort::onnx::family::{ModelFiles, RetrievalFamily};
#[cfg(feature = "static-embeddings")]
use crate::models::engine_cache::{DEFAULT_RESIDENT_ENGINES, EngineCache};

#[cfg(feature = "embeddings")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct EmbeddingEngineCacheKey {
    repo_name: String,
    model_file: String,
    additional_files: Vec<String>,
    revision: String,
    pooling: engine::Pooling,
    max_sequence_length: usize,
    cache_root: String,
    acceleration: crate::inference::ort::onnx::OnnxAccelerationCacheKey,
}

#[cfg(all(test, feature = "embeddings"))]
mod engine_cache_key_tests {
    use super::*;
    use crate::core::config::acceleration::{AccelerationConfig, ExecutionProviderType};
    use ahash::AHashMap;

    fn key(
        additional_files: &[String],
        pooling: engine::Pooling,
        max_sequence_length: usize,
        acceleration: &AccelerationConfig,
    ) -> EmbeddingEngineCacheKey {
        key_at(
            Some("revision"),
            additional_files,
            pooling,
            max_sequence_length,
            acceleration,
        )
    }

    fn key_at(
        revision: Option<&str>,
        additional_files: &[String],
        pooling: engine::Pooling,
        max_sequence_length: usize,
        acceleration: &AccelerationConfig,
    ) -> EmbeddingEngineCacheKey {
        EmbeddingEngineCacheKey::new(
            "owner/model",
            "model.onnx",
            additional_files,
            revision,
            pooling,
            max_sequence_length,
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
        let original = key(&files, engine::Pooling::Mean, 512, &cpu);
        let equal = key(&files, engine::Pooling::Mean, 512, &cpu);
        let mut cache = AHashMap::new();
        cache.insert(original, 7_u8);

        assert_eq!(cache.get(&equal), Some(&7));
        assert_eq!(cache.get(&key(&files, engine::Pooling::Mean, 1024, &cpu)), None);
        assert_eq!(cache.get(&key(&files, engine::Pooling::Mean, 512, &cuda)), None);
        assert_eq!(cache.get(&key(&[], engine::Pooling::Mean, 512, &cpu)), None);
        assert_eq!(cache.get(&key(&reversed_files, engine::Pooling::Mean, 512, &cpu)), None);
        assert_eq!(cache.get(&key(&files, engine::Pooling::Cls, 512, &cpu)), None);
    }

    #[test]
    fn engine_cache_key_tells_custom_revisions_apart() {
        let cpu = AccelerationConfig {
            provider: ExecutionProviderType::Cpu,
            device_id: 0,
        };
        let at = |revision| key_at(revision, &[], engine::Pooling::Mean, 512, &cpu);
        let mut cache = AHashMap::new();
        cache.insert(at(Some("v2")), 2_u8);
        cache.insert(at(None), 1_u8);

        assert_eq!(cache.get(&at(Some("v2"))), Some(&2));
        assert_eq!(cache.get(&at(Some("main"))), Some(&1));
        assert_ne!(at(Some("main")), at(Some("v2")));
    }
}

#[cfg(feature = "embeddings")]
impl EmbeddingEngineCacheKey {
    #[expect(
        clippy::too_many_arguments,
        reason = "every argument is a distinct dimension of the cache key this constructor builds; \
                  grouping any of them would just move the same fields behind another struct"
    )]
    fn new(
        repo_name: &str,
        model_file: &str,
        additional_files: &[String],
        revision: Option<&str>,
        pooling: engine::Pooling,
        max_sequence_length: usize,
        cache_root: String,
        acceleration: crate::inference::ort::onnx::OnnxAccelerationCacheKey,
    ) -> Self {
        Self {
            repo_name: repo_name.to_string(),
            model_file: model_file.to_string(),
            additional_files: additional_files.to_vec(),
            revision: revision.unwrap_or("main").to_string(),
            pooling,
            max_sequence_length,
            cache_root,
            acceleration,
        }
    }
}

#[cfg(feature = "embeddings")]
impl crate::inference::ort::onnx::family::EngineKey for EmbeddingEngineCacheKey {
    fn repo_name(&self) -> &str {
        &self.repo_name
    }

    fn model_file(&self) -> &str {
        &self.model_file
    }
}

#[cfg(feature = "embeddings")]
static FAMILY: LazyLock<RetrievalFamily<EmbeddingEngineCacheKey, EmbeddingEngine>> = LazyLock::new(|| {
    RetrievalFamily::new(
        "xberg-io/embedding-models",
        EMBEDDING_MODEL_REVISION,
        EMBEDDING_SHA256_MANIFEST,
        embed_err,
    )
});

/// Global semaphore that limits concurrent ONNX embedding inference calls.
///
/// Prevents resource exhaustion when many async callers invoke `embed_texts_async`
/// or chunk embedding against the local (Preset/Custom, ONNX or static) path simultaneously. The Llm
/// and Plugin variants short-circuit out of `embed_texts_async` before reaching
/// the semaphore — they don't share the local-inference resource pool. The permit
/// count is set once on first access to the number of model sessions the thread
/// budget supports ([`resolve_batch_concurrency`]), as the reranker does: each
/// engine runs one session behind a mutex, so more permits only park blocking
/// threads on that mutex.
///
/// [`resolve_batch_concurrency`]: crate::core::config::concurrency::resolve_batch_concurrency
#[cfg(all(
    any(feature = "embeddings", feature = "static-embeddings"),
    feature = "tokio-runtime"
))]
static EMBED_SEMAPHORE: LazyLock<Arc<tokio::sync::Semaphore>> = LazyLock::new(|| {
    #[cfg(not(target_arch = "wasm32"))]
    let permits = crate::core::config::concurrency::resolve_batch_concurrency(None, true);
    // One thread runs the inline work on wasm32. ~keep
    #[cfg(target_arch = "wasm32")]
    let permits = 1;
    Arc::new(tokio::sync::Semaphore::new(permits))
});

/// Inference backend that an [`EmbeddingPreset`] runs on.
///
/// `Onnx` presets require the `embeddings` feature (ONNX Runtime, not available on
/// WASM/Android x86_64 emulator). `Static` presets require `static-embeddings`
/// (pure-Rust model2vec inference, no ORT — the only dense-embedding backend
/// available on `no-ort-target`).
///
/// Defaults to `Onnx` via `#[serde(default)]` so every existing preset payload
/// (which predates this field) keeps deserializing without change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmbeddingBackend {
    /// ONNX Runtime transformer inference (the historical, default backend).
    #[default]
    Onnx,
    /// Pure-Rust static (model2vec) inference — no ONNX Runtime.
    Static,
}

/// Preset configurations for common RAG use cases.
///
/// Each preset combines chunk size, overlap, and embedding model
/// to provide an optimized configuration for specific scenarios.
///
/// All string fields are owned `String` for FFI compatibility — instances
/// are safe to clone and pass across language boundaries.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmbeddingPreset {
    /// Short identifier for this preset (e.g. `"balanced"`, `"fast"`, `"quality"`).
    pub name: String,
    /// Target chunk size in characters.
    pub chunk_size: usize,
    /// Overlap between consecutive chunks in characters.
    pub overlap: usize,
    /// HuggingFace repository name for the model.
    pub model_repo: String,
    /// Pooling strategy: "cls" or "mean". Static (model2vec) presets always mean-pool.
    pub pooling: String,
    /// Path to the model file within the repo (ONNX file for `Onnx`, model2vec
    /// `model.safetensors` for `Static`).
    pub model_file: String,
    /// Embedding vector dimension produced by this model.
    pub dimensions: usize,
    /// Human-readable description of the preset's intended use case.
    pub description: String,
    /// Which inference backend this preset runs on. Defaults to `Onnx` for
    /// back-compat with presets/payloads that predate this field.
    #[serde(default)]
    pub backend: EmbeddingBackend,
    /// Sibling files downloaded alongside `model_file`. Large fp32 ONNX exports
    /// (Qwen3-Embedding, Arctic-Embed-v2.0) store weights in an external-data
    /// `model.onnx.data` blob that ORT loads by relative path; single-file
    /// models leave this empty.
    #[serde(default)]
    pub additional_files: Vec<String>,
    /// Instruction prefix prepended to a text embedded as
    /// [`EmbedRole::Query`](crate::EmbedRole::Query). Asymmetric retrieval models (Arctic-Embed, E5)
    /// are trained with a `"query: "`-style prefix. `None` for models that take queries verbatim.
    #[serde(default)]
    pub query_prefix: Option<String>,
    /// Instruction prefix prepended to a text embedded as
    /// [`EmbedRole::Document`](crate::EmbedRole::Document), which chunks are. E5 models are trained
    /// with `"passage: "` on documents and
    /// `"query: "` on queries. `None` for models that take documents verbatim.
    #[serde(default)]
    pub document_prefix: Option<String>,
    /// Whether the ONNX file is dynamically quantized (`DynamicQuantizeLinear`
    /// activations). Activation scales are computed per batch tensor, so a
    /// text's vector depends on the rest of its batch; the engine embeds such
    /// presets one text per run.
    #[serde(default)]
    pub dynamic_quantized: bool,
}

/// All available embedding presets.
/// SHA-256 manifest pinning every hosted embedding preset file, verified at
/// download time by [`crate::inference::ort::onnx::download_model_files`].
#[cfg(any(
    feature = "embeddings",
    all(feature = "static-embeddings", not(target_arch = "wasm32")),
    test
))]
pub(crate) const EMBEDDING_SHA256_MANIFEST: &str = include_str!("presets.sha256sum");

#[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
pub(crate) const EMBEDDING_MODEL_REVISION: &str = "4b127809f88a5aa1569d1238032b5ff40e5879bc";

pub static EMBEDDING_PRESETS: LazyLock<Vec<EmbeddingPreset>> = LazyLock::new(|| {
    vec![
        EmbeddingPreset {
            name: "fast".to_string(),
            chunk_size: 512,
            overlap: 50,
            model_repo: "xberg-io/embedding-models".to_string(),
            pooling: "mean".to_string(),
            model_file: "all-MiniLM-L6-v2/model_quantized.onnx".to_string(),
            dimensions: 384,
            description: "Fast embedding with quantized model (384 dims, ~22M params). Best for: Quick prototyping, development, resource-constrained environments.".to_string(),
            backend: EmbeddingBackend::Onnx,
            additional_files: Vec::new(),
            query_prefix: None,
            document_prefix: None,
            dynamic_quantized: true,
        },
        EmbeddingPreset {
            name: "balanced".to_string(),
            chunk_size: 1024,
            overlap: 100,
            model_repo: "xberg-io/embedding-models".to_string(),
            pooling: "cls".to_string(),
            model_file: "bge-base-en-v1.5/model.onnx".to_string(),
            dimensions: 768,
            description: "Balanced quality and speed (768 dims, ~109M params). Best for: General-purpose RAG, production deployments, English documents.".to_string(),
            backend: EmbeddingBackend::Onnx,
            additional_files: Vec::new(),
            query_prefix: None,
            document_prefix: None,
            dynamic_quantized: false,
        },
        EmbeddingPreset {
            name: "quality".to_string(),
            chunk_size: 2000,
            overlap: 200,
            model_repo: "xberg-io/embedding-models".to_string(),
            pooling: "cls".to_string(),
            model_file: "bge-large-en-v1.5/model.onnx".to_string(),
            dimensions: 1024,
            description: "High quality with larger context (1024 dims, ~335M params). Best for: Complex documents, maximum accuracy, sufficient compute resources.".to_string(),
            backend: EmbeddingBackend::Onnx,
            additional_files: Vec::new(),
            query_prefix: None,
            document_prefix: None,
            dynamic_quantized: false,
        },
        EmbeddingPreset {
            name: "multilingual".to_string(),
            chunk_size: 1024,
            overlap: 100,
            model_repo: "xberg-io/embedding-models".to_string(),
            pooling: "mean".to_string(),
            model_file: "multilingual-e5-base/model.onnx".to_string(),
            dimensions: 768,
            description: "Multilingual E5 (768 dims, 100+ languages). Asymmetric retrieval: queries are prefixed with \"query: \" and documents with \"passage: \". Best for: International documents, mixed-language content, global applications.".to_string(),
            backend: EmbeddingBackend::Onnx,
            additional_files: Vec::new(),
            query_prefix: Some("query: ".to_string()),
            document_prefix: Some("passage: ".to_string()),
            dynamic_quantized: false,
        },
        EmbeddingPreset {
            name: "gte-modernbert-base".to_string(),
            chunk_size: 1024,
            overlap: 100,
            model_repo: "xberg-io/embedding-models".to_string(),
            pooling: "cls".to_string(),
            model_file: "gte-modernbert-base/model.onnx".to_string(),
            dimensions: 768,
            description: "GTE ModernBERT base (768 dims, 2026-gen, 8192 context). Best for: general-purpose English RAG with long-context ModernBERT tokenization.".to_string(),
            backend: EmbeddingBackend::Onnx,
            additional_files: Vec::new(),
            query_prefix: None,
            document_prefix: None,
            dynamic_quantized: false,
        },
        EmbeddingPreset {
            name: "lightweight".to_string(),
            chunk_size: 512,
            overlap: 50,
            model_repo: "xberg-io/embedding-models".to_string(),
            pooling: "mean".to_string(),
            model_file: "potion-base-8m/model.safetensors".to_string(),
            dimensions: 256,
            description: "Static (model2vec) embedding — pure Rust, no ONNX Runtime (256 dims, ~7.5M params). Best for: WASM, Android, and other no-ORT targets; extremely fast CPU-only inference.".to_string(),
            backend: EmbeddingBackend::Static,
            additional_files: Vec::new(),
            query_prefix: None,
            document_prefix: None,
            dynamic_quantized: false,
        },
        EmbeddingPreset {
            name: "arctic-embed-m-v2.0".to_string(),
            chunk_size: 1024,
            overlap: 100,
            model_repo: "xberg-io/embedding-models".to_string(),
            pooling: "cls".to_string(),
            model_file: "arctic-embed-m-v2.0/model.onnx".to_string(),
            dimensions: 768,
            description: "Snowflake Arctic-Embed-M v2.0 (768 dims, multilingual, 2026-gen). Asymmetric retrieval: queries are prefixed with \"query: \". Best for: multilingual RAG where query/document roles are known.".to_string(),
            backend: EmbeddingBackend::Onnx,
            additional_files: vec!["arctic-embed-m-v2.0/model.onnx.data".to_string()],
            query_prefix: Some("query: ".to_string()),
            document_prefix: None,
            dynamic_quantized: false,
        },
        EmbeddingPreset {
            name: "qwen3-embedding-0.6b".to_string(),
            chunk_size: 2000,
            overlap: 200,
            model_repo: "xberg-io/embedding-models".to_string(),
            pooling: "last".to_string(),
            model_file: "qwen3-embedding-0.6b/model.onnx".to_string(),
            dimensions: 1024,
            description: "Qwen3-Embedding 0.6B (1024 dims, decoder-style last-token pooling, 32k context, multilingual, 2026-gen). Best for: highest-quality multilingual/long-context retrieval when compute allows.".to_string(),
            backend: EmbeddingBackend::Onnx,
            additional_files: vec!["qwen3-embedding-0.6b/model.onnx.data".to_string()],
            query_prefix: None,
            document_prefix: None,
            dynamic_quantized: false,
        },
    ]
});

/// Get a preset by name (returns an owned clone for FFI compatibility).
pub(crate) fn get_preset(name: &str) -> Option<EmbeddingPreset> {
    EMBEDDING_PRESETS.iter().find(|p| p.name == name).cloned()
}

/// The model input for each text in `role`: only a preset defines a query or document prefix.
/// Borrowed texts are copied only when a prefix applies.
#[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
pub(crate) fn apply_role<'a>(
    texts: &[&'a str],
    config: &crate::core::config::EmbeddingConfig,
    role: EmbedRole,
) -> Vec<std::borrow::Cow<'a, str>> {
    let preset = match &config.model {
        crate::core::config::EmbeddingModelType::Preset { name } => get_preset(name),
        _ => None,
    };
    let prefix = preset.and_then(|preset| match role {
        EmbedRole::Query => preset.query_prefix,
        EmbedRole::Document => preset.document_prefix,
        EmbedRole::Raw => None,
    });
    texts
        .iter()
        .map(|&text| match prefix.as_deref() {
            // An empty text stays empty so the embed call still rejects it.
            Some(prefix) if !text.is_empty() => std::borrow::Cow::Owned(format!("{prefix}{text}")),
            _ => std::borrow::Cow::Borrowed(text),
        })
        .collect()
}

/// Whether the ONNX file `model_file` of `repo` is a dynamically quantized preset.
#[cfg(feature = "embeddings")]
fn is_dynamic_quantized(repo: &str, model_file: &str) -> bool {
    EMBEDDING_PRESETS
        .iter()
        .any(|p| p.dynamic_quantized && p.model_repo == repo && p.model_file == model_file)
}

/// Get the chunk_size for a preset by name.
#[cfg(feature = "embeddings")]
pub(crate) fn preset_chunk_size(name: &str) -> Option<usize> {
    get_preset(name).map(|p| p.chunk_size)
}

/// List all available preset names (owned clones for FFI compatibility).
pub(crate) fn list_presets() -> Vec<String> {
    EMBEDDING_PRESETS.iter().map(|p| p.name.clone()).collect()
}

/// Module-tagged error constructor threaded into the shared onnx helpers.
#[cfg(feature = "embeddings")]
fn embed_err(msg: String) -> crate::XbergError {
    crate::XbergError::embedding(msg)
}

/// Default tokenizer truncation length when `EmbeddingConfig.max_sequence_length`
/// is unset. Matches the historical hardcoded value; the effective length is still
/// capped at the model's own `model_max_length` in [`load_tokenizer`].
#[cfg(feature = "embeddings")]
const DEFAULT_EMBEDDING_MAX_SEQUENCE_LENGTH: usize = 512;

/// Resolve model info (repo, model file, pooling) from an EmbeddingModelType config.
///
/// Only handles the ONNX path — callers must reject `Static`-backend presets
/// before calling this (see [`embed_texts_collecting`]'s dispatch, which branches on
/// `preset.backend` first).
#[cfg(feature = "embeddings")]
fn resolve_model_info(
    model_type: &crate::core::config::EmbeddingModelType,
) -> crate::Result<(String, String, Vec<String>, engine::Pooling)> {
    match model_type {
        crate::core::config::EmbeddingModelType::Preset { name } => {
            let preset = get_preset(name)
                .ok_or_else(|| crate::XbergError::embedding(format!("Unknown embedding preset: {name}")))?;
            if preset.backend == EmbeddingBackend::Static {
                return Err(crate::XbergError::embedding(format!(
                    "Preset '{name}' uses the static (model2vec) backend, which has no ONNX model to warm or download. Rebuild with --features static-embeddings and call embed_texts directly."
                )));
            }
            let pooling = match preset.pooling.as_str() {
                "cls" => engine::Pooling::Cls,
                "last" => engine::Pooling::Last,
                _ => engine::Pooling::Mean,
            };
            Ok((preset.model_repo, preset.model_file, preset.additional_files, pooling))
        }
        crate::core::config::EmbeddingModelType::Custom {
            model_id,
            model_file,
            pooling,
            additional_files,
            ..
        } => Ok((
            model_id.clone(),
            custom_model_file(model_file.as_deref()),
            additional_files.clone(),
            custom_pooling(pooling.as_deref())?,
        )),
        crate::core::config::EmbeddingModelType::Llm { .. } => Err(crate::XbergError::embedding(
            "LLM embeddings have no local model to warm or download — the provider serves them over HTTP at embed time.",
        )),
        crate::core::config::EmbeddingModelType::Plugin { .. } => Err(crate::XbergError::embedding(
            "Plugin embeddings have no local model to warm or download — the registered backend owns the model lifecycle.",
        )),
    }
}

/// The pooling a `Custom` model names, mean when it names none.
#[cfg(feature = "embeddings")]
fn custom_pooling(pooling: Option<&str>) -> crate::Result<engine::Pooling> {
    match pooling {
        None | Some("mean") => Ok(engine::Pooling::Mean),
        Some("cls") => Ok(engine::Pooling::Cls),
        Some("last") => Ok(engine::Pooling::Last),
        Some(other) => Err(crate::XbergError::validation(format!(
            "Unknown embedding pooling \"{other}\": expected \"mean\", \"cls\" or \"last\""
        ))),
    }
}

/// Whether the files a load of `config` resolves are cached, or `None` when this build cannot
/// load the model. Reads no network.
#[cfg(all(
    any(feature = "embeddings", feature = "static-embeddings"),
    not(target_arch = "wasm32")
))]
pub(crate) fn model_cached(config: &crate::core::config::EmbeddingConfig) -> Option<crate::Result<bool>> {
    #[cfg(feature = "static-embeddings")]
    if let crate::core::config::EmbeddingModelType::Preset { name } = &config.model
        && let Some(preset) = get_preset(name)
        && preset.backend == EmbeddingBackend::Static
    {
        let cached = crate::models::download::hf_model_cached(
            &preset.model_repo,
            &preset.model_file,
            &[],
            Some(EMBEDDING_MODEL_REVISION),
            config.cache_dir.as_deref(),
        );
        return Some(cached.map_err(|error| crate::XbergError::embedding(error.to_string())));
    }
    #[cfg(feature = "embeddings")]
    {
        Some(
            resolve_model_info(&config.model).and_then(|(repo, model_file, additional_files, _)| {
                let revision = (repo == "xberg-io/embedding-models").then_some(EMBEDDING_MODEL_REVISION);
                crate::models::download::hf_model_cached(
                    &repo,
                    &model_file,
                    &additional_files,
                    revision,
                    config.cache_dir.as_deref(),
                )
                .map_err(|error| crate::XbergError::embedding(error.to_string()))
            }),
        )
    }
    #[cfg(not(feature = "embeddings"))]
    None
}

/// Get or initialize an embedding engine from cache.
///
/// Downloads model files from HuggingFace if needed, loads the tokenizer,
/// creates an ORT session, and caches the engine for reuse.
#[cfg(feature = "embeddings")]
#[allow(clippy::too_many_arguments)]
fn get_or_init_engine(
    repo_name: &str,
    model_file: &str,
    additional_files: &[String],
    revision: Option<&str>,
    pooling: engine::Pooling,
    max_sequence_length: usize,
    cache_dir: Option<std::path::PathBuf>,
    progress: crate::core::config::DownloadProgress,
    accel: Option<crate::core::config::acceleration::AccelerationConfig>,
    download_err: fn(String) -> crate::XbergError,
) -> crate::Result<Arc<EmbeddingEngine>> {
    let (revision, manifest) = FAMILY.pinned_source(repo_name, revision)?;
    let engine_key = EmbeddingEngineCacheKey::new(
        repo_name,
        model_file,
        additional_files,
        revision,
        pooling.clone(),
        max_sequence_length,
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
    FAMILY.get_or_init_reporting(
        engine_key,
        files,
        cache_dir.as_deref(),
        progress,
        download_err,
        |files| {
            let tokenizer = crate::inference::ort::onnx::load_tokenizer(files, max_sequence_length, embed_err)?;
            let sessions = crate::inference::ort::onnx::build_session_pool(&files.model, accel.as_ref(), embed_err)?;

            let dynamic_quantized = is_dynamic_quantized(repo_name, model_file);
            Ok(EmbeddingEngine::pooled(tokenizer, sessions, pooling, dynamic_quantized))
        },
    )
}

/// The ONNX model path inside a `Custom` embedding repository; loading and eviction must agree on it.
#[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
fn custom_model_file(model_file: Option<&str>) -> String {
    model_file.unwrap_or("onnx/model.onnx").to_string()
}

// The cache functions live in their own module so the feature gate sits on the module
// declaration: alef copies a feature named in a function's own `#[cfg]` into every binding
// manifest, and `static-embeddings` is not a binding feature. ~keep
#[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
mod eviction;
#[cfg(feature = "embeddings")]
pub(crate) use eviction::clear_onnx_engine_cache;
#[cfg(all(test, feature = "embeddings"))]
pub(crate) use eviction::resident_limit;
#[cfg(all(test, feature = "static-embeddings"))]
pub(crate) use eviction::static_resident_limit;
#[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
pub use eviction::{clear_engine_cache, evict_model, set_engine_cache_limit};

/// Normalize an embedding vector in-place (L2 normalization).
#[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
fn normalize_in_place(embedding: &mut [f32]) {
    let magnitude: f32 = embedding.iter().map(|x| x * x).sum::<f32>().sqrt();
    if magnitude > f32::EPSILON {
        let inv_mag = 1.0 / magnitude;
        embedding.iter_mut().for_each(|x| *x *= inv_mag);
    }
}

/// Validate that a backend-produced batch of embeddings matches the expected
/// shape (batch size and per-vector dimension).
///
/// The dispatcher calls this on every `Plugin`-variant response before returning
/// to downstream consumers. A non-conforming backend surfaces as a
/// [`crate::XbergError::Validation`] here rather than a panic in semantic
/// chunking, `chunk.embedding` assignment, or user code.
///
/// # Errors
///
/// - [`crate::XbergError::Validation`] if `embeddings.len() != expected_count`.
/// - [`crate::XbergError::Validation`] if any `embeddings[i].len() != expected_dim`.
#[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
fn validate_embedding_shape(
    embeddings: &[Vec<f32>],
    expected_count: usize,
    expected_dim: usize,
    backend_name: &str,
) -> crate::Result<()> {
    if embeddings.len() != expected_count {
        return Err(crate::XbergError::Validation {
            message: format!(
                "Embedding backend '{backend_name}' returned {got} vectors for {expected} inputs",
                got = embeddings.len(),
                expected = expected_count,
            ),
            source: None,
        });
    }

    for (i, vec) in embeddings.iter().enumerate() {
        if vec.len() != expected_dim {
            return Err(crate::XbergError::Validation {
                message: format!(
                    "Embedding backend '{backend_name}' returned vector at index {i} with length {got}, expected {expected_dim}",
                    got = vec.len(),
                ),
                source: None,
            });
        }
    }

    Ok(())
}

/// Apply normalization to a batch of embeddings (parallel for large batches).
#[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
fn normalize_embeddings(embeddings: &mut [Vec<f32>]) {
    #[cfg(not(target_arch = "wasm32"))]
    const PARALLEL_THRESHOLD: usize = 64;
    #[cfg(not(target_arch = "wasm32"))]
    if embeddings.len() >= PARALLEL_THRESHOLD {
        use rayon::prelude::*;
        crate::core::config::concurrency::run_parallel(|| {
            embeddings.par_iter_mut().for_each(|v| normalize_in_place(v))
        });
        return;
    }
    embeddings.iter_mut().for_each(|v| normalize_in_place(v));
}

/// The number of texts one model call or hosted request takes when the configuration asks for
/// `batch_size`; zero takes the [`EmbeddingConfig`](crate::core::config::EmbeddingConfig) default.
#[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
pub(crate) fn effective_batch_size(batch_size: usize) -> usize {
    const DEFAULT_BATCH_SIZE: usize = 32;
    if batch_size == 0 {
        DEFAULT_BATCH_SIZE
    } else {
        batch_size
    }
}

/// Number of texts one embedding call takes: the configured batch size for a local or hosted
/// model, every text at once for a plugin backend, which cannot be split.
#[cfg(feature = "embeddings")]
pub(crate) fn embedding_window(config: &crate::core::config::EmbeddingConfig, count: usize) -> usize {
    match &config.model {
        crate::core::config::EmbeddingModelType::Preset { .. }
        | crate::core::config::EmbeddingModelType::Custom { .. }
        | crate::core::config::EmbeddingModelType::Llm { .. } => effective_batch_size(config.batch_size),
        crate::core::config::EmbeddingModelType::Plugin { .. } => count.max(1),
    }
}

/// Whether `config` runs a local model, whose tokenizer pads each batch to its longest text.
/// A hosted or plugin backend sees its texts in document order.
#[cfg(feature = "embeddings")]
pub(crate) fn embeds_locally(config: &crate::core::config::EmbeddingConfig) -> bool {
    matches!(
        config.model,
        crate::core::config::EmbeddingModelType::Preset { .. } | crate::core::config::EmbeddingModelType::Custom { .. }
    )
}

/// Generate embeddings for text chunks using the specified configuration, populating their
/// `embedding` field in place. A local or hosted model is run one batch at a time, and `stop` is asked
/// before every batch: the stage is abandoned when it answers `true`.
///
/// Returns `Ok(true)` once every chunk holds its vector and `Ok(false)` when `stop` ended the
/// stage; a stopped stage attaches no vector at all, because a document where only the first
/// chunks are embedded would silently mislead a retrieval index. A plugin backend is one call
/// that cannot be split, so `stop` is asked once before it.
#[cfg(feature = "embeddings")]
pub(crate) fn generate_embeddings_for_chunks(
    plugins: &crate::plugins::set::PluginSet,
    chunks: &mut [crate::types::Chunk],
    config: &crate::core::config::EmbeddingConfig,
    stop: &dyn Fn() -> bool,
    memo: &crate::chunking::vectors::EmbeddingMemo,
) -> crate::Result<bool> {
    if chunks.is_empty() {
        return Ok(true);
    }

    let window = embedding_window(config, chunks.len());
    let sort_by_length = embeds_locally(config);

    let texts: Vec<&str> = chunks.iter().map(|c| c.content.as_str()).collect();
    let Some(embeddings_result) =
        crate::chunking::vectors::embed_in_windows(&texts, window, sort_by_length, stop, &mut |texts| {
            memo.embed(&apply_role(texts, config, EmbedRole::Document), |texts| {
                memo.record_usage(|usages| embed_texts_collecting(plugins, texts, config, usages))
            })
        })?
    else {
        return Ok(false);
    };

    if embeddings_result.len() != chunks.len() {
        return Err(crate::XbergError::Validation {
            message: format!(
                "Embedding generation returned {got} vectors for {expected} chunks; refusing to attach \
                 embeddings because a positional zip would misalign vectors with the wrong chunks",
                got = embeddings_result.len(),
                expected = chunks.len(),
            ),
            source: None,
        });
    }

    for (chunk, embedding) in chunks.iter_mut().zip(embeddings_result) {
        chunk.embedding = Some(embedding);
    }

    Ok(true)
}

/// Generate embeddings for a list of raw text strings (standalone, no chunking pipeline).
///
/// Returns one embedding vector per input text, in the same order as the input.
/// Uses the same model resolution, engine caching, and batch processing as the
/// chunking pipeline. Normalization is applied if `config.normalize` is true.
///
/// # Arguments
///
/// * `texts` - Slice of strings to embed
/// * `config` - Embedding configuration specifying model, batch size, and normalization
/// * `role` - What the texts are; a preset with a query or document prefix prepends it
///
/// # Returns
///
/// Returns `Vec<Vec<f32>>` — one `Vec<f32>` per input text. Returns an empty
/// `Vec` if `texts` is empty (no error).
///
/// # Errors
///
/// - `XbergError::MissingDependency` if ONNX Runtime is not installed
/// - `XbergError::Embedding` if the preset name is unknown or model download fails
/// - `XbergError::Timeout` if the call runs longer than
///   [`embed_timeout_secs`](crate::core::config::EmbeddingConfig::embed_timeout_secs)
///
/// For a failed request of an LLM model, `failure_kind()` on the error is `Transport`,
/// `RateLimited`, `Rejected` or `Timeout`, and `Decode` for a response that cannot be used.
///
/// # Example
///
/// ```rust,ignore
/// use xberg::{embed_texts, EmbedRole, EmbeddingConfig, EmbeddingModelType};
///
/// let config = EmbeddingConfig {
///     model: EmbeddingModelType::Preset { name: "balanced".to_string() },
///     normalize: true,
///     ..Default::default()
/// };
/// let texts = ["Hello, world!".to_string(), "Second text".to_string()];
/// let embeddings = embed_texts(&texts, &config, EmbedRole::Document)?;
/// assert_eq!(embeddings.len(), 2);
/// assert_eq!(embeddings[0].len(), 768); // balanced preset = 768 dims
/// ```
#[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
pub fn embed_texts(
    texts: &[String],
    config: &crate::core::config::EmbeddingConfig,
    role: EmbedRole,
) -> crate::Result<Vec<Vec<f32>>> {
    embed_texts_with_usage(texts, config, role).map(|(embeddings, _)| embeddings)
}

/// [`embed_texts`], also returning what each provider request was billed.
///
/// A hosted model yields one [`LlmUsage`](crate::types::LlmUsage) per request; a local or plugin
/// backend yields none. A failed call returns no usage.
///
/// # Errors
///
/// The same as [`embed_texts`].
#[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
#[cfg_attr(alef, alef(skip))]
pub fn embed_texts_with_usage<T: AsRef<str>>(
    texts: &[T],
    config: &crate::core::config::EmbeddingConfig,
    role: EmbedRole,
) -> crate::Result<(Vec<Vec<f32>>, Vec<crate::types::LlmUsage>)> {
    let mut usages = Vec::new();
    let embeddings = embed_in_role(texts, config, role, |inputs| {
        embed_texts_collecting(crate::plugins::set::default_plugin_set(), inputs, config, &mut usages)
    })?;
    Ok((embeddings, usages))
}

/// Hands `embed` the model input of each text in `role`.
#[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
fn embed_in_role<T: AsRef<str>>(
    texts: &[T],
    config: &crate::core::config::EmbeddingConfig,
    role: EmbedRole,
    embed: impl FnOnce(&[std::borrow::Cow<'_, str>]) -> crate::Result<Vec<Vec<f32>>>,
) -> crate::Result<Vec<Vec<f32>>> {
    let texts: Vec<&str> = texts.iter().map(AsRef::as_ref).collect();
    embed(&apply_role(&texts, config, role))
}

/// Reject a `config` no call can run with, before a model is loaded or a request sent for it.
#[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
fn check_config(config: &crate::core::config::EmbeddingConfig) -> crate::Result<()> {
    if config.dimensions == Some(0) {
        return Err(crate::XbergError::validation("dimensions must be greater than zero"));
    }
    crate::core::config_validation::validate_timeout_secs("embed_timeout_secs", config.embed_timeout_secs)
}

/// Cut each vector to [`EmbeddingConfig::dimensions`](crate::core::config::EmbeddingConfig::dimensions),
/// when set, and normalize it again if the config asks for normalized vectors.
#[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
fn fit_dimensions(embeddings: &mut [Vec<f32>], config: &crate::core::config::EmbeddingConfig) -> crate::Result<()> {
    let Some(dimensions) = config.dimensions else {
        return Ok(());
    };
    if let Some(short) = embeddings.iter().find(|embedding| embedding.len() < dimensions) {
        return Err(crate::XbergError::validation(format!(
            "dimensions is {dimensions}, but the model returns vectors of {got} values",
            got = short.len()
        )));
    }
    for embedding in embeddings.iter_mut() {
        embedding.truncate(dimensions);
    }
    if config.normalize {
        normalize_embeddings(embeddings);
    }
    Ok(())
}

/// Embeds `texts` exactly as given, adding the usage of each provider request to `usages` as it is
/// answered, so the caller keeps it when a later request fails. A caller with a role applies it
/// first with [`apply_role`]. A plugin model is looked up in `plugins`.
#[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
#[cfg_attr(any(not(feature = "tokio-runtime"), target_arch = "wasm32"), allow(unused_variables))]
pub(crate) fn embed_texts_collecting<T: AsRef<str>>(
    plugins: &crate::plugins::set::PluginSet,
    texts: &[T],
    config: &crate::core::config::EmbeddingConfig,
    usages: &mut Vec<crate::types::LlmUsage>,
) -> crate::Result<Vec<Vec<f32>>> {
    // Only a hosted model is billed.
    #[cfg(not(all(feature = "liter-llm", feature = "tokio-runtime", not(target_arch = "wasm32"))))]
    let _ = usages;

    if texts.is_empty() {
        return Ok(Vec::new());
    }

    for (i, t) in texts.iter().enumerate() {
        if t.as_ref().is_empty() {
            return Err(crate::XbergError::embedding(format!(
                "Text at position {pos} is empty. All texts must be non-empty.",
                pos = i + 1
            )));
        }
    }

    check_config(config)?;

    match &config.model {
        #[cfg(all(feature = "liter-llm", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        crate::core::config::EmbeddingModelType::Llm { llm } => {
            let request = crate::deadline::within(
                Deadline::start(config.embed_timeout_secs),
                crate::llm::vlm_embeddings::embed_via_llm(
                    texts,
                    llm,
                    config.normalize,
                    config.dimensions,
                    config.batch_size,
                    usages,
                ),
            );
            let mut embeddings = if let Ok(handle) = tokio::runtime::Handle::try_current() {
                tokio::task::block_in_place(|| handle.block_on(request))
            } else {
                crate::core::runtime::global_runtime()?.block_on(request)
            }?;
            fit_dimensions(&mut embeddings, config)?;
            Ok(embeddings)
        }
        #[cfg(target_arch = "wasm32")]
        crate::core::config::EmbeddingModelType::Llm { .. } => Err(crate::XbergError::MissingDependency(
            "LLM embeddings are not available on wasm builds".into(),
        )),
        #[cfg(all(
            not(target_arch = "wasm32"),
            any(not(feature = "liter-llm"), not(feature = "tokio-runtime"))
        ))]
        crate::core::config::EmbeddingModelType::Llm { .. } => Err(crate::XbergError::MissingDependency(
            "LLM embeddings require the 'liter-llm' and 'tokio-runtime' features. Rebuild with --features liter-llm"
                .into(),
        )),
        #[cfg(async_native)]
        crate::core::config::EmbeddingModelType::Plugin { name } => {
            let registry = plugins.embedding();
            let (backend, expected_dim) = {
                let guard = registry.read();
                guard.get_with_dimensions(name)?
            };
            let expected_count = texts.len();
            let owned_texts: Vec<String> = texts.iter().map(|t| t.as_ref().to_string()).collect();

            let timeout = crate::core::config::timeout::timeout_from_secs(config.embed_timeout_secs);
            let embed_future = async {
                match timeout {
                    Some(dur) => {
                        let started = web_time::Instant::now();
                        tokio::time::timeout(dur, backend.embed(owned_texts))
                            .await
                            .map_err(|_| {
                                let limit_ms = dur.as_millis() as u64;
                                tracing::warn!(backend = %name, limit_ms, "embedding backend deadline expired");
                                crate::XbergError::Timeout {
                                    elapsed_ms: started.elapsed().as_millis() as u64,
                                    limit_ms,
                                }
                            })?
                    }
                    None => backend.embed(owned_texts).await,
                }
            };
            let embed_result = if let Ok(handle) = tokio::runtime::Handle::try_current() {
                tokio::task::block_in_place(|| handle.block_on(embed_future))
            } else {
                crate::core::runtime::global_runtime()?.block_on(embed_future)
            };
            let mut embeddings = embed_result?;

            validate_embedding_shape(&embeddings, expected_count, expected_dim, name)?;

            if config.normalize {
                normalize_embeddings(&mut embeddings);
            }
            fit_dimensions(&mut embeddings, config)?;

            Ok(embeddings)
        }
        #[cfg(target_arch = "wasm32")]
        crate::core::config::EmbeddingModelType::Plugin { .. } => Err(crate::XbergError::MissingDependency(
            "Synchronous plugin embeddings are not available on wasm builds; use embed_texts_async instead".into(),
        )),
        #[cfg(all(not(feature = "tokio-runtime"), not(target_arch = "wasm32")))]
        crate::core::config::EmbeddingModelType::Plugin { .. } => Err(crate::XbergError::MissingDependency(
            "Plugin embedding backends require the 'tokio-runtime' feature. Rebuild with --features tokio-runtime"
                .into(),
        )),
        crate::core::config::EmbeddingModelType::Preset { .. }
        | crate::core::config::EmbeddingModelType::Custom { .. } => embed_texts_local(texts, config),
    }
}

/// Local (non-hosted) dispatch for `Preset`/`Custom` model types: resolves the
/// preset's [`EmbeddingBackend`] and routes to either the ONNX engine or the
/// pure-Rust static (model2vec) engine.
///
/// Split out of [`embed_texts_collecting`] so each backend's `#[cfg]` block stays a single
/// self-contained arm instead of interleaving `cfg` attributes mid-match.
#[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
fn embed_texts_local<T: AsRef<str>>(
    texts: &[T],
    config: &crate::core::config::EmbeddingConfig,
) -> crate::Result<Vec<Vec<f32>>> {
    let engine = load_local_engine(config)?;
    embed_local(&engine, texts, config, &Deadline::start(config.embed_timeout_secs))
}

/// A loaded local engine of either backend.
#[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
enum LocalEngine {
    #[cfg(feature = "embeddings")]
    Onnx(Arc<EmbeddingEngine>),
    #[cfg(feature = "static-embeddings")]
    Static {
        preset_name: String,
        dimensions: usize,
        engine: CachedStaticEngine,
    },
}

/// Fetch or build the engine a `Preset`/`Custom` `config` runs on. This is outside the call's time
/// limit; [`embed_local`] is inside it.
#[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
fn load_local_engine(config: &crate::core::config::EmbeddingConfig) -> crate::Result<LocalEngine> {
    match resolve_local_backend(&config.model)? {
        #[cfg(feature = "embeddings")]
        EmbeddingBackend::Onnx => onnx_engine(config).map(LocalEngine::Onnx),
        #[cfg(not(feature = "embeddings"))]
        EmbeddingBackend::Onnx => Err(crate::XbergError::MissingDependency(
            "ONNX-backed embedding presets require the 'embeddings' feature. Rebuild with --features embeddings".into(),
        )),
        #[cfg(feature = "static-embeddings")]
        EmbeddingBackend::Static => static_engine_for(config).map(|(preset, engine)| LocalEngine::Static {
            preset_name: preset.name,
            dimensions: preset.dimensions,
            engine,
        }),
        #[cfg(not(feature = "static-embeddings"))]
        EmbeddingBackend::Static => Err(crate::XbergError::MissingDependency(
            "Static (model2vec) embedding presets require the 'static-embeddings' feature. \
             Rebuild with --features static-embeddings"
                .into(),
        )),
    }
}

/// Embed `texts` on a loaded engine, failing with [`crate::XbergError::Timeout`] once `deadline`
/// runs out between or after its batches.
#[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
fn embed_local<T: AsRef<str>>(
    engine: &LocalEngine,
    texts: &[T],
    config: &crate::core::config::EmbeddingConfig,
    deadline: &Deadline,
) -> crate::Result<Vec<Vec<f32>>> {
    let mut embeddings = match engine {
        #[cfg(feature = "embeddings")]
        LocalEngine::Onnx(engine) => {
            let embeddings = embed_texts_onnx(engine, texts, config, deadline)?;
            if let crate::core::config::EmbeddingModelType::Custom {
                model_id, dimensions, ..
            } = &config.model
            {
                validate_embedding_shape(&embeddings, texts.len(), *dimensions, model_id)?;
            }
            embeddings
        }
        #[cfg(feature = "static-embeddings")]
        LocalEngine::Static {
            preset_name,
            dimensions,
            engine,
        } => {
            let mut embeddings = embed_texts_static(engine, texts, config, deadline)?;
            validate_embedding_shape(&embeddings, texts.len(), *dimensions, preset_name)?;
            if config.normalize {
                normalize_embeddings(&mut embeddings);
            }
            embeddings
        }
    };
    fit_dimensions(&mut embeddings, config)?;
    deadline.check()?;
    Ok(embeddings)
}

/// Resolve which [`EmbeddingBackend`] a `Preset`/`Custom` model type runs on.
///
/// `Custom` model types have no preset metadata to consult — they always
/// target the ONNX path (matches the historical behavior of `resolve_model_info`
/// / `get_or_init_engine`, which assume an ONNX-shaped custom HF repo).
#[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
fn resolve_local_backend(model_type: &crate::core::config::EmbeddingModelType) -> crate::Result<EmbeddingBackend> {
    match model_type {
        crate::core::config::EmbeddingModelType::Preset { name } => get_preset(name)
            .map(|p| p.backend)
            .ok_or_else(|| crate::XbergError::embedding(format!("Unknown embedding preset: {name}"))),
        crate::core::config::EmbeddingModelType::Custom { .. } => Ok(EmbeddingBackend::Onnx),
        crate::core::config::EmbeddingModelType::Llm { .. }
        | crate::core::config::EmbeddingModelType::Plugin { .. } => {
            unreachable!("Llm and Plugin model types are dispatched before embed_texts_local is called")
        }
    }
}

/// Sequence length the ONNX engine is built with; part of the engine cache key.
#[cfg(feature = "embeddings")]
fn engine_max_sequence_length(config: &crate::core::config::EmbeddingConfig) -> usize {
    config
        .max_sequence_length
        .unwrap_or(DEFAULT_EMBEDDING_MAX_SEQUENCE_LENGTH)
}

/// Fetch or build the cached ONNX engine for `config`; extraction and [`warm_embedding_config`]
/// share it so both resolve the same cache key.
#[cfg(feature = "embeddings")]
fn onnx_engine(config: &crate::core::config::EmbeddingConfig) -> crate::Result<Arc<EmbeddingEngine>> {
    onnx_engine_with(config, embed_err)
}

/// [`onnx_engine`] with the error of a model file that cannot be fetched.
#[cfg(feature = "embeddings")]
fn onnx_engine_with(
    config: &crate::core::config::EmbeddingConfig,
    download_err: fn(String) -> crate::XbergError,
) -> crate::Result<Arc<EmbeddingEngine>> {
    let (repo, model_file, additional_files, pooling) = resolve_model_info(&config.model)?;
    let revision = match &config.model {
        crate::core::config::EmbeddingModelType::Custom { revision, .. } => revision.as_deref(),
        _ => None,
    };
    get_or_init_engine(
        &repo,
        &model_file,
        &additional_files,
        revision,
        pooling,
        engine_max_sequence_length(config),
        config.cache_dir.clone(),
        config.into(),
        config.acceleration.clone(),
        download_err,
    )
}

/// Build the engine an extraction with `config` will request, so its first request is a cache hit.
///
/// The ONNX engine cache key includes the configured `max_sequence_length` and `acceleration`.
///
/// # Errors
///
/// Returns `XbergError::MissingDependency` when the backend is disabled, model files cannot
/// be fetched, or ONNX Runtime cannot be loaded. For ONNX models, failures to load
/// `tokenizer.json`, `config.json`, or a provided `tokenizer_config.json`, or to create a
/// session return `XbergError::Embedding`. Warming a static model maps the loader's
/// `XbergError::Embedding` failures to `XbergError::MissingDependency`.
/// An unknown preset returns `XbergError::Embedding`. Hosted and plugin models return
/// a validation error because they have no local engine to warm.
#[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
#[cfg_attr(alef, alef(skip))]
pub fn warm_embedding_config(config: &crate::core::config::EmbeddingConfig) -> crate::Result<()> {
    match warmable_backend(config)? {
        #[cfg(feature = "embeddings")]
        EmbeddingBackend::Onnx => onnx_engine_with(config, crate::XbergError::MissingDependency).map(|_| ()),
        #[cfg(not(feature = "embeddings"))]
        EmbeddingBackend::Onnx => Err(crate::XbergError::MissingDependency(
            "ONNX-backed embedding presets require the 'embeddings' feature. Rebuild with --features embeddings".into(),
        )),
        // A static engine has no runtime session, so loading it only fails for its model files. ~keep
        #[cfg(feature = "static-embeddings")]
        EmbeddingBackend::Static => static_engine_for(config).map(|_| ()).map_err(|error| match error {
            crate::XbergError::Embedding { message, .. } => crate::XbergError::MissingDependency(message),
            other => other,
        }),
        #[cfg(not(feature = "static-embeddings"))]
        EmbeddingBackend::Static => Err(crate::XbergError::MissingDependency(
            "Static (model2vec) embedding presets require the 'static-embeddings' feature. \
             Rebuild with --features static-embeddings"
                .into(),
        )),
    }
}

/// The local backend startup warming loads `config` through; hosted models (`Llm`, `Plugin`) have no
/// local engine to warm and are rejected.
#[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
pub(crate) fn warmable_backend(config: &crate::core::config::EmbeddingConfig) -> crate::Result<EmbeddingBackend> {
    match &config.model {
        crate::core::config::EmbeddingModelType::Llm { .. }
        | crate::core::config::EmbeddingModelType::Plugin { .. } => Err(crate::XbergError::validation(
            "startup warming supports local preset and custom embedding models, not hosted or plugin backends",
        )),
        model => resolve_local_backend(model),
    }
}

/// ONNX-backed local embedding path (the historical `Preset`/`Custom` behavior).
#[cfg(feature = "embeddings")]
fn embed_texts_onnx<T: AsRef<str>>(
    engine: &EmbeddingEngine,
    texts: &[T],
    config: &crate::core::config::EmbeddingConfig,
    deadline: &Deadline,
) -> crate::Result<Vec<Vec<f32>>> {
    let chunk_count = texts.len();
    let text_refs: Vec<&str> = texts.iter().map(|t| t.as_ref()).collect();
    let mut embeddings = engine
        .embed(&text_refs, config.batch_size, deadline)
        .map_err(|e| match e {
            engine::EmbedError::Deadline(error) => error,
            e => crate::XbergError::embedding(format!(
                "Failed to generate embeddings for {chunk_count} texts (model={:?}, batch_size={}): {e}",
                config.model, config.batch_size
            )),
        })?;

    if config.normalize {
        normalize_embeddings(&mut embeddings);
    }

    Ok(embeddings)
}

/// Pure-Rust static (model2vec) local embedding path — no ONNX Runtime. The
/// only dense-embedding backend available on `no-ort-target` (WASM, Android
/// x86_64 emulator).
#[cfg(feature = "static-embeddings")]
fn embed_texts_static<T: AsRef<str>>(
    engine: &static_engine::StaticEmbeddingEngine,
    texts: &[T],
    config: &crate::core::config::EmbeddingConfig,
    deadline: &Deadline,
) -> crate::Result<Vec<Vec<f32>>> {
    let text_refs: Vec<&str> = texts.iter().map(|t| t.as_ref()).collect();
    let mut embeddings = Vec::with_capacity(text_refs.len());
    // Each text is pooled on its own, so handing the engine one batch at a time changes no vector.
    for batch in text_refs.chunks(effective_batch_size(config.batch_size)) {
        deadline.check()?;
        embeddings.extend(engine.embed(batch, config.batch_size, config.max_sequence_length));
    }
    Ok(embeddings)
}

/// Resolve the static preset for `config` and fetch or build its cached engine; extraction and
/// [`warm_embedding_config`] share it so both resolve the same cache key.
#[cfg(feature = "static-embeddings")]
fn static_engine_for(
    config: &crate::core::config::EmbeddingConfig,
) -> crate::Result<(EmbeddingPreset, CachedStaticEngine)> {
    let crate::core::config::EmbeddingModelType::Preset { name } = &config.model else {
        return Err(crate::XbergError::embedding(
            "Static embedding backend only supports EmbeddingModelType::Preset, not Custom".to_string(),
        ));
    };
    let preset =
        get_preset(name).ok_or_else(|| crate::XbergError::embedding(format!("Unknown embedding preset: {name}")))?;

    let cache_directory = static_engine_cache_dir(config.cache_dir.clone());
    let engine = get_or_init_static_engine(
        &preset.model_repo,
        &preset.model_file,
        cache_directory.as_deref(),
        config.into(),
    )?;
    Ok((preset, engine))
}

/// Preserve an explicit alternate Hugging Face cache root. `None` delegates
/// standard cache discovery to hf-hub.
#[cfg(feature = "static-embeddings")]
fn static_engine_cache_dir(cache_dir: Option<std::path::PathBuf>) -> Option<std::path::PathBuf> {
    cache_dir
}

#[cfg(all(feature = "static-embeddings", not(target_arch = "wasm32")))]
fn static_engine_cache_key(cache_dir: Option<&std::path::Path>) -> String {
    crate::models::download::hf_cache_key(cache_dir)
}

#[cfg(all(feature = "static-embeddings", target_arch = "wasm32"))]
fn static_engine_cache_key(cache_dir: Option<&std::path::Path>) -> String {
    cache_dir
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| "wasm-no-hf-cache".to_string())
}

#[cfg(feature = "static-embeddings")]
type CachedStaticEngine = std::sync::Arc<static_engine::StaticEmbeddingEngine>;

/// Identifies a loaded static (model2vec) engine.
#[cfg(feature = "static-embeddings")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct StaticEngineCacheKey {
    repo_name: String,
    model_file: String,
    revision: String,
    cache_root: String,
}

#[cfg(feature = "static-embeddings")]
static STATIC_ENGINE_CACHE: LazyLock<EngineCache<StaticEngineCacheKey, static_engine::StaticEmbeddingEngine>> =
    LazyLock::new(|| EngineCache::bounded(DEFAULT_RESIDENT_ENGINES));

/// Get or initialize a static-embedding engine from cache, downloading model
/// files on first use (native/Android only — see [`static_engine`]).
#[cfg(feature = "static-embeddings")]
fn get_or_init_static_engine(
    repo_name: &str,
    model_file: &str,
    cache_directory: Option<&std::path::Path>,
    progress: crate::core::config::DownloadProgress,
) -> crate::Result<CachedStaticEngine> {
    let engine_key = StaticEngineCacheKey {
        repo_name: repo_name.to_string(),
        model_file: model_file.to_string(),
        revision: EMBEDDING_MODEL_REVISION.to_string(),
        cache_root: static_engine_cache_key(cache_directory),
    };
    STATIC_ENGINE_CACHE.get_or_try_init(engine_key, || {
        static_engine::download_and_build(repo_name, model_file, cache_directory, progress)
    })
}

/// Generate embeddings asynchronously for a list of text strings.
///
/// This is the async counterpart to [`embed_texts`]. It offloads the blocking
/// ONNX inference work to a dedicated blocking thread pool via Tokio's
/// `spawn_blocking`, keeping the async executor free.
///
/// Returns one embedding vector per input text in the same order.
///
/// # Arguments
///
/// * `texts` - Vec of strings to embed (owned, sent to blocking thread)
/// * `config` - Embedding configuration specifying model, batch size, and normalization
///
/// # Errors
///
/// - `XbergError::MissingDependency` if ONNX Runtime is not installed
/// - `XbergError::Embedding` if the preset name is unknown, model download fails,
///   or the blocking inference task panics
/// - `XbergError::Timeout` if the call runs longer than
///   [`embed_timeout_secs`](crate::core::config::EmbeddingConfig::embed_timeout_secs)
///
/// For a failed request of an LLM model, `failure_kind()` on the error is `Transport`,
/// `RateLimited`, `Rejected` or `Timeout`, and `Decode` for a response that cannot be used.
///
/// # Example
///
/// ```rust,ignore
/// use xberg::{embed_texts_async, EmbedRole, EmbeddingConfig};
///
/// let embeddings = embed_texts_async(
///     vec!["Hello!".to_string()],
///     &EmbeddingConfig::default(),
///     EmbedRole::Query,
/// ).await?;
/// ```
#[cfg(all(
    feature = "tokio-runtime",
    any(feature = "embeddings", feature = "static-embeddings")
))]
pub async fn embed_texts_async(
    texts: Vec<String>,
    config: &crate::core::config::EmbeddingConfig,
    role: EmbedRole,
) -> crate::Result<Vec<Vec<f32>>> {
    embed_texts_async_with_usage(texts, config, role)
        .await
        .map(|(embeddings, _)| embeddings)
}

/// [`embed_texts_async`], also returning what each provider request was billed.
///
/// A hosted model yields one [`LlmUsage`](crate::types::LlmUsage) per request; a local or plugin
/// backend yields none. A failed call returns no usage.
///
/// # Errors
///
/// The same as [`embed_texts_async`].
#[cfg(all(
    feature = "tokio-runtime",
    any(feature = "embeddings", feature = "static-embeddings")
))]
#[cfg_attr(alef, alef(skip))]
pub async fn embed_texts_async_with_usage<T: AsRef<str> + Send + 'static>(
    texts: Vec<T>,
    config: &crate::core::config::EmbeddingConfig,
    role: EmbedRole,
) -> crate::Result<(Vec<Vec<f32>>, Vec<crate::types::LlmUsage>)> {
    embed_texts_async_with_usage_in(crate::plugins::set::default_plugin_set(), texts, config, role).await
}

/// [`embed_texts_async_with_usage`] with a plugin model looked up in `plugins`.
#[cfg(all(
    feature = "tokio-runtime",
    any(feature = "embeddings", feature = "static-embeddings")
))]
pub(crate) async fn embed_texts_async_with_usage_in<T: AsRef<str> + Send + 'static>(
    plugins: &crate::plugins::set::PluginSet,
    texts: Vec<T>,
    config: &crate::core::config::EmbeddingConfig,
    role: EmbedRole,
) -> crate::Result<(Vec<Vec<f32>>, Vec<crate::types::LlmUsage>)> {
    if texts.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }

    for (i, t) in texts.iter().enumerate() {
        if t.as_ref().is_empty() {
            return Err(crate::XbergError::embedding(format!(
                "Text at position {pos} is empty. All texts must be non-empty.",
                pos = i + 1
            )));
        }
    }

    check_config(config)?;

    match &config.model {
        #[cfg(all(feature = "liter-llm", not(target_arch = "wasm32")))]
        crate::core::config::EmbeddingModelType::Llm { llm } => {
            let mut usages = Vec::new();
            let mut embeddings = crate::deadline::within(
                Deadline::start(config.embed_timeout_secs),
                crate::llm::vlm_embeddings::embed_via_llm(
                    &texts,
                    llm,
                    config.normalize,
                    config.dimensions,
                    config.batch_size,
                    &mut usages,
                ),
            )
            .await?;
            fit_dimensions(&mut embeddings, config)?;
            return Ok((embeddings, usages));
        }
        #[cfg(target_arch = "wasm32")]
        crate::core::config::EmbeddingModelType::Llm { .. } => {
            return Err(crate::XbergError::MissingDependency(
                "LLM embeddings are not available on wasm builds".into(),
            ));
        }
        #[cfg(all(not(feature = "liter-llm"), not(target_arch = "wasm32")))]
        crate::core::config::EmbeddingModelType::Llm { .. } => {
            return Err(crate::XbergError::MissingDependency(
                "LLM embeddings require the 'liter-llm' feature. Rebuild with --features liter-llm".into(),
            ));
        }
        crate::core::config::EmbeddingModelType::Plugin { name } => {
            let registry = plugins.embedding();
            let (backend, expected_dim) = {
                let guard = registry.read();
                guard.get_with_dimensions(name)?
            };
            let expected_count = texts.len();
            let owned_texts: Vec<String> = texts.iter().map(|t| t.as_ref().to_string()).collect();
            let timeout = crate::core::config::timeout::timeout_from_secs(config.embed_timeout_secs);
            let mut embeddings = match timeout {
                Some(dur) => {
                    let started = web_time::Instant::now();
                    tokio::time::timeout(dur, backend.embed(owned_texts))
                        .await
                        .map_err(|_| {
                            let limit_ms = dur.as_millis() as u64;
                            tracing::warn!(backend = %name, limit_ms, "embedding backend deadline expired");
                            crate::XbergError::Timeout {
                                elapsed_ms: started.elapsed().as_millis() as u64,
                                limit_ms,
                            }
                        })??
                }
                None => backend.embed(owned_texts).await?,
            };
            validate_embedding_shape(&embeddings, expected_count, expected_dim, name)?;
            if config.normalize {
                normalize_embeddings(&mut embeddings);
            }
            fit_dimensions(&mut embeddings, config)?;
            return Ok((embeddings, Vec::new()));
        }
        crate::core::config::EmbeddingModelType::Preset { .. }
        | crate::core::config::EmbeddingModelType::Custom { .. } => {}
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        let config = Arc::new(config.clone());
        let load_config = Arc::clone(&config);
        let embeddings = crate::deadline::run_holding_permit(
            EMBED_SEMAPHORE.clone(),
            config.embed_timeout_secs,
            "Embedding",
            crate::XbergError::embedding::<String>,
            move || load_local_engine(&load_config),
            move |engine, deadline| {
                embed_in_role(&texts, &config, role, |inputs| {
                    embed_local(&engine, inputs, &config, &deadline)
                })
            },
        )
        .await?;
        Ok((embeddings, Vec::new()))
    }
    #[cfg(target_arch = "wasm32")]
    {
        // No blocking pool on wasm32: the work runs inline, so a permit held by this future
        // is released exactly when the work it bounds finishes. ~keep
        let _permit = EMBED_SEMAPHORE
            .acquire()
            .await
            .map_err(|_| crate::XbergError::embedding("Embedding semaphore closed".to_string()))?;
        embed_texts_with_usage(&texts, config, role).map(|(embeddings, _)| (embeddings, Vec::new()))
    }
}

/// The permit that bounds local inference, for a synchronous stage that runs `model` itself.
///
/// The stage must hold it until the inference ends, so it moves into the blocking closure.
#[cfg(all(feature = "embeddings", not(target_arch = "wasm32")))]
pub(crate) async fn acquire_local_inference_permit(
    model: &crate::core::config::EmbeddingModelType,
) -> crate::Result<Option<tokio::sync::OwnedSemaphorePermit>> {
    local_inference_permit(Arc::clone(&EMBED_SEMAPHORE), model).await
}

/// Every permit of the shared inference semaphore, so that a test can make local models wait.
#[cfg(all(test, feature = "embeddings", not(target_arch = "wasm32")))]
pub(crate) async fn hold_every_local_inference_permit() -> tokio::sync::OwnedSemaphorePermit {
    let permits = crate::core::config::concurrency::resolve_batch_concurrency(None, true);
    Arc::clone(&EMBED_SEMAPHORE)
        .acquire_many_owned(u32::try_from(permits).unwrap())
        .await
        .unwrap()
}

/// `None` for `Llm` and `Plugin` models: they use no local session, and a plugin that embeds
/// through xberg again would wait forever on a one-permit host.
#[cfg(all(feature = "embeddings", not(target_arch = "wasm32")))]
async fn local_inference_permit(
    semaphore: Arc<tokio::sync::Semaphore>,
    model: &crate::core::config::EmbeddingModelType,
) -> crate::Result<Option<tokio::sync::OwnedSemaphorePermit>> {
    use crate::core::config::EmbeddingModelType;

    match model {
        EmbeddingModelType::Preset { .. } | EmbeddingModelType::Custom { .. } => semaphore
            .acquire_owned()
            .await
            .map(Some)
            .map_err(|_| crate::XbergError::embedding("Embedding semaphore closed".to_string())),
        EmbeddingModelType::Llm { .. } | EmbeddingModelType::Plugin { .. } => Ok(None),
    }
}

#[cfg(all(
    test,
    feature = "tokio-runtime",
    any(feature = "embeddings", feature = "static-embeddings"),
    not(target_arch = "wasm32")
))]
mod permit_tests {
    use super::*;
    use std::future::Future;
    use std::sync::Barrier;
    use std::task::Poll;

    #[cfg(feature = "embeddings")]
    #[tokio::test]
    async fn only_local_models_take_an_inference_permit() {
        use crate::core::config::{EmbeddingModelType, LlmConfig};

        let semaphore = Arc::new(tokio::sync::Semaphore::new(1));
        for model in [
            EmbeddingModelType::Preset {
                name: "balanced".to_string(),
            },
            EmbeddingModelType::Custom {
                model_id: "org/model".to_string(),
                dimensions: 4,
                model_file: None,
                revision: None,
                pooling: None,
                additional_files: Vec::new(),
            },
        ] {
            let permit = local_inference_permit(Arc::clone(&semaphore), &model).await.unwrap();
            assert!(permit.is_some(), "{model:?}");
            assert_eq!(semaphore.available_permits(), 0, "{model:?}");
            drop(permit);
            assert_eq!(semaphore.available_permits(), 1, "{model:?}");
        }
        for model in [
            EmbeddingModelType::Plugin {
                name: "backend".to_string(),
            },
            EmbeddingModelType::Llm {
                llm: Box::new(LlmConfig::default()),
            },
        ] {
            let permit = local_inference_permit(Arc::clone(&semaphore), &model).await.unwrap();
            assert!(permit.is_none(), "{model:?}");
            assert_eq!(semaphore.available_permits(), 1, "{model:?}");
        }
    }

    async fn run_stub(
        semaphore: Arc<tokio::sync::Semaphore>,
        task: impl FnOnce() -> crate::Result<Vec<Vec<f32>>> + Send + 'static,
    ) -> crate::Result<Vec<Vec<f32>>> {
        crate::deadline::run_holding_permit(
            semaphore,
            0,
            "Embedding",
            crate::XbergError::embedding::<String>,
            || Ok(()),
            move |(), _| task(),
        )
        .await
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

        assert_eq!(results.len(), 0, "the stub task returns no embeddings");
        assert_eq!(
            semaphore.available_permits(),
            1,
            "a completed call must release its permit"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
    #[test]
    fn each_role_gives_a_prefixed_preset_its_own_model_input() {
        use crate::core::config::{EmbeddingConfig, EmbeddingModelType};

        let preset = |name: &str| EmbeddingConfig {
            model: EmbeddingModelType::Preset { name: name.to_string() },
            ..Default::default()
        };
        let custom = EmbeddingConfig {
            model: EmbeddingModelType::Custom {
                model_id: "org/model".to_string(),
                dimensions: 8,
                model_file: None,
                revision: None,
                pooling: None,
                additional_files: Vec::new(),
            },
            ..Default::default()
        };
        for (config, query, document) in [
            (preset("multilingual"), "query: x", "passage: x"),
            (preset("arctic-embed-m-v2.0"), "query: x", "x"),
            (custom, "x", "x"),
        ] {
            for (role, expected) in [
                (EmbedRole::Query, query),
                (EmbedRole::Document, document),
                (EmbedRole::Raw, "x"),
            ] {
                assert_eq!(
                    apply_role(&["x", ""], &config, role),
                    [expected, ""],
                    "{:?} {role:?}",
                    config.model
                );
            }
        }
    }

    #[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
    #[test]
    fn should_hand_the_model_the_input_of_the_requested_role() {
        let config = crate::core::config::EmbeddingConfig {
            model: crate::core::config::EmbeddingModelType::Preset {
                name: "multilingual".to_string(),
            },
            ..Default::default()
        };

        for (role, expected) in [
            (EmbedRole::Query, "query: x"),
            (EmbedRole::Document, "passage: x"),
            (EmbedRole::Raw, "x"),
        ] {
            let mut seen = Vec::new();
            let vectors = embed_in_role(&["x".to_string()], &config, role, |inputs| {
                seen.extend(inputs.iter().map(ToString::to_string));
                Ok(vec![vec![1.0]])
            })
            .expect("the recording closure succeeds");

            assert_eq!(seen, [expected], "{role:?}");
            assert_eq!(vectors, [vec![1.0]], "{role:?}");
        }
    }

    #[cfg(feature = "embeddings")]
    #[test]
    fn should_load_a_custom_model_from_its_model_file() {
        for (model_file, expected) in [
            (None, "onnx/model.onnx"),
            (Some("onnx/model_int8.onnx"), "onnx/model_int8.onnx"),
        ] {
            let (repo, resolved, additional_files, _) =
                resolve_model_info(&crate::core::config::EmbeddingModelType::Custom {
                    model_id: "org/model".to_string(),
                    dimensions: 384,
                    model_file: model_file.map(str::to_string),
                    revision: None,
                    pooling: None,
                    additional_files: Vec::new(),
                })
                .expect("a custom model resolves");
            assert_eq!((repo.as_str(), resolved.as_str()), ("org/model", expected));
            assert_eq!(additional_files, Vec::<String>::new());
        }
    }

    #[cfg(feature = "embeddings")]
    #[test]
    fn a_custom_model_takes_its_pooling_and_additional_files() {
        let custom = |pooling: Option<&str>| crate::core::config::EmbeddingModelType::Custom {
            model_id: "org/model".to_string(),
            dimensions: 384,
            model_file: None,
            revision: None,
            pooling: pooling.map(str::to_string),
            additional_files: vec!["onnx/model.onnx_data".to_string()],
        };

        for (name, expected) in [
            (None, engine::Pooling::Mean),
            (Some("mean"), engine::Pooling::Mean),
            (Some("cls"), engine::Pooling::Cls),
            (Some("last"), engine::Pooling::Last),
        ] {
            let (_, _, additional_files, pooling) = resolve_model_info(&custom(name)).expect("a custom model resolves");
            assert_eq!(pooling, expected, "{name:?}");
            assert_eq!(additional_files, ["onnx/model.onnx_data"]);
        }

        let error = resolve_model_info(&custom(Some("max"))).expect_err("an unknown pooling");
        assert!(matches!(error, crate::XbergError::Validation { .. }), "{error}");
    }

    #[cfg(feature = "embeddings")]
    #[test]
    fn a_custom_model_must_return_the_declared_dimensions() {
        use crate::inference::ort::onnx::test_models::{constant_outputs_model, session, word_tokenizer};

        let name = "a_custom_model_must_return_the_declared_dimensions";
        let model = constant_outputs_model(&[("last_hidden_state", &[1, 3, 2], &[1.0; 6])]);
        let Some(session) = session(name, &model) else {
            return;
        };
        let engine = LocalEngine::Onnx(Arc::new(EmbeddingEngine::pooled(
            word_tokenizer(),
            crate::inference::ort::onnx::SessionPool::new(vec![session]),
            engine::Pooling::Mean,
            false,
        )));
        let embed = |dimensions| {
            let config = crate::core::config::EmbeddingConfig {
                model: crate::core::config::EmbeddingModelType::Custom {
                    model_id: "org/model".to_string(),
                    dimensions,
                    model_file: None,
                    revision: None,
                    pooling: None,
                    additional_files: Vec::new(),
                },
                ..Default::default()
            };
            embed_local(&engine, &["hello"], &config, &Deadline::start(0))
        };

        assert_eq!(embed(2).expect("the declared size")[0].len(), 2);
        let error = embed(4).expect_err("the model returns two values");
        assert!(error.to_string().contains("expected 4"), "{error}");
    }

    #[cfg(feature = "embeddings")]
    #[test]
    fn preset_manifest_pins_only_the_owned_repository() {
        assert_eq!(FAMILY.pinned_source("org/custom", None).unwrap(), (None, None));
        assert_eq!(
            FAMILY.pinned_source("org/custom", Some("v2")).unwrap(),
            (Some("v2"), None)
        );
        assert_eq!(
            FAMILY
                .pinned_source("xberg-io/embedding-models", Some(EMBEDDING_MODEL_REVISION))
                .unwrap(),
            (Some(EMBEDDING_MODEL_REVISION), Some(EMBEDDING_SHA256_MANIFEST))
        );
        assert!(matches!(
            FAMILY.pinned_source("xberg-io/embedding-models", Some("main")),
            Err(crate::XbergError::Validation { .. })
        ));
        assert_eq!(
            FAMILY.pinned_source("xberg-io/embedding-models", None).unwrap(),
            (Some(EMBEDDING_MODEL_REVISION), Some(EMBEDDING_SHA256_MANIFEST))
        );
        for preset in EMBEDDING_PRESETS.iter() {
            assert_eq!(
                FAMILY.pinned_source(&preset.model_repo, None).unwrap().1,
                Some(EMBEDDING_SHA256_MANIFEST),
                "{}",
                preset.name
            );
        }
    }

    #[cfg(feature = "embeddings")]
    const ABSENT_MODEL_CHILD_CASE: &str = "XBERG_ABSENT_EMBEDDING_MODEL_CHILD_CASE";

    #[cfg(feature = "embeddings")]
    #[test]
    fn should_report_a_warm_up_model_that_cannot_be_fetched_as_a_missing_dependency() {
        let cache = tempfile::tempdir().expect("tempdir");
        let module = module_path!().strip_prefix("xberg::").expect("crate module prefix");
        let test = format!("{module}::absent_model_child");
        crate::utils::test_support::run_child_test(&test, ABSENT_MODEL_CHILD_CASE, cache.path(), |command| {
            command
                .env("HF_HUB_OFFLINE", "1")
                .env("HF_HUB_CACHE", cache.path())
                .env_remove("XBERG_MODEL_PATH");
        });
    }

    #[cfg(feature = "embeddings")]
    #[test]
    #[ignore = "run in an isolated subprocess"]
    fn absent_model_child() {
        let Some(cache) = crate::utils::test_support::child_test_root(ABSENT_MODEL_CHILD_CASE) else {
            return;
        };
        let config = crate::core::config::EmbeddingConfig {
            model: crate::core::config::EmbeddingModelType::Preset {
                name: "balanced".to_string(),
            },
            cache_dir: Some(cache),
            ..Default::default()
        };

        let error = warm_embedding_config(&config).expect_err("the model is not cached");

        assert!(matches!(error, crate::XbergError::MissingDependency(_)), "{error:?}");
        assert!(
            error.to_string().starts_with("Missing dependency: Failed to resolve "),
            "{error}"
        );
    }

    #[cfg(feature = "embeddings")]
    #[test]
    fn engine_max_sequence_length_honours_config_and_defaults() {
        let mut config = crate::core::config::EmbeddingConfig::default();
        assert_eq!(
            engine_max_sequence_length(&config),
            DEFAULT_EMBEDDING_MAX_SEQUENCE_LENGTH
        );
        config.max_sequence_length = Some(256);
        assert_eq!(engine_max_sequence_length(&config), 256);
    }

    #[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
    #[test]
    fn warmable_backend_follows_the_preset_backend_and_rejects_hosted_models() {
        use crate::core::config::{EmbeddingConfig, EmbeddingModelType};
        let preset = |name: &str| EmbeddingConfig {
            model: EmbeddingModelType::Preset { name: name.to_string() },
            ..Default::default()
        };
        assert_eq!(warmable_backend(&preset("balanced")).unwrap(), EmbeddingBackend::Onnx);
        assert_eq!(
            warmable_backend(&preset("lightweight")).unwrap(),
            EmbeddingBackend::Static
        );
        assert!(warmable_backend(&preset("no-such-preset")).is_err());
        let plugin = EmbeddingConfig {
            model: EmbeddingModelType::Plugin { name: "p".to_string() },
            ..Default::default()
        };
        assert!(
            warmable_backend(&plugin)
                .unwrap_err()
                .to_string()
                .contains("not hosted")
        );
    }

    /// Fail-closed guarantee: every hosted preset's weight file (and any external-data
    /// sibling) must be pinned in `presets.sha256sum`, so `download_model_files` can
    /// verify it. Guards against a preset being added without a matching manifest entry.
    #[test]
    fn every_preset_file_is_pinned_in_manifest() {
        let manifest = crate::models::download::parse_sha256_manifest(EMBEDDING_SHA256_MANIFEST).unwrap();
        let pinned: std::collections::HashSet<&str> = manifest.iter().map(|(p, _)| p.as_str()).collect();
        for preset in EMBEDDING_PRESETS.iter() {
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
    fn test_get_preset() {
        assert!(get_preset("balanced").is_some());
        assert!(get_preset("fast").is_some());
        assert!(get_preset("quality").is_some());
        assert!(get_preset("multilingual").is_some());
        assert!(get_preset("gte-modernbert-base").is_some());
        assert!(get_preset("lightweight").is_some());
        assert!(get_preset("nonexistent").is_none());
    }

    #[test]
    fn test_list_presets() {
        let presets = list_presets();
        assert_eq!(presets.len(), 8, "expected exactly 8 presets, got: {presets:?}");
        assert!(presets.iter().any(|n| n == "fast"));
        assert!(presets.iter().any(|n| n == "balanced"));
        assert!(presets.iter().any(|n| n == "quality"));
        assert!(presets.iter().any(|n| n == "multilingual"));
        assert!(presets.iter().any(|n| n == "gte-modernbert-base"));
        assert!(presets.iter().any(|n| n == "lightweight"));
        assert!(presets.iter().any(|n| n == "arctic-embed-m-v2.0"));
        assert!(presets.iter().any(|n| n == "qwen3-embedding-0.6b"));
    }

    #[cfg(feature = "embeddings")]
    #[test]
    fn e5_preset_prefixes_queries_and_documents() {
        let preset = get_preset("multilingual").expect("multilingual preset must exist");
        assert_eq!(preset.query_prefix.as_deref(), Some("query: "));
        assert_eq!(preset.document_prefix.as_deref(), Some("passage: "));
        assert_eq!(get_preset("balanced").unwrap().document_prefix, None);
    }

    #[cfg(feature = "embeddings")]
    #[test]
    fn apply_role_copies_no_text_that_takes_no_prefix() {
        let config = crate::core::config::EmbeddingConfig::default();
        let out = apply_role(&["alpha"], &config, EmbedRole::Document);
        assert!(matches!(out[..], [std::borrow::Cow::Borrowed("alpha")]), "{out:?}");
    }

    #[cfg(feature = "embeddings")]
    #[test]
    fn only_the_quantized_fast_preset_is_dynamic_quantized() {
        let fast = get_preset("fast").unwrap();
        assert!(fast.dynamic_quantized);
        assert!(is_dynamic_quantized(&fast.model_repo, &fast.model_file));
        assert!(!is_dynamic_quantized(&fast.model_repo, "bge-base-en-v1.5/model.onnx"));
        assert!(!is_dynamic_quantized("custom/repo", &fast.model_file));
        let others = EMBEDDING_PRESETS
            .iter()
            .filter(|p| p.name != "fast" && p.dynamic_quantized);
        assert_eq!(others.count(), 0);
    }

    #[test]
    fn asymmetric_presets_carry_query_prefix_and_external_data() {
        let arctic = get_preset("arctic-embed-m-v2.0").expect("arctic preset must exist");
        assert_eq!(arctic.query_prefix.as_deref(), Some("query: "));
        assert_eq!(arctic.pooling, "cls");
        assert_eq!(arctic.dimensions, 768);
        assert_eq!(
            arctic.additional_files,
            vec!["arctic-embed-m-v2.0/model.onnx.data".to_string()]
        );

        let qwen3 = get_preset("qwen3-embedding-0.6b").expect("qwen3-embedding preset must exist");
        assert_eq!(qwen3.query_prefix, None);
        assert_eq!(qwen3.pooling, "last");
        assert_eq!(qwen3.dimensions, 1024);
        assert_eq!(
            qwen3.additional_files,
            vec!["qwen3-embedding-0.6b/model.onnx.data".to_string()]
        );
    }

    #[test]
    fn lightweight_preset_uses_static_backend() {
        let preset = get_preset("lightweight").expect("lightweight preset must exist");
        assert_eq!(preset.backend, EmbeddingBackend::Static);
        assert_eq!(preset.dimensions, 256);
        assert_eq!(preset.model_repo, "xberg-io/embedding-models");
    }

    #[test]
    fn every_onnx_preset_defaults_to_onnx_backend() {
        for preset in EMBEDDING_PRESETS.iter().filter(|p| p.name != "lightweight") {
            assert_eq!(
                preset.backend,
                EmbeddingBackend::Onnx,
                "preset '{}' should default to the Onnx backend",
                preset.name
            );
        }
    }

    #[test]
    fn embedding_backend_deserializes_missing_field_as_onnx() {
        // deserialize, defaulting to Onnx via #[serde(default)].
        let json = r#"{
            "name": "custom",
            "chunk_size": 512,
            "overlap": 50,
            "model_repo": "org/repo",
            "pooling": "mean",
            "model_file": "model.onnx",
            "dimensions": 384,
            "description": "test"
        }"#;
        let preset: EmbeddingPreset = serde_json::from_str(json).expect("should deserialize without backend field");
        assert_eq!(preset.backend, EmbeddingBackend::Onnx);
    }

    #[test]
    fn test_preset_dimensions() {
        let balanced = get_preset("balanced").unwrap();
        assert_eq!(balanced.dimensions, 768);

        let fast = get_preset("fast").unwrap();
        assert_eq!(fast.dimensions, 384);

        let quality = get_preset("quality").unwrap();
        assert_eq!(quality.dimensions, 1024);
    }

    #[test]
    fn test_preset_chunk_sizes() {
        let fast = get_preset("fast").unwrap();
        assert_eq!(fast.chunk_size, 512);
        assert_eq!(fast.overlap, 50);

        let quality = get_preset("quality").unwrap();
        assert_eq!(quality.chunk_size, 2000);
        assert_eq!(quality.overlap, 200);
    }

    #[test]
    fn test_preset_model_repos() {
        let fast = get_preset("fast").unwrap();
        assert_eq!(fast.model_repo, "xberg-io/embedding-models");
        assert_eq!(fast.pooling, "mean");
        assert_eq!(fast.model_file, "all-MiniLM-L6-v2/model_quantized.onnx");

        let balanced = get_preset("balanced").unwrap();
        assert_eq!(balanced.model_repo, "xberg-io/embedding-models");
        assert_eq!(balanced.pooling, "cls");
    }

    #[test]
    fn test_embed_texts_rejects_empty_string() {
        let config = crate::core::config::EmbeddingConfig::default();
        let texts = ["valid", ""].map(String::from);
        let err = embed_texts(&texts, &config, EmbedRole::Raw).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("position 2"),
            "Error should identify the empty text position, got: {msg}"
        );
        assert!(msg.contains("empty"), "Error should mention empty text, got: {msg}");
    }

    #[test]
    fn test_embed_texts_empty_list_returns_empty() {
        let config = crate::core::config::EmbeddingConfig::default();
        let texts: Vec<String> = vec![];
        let result = embed_texts(&texts, &config, EmbedRole::Raw).unwrap();
        assert!(result.is_empty());
    }

    #[test]
    fn test_embed_texts_rejects_first_empty_string() {
        let config = crate::core::config::EmbeddingConfig::default();
        let texts = [""].map(String::from);
        let err = embed_texts(&texts, &config, EmbedRole::Raw).unwrap_err();
        assert!(err.to_string().contains("position 1"));
    }

    /// Regression test for #713: embed_texts called from inside a tokio runtime
    /// (e.g. server mode) must not panic with "cannot block inside runtime".
    /// The LLM path will fail with MissingDependency or a connection error,
    /// but it must NOT panic.
    #[cfg(all(feature = "liter-llm", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn test_embed_texts_llm_inside_runtime_does_not_panic() {
        let config = crate::core::config::EmbeddingConfig {
            model: crate::core::config::EmbeddingModelType::Llm {
                llm: Box::new(crate::core::config::LlmConfig {
                    model: "openai/text-embedding-3-small".to_string(),
                    api_key: Some("invalid-key-for-test".to_string()),
                    ..Default::default()
                }),
            },
            ..Default::default()
        };
        let result =
            tokio::task::spawn_blocking(move || embed_texts(&["test text"].map(String::from), &config, EmbedRole::Raw))
                .await;
        assert!(result.is_ok(), "spawn_blocking should not panic");
        assert!(result.unwrap().is_err(), "Expected auth error, not success");
    }

    /// Regression test for #683: GraphOptimizationLevel::Level3 maps to
    /// ORT_ENABLE_LAYOUT (3), only valid in ORT >= 1.21. The correct variant
    /// for "all optimisations" is ::All (ORT_ENABLE_ALL = 99), valid across
    /// every ORT 1.x release.
    #[cfg(feature = "embeddings")]
    #[test]
    fn test_ort_optimization_level_all_not_level3() {
        use ort::session::builder::GraphOptimizationLevel;
        let all_repr = format!("{:?}", GraphOptimizationLevel::All);
        let level3_repr = format!("{:?}", GraphOptimizationLevel::Level3);
        assert_eq!(all_repr, "All");
        assert_ne!(level3_repr, "All", "Level3 must not be the same variant as All");
    }

    // uses `#[tokio::test]` throughout. A `static-embeddings`-only build (no
    #[cfg(feature = "tokio-runtime")]
    mod plugin_dispatch {
        use crate::core::config::EmbedRole;
        use crate::plugins::embedding::{register_embedding_backend, unregister_embedding_backend};
        use crate::plugins::{EmbeddingBackend, Plugin};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicU64, Ordering};

        fn unique_name(suffix: &str) -> String {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::SeqCst);
            format!("dispatch-{suffix}-{id}")
        }

        /// Backend whose `embed` response shape is fully parameterised so tests
        /// can exercise the validation paths (length mismatch, dim mismatch).
        struct ConfigurableBackend {
            name: String,
            reported_dimensions: usize,
            vector_dimensions: usize,
            response_count: Option<usize>,
            panic_on_embed: bool,
            fill_value: f32,
        }

        impl Plugin for ConfigurableBackend {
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

        #[async_trait::async_trait]
        impl EmbeddingBackend for ConfigurableBackend {
            fn dimensions(&self) -> usize {
                self.reported_dimensions
            }

            async fn embed(&self, texts: Vec<String>) -> crate::Result<Vec<Vec<f32>>> {
                if self.panic_on_embed {
                    return Err(crate::XbergError::Plugin {
                        message: "simulated backend failure".to_string(),
                        plugin_name: self.name.clone(),
                    });
                }
                let count = self.response_count.unwrap_or(texts.len());
                Ok((0..count)
                    .map(|_| vec![self.fill_value; self.vector_dimensions])
                    .collect())
            }
        }

        fn config_for(name: &str, normalize: bool) -> crate::core::config::EmbeddingConfig {
            crate::core::config::EmbeddingConfig {
                model: crate::core::config::EmbeddingModelType::Plugin { name: name.to_string() },
                normalize,
                ..Default::default()
            }
        }

        #[test]
        fn dimensions_shorten_the_backend_vectors() {
            let name = unique_name("dimensions");
            register_embedding_backend(Arc::new(ConfigurableBackend {
                name: name.clone(),
                reported_dimensions: 4,
                vector_dimensions: 4,
                response_count: None,
                panic_on_embed: false,
                fill_value: 0.25,
            }))
            .unwrap();
            let config = crate::core::config::EmbeddingConfig {
                dimensions: Some(2),
                ..config_for(&name, false)
            };

            let vectors = super::super::embed_texts(&["a"].map(String::from), &config, EmbedRole::Raw).unwrap();

            assert_eq!(vectors, vec![vec![0.25, 0.25]]);
            unregister_embedding_backend(&name).unwrap();
        }

        #[tokio::test]
        async fn dimensions_shorten_the_backend_vectors_of_an_async_call() {
            let name = unique_name("dimensions-async");
            register_embedding_backend(Arc::new(ConfigurableBackend {
                name: name.clone(),
                reported_dimensions: 4,
                vector_dimensions: 4,
                response_count: None,
                panic_on_embed: false,
                fill_value: 0.25,
            }))
            .unwrap();
            let config = crate::core::config::EmbeddingConfig {
                dimensions: Some(2),
                ..config_for(&name, false)
            };

            let vectors = super::super::embed_texts_async(vec!["a".to_string()], &config, EmbedRole::Raw)
                .await
                .unwrap();

            assert_eq!(vectors, vec![vec![0.25, 0.25]]);
            unregister_embedding_backend(&name).unwrap();
        }

        #[test]
        fn dispatches_to_registered_backend() {
            let name = unique_name("happy");
            register_embedding_backend(Arc::new(ConfigurableBackend {
                name: name.clone(),
                reported_dimensions: 4,
                vector_dimensions: 4,
                response_count: None,
                panic_on_embed: false,
                fill_value: 0.25,
            }))
            .unwrap();

            let vectors = super::super::embed_texts(
                &["a", "b", "c"].map(String::from),
                &config_for(&name, false),
                EmbedRole::Raw,
            )
            .unwrap();
            assert_eq!(vectors.len(), 3);
            assert!(vectors.iter().all(|v| v.len() == 4 && v[0] == 0.25));

            unregister_embedding_backend(&name).unwrap();
        }

        #[test]
        fn unknown_plugin_name_errors() {
            let config = config_for("never-registered-x", false);
            let err = super::super::embed_texts(&["a"].map(String::from), &config, EmbedRole::Raw).unwrap_err();
            assert!(matches!(err, crate::XbergError::Plugin { .. }));
        }

        /// Regression: the synchronous `embed_texts` must work when invoked from
        /// inside a multi-thread Tokio runtime (e.g. a server's `spawn_blocking`
        /// task). The previous implementation built a per-call current-thread
        /// runtime and dropped it inside the caller's blocking context, panicking
        /// with "Cannot drop a runtime in a context where blocking is not allowed".
        /// Routing through the shared, never-dropped global runtime removes that.
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn embed_texts_inside_multi_thread_runtime_does_not_panic() {
            let name = unique_name("rt-safe");
            register_embedding_backend(Arc::new(ConfigurableBackend {
                name: name.clone(),
                reported_dimensions: 4,
                vector_dimensions: 4,
                response_count: None,
                panic_on_embed: false,
                fill_value: 0.5,
            }))
            .unwrap();

            let cfg = config_for(&name, false);
            let vectors = tokio::task::spawn_blocking(move || {
                super::super::embed_texts(&["a", "b"].map(String::from), &cfg, EmbedRole::Raw)
            })
            .await
            .expect("spawn_blocking task must not panic")
            .expect("embedding must succeed");
            assert_eq!(vectors.len(), 2);
            assert!(vectors.iter().all(|v| v.len() == 4 && v[0] == 0.5));

            unregister_embedding_backend(&name).unwrap();
        }

        #[test]
        fn length_mismatch_surfaces_as_validation_error() {
            let name = unique_name("len-mismatch");
            register_embedding_backend(Arc::new(ConfigurableBackend {
                name: name.clone(),
                reported_dimensions: 3,
                vector_dimensions: 3,
                response_count: Some(2),
                panic_on_embed: false,
                fill_value: 0.0,
            }))
            .unwrap();

            let err = super::super::embed_texts(
                &["a", "b", "c"].map(String::from),
                &config_for(&name, false),
                EmbedRole::Raw,
            )
            .unwrap_err();
            let msg = err.to_string();
            assert!(
                matches!(err, crate::XbergError::Validation { .. }),
                "expected Validation error, got {err:?}"
            );
            assert!(msg.contains('2') && msg.contains('3'), "message: {msg}");

            unregister_embedding_backend(&name).unwrap();
        }

        #[test]
        fn dimension_mismatch_surfaces_as_validation_error() {
            let name = unique_name("dim-mismatch");
            register_embedding_backend(Arc::new(ConfigurableBackend {
                name: name.clone(),
                reported_dimensions: 4,
                vector_dimensions: 5,
                response_count: None,
                panic_on_embed: false,
                fill_value: 0.0,
            }))
            .unwrap();

            let err =
                super::super::embed_texts(&["a", "b"].map(String::from), &config_for(&name, false), EmbedRole::Raw)
                    .unwrap_err();
            assert!(matches!(err, crate::XbergError::Validation { .. }));
            let msg = err.to_string();
            assert!(msg.contains("index 0"), "message should cite bad index: {msg}");

            unregister_embedding_backend(&name).unwrap();
        }

        #[test]
        fn backend_error_surfaces_as_plugin_error() {
            let name = unique_name("err");
            register_embedding_backend(Arc::new(ConfigurableBackend {
                name: name.clone(),
                reported_dimensions: 3,
                vector_dimensions: 3,
                response_count: None,
                panic_on_embed: true,
                fill_value: 0.0,
            }))
            .unwrap();

            let err = super::super::embed_texts(&["a"].map(String::from), &config_for(&name, false), EmbedRole::Raw)
                .unwrap_err();
            assert!(matches!(err, crate::XbergError::Plugin { .. }));
            assert!(err.to_string().contains("simulated backend failure"));

            unregister_embedding_backend(&name).unwrap();
        }

        #[test]
        fn empty_texts_short_circuits_before_backend_call() {
            let config = config_for("never-looked-up", false);
            let texts: Vec<String> = vec![];
            let vectors = super::super::embed_texts(&texts, &config, EmbedRole::Raw).unwrap();
            assert!(vectors.is_empty());
        }

        #[test]
        fn concurrent_registration_stress() {
            use std::thread;
            let mut handles = Vec::new();
            let prefix = unique_name("stress");
            for t in 0..8 {
                let prefix = prefix.clone();
                handles.push(thread::spawn(move || {
                    for i in 0..10 {
                        let name = format!("{prefix}-t{t}-i{i}");
                        register_embedding_backend(Arc::new(ConfigurableBackend {
                            name: name.clone(),
                            reported_dimensions: 2,
                            vector_dimensions: 2,
                            response_count: None,
                            panic_on_embed: false,
                            fill_value: 0.5,
                        }))
                        .unwrap();
                    }
                }));
            }
            for h in handles {
                h.join().unwrap();
            }

            let list = crate::plugins::embedding::list_embedding_backends().unwrap();
            let registered = list.iter().filter(|n| n.starts_with(&prefix)).count();
            assert_eq!(registered, 80, "expected 80 registrations, got {registered}");

            let sample = format!("{prefix}-t0-i0");
            let vectors = super::super::embed_texts(
                &["probe"].map(String::from),
                &config_for(&sample, false),
                EmbedRole::Raw,
            )
            .unwrap();
            assert_eq!(vectors.len(), 1);

            for t in 0..8 {
                for i in 0..10 {
                    let name = format!("{prefix}-t{t}-i{i}");
                    let _ = crate::plugins::embedding::unregister_embedding_backend(&name);
                }
            }
        }

        /// Backend that sleeps longer than the configured timeout — exercises
        /// the tokio::time::timeout wrapper in the dispatch arm.
        struct SlowBackend {
            name: String,
            sleep_duration: std::time::Duration,
        }

        impl Plugin for SlowBackend {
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

        #[async_trait::async_trait]
        impl EmbeddingBackend for SlowBackend {
            fn dimensions(&self) -> usize {
                4
            }

            async fn embed(&self, texts: Vec<String>) -> crate::Result<Vec<Vec<f32>>> {
                tokio::time::sleep(self.sleep_duration).await;
                Ok(texts.iter().map(|_| vec![0.0; 4]).collect())
            }
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn timeout_fires_when_backend_exceeds_duration() {
            let name = unique_name("timeout");
            register_embedding_backend(Arc::new(SlowBackend {
                name: name.clone(),
                sleep_duration: std::time::Duration::from_secs(2),
            }))
            .unwrap();

            let config = crate::core::config::EmbeddingConfig {
                model: crate::core::config::EmbeddingModelType::Plugin { name: name.clone() },
                embed_timeout_secs: 1,
                ..Default::default()
            };

            let err = super::super::embed_texts(&["probe"].map(String::from), &config, EmbedRole::Raw)
                .expect_err("timeout should fire");
            assert!(
                matches!(err, crate::XbergError::Timeout { limit_ms: 1000, .. }),
                "expected Timeout error, got {err:?}"
            );
            assert!(err.is_retryable());

            unregister_embedding_backend(&name).unwrap();
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn timeout_fires_on_async_dispatch() {
            let name = unique_name("async-timeout");
            register_embedding_backend(Arc::new(SlowBackend {
                name: name.clone(),
                sleep_duration: std::time::Duration::from_secs(2),
            }))
            .unwrap();

            let config = crate::core::config::EmbeddingConfig {
                model: crate::core::config::EmbeddingModelType::Plugin { name: name.clone() },
                embed_timeout_secs: 1,
                ..Default::default()
            };

            let err = super::super::embed_texts_async(vec!["probe".to_string()], &config, EmbedRole::Raw)
                .await
                .expect_err("timeout should fire");
            assert!(
                matches!(err, crate::XbergError::Timeout { limit_ms: 1000, .. }),
                "expected Timeout error, got {err:?}"
            );
            assert!(err.is_retryable());

            unregister_embedding_backend(&name).unwrap();
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn async_dispatch_applies_normalization_when_enabled() {
            let name = unique_name("async-normalize");
            register_embedding_backend(Arc::new(ConfigurableBackend {
                name: name.clone(),
                reported_dimensions: 2,
                vector_dimensions: 2,
                response_count: None,
                panic_on_embed: false,
                fill_value: 3.0,
            }))
            .unwrap();

            let texts: Vec<String> = vec!["probe".to_string()];
            let vectors = super::super::embed_texts_async(texts, &config_for(&name, true), EmbedRole::Raw)
                .await
                .expect("async dispatch should succeed");
            let v = &vectors[0];
            let mag = (v[0] * v[0] + v[1] * v[1]).sqrt();
            assert!(
                (mag - 1.0).abs() < 1e-6,
                "expected unit-norm after normalize=true on async path; got mag={mag}"
            );

            unregister_embedding_backend(&name).unwrap();
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn async_dispatch_smoke_test() {
            let name = unique_name("async-path");
            register_embedding_backend(Arc::new(ConfigurableBackend {
                name: name.clone(),
                reported_dimensions: 3,
                vector_dimensions: 3,
                response_count: None,
                panic_on_embed: false,
                fill_value: 0.5,
            }))
            .unwrap();

            let config = config_for(&name, false);
            let texts: Vec<String> = vec!["x".to_string(), "y".to_string()];
            let vectors = super::super::embed_texts_async(texts, &config, EmbedRole::Raw)
                .await
                .expect("async dispatch should succeed");
            assert_eq!(vectors.len(), 2);
            assert!(vectors.iter().all(|v| v.len() == 3 && v[0] == 0.5));

            unregister_embedding_backend(&name).unwrap();
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn zero_max_duration_treated_as_disabled() {
            let name = unique_name("zero-timeout");
            register_embedding_backend(Arc::new(SlowBackend {
                name: name.clone(),
                sleep_duration: std::time::Duration::from_millis(50),
            }))
            .unwrap();

            let config = crate::core::config::EmbeddingConfig {
                model: crate::core::config::EmbeddingModelType::Plugin { name: name.clone() },
                embed_timeout_secs: 0,
                ..Default::default()
            };

            let result = super::super::embed_texts(&["probe"].map(String::from), &config, EmbedRole::Raw);
            assert!(result.is_ok(), "expected Ok with 0 treated as disabled; got {result:?}");

            unregister_embedding_backend(&name).unwrap();
        }

        #[test]
        fn normalization_applied_when_enabled() {
            let name = unique_name("normalize");
            register_embedding_backend(Arc::new(ConfigurableBackend {
                name: name.clone(),
                reported_dimensions: 2,
                vector_dimensions: 2,
                response_count: None,
                panic_on_embed: false,
                fill_value: 3.0,
            }))
            .unwrap();

            let vectors =
                super::super::embed_texts(&["a"].map(String::from), &config_for(&name, true), EmbedRole::Raw).unwrap();
            let v = &vectors[0];
            let mag = (v[0] * v[0] + v[1] * v[1]).sqrt();
            assert!(
                (mag - 1.0).abs() < 1e-6,
                "expected unit-norm after normalize=true, got mag={mag}"
            );

            unregister_embedding_backend(&name).unwrap();
        }
    }

    #[test]
    fn validate_shape_accepts_correct_response() {
        let embeddings = vec![vec![0.0; 4]; 3];
        super::validate_embedding_shape(&embeddings, 3, 4, "ok").unwrap();
    }

    #[test]
    fn validate_shape_rejects_count_mismatch() {
        let embeddings = vec![vec![0.0; 4]; 2];
        let err = super::validate_embedding_shape(&embeddings, 3, 4, "bad-count").unwrap_err();
        assert!(matches!(err, crate::XbergError::Validation { .. }));
    }

    #[test]
    fn validate_shape_rejects_dim_mismatch() {
        let embeddings = vec![vec![0.0; 4], vec![0.0; 3], vec![0.0; 4]];
        let err = super::validate_embedding_shape(&embeddings, 3, 4, "bad-dim").unwrap_err();
        assert!(matches!(err, crate::XbergError::Validation { .. }));
        assert!(err.to_string().contains("index 1"));
    }

    #[test]
    fn validate_shape_empty_expected_count_ok() {
        super::validate_embedding_shape(&[], 0, 4, "empty").unwrap();
    }

    #[cfg(feature = "embeddings")]
    fn chunks(count: usize) -> Vec<crate::types::Chunk> {
        (0..count)
            .map(|index| crate::types::Chunk {
                content: format!("chunk {index}"),
                chunk_type: crate::types::ChunkType::default(),
                embedding: None,
                sparse_embedding: None,
                late_interaction: None,
                metadata: crate::types::ChunkMetadata {
                    byte_start: 0,
                    byte_end: 0,
                    token_count: None,
                    chunk_index: index,
                    total_chunks: count,
                    first_page: None,
                    last_page: None,
                    heading_context: None,
                    heading_path: Vec::new(),
                    image_indices: Vec::new(),
                    node_ids: Vec::new(),
                    page_spans: Vec::new(),
                    classifications: Vec::new(),
                },
            })
            .collect()
    }

    #[cfg(feature = "embeddings")]
    #[test]
    fn a_stop_requested_between_windows_abandons_the_run_without_a_partial_list() {
        let chunks = chunks(7);
        let windows = std::cell::Cell::new(0);
        let asked = std::cell::Cell::new(0);
        let stop = || {
            asked.set(asked.get() + 1);
            asked.get() > 2
        };

        let texts: Vec<&str> = chunks.iter().map(|c| c.content.as_str()).collect();
        let outcome = crate::chunking::vectors::embed_in_windows(&texts, 3, false, &stop, &mut |texts| {
            windows.set(windows.get() + 1);
            Ok(vec![vec![1.0]; texts.len()])
        })
        .expect("the stub never fails");

        assert!(outcome.is_none(), "a stopped run returns no vectors at all");
        assert_eq!(windows.get(), 2, "the model ran for the two windows before the stop");
    }

    #[cfg(feature = "embeddings")]
    #[test]
    fn every_window_is_embedded_in_order_when_no_stop_is_requested() {
        let chunks = chunks(7);
        let mut sizes = Vec::new();

        let texts: Vec<&str> = chunks.iter().map(|c| c.content.as_str()).collect();
        let vectors = crate::chunking::vectors::embed_in_windows(&texts, 3, false, &|| false, &mut |texts| {
            sizes.push(texts.len());
            Ok(texts.iter().map(|text| vec![text.len() as f32]).collect())
        })
        .expect("the stub never fails")
        .expect("no stop was requested");

        assert_eq!(sizes, [3, 3, 1]);
        assert_eq!(vectors.len(), 7);
    }

    #[cfg(feature = "embeddings")]
    #[test]
    fn a_stopped_chunk_embedding_stage_attaches_nothing_and_never_loads_the_model() {
        let mut chunks = chunks(3);
        let config = crate::core::config::EmbeddingConfig {
            model: crate::core::config::EmbeddingModelType::Preset {
                name: "no-such-embedding-preset".to_string(),
            },
            ..crate::core::config::EmbeddingConfig::default()
        };

        let stopped = generate_embeddings_for_chunks(
            crate::plugins::set::default_plugin_set(),
            &mut chunks,
            &config,
            &|| true,
            &Default::default(),
        );
        assert!(matches!(stopped, Ok(false)), "got {stopped:?}");
        assert!(chunks.iter().all(|chunk| chunk.embedding.is_none()));

        let unstopped = generate_embeddings_for_chunks(
            crate::plugins::set::default_plugin_set(),
            &mut chunks,
            &config,
            &|| false,
            &Default::default(),
        );
        assert!(
            unstopped.is_err(),
            "without a stop the unknown preset is reached and fails"
        );
    }

    #[cfg(feature = "static-embeddings")]
    fn fixture_static_engine() -> static_engine::StaticEmbeddingEngine {
        let (tokenizer, model, config) = static_engine::tests::build_fixture_bytes();
        static_engine::StaticEmbeddingEngine::from_bytes(&tokenizer, &model, &config).expect("fixture engine")
    }

    #[cfg(feature = "static-embeddings")]
    #[test]
    fn an_expired_deadline_stops_a_static_model_before_its_next_batch() {
        let error = embed_texts_static(
            &fixture_static_engine(),
            &["hello"],
            &crate::core::config::EmbeddingConfig::default(),
            &Deadline::expired(),
        )
        .expect_err("deadline");

        assert!(
            matches!(error, crate::XbergError::Timeout { limit_ms: 1000, .. }),
            "{error:?}"
        );
    }

    /// No texts means no batch, which leaves only the check after the last one.
    #[cfg(feature = "static-embeddings")]
    #[test]
    fn a_static_result_that_finishes_past_the_deadline_is_a_timeout() {
        let engine = LocalEngine::Static {
            preset_name: "fixture".to_string(),
            dimensions: 3,
            engine: std::sync::Arc::new(fixture_static_engine()),
        };
        let no_texts: [&str; 0] = [];

        let error = embed_local(
            &engine,
            &no_texts,
            &crate::core::config::EmbeddingConfig::default(),
            &Deadline::expired(),
        )
        .expect_err("deadline");

        assert!(
            matches!(error, crate::XbergError::Timeout { limit_ms: 1000, .. }),
            "{error:?}"
        );
    }

    #[cfg(feature = "static-embeddings")]
    #[test]
    fn dimensions_shorten_the_vectors_of_a_local_model() {
        let engine = LocalEngine::Static {
            preset_name: "fixture".to_string(),
            dimensions: 3,
            engine: std::sync::Arc::new(fixture_static_engine()),
        };
        let embed = |dimensions| {
            let config = crate::core::config::EmbeddingConfig {
                normalize: false,
                dimensions,
                ..Default::default()
            };
            embed_local(&engine, &["hello"], &config, &Deadline::start(0)).expect("fixture embeds")
        };
        let full = embed(None);
        assert_eq!(full[0].len(), 3);

        assert_eq!(embed(Some(2)), vec![full[0][..2].to_vec()]);
    }

    #[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
    #[test]
    fn dimensions_cut_the_vector_and_normalize_it_only_when_asked() {
        for (normalize, expected) in [(true, vec![0.6_f32, 0.8]), (false, vec![3.0, 4.0])] {
            let config = crate::core::config::EmbeddingConfig {
                normalize,
                dimensions: Some(2),
                ..Default::default()
            };
            let mut embeddings = vec![vec![3.0, 4.0, 12.0]];

            fit_dimensions(&mut embeddings, &config).expect("shorter than the model output");

            assert_eq!(embeddings, vec![expected]);
        }
    }

    #[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
    #[test]
    fn dimensions_above_the_model_output_are_rejected() {
        let config = crate::core::config::EmbeddingConfig {
            dimensions: Some(4),
            ..Default::default()
        };

        let error = fit_dimensions(&mut [vec![1.0, 0.0, 0.0]], &config).expect_err("longer than the model output");

        assert_eq!(
            error.to_string(),
            "Validation error: dimensions is 4, but the model returns vectors of 3 values"
        );
    }

    #[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
    #[test]
    fn embed_texts_rejects_zero_dimensions() {
        let config = crate::core::config::EmbeddingConfig {
            dimensions: Some(0),
            ..Default::default()
        };

        let error = embed_texts(&["text"].map(String::from), &config, EmbedRole::Raw).expect_err("zero dimensions");

        assert_eq!(
            error.to_string(),
            "Validation error: dimensions must be greater than zero"
        );
    }

    #[cfg(feature = "chunking")]
    #[test]
    fn extraction_validation_rejects_zero_dimensions() {
        let config = crate::core::config::ExtractionConfig {
            chunking: Some(crate::core::config::ChunkingConfig {
                embedding: Some(crate::core::config::EmbeddingConfig {
                    dimensions: Some(0),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        };

        let error = config.validate().expect_err("zero dimensions");

        assert!(error.to_string().contains("chunking.embedding.dimensions"), "{error}");
    }

    #[test]
    fn an_unset_dimensions_is_not_serialized() {
        let value = serde_json::to_value(crate::core::config::EmbeddingConfig::default()).expect("serializes");

        assert!(value.get("dimensions").is_none(), "{value}");
    }

    #[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
    fn over_limit_config() -> crate::core::config::EmbeddingConfig {
        crate::core::config::EmbeddingConfig {
            model: crate::core::config::EmbeddingModelType::Plugin {
                name: "unregistered".to_string(),
            },
            embed_timeout_secs: 604_801,
            ..Default::default()
        }
    }

    #[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
    #[test]
    fn embed_texts_rejects_a_time_limit_above_seven_days() {
        let error = embed_texts(&["text"].map(String::from), &over_limit_config(), EmbedRole::Raw)
            .expect_err("limit above seven days");

        assert_eq!(
            error.to_string(),
            "Validation error: embed_timeout_secs must be at most 604800 seconds (0 disables the limit), got 604801"
        );
    }

    #[cfg(all(
        feature = "tokio-runtime",
        any(feature = "embeddings", feature = "static-embeddings")
    ))]
    #[tokio::test]
    async fn embed_texts_async_rejects_a_time_limit_above_seven_days() {
        let error = embed_texts_async(vec!["text".to_string()], &over_limit_config(), EmbedRole::Raw)
            .await
            .expect_err("limit above seven days");

        assert_eq!(
            error.to_string(),
            "Validation error: embed_timeout_secs must be at most 604800 seconds (0 disables the limit), got 604801"
        );
    }

    #[cfg(all(
        feature = "liter-llm",
        feature = "tokio-runtime",
        any(feature = "embeddings", feature = "static-embeddings"),
        not(target_arch = "wasm32")
    ))]
    mod hosted {
        use super::super::*;
        use wiremock::matchers::{body_partial_json, method, path};
        use wiremock::{Mock, MockServer, Request, ResponseTemplate};

        /// The texts of an embedding request: `input` is one string or a list of strings.
        fn request_texts(request: &Request) -> Vec<String> {
            let body: serde_json::Value = request.body_json().expect("JSON request");
            match &body["input"] {
                serde_json::Value::String(text) => vec![text.clone()],
                input => serde_json::from_value(input.clone()).expect("a text or a list of texts"),
            }
        }

        /// Refuses more than two inputs. A text's vector and billed tokens are its last digit.
        fn two_input_provider(request: &Request) -> ResponseTemplate {
            let digits: Vec<u32> = request_texts(request)
                .iter()
                .map(|text| text.chars().last().and_then(|c| c.to_digit(10)).expect("a last digit"))
                .collect();
            if digits.len() > 2 {
                return ResponseTemplate::new(400);
            }
            let data: Vec<serde_json::Value> = digits
                .iter()
                .enumerate()
                .map(|(index, digit)| serde_json::json!({"object": "embedding", "index": index, "embedding": [digit]}))
                .collect();
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "object": "list", "model": "text-embedding-3-small", "data": data,
                "usage": {"prompt_tokens": digits[0], "total_tokens": digits[0]}
            }))
        }

        async fn hosted_config(requests: u64) -> (MockServer, crate::core::config::EmbeddingConfig) {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/embeddings"))
                .respond_with(two_input_provider)
                .expect(requests)
                .mount(&server)
                .await;
            let llm = crate::llm::usage::test_support::config_for(&server);
            let config = crate::core::config::EmbeddingConfig {
                model: crate::core::config::EmbeddingModelType::Llm { llm: Box::new(llm) },
                batch_size: 2,
                normalize: false,
                ..Default::default()
            };
            (server, config)
        }

        fn six_vectors() -> Vec<Vec<f32>> {
            (0..6u8).map(|digit| vec![f32::from(digit)]).collect()
        }

        #[tokio::test]
        async fn embedding_window_splits_a_standalone_hosted_request() {
            let (_server, config) = hosted_config(3).await;
            let texts: Vec<String> = (0..6).map(|index| format!("text {index}")).collect();

            let (vectors, usages) = embed_texts_async_with_usage(texts, &config, EmbedRole::Raw)
                .await
                .expect("three requests succeed");

            assert_eq!(vectors, six_vectors());
            let billed: Vec<Option<u64>> = usages.iter().map(|usage| usage.input_tokens).collect();
            assert_eq!(billed, [Some(0), Some(2), Some(4)]);
        }

        /// Takes any number of inputs. A text's vector is its last word, its billed tokens the
        /// input count.
        fn any_input_provider(request: &Request) -> ResponseTemplate {
            let inputs = request_texts(request);
            let data: Vec<serde_json::Value> = inputs
                .iter()
                .enumerate()
                .map(|(index, text)| {
                    let number: u8 = text.rsplit(' ').next().and_then(|n| n.parse().ok()).expect("a number");
                    serde_json::json!({"object": "embedding", "index": index, "embedding": [number]})
                })
                .collect();
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "object": "list", "model": "text-embedding-3-small", "data": data,
                "usage": {"prompt_tokens": inputs.len(), "total_tokens": inputs.len()}
            }))
        }

        #[tokio::test]
        async fn a_zero_batch_size_splits_a_hosted_request_at_the_default() {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/embeddings"))
                .respond_with(any_input_provider)
                .expect(2)
                .mount(&server)
                .await;
            let llm = crate::llm::usage::test_support::config_for(&server);
            let config = crate::core::config::EmbeddingConfig {
                model: crate::core::config::EmbeddingModelType::Llm { llm: Box::new(llm) },
                batch_size: 0,
                normalize: false,
                ..Default::default()
            };
            let texts: Vec<String> = (0..33).map(|index| format!("text {index}")).collect();

            let (vectors, usages) = embed_texts_async_with_usage(texts, &config, EmbedRole::Raw)
                .await
                .expect("two requests succeed");

            let expected: Vec<Vec<f32>> = (0..33u8).map(|number| vec![f32::from(number)]).collect();
            assert_eq!(vectors, expected);
            let billed: Vec<Option<u64>> = usages.iter().map(|usage| usage.input_tokens).collect();
            assert_eq!(billed, [Some(32), Some(1)]);
        }

        #[test]
        fn llm_usage_is_returned_by_the_synchronous_embedding_call() {
            let runtime = tokio::runtime::Runtime::new().expect("runtime");
            let (_server, config) = runtime.block_on(hosted_config(1));

            let (vectors, usages) =
                embed_texts_with_usage(&["text 3"], &config, EmbedRole::Raw).expect("one request succeeds");

            assert_eq!(vectors, vec![vec![3.0]]);
            assert_eq!(usages.len(), 1);
            assert_eq!(usages[0].source, "embeddings");
            assert_eq!(usages[0].total_tokens, Some(3));
        }

        /// A provider that answers after five seconds, against a one second limit.
        async fn slow_hosted_config() -> (MockServer, crate::core::config::EmbeddingConfig) {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/embeddings"))
                .respond_with(ResponseTemplate::new(200).set_delay(std::time::Duration::from_secs(5)))
                .mount(&server)
                .await;
            let llm = crate::llm::usage::test_support::config_for(&server);
            let config = crate::core::config::EmbeddingConfig {
                model: crate::core::config::EmbeddingModelType::Llm { llm: Box::new(llm) },
                embed_timeout_secs: 1,
                ..Default::default()
            };
            (server, config)
        }

        #[test]
        fn a_slow_hosted_model_meets_the_synchronous_embedding_deadline() {
            let runtime = tokio::runtime::Runtime::new().expect("runtime");
            let (_server, config) = runtime.block_on(slow_hosted_config());

            let error = embed_texts(&["text"].map(String::from), &config, EmbedRole::Raw).expect_err("deadline");

            assert!(
                matches!(error, crate::XbergError::Timeout { limit_ms: 1000, .. }),
                "{error:?}"
            );
        }

        #[tokio::test]
        async fn a_slow_hosted_model_meets_the_embedding_deadline() {
            let (_server, config) = slow_hosted_config().await;

            let error = embed_texts_async(vec!["text".to_string()], &config, EmbedRole::Raw)
                .await
                .expect_err("deadline");

            assert!(
                matches!(error, crate::XbergError::Timeout { limit_ms: 1000, .. }),
                "{error:?}"
            );
        }

        /// A provider that ignores the requested `dimensions` and returns three values.
        async fn oversized_hosted_config() -> (MockServer, crate::core::config::EmbeddingConfig) {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/embeddings"))
                .and(body_partial_json(serde_json::json!({"dimensions": 2})))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "object": "list", "model": "text-embedding-3-small",
                    "data": [{"object": "embedding", "index": 0, "embedding": [3.0, 4.0, 12.0]}],
                    "usage": {"prompt_tokens": 1, "total_tokens": 1}
                })))
                .expect(1)
                .mount(&server)
                .await;
            let llm = crate::llm::usage::test_support::config_for(&server);
            let config = crate::core::config::EmbeddingConfig {
                model: crate::core::config::EmbeddingModelType::Llm { llm: Box::new(llm) },
                dimensions: Some(2),
                normalize: true,
                ..Default::default()
            };
            (server, config)
        }

        /// `[0.6, 0.8]` after `f32` rounding of the two normalizations, before and after the cut.
        const CUT_AND_NORMALIZED: [f32; 2] = [0.599_999_96, 0.799_999_95];

        #[tokio::test]
        async fn a_long_hosted_vector_is_cut_and_normalized_again() {
            let (_server, config) = oversized_hosted_config().await;

            let vectors = embed_texts_async(vec!["text".to_string()], &config, EmbedRole::Raw)
                .await
                .expect("one request succeeds");

            assert_eq!(vectors, vec![CUT_AND_NORMALIZED.to_vec()]);
        }

        #[test]
        fn a_long_hosted_vector_is_cut_by_the_synchronous_call() {
            let runtime = tokio::runtime::Runtime::new().expect("runtime");
            let (_server, config) = runtime.block_on(oversized_hosted_config());

            let vectors =
                embed_texts(&["text"].map(String::from), &config, EmbedRole::Raw).expect("one request succeeds");

            assert_eq!(vectors, vec![CUT_AND_NORMALIZED.to_vec()]);
        }

        #[cfg(feature = "embeddings")]
        #[tokio::test(flavor = "multi_thread")]
        async fn embedding_window_splits_the_chunks_of_a_hosted_model() {
            let (_server, config) = hosted_config(3).await;
            let mut chunks = super::chunks(6);

            let finished = generate_embeddings_for_chunks(
                crate::plugins::set::default_plugin_set(),
                &mut chunks,
                &config,
                &|| false,
                &Default::default(),
            )
            .expect("three requests succeed");

            assert!(finished);
            let vectors: Vec<Vec<f32>> = chunks.into_iter().filter_map(|chunk| chunk.embedding).collect();
            assert_eq!(vectors, six_vectors());
        }
    }
}

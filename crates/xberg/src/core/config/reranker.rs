//! Reranker configuration types.
//!
//! Configuration for cross-encoder reranking, which scores `(query, document)` pairs
//! to reorder candidate documents by relevance. Three backend variants are supported:
//! local ONNX cross-encoder, provider-hosted via liter-llm, and an in-process plugin.
//!

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use super::llm::LlmConfig;

/// Configuration for the reranking pipeline.
///
/// Controls which model to use, how many results to return, and download/cache
/// behavior for local ONNX models.
///
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RerankerConfig {
    /// The reranker model to use (defaults to "balanced" preset if not specified).
    #[serde(default = "default_reranker_model", deserialize_with = "deserialize_null_model")]
    pub model: RerankerModelType,

    /// Return at most this many documents. `None` returns all.
    ///
    /// Applied after sorting by score, so the highest-scoring documents are kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_k: Option<usize>,

    /// Batch size for local ONNX cross-encoder inference.
    #[serde(default = "default_batch_size")]
    pub batch_size: usize,

    /// Show model download progress (local ONNX path only).
    ///
    /// When enabled, transfer progress for the model, tokenizer and config files is reported at
    /// `info` level on the `xberg::model_download` target while they download (#279). A warm
    /// Hugging Face cache transfers nothing and so reports nothing. Ignored by
    /// [`RerankerModelType::Llm`] and [`RerankerModelType::Plugin`], which download no model.
    #[serde(default)]
    pub show_download_progress: bool,

    /// Optional alternate Hugging Face cache root for model files.
    ///
    /// When unset, hf-hub follows the standard Hugging Face environment and
    /// platform cache conventions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_dir: Option<PathBuf>,

    /// Hardware acceleration for the reranker ONNX model.
    ///
    /// Controls which execution provider (CPU, CUDA, CoreML, TensorRT) is used for
    /// local inference. Defaults to `None` (auto-select per platform).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acceleration: Option<super::acceleration::AccelerationConfig>,

    /// Time limit in seconds for one rerank call, whichever model runs it.
    ///
    /// The clock starts once a local model is loaded, so downloading and loading it are not
    /// counted. It covers the wait for an inference slot and the inference, or the hosted request.
    /// Expiry returns [`crate::XbergError::Timeout`]. Local inference is checked between batches and cannot be
    /// interrupted: a synchronous call returns when the running batch ends, and an async call returns
    /// at the limit while that batch finishes in the background.
    /// An async call that queues for a slot behind a first call still loading its model does spend
    /// its own limit on that wait; warm the model first, or raise the limit, to avoid it.
    ///
    /// `0` disables the limit. The default is 60 seconds; raise it for many or long texts on a
    /// CPU. Not enforced on wasm32.
    #[serde(
        default = "default_rerank_timeout_secs",
        deserialize_with = "crate::core::config::timeout::null_as::<60, _>"
    )]
    pub rerank_timeout_secs: u64,
}

impl Default for RerankerConfig {
    fn default() -> Self {
        Self {
            model: default_reranker_model(),
            top_k: None,
            batch_size: 32,
            show_download_progress: false,
            cache_dir: None,
            acceleration: None,
            rerank_timeout_secs: default_rerank_timeout_secs(),
        }
    }
}

/// Selects how a local ONNX reranker's raw output tensor is turned into a score.
///
/// - [`RerankerHead::CrossEncoder`] — classic single-logit cross-encoder head:
///   the model emits `[batch, 1]` (or `[batch]`) logits; the caller applies
///   sigmoid to get a `[0, 1]` score. This is the original, unchanged path.
/// - [`RerankerHead::Qwen3Generative`] — Qwen3 generative-reranker head: the
///   model emits `[batch, seq, vocab]` logits; the score is `P("yes")` read
///   from the last token's logits over the "yes"/"no" vocabulary entries,
///   via a softmax over those two logits. Already a `[0, 1]` probability —
///   no sigmoid is applied.
///
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RerankerHead {
    /// Single-logit cross-encoder head (sigmoid applied by the caller).
    CrossEncoder,
    /// Qwen3 generative-reranker head (softmax over yes/no token logits).
    Qwen3Generative,
}

impl Default for RerankerHead {
    /// Returns [`RerankerHead::CrossEncoder`], the original scoring path.
    fn default() -> Self {
        Self::CrossEncoder
    }
}

/// Serialize the head as its serde `snake_case` tag.
///
/// The polyglot bindings represent this unit enum as a string when it appears
/// as a field of the tagged [`RerankerModelType::Custom`] variant; the generated
/// glue calls `.into()` to cross the FFI boundary, so both directions of the
/// `String` conversion must exist.
impl From<RerankerHead> for String {
    fn from(head: RerankerHead) -> Self {
        match head {
            RerankerHead::CrossEncoder => "cross_encoder".to_string(),
            RerankerHead::Qwen3Generative => "qwen3_generative".to_string(),
        }
    }
}

/// Parse the head from its serde `snake_case` tag.
///
/// Unknown values become [`RerankerHead::CrossEncoder`], so input boundaries
/// must use [`str::parse`] or [`TryFrom<&str>`]. Only the generated PHP glue,
/// which holds the head as a string, needs this infallible direction.
impl From<String> for RerankerHead {
    fn from(value: String) -> Self {
        Self::try_from(value.as_str()).unwrap_or_default()
    }
}

impl TryFrom<&str> for RerankerHead {
    type Error = crate::XbergError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        match value {
            "cross_encoder" => Ok(Self::CrossEncoder),
            "qwen3_generative" => Ok(Self::Qwen3Generative),
            _ => Err(crate::XbergError::validation(format!(
                "invalid RerankerHead value `{value}`; expected one of: cross_encoder, qwen3_generative"
            ))),
        }
    }
}

impl std::str::FromStr for RerankerHead {
    type Err = crate::XbergError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::try_from(value)
    }
}

/// Reranker model types supported by Xberg.
///
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum RerankerModelType {
    /// Use a preset cross-encoder model (recommended).
    Preset {
        /// Preset name (e.g. "balanced", "fast", "quality", "multilingual").
        name: String,
    },

    /// Use a custom ONNX cross-encoder from HuggingFace.
    Custom {
        /// HuggingFace model repository ID (e.g. "cross-encoder/ms-marco-MiniLM-L6-v2").
        model_id: String,
        /// Path to the ONNX file within the repo.
        ///
        /// Defaults to `"onnx/model.onnx"` when `None`. Override for repos that
        /// place the weight elsewhere (e.g. `"model.onnx"` for `rozgo/bge-reranker-v2-m3`,
        /// `"onnx/model_quantized.onnx"` for int8 variants).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model_file: Option<String>,
        /// Sibling files that must be downloaded alongside `model_file`.
        ///
        /// Empty for most repos. Set to e.g. `vec!["model.onnx.data".into()]` for
        /// `rozgo/bge-reranker-v2-m3`, which ships the weights in a co-located
        /// `model.onnx.data` blob.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        additional_files: Vec<String>,
        /// Maximum token sequence length for the tokenizer.
        ///
        /// Stored as `i64` for FFI compatibility across language bindings.
        /// Must be positive; a non-positive value is rejected with a validation error.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_length: Option<i64>,
        /// Scoring head for the ONNX model's output tensor.
        ///
        /// Defaults to [`RerankerHead::CrossEncoder`]. Set to
        /// [`RerankerHead::Qwen3Generative`] for Qwen3 generative-reranker
        /// checkpoints (e.g. `Qwen/Qwen3-Reranker-0.6B`).
        #[serde(default)]
        head: RerankerHead,
        /// Repository revision (branch, tag or commit) to fetch. `None` follows `main`. A preset
        /// repository is always read at its pinned revision, and naming another one is an error.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revision: Option<String>,
    },

    /// Provider-hosted reranker via liter-llm (e.g. Cohere, Jina, Voyage).
    ///
    /// The model in the nested `LlmConfig` must be a rerank-capable model ID
    /// (e.g. `"cohere/rerank-english-v3.0"`).
    Llm {
        /// LLM provider configuration specifying the model and API credentials.
        ///
        /// Boxed for the same reason as `EmbeddingModelType::Llm` -- kept in step so the two
        /// parallel enums present one shape to the generated bindings. ~keep
        llm: Box<LlmConfig>,
    },

    /// In-process reranker registered via the plugin system.
    ///
    /// The caller registers a [`crate::plugins::RerankerBackend`] once (e.g. a
    /// wrapper around a `sentence-transformers` cross-encoder or a provider client),
    /// then references it by name in config. Xberg calls back into the registered
    /// backend — no HuggingFace download, no ONNX Runtime requirement.
    ///
    /// When this variant is selected, only `rerank_timeout_secs` applies.
    /// Model-loading fields (`batch_size`, `cache_dir`, `show_download_progress`,
    /// `acceleration`) are ignored — the host owns the model lifecycle, so there is
    /// no download to report progress for.
    ///
    /// See [`crate::plugins::register_reranker_backend`].
    Plugin {
        /// Name the backend was registered under via `register_reranker_backend`.
        name: String,
    },
}

impl Default for RerankerModelType {
    /// Returns the "balanced" preset as the default model.
    fn default() -> Self {
        Self::Preset {
            name: "balanced".to_string(),
        }
    }
}

fn default_batch_size() -> usize {
    32
}

fn default_reranker_model() -> RerankerModelType {
    RerankerModelType::Preset {
        name: "balanced".to_string(),
    }
}

fn default_rerank_timeout_secs() -> u64 {
    60
}

/// `deserialize_with` companion for `RerankerModelType` fields that may be
/// explicitly `null` in polyglot binding payloads. Treats null as the configured
/// `default_reranker_model()` (the "balanced" preset) rather than the trait
/// `Default` impl.
fn deserialize_null_model<'de, D>(deserializer: D) -> Result<RerankerModelType, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let opt = Option::<RerankerModelType>::deserialize(deserializer)?;
    Ok(opt.unwrap_or_else(default_reranker_model))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_is_balanced_preset() {
        let config = RerankerConfig::default();
        assert!(matches!(
            config.model,
            RerankerModelType::Preset { ref name } if name == "balanced"
        ));
        assert_eq!(config.batch_size, 32);
        assert!(config.top_k.is_none());
        assert_eq!(config.rerank_timeout_secs, 60);
    }

    #[test]
    fn default_model_type_is_balanced() {
        let model = RerankerModelType::default();
        assert!(matches!(model, RerankerModelType::Preset { ref name } if name == "balanced"));
    }

    #[test]
    fn serde_roundtrip_preset() {
        let config = RerankerConfig {
            model: RerankerModelType::Preset {
                name: "fast".to_string(),
            },
            top_k: Some(5),
            ..Default::default()
        };
        let json = serde_json::to_string(&config).unwrap();
        let back: RerankerConfig = serde_json::from_str(&json).unwrap();
        assert!(matches!(back.model, RerankerModelType::Preset { ref name } if name == "fast"));
        assert_eq!(back.top_k, Some(5));
    }

    #[test]
    fn config_rejects_unknown_fields() {
        let json = r#"{"model":{"type":"preset","name":"balanced"},"batch_limit":16}"#;
        assert!(serde_json::from_str::<RerankerConfig>(json).is_err());
    }

    #[test]
    fn model_type_rejects_unknown_fields() {
        let json = r#"{"type":"preset","name":"balanced","extra_name":"other"}"#;
        assert!(serde_json::from_str::<RerankerModelType>(json).is_err());
    }

    #[test]
    fn serde_roundtrip_custom() {
        let config = RerankerConfig {
            model: RerankerModelType::Custom {
                model_id: "cross-encoder/ms-marco-MiniLM-L6-v2".to_string(),
                model_file: None,
                additional_files: Vec::new(),
                max_length: Some(512),
                head: RerankerHead::CrossEncoder,
                revision: None,
            },
            ..Default::default()
        };
        let json = serde_json::to_string(&config).unwrap();
        let back: RerankerConfig = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            back.model,
            RerankerModelType::Custom { ref model_id, .. } if model_id.contains("ms-marco")
        ));
    }

    #[test]
    fn a_custom_revision_round_trips_and_an_unset_one_is_not_serialized() {
        for json in [
            r#"{"type":"custom","model_id":"org/model"}"#,
            r#"{"type":"custom","model_id":"org/model","revision":"v2"}"#,
        ] {
            let model: RerankerModelType = serde_json::from_str(json).expect("deserializes");
            let value = serde_json::to_value(&model).expect("serializes");
            assert_eq!(
                value.get("revision"),
                serde_json::from_str::<serde_json::Value>(json).unwrap().get("revision")
            );
        }
    }

    #[test]
    fn reranker_head_defaults_to_cross_encoder() {
        assert_eq!(RerankerHead::default(), RerankerHead::CrossEncoder);
    }

    #[test]
    fn reranker_head_serde_roundtrip() {
        for head in [RerankerHead::CrossEncoder, RerankerHead::Qwen3Generative] {
            let json = serde_json::to_string(&head).unwrap();
            let back: RerankerHead = serde_json::from_str(&json).unwrap();
            assert_eq!(back, head);
        }
        assert_eq!(
            serde_json::to_string(&RerankerHead::CrossEncoder).unwrap(),
            "\"cross_encoder\""
        );
        assert_eq!(
            serde_json::to_string(&RerankerHead::Qwen3Generative).unwrap(),
            "\"qwen3_generative\""
        );
    }

    #[test]
    fn reranker_head_parsing_accepts_every_wire_value() {
        assert_eq!(
            "cross_encoder"
                .parse::<RerankerHead>()
                .expect("the cross-encoder head must parse"),
            RerankerHead::CrossEncoder
        );
        assert_eq!(
            "qwen3_generative"
                .parse::<RerankerHead>()
                .expect("the Qwen3 head must parse"),
            RerankerHead::Qwen3Generative
        );
    }

    #[test]
    fn reranker_head_parsing_rejects_unknown_values() {
        let error = "classification"
            .parse::<RerankerHead>()
            .expect_err("unknown heads must be rejected");

        assert_eq!(
            error.to_string(),
            concat!(
                "Validation error: invalid RerankerHead value `classification`; ",
                "expected one of: cross_encoder, qwen3_generative"
            )
        );
    }

    #[test]
    fn should_parse_a_reranker_head_as_serde_does() {
        for (name, expected) in [
            ("cross_encoder", Some(RerankerHead::CrossEncoder)),
            ("qwen3_generative", Some(RerankerHead::Qwen3Generative)),
            ("unknown", None),
        ] {
            let parsed = name.parse::<RerankerHead>().ok();
            let deserialized = serde_json::from_value::<RerankerHead>(serde_json::Value::String(name.to_string())).ok();

            assert_eq!(parsed, expected, "parse of `{name}`");
            assert_eq!(deserialized, expected, "serde of `{name}`");
        }
    }

    #[test]
    fn reranker_head_converts_from_the_string_held_by_generated_glue() {
        assert_eq!(
            RerankerHead::from("qwen3_generative".to_string()),
            RerankerHead::Qwen3Generative
        );
        assert_eq!(
            RerankerHead::from("classification".to_string()),
            RerankerHead::CrossEncoder
        );
    }

    #[test]
    fn custom_model_deserialization_rejects_unknown_head() {
        let error = serde_json::from_str::<RerankerModelType>(
            r#"{"type":"custom","model_id":"example/model","head":"classification"}"#,
        )
        .expect_err("unknown heads must not cross the JSON configuration boundary");

        assert!(error.to_string().contains("unknown variant `classification`"));
    }

    #[test]
    fn custom_model_type_head_defaults_when_absent_from_json() {
        let json = r#"{"type": "custom", "model_id": "cross-encoder/ms-marco-MiniLM-L6-v2"}"#;
        let model: RerankerModelType = serde_json::from_str(json).unwrap();
        assert!(matches!(
            model,
            RerankerModelType::Custom {
                head: RerankerHead::CrossEncoder,
                ..
            }
        ));
    }

    #[test]
    fn null_model_field_deserializes_to_balanced() {
        let json = r#"{"model": null}"#;
        let config: RerankerConfig = serde_json::from_str(json).unwrap();
        assert!(matches!(config.model, RerankerModelType::Preset { ref name } if name == "balanced"));
    }
}

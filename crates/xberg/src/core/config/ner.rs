//! NER (named-entity recognition) configuration.
//!
//! When `ExtractionConfig::ner` is `Some`, the NER post-processor runs after
//! extraction and populates [`ExtractedDocument::entities`](crate::types::ExtractedDocument::entities).

use crate::types::entity::EntityCategory;
use serde::{Deserialize, Serialize};

/// Configuration for the NER post-processor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "alef-meta", alef(since = "1.0.0"))]
#[derive(Default)]
pub struct NerConfig {
    /// Backend that runs the entity detection.
    #[serde(default)]
    pub backend: NerBackendKind,
    /// Entity categories to detect. Defaults to a sensible PERSON/ORG/LOCATION/EMAIL set
    /// when empty.
    #[serde(default)]
    pub categories: Vec<EntityCategory>,
    /// Override the default model — only used by [`NerBackendKind::Onnx`].
    /// `None` lets the backend pick its pinned default xberg GLiNER model alias.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Optional LLM configuration — only used by [`NerBackendKind::Llm`]. Token usage
    /// for LLM backends is recorded in `ExtractedDocument::llm_usage`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub llm: Option<super::llm::LlmConfig>,
    /// Arbitrary user-supplied entity labels for zero-shot detection.
    ///
    /// `xberg-gliner` natively supports zero-shot inference over caller-supplied
    /// labels. The LLM backend also honours these
    /// labels by including them in the structured-output schema. Custom labels
    /// surface as [`EntityCategory::Custom`] in the resulting `Entity` stream.
    ///
    /// Use this when you need domain-specific entity types (e.g. `"Treatment"`,
    /// `"Product"`, `"Vessel"`) without forking GLiNER's taxonomy.
    #[serde(default)]
    pub custom_labels: Vec<String>,
    /// Execution provider for the [`NerBackendKind::Onnx`] model. `None` takes
    /// [`ExtractionConfig::acceleration`](super::ExtractionConfig::acceleration). `auto` runs
    /// this model on CPU: a GPU is used only when a provider is named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "api", schema(value_type = Option<Object>))]
    pub acceleration: Option<super::acceleration::AccelerationConfig>,
    /// Hugging Face cache root for the [`NerBackendKind::Onnx`] model. `None` follows the
    /// standard Hugging Face cache environment variables. A server's callers may not set it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "api", schema(value_type = Option<String>))]
    pub cache_dir: Option<std::path::PathBuf>,
}

impl NerConfig {
    /// This config with `acceleration` taken as the provider when it names none itself.
    #[cfg(feature = "ner")]
    pub(crate) fn with_default_acceleration(
        &self,
        acceleration: Option<&super::acceleration::AccelerationConfig>,
    ) -> std::borrow::Cow<'_, Self> {
        match acceleration {
            Some(acceleration) if self.acceleration.is_none() => std::borrow::Cow::Owned(Self {
                acceleration: Some(acceleration.clone()),
                ..self.clone()
            }),
            _ => std::borrow::Cow::Borrowed(self),
        }
    }
}

/// NER backend selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum NerBackendKind {
    /// `xberg-gliner` ONNX inference. Requires `ner-onnx` feature. Models
    /// download lazily from `xberg-io/gliner-models`.
    #[default]
    Onnx,
    /// liter-llm zero-shot NER via structured-output prompts. Requires `ner-llm`
    /// feature. Useful when domain-specific categories outstrip the ONNX taxonomy.
    Llm,
}

#[cfg(all(test, feature = "ner"))]
mod tests {
    use super::*;
    use crate::core::config::{AccelerationConfig, ExecutionProviderType};

    fn provider(provider: ExecutionProviderType) -> AccelerationConfig {
        AccelerationConfig { provider, device_id: 0 }
    }

    #[test]
    fn the_extraction_acceleration_fills_only_an_unset_one() {
        let extraction = provider(ExecutionProviderType::Cuda);
        let own = provider(ExecutionProviderType::Cpu);
        let unset = NerConfig::default();
        let set = NerConfig {
            acceleration: Some(own.clone()),
            ..Default::default()
        };

        assert_eq!(
            unset.with_default_acceleration(Some(&extraction)).acceleration,
            Some(extraction.clone())
        );
        assert_eq!(set.with_default_acceleration(Some(&extraction)).acceleration, Some(own));
        assert_eq!(unset.with_default_acceleration(None).acceleration, None);
    }

    #[test]
    fn an_unset_cache_dir_is_not_serialized_and_a_set_one_round_trips() {
        let unset = serde_json::to_value(NerConfig::default()).expect("serializes");
        assert!(unset.get("cache_dir").is_none(), "{unset}");

        let config: NerConfig = serde_json::from_str(r#"{"cache_dir":"/srv/models"}"#).expect("deserializes");
        assert_eq!(config.cache_dir, Some(std::path::PathBuf::from("/srv/models")));
    }

    #[test]
    fn an_unset_acceleration_is_not_serialized() {
        let json = serde_json::to_value(NerConfig::default()).expect("serializes");

        assert!(json.get("acceleration").is_none(), "{json}");
    }
}

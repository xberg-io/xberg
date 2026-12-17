//! Model-backed image-classification configuration.
//!
//! When `ExtractionConfig::image_classification` is `Some`, the image-classification
//! post-processor runs at the Middle stage, walks `ExtractedDocument::images`, and
//! refines [`ExtractedImage::image_kind`](crate::types::ExtractedImage::image_kind)
//! wherever the heuristic cascade in [`crate::extraction::image_kind::classify`] was
//! unsure.
//!
//! The heuristic stays the fast path: it classifies by dimensions, aspect ratio,
//! colorspace, bits-per-component, format and thumbnail entropy, which separates icons,
//! photographs and scanned text cheaply but cannot reach the semantic kinds —
//! [`ImageKind::Logo`](crate::types::ImageKind::Logo) and
//! [`ImageKind::Drawing`](crate::types::ImageKind::Drawing) are produced by no rule in
//! it. Only images the cascade is unsure about reach the model, bounding the per
//! document cost.

use serde::{Deserialize, Serialize};

/// Configuration for the model-backed image-classification post-processor.
///
/// Labels are [`ImageKind`](crate::types::ImageKind) wire names (`"logo"`,
/// `"text_block"`, ...) rather than free text: the classifier writes the existing
/// `image_kind` / `kind_confidence` fields, so a label outside that vocabulary has
/// nowhere to land. Unrecognised labels are dropped with a processing warning rather
/// than failing the extraction.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "alef-meta", alef(since = "2.0.0"))]
pub struct ImageClassificationConfig {
    /// LLM configuration used for the VLM call.
    pub llm: super::llm::LlmConfig,

    /// The set of labels the classifier may emit, as `ImageKind` wire names.
    ///
    /// Defaults to the semantic kinds a model can distinguish but the heuristic cannot:
    /// `logo`, `diagram`, `chart`, `drawing`, `photograph`, `text_block`, `decoration`
    /// and `icon`. `mask`, `tile_fragment` and `page_raster` are deliberately absent —
    /// those are decided by extraction itself, not by what the image depicts.
    #[serde(default = "ImageClassificationConfig::default_labels")]
    pub labels: Vec<String>,

    /// Optional custom classification prompt. `None` uses a built-in prompt that asks
    /// for exactly one of `labels` back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,

    /// Skip images whose `width * height` is below this threshold (in pixels).
    ///
    /// Default `1_000`, matching
    /// [`CaptioningConfig::min_image_area`](super::captioning::CaptioningConfig::min_image_area).
    #[serde(default = "ImageClassificationConfig::default_min_image_area")]
    pub min_image_area: u32,

    /// Only consult the model when the heuristic's `kind_confidence` is below this.
    ///
    /// Default `0.7`. An image the cascade classified with at least this much
    /// confidence keeps that verdict and costs no model call. `1.0` sends every
    /// eligible image to the model; `0.0` sends only images whose kind is missing or
    /// [`ImageKind::Unknown`](crate::types::ImageKind::Unknown), and those without a confidence.
    #[serde(default = "ImageClassificationConfig::default_classify_below_confidence")]
    pub classify_below_confidence: f32,
}

/// Gives every optional field the value serde fills in when it is omitted. Generated
/// bindings take their defaults from this impl; without it they fall back to zero values.
impl Default for ImageClassificationConfig {
    fn default() -> Self {
        Self {
            llm: super::llm::LlmConfig::default(),
            labels: ImageClassificationConfig::default_labels(),
            prompt: None,
            min_image_area: ImageClassificationConfig::default_min_image_area(),
            classify_below_confidence: ImageClassificationConfig::default_classify_below_confidence(),
        }
    }
}

impl ImageClassificationConfig {
    /// Default [`Self::labels`]: the semantic kinds the heuristic cascade cannot reach.
    ///
    /// Public and on the type rather than a free private `fn` because generated bindings
    /// have to call it to reproduce the default, and a private one is out of their reach.
    pub fn default_labels() -> Vec<String> {
        vec![
            "logo".to_string(),
            "diagram".to_string(),
            "chart".to_string(),
            "drawing".to_string(),
            "photograph".to_string(),
            "text_block".to_string(),
            "decoration".to_string(),
            "icon".to_string(),
        ]
    }

    /// Default [`Self::min_image_area`]: 1000 px.
    ///
    /// Public and on the type rather than a free private `fn` because generated bindings
    /// have to call it to reproduce the default, and a private one is out of their reach.
    pub fn default_min_image_area() -> u32 {
        1_000
    }

    /// Default [`Self::classify_below_confidence`]: 0.7.
    ///
    /// Public and on the type rather than a free private `fn` because generated bindings
    /// have to call it to reproduce the default, and a private one is out of their reach.
    pub fn default_classify_below_confidence() -> f32 {
        0.7
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_matches_the_values_of_omitted_fields() {
        let omitted: ImageClassificationConfig = serde_json::from_value(serde_json::json!({ "llm": { "model": "" } }))
            .expect("only required fields are set");

        assert_eq!(
            serde_json::to_value(ImageClassificationConfig::default()).unwrap(),
            serde_json::to_value(omitted).unwrap()
        );
    }

    #[test]
    fn omitted_fields_fall_back_to_documented_defaults() {
        let config: ImageClassificationConfig = serde_json::from_value(serde_json::json!({
            "llm": { "model": "openai/gpt-4o-mini" }
        }))
        .expect("image classification config should deserialize from llm alone");

        assert_eq!(config.min_image_area, 1_000);
        assert!((config.classify_below_confidence - 0.7).abs() < f32::EPSILON);
        assert!(config.labels.contains(&"logo".to_string()));
        assert!(
            !config.labels.contains(&"mask".to_string()),
            "mask is an extraction fact, not something a model is asked to see"
        );
        assert!(config.prompt.is_none());
    }

    #[test]
    fn explicit_values_survive_a_round_trip() {
        let config = ImageClassificationConfig {
            llm: super::super::llm::LlmConfig {
                model: "openai/gpt-4o-mini".to_string(),
                ..Default::default()
            },
            labels: vec!["logo".to_string(), "chart".to_string()],
            prompt: Some("Answer with one word.".to_string()),
            min_image_area: 2_500,
            classify_below_confidence: 0.4,
        };

        let encoded = serde_json::to_value(&config).expect("config should serialize");
        let decoded: ImageClassificationConfig = serde_json::from_value(encoded).expect("config should round-trip");

        assert_eq!(decoded, config);
    }

    #[test]
    fn unknown_keys_are_rejected() {
        let error = serde_json::from_value::<ImageClassificationConfig>(serde_json::json!({
            "llm": { "model": "openai/gpt-4o-mini" },
            "mind_image_area": 1000
        }))
        .expect_err("a typo'd key must fail to parse rather than be ignored");

        assert!(error.to_string().contains("mind_image_area"));
    }
}

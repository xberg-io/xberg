//! Built-in Middle-stage post-processor that refines [`ExtractedImage::image_kind`]
//! with a VLM.
//!
//! Activates when
//! [`ExtractionConfig::image_classification`](crate::core::config::ExtractionConfig::image_classification)
//! is `Some`. The heuristic cascade in [`crate::extraction::image_kind::classify`] has
//! already run inside the extractors by the time this processor sees the document, so
//! the model is consulted only where that cascade was unsure: an image whose
//! `kind_confidence` is below `classify_below_confidence`, or which carries no kind at
//! all. Everything else keeps the heuristic's verdict and costs no call.
//!
//! This is the only path that can produce [`ImageKind::Logo`] or [`ImageKind::Drawing`]:
//! the cascade reads dimensions, aspect ratio, colorspace, bits-per-component, format and
//! thumbnail entropy, none of which separate a brand mark from any other small figure.
//!
//! Failures are non-fatal, as in the captioning processor: the image keeps whatever kind
//! the heuristic gave it and a [`ProcessingWarning`](crate::types::ProcessingWarning) is
//! recorded.

use std::collections::VecDeque;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::task::JoinSet;

use super::mime_for_format;
use crate::RegionKind;
use crate::Result;
use crate::core::config::{ExtractionConfig, ImageClassificationConfig};
use crate::llm::region_extractor::extract_region_with_vlm_usage;
use crate::plugins::processor::replace_builtin_post_processor;
use crate::plugins::{Plugin, PostProcessor, ProcessingStage};
use crate::types::{ExtractedDocument, ExtractedImage, ImageKind};

type ClassificationOutcome = crate::Result<(String, Option<crate::types::LlmUsage>)>;
type PendingClassificationTask = (usize, bytes::Bytes, &'static str);

/// Confidence recorded for a kind the model chose.
///
/// Not a calibrated probability — the VLM returns a label, not a score. It is a fixed
/// marker that sits above `ImageClassificationConfig::default_classify_below_confidence`
/// so a model verdict is never mistaken for one of the cascade's low-confidence guesses,
/// and below `1.0` because no classifier here is certain.
const MODEL_KIND_CONFIDENCE: f32 = 0.9;

/// Post-processor that asks a VLM what each uncertain extracted image depicts.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Copy, Default)]
pub struct ImageClassificationProcessor;

impl Plugin for ImageClassificationProcessor {
    fn name(&self) -> &str {
        "image-classification"
    }

    fn version(&self) -> String {
        env!("CARGO_PKG_VERSION").to_string()
    }

    fn initialize(&self) -> Result<()> {
        Ok(())
    }

    fn shutdown(&self) -> Result<()> {
        Ok(())
    }
}

#[async_trait]
impl PostProcessor for ImageClassificationProcessor {
    async fn process(&self, result: &mut ExtractedDocument, config: &ExtractionConfig) -> Result<()> {
        let Some(classification_config) = config.image_classification.as_ref() else {
            return Ok(());
        };

        let labels = resolve_labels(result, classification_config);
        if labels.is_empty() {
            return Ok(());
        }

        // Take the image vec out of `result` so the drain loop below can record
        // per-image warnings on `result` without a borrow conflict.
        let Some(mut images) = result.images.take() else {
            result.processing_warnings.push(crate::types::ProcessingWarning {
                source: std::borrow::Cow::Borrowed("image-classification"),
                message: std::borrow::Cow::Borrowed(
                    "image classification configured but no images were extracted; \
                     set config.images to enable image extraction from documents",
                ),
            });
            return Ok(());
        };
        if images.is_empty() {
            result.images = Some(images);
            return Ok(());
        }

        let captured_usage =
            classify_images_with_vlm(result, &mut images, classification_config, config, &labels).await;

        result.images = Some(images);

        if !captured_usage.is_empty() {
            match result.llm_usage.as_mut() {
                Some(existing) => existing.extend(captured_usage),
                None => result.llm_usage = Some(captured_usage),
            }
        }
        Ok(())
    }

    fn processing_stage(&self) -> ProcessingStage {
        ProcessingStage::Middle
    }

    fn should_process(&self, _result: &ExtractedDocument, config: &ExtractionConfig) -> bool {
        config.image_classification.is_some()
    }

    fn priority(&self) -> i32 {
        50
    }
}

/// Map the configured label strings onto [`ImageKind`] variants.
///
/// A label outside the `ImageKind` vocabulary has nowhere to land — the processor writes
/// `image_kind`, not free text — so it is dropped with a warning instead of failing the
/// extraction. An empty result means the caller configured nothing usable, which is
/// reported once and leaves every image untouched.
fn resolve_labels(result: &mut ExtractedDocument, config: &ImageClassificationConfig) -> Vec<ImageKind> {
    let mut labels: Vec<ImageKind> = Vec::with_capacity(config.labels.len());

    for label in &config.labels {
        match kind_from_label(label) {
            Some(kind) if !labels.contains(&kind) => labels.push(kind),
            Some(_) => {}
            None => {
                result.processing_warnings.push(crate::types::ProcessingWarning {
                    source: std::borrow::Cow::Borrowed("image-classification"),
                    message: std::borrow::Cow::Owned(format!(
                        "Unknown image classification label '{label}'; expected an ImageKind name \
                         such as 'logo' or 'text_block'"
                    )),
                });
            }
        }
    }

    if labels.is_empty() {
        result.processing_warnings.push(crate::types::ProcessingWarning {
            source: std::borrow::Cow::Borrowed("image-classification"),
            message: std::borrow::Cow::Borrowed(
                "image classification configured with no usable labels; images keep their heuristic kinds",
            ),
        });
    }

    labels
}

const KNOWN_KINDS: [ImageKind; 12] = [
    ImageKind::Photograph,
    ImageKind::Diagram,
    ImageKind::Chart,
    ImageKind::Drawing,
    ImageKind::TextBlock,
    ImageKind::Decoration,
    ImageKind::Logo,
    ImageKind::Icon,
    ImageKind::TileFragment,
    ImageKind::Mask,
    ImageKind::PageRaster,
    ImageKind::Unknown,
];

/// Parse one `ImageKind` wire name, tolerating the spellings a model answers with
/// (`"Text Block"`, `"text-block"`).
fn kind_from_label(label: &str) -> Option<ImageKind> {
    let normalized: String = label
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c == ' ' || c == '-' { '_' } else { c })
        .collect();

    match normalized.as_str() {
        "photograph" => Some(ImageKind::Photograph),
        "diagram" => Some(ImageKind::Diagram),
        "chart" => Some(ImageKind::Chart),
        "drawing" => Some(ImageKind::Drawing),
        "text_block" => Some(ImageKind::TextBlock),
        "decoration" => Some(ImageKind::Decoration),
        "logo" => Some(ImageKind::Logo),
        "icon" => Some(ImageKind::Icon),
        "tile_fragment" => Some(ImageKind::TileFragment),
        "mask" => Some(ImageKind::Mask),
        "page_raster" => Some(ImageKind::PageRaster),
        "unknown" => Some(ImageKind::Unknown),
        _ => None,
    }
}

/// The wire name of one [`ImageKind`], for prompt construction.
fn label_for_kind(kind: ImageKind) -> &'static str {
    match kind {
        ImageKind::Photograph => "photograph",
        ImageKind::Diagram => "diagram",
        ImageKind::Chart => "chart",
        ImageKind::Drawing => "drawing",
        ImageKind::TextBlock => "text_block",
        ImageKind::Decoration => "decoration",
        ImageKind::Logo => "logo",
        ImageKind::Icon => "icon",
        ImageKind::TileFragment => "tile_fragment",
        ImageKind::Mask => "mask",
        ImageKind::PageRaster => "page_raster",
        ImageKind::Unknown => "unknown",
    }
}

/// Build the classification prompt for the configured label set.
fn build_prompt(labels: &[ImageKind]) -> String {
    let rendered = labels
        .iter()
        .map(|kind| label_for_kind(*kind))
        .collect::<Vec<_>>()
        .join(", ");

    format!(
        "Classify what this image depicts. Answer with exactly one of these labels and \
         nothing else: {rendered}. Answer 'unknown' if none of them fits. A logo is a brand \
         mark or company wordmark, often repeated in a page header or footer."
    )
}

/// Read one label out of a model response.
///
/// The response is expected to be the bare label, but models wrap answers in punctuation,
/// code fences or a short sentence, so a configured label that appears as a whole token
/// counts. A response naming two different labels, configured or not, or one that negates or
/// declines ("not", "no", "unknown"), is ambiguous and yields no kind.
fn parse_kind(response: &str, labels: &[ImageKind]) -> Option<ImageKind> {
    let normalized: String = response
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { ' ' })
        .collect();
    let tokens: Vec<&str> = normalized.split_whitespace().collect();

    if tokens
        .iter()
        .any(|t| matches!(*t, "not" | "no" | "unknown" | "neither"))
    {
        return None;
    }

    let mut named = KNOWN_KINDS.iter().copied().filter(|kind| {
        let label = label_for_kind(*kind);
        match label.split_once('_') {
            Some((head, tail)) => tokens.windows(2).any(|pair| pair[0] == head && pair[1] == tail),
            None => tokens.contains(&label),
        }
    });
    let kind = named.next()?;
    (named.next().is_none() && labels.contains(&kind)).then_some(kind)
}

/// Whether the heuristic's verdict for this image is weak enough to spend a model call on.
///
/// An image with no kind at all, or one the cascade left as `Unknown`, always qualifies;
/// otherwise the recorded confidence decides. A missing confidence beside a real kind is
/// treated as unsure, since nothing claimed otherwise.
fn heuristic_is_uncertain(image: &ExtractedImage, threshold: f32) -> bool {
    match image.image_kind {
        None | Some(ImageKind::Unknown) => true,
        Some(_) => image.kind_confidence.is_none_or(|confidence| confidence < threshold),
    }
}

/// Pixel-area and mask gate, mirroring the captioning processor's candidate rule.
///
/// Images with unknown dimensions are treated as candidates so a missing width or height
/// does not silently suppress classification.
fn image_is_classification_candidate(image: &ExtractedImage, min_area: u64, threshold: f32) -> bool {
    if image.is_mask {
        return false;
    }
    if !heuristic_is_uncertain(image, threshold) {
        return false;
    }
    match (image.width, image.height) {
        (Some(w), Some(h)) => u64::from(w) * u64::from(h) >= min_area,
        _ => true,
    }
}

/// Spawn one VLM classification call for a single pending image onto `join_set`.
fn spawn_classification_task(
    join_set: &mut JoinSet<(usize, ClassificationOutcome)>,
    llm: Arc<crate::core::config::LlmConfig>,
    prompt: Arc<String>,
    (idx, data, mime): PendingClassificationTask,
) {
    join_set.spawn(crate::llm::transport::inherit(async move {
        let outcome =
            extract_region_with_vlm_usage(data.as_ref(), mime, RegionKind::Caption, &llm, Some(prompt.as_str())).await;
        (idx, outcome)
    }));
}

/// The usage a failed classification call was billed, labelled as image classification.
fn failed_classification_usage(error: &crate::XbergError) -> Option<crate::types::LlmUsage> {
    crate::llm::usage::usage_from_error(error).map(|usage| crate::types::LlmUsage {
        source: "image_classification".to_owned(),
        ..usage
    })
}

/// Record one finished classification call against `images` and `result`.
fn apply_classification_outcome(
    result: &mut ExtractedDocument,
    images: &mut [ExtractedImage],
    captured_usage: &mut Vec<crate::types::LlmUsage>,
    idx: usize,
    outcome: ClassificationOutcome,
    labels: &[ImageKind],
) {
    match outcome {
        Ok((text, usage)) => {
            match parse_kind(&text, labels) {
                Some(kind) => {
                    images[idx].image_kind = Some(kind);
                    images[idx].kind_confidence = Some(MODEL_KIND_CONFIDENCE);
                }
                None => {
                    tracing::debug!(
                        target: "xberg::image_classification",
                        index = images[idx].image_index,
                        response_len = text.trim().len(),
                        "no configured label in the model response; image keeps its heuristic kind"
                    );
                }
            }
            if let Some(mut usage) = usage {
                if usage.source.is_empty() || usage.source == "vlm_ocr" {
                    usage.source = "image_classification".to_string();
                }
                captured_usage.push(usage);
            }
        }
        Err(error) => {
            captured_usage.extend(failed_classification_usage(&error));
            crate::core::extractor::cacheability::block_publication_after_stage_failure(&error);
            tracing::warn!(
                target: "xberg::image_classification",
                index = images[idx].image_index,
                format = %images[idx].format,
                error = %error,
                "VLM classification call failed; image keeps its heuristic kind"
            );
            result.processing_warnings.push(crate::types::ProcessingWarning {
                source: std::borrow::Cow::Borrowed("image-classification"),
                message: std::borrow::Cow::Owned(format!("Image {idx} classification failed: {error}")),
            });
        }
    }
}

/// Classify every uncertain image in `images`, returning the collected VLM usage.
async fn classify_images_with_vlm(
    result: &mut ExtractedDocument,
    images: &mut [ExtractedImage],
    classification_config: &ImageClassificationConfig,
    config: &ExtractionConfig,
    labels: &[ImageKind],
) -> Vec<crate::types::LlmUsage> {
    let min_area = u64::from(classification_config.min_image_area);
    let threshold = classification_config.classify_below_confidence;
    let llm = Arc::new(classification_config.llm.clone());
    let prompt = Arc::new(
        classification_config
            .prompt
            .clone()
            .unwrap_or_else(|| build_prompt(labels)),
    );

    let mut pending: VecDeque<PendingClassificationTask> = VecDeque::with_capacity(images.len());
    for (idx, image) in images.iter().enumerate() {
        if !image_is_classification_candidate(image, min_area, threshold) {
            continue;
        }
        pending.push_back((idx, image.data.clone(), mime_for_format(image.format.as_ref())));
    }

    tracing::info!(
        target: "xberg::image_classification",
        images = images.len(),
        candidates = pending.len(),
        model = %classification_config.llm.model,
        min_image_area = classification_config.min_image_area,
        classify_below_confidence = threshold,
        "running per-image VLM classification"
    );

    if pending.is_empty() {
        return Vec::new();
    }

    // Bound concurrency by the per-LLM request limit when set, falling back to the
    // configured thread budget — the same rule the captioning path uses (#1378).
    let max_tasks =
        crate::core::config::concurrency::resolve_llm_concurrency(&classification_config.llm, config.thread_budget());

    let mut join_set: JoinSet<(usize, ClassificationOutcome)> = JoinSet::new();
    while join_set.len() < max_tasks {
        let Some(task) = pending.pop_front() else {
            break;
        };
        spawn_classification_task(&mut join_set, Arc::clone(&llm), Arc::clone(&prompt), task);
    }

    let mut captured_usage: Vec<crate::types::LlmUsage> = Vec::new();

    while let Some(join_result) = join_set.join_next().await {
        let (idx, outcome) = match join_result {
            Ok(value) => value,
            Err(join_error) => {
                // A task panicked. Record it and keep draining so the other images'
                // verdicts — and the image vec taken out by the caller — are not lost to
                // an early return.
                crate::core::extractor::cacheability::block_publication_after_untyped_stage_failure();
                result.processing_warnings.push(crate::types::ProcessingWarning {
                    source: std::borrow::Cow::Borrowed("image-classification"),
                    message: std::borrow::Cow::Owned(format!("image classification task panicked: {join_error}")),
                });
                if let Some(task) = pending.pop_front() {
                    spawn_classification_task(&mut join_set, Arc::clone(&llm), Arc::clone(&prompt), task);
                }
                continue;
            }
        };

        apply_classification_outcome(result, images, &mut captured_usage, idx, outcome, labels);

        if let Some(task) = pending.pop_front() {
            spawn_classification_task(&mut join_set, Arc::clone(&llm), Arc::clone(&prompt), task);
        }
    }

    captured_usage
}

/// Register the default image-classification post-processor with the global registry.
///
/// Replaces any post-processor registered under the same name.
#[cfg_attr(alef, alef(skip))]
pub fn register() -> Result<()> {
    replace_builtin_post_processor(Arc::new(ImageClassificationProcessor))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::config::{ImageClassificationConfig, LlmConfig};
    use bytes::Bytes;
    use std::borrow::Cow;

    fn classification_config() -> ImageClassificationConfig {
        ImageClassificationConfig {
            llm: LlmConfig {
                model: "openai/gpt-4o-mini".to_string(),
                ..Default::default()
            },
            labels: ImageClassificationConfig::default_labels(),
            prompt: None,
            min_image_area: 1_000,
            classify_below_confidence: 0.7,
        }
    }

    fn document() -> ExtractedDocument {
        ExtractedDocument {
            content: "x".to_string(),
            mime_type: Cow::Borrowed("text/plain"),
            ..Default::default()
        }
    }

    fn image_with(kind: Option<ImageKind>, confidence: Option<f32>) -> ExtractedImage {
        ExtractedImage {
            data: Bytes::from_static(&[]),
            format: Cow::Borrowed("png"),
            width: Some(400),
            height: Some(400),
            image_kind: kind,
            kind_confidence: confidence,
            ..Default::default()
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn classification_tasks_use_the_operation_client() {
        use crate::llm::transport::scoped;
        use crate::llm::transport::test_client::{RecordingClient, provider};

        let client = RecordingClient::new("logo");
        let (_server, llm) = provider("unused", 0).await;
        let config = ExtractionConfig {
            image_classification: Some(ImageClassificationConfig {
                llm,
                ..classification_config()
            }),
            ..Default::default()
        };
        let mut result = ExtractedDocument {
            images: Some(vec![image_with(None, None)]),
            ..document()
        };

        scoped(
            client.slot(),
            ImageClassificationProcessor.process(&mut result, &config),
        )
        .await
        .expect("classification succeeds");

        assert_eq!(client.sources(), ["vlm_ocr"]);
        let images = result.images.expect("images are kept");
        assert_eq!(images[0].image_kind, Some(ImageKind::Logo));
    }

    #[test]
    fn a_failed_classification_call_keeps_its_usage() {
        let billed = crate::types::LlmUsage {
            source: "vlm_ocr".to_owned(),
            input_tokens: Some(7),
            ..Default::default()
        };
        let error = crate::llm::usage::with_usage(
            crate::XbergError::ocr_with_source("no content", std::io::Error::other("cause")),
            Some(billed),
        );
        let mut images = [image_with(None, None)];
        let mut usage = Vec::new();

        apply_classification_outcome(
            &mut document(),
            &mut images,
            &mut usage,
            0,
            Err(error),
            &[ImageKind::Logo],
        );

        assert_eq!(usage.len(), 1);
        assert_eq!(usage[0].source, "image_classification");
        assert_eq!(usage[0].input_tokens, Some(7));
    }

    #[test]
    fn processor_metadata_is_correct() {
        let processor = ImageClassificationProcessor;
        assert_eq!(processor.name(), "image-classification");
        assert_eq!(processor.processing_stage(), ProcessingStage::Middle);
    }

    #[test]
    fn should_process_only_when_config_present() {
        let processor = ImageClassificationProcessor;
        let result = document();
        assert!(!processor.should_process(&result, &ExtractionConfig::default()));

        let config = ExtractionConfig {
            image_classification: Some(classification_config()),
            ..Default::default()
        };
        assert!(processor.should_process(&result, &config));
    }

    #[test]
    fn a_confident_heuristic_verdict_is_not_sent_to_the_model() {
        let image = image_with(Some(ImageKind::Photograph), Some(0.85));
        assert!(!image_is_classification_candidate(&image, 1_000, 0.7));
    }

    #[test]
    fn a_low_confidence_verdict_is_sent_to_the_model() {
        let image = image_with(Some(ImageKind::Chart), Some(0.60));
        assert!(image_is_classification_candidate(&image, 1_000, 0.7));
    }

    #[test]
    fn unknown_is_sent_to_the_model_however_confident() {
        let image = image_with(Some(ImageKind::Unknown), Some(0.99));
        assert!(
            image_is_classification_candidate(&image, 1_000, 0.7),
            "Unknown carries no information whatever confidence accompanies it"
        );
    }

    #[test]
    fn a_kind_without_confidence_counts_as_uncertain() {
        let image = image_with(Some(ImageKind::Diagram), None);
        assert!(image_is_classification_candidate(&image, 1_000, 0.7));
    }

    #[test]
    fn masks_are_never_candidates() {
        let mut image = image_with(None, None);
        image.is_mask = true;
        assert!(!image_is_classification_candidate(&image, 1_000, 0.7));
    }

    #[test]
    fn images_below_the_area_floor_are_skipped() {
        let mut image = image_with(None, None);
        image.width = Some(20);
        image.height = Some(20);
        assert!(!image_is_classification_candidate(&image, 1_000, 0.7));
    }

    #[test]
    fn images_without_dimensions_are_candidates() {
        let mut image = image_with(None, None);
        image.width = None;
        image.height = None;
        assert!(
            image_is_classification_candidate(&image, 1_000, 0.7),
            "a missing width must not silently suppress classification"
        );
    }

    #[test]
    fn the_model_verdict_outranks_the_gate_that_requested_it() {
        let image = image_with(Some(ImageKind::Logo), Some(MODEL_KIND_CONFIDENCE));
        assert!(
            !image_is_classification_candidate(&image, 1_000, 0.7),
            "a classified image must not be re-sent on a second pass"
        );
    }

    #[test]
    fn labels_resolve_to_kinds_and_drop_unknown_ones() {
        let mut result = document();
        let config = ImageClassificationConfig {
            labels: vec![
                "logo".to_string(),
                "Text Block".to_string(),
                "sticker".to_string(),
                "logo".to_string(),
            ],
            ..classification_config()
        };

        let labels = resolve_labels(&mut result, &config);

        assert_eq!(labels, vec![ImageKind::Logo, ImageKind::TextBlock]);
        assert_eq!(result.processing_warnings.len(), 1);
        assert!(result.processing_warnings[0].message.contains("sticker"));
    }

    #[test]
    fn a_label_set_with_nothing_usable_warns_once() {
        let mut result = document();
        let config = ImageClassificationConfig {
            labels: vec!["sticker".to_string()],
            ..classification_config()
        };

        assert!(resolve_labels(&mut result, &config).is_empty());
        assert_eq!(
            result.processing_warnings.len(),
            2,
            "one warning for the bad label, one for the empty set"
        );
    }

    #[test]
    fn default_labels_are_all_recognised() {
        let mut result = document();
        let labels = resolve_labels(&mut result, &classification_config());

        assert!(result.processing_warnings.is_empty());
        assert!(labels.contains(&ImageKind::Logo));
        assert!(labels.contains(&ImageKind::Drawing));
    }

    #[test]
    fn a_bare_label_response_is_parsed() {
        let labels = vec![ImageKind::Logo, ImageKind::Chart];
        assert_eq!(parse_kind("logo", &labels), Some(ImageKind::Logo));
    }

    #[test]
    fn a_decorated_response_is_parsed() {
        let labels = vec![ImageKind::Logo, ImageKind::Chart];
        assert_eq!(parse_kind("  **Logo.**\n", &labels), Some(ImageKind::Logo));
        assert_eq!(parse_kind("This image is a chart.", &labels), Some(ImageKind::Chart));
    }

    #[test]
    fn a_two_word_label_is_parsed_in_either_spelling() {
        let labels = vec![ImageKind::TextBlock];
        assert_eq!(parse_kind("text_block", &labels), Some(ImageKind::TextBlock));
        assert_eq!(parse_kind("Text block", &labels), Some(ImageKind::TextBlock));
        assert_eq!(parse_kind("text-block", &labels), Some(ImageKind::TextBlock));
    }

    #[test]
    fn a_label_outside_the_configured_set_is_not_parsed() {
        let labels = vec![ImageKind::Logo];
        assert_eq!(
            parse_kind("photograph", &labels),
            None,
            "the model must not widen the caller's label set"
        );
    }

    #[test]
    fn an_unparseable_response_yields_no_kind() {
        let labels = vec![ImageKind::Logo, ImageKind::Chart];
        assert_eq!(parse_kind("I cannot tell.", &labels), None);
    }

    #[test]
    fn an_ambiguous_or_negated_response_yields_no_kind() {
        let labels = vec![ImageKind::Logo, ImageKind::Chart];
        assert_eq!(parse_kind("This is a chart, not a logo.", &labels), None);
        assert_eq!(parse_kind("unknown; not a logo", &labels), None);
        assert_eq!(parse_kind("logo or chart", &labels), None);
    }

    #[test]
    fn a_second_label_outside_the_configured_set_makes_the_response_ambiguous() {
        let labels = vec![ImageKind::Logo];
        assert_eq!(parse_kind("chart or logo", &labels), None);
        assert_eq!(parse_kind("a logo inside a text block", &labels), None);
        assert_eq!(parse_kind("logo, definitely a logo", &labels), Some(ImageKind::Logo));
    }

    #[test]
    fn the_prompt_names_every_configured_label() {
        let prompt = build_prompt(&[ImageKind::Logo, ImageKind::TextBlock]);
        assert!(prompt.contains("logo"));
        assert!(prompt.contains("text_block"));
    }

    #[test]
    fn label_names_round_trip_through_both_mappings() {
        for kind in KNOWN_KINDS {
            assert_eq!(kind_from_label(label_for_kind(kind)), Some(kind));
        }
    }

    #[test]
    fn label_names_match_the_serde_wire_names() {
        for kind in [ImageKind::Logo, ImageKind::TextBlock, ImageKind::PageRaster] {
            let wire = serde_json::to_string(&kind).expect("ImageKind should serialize");
            assert_eq!(
                wire.trim_matches('"'),
                label_for_kind(kind),
                "prompt labels must match what callers read back off image_kind"
            );
        }
    }
}

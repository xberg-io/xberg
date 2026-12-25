//! Built-in Middle-stage post-processor that captions every
//! [`ExtractedImage`] using a VLM.
//!
//! Activates when [`ExtractionConfig::captioning`](crate::core::config::ExtractionConfig::captioning)
//! is `Some`. The processor walks `result.images`, and for each image whose
//! pixel area (`width * height`) is at least `min_image_area` it invokes
//! [`crate::llm::region_extractor::extract_region_with_vlm_usage`] in
//! [`RegionKind::Caption`]
//! mode. The caption is stored on [`ExtractedImage::caption`].
//!
//! Every VLM call's [`LlmUsage`](crate::types::LlmUsage) is appended to
//! [`ExtractedDocument::llm_usage`] so token / cost accounting carries over
//! into downstream telemetry.

use std::collections::VecDeque;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::task::JoinSet;

use super::mime_for_format;
use crate::RegionKind;
use crate::Result;
use crate::core::config::{CaptionAltTextMode, CaptioningConfig, ExtractionConfig};
use crate::llm::region_extractor::extract_region_with_vlm_usage;
use crate::plugins::processor::replace_builtin_post_processor;
use crate::plugins::{Plugin, PostProcessor, ProcessingStage};
use crate::types::{ExtractedDocument, ExtractedImage};

type CaptionOutcome = crate::Result<(String, Option<crate::types::LlmUsage>)>;
type PendingCaptionTask = (usize, bytes::Bytes, &'static str);

/// Post-processor that captions every extracted image via a VLM.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Copy, Default)]
pub struct CaptioningProcessor;

impl Plugin for CaptioningProcessor {
    fn name(&self) -> &str {
        "captioning"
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
impl PostProcessor for CaptioningProcessor {
    async fn process(&self, result: &mut ExtractedDocument, config: &ExtractionConfig) -> Result<()> {
        let Some(caption_config) = config.captioning.as_ref() else {
            return Ok(());
        };
        // Take the image vec out of `result` so the concurrent drain loop below can
        // record per-image warnings and usage on `result` without a borrow conflict.
        let Some(mut images) = result.images.take() else {
            result.processing_warnings.push(crate::types::ProcessingWarning {
                source: std::borrow::Cow::Borrowed("captioning"),
                message: std::borrow::Cow::Borrowed(
                    "captioning configured but no images were extracted; \
                     set config.images to enable image extraction from documents",
                ),
            });
            return Ok(());
        };
        if images.is_empty() {
            result.images = Some(images);
            return Ok(());
        }

        let captured_usage = caption_images_with_vlm(result, &mut images, caption_config, config).await;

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
        config.captioning.is_some()
    }

    fn priority(&self) -> i32 {
        50
    }
}

/// Spawn one VLM caption call for a single pending image onto `join_set`.
fn spawn_caption_task(
    join_set: &mut JoinSet<(usize, CaptionOutcome)>,
    llm: Arc<crate::core::config::LlmConfig>,
    prompt: Option<String>,
    (idx, data, mime): PendingCaptionTask,
) {
    join_set.spawn(crate::llm::transport::inherit(async move {
        let outcome =
            extract_region_with_vlm_usage(data.as_ref(), mime, RegionKind::Caption, &llm, prompt.as_deref()).await;
        (idx, outcome)
    }));
}

/// Record one finished caption call against `images` and `result`.
///
/// `captured_usage` collects the per-call token accounting for the caller to merge
/// into [`ExtractedDocument::llm_usage`] once the whole batch has drained.
fn apply_caption_outcome(
    result: &mut ExtractedDocument,
    images: &mut [ExtractedImage],
    captured_usage: &mut Vec<crate::types::LlmUsage>,
    idx: usize,
    outcome: CaptionOutcome,
    alt_text: CaptionAltTextMode,
) {
    match outcome {
        Ok((text, usage)) => {
            let trimmed = text.trim().to_string();
            if !trimmed.is_empty() {
                apply_caption_text(&mut images[idx], &trimmed, alt_text);
            }
            if let Some(mut usage) = usage {
                if usage.source.is_empty() || usage.source == "vlm_ocr" {
                    usage.source = "captioning".to_string();
                }
                captured_usage.push(usage);
            }
        }
        Err(error) => {
            captured_usage.extend(crate::llm::usage::failed_caption_usage(&error));
            crate::core::extractor::cacheability::block_publication_after_stage_failure(&error);
            tracing::warn!(
                target: "xberg::captioning",
                index = images[idx].image_index,
                format = %images[idx].format,
                error = %error,
                "VLM caption call failed; image left without caption"
            );
            result.processing_warnings.push(crate::types::ProcessingWarning {
                source: std::borrow::Cow::Borrowed("captioning"),
                message: std::borrow::Cow::Owned(format!("Image {idx} captioning failed: {error}")),
            });
        }
    }
}

fn apply_caption_text(image: &mut ExtractedImage, caption: &str, alt_text: CaptionAltTextMode) {
    image.description = Some(match (alt_text, image.description.as_deref()) {
        (CaptionAltTextMode::Preserve, Some(description)) => description.to_string(),
        (CaptionAltTextMode::Combine, Some(description)) if !description.trim().is_empty() => {
            format!("{}: {caption}", description.trim())
        }
        _ => caption.to_string(),
    });
    image.caption = Some(caption.to_string());
}

/// Caption every eligible image in `images`, returning the collected VLM usage.
///
/// `images` is the vec taken out of `result` by the caller, so per-image warnings can
/// be recorded on `result` while the captions are written back without a borrow conflict.
async fn caption_images_with_vlm(
    result: &mut ExtractedDocument,
    images: &mut [ExtractedImage],
    caption_config: &CaptioningConfig,
    config: &ExtractionConfig,
) -> Vec<crate::types::LlmUsage> {
    tracing::info!(
        target: "xberg::captioning",
        images = images.len(),
        model = %caption_config.llm.model,
        min_image_area = caption_config.min_image_area,
        "running per-image VLM captioning"
    );

    let min_area = u64::from(caption_config.min_image_area);
    let llm = Arc::new(caption_config.llm.clone());
    let prompt = caption_config.prompt.clone();

    // Bound VLM captioning concurrency by the per-LLM request limit when set,
    // falling back to the configured thread budget for backward compatibility.
    // Mirrors the image-OCR path's replenished task set (#1378).
    let max_tasks =
        crate::core::config::concurrency::resolve_llm_concurrency(&caption_config.llm, config.thread_budget());

    let mut join_set: JoinSet<(usize, CaptionOutcome)> = JoinSet::new();
    let mut pending: VecDeque<PendingCaptionTask> = VecDeque::with_capacity(images.len());

    for (idx, image) in images.iter().enumerate() {
        if !image_is_caption_candidate(image, min_area) {
            continue;
        }
        pending.push_back((idx, image.data.clone(), mime_for_format(image.format.as_ref())));
    }
    if let Some(max_images) = caption_config.max_images
        && pending.len() > max_images
    {
        crate::core::diagnostics::push_warning(
            &mut result.processing_warnings,
            "captioning",
            format!(
                "captioned {max_images} of {} images (max_images = {max_images})",
                pending.len()
            ),
        );
        pending.truncate(max_images);
    }

    while join_set.len() < max_tasks {
        let Some(task) = pending.pop_front() else {
            break;
        };
        spawn_caption_task(&mut join_set, Arc::clone(&llm), prompt.clone(), task);
    }

    let mut captured_usage: Vec<crate::types::LlmUsage> = Vec::new();

    while let Some(join_result) = join_set.join_next().await {
        let (idx, outcome) = match join_result {
            Ok(value) => value,
            Err(join_error) => {
                // A captioning task panicked. Record it and keep draining so the other
                // images' captions — and the image vec itself, taken out above — are not
                // lost by an early return before `result.images` is restored below.
                crate::core::extractor::cacheability::block_publication_after_untyped_stage_failure();
                result.processing_warnings.push(crate::types::ProcessingWarning {
                    source: std::borrow::Cow::Borrowed("captioning"),
                    message: std::borrow::Cow::Owned(format!("captioning task panicked: {join_error}")),
                });
                continue;
            }
        };

        apply_caption_outcome(
            result,
            images,
            &mut captured_usage,
            idx,
            outcome,
            caption_config.alt_text,
        );

        if let Some(task) = pending.pop_front() {
            spawn_caption_task(&mut join_set, Arc::clone(&llm), prompt.clone(), task);
        }
    }

    captured_usage
}

/// Pixel-area gate: skip masks and images smaller than the configured threshold.
///
/// Images with unknown dimensions are treated as candidates so format hints alone do
/// not silently suppress captioning when the extractor failed to populate width/height.
fn image_is_caption_candidate(image: &ExtractedImage, min_area: u64) -> bool {
    if image.is_mask {
        return false;
    }
    match (image.width, image.height) {
        (Some(w), Some(h)) => u64::from(w) * u64::from(h) >= min_area,
        _ => true,
    }
}

/// Register the default captioning post-processor with the global registry.
///
/// Replaces any post-processor registered under the same name.
#[cfg_attr(alef, alef(skip))]
pub fn register() -> Result<()> {
    replace_builtin_post_processor(Arc::new(CaptioningProcessor))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::config::{CaptionAltTextMode, CaptioningConfig, LlmConfig};
    use bytes::Bytes;
    use std::borrow::Cow;

    fn caption_config(min_image_area: u32) -> CaptioningConfig {
        CaptioningConfig {
            llm: LlmConfig {
                model: "openai/gpt-4o-mini".to_string(),
                ..Default::default()
            },
            prompt: None,
            min_image_area,
            alt_text: CaptionAltTextMode::Preserve,
            max_images: None,
        }
    }

    fn image_with(width: Option<u32>, height: Option<u32>, is_mask: bool) -> ExtractedImage {
        ExtractedImage {
            data: Bytes::from_static(&[]),
            format: Cow::Borrowed("png"),
            width,
            height,
            is_mask,
            ..Default::default()
        }
    }

    #[test]
    fn processor_metadata_is_correct() {
        let p = CaptioningProcessor;
        assert_eq!(p.name(), "captioning");
        assert_eq!(p.processing_stage(), ProcessingStage::Middle);
    }

    #[test]
    fn should_process_only_when_config_present() {
        let p = CaptioningProcessor;
        let result = ExtractedDocument {
            content: "x".to_string(),
            mime_type: Cow::Borrowed("text/plain"),
            ..Default::default()
        };
        assert!(!p.should_process(&result, &ExtractionConfig::default()));

        let cfg = ExtractionConfig {
            captioning: Some(caption_config(1000)),
            ..Default::default()
        };
        assert!(p.should_process(&result, &cfg));
    }

    #[test]
    fn masks_are_never_candidates() {
        let image = image_with(Some(2000), Some(2000), true);
        assert!(!image_is_caption_candidate(&image, 1_000));
    }

    #[test]
    fn small_images_are_skipped() {
        let image = image_with(Some(10), Some(10), false);
        assert!(!image_is_caption_candidate(&image, 1_000));
    }

    #[test]
    fn large_images_pass_threshold() {
        let image = image_with(Some(64), Some(64), false);
        assert!(image_is_caption_candidate(&image, 1_000));
    }

    #[test]
    fn unknown_dimensions_pass_through() {
        let image = image_with(None, None, false);
        assert!(image_is_caption_candidate(&image, 1_000));
    }

    #[test]
    fn preserve_keeps_existing_alt_text() {
        let mut image = image_with(None, None, false);
        image.description = Some("Author alt text".to_string());

        apply_caption_text(&mut image, "VLM caption", CaptionAltTextMode::Preserve);

        assert_eq!(image.description.as_deref(), Some("Author alt text"));
        assert_eq!(image.caption.as_deref(), Some("VLM caption"));
    }

    #[test]
    fn combine_joins_existing_alt_text_and_caption() {
        let mut image = image_with(None, None, false);
        image.description = Some("Author alt text".to_string());

        apply_caption_text(&mut image, "VLM caption", CaptionAltTextMode::Combine);

        assert_eq!(image.description.as_deref(), Some("Author alt text: VLM caption"));
        assert_eq!(image.caption.as_deref(), Some("VLM caption"));
    }

    #[test]
    fn replace_overwrites_existing_alt_text() {
        let mut image = image_with(None, None, false);
        image.description = Some("Picture 1".to_string());

        apply_caption_text(&mut image, "VLM caption", CaptionAltTextMode::Replace);

        assert_eq!(image.description.as_deref(), Some("VLM caption"));
        assert_eq!(image.caption.as_deref(), Some("VLM caption"));
    }

    #[test]
    fn all_modes_use_caption_when_alt_text_is_missing() {
        for mode in [
            CaptionAltTextMode::Preserve,
            CaptionAltTextMode::Combine,
            CaptionAltTextMode::Replace,
        ] {
            let mut image = image_with(None, None, false);

            apply_caption_text(&mut image, "VLM caption", mode);

            assert_eq!(image.description.as_deref(), Some("VLM caption"));
            assert_eq!(image.caption.as_deref(), Some("VLM caption"));
        }
    }

    #[test]
    fn a_failed_caption_call_keeps_its_usage() {
        let billed = crate::types::LlmUsage {
            source: "vlm_ocr".to_owned(),
            input_tokens: Some(7),
            ..Default::default()
        };
        let error = crate::llm::usage::with_usage(
            crate::XbergError::ocr_with_source("no content", std::io::Error::other("cause")),
            Some(billed),
        );
        let mut images = [image_with(None, None, false)];
        let mut usage = Vec::new();

        apply_caption_outcome(
            &mut ExtractedDocument::default(),
            &mut images,
            &mut usage,
            0,
            Err(error),
            CaptionAltTextMode::Preserve,
        );

        assert_eq!(usage.len(), 1);
        assert_eq!(usage[0].source, "captioning");
        assert_eq!(usage[0].input_tokens, Some(7));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn caption_tasks_use_the_operation_client() {
        use crate::llm::transport::scoped;
        use crate::llm::transport::test_client::{RecordingClient, provider};

        let client = RecordingClient::new("A red square");
        let (_server, llm) = provider("unused", 0).await;
        let mut config = caption_config(1000);
        config.llm = llm;
        let config = ExtractionConfig {
            captioning: Some(config),
            ..Default::default()
        };
        let mut result = ExtractedDocument {
            images: Some(vec![image_with(Some(64), Some(64), false)]),
            ..Default::default()
        };

        scoped(client.slot(), CaptioningProcessor.process(&mut result, &config))
            .await
            .expect("captioning succeeds");

        assert_eq!(client.sources(), ["vlm_ocr"]);
        let images = result.images.expect("images are kept");
        assert_eq!(images[0].caption.as_deref(), Some("A red square"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn max_images_limits_the_calls_and_says_what_was_skipped() {
        use crate::llm::transport::scoped;
        use crate::llm::transport::test_client::{RecordingClient, provider};

        let client = RecordingClient::new("A red square");
        let (_server, llm) = provider("unused", 0).await;
        let mut config = caption_config(1000);
        config.llm = llm;
        config.max_images = Some(2);
        let config = ExtractionConfig {
            captioning: Some(config),
            ..Default::default()
        };
        let small = image_with(Some(4), Some(4), false);
        let large = image_with(Some(64), Some(64), false);
        let mut result = ExtractedDocument {
            images: Some(vec![small, large.clone(), large.clone(), large]),
            ..Default::default()
        };

        scoped(client.slot(), CaptioningProcessor.process(&mut result, &config))
            .await
            .expect("captioning succeeds");

        assert_eq!(client.sources().len(), 2);
        let captioned: Vec<bool> = result
            .images
            .expect("images are kept")
            .iter()
            .map(|image| image.caption.is_some())
            .collect();
        assert_eq!(captioned, [false, true, true, false]);
        assert_eq!(result.processing_warnings.len(), 1);
        assert_eq!(
            result.processing_warnings[0].message,
            "captioned 2 of 3 images (max_images = 2)"
        );
    }

    #[tokio::test]
    async fn warns_when_no_images_extracted() {
        let p = CaptioningProcessor;
        let cfg = ExtractionConfig {
            captioning: Some(caption_config(1000)),
            ..Default::default()
        };
        let mut result = ExtractedDocument {
            content: "x".to_string(),
            mime_type: std::borrow::Cow::Borrowed("text/plain"),
            ..Default::default()
        };
        p.process(&mut result, &cfg).await.unwrap();
        let warnings = result.processing_warnings;
        assert!(
            warnings.iter().any(|w| w.source == "captioning"),
            "expected captioning warning when images is None; got: {warnings:?}"
        );
    }

    #[test]
    fn mime_mapping_covers_common_formats() {
        assert_eq!(mime_for_format("png"), "image/png");
        assert_eq!(mime_for_format("JPG"), "image/jpeg");
        assert_eq!(mime_for_format("jpeg"), "image/jpeg");
        assert_eq!(mime_for_format("webp"), "image/webp");
        assert_eq!(mime_for_format("tiff"), "image/tiff");
        assert_eq!(mime_for_format("bmp"), "image/bmp");
        assert_eq!(mime_for_format("gif"), "image/gif");
        assert_eq!(mime_for_format("unknown"), "image/png");
    }
}

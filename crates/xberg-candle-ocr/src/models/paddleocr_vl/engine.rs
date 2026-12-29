//! Top-level engine for PaddleOCR-VL model inference.
//!
//! Wraps the model and tokenizer for end-to-end OCR processing.

use candle_core::{DType, Device, Tensor};
use serde::{Deserialize, Serialize};
use tokenizers::Tokenizer;

use crate::error::Result;
use crate::models::image_processor::{DEFAULT_IMAGE_DECODE_BUDGET, decode_image_with_budget};
use crate::{CandleOcrError, CandleOcrOutput};

use super::config::{PaddleOCRVLConfig, PaddleOCRVLPreprocessorConfig};
use super::model::PaddleOCRVLModel;
use super::processor::PaddleOCRVLProcessor;

/// Most tokens one answer may add, whatever the size of the prompt: a large page's image tokens
/// must not shrink the room left for its text.
const MAX_NEW_TOKENS: usize = 4096;

/// Why PaddleOCR-VL stopped generating its answer.
#[doc(hidden)]
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaddleOcrVlStopReason {
    /// The model emitted its end token.
    EndOfAnswer,
    /// The decoder used its full new-token allowance.
    TokenLimit,
    /// The repeat guard detected and trimmed a degenerate tail.
    Repetition,
}

/// PaddleOCR-VL task selection.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PaddleOcrVlTask {
    /// Text recognition (OCR)
    #[default]
    Ocr,
    /// Table recognition
    Table,
    /// Formula recognition
    Formula,
    /// Chart recognition
    Chart,
}

impl PaddleOcrVlTask {
    /// Prompt text for this task as expected by the model.
    pub fn prompt(&self) -> &'static str {
        match self {
            PaddleOcrVlTask::Ocr => "OCR:",
            PaddleOcrVlTask::Table => "Table Recognition:",
            PaddleOcrVlTask::Formula => "Formula Recognition:",
            PaddleOcrVlTask::Chart => "Chart Recognition:",
        }
    }
}

impl std::fmt::Display for PaddleOcrVlTask {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self {
            PaddleOcrVlTask::Ocr => "ocr",
            PaddleOcrVlTask::Table => "table",
            PaddleOcrVlTask::Formula => "formula",
            PaddleOcrVlTask::Chart => "chart",
        };
        write!(f, "{}", name)
    }
}

/// PaddleOCR-VL inference engine.
#[cfg_attr(alef, alef(skip))]
#[allow(dead_code)]
pub struct PaddleOcrVlEngine {
    model: PaddleOCRVLModel,
    tokenizer: Tokenizer,
    config: PaddleOCRVLConfig,
    processor_config: PaddleOCRVLPreprocessorConfig,
    processor: PaddleOCRVLProcessor,
    task: PaddleOcrVlTask,
    device: Device,
    dtype: DType,
    bos_token_id: u32,
    eos_token_id: u32,
}

impl PaddleOcrVlEngine {
    /// Create a new PaddleOCR-VL engine for the given task and device.
    ///
    /// # Arguments
    /// * `model_path` - Path to model directory containing config.json, tokenizer.json, and weights
    /// * `task` - OCR task (Ocr, Table, Formula, Chart)
    /// * `device` - Candle device (CPU, CUDA, Metal)
    /// * `dtype` - Data type (F32, F16, BF16)
    #[doc(hidden)]
    pub fn new(model_path: &str, task: PaddleOcrVlTask, device: Device, dtype: DType) -> Result<Self> {
        let config_file = std::path::Path::new(model_path).join("config.json");
        let config_str = std::fs::read_to_string(&config_file)
            .map_err(|e| CandleOcrError::ModelLoadFailed(format!("Read config: {}", e)))?;
        let config: PaddleOCRVLConfig = serde_json::from_str(&config_str)
            .map_err(|e| CandleOcrError::ModelLoadFailed(format!("Parse config: {}", e)))?;

        let processor_config_file = std::path::Path::new(model_path).join("preprocessor_config.json");
        let processor_config_str = std::fs::read_to_string(&processor_config_file)
            .map_err(|e| CandleOcrError::ModelLoadFailed(format!("Read preprocessor_config: {}", e)))?;
        let processor_config: PaddleOCRVLPreprocessorConfig = serde_json::from_str(&processor_config_str)
            .map_err(|e| CandleOcrError::ModelLoadFailed(format!("Parse preprocessor_config: {}", e)))?;

        let tokenizer_file = std::path::Path::new(model_path).join("tokenizer.json");
        let tokenizer = Tokenizer::from_file(&tokenizer_file)
            .map_err(|e| CandleOcrError::Tokenizer(format!("Load tokenizer: {}", e)))?;

        let model_file = {
            let safetensors_path = std::path::Path::new(model_path).join("model.safetensors");
            let bin_path = std::path::Path::new(model_path).join("pytorch_model.bin");

            if safetensors_path.exists() {
                safetensors_path
            } else if bin_path.exists() {
                bin_path
            } else {
                return Err(CandleOcrError::ModelLoadFailed(
                    "No model weights found (expected model.safetensors or pytorch_model.bin)".to_string(),
                ));
            }
        };

        tracing::debug!("Loading weights from {:?}", model_file);

        let vb = if model_file.extension().is_some_and(|ext| ext == "bin") {
            candle_nn::VarBuilder::from_pth(&model_file, dtype, &device)
                .map_err(|e| CandleOcrError::ModelLoadFailed(format!("Load pth: {}", e)))?
        } else {
            #[allow(unsafe_code)]
            // SAFETY: maps the downloaded safetensors file read-only. Nothing in xberg modifies the
            // cache file while the model is alive; a concurrent truncation by another process would
            // fault with SIGBUS on a later read, the contract of memory-mapped weights. ~keep
            unsafe {
                candle_nn::VarBuilder::from_mmaped_safetensors(&[&model_file], dtype, &device)
                    .map_err(|e| CandleOcrError::ModelLoadFailed(format!("Load safetensors: {}", e)))?
            }
        };

        let model = PaddleOCRVLModel::new(config.clone(), vb)
            .map_err(|e| CandleOcrError::ModelLoadFailed(format!("Model init: {}", e)))?;

        let bos_token_id = tokenizer.token_to_id("<|begin_of_sentence|>").unwrap_or(1);
        let eos_token_id = tokenizer
            .token_to_id("</s>")
            .or_else(|| tokenizer.token_to_id("<|end_of_sentence|>"))
            .or_else(|| tokenizer.token_to_id("<|endoftext|>"))
            .unwrap_or(2);

        tracing::debug!(bos_token_id, eos_token_id, "Resolved PaddleOCR-VL special tokens");

        let processor = PaddleOCRVLProcessor::new(processor_config.clone(), &device, dtype)?;

        Ok(PaddleOcrVlEngine {
            model,
            tokenizer,
            config,
            processor_config,
            processor,
            task,
            device,
            dtype,
            bos_token_id,
            eos_token_id,
        })
    }

    /// Process an image and return the recognized text as markdown.
    ///
    /// The encoded input, decoding, and immediate RGB conversion use a 100 MiB
    /// budget. Resize and inference allocate separately. Decode failures, including
    /// budget violations, return [`CandleOcrError::Image`]. Use
    /// [`Self::process_rgb_image`] for an RGB raster decoded under your own budget.
    pub fn process_image(&mut self, image_bytes: &[u8]) -> Result<CandleOcrOutput> {
        tracing::debug!(image_size = image_bytes.len(), task = %self.task, "PaddleOCR-VL: starting inference");
        let img = decode_image_with_budget(image_bytes, DEFAULT_IMAGE_DECODE_BUDGET, true)?;
        self.process_rgb_image(img.into_rgb8())
    }

    /// Run recognition on an RGB raster already decoded and budgeted by the caller.
    pub fn process_rgb_image(&mut self, img: image::RgbImage) -> Result<CandleOcrOutput> {
        self.process_rgb_image_with_task(img, self.task, &|| false)
    }

    /// Run recognition with `task`'s prompt instead of the task the engine was built with.
    ///
    /// The task only selects the prompt; the weights are the same for every task, so one engine
    /// serves all of them.
    ///
    /// `should_stop` is asked before each generated token; once it returns `true` the call fails
    /// with [`CandleOcrError::Cancelled`].
    pub fn process_rgb_image_with_task(
        &mut self,
        img: image::RgbImage,
        task: PaddleOcrVlTask,
        should_stop: &(dyn Fn() -> bool + Sync),
    ) -> Result<CandleOcrOutput> {
        self.process_rgb_image_with_task_and_stop_reason(img, task, should_stop)
            .map(|(output, _)| output)
    }

    /// Run recognition and report the terminal reason separately from the compatible output.
    #[doc(hidden)]
    #[cfg_attr(alef, alef(skip))]
    pub fn process_rgb_image_with_task_and_stop_reason(
        &mut self,
        img: image::RgbImage,
        task: PaddleOcrVlTask,
        should_stop: &(dyn Fn() -> bool + Sync),
    ) -> Result<(CandleOcrOutput, PaddleOcrVlStopReason)> {
        let (img_width, img_height) = (img.width(), img.height());
        tracing::debug!(width = img_width, height = img_height, "PaddleOCR-VL: image dimensions");

        let (img_mean, img_std) = self.image_mean_std_tensors()?;

        let dyn_img = image::DynamicImage::ImageRgb8(img);
        let pixel_values = self.processor.process_img(&dyn_img, &img_mean, &img_std)?;
        let (pixel_values, grid_thw) = self.processor.process_vision_tensor(&pixel_values)?;

        let grid_vec = grid_thw
            .to_vec2::<u32>()
            .map_err(|e| CandleOcrError::InferenceFailed(format!("Grid shape: {}", e)))?;
        let g = &grid_vec[0];
        let h_patches = g[1] as usize;
        let w_patches = g[2] as usize;
        let spatial_merge = self.config.vision_config.spatial_merge_size;
        let num_image_tokens = (h_patches / spatial_merge) * (w_patches / spatial_merge);

        tracing::debug!(
            h_patches = h_patches,
            w_patches = w_patches,
            spatial_merge = spatial_merge,
            num_image_tokens = num_image_tokens,
            "PaddleOCR-VL: grid dimensions"
        );

        let input_ids = self.build_input_tokens(num_image_tokens, task)?;

        tracing::debug!("PaddleOCR-VL: clearing cache and starting generation");
        self.model.clear_kv_cache();

        let (generated_tokens, stop_reason) = self.generate(&input_ids, &pixel_values, &grid_thw, should_stop)?;

        let output_text = self
            .tokenizer
            .decode(&generated_tokens, true)
            .map_err(|e| CandleOcrError::Tokenizer(format!("Decode: {}", e)))?;

        let output_trimmed = output_text.trim().to_string();
        if output_trimmed.is_empty() {
            tracing::warn!(num_tokens = generated_tokens.len(), "PaddleOCR-VL: output is empty");
        } else {
            tracing::debug!(
                text_len = output_trimmed.len(),
                num_tokens = generated_tokens.len(),
                "PaddleOCR-VL: decoding complete"
            );
        }

        let output = CandleOcrOutput {
            content: output_trimmed,
            is_structured_markdown: true,
            confidence: None,
            output_repaired: false,
            truncated: stop_reason != PaddleOcrVlStopReason::EndOfAnswer,
        };
        Ok((output, stop_reason))
    }

    /// Per-channel mean/std tensors, shaped `(3, 1, 1)`, from `processor_config`. Split out of
    /// [`Self::process_image`] to keep that function under the workspace line-count limit. ~keep
    fn image_mean_std_tensors(&self) -> Result<(Tensor, Tensor)> {
        let img_mean = Tensor::new(
            &[[
                self.processor_config.image_mean[0] as f32,
                self.processor_config.image_mean[1] as f32,
                self.processor_config.image_mean[2] as f32,
            ]],
            &self.device,
        )
        .map_err(|e| CandleOcrError::InferenceFailed(format!("Mean tensor: {}", e)))?
        .reshape((3, 1, 1))
        .map_err(|e| CandleOcrError::InferenceFailed(format!("Reshape mean: {}", e)))?;

        let img_std = Tensor::new(
            &[[
                self.processor_config.image_std[0] as f32,
                self.processor_config.image_std[1] as f32,
                self.processor_config.image_std[2] as f32,
            ]],
            &self.device,
        )
        .map_err(|e| CandleOcrError::InferenceFailed(format!("Std tensor: {}", e)))?
        .reshape((3, 1, 1))
        .map_err(|e| CandleOcrError::InferenceFailed(format!("Reshape std: {}", e)))?;

        Ok((img_mean, img_std))
    }

    /// Build input token tensor for the given task and number of image tokens.
    fn build_input_tokens(&self, num_image_tokens: usize, task: PaddleOcrVlTask) -> Result<Tensor> {
        let user_prefix = "User: ";
        let task_text = task.prompt();
        let assistant_prefix = "\nAssistant: ";

        let user_encoding = self
            .tokenizer
            .encode(user_prefix, false)
            .map_err(|e| CandleOcrError::Tokenizer(format!("Encode user: {}", e)))?;
        let task_encoding = self
            .tokenizer
            .encode(task_text, false)
            .map_err(|e| CandleOcrError::Tokenizer(format!("Encode task: {}", e)))?;
        let assistant_encoding = self
            .tokenizer
            .encode(assistant_prefix, false)
            .map_err(|e| CandleOcrError::Tokenizer(format!("Encode assistant: {}", e)))?;

        let mut input_ids: Vec<u32> = vec![self.bos_token_id];
        input_ids.extend(user_encoding.get_ids());
        input_ids.push(self.config.vision_start_token_id);
        input_ids.extend(vec![self.config.image_token_id; num_image_tokens]);
        if let Some(vision_end_token_id) = self.config.vision_end_token_id {
            input_ids.push(vision_end_token_id);
        }
        input_ids.extend(task_encoding.get_ids());
        input_ids.extend(assistant_encoding.get_ids());

        let tensor = Tensor::new(input_ids.as_slice(), &self.device)
            .map_err(|e| CandleOcrError::InferenceFailed(format!("Input tensor: {}", e)))?
            .unsqueeze(0)
            .map_err(|e| CandleOcrError::InferenceFailed(format!("Unsqueeze: {}", e)))?;

        Ok(tensor)
    }

    /// Generate tokens using the model (greedy decoding with KV cache).
    ///
    /// Prefills once with the full prompt (vision features injected), then feeds
    /// each new token back through the cached decode path at its absolute
    /// position. Returns only the newly generated tokens, so decoding the
    /// result never echoes the prompt.
    fn generate(
        &mut self,
        input_ids: &Tensor,
        pixel_values: &Tensor,
        grid_thw: &Tensor,
        should_stop: &(dyn Fn() -> bool + Sync),
    ) -> Result<(Vec<u32>, PaddleOcrVlStopReason)> {
        let (prompt_tokens, logits) = self.prefill(input_ids, pixel_values, grid_thw, should_stop)?;
        self.decode_loop(logits, prompt_tokens.len(), MAX_NEW_TOKENS, should_stop)
    }

    /// Build the image-token mask and cache positions, then run the prefill forward pass over
    /// the full prompt. Returns `(prompt_tokens, initial_logits)`. Split out of
    /// [`Self::generate`] to keep that function under the workspace line-count limit. ~keep
    fn prefill(
        &mut self,
        input_ids: &Tensor,
        pixel_values: &Tensor,
        grid_thw: &Tensor,
        should_stop: &(dyn Fn() -> bool + Sync),
    ) -> Result<(Vec<u32>, Tensor)> {
        let prompt_tokens = input_ids
            .to_vec2::<u32>()
            .map_err(|e| CandleOcrError::InferenceFailed(format!("Input to_vec2: {}", e)))?
            .into_iter()
            .next()
            .ok_or_else(|| CandleOcrError::InferenceFailed("Empty input".to_string()))?;
        let prompt_len = prompt_tokens.len();

        tracing::debug!(
            initial_tokens = prompt_len,
            max_new_tokens = MAX_NEW_TOKENS,
            eos_token = self.eos_token_id,
            "PaddleOCR-VL: starting greedy decoding"
        );

        let image_mask: Vec<u32> = prompt_tokens
            .iter()
            .map(|&token| u32::from(token == self.config.image_token_id))
            .collect();
        let image_mask = Tensor::new(image_mask.as_slice(), &self.device)
            .map_err(|e| CandleOcrError::InferenceFailed(format!("Mask tensor: {}", e)))?
            .unsqueeze(0)
            .map_err(|e| CandleOcrError::InferenceFailed(format!("Unsqueeze mask: {}", e)))?;

        let cache_position = Tensor::arange(0u32, prompt_len as u32, &self.device)
            .map_err(|e| CandleOcrError::InferenceFailed(format!("Cache position: {}", e)))?;

        let logits = self
            .model
            .forward(
                input_ids,
                Some(pixel_values),
                Some(grid_thw),
                Some(&image_mask),
                Some(&cache_position),
                0,
                should_stop,
            )
            .map_err(|e| match e {
                CandleOcrError::Cancelled => e,
                other => CandleOcrError::InferenceFailed(format!("Forward: {}", other)),
            })?;

        Ok((prompt_tokens, logits))
    }

    /// Greedy-decode from `logits`, feeding each sampled token back through the cached forward
    /// pass, until EOS, a degenerate repeat, or `max_new_tokens`. Split out of
    /// [`Self::generate`] to keep that function under the workspace line-count limit. ~keep
    fn decode_loop(
        &mut self,
        mut logits: Tensor,
        prompt_len: usize,
        max_new_tokens: usize,
        should_stop: &(dyn Fn() -> bool + Sync),
    ) -> Result<(Vec<u32>, PaddleOcrVlStopReason)> {
        let mut generated: Vec<u32> = Vec::new();

        for step in 0..max_new_tokens {
            crate::error::check_stop(should_stop)?;
            let next_token = logits
                .argmax(candle_core::D::Minus1)
                .map_err(|e| CandleOcrError::InferenceFailed(format!("Argmax: {}", e)))?
                .squeeze(1)
                .map_err(|e| CandleOcrError::InferenceFailed(format!("Squeeze seq: {}", e)))?
                .squeeze(0)
                .map_err(|e| CandleOcrError::InferenceFailed(format!("Squeeze batch: {}", e)))?
                .to_scalar::<u32>()
                .map_err(|e| CandleOcrError::InferenceFailed(format!("Token scalar: {}", e)))?;

            generated.push(next_token);

            if step < 5 {
                tracing::trace!(
                    step = step,
                    token = next_token,
                    num_tokens = generated.len(),
                    "PaddleOCR-VL: decode iteration"
                );
            }

            if let Some(reason) = stop_after_token(&mut generated, self.eos_token_id, step + 1 == max_new_tokens) {
                return Ok((generated, reason));
            }

            let next_input = Tensor::new(&[next_token], &self.device)
                .map_err(|e| CandleOcrError::InferenceFailed(format!("Next token tensor: {}", e)))?
                .unsqueeze(0)
                .map_err(|e| CandleOcrError::InferenceFailed(format!("Unsqueeze next: {}", e)))?;

            logits = self
                .model
                .forward(&next_input, None, None, None, None, prompt_len + step, should_stop)
                .map_err(|e| CandleOcrError::InferenceFailed(format!("Forward step {}: {}", step, e)))?;
        }

        Ok((generated, PaddleOcrVlStopReason::TokenLimit))
    }
}

/// Preserve EOS, repetition, then budget precedence, including on the last allowed token.
fn stop_after_token(generated: &mut Vec<u32>, eos: u32, at_limit: bool) -> Option<PaddleOcrVlStopReason> {
    let next_token = *generated.last()?;
    let step = generated.len() - 1;
    if next_token == eos {
        tracing::debug!(step, num_tokens = generated.len(), "PaddleOCR-VL: reached EOS token");
        return Some(PaddleOcrVlStopReason::EndOfAnswer);
    }
    if let Some(period) = crate::generation::stop_if_degenerate(generated) {
        tracing::warn!(period, step, "PaddleOCR-VL: degenerate repetition, stopping");
        return Some(PaddleOcrVlStopReason::Repetition);
    }
    at_limit.then_some(PaddleOcrVlStopReason::TokenLimit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_stop_reasons_include_precedence_on_the_last_step() {
        let eos = 2;
        let mut tokens = vec![5, 6];
        assert_eq!(stop_after_token(&mut tokens, eos, false), None);
        assert_eq!(
            stop_after_token(&mut tokens, eos, true),
            Some(PaddleOcrVlStopReason::TokenLimit)
        );
        assert_eq!(tokens, [5, 6]);

        let mut repeat = vec![7; crate::generation::REPEAT_GUARD_WINDOW];
        assert_eq!(
            stop_after_token(&mut repeat, eos, true),
            Some(PaddleOcrVlStopReason::Repetition)
        );
        assert_eq!(repeat, [7]);

        let mut ended = vec![eos; crate::generation::REPEAT_GUARD_WINDOW];
        assert_eq!(
            stop_after_token(&mut ended, eos, true),
            Some(PaddleOcrVlStopReason::EndOfAnswer)
        );
        assert_eq!(ended.len(), crate::generation::REPEAT_GUARD_WINDOW);
    }

    #[test]
    fn test_task_prompt() {
        assert_eq!(PaddleOcrVlTask::Ocr.prompt(), "OCR:");
        assert_eq!(PaddleOcrVlTask::Table.prompt(), "Table Recognition:");
        assert_eq!(PaddleOcrVlTask::Formula.prompt(), "Formula Recognition:");
        assert_eq!(PaddleOcrVlTask::Chart.prompt(), "Chart Recognition:");
    }

    #[test]
    fn test_task_display() {
        assert_eq!(PaddleOcrVlTask::Ocr.to_string(), "ocr");
        assert_eq!(PaddleOcrVlTask::Table.to_string(), "table");
        assert_eq!(PaddleOcrVlTask::Formula.to_string(), "formula");
        assert_eq!(PaddleOcrVlTask::Chart.to_string(), "chart");
    }

    /// Each `PaddleOcrVlTask` variant serializes to the expected lowercase string
    /// and deserializes back to the same variant (round-trip fidelity).
    #[test]
    fn paddle_ocr_vl_task_all_variants_serde_round_trip() {
        let cases: &[(PaddleOcrVlTask, &str)] = &[
            (PaddleOcrVlTask::Ocr, "\"ocr\""),
            (PaddleOcrVlTask::Table, "\"table\""),
            (PaddleOcrVlTask::Formula, "\"formula\""),
            (PaddleOcrVlTask::Chart, "\"chart\""),
        ];

        for (variant, expected_json) in cases {
            let serialized = serde_json::to_string(variant).unwrap_or_else(|e| panic!("serialize {:?}: {e}", variant));
            assert_eq!(
                serialized, *expected_json,
                "PaddleOcrVlTask::{:?} should serialize to {expected_json}",
                variant
            );

            let decoded: PaddleOcrVlTask =
                serde_json::from_str(&serialized).unwrap_or_else(|e| panic!("deserialize {:?}: {e}", variant));
            assert_eq!(
                decoded, *variant,
                "PaddleOcrVlTask::{:?} should round-trip through serde",
                variant
            );
        }
    }

    /// `PaddleOcrVlTask` derives `Default` and `Copy`; verify the default is `Ocr`.
    #[test]
    fn paddle_ocr_vl_task_default_is_ocr() {
        assert_eq!(
            PaddleOcrVlTask::default(),
            PaddleOcrVlTask::Ocr,
            "Default PaddleOcrVlTask should be Ocr"
        );
    }
}

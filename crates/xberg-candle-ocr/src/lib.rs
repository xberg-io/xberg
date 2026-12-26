//! # xberg-candle-ocr
//!
//! Candle-based VLM OCR engines for Xberg. Pure-Rust transformer OCR.
//!
//! Implementation detail of `xberg`: no stability guarantee outside the items `xberg` uses.
//!
//! ## Per-model sub-features
//!
//! - `trocr` — Microsoft TrOCR (printed and handwritten variants). **Line-level
//!   only**: TrOCR is trained to recognise a single line of text per image and
//!   produces poor output on full-page documents. Combine with a text-detection
//!   step (e.g. PaddleOCR's text detector) that crops text regions before
//!   handing each crop to TrOCR.
//! - `paddleocr-vl` — PaddleOCR-VL 0.9B vision-language model. Full-page
//!   multi-task: OCR, tables, formulas, charts. Emits markdown directly.
//! - `glm-ocr` — Z.ai GLM-OCR 0.9B vision-language model (CogViT + GLM-4 +
//!   Multi-Token Prediction). Full-page multi-task: OCR, tables, formulas,
//!   charts, key-information extraction. Emits markdown directly.
//! - `deepseek-ocr` — DeepSeek-OCR vision-language model. Full-page, loaded from
//!   a local model directory.
//!
//! ## Device acceleration
//!
//! Pass-through features to candle: `cuda`, `metal`, `mkl`, `accelerate`.

#![deny(clippy::print_stdout, clippy::print_stderr)]
#![cfg_attr(test, allow(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro))]
#![allow(clippy::too_many_arguments)]

/// Hash of this crate's sources, which `xberg` mixes into its extraction cache keys.
#[doc(hidden)]
pub const SOURCE_HASH: &str = env!("XBERG_SOURCE_HASH");

#[cfg(any(feature = "trocr", feature = "glm-ocr"))]
#[doc(hidden)]
pub mod artifacts;
pub mod device;
pub mod error;
#[cfg(any(
    test,
    all(feature = "trocr", not(target_arch = "wasm32")),
    feature = "paddleocr-vl",
    feature = "glm-ocr",
    feature = "deepseek-ocr"
))]
pub(crate) mod generation;
pub mod models;
#[cfg(any(feature = "deepseek-ocr", feature = "paddleocr-vl", feature = "glm-ocr"))]
pub(crate) mod vendor;

/// Most vision patches either full-page engine encodes for one image.
///
/// Vision attention is unmasked and eager, so a 16-head layer holds three
/// `16 x N x N` tensors at once: `192 * N * N` bytes in f32. At 9216 patches
/// (a 1344x1344 image with 14-pixel patches) that is about 16 GiB in f32 and
/// 8 GiB in f16.
#[cfg(any(feature = "paddleocr-vl", feature = "glm-ocr"))]
pub(crate) const MAX_VISION_PATCHES: usize = 9_216;

/// Lower a preprocessor's `(min_pixels, max_pixels)` so that a resize cannot
/// yield more than [`MAX_VISION_PATCHES`] patches. The minimum stays well below
/// the maximum because upscaling rounds each side up.
#[cfg(any(feature = "paddleocr-vl", feature = "glm-ocr"))]
pub(crate) fn bounded_pixel_budget(patch_size: usize, min_pixels: usize, max_pixels: usize) -> (usize, usize) {
    let cap = MAX_VISION_PATCHES.saturating_mul(patch_size.saturating_mul(patch_size));
    let max_pixels = max_pixels.min(cap);
    (min_pixels.min(max_pixels / 4), max_pixels)
}

pub use device::DevicePreference;
pub use error::{CandleOcrError, Result};

#[cfg(not(target_arch = "wasm32"))]
#[doc(hidden)]
pub use candle_core::{DType, Device};

/// Output produced by a candle OCR engine for a single image.
#[derive(Debug, Clone)]
pub struct CandleOcrOutput {
    /// Recognised content. For VLM backends this is markdown; for TrOCR it is plain text.
    pub content: String,
    /// True if `content` is markdown (and the extraction pipeline should skip
    /// layout-reconstruction stages).
    pub is_structured_markdown: bool,
    /// Optional model-emitted confidence in `[0.0, 1.0]`. `None` if the model
    /// does not expose token-level confidences.
    pub confidence: Option<f32>,
    /// True if the engine changed what the model wrote: it stopped a looping table or closed a
    /// table cut off before the end of the answer.
    pub output_repaired: bool,
    /// True if decoding stopped before the model ended its answer (token limit or repetition
    /// guard), so text may be missing from the end of `content`.
    pub truncated: bool,
}

/// Whether decoding stopped before the model emitted one of its `end_ids`.
#[cfg(any(
    feature = "trocr",
    feature = "paddleocr-vl",
    feature = "glm-ocr",
    feature = "deepseek-ocr"
))]
pub(crate) fn stopped_early(generated: &[u32], end_ids: &[u32]) -> bool {
    generated.last().is_none_or(|id| !end_ids.contains(id))
}

#[cfg(all(
    test,
    any(
        feature = "trocr",
        feature = "paddleocr-vl",
        feature = "glm-ocr",
        feature = "deepseek-ocr"
    )
))]
mod tests {
    use super::stopped_early;

    #[test]
    fn an_answer_without_its_end_token_stopped_early() {
        assert!(!stopped_early(&[5, 6, 2], &[2, 3]));
        assert!(stopped_early(&[5, 2, 6], &[2, 3]));
        assert!(stopped_early(&[], &[2]));
    }
}

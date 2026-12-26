//! Subset of jhqxxx/aha (Apache-2.0) tailored to xberg's three VLM-OCR backends.
//!
//! Modified by Xberg from the upstream aha source; the changes are listed in repo-root
//! `ATTRIBUTIONS.md` § jhqxxx/aha (Modifications).
//!
//! See repo-root `ATTRIBUTIONS.md` § jhqxxx/aha for full attribution,
//! modifications, and license compatibility notes.

#[cfg(any(feature = "deepseek-ocr", feature = "paddleocr-vl"))]
pub mod blocks;
#[cfg(feature = "deepseek-ocr")]
pub mod image;
#[cfg(feature = "paddleocr-vl")]
pub mod interpolate;
pub mod modules;
#[cfg(feature = "deepseek-ocr")]
pub mod qwen2;
#[cfg(any(feature = "deepseek-ocr", feature = "paddleocr-vl"))]
pub mod rope;

#[cfg(feature = "deepseek-ocr")]
use candle_core::Tensor;

#[cfg(feature = "deepseek-ocr")]
use crate::error::Result;

// ---------------------------------------------------------------------------
// MultiModalData
// ---------------------------------------------------------------------------

#[cfg(feature = "deepseek-ocr")]
/// Multimodal side-data passed to [`InferenceModel::forward_initial`].
///
/// Each model uses a different set of tensors; they are stored positionally and
/// the concrete `forward_initial` impl indexes into them in the expected order.
#[derive(Clone, Debug)]
pub struct MultiModalData {
    /// Ordered collection of optional tensors (pixel values, grids, masks, …).
    pub data_vec: Vec<Option<Tensor>>,
}

#[cfg(feature = "deepseek-ocr")]
impl MultiModalData {
    /// Create a new [`MultiModalData`] from an ordered list of optional tensors.
    #[must_use]
    pub fn new(data_vec: Vec<Option<Tensor>>) -> Self {
        Self { data_vec }
    }
}

// ---------------------------------------------------------------------------
// InferenceModel trait
// ---------------------------------------------------------------------------

#[cfg(feature = "deepseek-ocr")]
/// Autoregressive inference interface of DeepSeek-OCR.
///
/// Implementors hold their own KV cache and expose a two-phase forward pass:
/// an initial pass that handles multimodal inputs, then a decode loop that
/// repeatedly calls [`forward_step`].
pub trait InferenceModel {
    /// Initial forward pass — incorporates multimodal side-data (images, grids,
    /// masks) in addition to token embeddings.
    ///
    /// The default implementation ignores `data` and delegates to
    /// [`forward_step`], so existing implementors remain source-compatible.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::CandleOcrError`] on any inference failure.
    fn forward_initial(&mut self, input_ids: &Tensor, seqlen_offset: usize, data: MultiModalData) -> Result<Tensor> {
        let _ = data;
        self.forward_step(input_ids, seqlen_offset)
    }

    /// Decode step — pure-token autoregressive forward pass (no image inputs).
    ///
    /// Called repeatedly after [`forward_initial`] during beam search or
    /// greedy decoding.
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::CandleOcrError`] on any inference failure.
    fn forward_step(&mut self, input_ids: &Tensor, seqlen_offset: usize) -> Result<Tensor>;

    /// Token ids that signal end-of-generation for this model.
    fn stop_token_ids(&self) -> Vec<u32>;
}

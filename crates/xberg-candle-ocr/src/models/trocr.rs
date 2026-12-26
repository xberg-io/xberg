//! TrOCR model implementation: Microsoft's transformer-based OCR engine.
//!
//! TrOCR is an encoder-decoder model that achieves strong text recognition
//! on both printed and handwritten documents. The encoder is a BEiT vision
//! transformer, and the decoder is a RoBERTa-based sequence-to-sequence model.
//!
//! Supported variants:
//! - `base-printed` (default): ~330M params, optimized for printed text
//! - `large-printed`: higher accuracy, slower inference
//! - `base-handwritten`: tuned for handwritten text
//! - `large-handwritten`: high-quality handwritten text recognition
//! - `large-handwritten-german`: German handwriting (`fhswf/TrOCR_german_handwritten`, AFL-3.0)

#![cfg_attr(target_arch = "wasm32", allow(dead_code))]

use serde::{Deserialize, Serialize};

use crate::artifacts::{ArtifactRequest, ResolveArtifact};
use crate::error::Result;
#[cfg(not(target_arch = "wasm32"))]
use crate::models::image_processor::{DEFAULT_IMAGE_DECODE_BUDGET, ImageProcessor};
use crate::{CandleOcrError, CandleOcrOutput};

#[cfg(not(target_arch = "wasm32"))]
use candle_core::{DType, Device, Tensor};
#[cfg(not(target_arch = "wasm32"))]
use candle_nn::VarBuilder;
#[cfg(not(target_arch = "wasm32"))]
use candle_transformers::models::{trocr, vit};
#[cfg(not(target_arch = "wasm32"))]
use parking_lot::Mutex;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::Arc;
#[cfg(not(target_arch = "wasm32"))]
use tokenizers::Tokenizer;

/// The one tokenizer every variant loads; see `load_shared_tokenizer`.
const SHARED_TOKENIZER: ArtifactRequest<'static> = ArtifactRequest {
    repo_id: "ToluClassics/candle-trocr-tokenizer",
    filename: "tokenizer.json",
    revision: "7253d6cb8df4b0beed072ff65092a90f22f98a89",
    sha256: "2f1a555a1ee93656b4e6f67aa75d492a843c225e5ef754bae24c36bd85851cd7",
};

/// Every checksum-pinned file the TrOCR variants load.
#[doc(hidden)]
pub fn pinned_artifacts() -> Vec<ArtifactRequest<'static>> {
    [
        TrocrVariant::BasePrinted,
        TrocrVariant::LargePrinted,
        TrocrVariant::BaseHandwritten,
        TrocrVariant::LargeHandwritten,
        TrocrVariant::LargeHandwrittenGerman,
    ]
    .into_iter()
    .flat_map(|variant| {
        [
            ("model.safetensors", variant.model_sha256()),
            ("config.json", variant.config_sha256()),
        ]
        .map(|(filename, sha256)| ArtifactRequest {
            repo_id: variant.repo_id(),
            filename,
            revision: variant.revision(),
            sha256,
        })
    })
    .chain([SHARED_TOKENIZER])
    .collect()
}

/// TrOCR model variant selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[derive(Default)]
pub enum TrocrVariant {
    /// Base printed text model (330M params) — recommended default
    #[default]
    BasePrinted,
    /// Large printed text model (555M params) — higher accuracy, slower
    LargePrinted,
    /// Base handwritten text model (330M params)
    BaseHandwritten,
    /// Large handwritten text model (555M params)
    LargeHandwritten,
    /// German handwritten text model (555M params, AFL-3.0)
    LargeHandwrittenGerman,
}

impl TrocrVariant {
    /// HuggingFace repository ID for this variant.
    pub fn repo_id(&self) -> &'static str {
        match self {
            TrocrVariant::BasePrinted => "microsoft/trocr-base-printed",
            TrocrVariant::LargePrinted => "microsoft/trocr-large-printed",
            TrocrVariant::BaseHandwritten => "microsoft/trocr-base-handwritten",
            TrocrVariant::LargeHandwritten => "microsoft/trocr-large-handwritten",
            TrocrVariant::LargeHandwrittenGerman => "fhswf/TrOCR_german_handwritten",
        }
    }

    /// Immutable Hugging Face revision for this variant.
    ///
    /// Some safetensors conversions originated on PR refs; pinning the resolved
    /// commits prevents those mutable refs from changing beneath the cache.
    pub fn revision(&self) -> &'static str {
        match self {
            TrocrVariant::BasePrinted => "24216f24cd78fe1a9c8b4e6e4565aec5c9220e63",
            TrocrVariant::LargePrinted => "9ff792d8e7c22061f2ee67e1ed2246b1f9ef1e98",
            TrocrVariant::BaseHandwritten => "47db63bbc18d32eca4cb813eb7728c891903e289",
            TrocrVariant::LargeHandwritten => "f07eb3a73a9b06a73141dba2ae1f1671c5c346af",
            TrocrVariant::LargeHandwrittenGerman => "f43d8831af99105e9dbb718fcfc8373c0010174d",
        }
    }

    /// The `(repository, revision, file)` of every Hub file a load of this variant reads.
    pub fn hub_files(&self) -> [(&'static str, &'static str, &'static str); 3] {
        [
            (self.repo_id(), self.revision(), "model.safetensors"),
            (self.repo_id(), self.revision(), "config.json"),
            (
                SHARED_TOKENIZER.repo_id,
                SHARED_TOKENIZER.revision,
                SHARED_TOKENIZER.filename,
            ),
        ]
    }

    /// Backward-compatible alias for [`Self::revision`].
    pub fn branch(&self) -> &'static str {
        self.revision()
    }

    fn model_sha256(&self) -> &'static str {
        match self {
            TrocrVariant::BasePrinted => "1cf4a6eedab26afaaf505f1c7f73d9634944924dbd1ed049d569db98039cd596",
            TrocrVariant::LargePrinted => "8d770e31b1d58a033bd023ddd5790764c78fc2ab8074c605c49bba1c4a938616",
            TrocrVariant::BaseHandwritten => "25a40cddc7e6120140a3d5b9e3dd3878a92ada7b4f312953ab22edc19c2a5acc",
            TrocrVariant::LargeHandwritten => "21b96861916e0c021488df17d90f33bef7d298f0bce464f8ff0ab1bd345b4e70",
            TrocrVariant::LargeHandwrittenGerman => "de633614afb8b25f625c7c9d8596e33cb6eb71a4854bd5e3d1acd767483f5bae",
        }
    }

    fn config_sha256(&self) -> &'static str {
        match self {
            TrocrVariant::BasePrinted => "5bda1deab455661feb3d91906656e5600e2ca520d5c00a2a03836614b850c93e",
            TrocrVariant::LargePrinted => "9fd06abe8e2b3b835968210cfaccbed6b8f5698ab3fe9743fa2ac021b69f2028",
            TrocrVariant::BaseHandwritten => "4c779f24e063c437c3dafd5b2e6c9f59f2fa2bd1dbb4ae6a30153bbbbf19e647",
            TrocrVariant::LargeHandwritten => "4e4b5be06883d2dcceb299c717dfc96c3853b85e4f62393eac649183b923c5ec",
            TrocrVariant::LargeHandwrittenGerman => "9ed8f8e93a3c813adfc4bd0b386f874d436d9df013bd86e06da99c56d93e2864",
        }
    }

    /// Brief description of this variant.
    pub fn description(&self) -> &'static str {
        match self {
            TrocrVariant::BasePrinted => "Printed text (330M params)",
            TrocrVariant::LargePrinted => "Printed text (555M params)",
            TrocrVariant::BaseHandwritten => "Handwritten text (330M params)",
            TrocrVariant::LargeHandwritten => "Handwritten text (555M params)",
            TrocrVariant::LargeHandwrittenGerman => "German handwritten text (555M params, AFL-3.0)",
        }
    }
}

impl std::fmt::Display for TrocrVariant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self {
            TrocrVariant::BasePrinted => "base-printed",
            TrocrVariant::LargePrinted => "large-printed",
            TrocrVariant::BaseHandwritten => "base-handwritten",
            TrocrVariant::LargeHandwritten => "large-handwritten",
            TrocrVariant::LargeHandwrittenGerman => "large-handwritten-german",
        };
        write!(f, "{}", name)
    }
}

/// Full TrOCR config combining encoder and decoder configurations.
#[derive(Debug, Clone, Deserialize)]
#[cfg(not(target_arch = "wasm32"))]
struct TrocrFullConfig {
    encoder: vit::Config,
    decoder: trocr::TrOCRConfig,
}

/// Collect token ids from `next_token` after `start` until it returns `end`, the decode repeats
/// itself, or `max_steps` ids were added. An answer without `end` is reported as truncated by the
/// caller.
#[cfg(not(target_arch = "wasm32"))]
fn greedy_decode(
    start: u32,
    end: u32,
    max_steps: usize,
    mut next_token: impl FnMut(&[u32]) -> Result<u32>,
) -> Result<Vec<u32>> {
    let mut token_ids = vec![start];
    for _ in 0..max_steps {
        let token = next_token(&token_ids)?;
        token_ids.push(token);
        if token == end {
            break;
        }
        if let Some(period) = crate::generation::stop_if_degenerate(&mut token_ids) {
            tracing::debug!(period, "TrOCR: decode stopped on a repeating tail");
            break;
        }
    }
    Ok(token_ids)
}

/// TrOCR engine combining encoder and decoder.
#[cfg(not(target_arch = "wasm32"))]
pub struct TrocrEngine {
    variant: TrocrVariant,
    device: Device,
    model: Arc<Mutex<trocr::TrOCRModel>>,
    tokenizer: Tokenizer,
    decoder_start_token_id: u32,
    eos_token_id: u32,
    /// Size of the decoder's position table: no decode can take more steps.
    max_decode_steps: usize,
}

#[cfg(target_arch = "wasm32")]
pub struct TrocrEngine {
    variant: TrocrVariant,
}

impl TrocrEngine {
    /// Load a pinned TrOCR variant, taking its files from `resolve`.
    ///
    /// # Arguments
    ///
    /// * `variant` - Which TrOCR variant to load
    /// * `device` - Candle compute device (CPU, CUDA, Metal)
    /// * `revision` - `None` or the variant's pinned revision
    /// * `resolve` - Returns the local path of each pinned model file
    ///
    /// # Errors
    ///
    /// - `revision` is not the pinned one
    /// - `resolve` fails, or weight loading fails
    /// - Config parsing fails
    /// - Tokenizer loading fails
    #[cfg(not(target_arch = "wasm32"))]
    #[doc(hidden)]
    pub fn load(
        variant: TrocrVariant,
        device: Device,
        revision: Option<&str>,
        resolve: &ResolveArtifact<'_>,
    ) -> Result<Self> {
        tracing::info!("Loading TrOCR variant: {}", variant);

        let repo_id = variant.repo_id().to_string();
        let pinned_revision = variant.revision();
        let revision = revision.unwrap_or(pinned_revision);
        if revision != pinned_revision {
            return Err(CandleOcrError::UnsupportedConfig(format!(
                "{variant} is checksum-pinned to revision {pinned_revision}; requested {revision}"
            )));
        }
        let model_file = resolve(&ArtifactRequest {
            repo_id: &repo_id,
            filename: "model.safetensors",
            revision,
            sha256: variant.model_sha256(),
        })
        .map_err(|e| {
            CandleOcrError::ModelLoadFailed(format!(
                "Failed to download model weights for {} (revision {}): {}",
                variant, revision, e
            ))
        })?;

        tracing::info!("Downloaded model weights to: {}", model_file.display());

        let config_file = resolve(&ArtifactRequest {
            repo_id: &repo_id,
            filename: "config.json",
            revision,
            sha256: variant.config_sha256(),
        })
        .map_err(|e| {
            CandleOcrError::ModelLoadFailed(format!("Failed to download config.json for {}: {}", variant, e))
        })?;

        let config_str = std::fs::read_to_string(&config_file)
            .map_err(|e| CandleOcrError::ModelLoadFailed(format!("Failed to read config.json: {}", e)))?;

        let full_config: TrocrFullConfig = serde_json::from_str(&config_str)
            .map_err(|e| CandleOcrError::ModelLoadFailed(format!("Failed to parse config.json: {}", e)))?;

        #[allow(unsafe_code)]
        // SAFETY: maps the SHA-256 verified safetensors file read-only. Nothing in xberg modifies
        // the cache file while the model is alive; a concurrent truncation by another process would
        // fault with SIGBUS on a later read, which is the contract of memory-mapped weights. ~keep
        let vb = unsafe {
            VarBuilder::from_mmaped_safetensors(&[model_file], DType::F32, &device)
                .map_err(|e| CandleOcrError::ModelLoadFailed(format!("Failed to load safetensors: {}", e)))?
        };

        tracing::info!("Building TrOCR encoder-decoder model");
        let model = trocr::TrOCRModel::new(&full_config.encoder, &full_config.decoder, vb)
            .map_err(|e| CandleOcrError::ModelLoadFailed(format!("Failed to build TrOCR model: {}", e)))?;

        let tokenizer = load_shared_tokenizer(resolve)?;

        tracing::info!("TrOCR {} initialized successfully", variant);

        Ok(Self {
            variant,
            device,
            model: Arc::new(Mutex::new(model)),
            tokenizer,
            decoder_start_token_id: full_config.decoder.decoder_start_token_id,
            eos_token_id: full_config.decoder.eos_token_id,
            max_decode_steps: full_config.decoder.max_position_embeddings,
        })
    }

    #[cfg(target_arch = "wasm32")]
    #[doc(hidden)]
    pub fn load(
        _variant: TrocrVariant,
        _device: candle_core::Device,
        _revision: Option<&str>,
        _resolve: &ResolveArtifact<'_>,
    ) -> Result<Self> {
        Err(CandleOcrError::UnsupportedConfig(
            "TrOCR not available on WASM: requires HF Hub API and native compute".to_string(),
        ))
    }

    /// Autoregressively decode token ids from `encoder_hidden_states`, one token per iteration.
    /// Split out of [`Self::process_image`] to keep that function under the workspace line-count
    /// limit. ~keep
    fn decode_tokens(
        &self,
        model: &mut trocr::TrOCRModel,
        encoder_hidden_states: &Tensor,
        should_stop: &(dyn Fn() -> bool + Sync),
    ) -> Result<Vec<u32>> {
        let mut logits_processor = candle_transformers::generation::LogitsProcessor::new(1337, None, None);

        tracing::debug!(
            start_token = self.decoder_start_token_id,
            eos_token = self.eos_token_id,
            "TrOCR: beginning decoding loop"
        );

        greedy_decode(
            self.decoder_start_token_id,
            self.eos_token_id,
            self.max_decode_steps,
            |token_ids| {
                crate::error::check_stop(should_stop)?;
                // The decoder caches earlier positions, so each step feeds only the newest id.
                let start_pos = token_ids.len() - 1;
                let input_ids = Tensor::new(&token_ids[start_pos..], &self.device)
                    .map_err(|e| CandleOcrError::InferenceFailed(format!("Token tensor creation failed: {}", e)))?
                    .unsqueeze(0)
                    .map_err(|e| CandleOcrError::InferenceFailed(format!("Token unsqueeze failed: {}", e)))?;

                let logits = model
                    .decode(&input_ids, encoder_hidden_states, start_pos)
                    .map_err(|e| CandleOcrError::InferenceFailed(format!("Decoder forward failed: {}", e)))?;

                let logits = logits
                    .squeeze(0)
                    .map_err(|e| CandleOcrError::InferenceFailed(format!("Logits squeeze(0) failed: {}", e)))?;
                let logits = logits
                    .get(
                        logits
                            .dim(0)
                            .map_err(|e| CandleOcrError::InferenceFailed(format!("Logits dim(0) failed: {}", e)))?
                            - 1,
                    )
                    .map_err(|e| CandleOcrError::InferenceFailed(format!("Logits indexing failed: {}", e)))?;

                logits_processor
                    .sample(&logits)
                    .map_err(|e| CandleOcrError::InferenceFailed(format!("Token sampling failed: {}", e)))
            },
        )
    }

    /// Process a single image and extract text via OCR.
    ///
    /// # Arguments
    ///
    /// * `image_bytes` - Raw JPEG/PNG/TIFF image data
    ///
    /// # Returns
    ///
    /// Extracted text with optional confidence score.
    ///
    /// # Errors
    ///
    /// - Image decode fails or exceeds its 100 MiB budget ([`CandleOcrError::Image`])
    /// - Model inference fails
    ///
    /// Resize and inference allocate separately. Use [`Self::process_decoded_image`]
    /// for a raster decoded under your own budget.
    pub fn process_image(&self, image_bytes: &[u8]) -> Result<CandleOcrOutput> {
        if image_bytes.is_empty() {
            return Err(CandleOcrError::UnsupportedConfig("Empty image data".to_string()));
        }

        tracing::debug!(image_size = image_bytes.len(), "TrOCR: preprocessing image");

        let tensor = ImageProcessor::default()
            .process(image_bytes, &self.device)
            .map_err(trocr_preprocessing_error)?;
        self.recognize_tensor(&tensor, &|| false)
    }

    /// Recognize text from a decoded raster using the default 100 MiB preprocessing budget.
    pub fn process_decoded_image(&self, img: &image::DynamicImage) -> Result<CandleOcrOutput> {
        self.process_decoded_image_with_budget(img, DEFAULT_IMAGE_DECODE_BUDGET, &|| false)
    }

    /// Recognize text from a decoded raster using the caller's preprocessing budget.
    ///
    /// # Errors
    /// Returns a typed image limit error if the preprocessing buffers exceed the budget.
    /// Returns [`CandleOcrError::Cancelled`] when `should_stop` fires between generated tokens.
    /// Propagates other preprocessing and inference errors.
    #[doc(hidden)]
    pub fn process_decoded_image_with_budget(
        &self,
        img: &image::DynamicImage,
        budget: u64,
        should_stop: &(dyn Fn() -> bool + Sync),
    ) -> Result<CandleOcrOutput> {
        let tensor = ImageProcessor::default()
            .process_decoded_image_with_budget(img, &self.device, budget)
            .map_err(trocr_preprocessing_error)?;
        self.recognize_tensor(&tensor, should_stop)
    }

    fn recognize_tensor(
        &self,
        image_tensor: &Tensor,
        should_stop: &(dyn Fn() -> bool + Sync),
    ) -> Result<CandleOcrOutput> {
        tracing::debug!(tensor_shape = ?image_tensor.shape().dims(), "TrOCR: image tensor shape after preprocessing");

        let mut model_guard = self.model.lock();
        model_guard.reset_kv_cache();

        tracing::debug!("TrOCR: running encoder forward pass");
        let encoder_hidden_states = model_guard
            .encoder()
            .forward(image_tensor)
            .map_err(|e| CandleOcrError::InferenceFailed(format!("Encoder forward failed: {}", e)))?;

        tracing::debug!(encoder_shape = ?encoder_hidden_states.shape().dims(), "TrOCR: encoder hidden states shape");

        let token_ids = self.decode_tokens(&mut model_guard, &encoder_hidden_states, should_stop)?;

        let decoded_text = self
            .tokenizer
            .decode(&token_ids, true)
            .map_err(|e| CandleOcrError::InferenceFailed(format!("Tokenizer decode failed: {}", e)))?;

        if decoded_text.trim().is_empty() {
            tracing::warn!(num_tokens = token_ids.len(), "TrOCR: decoded text is empty");
        } else {
            tracing::debug!(
                text_len = decoded_text.len(),
                num_tokens = token_ids.len(),
                "TrOCR: decoding complete"
            );
        }

        Ok(CandleOcrOutput {
            content: decoded_text,
            is_structured_markdown: false,
            confidence: None,
            output_repaired: false,
            truncated: crate::stopped_early(&token_ids, &[self.eos_token_id]),
        })
    }

    /// Get the variant this engine was initialized with.
    pub fn variant(&self) -> TrocrVariant {
        self.variant
    }
}

/// Load the shared RoBERTa tokenizer used by every TrOCR variant.
///
/// The German fine-tune's `tokenizer.json` has identical vocabulary and merges to the
/// pinned repository here, so one checksum-pinned copy serves all variants. ~keep
#[cfg(not(target_arch = "wasm32"))]
fn load_shared_tokenizer(resolve: &ResolveArtifact<'_>) -> Result<Tokenizer> {
    let tokenizer_file = resolve(&SHARED_TOKENIZER)
        .map_err(|e| CandleOcrError::ModelLoadFailed(format!("Failed to download tokenizer: {}", e)))?;

    Tokenizer::from_file(&tokenizer_file)
        .map_err(|e| CandleOcrError::ModelLoadFailed(format!("Failed to load tokenizer: {}", e)))
}

#[cfg(not(target_arch = "wasm32"))]
fn trocr_preprocessing_error(error: CandleOcrError) -> CandleOcrError {
    match error {
        error @ CandleOcrError::Image(_) => error,
        other => CandleOcrError::InferenceFailed(format!("Image preprocessing failed: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_trocr_variant_repo_ids() {
        assert_eq!(TrocrVariant::BasePrinted.repo_id(), "microsoft/trocr-base-printed");
        assert_eq!(TrocrVariant::LargePrinted.repo_id(), "microsoft/trocr-large-printed");
        assert_eq!(
            TrocrVariant::BaseHandwritten.repo_id(),
            "microsoft/trocr-base-handwritten"
        );
        assert_eq!(
            TrocrVariant::LargeHandwritten.repo_id(),
            "microsoft/trocr-large-handwritten"
        );
        assert_eq!(
            TrocrVariant::LargeHandwrittenGerman.repo_id(),
            "fhswf/TrOCR_german_handwritten"
        );
    }

    #[test]
    fn test_trocr_german_variant_pins_are_immutable() {
        assert_eq!(
            TrocrVariant::LargeHandwrittenGerman.revision(),
            "f43d8831af99105e9dbb718fcfc8373c0010174d"
        );
        assert_eq!(
            TrocrVariant::LargeHandwrittenGerman.model_sha256(),
            "de633614afb8b25f625c7c9d8596e33cb6eb71a4854bd5e3d1acd767483f5bae"
        );
        assert_eq!(
            TrocrVariant::LargeHandwrittenGerman.config_sha256(),
            "9ed8f8e93a3c813adfc4bd0b386f874d436d9df013bd86e06da99c56d93e2864"
        );
    }

    #[test]
    fn test_trocr_variant_default() {
        assert_eq!(TrocrVariant::default(), TrocrVariant::BasePrinted);
    }

    #[test]
    fn test_trocr_variant_display() {
        assert_eq!(TrocrVariant::BasePrinted.to_string(), "base-printed");
        assert_eq!(TrocrVariant::LargePrinted.to_string(), "large-printed");
        assert_eq!(TrocrVariant::BaseHandwritten.to_string(), "base-handwritten");
        assert_eq!(TrocrVariant::LargeHandwritten.to_string(), "large-handwritten");
        assert_eq!(
            TrocrVariant::LargeHandwrittenGerman.to_string(),
            "large-handwritten-german"
        );
    }

    #[test]
    fn test_trocr_variant_revisions_are_immutable_commits() {
        for variant in [
            TrocrVariant::BasePrinted,
            TrocrVariant::LargePrinted,
            TrocrVariant::BaseHandwritten,
            TrocrVariant::LargeHandwritten,
            TrocrVariant::LargeHandwrittenGerman,
        ] {
            let revision = variant.revision();
            assert_eq!(revision.len(), 40);
            assert!(revision.bytes().all(|byte| byte.is_ascii_hexdigit()));
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_decode_without_an_end_token_is_bounded_and_reported_truncated() {
        let distinct = greedy_decode(0, 2, 512, |ids| Ok(10 + ids.len() as u32)).unwrap();
        assert_eq!(distinct.len(), 513);
        assert!(crate::stopped_early(&distinct, &[2]));

        let repeating = greedy_decode(0, 2, 512, |_| Ok(7)).unwrap();
        assert_eq!(repeating, vec![0, 7]);

        assert_eq!(greedy_decode(0, 2, 512, |_| Ok(2)).unwrap(), vec![0, 2]);
    }
}

//! Vendored text embedding engine.
//!
//! Core inference pipeline for ONNX-based text embedding generation.
//! `embed()` takes `&self` so one engine can be shared via `Arc`; the session
//! sits behind a mutex (one per pooled session) because `ort::Session::run()` takes `&mut self`.
//!
//! Derived from fastembed-rs (Apache-2.0, Copyright 2026 Anush008 and contributors), and
//! modified by Xberg: `embed()` takes `&self` instead of `&mut self` for concurrent
//! inference without mutex contention, and the engine is adapted to Xberg's ONNX Runtime
//! integration, error handling, embedding configuration and model management. It carries the
//! applicable fastembed-rs fixes up to v7.7.1, which ATTRIBUTIONS.md lists. The Apache-2.0 text
//! ships in `LICENSE-THIRD-PARTY`.

use crate::deadline::Deadline;
use ndarray::{Array2, ArrayView, Dim, Dimension, IxDynImpl, s};
use ort::value::Value;
use tokenizers::Tokenizer;
/// Pooling strategy for extracting a single fixed-length vector from per-token embeddings.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Pooling {
    /// Use the `[CLS]` token embedding (first token).
    Cls,
    /// Mean of all token embeddings, weighted by attention mask.
    Mean,
    /// Use the last non-padding token embedding. Decoder-style embedding models
    /// (e.g. Qwen3-Embedding) place the pooled representation on the final
    /// content token rather than a prepended `[CLS]`.
    Last,
}
#[cfg_attr(alef, alef(skip))]
/// Text embedding model with thread-safe inference.
///
/// The `embed()` method takes `&self`, allowing it to be shared across threads
/// via `Arc<EmbeddingEngine>`; concurrent calls run on separate sessions up to the configured
/// sessions per model (default 1, so they serialize on the one session lock).
pub struct EmbeddingEngine {
    tokenizer: Tokenizer,
    sessions: crate::inference::ort::onnx::SessionPool,
    pooling: Pooling,
    need_token_type_ids: bool,
    /// Dynamically quantized graphs scale activations per batch tensor, so a text's vector
    /// depends on its batch mates; such models run one text per batch.
    dynamic_quantized: bool,
}

impl EmbeddingEngine {
    /// Create a new embedding engine from a pre-built session and tokenizer.
    #[cfg(test)]
    pub(crate) fn new(
        tokenizer: Tokenizer,
        session: ort::session::Session,
        pooling: Pooling,
        dynamic_quantized: bool,
    ) -> Self {
        Self::pooled(
            tokenizer,
            crate::inference::ort::onnx::SessionPool::new(vec![session]),
            pooling,
            dynamic_quantized,
        )
    }

    /// Create an engine served by several sessions of one model.
    pub(crate) fn pooled(
        tokenizer: Tokenizer,
        sessions: crate::inference::ort::onnx::SessionPool,
        pooling: Pooling,
        dynamic_quantized: bool,
    ) -> Self {
        let need_token_type_ids = sessions.has_input("token_type_ids");

        Self {
            tokenizer,
            sessions,
            pooling,
            need_token_type_ids,
            dynamic_quantized,
        }
    }

    /// Generate embeddings for a batch of texts, one per text in the order given.
    ///
    /// This method is **thread-safe** — multiple threads can call `embed()`
    /// concurrently on the same `EmbeddingEngine` instance.
    pub(crate) fn embed<S: AsRef<str>>(
        &self,
        texts: &[S],
        batch_size: usize,
        deadline: &Deadline,
    ) -> Result<Vec<Vec<f32>>, EmbedError> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }

        let batch_size = effective_batch_size(self.dynamic_quantized, batch_size);

        let texts: Vec<&str> = texts.iter().map(AsRef::as_ref).collect();
        crate::inference::ort::onnx::run_in_length_order(
            &texts,
            batch_size,
            |batch| {
                self.tokenizer
                    .encode_batch_fast(batch.to_vec(), true)
                    .map(|encodings| crate::inference::ort::onnx::token_counts(&encodings))
                    .map_err(|e| EmbedError::Tokenizer(e.to_string()))
            },
            |batch| {
                deadline.check().map_err(EmbedError::Deadline)?;
                self.embed_batch(batch)
            },
        )
    }

    /// Embed a single batch of texts.
    fn embed_batch<S: AsRef<str>>(&self, batch: &[S]) -> Result<Vec<Vec<f32>>, EmbedError> {
        let inputs: Vec<&str> = batch.iter().map(|t| t.as_ref()).collect();
        let encodings = self
            .tokenizer
            .encode_batch(inputs, true)
            .map_err(|e| EmbedError::Tokenizer(e.to_string()))?;

        let batch_size = batch.len();
        let crate::inference::ort::onnx::BatchTensors {
            input_ids,
            attention_mask: mask_nd,
            token_type_ids,
        } = crate::inference::ort::onnx::encoding_tensors(&encodings, self.need_token_type_ids)
            .map_err(|e| EmbedError::Shape(e.to_string()))?;

        let attention_mask_for_pooling = if matches!(self.pooling, Pooling::Mean | Pooling::Last) {
            Some(mask_nd.clone())
        } else {
            None
        };
        let mask_tensor = Value::from_array(mask_nd)?;

        let mut session_inputs = ort::inputs![
            "input_ids" => Value::from_array(input_ids)?,
            "attention_mask" => mask_tensor,
        ];

        if let Some(token_type_ids) = token_type_ids {
            session_inputs.push(("token_type_ids".into(), Value::from_array(token_type_ids)?.into()));
        }

        let output_value = {
            let mut session = self.sessions.acquire();
            let mut outputs = session.run(session_inputs).map_err(EmbedError::Ort)?;
            let names: Vec<&str> = outputs.keys().collect();
            let selected =
                crate::inference::ort::onnx::select_output_name(&names, DENSE_OUTPUT_PRECEDENCE).map(str::to_owned);
            selected.and_then(|name| outputs.remove(name))
        }
        .ok_or(EmbedError::NoOutput)?;

        let tensor: ArrayView<f32, Dim<IxDynImpl>> = output_value.try_extract_array().map_err(EmbedError::Ort)?;

        let pooled = match self.pooling {
            Pooling::Cls => cls_pool(&tensor)?,
            Pooling::Mean => {
                let mask = attention_mask_for_pooling
                    .ok_or_else(|| EmbedError::Shape("mean pooling requires the attention mask".to_string()))?;
                mean_pool(&tensor, mask)?
            }
            Pooling::Last => {
                let mask = attention_mask_for_pooling
                    .ok_or_else(|| EmbedError::Shape("last-token pooling requires the attention mask".to_string()))?;
                last_pool(&tensor, mask)?
            }
        };

        pooled_rows(&pooled, batch_size)
    }
}

/// One vector per text from the pooled `[batch, hidden]` output.
///
/// # Errors
///
/// [`EmbedError::Shape`] when the model returned a different number of rows than texts.
fn pooled_rows(pooled: &Array2<f32>, texts: usize) -> Result<Vec<Vec<f32>>, EmbedError> {
    if pooled.nrows() != texts {
        return Err(EmbedError::Shape(format!(
            "Expected one embedding per text, got pooled output of shape {:?} for {texts} texts",
            pooled.shape()
        )));
    }
    Ok(pooled.rows().into_iter().map(|row| row.to_vec()).collect())
}

/// Output names a dense embedding model may expose its pooled or token embeddings under, best first.
/// A model with a single output uses it regardless of name; otherwise the first output is the fallback.
const DENSE_OUTPUT_PRECEDENCE: &[&str] = &["text_embeds", "last_hidden_state", "sentence_embedding"];

/// Texts per ONNX run: one for dynamically quantized models, the caller's size (default 32) otherwise.
///
/// Running a dynamically quantized model on one text keeps its vector independent of the other
/// texts and of `batch_size`, and bounds memory; one batch over the whole input would not.
fn effective_batch_size(dynamic_quantized: bool, requested: usize) -> usize {
    if dynamic_quantized {
        1
    } else if requested == 0 {
        32
    } else {
        requested
    }
}

/// CLS pooling — extract the first token's embedding.
fn cls_pool(tensor: &ArrayView<f32, Dim<IxDynImpl>>) -> Result<Array2<f32>, EmbedError> {
    match tensor.dim().ndim() {
        2 => Ok(tensor.slice(s![.., ..]).to_owned()),
        3 if tensor.shape()[1] == 0 => Err(EmbedError::Shape(format!(
            "Cannot CLS-pool a tensor with zero tokens, got {:?}",
            tensor.shape()
        ))),
        3 => Ok(tensor.slice(s![.., 0, ..]).to_owned()),
        _ => Err(EmbedError::Shape(format!(
            "Expected 2D or 3D tensor, got {:?}",
            tensor.shape()
        ))),
    }
}

/// Mean pooling — average token embeddings weighted by attention mask.
fn mean_pool(tensor: &ArrayView<f32, Dim<IxDynImpl>>, attention_mask: Array2<i64>) -> Result<Array2<f32>, EmbedError> {
    if tensor.dim().ndim() == 2 {
        return Ok(tensor.slice(s![.., ..]).to_owned());
    }
    if tensor.dim().ndim() != 3 {
        return Err(EmbedError::Shape(format!(
            "Expected 2D or 3D tensor, got {:?}",
            tensor.shape()
        )));
    }

    let token_embeddings = tensor
        .view()
        .into_dimensionality::<ndarray::Ix3>()
        .map_err(|e| EmbedError::Shape(e.to_string()))?;
    let (batch, tokens, hidden) = token_embeddings.dim();
    if attention_mask.dim() != (batch, tokens) {
        return Err(EmbedError::Shape(format!(
            "Cannot broadcast attention mask {:?} to {:?}",
            attention_mask.dim(),
            token_embeddings.shape()
        )));
    }

    let mut pooled = Array2::<f32>::zeros((batch, hidden));
    for (b, mut out) in pooled.rows_mut().into_iter().enumerate() {
        let mut weight_sum = 0.0f32;
        for t in 0..tokens {
            let weight = attention_mask[[b, t]] as f32;
            if weight == 0.0 {
                continue;
            }
            weight_sum += weight;
            out.scaled_add(weight, &token_embeddings.slice(s![b, t, ..]));
        }
        out /= if weight_sum == 0.0 { 1.0 } else { weight_sum };
    }

    Ok(pooled)
}

/// Last-token pooling — extract the final non-padding token's embedding per row.
///
/// Decoder-style embedding models (Qwen3-Embedding) carry the pooled
/// representation on the last content token. The last real token is located via
/// the attention mask (scanning from the end for the last `1`), so this is
/// robust to either left- or right-padding. A row whose mask is entirely zero
/// falls back to the final position.
fn last_pool(tensor: &ArrayView<f32, Dim<IxDynImpl>>, attention_mask: Array2<i64>) -> Result<Array2<f32>, EmbedError> {
    if tensor.dim().ndim() == 2 {
        return Ok(tensor.slice(s![.., ..]).to_owned());
    }
    if tensor.dim().ndim() != 3 {
        return Err(EmbedError::Shape(format!(
            "Expected 2D or 3D tensor, got {:?}",
            tensor.shape()
        )));
    }

    let tensor3 = tensor.slice(s![.., .., ..]);
    let (batch, seq_len, hidden) = tensor3.dim();
    if seq_len == 0 {
        return Err(EmbedError::Shape(format!(
            "Cannot last-token-pool a tensor with zero tokens, got {:?}",
            tensor3.shape()
        )));
    }
    if attention_mask.dim() != (batch, seq_len) {
        return Err(EmbedError::Shape(format!(
            "Attention mask {:?} does not match the output {:?}",
            attention_mask.shape(),
            tensor3.shape()
        )));
    }
    let mut pooled = Array2::<f32>::zeros((batch, hidden));
    for b in 0..batch {
        let last_index = (0..seq_len)
            .rev()
            .find(|&t| attention_mask[[b, t]] != 0)
            .unwrap_or_else(|| {
                tracing::warn!(
                    batch_row = b,
                    "last-token pooling saw an all-zero attention mask; falling back to the final position"
                );
                seq_len - 1
            });
        pooled.row_mut(b).assign(&tensor3.slice(s![b, last_index, ..]));
    }
    Ok(pooled)
}

/// L2-normalize a vector.
#[cfg(test)]
pub(crate) fn normalize(v: &[f32]) -> Vec<f32> {
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > f32::EPSILON {
        let inv = 1.0 / norm;
        v.iter().map(|&x| x * inv).collect()
    } else {
        v.to_vec()
    }
}
/// Errors that can occur during text embedding inference.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug)]
pub enum EmbedError {
    /// Tokenization failed with the given message.
    Tokenizer(String),
    /// ONNX Runtime returned an error during inference.
    Ort(ort::Error),
    /// The model output tensor had an unexpected shape.
    Shape(String),
    /// The model produced no output tensors.
    NoOutput,
    /// The call's time limit ran out between batches.
    Deadline(crate::XbergError),
}

impl From<ort::Error> for EmbedError {
    fn from(e: ort::Error) -> Self {
        Self::Ort(e)
    }
}

impl std::fmt::Display for EmbedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Tokenizer(e) => write!(f, "Tokenizer error: {e}"),
            Self::Ort(e) => write!(f, "ONNX Runtime error: {e}"),
            Self::Shape(e) => write!(f, "Tensor shape error: {e}"),
            Self::NoOutput => write!(f, "Model produced no output tensors"),
            Self::Deadline(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for EmbedError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embed_batches_texts_by_length_and_returns_them_in_caller_order() {
        use crate::inference::ort::onnx::test_models::{
            LENGTH_ORDER_TEXTS, assert_close, padded_word_tokenizer, session, token_id_and_width_model,
        };

        let name = "embed_batches_texts_by_length_and_returns_them_in_caller_order";
        let Some(session) = session(name, &token_id_and_width_model()) else {
            return;
        };
        let engine = EmbeddingEngine::new(padded_word_tokenizer(), session, Pooling::Mean, false);

        let embeddings = engine.embed(&LENGTH_ORDER_TEXTS, 2, &Deadline::start(0)).unwrap();

        // The mean token id of each text, and the width of the batch it ran in.
        let expected = [[7.0 / 3.0, 3.0], [19.0 / 6.0, 6.0], [8.0 / 3.0, 3.0], [18.0 / 5.0, 6.0]];
        assert_eq!(embeddings.len(), expected.len());
        for (item, (expected, actual)) in expected.iter().zip(&embeddings).enumerate() {
            assert_close(expected, actual, item);
        }
    }

    #[test]
    #[ignore = "needs the default embedding model and ONNX Runtime; prints timings"]
    fn length_order_keeps_default_model_vectors_and_prints_timings() {
        use crate::inference::ort::onnx::test_models::{assert_close, mixed_length_texts, time_both_paths};

        let engine = super::super::onnx_engine(&crate::core::config::EmbeddingConfig::default()).unwrap();
        let owned = mixed_length_texts();
        let texts: Vec<&str> = owned.iter().map(String::as_str).collect();
        let batch_size = effective_batch_size(engine.dynamic_quantized, 16);

        let (unsorted, sorted) = time_both_paths(
            "dense embeddings",
            || -> Vec<Vec<f32>> {
                texts
                    .chunks(batch_size)
                    .flat_map(|batch| engine.embed_batch(batch).unwrap())
                    .collect()
            },
            || engine.embed(&texts, 16, &Deadline::start(0)).unwrap(),
        );

        assert_eq!(sorted.len(), texts.len());
        assert_eq!(unsorted.len(), texts.len());
        for (item, (expected, actual)) in unsorted.iter().zip(&sorted).enumerate() {
            assert_close(expected, actual, item);
        }
    }

    /// Engines are shared via `Arc` from a global cache, so they must be thread-safe
    /// without a manual `unsafe impl`.
    #[test]
    fn embedding_engine_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<EmbeddingEngine>();
    }

    #[test]
    fn dynamic_quantized_models_run_one_text_per_batch() {
        assert_eq!(effective_batch_size(true, 0), 1);
        assert_eq!(effective_batch_size(true, 64), 1);
        assert_eq!(effective_batch_size(false, 0), 32);
        assert_eq!(effective_batch_size(false, 8), 8);
    }

    #[test]
    fn cls_pool_rejects_a_tensor_with_zero_tokens() {
        let tensor = ndarray::ArrayD::<f32>::zeros(ndarray::IxDyn(&[2, 0, 4]));
        let err = cls_pool(&tensor.view()).expect_err("zero-token tensor must error, not panic");
        assert!(matches!(err, EmbedError::Shape(_)));
    }

    #[test]
    fn last_pool_rejects_a_tensor_with_zero_tokens() {
        let tensor = ndarray::ArrayD::<f32>::zeros(ndarray::IxDyn(&[1, 0, 4]));
        let mask = Array2::<i64>::zeros((1, 0));
        let err = last_pool(&tensor.view(), mask).expect_err("zero-token tensor must error, not panic");
        assert!(matches!(err, EmbedError::Shape(_)));
    }

    #[test]
    fn last_pool_rejects_a_mask_that_does_not_match_the_output() {
        let tensor = ndarray::ArrayD::<f32>::zeros(ndarray::IxDyn(&[2, 3, 2]));
        for mask in [Array2::<i64>::ones((1, 3)), Array2::<i64>::ones((2, 2))] {
            let err = last_pool(&tensor.view(), mask).expect_err("a short mask must error, not panic");
            assert!(matches!(err, EmbedError::Shape(_)));
        }
    }

    #[test]
    fn pooling_shape_errors_name_the_shape() {
        let tensor = ndarray::ArrayD::<f32>::zeros(ndarray::IxDyn(&[2]));
        let mask = Array2::<i64>::zeros((2, 1));
        for err in [
            cls_pool(&tensor.view()).unwrap_err(),
            mean_pool(&tensor.view(), mask.clone()).unwrap_err(),
            last_pool(&tensor.view(), mask).unwrap_err(),
        ] {
            assert!(err.to_string().contains("got [2]"), "error message was: {err}");
        }
    }

    #[test]
    fn embed_rejects_a_pooled_output_without_one_row_per_text() {
        use crate::inference::ort::onnx::test_models::{constant_outputs_model, session, word_tokenizer};

        let model = constant_outputs_model(&[("sentence_embedding", &[3, 2], &[1.0, 0.0, 0.0, 1.0, 1.0, 1.0])]);
        let Some(session) = session("embed_rejects_a_pooled_output_without_one_row_per_text", &model) else {
            return;
        };
        let engine = EmbeddingEngine::new(word_tokenizer(), session, Pooling::Cls, false);

        let rows = engine
            .embed(&["hello", "world", "hello"], 8, &Deadline::start(0))
            .unwrap();
        assert_eq!(rows, [vec![1.0, 0.0], vec![0.0, 1.0], vec![1.0, 1.0]]);
        let err = engine
            .embed(&["hello", "world"], 8, &Deadline::start(0))
            .expect_err("three pooled rows for two texts must error");
        assert!(matches!(err, EmbedError::Shape(_)), "got {err:?}");
    }

    #[test]
    fn pooled_rows_requires_one_row_per_text() {
        let pooled = Array2::from_shape_vec((2, 2), vec![1.0, 2.0, 3.0, 4.0]).unwrap();
        assert_eq!(pooled_rows(&pooled, 2).unwrap(), vec![vec![1.0, 2.0], vec![3.0, 4.0]]);
        let err = pooled_rows(&pooled, 3).expect_err("two rows for three texts must error");
        assert!(matches!(err, EmbedError::Shape(_)));
    }

    /// Test normalization of a known vector produces unit vector (L2 norm ≈ 1.0).
    #[test]
    fn test_normalize_unit_vector() {
        let v = vec![3.0, 4.0];
        let normalized = normalize(&v);

        assert_eq!(normalized.len(), 2);
        assert!(
            (normalized[0] - 0.6).abs() < 1e-6,
            "Expected ~0.6, got {}",
            normalized[0]
        );
        assert!(
            (normalized[1] - 0.8).abs() < 1e-6,
            "Expected ~0.8, got {}",
            normalized[1]
        );

        let norm: f32 = normalized.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-6, "L2 norm should be ~1.0, got {}", norm);
    }

    /// Test normalization of all-zeros vector produces zeros without NaN/panic.
    #[test]
    fn test_normalize_zero_vector() {
        let v = vec![0.0, 0.0, 0.0];
        let normalized = normalize(&v);

        assert_eq!(normalized.len(), 3);
        assert!(!normalized.iter().any(|x| x.is_nan()), "No NaN values expected");
        assert!(
            !normalized.iter().any(|x| x.is_infinite()),
            "No infinite values expected"
        );
        for &val in &normalized {
            assert_eq!(val, 0.0, "Zero vector should remain zero");
        }
    }

    /// Test normalization of single-element vector.
    #[test]
    fn test_normalize_single_element() {
        let v = vec![5.0];
        let normalized = normalize(&v);

        assert_eq!(normalized.len(), 1);
        assert!(
            (normalized[0] - 1.0).abs() < 1e-6,
            "Expected 1.0, got {}",
            normalized[0]
        );
    }

    /// Test that all EmbedError variants have Display impl without panicking.
    #[test]
    fn test_embed_error_display() {
        let tokenizer_err = EmbedError::Tokenizer("test error".to_string());
        let display = format!("{}", tokenizer_err);
        assert!(display.contains("Tokenizer error"), "Tokenizer display: {}", display);

        let shape_err = EmbedError::Shape("invalid shape".to_string());
        let display = format!("{}", shape_err);
        assert!(display.contains("Tensor shape error"), "Shape display: {}", display);

        let no_output_err = EmbedError::NoOutput;
        let display = format!("{}", no_output_err);
        assert!(display.contains("no output"), "NoOutput display: {}", display);
    }

    /// Test that Pooling variants are distinct and comparable.
    #[test]
    fn test_pooling_variants() {
        let cls = Pooling::Cls;
        let mean = Pooling::Mean;

        assert_ne!(cls, mean, "Pooling::Cls and Pooling::Mean should be different");

        assert_eq!(cls, Pooling::Cls);
        assert_eq!(mean, Pooling::Mean);

        let cls_clone = cls.clone();
        assert_eq!(cls, cls_clone);

        let debug_output = format!("{:?}", cls);
        assert!(debug_output.contains("Cls"), "Debug output: {}", debug_output);
    }

    /// Test normalization preserves input length.
    #[test]
    fn test_normalize_preserves_length() {
        let test_cases = vec![vec![1.0, 2.0, 3.0], vec![-1.0, -2.0], vec![0.1, 0.2, 0.3, 0.4, 0.5]];

        for v in test_cases {
            let original_len = v.len();
            let normalized = normalize(&v);
            assert_eq!(
                normalized.len(),
                original_len,
                "Normalization should preserve vector length"
            );
        }
    }

    /// Test normalization handles negative values.
    #[test]
    fn test_normalize_negative_values() {
        let v = vec![-3.0, -4.0];
        let normalized = normalize(&v);

        assert!((normalized[0] - (-0.6)).abs() < 1e-6, "Expected ~-0.6");
        assert!((normalized[1] - (-0.8)).abs() < 1e-6, "Expected ~-0.8");

        let norm: f32 = normalized.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-6);
    }

    /// Test normalization with very small non-zero values (below epsilon threshold).
    #[test]
    fn test_normalize_very_small_values() {
        let v = vec![f32::EPSILON / 2.0, f32::EPSILON / 2.0];
        let normalized = normalize(&v);

        assert_eq!(normalized, v, "Very small vectors (< epsilon) returned unchanged");
    }

    /// Test EmbedError implements Error trait.
    #[test]
    fn test_embed_error_is_error_type() {
        let err = EmbedError::Shape("test".to_string());
        let _: &dyn std::error::Error = &err;
    }

    /// Test Pooling enum Clone and Debug traits.
    #[test]
    fn test_pooling_traits() {
        let cls = Pooling::Cls;
        let mean = Pooling::Mean;

        let cls_clone = cls.clone();
        let mean_clone = mean.clone();
        assert_eq!(cls, cls_clone);
        assert_eq!(mean, mean_clone);

        let cls_debug = format!("{:?}", cls);
        let mean_debug = format!("{:?}", mean);
        assert!(!cls_debug.is_empty());
        assert!(!mean_debug.is_empty());

        assert_eq!(cls, cls);
        assert_eq!(mean, mean);
        assert_ne!(cls, mean);
    }

    /// Test normalization with large magnitude values.
    #[test]
    fn test_normalize_large_values() {
        let v = vec![1e6, 1e6];
        let normalized = normalize(&v);

        assert!(!normalized.iter().any(|x| x.is_infinite()), "No overflow");
        let norm: f32 = normalized.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-5, "L2 norm should be ~1.0");
    }

    /// Test normalization with mixed positive and negative values.
    #[test]
    fn test_normalize_mixed_signs() {
        let v = vec![1.0, -1.0, 0.0];
        let normalized = normalize(&v);

        assert_eq!(normalized.len(), 3);
        let norm: f32 = normalized.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-6, "L2 norm should be ~1.0");
    }

    /// last_pool picks the final non-pad token per row, robust to right- and
    /// left-padding (mask scans from the end), and degrades to the last
    /// position for an all-zero mask.
    #[test]
    fn last_pool_selects_last_non_pad_token_per_row() {
        let tensor = ndarray::Array3::from_shape_vec(
            (3, 3, 2),
            vec![
                10.0, 11.0, 20.0, 21.0, 99.0, 99.0, 77.0, 77.0, 30.0, 31.0, 40.0, 41.0, 50.0, 51.0, 60.0, 61.0, 70.0,
                71.0,
            ],
        )
        .unwrap();
        let mask = Array2::from_shape_vec((3, 3), vec![1, 1, 0, 0, 1, 1, 1, 1, 1]).unwrap();
        let view = tensor.view().into_dyn();
        let pooled = last_pool(&view, mask).unwrap();

        assert_eq!(pooled.dim(), (3, 2));
        assert_eq!(
            pooled.row(0).to_vec(),
            vec![20.0, 21.0],
            "right-pad: last real token is index 1, not the pad at 2"
        );
        assert_eq!(
            pooled.row(1).to_vec(),
            vec![40.0, 41.0],
            "left-pad: last real token is index 2"
        );
        assert_eq!(
            pooled.row(2).to_vec(),
            vec![70.0, 71.0],
            "no pad: last token is index 2"
        );
    }

    /// last_pool passes a 2D (already-pooled) tensor through unchanged.
    #[test]
    fn last_pool_passes_through_2d_tensor() {
        let tensor = Array2::from_shape_vec((2, 2), vec![1.0, 2.0, 3.0, 4.0]).unwrap();
        let view = tensor.view().into_dyn();
        let mask = Array2::from_shape_vec((2, 1), vec![1, 1]).unwrap();
        let pooled = last_pool(&view, mask).unwrap();
        assert_eq!(pooled, tensor);
    }

    /// mean_pool averages only the unmasked tokens.
    #[test]
    fn mean_pool_averages_unmasked_tokens() {
        let tensor = ndarray::Array3::from_shape_vec((1, 3, 2), vec![2.0, 4.0, 4.0, 8.0, 100.0, 100.0]).unwrap();
        let mask = Array2::from_shape_vec((1, 3), vec![1, 1, 0]).unwrap();
        let view = tensor.view().into_dyn();
        let pooled = mean_pool(&view, mask).unwrap();
        assert_eq!(pooled.row(0).to_vec(), vec![3.0, 6.0]);
    }

    #[test]
    fn mean_pool_matches_the_broadcast_reference_with_padding() {
        let (b, t, h) = (3, 5, 4);
        let data: Vec<f32> = (0..b * t * h).map(|i| (i as f32 * 0.37).sin()).collect();
        let tensor = ndarray::Array3::from_shape_vec((b, t, h), data).unwrap();
        let mask = Array2::from_shape_vec((b, t), vec![1, 1, 1, 0, 0, 0, 1, 1, 1, 1, 0, 0, 0, 0, 0]).unwrap();

        let mask_f = mask.mapv(|x| x as f32).insert_axis(ndarray::Axis(2));
        let expected_sum = (&mask_f * &tensor).sum_axis(ndarray::Axis(1));
        let expected_count = mask_f.sum_axis(ndarray::Axis(1)).mapv(|x| x.max(1.0));
        let expected = &expected_sum / &expected_count;

        let pooled = mean_pool(&tensor.view().into_dyn(), mask).unwrap();
        assert_eq!(pooled.dim(), (b, h));
        for (got, want) in pooled.iter().zip(expected.iter()) {
            assert!((got - want).abs() < 1e-6, "got {got}, want {want}");
        }
        assert!(
            pooled.row(2).iter().all(|&x| x == 0.0),
            "an all-masked row pools to zeros"
        );
    }

    #[test]
    fn mean_pool_rejects_a_mask_that_does_not_match_the_output() {
        let tensor = ndarray::ArrayD::<f32>::zeros(ndarray::IxDyn(&[2, 3, 2]));
        for mask in [Array2::<i64>::ones((1, 3)), Array2::<i64>::ones((2, 2))] {
            let err = mean_pool(&tensor.view(), mask).expect_err("a mismatched mask must error, not panic");
            assert!(matches!(err, EmbedError::Shape(_)));
        }
    }

    #[test]
    fn embed_stops_at_an_expired_deadline() {
        use crate::inference::ort::onnx::test_models::{constant_outputs_model, session, word_tokenizer};

        let model = constant_outputs_model(&[("sentence_embedding", &[1, 2], &[1.0, 0.0])]);
        let Some(session) = session("embed_stops_at_an_expired_deadline", &model) else {
            return;
        };
        let engine = EmbeddingEngine::new(word_tokenizer(), session, Pooling::Cls, false);

        let error = engine
            .embed(&["hello"], 8, &Deadline::expired())
            .expect_err("an expired deadline");

        assert!(
            matches!(
                error,
                EmbedError::Deadline(crate::XbergError::Timeout { limit_ms: 1000, .. })
            ),
            "got {error:?}"
        );
    }
}

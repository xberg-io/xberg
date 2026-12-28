//! Sparse (SPLADE) embedding inference engine.
//!
//! Runs a `BertForMaskedLM` ONNX model and turns its `[batch, seq, vocab]` MLM
//! logits into sparse vocabulary vectors via SPLADE pooling:
//! `log(1 + relu(logits))`, attention-masked, max-pooled over the sequence,
//! L2-normalized, then thresholded to keep only the non-zero terms.
//!
//! Like [`crate::embeddings::engine::EmbeddingEngine`], `embed()` takes `&self`
//! so a single engine can serve concurrent callers via `Arc`; the sessions sit
//! behind a pool because `ort::Session::run` takes `&mut self`.

use crate::deadline::Deadline;
use ndarray::{ArrayView, Axis, Dim, IxDynImpl};
use ort::value::Value;
use tokenizers::Tokenizer;

use super::SparseEmbedding;

/// Errors raised by the sparse-embedding engine.
///
/// Rust-only: the `Ort` variant wraps `ort::Error`, which has no faithful
/// binding representation. Public callers receive `crate::XbergError` instead.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug)]
pub enum SparseEmbedError {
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

impl From<ort::Error> for SparseEmbedError {
    fn from(e: ort::Error) -> Self {
        SparseEmbedError::Ort(e)
    }
}

/// SPLADE sparse-embedding model with thread-safe inference.
///
/// Rust-only: an opaque ORT-backed handle with no faithful binding
/// representation (mirrors `reranking::engine::RerankerEngine`). Bindings drive
/// inference through the module-level functions, not this type.
#[cfg_attr(alef, alef(skip))]
pub struct SparseEmbeddingEngine {
    tokenizer: Tokenizer,
    sessions: crate::inference::ort::onnx::SessionPool,
    need_token_type_ids: bool,
}

impl SparseEmbeddingEngine {
    /// Create a new engine from one pre-built session and tokenizer.
    #[cfg(test)]
    pub(crate) fn new(tokenizer: Tokenizer, session: ort::session::Session) -> Self {
        Self::pooled(tokenizer, crate::inference::ort::onnx::SessionPool::new(vec![session]))
    }

    /// Create an engine served by several sessions of one model.
    pub(crate) fn pooled(tokenizer: Tokenizer, sessions: crate::inference::ort::onnx::SessionPool) -> Self {
        let need_token_type_ids = sessions.has_input("token_type_ids");
        Self {
            tokenizer,
            sessions,
            need_token_type_ids,
        }
    }

    /// Generate sparse embeddings for a batch of texts, one per text in the order given.
    ///
    /// Thread-safe: multiple threads may call `embed()` concurrently on the same
    /// engine instance.
    pub(crate) fn embed<S: AsRef<str>>(
        &self,
        texts: &[S],
        batch_size: usize,
        deadline: &Deadline,
    ) -> Result<Vec<SparseEmbedding>, SparseEmbedError> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let batch_size = if batch_size == 0 { 16 } else { batch_size };

        let texts: Vec<&str> = texts.iter().map(AsRef::as_ref).collect();
        crate::inference::ort::onnx::run_in_length_order(
            &texts,
            batch_size,
            |batch| {
                self.tokenizer
                    .encode_batch_fast(batch.to_vec(), true)
                    .map(|encodings| crate::inference::ort::onnx::token_counts(&encodings))
                    .map_err(|e| SparseEmbedError::Tokenizer(e.to_string()))
            },
            |batch| {
                deadline.check().map_err(SparseEmbedError::Deadline)?;
                self.embed_batch(batch)
            },
        )
    }

    fn embed_batch<S: AsRef<str>>(&self, batch: &[S]) -> Result<Vec<SparseEmbedding>, SparseEmbedError> {
        let inputs: Vec<&str> = batch.iter().map(|t| t.as_ref()).collect();
        let encodings = self
            .tokenizer
            .encode_batch(inputs, true)
            .map_err(|e| SparseEmbedError::Tokenizer(e.to_string()))?;

        let crate::inference::ort::onnx::BatchTensors {
            input_ids,
            attention_mask: mask_nd,
            token_type_ids,
        } = crate::inference::ort::onnx::encoding_tensors(&encodings, self.need_token_type_ids)
            .map_err(|e| SparseEmbedError::Shape(e.to_string()))?;

        let mut session_inputs = ort::inputs![
            "input_ids" => Value::from_array(input_ids)?,
            "attention_mask" => Value::from_array(mask_nd.clone())?,
        ];
        if let Some(token_type_ids) = token_type_ids {
            session_inputs.push(("token_type_ids".into(), Value::from_array(token_type_ids)?.into()));
        }

        let output_value = {
            let mut session = self.sessions.acquire();
            let mut outputs = session.run(session_inputs).map_err(SparseEmbedError::Ort)?;
            let names: Vec<&str> = outputs.keys().collect();
            let selected =
                crate::inference::ort::onnx::select_output_name(&names, SPARSE_OUTPUT_PRECEDENCE).map(str::to_owned);
            selected.and_then(|name| outputs.remove(name))
        }
        .ok_or(SparseEmbedError::NoOutput)?;
        let logits: ArrayView<f32, Dim<IxDynImpl>> = output_value.try_extract_array().map_err(SparseEmbedError::Ort)?;
        let logits = logits
            .into_dimensionality::<ndarray::Ix3>()
            .map_err(|e| SparseEmbedError::Shape(format!("expected [batch, seq, vocab] logits: {e}")))?;

        splade_pool(&logits, &mask_nd)
    }
}

/// Output names a SPLADE model may expose its `[batch, seq, vocab]` MLM logits under, best first.
/// A model with a single output uses it regardless of name; otherwise the first output is the
/// fallback. fastembed-rs picks the name per model: `last_hidden_state` for its SPLADE++ export,
/// which names its MLM logits that, and `logits` for OpenSearch. This engine has no per-model
/// branch, so `logits` leads: in a standard masked-LM export holding both outputs,
/// `last_hidden_state` is the encoder's `[batch, seq, hidden]` state, not vocabulary logits.
const SPARSE_OUTPUT_PRECEDENCE: &[&str] = &["logits", "last_hidden_state"];

/// SPLADE pooling: `log(1 + relu(x))` → attention-masked → max-pool over the
/// sequence → L2-normalize → keep strictly-positive terms as a sparse vector.
///
/// `logits` is `[batch, seq, vocab]`; `mask` is `[batch, seq]` (1 = real token,
/// 0 = padding). Returns one [`SparseEmbedding`] per batch row, with ascending
/// `indices`.
///
/// # Errors
///
/// [`SparseEmbedError::Shape`] if the attention mask cannot broadcast against the
/// logits — pooling over unmasked padding would silently corrupt the vector, so
/// this fails loudly rather than degrading.
fn splade_pool(
    logits: &ndarray::ArrayView3<f32>,
    mask: &ndarray::Array2<i64>,
) -> Result<Vec<SparseEmbedding>, SparseEmbedError> {
    let (batch, seq, vocab) = logits.dim();
    if mask.dim() != (batch, seq) {
        return Err(SparseEmbedError::Shape(format!(
            "attention mask {:?} cannot broadcast to logits {:?}",
            mask.dim(),
            logits.dim()
        )));
    }

    let mut scores = ndarray::Array2::<f32>::from_elem((batch, vocab), f32::NEG_INFINITY);
    for b in 0..batch {
        let logits_b = logits.index_axis(Axis(0), b);
        let mask_b = mask.index_axis(Axis(0), b);
        let mut scores_b = scores.index_axis_mut(Axis(0), b);
        for v in 0..vocab {
            let mut max_val = f32::NEG_INFINITY;
            for s in 0..seq {
                let masked = if mask_b[s] != 0 {
                    let x = logits_b[[s, v]];
                    x.max(0.0).ln_1p()
                } else {
                    0.0_f32
                };
                if masked > max_val {
                    max_val = masked;
                }
            }
            scores_b[v] = max_val;
        }
    }

    Ok(scores
        .outer_iter()
        .map(|row| {
            let norm = row.iter().map(|&v| v * v).sum::<f32>().sqrt();
            let mut indices = Vec::new();
            let mut values = Vec::new();
            if norm > 0.0 {
                for (i, &v) in row.iter().enumerate() {
                    if v > 0.0 {
                        indices.push(i as u32);
                        values.push(v / norm);
                    }
                }
            }
            SparseEmbedding { indices, values }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndarray::{Array2, Array3};

    #[test]
    fn embed_batches_texts_by_length_and_returns_them_in_caller_order() {
        use crate::inference::ort::onnx::test_models::{
            LENGTH_ORDER_TEXTS, assert_close, padded_word_tokenizer, session, token_id_and_width_model,
        };

        let name = "embed_batches_texts_by_length_and_returns_them_in_caller_order";
        let Some(session) = session(name, &token_id_and_width_model()) else {
            return;
        };
        let engine = SparseEmbeddingEngine::new(padded_word_tokenizer(), session);

        let embeddings = engine.embed(&LENGTH_ORDER_TEXTS, 2, &Deadline::start(0)).unwrap();

        // Term 0 pools the largest token id of each text, term 1 the width of the batch it ran in.
        let expected: [(f32, f32); 4] = [(4.0, 3.0), (4.0, 6.0), (5.0, 3.0), (5.0, 6.0)];
        assert_eq!(embeddings.len(), expected.len());
        for (item, (&(id, width), actual)) in expected.iter().zip(&embeddings).enumerate() {
            let (id, width) = (id.ln_1p(), width.ln_1p());
            let norm = id.hypot(width);
            assert_eq!(actual.indices, [0, 1], "item {item}: terms");
            assert_close(&[id / norm, width / norm], &actual.values, item);
        }
    }

    #[test]
    #[ignore = "needs the default sparse model and ONNX Runtime; prints timings"]
    fn length_order_keeps_default_model_weights_and_prints_timings() {
        use crate::inference::ort::onnx::test_models::{assert_close, mixed_length_texts, time_both_paths};

        let config = crate::core::config::SparseEmbeddingConfig::default();
        let (repo, model_file, additional_files, max_length) =
            super::super::resolve_model_info(&config.model, config.max_length).unwrap();
        let engine = super::super::get_or_init_engine(
            super::super::EngineModel {
                repo_name: &repo,
                model_file: &model_file,
                additional_files: &additional_files,
                max_length,
                revision: None,
            },
            None,
            crate::core::config::DownloadProgress::SILENT,
            None,
        )
        .unwrap();
        let owned = mixed_length_texts();
        let texts: Vec<&str> = owned.iter().map(String::as_str).collect();

        let (unsorted, sorted) = time_both_paths(
            "sparse embeddings",
            || -> Vec<SparseEmbedding> {
                texts
                    .chunks(16)
                    .flat_map(|batch| engine.embed_batch(batch).unwrap())
                    .collect()
            },
            || engine.embed(&texts, 16, &Deadline::start(0)).unwrap(),
        );

        assert_eq!(sorted.len(), texts.len());
        assert_eq!(unsorted.len(), texts.len());
        for (item, (expected, actual)) in unsorted.iter().zip(&sorted).enumerate() {
            // A term at the zero threshold may be kept by one path only, so compare by term.
            let mut terms: std::collections::BTreeMap<u32, (f32, f32)> = std::collections::BTreeMap::new();
            for (&index, &value) in expected.indices.iter().zip(&expected.values) {
                terms.entry(index).or_default().0 = value;
            }
            for (&index, &value) in actual.indices.iter().zip(&actual.values) {
                terms.entry(index).or_default().1 = value;
            }
            let (expected, actual): (Vec<f32>, Vec<f32>) = terms.into_values().unzip();
            assert_close(&expected, &actual, item);
        }
    }

    #[test]
    fn sparse_embedding_engine_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<SparseEmbeddingEngine>();
    }

    #[test]
    fn embed_reads_splade_logits_from_last_hidden_state_when_it_is_not_the_first_output() {
        use crate::inference::ort::onnx::test_models::{constant_outputs_model, session, word_tokenizer};

        // "hello" encodes to three tokens. Pooling `pooler_output` would keep term 0,
        // pooling `last_hidden_state` keeps term 2.
        let model = constant_outputs_model(&[
            (
                "pooler_output",
                &[1, 3, 3],
                &[1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            ),
            (
                "last_hidden_state",
                &[1, 3, 3],
                &[0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0],
            ),
        ]);
        let Some(session) = session(
            "embed_reads_splade_logits_from_last_hidden_state_when_it_is_not_the_first_output",
            &model,
        ) else {
            return;
        };
        let engine = SparseEmbeddingEngine::new(word_tokenizer(), session);

        let embeddings = engine.embed(&["hello"], 8, &Deadline::start(0)).unwrap();
        assert_eq!(embeddings.len(), 1);
        assert_eq!(embeddings[0].indices, [2]);
        assert_eq!(embeddings[0].values, [1.0]);
    }

    #[test]
    fn sparse_output_precedence_reads_logits_then_last_hidden_state() {
        fn select(names: &[&'static str]) -> Option<&'static str> {
            crate::inference::ort::onnx::select_output_name(names, SPARSE_OUTPUT_PRECEDENCE)
        }
        assert_eq!(
            select(&["pooler_output", "last_hidden_state"]),
            Some("last_hidden_state")
        );
        assert_eq!(select(&["last_hidden_state", "logits"]), Some("logits"));
    }

    #[test]
    fn splade_pool_produces_normalized_sparse_vector() {
        let logits = Array3::from_shape_vec((1, 2, 3), vec![2.0, -1.0, 0.5, 0.0, 3.0, -2.0]).unwrap();
        let mask = Array2::from_shape_vec((1, 2), vec![1_i64, 1]).unwrap();
        let out = splade_pool(&logits.view(), &mask).unwrap();
        assert_eq!(out.len(), 1);
        let se = &out[0];

        let s0 = (3.0_f32).ln();
        let s1 = (4.0_f32).ln();
        let s2 = (1.5_f32).ln();
        let norm = (s0 * s0 + s1 * s1 + s2 * s2).sqrt();

        assert_eq!(se.indices, vec![0, 1, 2]);
        assert_eq!(se.values.len(), 3);
        assert!((se.values[0] - s0 / norm).abs() < 1e-5);
        assert!((se.values[1] - s1 / norm).abs() < 1e-5);
        assert!((se.values[2] - s2 / norm).abs() < 1e-5);

        let out_norm = se.values.iter().map(|v| v * v).sum::<f32>().sqrt();
        assert!((out_norm - 1.0).abs() < 1e-5);
    }

    #[test]
    fn splade_pool_drops_nonpositive_terms_and_masks_padding() {
        let logits = Array3::from_shape_vec((1, 2, 2), vec![1.0, -5.0, -5.0, 4.0]).unwrap();
        let mask = Array2::from_shape_vec((1, 2), vec![1_i64, 0]).unwrap();
        let out = splade_pool(&logits.view(), &mask).unwrap();
        let se = &out[0];
        assert_eq!(se.indices, vec![0]);
        assert_eq!(se.values.len(), 1);
        assert!((se.values[0] - 1.0).abs() < 1e-5);
    }

    #[test]
    fn splade_pool_keeps_terms_below_f32_epsilon() {
        let logits = Array3::from_shape_vec((1, 1, 2), vec![5e-8, 1.0]).unwrap();
        let mask = Array2::from_shape_vec((1, 1), vec![1_i64]).unwrap();
        let out = splade_pool(&logits.view(), &mask).unwrap();
        assert_eq!(out[0].indices, vec![0, 1]);
        assert!(out[0].values[0] > 0.0);
    }

    #[test]
    fn splade_pool_all_zero_row_yields_empty_sparse_vector() {
        let logits = Array3::from_shape_vec((1, 2, 2), vec![-1.0, -2.0, -3.0, -4.0]).unwrap();
        let mask = Array2::from_shape_vec((1, 2), vec![1_i64, 1]).unwrap();
        let out = splade_pool(&logits.view(), &mask).unwrap();
        assert!(out[0].indices.is_empty());
        assert!(out[0].values.is_empty());
    }

    #[test]
    fn splade_pool_errors_on_mask_shape_mismatch() {
        let logits = Array3::from_shape_vec((1, 2, 2), vec![1.0, 2.0, 3.0, 4.0]).unwrap();
        let mask = Array2::from_shape_vec((1, 3), vec![1_i64, 1, 1]).unwrap();
        let err = splade_pool(&logits.view(), &mask).expect_err("mask/logits mismatch must error");
        assert!(matches!(err, SparseEmbedError::Shape(_)));
    }

    /// Regression guard for the fused relu/log1p/mask/max-pool rewrite: row 0
    /// has a padded position with a logit far larger than any real-token
    /// activation, and row 1 has no padding at all (a multi-term control row,
    /// so L2 normalization can't hide a leaked padded value behind a
    /// single-term row that trivially normalizes to 1.0). If masking were
    /// applied after the max instead of before, row 0's score would be
    /// dominated by the huge padded logit and diverge from the expected value.
    #[test]
    fn splade_pool_masks_before_max_multirow() {
        let logits = Array3::from_shape_vec((2, 2, 2), vec![0.5, -1.0, 100.0, 100.0, 0.5, -1.0, 0.2, 0.3]).unwrap();
        let mask = Array2::from_shape_vec((2, 2), vec![1_i64, 0_i64, 1_i64, 1_i64]).unwrap();
        let out = splade_pool(&logits.view(), &mask).unwrap();

        assert_eq!(out[0].indices, vec![0]);
        assert!((out[0].values[0] - 1.0).abs() < 1e-5);

        let v0 = (1.5_f32).ln();
        let v1 = (1.3_f32).ln();
        let norm = (v0 * v0 + v1 * v1).sqrt();
        assert_eq!(out[1].indices, vec![0, 1]);
        assert_eq!(out[1].values.len(), 2);
        assert!((out[1].values[0] - v0 / norm).abs() < 1e-5);
        assert!((out[1].values[1] - v1 / norm).abs() < 1e-5);
    }

    #[test]
    fn pooled_engine_uses_a_free_session_while_another_is_busy() {
        use crate::inference::ort::onnx::test_models::{constant_outputs_model, session, word_tokenizer};

        let name = "pooled_engine_uses_a_free_session_while_another_is_busy";
        let model = constant_outputs_model(&[("logits", &[1, 3, 3], &[0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0])]);
        let Some(first) = session(name, &model) else {
            return;
        };
        let Some(second) = session(name, &model) else {
            return;
        };
        let engine = std::sync::Arc::new(SparseEmbeddingEngine::pooled(
            word_tokenizer(),
            crate::inference::ort::onnx::SessionPool::new(vec![first, second]),
        ));
        let held = engine.sessions.acquire();
        let (sender, receiver) = std::sync::mpsc::channel();
        let worker = std::sync::Arc::clone(&engine);
        let handle = std::thread::spawn(move || {
            let result = worker.embed(&["hello"], 8, &Deadline::start(0));
            let _ = sender.send(());
            result
        });
        let finished = receiver.recv_timeout(std::time::Duration::from_secs(5)).is_ok();
        drop(held);
        let result = handle.join().unwrap().expect("embed must succeed");
        assert!(finished, "a second pooled session must serve the concurrent call");
        assert_eq!(result[0].indices, [2]);
    }

    #[test]
    fn sparse_embed_stops_at_an_expired_deadline() {
        use crate::inference::ort::onnx::test_models::{constant_outputs_model, session, word_tokenizer};

        let model = constant_outputs_model(&[("logits", &[1, 1, 1], &[1.0])]);
        let Some(session) = session("sparse_embed_stops_at_an_expired_deadline", &model) else {
            return;
        };
        let engine = SparseEmbeddingEngine::new(word_tokenizer(), session);

        let error = engine
            .embed(&["hello"], 8, &Deadline::expired())
            .expect_err("an expired deadline");

        assert!(
            matches!(
                error,
                SparseEmbedError::Deadline(crate::XbergError::Timeout { limit_ms: 1000, .. })
            ),
            "got {error:?}"
        );
    }

    /// Keeps the only session of `engine` busy for longer than a one second limit.
    fn occupy(engine: &std::sync::Arc<SparseEmbeddingEngine>) -> std::thread::JoinHandle<()> {
        let engine = std::sync::Arc::clone(engine);
        let (held, is_held) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let _session = engine.sessions.acquire();
            held.send(()).expect("the test waits");
            std::thread::sleep(std::time::Duration::from_millis(2500));
        });
        is_held.recv().expect("the session is held");
        holder
    }

    fn timed_engine(test: &str) -> Option<std::sync::Arc<SparseEmbeddingEngine>> {
        use crate::inference::ort::onnx::test_models::{constant_outputs_model, session, word_tokenizer};

        let session = session(
            test,
            &constant_outputs_model(&[("logits", &[1, 3, 3], &[0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0])]),
        )?;
        Some(std::sync::Arc::new(SparseEmbeddingEngine::new(
            word_tokenizer(),
            session,
        )))
    }

    fn one_second_config() -> crate::core::config::SparseEmbeddingConfig {
        crate::core::config::SparseEmbeddingConfig {
            embed_timeout_secs: 1,
            ..Default::default()
        }
    }

    #[test]
    fn a_result_that_finishes_past_the_deadline_is_a_timeout() {
        let Some(engine) = timed_engine("a_result_that_finishes_past_the_deadline_is_a_timeout") else {
            return;
        };

        let error = super::super::embed_loaded(&engine, &[] as &[&str], 8, &Deadline::expired())
            .expect_err("an expired deadline");

        assert!(
            matches!(error, crate::XbergError::Timeout { limit_ms: 1000, .. }),
            "{error:?}"
        );
    }

    #[test]
    fn the_configured_time_limit_applies_to_the_synchronous_call() {
        let Some(engine) = timed_engine("the_configured_time_limit_applies_to_the_synchronous_call") else {
            return;
        };
        let holder = occupy(&engine);

        let error =
            super::super::embed_sparse_on(&["hello"], &one_second_config(), |_| Ok(engine)).expect_err("the deadline");

        holder.join().expect("holder");
        assert!(
            matches!(error, crate::XbergError::Timeout { limit_ms: 1000, .. }),
            "{error:?}"
        );
    }

    #[cfg(feature = "tokio-runtime")]
    #[tokio::test]
    async fn the_configured_time_limit_applies_to_the_asynchronous_call() {
        let Some(engine) = timed_engine("the_configured_time_limit_applies_to_the_asynchronous_call") else {
            return;
        };
        let holder = occupy(&engine);

        let error =
            super::super::embed_sparse_async_on(vec!["hello".to_string()], &one_second_config(), |_| Ok(engine))
                .await
                .expect_err("the deadline");

        holder.join().expect("holder");
        assert!(
            matches!(error, crate::XbergError::Timeout { limit_ms: 1000, .. }),
            "{error:?}"
        );
    }
}

//! ColBERT late-interaction (multi-vector) inference engine.
//!
//! Runs a ColBERT-style ONNX model and turns its `[batch, seq, dim]` token
//! embeddings into per-token, L2-normalized multi-vector embeddings — one
//! [`MultiVectorEmbedding`] per input text, retaining every real (non-padding)
//! token row rather than pooling to a single vector.
//!
//! Reimplements the ColBERT-specific tokenization tricks from
//! [EmbedAnything's `colbert.rs`](https://github.com/StarlightSearch/EmbedAnything):
//! marker-token insertion at position 1 (right after `[CLS]`) and, for
//! queries only, fixed-length padding with the mask token kept
//! attention-live ("query augmentation").
//!
//! Like [`crate::sparse_embeddings::engine::SparseEmbeddingEngine`], `embed()`
//! takes `&self` so a single engine can serve concurrent callers via `Arc`; the
//! sessions sit behind a pool because `ort::Session::run` takes `&mut self`.

use crate::deadline::Deadline;
use ndarray::{Array2, ArrayView, ArrayView3, Axis, Dim, IxDynImpl};
use ort::value::Value;
use tokenizers::Tokenizer;

use super::MultiVectorEmbedding;
use crate::core::config::EmbedRole;

/// Errors raised by the late-interaction engine.
///
/// Rust-only: the `Ort` variant wraps `ort::Error`, which has no faithful
/// binding representation. Public callers receive `crate::XbergError` instead.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug)]
pub enum LateInteractionError {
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

impl From<ort::Error> for LateInteractionError {
    fn from(e: ort::Error) -> Self {
        LateInteractionError::Ort(e)
    }
}

/// Parallel per-row tensors for one tokenized batch, one row per encoding.
struct InputRows {
    ids_rows: Vec<Vec<i64>>,
    mask_rows: Vec<Vec<i64>>,
    type_rows: Vec<Vec<i64>>,
}

/// The vocabulary ids and query length that turn a tokenized row into its role's model input.
#[derive(Debug, Clone, Copy)]
struct RoleTokens {
    query_marker_id: Option<u32>,
    doc_marker_id: Option<u32>,
    mask_id: Option<u32>,
    query_max_length: usize,
}

impl RoleTokens {
    /// The marker token inserted into a row of `role`, if the role has one and the tokenizer
    /// defines it.
    fn marker_id(&self, role: EmbedRole) -> Option<u32> {
        match role {
            EmbedRole::Query => self.query_marker_id,
            EmbedRole::Document => self.doc_marker_id,
            EmbedRole::Raw => None,
        }
    }

    /// Build the per-row token id, attention mask, and token-type vectors for one batch.
    ///
    /// All three vectors are parallel and share one row per encoding.
    ///
    /// Each row is built from its own tokens alone: the tokenizer's batch padding is dropped, then
    /// the marker is inserted at position 1, a query is mask padded to its fixed length, and only
    /// then are the rows padded to one width with `pad_id`. A row the marker would push past
    /// `max_length` loses its last content token and keeps the closing one.
    fn input_rows(
        &self,
        encodings: &[tokenizers::Encoding],
        role: EmbedRole,
        max_length: Option<usize>,
        pad_id: u32,
    ) -> InputRows {
        let marker_id = self.marker_id(role);

        let mut ids_rows: Vec<Vec<i64>> = Vec::with_capacity(encodings.len());
        let mut mask_rows: Vec<Vec<i64>> = Vec::with_capacity(encodings.len());

        for encoding in encodings {
            let mut ids: Vec<i64> = encoding
                .get_ids()
                .iter()
                .zip(encoding.get_attention_mask())
                .filter(|&(_, &mask)| mask != 0)
                .map(|(&id, _)| id as i64)
                .collect();
            let mut mask = vec![1_i64; ids.len()];

            insert_marker(&mut ids, &mut mask, marker_id, max_length);

            if role == EmbedRole::Query {
                pad_query(&mut ids, &mut mask, self.mask_id, self.query_max_length);
            }

            ids_rows.push(ids);
            mask_rows.push(mask);
        }

        let width = ids_rows.iter().map(Vec::len).max().unwrap_or(0);
        for (ids, mask) in ids_rows.iter_mut().zip(&mut mask_rows) {
            ids.resize(width, i64::from(pad_id));
            mask.resize(width, 0);
        }
        let type_rows = vec![vec![0_i64; width]; ids_rows.len()];

        InputRows {
            ids_rows,
            mask_rows,
            type_rows,
        }
    }
}

/// ColBERT late-interaction (multi-vector) model with thread-safe inference.
///
/// Rust-only: an opaque ORT-backed handle with no faithful binding
/// representation (mirrors `reranking::engine::RerankerEngine`). Bindings drive
/// inference through the module-level functions, not this type.
#[cfg_attr(alef, alef(skip))]
pub struct LateInteractionEngine {
    tokenizer: Tokenizer,
    sessions: crate::inference::ort::onnx::SessionPool,
    need_token_type_ids: bool,
    tokens: RoleTokens,
}

impl LateInteractionEngine {
    /// Create a new engine from one pre-built session, tokenizer, and the
    /// ColBERT marker/mask token ids resolved from the tokenizer's vocabulary.
    ///
    /// `query_marker_id` / `doc_marker_id` are the model's role marker tokens; `mask_id`
    /// is typically `[MASK]`, used as the pad token for query augmentation. Any
    /// of the three may be `None` if the tokenizer does not define them, in
    /// which case the corresponding manipulation is skipped.
    #[cfg(test)]
    pub(crate) fn new(
        tokenizer: Tokenizer,
        session: ort::session::Session,
        query_marker_id: Option<u32>,
        doc_marker_id: Option<u32>,
        mask_id: Option<u32>,
        query_max_length: usize,
    ) -> Self {
        Self::pooled(
            tokenizer,
            crate::inference::ort::onnx::SessionPool::new(vec![session]),
            query_marker_id,
            doc_marker_id,
            mask_id,
            query_max_length,
        )
    }

    /// Create an engine served by several sessions of one model.
    pub(crate) fn pooled(
        tokenizer: Tokenizer,
        sessions: crate::inference::ort::onnx::SessionPool,
        query_marker_id: Option<u32>,
        doc_marker_id: Option<u32>,
        mask_id: Option<u32>,
        query_max_length: usize,
    ) -> Self {
        let need_token_type_ids = sessions.has_input("token_type_ids");
        Self {
            tokenizer,
            sessions,
            need_token_type_ids,
            tokens: RoleTokens {
                query_marker_id,
                doc_marker_id,
                mask_id,
                query_max_length,
            },
        }
    }

    /// Generate multi-vector (ColBERT) embeddings for a batch of texts.
    ///
    /// `role` selects the marker token (none for [`EmbedRole::Raw`]); a query is also padded to the
    /// fixed query length. Returns one embedding per text, in the order given.
    ///
    /// Thread-safe: multiple threads may call `embed()` concurrently on the
    /// same engine instance.
    pub(crate) fn embed<S: AsRef<str>>(
        &self,
        texts: &[S],
        batch_size: usize,
        role: EmbedRole,
        deadline: &Deadline,
    ) -> Result<Vec<MultiVectorEmbedding>, LateInteractionError> {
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
                    .map_err(|e| LateInteractionError::Tokenizer(e.to_string()))
            },
            |batch| {
                deadline.check().map_err(LateInteractionError::Deadline)?;
                self.embed_batch(batch, role)
            },
        )
    }

    fn embed_batch<S: AsRef<str>>(
        &self,
        batch: &[S],
        role: EmbedRole,
    ) -> Result<Vec<MultiVectorEmbedding>, LateInteractionError> {
        let inputs: Vec<&str> = batch.iter().map(|t| t.as_ref()).collect();
        let encodings = self
            .tokenizer
            .encode_batch(inputs, true)
            .map_err(|e| LateInteractionError::Tokenizer(e.to_string()))?;

        let InputRows {
            ids_rows,
            mask_rows,
            type_rows,
        } = self.tokens.input_rows(
            &encodings,
            role,
            self.tokenizer.get_truncation().map(|truncation| truncation.max_length),
            self.tokenizer.get_padding().map_or(0, |padding| padding.pad_id),
        );

        let crate::inference::ort::onnx::BatchTensors {
            input_ids,
            attention_mask: mask_nd,
            token_type_ids,
        } = crate::inference::ort::onnx::batch_tensors(
            &ids_rows,
            &mask_rows,
            self.need_token_type_ids.then_some(type_rows.as_slice()),
        )
        .map_err(|e| LateInteractionError::Shape(e.to_string()))?;

        let mut session_inputs = ort::inputs![
            "input_ids" => Value::from_array(input_ids)?,
            "attention_mask" => Value::from_array(mask_nd.clone())?,
        ];
        if let Some(token_type_ids) = token_type_ids {
            session_inputs.push(("token_type_ids".into(), Value::from_array(token_type_ids)?.into()));
        }

        let output_value = {
            let mut session = self.sessions.acquire();
            let outputs = session.run(session_inputs).map_err(LateInteractionError::Ort)?;
            outputs.into_iter().next().map(|(_, value)| value)
        }
        .ok_or(LateInteractionError::NoOutput)?;
        let embeddings: ArrayView<f32, Dim<IxDynImpl>> =
            output_value.try_extract_array().map_err(LateInteractionError::Ort)?;
        let embeddings = embeddings
            .into_dimensionality::<ndarray::Ix3>()
            .map_err(|e| LateInteractionError::Shape(format!("expected [batch, seq, dim] embeddings: {e}")))?;
        check_token_rows(&embeddings, &mask_nd)?;

        Ok(normalize_tokens(&embeddings, &mask_nd))
    }
}

/// Insert `marker_id` at position 1 (right after `[CLS]` at index 0). A row already at
/// `max_length` gives up the token before its last one to make room. A no-op if `marker_id`
/// is `None` or the row has fewer than 2 tokens.
///
/// Follows EmbedAnything `colbert.rs:200-214`.
fn insert_marker(ids: &mut Vec<i64>, mask: &mut Vec<i64>, marker_id: Option<u32>, max_length: Option<usize>) {
    let Some(marker_id) = marker_id else { return };
    if ids.len() < 2 {
        return;
    }
    ids.insert(1, i64::from(marker_id));
    mask.insert(1, 1);
    if max_length.is_some_and(|max_length| ids.len() > max_length) {
        let last_content = ids.len() - 2;
        ids.remove(last_content);
        mask.remove(last_content);
    }
}

/// Pad a query row to a fixed `query_max_length` using `mask_id` as the pad
/// token, keeping the padded positions attention-live (`mask = 1`). This is
/// ColBERT's "query augmentation" — the [MASK] padding lets the model treat
/// the query as a fixed-length soft template. Rows already at or beyond
/// `query_max_length` are truncated to it.
///
/// Mirrors EmbedAnything `colbert.rs:114-125`.
fn pad_query(ids: &mut Vec<i64>, mask: &mut Vec<i64>, mask_id: Option<u32>, query_max_length: usize) {
    if query_max_length == 0 {
        return;
    }
    if ids.len() > query_max_length {
        ids.truncate(query_max_length);
        mask.truncate(query_max_length);
        return;
    }
    let pad_id = mask_id.unwrap_or(0) as i64;
    while ids.len() < query_max_length {
        ids.push(pad_id);
        mask.push(1);
    }
}

/// Fails unless the output holds one row per input token: [`normalize_tokens`] zips the output with
/// the attention mask, so a shorter output would silently drop tokens or whole texts.
fn check_token_rows(embeddings: &ArrayView3<f32>, mask: &Array2<i64>) -> Result<(), LateInteractionError> {
    let (batch, seq, _) = embeddings.dim();
    if (batch, seq) != mask.dim() {
        return Err(LateInteractionError::Shape(format!(
            "expected token embeddings for an input of shape {:?}, got {:?}",
            mask.shape(),
            embeddings.shape()
        )));
    }
    Ok(())
}

/// Zero out padded positions (mask broadcast over the embedding axis) and
/// L2-normalize each token vector independently: `v / (||v|| + 1e-10)`.
///
/// `embeddings` is `[batch, seq, dim]`; `mask` is `[batch, seq]` (1 = real or
/// marker/pad-augmented token, 0 = padding). Returns one [`MultiVectorEmbedding`]
/// per batch row, keeping only the attention-live token rows — ColBERT is
/// multi-vector, so no pooling happens here.
///
/// Mirrors EmbedAnything `colbert.rs:227-246`.
pub(crate) fn normalize_tokens(embeddings: &ArrayView3<f32>, mask: &Array2<i64>) -> Vec<MultiVectorEmbedding> {
    const EPS: f32 = 1e-10;
    let dim = embeddings.shape()[2];

    embeddings
        .axis_iter(Axis(0))
        .zip(mask.axis_iter(Axis(0)))
        .map(|(token_rows, mask_row)| {
            let mut data = Vec::new();
            let mut num_tokens: u32 = 0;
            for (token, &m) in token_rows.axis_iter(Axis(0)).zip(mask_row.iter()) {
                if m == 0 {
                    continue;
                }
                let norm = token.iter().map(|&v| v * v).sum::<f32>().sqrt();
                data.extend(token.iter().map(|&v| v / (norm + EPS)));
                num_tokens += 1;
            }
            MultiVectorEmbedding {
                num_tokens,
                dim: dim as u32,
                data,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndarray::Array3;

    #[test]
    #[ignore = "needs the default late-interaction model and ONNX Runtime; prints timings"]
    fn length_order_keeps_default_model_vectors_and_prints_timings() {
        use crate::inference::ort::onnx::test_models::{assert_close, mixed_length_texts, time_both_paths};

        let config = crate::core::config::LateInteractionConfig::default();
        let (repo, model_file, additional_files, max_length, query_max_length) =
            super::super::resolve_model_info(&config.model, config.max_length, config.query_max_length).unwrap();
        let engine = super::super::get_or_init_engine(
            super::super::EngineModel {
                repo_name: &repo,
                model_file: &model_file,
                additional_files: &additional_files,
                max_length,
                query_max_length,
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
            "late interaction",
            || -> Vec<MultiVectorEmbedding> {
                texts
                    .chunks(16)
                    .flat_map(|batch| engine.embed_batch(batch, EmbedRole::Document).unwrap())
                    .collect()
            },
            || {
                engine
                    .embed(&texts, 16, EmbedRole::Document, &Deadline::start(0))
                    .unwrap()
            },
        );

        assert_eq!(sorted.len(), texts.len());
        assert_eq!(unsorted.len(), texts.len());
        for (item, (expected, actual)) in unsorted.iter().zip(&sorted).enumerate() {
            assert_eq!(expected.num_tokens, actual.num_tokens, "item {item}: token count");
            assert_close(&expected.data, &actual.data, item);
        }
    }

    /// Fails unless each embedding holds the unit vector of `(token id, batch width)` for every
    /// expected token, as `token_id_and_width_model` produces it.
    fn assert_token_vectors(embeddings: &[MultiVectorEmbedding], expected: &[(&[u8], u8)]) {
        assert_eq!(embeddings.len(), expected.len());
        for (item, (embedding, &(ids, width))) in embeddings.iter().zip(expected).enumerate() {
            let data: Vec<f32> = ids
                .iter()
                .flat_map(|&id| {
                    let (id, width) = (f32::from(id), f32::from(width));
                    let norm = id.hypot(width);
                    [id / norm, width / norm]
                })
                .collect();
            assert_eq!(embedding.num_tokens as usize, ids.len(), "item {item}: token count");
            crate::inference::ort::onnx::test_models::assert_close(&data, &embedding.data, item);
        }
    }

    #[test]
    fn embed_batches_documents_by_length_and_returns_them_in_caller_order() {
        use crate::inference::ort::onnx::test_models::{
            LENGTH_ORDER_TEXTS, padded_word_tokenizer, session, token_id_and_width_model,
        };

        let name = "embed_batches_documents_by_length_and_returns_them_in_caller_order";
        let Some(session) = session(name, &token_id_and_width_model()) else {
            return;
        };
        let engine = LateInteractionEngine::new(padded_word_tokenizer(), session, None, None, None, 0);

        let embeddings = engine
            .embed(&LENGTH_ORDER_TEXTS, 2, EmbedRole::Document, &Deadline::start(0))
            .unwrap();

        assert_token_vectors(
            &embeddings,
            &[
                (&[1, 4, 2], 3),
                (&[1, 4, 4, 4, 4, 2], 6),
                (&[1, 5, 2], 3),
                (&[1, 5, 5, 5, 2], 6),
            ],
        );
    }

    #[test]
    fn a_text_gets_the_same_tokens_alone_and_beside_a_longer_one() {
        let tokens = RoleTokens {
            query_marker_id: Some(7),
            doc_marker_id: Some(8),
            mask_id: Some(9),
            query_max_length: 8,
        };
        let tokenizer = crate::inference::ort::onnx::test_models::padded_word_tokenizer();
        let live_ids = |texts: Vec<&str>, role| -> Vec<i64> {
            let encodings = tokenizer.encode_batch(texts, true).expect("encodes");
            let rows = tokens.input_rows(&encodings, role, None, 3);
            rows.ids_rows[0]
                .iter()
                .zip(&rows.mask_rows[0])
                .filter(|&(_, &mask)| mask != 0)
                .map(|(&id, _)| id)
                .collect()
        };
        let longer = "hello hello hello hello hello hello hello hello hello";

        for (role, expected) in [
            (EmbedRole::Query, vec![1, 7, 4, 2, 9, 9, 9, 9]),
            (EmbedRole::Document, vec![1, 8, 4, 2]),
        ] {
            assert_eq!(live_ids(vec!["hello"], role), expected, "{role:?} alone");
            assert_eq!(
                live_ids(vec!["hello", longer], role),
                expected,
                "{role:?} beside a longer text"
            );
        }
    }

    #[test]
    fn embed_batches_marked_documents_by_length() {
        use crate::inference::ort::onnx::test_models::{
            LENGTH_ORDER_TEXTS, padded_word_tokenizer, session, token_id_and_width_model,
        };

        let name = "embed_batches_marked_documents_by_length";
        let Some(session) = session(name, &token_id_and_width_model()) else {
            return;
        };
        let engine = LateInteractionEngine::new(padded_word_tokenizer(), session, None, Some(5), None, 0);

        let embeddings = engine
            .embed(&LENGTH_ORDER_TEXTS, 2, EmbedRole::Document, &Deadline::start(0))
            .unwrap();

        assert_token_vectors(
            &embeddings,
            &[
                (&[1, 5, 4, 2], 4),
                (&[1, 5, 4, 4, 4, 4, 2], 7),
                (&[1, 5, 5, 2], 4),
                (&[1, 5, 5, 5, 5, 2], 7),
            ],
        );
    }

    #[test]
    fn late_interaction_engine_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<LateInteractionEngine>();
    }

    #[test]
    fn each_role_builds_its_own_model_input() {
        let tokens = RoleTokens {
            query_marker_id: Some(7),
            doc_marker_id: Some(8),
            mask_id: Some(9),
            query_max_length: 6,
        };
        let encodings = crate::inference::ort::onnx::test_models::word_tokenizer()
            .encode_batch(vec!["hello world"], true)
            .expect("the word tokenizer encodes plain words");
        let ids_for = |role| tokens.input_rows(&encodings, role, None, 0).ids_rows;

        assert_eq!(ids_for(EmbedRole::Query), [vec![1, 7, 4, 5, 2, 9]]);
        assert_eq!(ids_for(EmbedRole::Document), [vec![1, 8, 4, 5, 2]]);
        assert_eq!(ids_for(EmbedRole::Raw), [vec![1, 4, 5, 2]]);
    }

    #[test]
    fn insert_marker_splices_at_index_one_and_keeps_every_token() {
        let mut ids = vec![101_i64, 2054, 2003, 102];
        let mut mask = vec![1_i64; 4];
        insert_marker(&mut ids, &mut mask, Some(999), Some(5));
        assert_eq!(ids, vec![101, 999, 2054, 2003, 102]);
        assert_eq!(mask, vec![1; 5]);
    }

    #[test]
    fn insert_marker_keeps_the_closing_token_of_a_full_row() {
        let mut ids = vec![101_i64, 2054, 2003, 102];
        let mut mask = vec![1_i64; 4];
        insert_marker(&mut ids, &mut mask, Some(999), Some(4));
        assert_eq!(ids, vec![101, 999, 2054, 102]);
        assert_eq!(mask, vec![1; 4]);
    }

    #[test]
    fn insert_marker_noop_when_marker_id_is_none() {
        let mut ids = vec![101_i64, 2054, 102];
        let mut mask = vec![1_i64, 1, 1];
        insert_marker(&mut ids, &mut mask, None, Some(3));
        assert_eq!(ids, vec![101, 2054, 102]);
    }

    #[test]
    fn pad_query_extends_with_live_mask_token() {
        let mut ids = vec![101_i64, 999, 2054];
        let mut mask = vec![1_i64, 1, 1];
        pad_query(&mut ids, &mut mask, Some(103), 5);
        assert_eq!(ids, vec![101, 999, 2054, 103, 103]);
        assert_eq!(mask, vec![1, 1, 1, 1, 1], "padded positions must stay attention-live");
    }

    #[test]
    fn pad_query_truncates_when_already_longer() {
        let mut ids = vec![1_i64, 2, 3, 4, 5, 6];
        let mut mask = vec![1_i64; 6];
        pad_query(&mut ids, &mut mask, Some(103), 4);
        assert_eq!(ids, vec![1, 2, 3, 4]);
        assert_eq!(mask.len(), 4);
    }

    #[test]
    fn normalize_tokens_l2_normalizes_and_skips_padding() {
        let embeddings = Array3::from_shape_vec((1, 2, 2), vec![3.0_f32, 4.0, 1.0, 1.0]).unwrap();
        let mask = Array2::from_shape_vec((1, 2), vec![1_i64, 0]).unwrap();
        let out = normalize_tokens(&embeddings.view(), &mask);

        assert_eq!(out.len(), 1);
        let mv = &out[0];
        assert_eq!(mv.num_tokens, 1, "padded row must be dropped, not zeroed");
        assert_eq!(mv.dim, 2);
        assert_eq!(mv.data.len(), 2);
        assert!((mv.data[0] - 0.6).abs() < 1e-5);
        assert!((mv.data[1] - 0.8).abs() < 1e-5);

        let norm = (mv.data[0] * mv.data[0] + mv.data[1] * mv.data[1]).sqrt();
        assert!((norm - 1.0).abs() < 1e-4);
    }

    #[test]
    fn normalize_tokens_keeps_all_real_and_marker_rows() {
        let embeddings = Array3::from_shape_vec((1, 3, 2), vec![1.0_f32, 0.0, 0.0, 2.0, 3.0, 4.0]).unwrap();
        let mask = Array2::from_shape_vec((1, 3), vec![1_i64, 1, 1]).unwrap();
        let out = normalize_tokens(&embeddings.view(), &mask);

        assert_eq!(out[0].num_tokens, 3);
        assert_eq!(out[0].data.len(), 6);
        assert!((out[0].data[4] - 0.6).abs() < 1e-5);
        assert!((out[0].data[5] - 0.8).abs() < 1e-5);
    }

    #[test]
    fn embed_rejects_an_output_without_a_row_per_input_token() {
        use crate::inference::ort::onnx::test_models::{constant_outputs_model, session, word_tokenizer};

        // "hello" and "world" each encode to three tokens; the model returns rows for one text.
        let model = constant_outputs_model(&[("last_hidden_state", &[1, 3, 2], &[1.0; 6])]);
        let Some(session) = session("embed_rejects_an_output_without_a_row_per_input_token", &model) else {
            return;
        };
        let engine = LateInteractionEngine::new(word_tokenizer(), session, None, None, None, 0);

        let one = engine
            .embed(&["hello"], 8, EmbedRole::Document, &Deadline::start(0))
            .unwrap();
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].num_tokens, 3);
        let err = engine
            .embed(&["hello", "world"], 8, EmbedRole::Document, &Deadline::start(0))
            .expect_err("token rows for one text cannot embed two");
        assert!(matches!(err, LateInteractionError::Shape(_)), "got {err:?}");
    }

    #[test]
    fn check_token_rows_rejects_an_output_without_a_row_per_token() {
        let mask = Array2::<i64>::ones((2, 3));
        check_token_rows(&Array3::<f32>::zeros((2, 3, 4)).view(), &mask).unwrap();
        for short in [Array3::<f32>::zeros((1, 3, 4)), Array3::<f32>::zeros((2, 2, 4))] {
            let err = check_token_rows(&short.view(), &mask).expect_err("a short output must error");
            assert!(matches!(err, LateInteractionError::Shape(_)));
        }
    }

    #[test]
    fn normalize_tokens_all_padding_yields_empty_embedding() {
        let embeddings = Array3::from_shape_vec((1, 2, 2), vec![1.0_f32, 2.0, 3.0, 4.0]).unwrap();
        let mask = Array2::from_shape_vec((1, 2), vec![0_i64, 0]).unwrap();
        let out = normalize_tokens(&embeddings.view(), &mask);
        assert_eq!(out[0].num_tokens, 0);
        assert!(out[0].data.is_empty());
    }

    #[test]
    fn pooled_engine_uses_a_free_session_while_another_is_busy() {
        use crate::inference::ort::onnx::test_models::{constant_outputs_model, session, word_tokenizer};

        let name = "pooled_engine_uses_a_free_session_while_another_is_busy";
        let model = constant_outputs_model(&[("last_hidden_state", &[1, 3, 2], &[1.0; 6])]);
        let Some(first) = session(name, &model) else {
            return;
        };
        let Some(second) = session(name, &model) else {
            return;
        };
        let engine = std::sync::Arc::new(LateInteractionEngine::pooled(
            word_tokenizer(),
            crate::inference::ort::onnx::SessionPool::new(vec![first, second]),
            None,
            None,
            None,
            0,
        ));
        let held = engine.sessions.acquire();
        let (sender, receiver) = std::sync::mpsc::channel();
        let worker = std::sync::Arc::clone(&engine);
        let handle = std::thread::spawn(move || {
            let result = worker.embed(&["hello"], 8, EmbedRole::Document, &Deadline::start(0));
            let _ = sender.send(());
            result
        });
        let finished = receiver.recv_timeout(std::time::Duration::from_secs(5)).is_ok();
        drop(held);
        let result = handle.join().unwrap().expect("embed must succeed");
        assert!(finished, "a second pooled session must serve the concurrent call");
        assert_eq!(result[0].num_tokens, 3);
    }

    #[test]
    fn late_embed_stops_at_an_expired_deadline() {
        use crate::inference::ort::onnx::test_models::{constant_outputs_model, session, word_tokenizer};

        let model = constant_outputs_model(&[("last_hidden_state", &[1, 3, 2], &[1.0; 6])]);
        let Some(session) = session("late_embed_stops_at_an_expired_deadline", &model) else {
            return;
        };
        let engine = LateInteractionEngine::new(word_tokenizer(), session, None, None, None, 0);

        let error = engine
            .embed(&["hello"], 8, EmbedRole::Document, &Deadline::expired())
            .expect_err("an expired deadline");

        assert!(
            matches!(
                error,
                LateInteractionError::Deadline(crate::XbergError::Timeout { limit_ms: 1000, .. })
            ),
            "got {error:?}"
        );
    }

    /// Keeps the only session of `engine` busy for longer than a one second limit.
    fn occupy(engine: &std::sync::Arc<LateInteractionEngine>) -> std::thread::JoinHandle<()> {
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

    fn timed_engine(test: &str) -> Option<std::sync::Arc<LateInteractionEngine>> {
        use crate::inference::ort::onnx::test_models::{constant_outputs_model, session, word_tokenizer};

        let model = constant_outputs_model(&[("last_hidden_state", &[1, 3, 2], &[1.0; 6])]);
        let session = session(test, &model)?;
        let engine = LateInteractionEngine::new(word_tokenizer(), session, None, None, None, 0);
        Some(std::sync::Arc::new(engine))
    }

    fn one_second_config() -> crate::core::config::LateInteractionConfig {
        crate::core::config::LateInteractionConfig {
            embed_timeout_secs: 1,
            ..Default::default()
        }
    }

    #[test]
    fn a_result_that_finishes_past_the_deadline_is_a_timeout() {
        let Some(engine) = timed_engine("a_result_that_finishes_past_the_deadline_is_a_timeout") else {
            return;
        };

        let error = super::super::embed_loaded(&engine, &[] as &[&str], 8, EmbedRole::Document, &Deadline::expired())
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

        let config = one_second_config();

        let error = super::super::embed_multi_vector_on(&["hello"], &config, EmbedRole::Document, |_| Ok(engine))
            .expect_err("the deadline");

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

        let (texts, config) = (vec!["hello".to_string()], one_second_config());

        let error = super::super::embed_multi_vector_async_on(texts, &config, EmbedRole::Document, |_| Ok(engine))
            .await
            .expect_err("the deadline");

        holder.join().expect("holder");
        assert!(
            matches!(error, crate::XbergError::Timeout { limit_ms: 1000, .. }),
            "{error:?}"
        );
    }
}

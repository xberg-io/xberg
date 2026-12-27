//! Cross-encoder ONNX inference engine.
//!
//! Core inference pipeline for ONNX-based cross-encoder reranking.
//! `rerank()` takes `&self` so one engine can be shared via `Arc`; the session
//! sits behind a mutex (one per pooled session) because `ort::Session::run()` takes `&mut self`.
//!
//! Mirrors `crates/xberg/src/embeddings/engine.rs` with three changes:
//! - Tokenizer encodes `(query, document)` pairs via `EncodeInput::Dual`.
//! - Output is `[batch, 1]` or `[batch]` logits — squeezed to `Vec<f32>`.
//! - No pooling step — cross-encoders pool internally.
//!
//! # Qwen3 generative-reranker head
//!
//! In addition to the classic cross-encoder head above, this engine supports
//! Qwen3 generative-reranker checkpoints (e.g. `Qwen/Qwen3-Reranker-0.6B`),
//! selected via [`RerankerHead::Qwen3Generative`]. These models are causal LMs
//! repurposed for reranking: the ONNX output is `[batch, seq, vocab]` logits,
//! and relevance is read off the **last token's** logits at the "yes"/"no"
//! token ids, softmaxed into a probability. See [`qwen3_scores`] and
//! `rerank_batch` for the extraction logic, and the module-level chat-template
//! constants [`QWEN3_QUERY_PREFIX`] / [`QWEN3_DOCUMENT_SUFFIX`] for the
//! prompt wrapping applied at encode time.
//!
//! [`cross_encoder_scores`] and its tests are ported from fastembed-rs `logits_to_scores`
//! (v7.7.1; Apache-2.0, Copyright 2026 Anush008 and contributors), and modified by Xberg: renamed,
//! returning [`RerankError`], and called for the cross-encoder head only. The Apache-2.0 text ships
//! in `LICENSE-THIRD-PARTY`; see also the repository ATTRIBUTIONS.md.
//!

use crate::deadline::Deadline;
use ndarray::{ArrayView, ArrayView3, Dim, Dimension, IxDynImpl, s};
use ort::value::Value;
use thiserror::Error;
use tokenizers::{EncodeInput, InputSequence, Tokenizer};

use crate::core::config::reranker::RerankerHead;

/// Errors that can occur during cross-encoder reranking inference.
///
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Error)]
pub enum RerankError {
    /// Tokenization failed with the given message.
    #[error("Tokenizer error: {0}")]
    Tokenizer(String),
    /// ONNX Runtime returned an error during inference.
    #[error("ONNX Runtime error: {0}")]
    Ort(#[from] ort::Error),
    /// The model output tensor had an unexpected shape.
    #[error("Tensor shape error: {0}")]
    Shape(String),
    /// The model produced no output tensors.
    #[error("Model produced no output tensors")]
    NoOutput,
    /// The call's time limit ran out between batches.
    #[error("{0}")]
    Deadline(crate::XbergError),
}

/// Chat-template prefix prepended to the query for Qwen3 generative rerankers.
///
/// Frames the (query, document) pair as an instruction-following judgment task,
/// matching the prompt format Qwen3-Reranker was fine-tuned on. Applied only
/// when [`RerankerHead::Qwen3Generative`] is selected.
const QWEN3_QUERY_PREFIX: &str = "<|im_start|>system\n\
Judge whether the Document meets the requirements based on the Query and the Instruct provided. \
Note that the answer can only be \"yes\" or \"no\".<|im_end|>\n\
<|im_start|>user\n\
<Instruct>: Given a web search query, retrieve relevant passages that answer the query\n\
<Query>: ";

/// Chat-template suffix appended after the document for Qwen3 generative rerankers.
///
/// Closes the user turn and opens an empty assistant turn (with an empty
/// `<think>` block, matching Qwen3's reasoning-model chat template) so the
/// model's very next token is its yes/no judgment.
const QWEN3_DOCUMENT_SUFFIX: &str = "<|im_end|>\n<|im_start|>assistant\n<think>\n\n</think>\n\n";

/// Cross-encoder reranking model with thread-safe inference.
///
/// The `rerank()` method takes `&self`, allowing it to be shared across threads
/// via `Arc<RerankerEngine>`; concurrent calls run on separate sessions up to the configured
/// sessions per model (default 1, so they serialize on the one session lock).
///
/// Supports two scoring heads, selected by `head`:
/// - [`RerankerHead::CrossEncoder`] (default) — the original single-logit path.
/// - [`RerankerHead::Qwen3Generative`] — Qwen3 generative-reranker path; requires
///   `true_token_id` / `false_token_id` to have been resolved from the tokenizer.
///
#[cfg_attr(alef, alef(skip))]
pub struct RerankerEngine {
    tokenizer: Tokenizer,
    sessions: crate::inference::ort::onnx::SessionPool,
    need_token_type_ids: bool,
    head: RerankerHead,
    /// Token id for "yes" (relevant). Only set/used for [`RerankerHead::Qwen3Generative`].
    true_token_id: Option<u32>,
    /// Token id for "no" (not relevant). Only set/used for [`RerankerHead::Qwen3Generative`].
    false_token_id: Option<u32>,
}

impl RerankerEngine {
    /// Create a new reranker engine from a pre-built session and tokenizer.
    ///
    /// `head` selects the scoring path. `true_token_id` / `false_token_id` are
    /// the tokenizer ids for "yes" / "no" (resolved by the caller at load time,
    /// e.g. via `Tokenizer::token_to_id`) and are only consulted when
    /// `head == RerankerHead::Qwen3Generative`; pass `None` for the classic
    /// cross-encoder path.
    #[cfg(test)]
    pub(crate) fn new(
        tokenizer: Tokenizer,
        session: ort::session::Session,
        head: RerankerHead,
        true_token_id: Option<u32>,
        false_token_id: Option<u32>,
    ) -> Self {
        Self::pooled(
            tokenizer,
            crate::inference::ort::onnx::SessionPool::new(vec![session]),
            head,
            true_token_id,
            false_token_id,
        )
    }

    /// Create an engine served by several sessions of one model.
    pub(crate) fn pooled(
        tokenizer: Tokenizer,
        sessions: crate::inference::ort::onnx::SessionPool,
        head: RerankerHead,
        true_token_id: Option<u32>,
        false_token_id: Option<u32>,
    ) -> Self {
        let need_token_type_ids = sessions.has_input("token_type_ids");
        Self {
            tokenizer,
            sessions,
            need_token_type_ids,
            head,
            true_token_id,
            false_token_id,
        }
    }

    /// Score a batch of `(query, document)` pairs.
    ///
    /// Returns one logit per pair in the same order as the input.
    /// Apply sigmoid to convert logits to `[0, 1]` scores.
    ///
    /// This method is **thread-safe** — multiple threads can call `rerank()`
    /// concurrently on the same `RerankerEngine` instance.
    pub(crate) fn rerank(
        &self,
        query: &str,
        documents: &[&str],
        batch_size: usize,
        deadline: &Deadline,
    ) -> Result<Vec<f32>, RerankError> {
        if documents.is_empty() {
            return Ok(Vec::new());
        }

        let batch_size = if batch_size == 0 { 32 } else { batch_size };
        let max_length = self.tokenizer.get_truncation().map(|t| t.max_length);
        let batch_size = effective_batch_size(self.head, batch_size, max_length);

        crate::inference::ort::onnx::run_in_length_order(
            documents,
            batch_size,
            |batch| {
                self.encode_documents(query, batch)
                    .map(|encodings| crate::inference::ort::onnx::token_counts(&encodings))
            },
            |batch| {
                deadline.check().map_err(RerankError::Deadline)?;
                self.rerank_batch(query, batch)
            },
        )
    }

    /// Tokenize one batch, wrapping each document in the Qwen3 chat template when
    /// the generative head is selected and encoding `(query, document)` pairs otherwise.
    fn encode_documents(&self, query: &str, documents: &[&str]) -> Result<Vec<tokenizers::Encoding>, RerankError> {
        if self.head == RerankerHead::Qwen3Generative {
            return encode_qwen3(&self.tokenizer, query, documents);
        }
        let pairs: Vec<EncodeInput<'_>> = documents
            .iter()
            .map(|doc| {
                EncodeInput::Dual(
                    InputSequence::Raw(std::borrow::Cow::Borrowed(query)),
                    InputSequence::Raw(std::borrow::Cow::Borrowed(doc)),
                )
            })
            .collect();
        self.tokenizer
            .encode_batch(pairs, true)
            .map_err(|e| RerankError::Tokenizer(e.to_string()))
    }

    /// Turn the raw ONNX output tensor into one relevance score per document.
    fn decode_scores(
        &self,
        tensor: &ArrayView<f32, Dim<IxDynImpl>>,
        last_token_indices: &[usize],
    ) -> Result<Vec<f32>, RerankError> {
        let scores = match self.head {
            RerankerHead::CrossEncoder => cross_encoder_scores(tensor, last_token_indices.len())?,
            RerankerHead::Qwen3Generative => {
                let true_id = self
                    .true_token_id
                    .ok_or_else(|| RerankError::Shape("Qwen3 head requires a resolved true_token_id".to_string()))?;
                let false_id = self
                    .false_token_id
                    .ok_or_else(|| RerankError::Shape("Qwen3 head requires a resolved false_token_id".to_string()))?;

                if tensor.dim().ndim() != 3 {
                    return Err(RerankError::Shape(format!(
                        "Qwen3 generative head expects a 3D [batch, seq, vocab] output tensor, got {}D",
                        tensor.dim().ndim()
                    )));
                }
                let logits: ArrayView3<f32> = tensor
                    .view()
                    .into_dimensionality::<ndarray::Ix3>()
                    .map_err(|e| RerankError::Shape(format!("Failed to reshape Qwen3 output to 3D: {e}")))?;
                qwen3_scores(&logits, true_id, false_id, last_token_indices)?
            }
        };

        Ok(scores)
    }

    /// Score a single batch of `(query, document)` pairs.
    fn rerank_batch(&self, query: &str, documents: &[&str]) -> Result<Vec<f32>, RerankError> {
        let encodings = self.encode_documents(query, documents)?;

        let crate::inference::ort::onnx::BatchTensors {
            input_ids,
            attention_mask: mask_tensor,
            token_type_ids,
        } = crate::inference::ort::onnx::encoding_tensors(&encodings, self.need_token_type_ids)
            .map_err(|e| RerankError::Shape(e.to_string()))?;
        let encoding_length = mask_tensor.ncols();

        let last_token_indices: Vec<usize> = mask_tensor
            .outer_iter()
            .map(|row| {
                row.iter()
                    .rposition(|&m| m != 0)
                    .unwrap_or(encoding_length.saturating_sub(1))
            })
            .collect();

        let mut session_inputs = ort::inputs![
            "input_ids" => Value::from_array(input_ids)?,
            "attention_mask" => Value::from_array(mask_tensor)?,
        ];

        if let Some(token_type_ids) = token_type_ids {
            session_inputs.push(("token_type_ids".into(), Value::from_array(token_type_ids)?.into()));
        }

        let output_value = {
            let mut session = self.sessions.acquire();
            let mut outputs = session.run(session_inputs).map_err(RerankError::Ort)?;
            let names: Vec<&str> = outputs.keys().collect();
            let selected =
                crate::inference::ort::onnx::select_output_name(&names, RERANK_OUTPUT_PRECEDENCE).map(str::to_owned);
            selected.and_then(|name| outputs.remove(name))
        }
        .ok_or(RerankError::NoOutput)?;
        let tensor: ArrayView<f32, Dim<IxDynImpl>> = output_value.try_extract_array().map_err(RerankError::Ort)?;

        self.decode_scores(&tensor, &last_token_indices)
    }
}

/// Encode each document inside the Qwen3 chat template. The score is read after
/// [`QWEN3_DOCUMENT_SUFFIX`], so a prompt over the tokenizer's limit is shortened in the document,
/// never at its end.
fn encode_qwen3(
    tokenizer: &Tokenizer,
    query: &str,
    documents: &[&str],
) -> Result<Vec<tokenizers::Encoding>, RerankError> {
    let head = format!("{QWEN3_QUERY_PREFIX}{query}\n\n<Document>: ");
    let mut prompts: Vec<String> = documents
        .iter()
        .map(|document| format!("{head}{document}{QWEN3_DOCUMENT_SUFFIX}"))
        .collect();
    let encode = |prompts: &[String]| {
        tokenizer
            .encode_batch(prompts.iter().map(String::as_str).collect(), true)
            .map_err(|e| RerankError::Tokenizer(e.to_string()))
    };

    let encodings = encode(&prompts)?;
    if encodings
        .iter()
        .zip(&prompts)
        .all(|(encoding, prompt)| !is_cut(encoding, prompt))
    {
        return Ok(encodings);
    }
    for (prompt, (encoding, document)) in prompts.iter_mut().zip(encodings.iter().zip(documents)) {
        if is_cut(encoding, prompt) {
            *prompt = fit_qwen3_prompt(tokenizer, &head, document, encoding)?;
        }
    }
    encode(&prompts)
}

/// Whether the tokenizer cut `prompt` at its token limit. `tokenizers` can stop tokenizing once it
/// reaches the limit, so a cut prompt does not always come with overflowing encodings.
fn is_cut(encoding: &tokenizers::Encoding, prompt: &str) -> bool {
    let covered = encoding.get_offsets().iter().map(|&(_, end)| end).max().unwrap_or(0);
    !encoding.get_overflowing().is_empty() || covered < prompt.trim_end().len()
}

/// The prompt of a `document` that did not fit, cut to the longest start of it that leaves room for
/// the suffix. `truncated` is the encoding of the whole prompt, cut by the tokenizer.
fn fit_qwen3_prompt(
    tokenizer: &Tokenizer,
    head: &str,
    document: &str,
    truncated: &tokenizers::Encoding,
) -> Result<String, RerankError> {
    let encode = |text: &str| {
        tokenizer
            .encode(text, true)
            .map_err(|e| RerankError::Tokenizer(e.to_string()))
    };
    let max_length = tokenizer
        .get_truncation()
        .map_or(QWEN3_DEFAULT_MAX_LENGTH, |truncation| truncation.max_length);
    let mut kept = max_length.saturating_sub(encode(QWEN3_DOCUMENT_SUFFIX)?.len());
    loop {
        let cut = kept
            .checked_sub(1)
            .and_then(|last| truncated.get_offsets().get(last))
            .map_or(0, |&(_, end)| end);
        let mut length = cut.saturating_sub(head.len()).min(document.len());
        while !document.is_char_boundary(length) {
            length -= 1;
        }
        let prompt = format!("{head}{}{QWEN3_DOCUMENT_SUFFIX}", &document[..length]);
        // An empty document would score every candidate alike. ~keep
        if length == 0 {
            return Err(RerankError::Tokenizer(format!(
                "the query and the Qwen3 prompt template leave no room for the document within the model's limit of \
                 {max_length} tokens"
            )));
        }
        // Cutting the text can change how its last word tokenizes, so the result is measured again. ~keep
        if !is_cut(&encode(&prompt)?, &prompt) {
            return Ok(prompt);
        }
        kept -= 1;
    }
}

/// Vocabulary width of the Qwen3 ONNX graph, which emits logits at every position.
const QWEN3_VOCAB_SIZE: usize = 151_669;

/// Upper bound on the `[batch, seq, vocab]` f32 logits tensor of one Qwen3 batch (1 GiB).
const QWEN3_LOGIT_BUDGET_BYTES: usize = 1 << 30;

/// Sequence length assumed when the tokenizer carries no truncation limit.
const QWEN3_DEFAULT_MAX_LENGTH: usize = 512;

/// Rows per ONNX run: the requested size, lowered for the Qwen3 head so its logits tensor stays
/// within [`QWEN3_LOGIT_BUDGET_BYTES`]. The published graph computes vocabulary logits at every
/// position, so memory scales with `batch * seq * vocab`. Always at least one row.
fn effective_batch_size(head: RerankerHead, requested: usize, max_length: Option<usize>) -> usize {
    if head != RerankerHead::Qwen3Generative {
        return requested;
    }
    let row_bytes = max_length.unwrap_or(QWEN3_DEFAULT_MAX_LENGTH).max(1) * QWEN3_VOCAB_SIZE * size_of::<f32>();
    requested.min((QWEN3_LOGIT_BUDGET_BYTES / row_bytes).max(1))
}

/// Output names a reranker may expose its scores under, best first. A model with a single output
/// uses it regardless of name; otherwise the first output is the fallback.
const RERANK_OUTPUT_PRECEDENCE: &[&str] = &["logits"];

/// One cross-encoder logit per document: `[batch]` logits, or the first column of `[batch, n]`.
///
/// # Errors
///
/// [`RerankError::Shape`] for any other shape, including `[batch, 0]`, and when the output does
/// not hold exactly one row per document.
fn cross_encoder_scores(tensor: &ArrayView<f32, Dim<IxDynImpl>>, documents: usize) -> Result<Vec<f32>, RerankError> {
    let scores: Vec<f32> = match tensor.shape() {
        [_] => tensor.iter().copied().collect(),
        [_, width] if *width > 0 => tensor.slice(s![.., 0]).iter().copied().collect(),
        shape => {
            return Err(RerankError::Shape(format!(
                "Expected logits of shape [batch] or [batch, n], got {shape:?}"
            )));
        }
    };
    if scores.len() != documents {
        return Err(RerankError::Shape(format!(
            "Expected one score per document, got logits of shape {:?} for {documents} documents",
            tensor.shape()
        )));
    }
    Ok(scores)
}

/// Compute Qwen3 generative-reranker relevance scores from raw output logits.
///
/// `logits` has shape `[batch, seq, vocab]`. For each item `b` in the batch,
/// this reads that row's **last real token** (`last_token_indices[b]`, i.e. the
/// final position where `attention_mask == 1`), gathers the `true_id` ("yes")
/// and `false_id` ("no") entries, and returns `softmax([false_logit,
/// true_logit])[1]` — i.e. `P(yes)`. This is already a `[0, 1]` probability,
/// unlike the cross-encoder path's raw logit.
///
/// Using the per-row last-unmasked index (rather than a shared `seq_len - 1`)
/// is required for correctness under batched, right-padded tokenization: for
/// any row shorter than the batch's longest, position `seq_len - 1` is a `[PAD]`
/// token whose logits are meaningless. Mirrors the EmbedAnything `qwen3.rs`
/// reference semantics of reading the final assistant-turn token.
///
/// # Errors
///
/// Returns [`RerankError::Shape`] if `logits` has zero sequence length (no
/// token to read) or does not hold one row per document (one entry of
/// `last_token_indices`).
fn qwen3_scores(
    logits: &ArrayView3<f32>,
    true_id: u32,
    false_id: u32,
    last_token_indices: &[usize],
) -> Result<Vec<f32>, RerankError> {
    let (batch, seq_len, vocab) = logits.dim();
    if seq_len == 0 {
        return Err(RerankError::Shape(
            "Qwen3 generative head received a zero-length sequence".to_string(),
        ));
    }
    if batch != last_token_indices.len() {
        return Err(RerankError::Shape(format!(
            "Expected one score per document, got Qwen3 logits of shape {:?} for {} documents",
            logits.shape(),
            last_token_indices.len()
        )));
    }

    let true_id = true_id as usize;
    let false_id = false_id as usize;
    if true_id >= vocab || false_id >= vocab {
        return Err(RerankError::Shape(format!(
            "Qwen3 true/false token id out of vocab range: true={true_id}, false={false_id}, vocab={vocab}"
        )));
    }

    let mut scores = Vec::with_capacity(batch);
    for (b, &last_token_index) in last_token_indices.iter().enumerate() {
        let idx = last_token_index.min(seq_len - 1);
        let false_logit = logits[[b, idx, false_id]];
        let true_logit = logits[[b, idx, true_id]];
        let max_logit = false_logit.max(true_logit);
        let false_exp = (false_logit - max_logit).exp();
        let true_exp = (true_logit - max_logit).exp();
        let denom = false_exp + true_exp;
        scores.push(true_exp / denom);
    }

    Ok(scores)
}

#[cfg(test)]
mod tests {
    use super::super::sigmoid_f32 as sigmoid;
    use super::*;

    /// A word-level tokenizer that, like Qwen3's, has the turn markers as added special tokens.
    fn template_tokenizer(max_length: usize) -> Tokenizer {
        use tokenizers::{AddedToken, models::wordlevel::WordLevel, pre_tokenizers::whitespace::WhitespaceSplit};

        let words = ["[UNK]", "doc", "assistant", "<think>", "</think>"];
        let model = WordLevel::builder()
            .vocab(words.iter().zip(0..).map(|(word, id)| (word.to_string(), id)).collect())
            .unk_token("[UNK]".into())
            .build()
            .expect("word-level vocabulary");
        let mut tokenizer = Tokenizer::new(model);
        tokenizer.with_pre_tokenizer(Some(WhitespaceSplit));
        tokenizer
            .add_special_tokens(["<|im_start|>", "<|im_end|>"].map(|token| AddedToken::from(token, true)))
            .expect("special tokens");
        tokenizer.with_padding(Some(tokenizers::PaddingParams::default()));
        tokenizer
            .with_truncation(Some(tokenizers::TruncationParams {
                max_length,
                ..Default::default()
            }))
            .expect("truncation");
        tokenizer
    }

    #[test]
    fn a_long_qwen3_document_is_cut_and_the_template_suffix_is_kept() {
        let unbounded = template_tokenizer(10_000);
        let ids = |text: &str| unbounded.encode(text, true).expect("encodes").get_ids().to_vec();
        let head = ids(&format!("{QWEN3_QUERY_PREFIX}query\n\n<Document>: "));
        let suffix = ids(QWEN3_DOCUMENT_SUFFIX);
        let tokenizer = template_tokenizer(head.len() + 10 + suffix.len());
        let long = "doc ".repeat(100);

        let encodings = encode_qwen3(&tokenizer, "query", &[&long, "doc doc"]).expect("encodes");

        let expected = [head.clone(), vec![1; 10], suffix.clone()].concat();
        assert_eq!(encodings[0].get_ids(), expected);
        let short = [head, vec![1; 2], suffix].concat();
        assert_eq!(&encodings[1].get_ids()[..short.len()], short);
    }

    #[test]
    fn a_qwen3_query_that_leaves_no_room_for_the_document_is_an_error() {
        let unbounded = template_tokenizer(10_000);
        let count = |text: &str| unbounded.encode(text, true).expect("encodes").len();
        let frame = count(&format!("{QWEN3_QUERY_PREFIX}query\n\n<Document>: ")) + count(QWEN3_DOCUMENT_SUFFIX);

        for max_length in [16, frame] {
            let tokenizer = template_tokenizer(max_length);

            let error = encode_qwen3(&tokenizer, "query", &["doc"]).expect_err("no token is left for the document");

            assert!(matches!(error, RerankError::Tokenizer(_)), "{error}");
            let limit = format!("limit of {max_length} tokens");
            assert!(error.to_string().contains(&limit), "{error}");
        }
    }

    #[test]
    fn qwen3_batch_cap_bounds_logit_memory_at_default_max_length() {
        let cap = effective_batch_size(RerankerHead::Qwen3Generative, 32, Some(512));
        assert_eq!(cap, 3);
        assert!(cap * 512 * QWEN3_VOCAB_SIZE * 4 <= QWEN3_LOGIT_BUDGET_BYTES);
    }

    #[test]
    fn qwen3_batch_cap_never_exceeds_the_request_and_never_reaches_zero() {
        assert_eq!(effective_batch_size(RerankerHead::Qwen3Generative, 2, Some(512)), 2);
        assert_eq!(effective_batch_size(RerankerHead::Qwen3Generative, 32, Some(8192)), 1);
        assert_eq!(effective_batch_size(RerankerHead::Qwen3Generative, 32, None), 3);
    }

    #[test]
    fn cross_encoder_batch_size_is_not_capped() {
        assert_eq!(effective_batch_size(RerankerHead::CrossEncoder, 32, Some(512)), 32);
    }

    #[test]
    fn rerank_batches_documents_by_length_and_returns_scores_in_caller_order() {
        use crate::inference::ort::onnx::test_models::{
            LENGTH_ORDER_TEXTS, padded_word_tokenizer, row_id_sum_model, session,
        };

        let name = "rerank_batches_documents_by_length_and_returns_scores_in_caller_order";
        let Some(session) = session(name, &row_id_sum_model()) else {
            return;
        };
        let engine = RerankerEngine::new(padded_word_tokenizer(), session, RerankerHead::CrossEncoder, None, None);

        let scores = engine
            .rerank("hello", &LENGTH_ORDER_TEXTS, 2, &Deadline::start(0))
            .unwrap();

        // The token ids of each pair, plus one `[PAD]` id of 3 for the fourth document.
        assert_eq!(scores, [13.0, 25.0, 14.0, 27.0]);
    }

    #[test]
    #[ignore = "needs the default reranker model and ONNX Runtime; prints timings"]
    fn length_order_keeps_default_model_scores_and_prints_timings() {
        use crate::inference::ort::onnx::test_models::{assert_close, mixed_length_texts, time_both_paths};

        let config = crate::core::config::RerankerConfig::default();
        let (repo, model_file, additional_files, max_length, head) =
            super::super::resolve_model_info(&config.model).unwrap();
        let engine = super::super::get_or_init_engine(
            &repo,
            &model_file,
            &additional_files,
            None,
            max_length,
            None,
            crate::core::config::DownloadProgress::SILENT,
            None,
            head,
        )
        .unwrap();
        let owned = mixed_length_texts();
        let documents: Vec<&str> = owned.iter().map(String::as_str).collect();
        let query = "which contract covers the harbor engine";
        let max_length = engine.tokenizer.get_truncation().map(|t| t.max_length);
        let batch_size = effective_batch_size(engine.head, 16, max_length);

        let (unsorted, sorted) = time_both_paths(
            "reranker",
            || -> Vec<f32> {
                documents
                    .chunks(batch_size)
                    .flat_map(|batch| engine.rerank_batch(query, batch).unwrap())
                    .collect()
            },
            || engine.rerank(query, &documents, 16, &Deadline::start(0)).unwrap(),
        );

        assert_eq!(sorted.len(), documents.len());
        assert_close(&unsorted, &sorted, 0);
    }

    #[test]
    fn reranker_engine_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<RerankerEngine>();
    }

    #[test]
    fn sigmoid_zero_gives_half() {
        let s = sigmoid(0.0);
        assert!((s - 0.5).abs() < 1e-6, "sigmoid(0) should be 0.5, got {s}");
    }

    #[test]
    fn sigmoid_large_positive_approaches_one() {
        let s = sigmoid(100.0);
        assert!(s > 0.99, "sigmoid(100) should be close to 1.0, got {s}");
    }

    #[test]
    fn sigmoid_large_negative_approaches_zero() {
        let s = sigmoid(-100.0);
        assert!(s < 0.01, "sigmoid(-100) should be close to 0.0, got {s}");
    }

    #[test]
    fn rerank_error_display_does_not_panic() {
        let err = RerankError::Tokenizer("test".to_string());
        assert!(format!("{err}").contains("Tokenizer"));

        let err = RerankError::Shape("bad shape".to_string());
        assert!(format!("{err}").contains("shape"));

        let err = RerankError::NoOutput;
        assert!(format!("{err}").contains("no output"));
    }

    #[test]
    fn rerank_error_implements_error_trait() {
        let err = RerankError::Shape("test".to_string());
        let _: &dyn std::error::Error = &err;
    }

    /// Build a `[batch, seq, vocab]` tensor from per-batch-item, per-token logit rows.
    fn make_logits(rows: Vec<Vec<Vec<f32>>>) -> ndarray::Array3<f32> {
        let batch = rows.len();
        let seq = rows[0].len();
        let vocab = rows[0][0].len();
        let flat: Vec<f32> = rows.into_iter().flatten().flatten().collect();
        ndarray::Array3::from_shape_vec((batch, seq, vocab), flat).expect("valid shape")
    }

    #[test]
    fn qwen3_scores_hand_computed_softmax() {
        let logits = make_logits(vec![
            vec![vec![9.0, 9.0, 9.0, 9.0], vec![0.0, 0.0, 1.0, 2.0]],
            vec![vec![9.0, 9.0, 9.0, 9.0], vec![0.0, 0.0, 2.0, 0.0]],
        ]);
        let view = logits.view();
        let scores = qwen3_scores(&view, 3, 2, &[1, 1]).expect("scores must compute");

        assert_eq!(scores.len(), 2);
        assert!(
            (scores[0] - 0.7310586).abs() < 1e-5,
            "expected P(yes) ~= 0.7310586 for item 0, got {}",
            scores[0]
        );
        assert!(
            (scores[1] - 0.1192029).abs() < 1e-5,
            "expected P(yes) ~= 0.1192029 for item 1, got {}",
            scores[1]
        );
        for &s in &scores {
            assert!((0.0..=1.0).contains(&s), "score {s} must be in [0, 1]");
        }
    }

    #[test]
    fn qwen3_scores_equal_logits_gives_half() {
        let logits = make_logits(vec![vec![vec![0.0, 0.0, 3.0, 3.0]]]);
        let view = logits.view();
        let scores = qwen3_scores(&view, 3, 2, &[0]).expect("scores must compute");
        assert_eq!(scores.len(), 1);
        assert!(
            (scores[0] - 0.5).abs() < 1e-6,
            "equal logits must give P(yes)=0.5, got {}",
            scores[0]
        );
    }

    #[test]
    fn qwen3_scores_only_reads_last_token() {
        let logits = make_logits(vec![vec![vec![0.0, 0.0, 100.0, -100.0], vec![0.0, 0.0, -100.0, 100.0]]]);
        let view = logits.view();
        let scores = qwen3_scores(&view, 3, 2, &[1]).expect("scores must compute");
        assert!(
            scores[0] > 0.99,
            "must score based on last token only, got {}",
            scores[0]
        );
    }

    #[test]
    fn qwen3_scores_reads_last_unmasked_token_under_right_padding() {
        let logits = make_logits(vec![vec![vec![0.0, 0.0, -100.0, 100.0], vec![0.0, 0.0, 100.0, -100.0]]]);
        let view = logits.view();
        let scores = qwen3_scores(&view, 3, 2, &[0]).expect("scores must compute");
        assert!(
            scores[0] > 0.99,
            "must read the last unmasked token (index 0), got {}",
            scores[0]
        );
    }

    #[test]
    fn qwen3_scores_rejects_zero_length_sequence() {
        let logits = ndarray::Array3::<f32>::zeros((1, 0, 4));
        let view = logits.view();
        let err = qwen3_scores(&view, 3, 2, &[0]).expect_err("zero-length sequence must error");
        assert!(matches!(err, RerankError::Shape(_)));
    }

    #[test]
    fn qwen3_scores_rejects_logits_without_a_row_per_document() {
        let logits = make_logits(vec![vec![vec![0.0, 0.0, 1.0, 2.0]]]);
        let view = logits.view();
        let err = qwen3_scores(&view, 3, 2, &[0, 0]).expect_err("one logits row for two documents must error");
        assert!(matches!(err, RerankError::Shape(_)));
    }

    #[test]
    fn rerank_rejects_logits_without_one_score_per_document() {
        use crate::inference::ort::onnx::test_models::{constant_outputs_model, session, word_tokenizer};

        let model = constant_outputs_model(&[("logits", &[3], &[0.5, -1.0, 2.0])]);
        let Some(session) = session("rerank_rejects_logits_without_one_score_per_document", &model) else {
            return;
        };
        let engine = RerankerEngine::new(word_tokenizer(), session, RerankerHead::CrossEncoder, None, None);

        let scores = engine
            .rerank("hello", &["hello", "world", "hello"], 8, &Deadline::start(0))
            .unwrap();
        assert_eq!(scores, [0.5, -1.0, 2.0]);
        let err = engine
            .rerank("hello", &["hello", "world"], 8, &Deadline::start(0))
            .expect_err("three logits for two documents must error");
        assert!(matches!(err, RerankError::Shape(_)), "got {err:?}");
    }

    #[test]
    fn rerank_reads_the_logits_output_when_it_is_not_first() {
        use crate::inference::ort::onnx::test_models::{constant_outputs_model, session, word_tokenizer};

        let model = constant_outputs_model(&[
            ("hidden_states", &[2, 1], &[9.0, 9.0]),
            ("logits", &[2, 1], &[0.5, -1.0]),
        ]);
        let Some(session) = session("rerank_reads_the_logits_output_when_it_is_not_first", &model) else {
            return;
        };
        let engine = RerankerEngine::new(word_tokenizer(), session, RerankerHead::CrossEncoder, None, None);

        assert_eq!(
            engine
                .rerank("hello", &["hello", "world"], 8, &Deadline::start(0))
                .unwrap(),
            [0.5, -1.0]
        );
    }

    #[test]
    fn rerank_output_precedence_reads_logits_before_the_first_output() {
        let names = ["hidden_states", "logits"];
        assert_eq!(
            crate::inference::ort::onnx::select_output_name(&names, RERANK_OUTPUT_PRECEDENCE),
            Some("logits")
        );
    }

    #[test]
    fn cross_encoder_scores_take_batch_and_the_first_column_of_batch_by_n() {
        let flat = ndarray::arr1(&[0.5_f32, -1.0]).into_dyn();
        assert_eq!(cross_encoder_scores(&flat.view(), 2).unwrap(), [0.5, -1.0]);
        let column = ndarray::arr2(&[[0.5_f32], [-1.0]]).into_dyn();
        assert_eq!(cross_encoder_scores(&column.view(), 2).unwrap(), [0.5, -1.0]);
        let wide = ndarray::arr2(&[[0.5_f32, 9.0], [-1.0, 9.0]]).into_dyn();
        assert_eq!(cross_encoder_scores(&wide.view(), 2).unwrap(), [0.5, -1.0]);
    }

    #[test]
    fn cross_encoder_scores_reject_other_shapes_and_counts() {
        let empty_width = ndarray::Array2::<f32>::zeros((2, 0)).into_dyn();
        assert!(matches!(
            cross_encoder_scores(&empty_width.view(), 2),
            Err(RerankError::Shape(_))
        ));
        let rank3 = ndarray::Array3::<f32>::zeros((2, 1, 1)).into_dyn();
        assert!(matches!(
            cross_encoder_scores(&rank3.view(), 2),
            Err(RerankError::Shape(_))
        ));
        let short = ndarray::arr1(&[0.5_f32]).into_dyn();
        assert!(matches!(
            cross_encoder_scores(&short.view(), 2),
            Err(RerankError::Shape(_))
        ));
    }

    #[test]
    fn qwen3_scores_rejects_out_of_range_token_ids() {
        let logits = make_logits(vec![vec![vec![0.0, 0.0, 1.0, 2.0]]]);
        let view = logits.view();
        let err = qwen3_scores(&view, 99, 2, &[0]).expect_err("out-of-range true_id must error");
        assert!(matches!(err, RerankError::Shape(_)));
    }

    #[test]
    fn rerank_stops_at_an_expired_deadline() {
        use crate::inference::ort::onnx::test_models::{constant_outputs_model, session, word_tokenizer};

        let model = constant_outputs_model(&[("logits", &[1], &[0.5])]);
        let Some(session) = session("rerank_stops_at_an_expired_deadline", &model) else {
            return;
        };
        let engine = RerankerEngine::new(word_tokenizer(), session, RerankerHead::CrossEncoder, None, None);

        let error = engine
            .rerank("hello", &["world"], 8, &Deadline::expired())
            .expect_err("an expired deadline");

        assert!(
            matches!(
                error,
                RerankError::Deadline(crate::XbergError::Timeout { limit_ms: 1000, .. })
            ),
            "got {error:?}"
        );
    }

    /// Keeps the only session of `engine` busy for longer than a one second limit.
    fn occupy(engine: &std::sync::Arc<RerankerEngine>) -> std::thread::JoinHandle<()> {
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

    fn timed_engine(test: &str) -> Option<std::sync::Arc<RerankerEngine>> {
        use crate::inference::ort::onnx::test_models::{constant_outputs_model, session, word_tokenizer};

        let session = session(test, &constant_outputs_model(&[("logits", &[1], &[0.5])]))?;
        let engine = RerankerEngine::new(word_tokenizer(), session, RerankerHead::CrossEncoder, None, None);
        Some(std::sync::Arc::new(engine))
    }

    fn one_second_config() -> crate::core::config::RerankerConfig {
        crate::core::config::RerankerConfig {
            rerank_timeout_secs: 1,
            ..Default::default()
        }
    }

    #[test]
    fn a_result_that_finishes_past_the_deadline_is_a_timeout() {
        let Some(engine) = timed_engine("a_result_that_finishes_past_the_deadline_is_a_timeout") else {
            return;
        };

        let error = super::super::rerank_loaded(
            &engine,
            RerankerHead::CrossEncoder,
            "hello",
            &[],
            &one_second_config(),
            &Deadline::expired(),
        )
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

        let error = super::super::rerank_local("hello", &["world".to_string()], &one_second_config(), |_| {
            Ok((engine, RerankerHead::CrossEncoder))
        })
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

        let error = super::super::rerank_local_async(
            "hello".to_string(),
            vec!["world".to_string()],
            &one_second_config(),
            |_| Ok((engine, RerankerHead::CrossEncoder)),
        )
        .await
        .expect_err("the deadline");

        holder.join().expect("holder");
        assert!(
            matches!(error, crate::XbergError::Timeout { limit_ms: 1000, .. }),
            "{error:?}"
        );
    }
}

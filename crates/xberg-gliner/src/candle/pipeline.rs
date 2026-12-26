//! Orchestrates encode → encoder.forward → heads → [`crate::candle::decode::ScorerOutput`]
//! for the Candle GLiNER2 "entities" task. New glue code (not a port) built
//! on `crate::encode_v2`'s already-shipped schema-prompt encoding;
//! see plan Task 6 module doc for why this replaces anno's separate
//! `ProcessedRecord`/`TaskMapping` machinery.

use candle_core::Tensor;
use ndarray::Array4;

use crate::{V2Encoded, encode_v2};

use crate::candle::decode::{MAX_WIDTH, ScorerOutput, build_span_idx};
use crate::candle::heads::schema_gather::SchemaGather;
use crate::candle::heads::scorer::Scorer;
use crate::candle::heads::token_gather::TokenGather;

/// Model/config references threaded through one [`run_pipeline`] call, bundled so the function
/// stays under the workspace parameter-count limit. ~keep
pub(crate) struct PipelineComponents<'a> {
    pub(crate) tokenizer: &'a crate::V2Tokenizer,
    pub(crate) splitter: &'a crate::V2Splitter,
    pub(crate) device: &'a candle_core::Device,
    pub(crate) encoder: &'a crate::candle::encoder::Encoder,
    pub(crate) heads: &'a crate::candle::heads::AllHeads,
}

/// Instances decoded for an entity schema. The count head is not consulted:
/// GLiNER2 never trains it on entity schemas, so it can predict zero and drop
/// every entity (fastino-ai/GLiNER2 fcdf40d).
const ENTITY_INSTANCES: usize = 1;

/// Run the full entities-task pipeline for one `(text, labels)` pair.
/// Returns `(scorer_out, encoded)`; `encoded.words` is needed
/// by the caller (Task 8's `extract_ner`) to decode byte offsets.
pub(crate) fn run_pipeline(
    components: PipelineComponents,
    text: &str,
    labels: &[String],
) -> crate::candle::Result<(ScorerOutput, V2Encoded)> {
    let PipelineComponents {
        tokenizer,
        splitter,
        device,
        encoder,
        heads,
    } = components;

    let encoded = encode_v2(text, labels, tokenizer, splitter)?;

    let seq_len = encoded.input_ids.len();
    ensure_input_fits(seq_len, encoder.config.max_position_embeddings)?;
    let input_ids = Tensor::from_slice(&encoded.input_ids[..], (1, seq_len), device)?;
    let attn_data: Vec<i64> = vec![1_i64; seq_len];
    let attention_mask = Tensor::from_slice(&attn_data[..], (1, seq_len), device)?;

    let hidden = encoder
        .forward(&input_ids, &attention_mask, None)
        .map_err(|e| crate::candle::GlinerCandleError::Backend(format!("[pipeline:2 encoder.forward] {e}")))?;

    // 3. Token gather. `text_positions` are already per-word token indices
    //    from `encode_v2`. ~keep
    let word_positions: Vec<u32> = encoded.text_positions.iter().map(|&p| p as u32).collect();
    let num_words = word_positions.len();
    if num_words == 0 {
        return Ok((empty_scorer_output(), encoded));
    }
    let span_rep_out = gather_and_span_rep(&hidden, &word_positions, num_words, heads, device)?;

    let struct_proj = compute_struct_proj(&hidden, &encoded.schema_positions, heads, device)?;

    let num_labels = labels.len();
    let scores_arr = score_and_reshape(span_rep_out, struct_proj, num_words, num_labels)?;

    Ok((ScorerOutput { scores: scores_arr }, encoded))
}

/// Reject input the encoder cannot read whole: a shortened input would drop entities without notice.
fn ensure_input_fits(tokens: usize, limit: usize) -> crate::candle::Result<()> {
    if tokens > limit {
        return Err(crate::candle::GlinerCandleError::InputTooLong { tokens, limit });
    }
    Ok(())
}

/// Steps 3-4: token gather followed by span representation. Split out of [`run_pipeline`] to
/// keep that function under the workspace line-count limit. ~keep
fn gather_and_span_rep(
    hidden: &Tensor,
    word_positions: &[u32],
    num_words: usize,
    heads: &crate::candle::heads::AllHeads,
    device: &candle_core::Device,
) -> crate::candle::Result<Tensor> {
    let word_indices = Tensor::from_slice(word_positions, (num_words,), device)?;
    let text_emb = TokenGather
        .forward(hidden, &word_indices)
        .map_err(|e| crate::candle::GlinerCandleError::Backend(format!("[pipeline:3 token_gather] {e}")))?;

    let span_idx_arr = build_span_idx(num_words)?;
    // index_select requires U32 indices on the CPU backend. ~keep
    let span_idx_data: Vec<u32> = span_idx_arr.iter().map(|&v| v as u32).collect();
    let span_idx = Tensor::from_slice(&span_idx_data[..], (1, num_words * MAX_WIDTH, 2), device)?;
    heads
        .span_rep
        .forward(&text_emb, &span_idx)
        .map_err(|e| crate::candle::GlinerCandleError::Backend(format!("[pipeline:4 span_rep] {e}")))
}

/// Steps 5-6: schema gather, then the struct projection for the single entity
/// instance. Split out of [`run_pipeline`] to keep that function under the
/// workspace line-count limit. ~keep
fn compute_struct_proj(
    hidden: &Tensor,
    schema_positions: &[i64],
    heads: &crate::candle::heads::AllHeads,
    device: &candle_core::Device,
) -> crate::candle::Result<Tensor> {
    // 5. Schema gather: `[P]` index first, then per-label `[E]` indices;
    //    exactly `encoded.schema_positions`' order. ~keep
    if schema_positions.is_empty() {
        return Err(crate::candle::GlinerCandleError::Backend(
            "schema_positions empty; encode_v2 must emit at least the [P] marker".to_string(),
        ));
    }
    let schema_idx: Vec<u32> = schema_positions.iter().map(|&p| p as u32).collect();
    let schema_idx_t = Tensor::from_slice(&schema_idx[..], (schema_idx.len(),), device)?;
    let sg_out = SchemaGather
        .forward(hidden, &schema_idx_t)
        .map_err(|e| crate::candle::GlinerCandleError::Backend(format!("[pipeline:5 schema_gather] {e}")))?;

    heads
        .count_lstm
        .forward(&sg_out.field_embs, ENTITY_INSTANCES, device)
        .map_err(|e| crate::candle::GlinerCandleError::Backend(format!("[pipeline:6 count_lstm] {e}")))
}

/// Steps 7-8: scorer forward pass, then read back to host as an `Array4<f32>`. Split out of [`run_pipeline`] to keep that function under the workspace
/// line-count limit. ~keep
fn score_and_reshape(
    span_rep_out: Tensor,
    struct_proj: Tensor,
    num_words: usize,
    num_labels: usize,
) -> crate::candle::Result<Array4<f32>> {
    let span_rep_per_sample = span_rep_out.squeeze(0)?;
    let scores = Scorer
        .forward(&span_rep_per_sample, &struct_proj)
        .map_err(|e| crate::candle::GlinerCandleError::Backend(format!("[pipeline:7 scorer] {e}")))?;

    let scores = scores.permute((0, 2, 3, 1))?.contiguous()?;
    // 8. Read back to host as Array4<f32>. Scores may be F16 (encoder/heads
    // run at F16 on wasm32 to fit weights in linear memory) -- to_vec1::<f32>
    // requires the tensor's actual dtype to already be F32, so cast first. ~keep
    let scores_vec: Vec<f32> = scores
        .to_dtype(candle_core::DType::F32)?
        .flatten_all()?
        .to_vec1::<f32>()?;
    Array4::from_shape_vec((ENTITY_INSTANCES, num_words, MAX_WIDTH, num_labels), scores_vec)
        .map_err(|e| crate::candle::GlinerCandleError::Backend(format!("scores reshape: {e}")))
}

fn empty_scorer_output() -> ScorerOutput {
    ScorerOutput {
        scores: Array4::zeros((0, 0, 0, 0)),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn run_pipeline_is_declared() {
        #[allow(clippy::type_complexity)]
        fn _assert_signature(
            f: fn(
                super::PipelineComponents,
                &str,
                &[String],
            ) -> crate::candle::Result<(crate::candle::decode::ScorerOutput, crate::V2Encoded)>,
        ) {
            let _ = f;
        }
        _assert_signature(super::run_pipeline);
    }

    #[test]
    fn input_over_the_encoder_limit_is_an_error() {
        assert!(super::ensure_input_fits(512, 512).is_ok());
        assert!(matches!(
            super::ensure_input_fits(513, 512),
            Err(crate::candle::GlinerCandleError::InputTooLong {
                tokens: 513,
                limit: 512
            })
        ));
    }

    // `AllHeads::from_var_builder` does not exist on wasm32. ~keep
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn entity_schemas_project_one_instance_without_a_count_prediction() {
        use candle_core::{DType, Device, Tensor};
        let device = Device::Cpu;
        // All-zero heads: a count head, if consulted, would predict 0. ~keep
        let vb = candle_nn::VarBuilder::zeros(DType::F32, &device);
        let heads = crate::candle::heads::AllHeads::from_var_builder(vb, &device).expect("heads");
        let hidden = Tensor::zeros((1, 3, 768), DType::F32, &device).expect("hidden");

        let struct_proj = super::compute_struct_proj(&hidden, &[0, 1], &heads, &device).expect("projection");

        assert_eq!(struct_proj.dims(), &[1, 1, 768]);
    }
}

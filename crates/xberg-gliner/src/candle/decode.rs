//! Span-index construction and score decoding for the Candle GLiNER2
//! pipeline. The numeric decode loop is adapted from
//! `anno::backends::gliner2_fastino::pipeline::decode_entities_with_thresholds`
//! to target `crate::Span` (byte offsets) instead of anno's
//! char-offset `Entity` type; no offset-unit conversion needed here.

use ndarray::Array3;
pub(crate) use ndarray::Array4;

use crate::{Span, Token, decode::greedy_search};

pub(crate) use crate::candle::heads::MAX_WIDTH;

/// Per-span per-label entity scores. Shape
/// `[instances, num_words, MAX_WIDTH, num_labels]`; only instance 0 is read.
/// Already-sigmoided.
pub(crate) struct ScorerOutput {
    pub scores: Array4<f32>,
}

/// Build the span-index tensor consumed by `heads::span_rep::SpanRep::forward`.
///
/// For each `(start_word, width_idx)` pair where `width_idx ∈ 0..MAX_WIDTH`,
/// emits `(start, start + width_idx)`. Out-of-range pairs (`end >= num_words`)
/// are zero-padded; those slots carry score `0.0` after the heads' forward
/// pass and are always skipped by `decode_span_scores`.
pub(crate) fn build_span_idx(num_words: usize) -> crate::candle::Result<Array3<i64>> {
    let num_spans = num_words * MAX_WIDTH;
    let mut data = Vec::with_capacity(num_spans * 2);
    for start in 0..num_words {
        for width in 0..MAX_WIDTH {
            let end = start + width;
            if end >= num_words {
                data.extend_from_slice(&[0_i64, 0_i64]);
            } else {
                data.push(start as i64);
                data.push(end as i64);
            }
        }
    }
    Array3::from_shape_vec((1, num_spans, 2), data)
        .map_err(|e| crate::candle::GlinerCandleError::Backend(format!("build_span_idx shape: {e}")))
}

/// Score-filtering and NER overlap policy for one candle decode pass. Grouped so
/// [`decode_span_scores`] stays under the workspace parameter-count limit. ~keep
pub(crate) struct SpanFilterOptions {
    pub(crate) threshold: f32,
    pub(crate) flat_ner: bool,
    pub(crate) dup_label: bool,
    pub(crate) multi_label: bool,
}

/// Read-only state threaded through the per-`start` candidate-collection helper, bundled
/// so [`collect_candidates_for_start`] stays under the workspace parameter-count limit. ~keep
struct DecodeContext<'a> {
    text: &'a str,
    words: &'a [Token],
    labels: &'a [String],
    scores: &'a Array4<f32>,
    threshold: f32,
}

/// Decode the scorer's `[instances, num_words, MAX_WIDTH, num_labels]` tensor
/// into a [`crate::SpanOutput`], applying a single global `threshold`,
/// then greedy-merging overlaps via `crate::decode::greedy_search`.
///
/// An entity schema is one instance: GLiNER2 never trains the count head on
/// entity schemas, so only instance 0 carries entities.
pub(crate) fn decode_span_scores(
    text: &str,
    words: &[Token],
    labels: &[String],
    scorer_out: &ScorerOutput,
    options: SpanFilterOptions,
) -> crate::candle::Result<crate::SpanOutput> {
    let SpanFilterOptions {
        threshold,
        flat_ner,
        dup_label,
        multi_label,
    } = options;
    let scores = &scorer_out.scores;
    // Bound by the scores tensor's word dimension, not `words.len()`: when the
    // input exceeds the encoder's position-embedding limit, `run_pipeline`
    // truncates and the scores only cover the surviving words. Indexing by the
    // full word list would walk off the array. ~keep
    let num_words = words.len().min(scores.shape()[1]);
    let ctx = DecodeContext {
        text,
        words,
        labels,
        scores,
        threshold,
    };

    let mut candidates: Vec<Span> = Vec::new();
    for start in 0..num_words {
        collect_candidates_for_start(&mut candidates, &ctx, start, num_words)?;
    }

    candidates.sort_unstable_by_key(Span::offsets);
    let spans = greedy_search(&candidates, flat_ner, dup_label, multi_label);

    Ok(crate::SpanOutput {
        texts: vec![text.to_string()],
        entities: labels.to_vec(),
        spans: vec![spans],
    })
}

/// One `start` position's contribution to `candidates`: every `(width_idx, label)` pair
/// whose score clears `ctx.threshold`, pushed as a [`Span`]. Split out of [`decode_span_scores`]
/// to keep that function's loop nesting under the workspace limit. ~keep
fn collect_candidates_for_start(
    candidates: &mut Vec<Span>,
    ctx: &DecodeContext,
    start: usize,
    num_words: usize,
) -> crate::candle::Result<()> {
    for width_idx in 0..MAX_WIDTH {
        let end_idx = start + width_idx;
        if end_idx >= num_words {
            continue;
        }
        let end_word = end_idx + 1; // exclusive ~keep
        for m in 0..ctx.labels.len() {
            let prob = ctx.scores[[0, start, width_idx, m]];
            // Written so that a NaN score never clears the threshold. ~keep
            let clears_threshold = prob >= ctx.threshold;
            if !clears_threshold {
                continue;
            }
            let byte_start = ctx.words[start].start();
            let byte_end = ctx.words[end_word - 1].end();
            if byte_start >= byte_end {
                continue;
            }
            // .get() rather than indexing: token offsets come from the
            // lowercased copy (see V2Splitter), and a lowercase form
            // that changes byte length can land these offsets out of
            // bounds or mid-character in the original text. Skip such
            // candidates instead of panicking, matching v2_decode's
            // defensive handling on the ONNX path. ~keep
            let Some(raw) = ctx.text.get(byte_start..byte_end) else {
                continue;
            };
            let surface = raw.trim();
            if surface.is_empty() {
                continue;
            }
            candidates.push(Span::new(
                0,
                byte_start,
                byte_end,
                surface.to_string(),
                ctx.labels[m].clone(),
                prob,
            )?);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_span_scores_skips_non_char_boundary_offsets() {
        use crate::Token;
        // "\u{130}a": U+0130 is two bytes, so offset 1 is mid-character. A
        // token carrying such offsets (possible when the lowercased copy is
        // longer than the original) must be skipped, not panic. ~keep
        let text = "\u{130}a";
        let words = vec![Token::new(1, 3, "ia")];
        let labels = vec!["person".to_string()];
        let mut scores = ndarray::Array4::<f32>::zeros((1, 1, MAX_WIDTH, 1));
        scores[[0, 0, 0, 0]] = 0.9;
        let out = decode_span_scores(
            text,
            &words,
            &labels,
            &ScorerOutput { scores },
            SpanFilterOptions {
                threshold: 0.5,
                flat_ner: true,
                dup_label: false,
                multi_label: false,
            },
        )
        .expect("misaligned offsets must be skipped, not panic");
        assert!(out.spans[0].is_empty());
    }

    #[test]
    fn decode_span_scores_bounds_by_scores_dim_after_truncation() {
        use crate::Token;
        // Three words, but the scores tensor only covers two (the pipeline
        // truncated the third at the position-embedding limit). Decoding must
        // stay inside the tensor instead of panicking on the third word. ~keep
        let text = "one two three";
        let words = vec![
            Token::new(0, 3, "one"),
            Token::new(4, 7, "two"),
            Token::new(8, 13, "three"),
        ];
        let labels = vec!["person".to_string()];
        let mut scores = ndarray::Array4::<f32>::zeros((1, 2, MAX_WIDTH, 1));
        scores[[0, 1, 0, 0]] = 0.9;
        let out = decode_span_scores(
            text,
            &words,
            &labels,
            &ScorerOutput { scores },
            SpanFilterOptions {
                threshold: 0.5,
                flat_ner: true,
                dup_label: false,
                multi_label: false,
            },
        )
        .expect("truncated scores must bound the decode loop");
        assert_eq!(out.spans[0].len(), 1);
        assert_eq!(out.spans[0][0].text(), "two");
    }

    #[test]
    fn build_span_idx_zero_pads_overflow() {
        let idx = build_span_idx(2).expect("build_span_idx must not fail");
        assert_eq!(idx.shape(), &[1, 2 * MAX_WIDTH, 2]);
        assert_eq!((idx[[0, 0, 0]], idx[[0, 0, 1]]), (0, 0));
        assert_eq!((idx[[0, 1, 0]], idx[[0, 1, 1]]), (0, 1));
        assert_eq!((idx[[0, 2, 0]], idx[[0, 2, 1]]), (0, 0));
        assert_eq!((idx[[0, MAX_WIDTH, 0]], idx[[0, MAX_WIDTH, 1]]), (1, 1));
    }

    #[test]
    fn decode_span_scores_drops_below_threshold_candidates() {
        use crate::Token;
        let text = "Ada Lovelace";
        let words = vec![Token::new(0, 3, "ada"), Token::new(4, 12, "lovelace")];
        let labels = vec!["person".to_string()];
        let scores = ndarray::Array4::<f32>::zeros((1, 2, MAX_WIDTH, 1));
        let out = decode_span_scores(
            text,
            &words,
            &labels,
            &ScorerOutput { scores },
            SpanFilterOptions {
                threshold: 0.5,
                flat_ner: true,
                dup_label: false,
                multi_label: false,
            },
        )
        .expect("decode must not error on all-below-threshold scores");
        assert!(out.spans[0].is_empty());
    }

    /// One word, one label: decode with `scores` set by the caller and return
    /// the number of spans found at threshold 0.5.
    fn count_spans(instance: usize, probability: f32) -> usize {
        use crate::Token;
        let words = vec![Token::new(0, 3, "ada")];
        let labels = vec!["person".to_string()];
        let mut scores = ndarray::Array4::<f32>::zeros((2, 1, MAX_WIDTH, 1));
        scores[[instance, 0, 0, 0]] = probability;
        let out = decode_span_scores(
            "Ada",
            &words,
            &labels,
            &ScorerOutput { scores },
            SpanFilterOptions {
                threshold: 0.5,
                flat_ner: true,
                dup_label: false,
                multi_label: false,
            },
        )
        .expect("decode");
        out.spans[0].len()
    }

    #[test]
    fn decode_span_scores_reads_only_the_first_instance() {
        assert_eq!(count_spans(0, 0.9), 1);
        assert_eq!(count_spans(1, 0.9), 0);
    }

    #[test]
    fn decode_span_scores_keeps_a_score_equal_to_the_threshold() {
        assert_eq!(count_spans(0, 0.5), 1);
    }

    #[test]
    fn decode_span_scores_rejects_nan() {
        assert_eq!(count_spans(0, f32::NAN), 0);
    }
}

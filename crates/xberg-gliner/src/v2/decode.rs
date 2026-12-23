use ndarray::{ArrayViewD, Ix4};

use crate::decode::{Span, SpanOutput, greedy_search};
use crate::{GlinerError, Result, Token};

/// Span-selection thresholds and NER overlap policy for one GLiNER2 decode pass. Grouped so
/// [`decode_span_scores`] stays under the workspace parameter-count limit. ~keep
#[derive(Debug, Clone, Copy)]
pub(crate) struct SpanDecodeOptions {
    pub(crate) threshold: f32,
    pub(crate) max_width: usize,
    pub(crate) flat_ner: bool,
    pub(crate) dup_label: bool,
    pub(crate) multi_label: bool,
}

/// Decode GLiNER2's `span_scores` output `(1, num_labels, num_words, max_width)`
/// into entity spans. Unlike GLiNER1's `logits`, `span_scores` values are already
/// post-sigmoid probabilities; do not apply `sigmoid()` here.
pub(crate) fn decode_span_scores(
    span_scores: ArrayViewD<'_, f32>,
    text: &str,
    words: &[Token],
    labels: &[String],
    options: SpanDecodeOptions,
) -> Result<SpanOutput> {
    let SpanDecodeOptions {
        threshold,
        max_width,
        flat_ner,
        dup_label,
        multi_label,
    } = options;
    let num_words = words.len();
    let expected_shape = vec![1, labels.len(), num_words, max_width];
    let actual_shape = span_scores.shape().to_vec();
    if actual_shape != expected_shape {
        return Err(GlinerError::UnexpectedLogitsShape {
            expected: expected_shape,
            actual: actual_shape,
        });
    }

    let span_scores = span_scores
        .into_dimensionality::<Ix4>()
        .map_err(|_| GlinerError::UnexpectedLogitsShape {
            expected: expected_shape.clone(),
            actual: actual_shape,
        })?;

    let mut spans = Vec::new();
    for (label_index, label) in labels.iter().enumerate() {
        for start in 0..num_words {
            for width_index in 0..max_width {
                let end = start + width_index;
                if end >= num_words {
                    continue;
                }
                let probability = span_scores[[0, label_index, start, width_index]];
                // Written so that a NaN score never clears the threshold. ~keep
                let clears_threshold = probability >= threshold;
                if !clears_threshold {
                    continue;
                }
                let start_token = &words[start];
                let end_token = &words[end];
                // The synthetic terminal period covers no text. ~keep
                if start_token.start() >= end_token.end() {
                    continue;
                }
                let source = text
                    .get(start_token.start()..end_token.end())
                    .ok_or(GlinerError::InvalidOffsets {
                        start: start_token.start(),
                        end: end_token.end(),
                    })?
                    .to_string();
                let span = Span::new(
                    0,
                    start_token.start(),
                    end_token.end(),
                    source,
                    label.clone(),
                    probability,
                )?;
                push_unless_duplicate(&mut spans, span);
            }
        }
    }

    spans.sort_unstable_by_key(Span::offsets);
    let resolved = greedy_search(&spans, flat_ner, dup_label, multi_label);

    Ok(SpanOutput::new(vec![text.to_string()], labels.to_vec(), vec![resolved]))
}

/// A span ending on the synthetic period covers the same text as the one ending on
/// the word before it, which the width loop pushed just before: keep the higher score.
fn push_unless_duplicate(spans: &mut Vec<Span>, span: Span) {
    match spans.last_mut() {
        Some(previous) if previous.offsets() == span.offsets() && previous.class() == span.class() => {
            if span.probability() > previous.probability() {
                *previous = span;
            }
        }
        _ => spans.push(span),
    }
}

#[cfg(test)]
mod tests {
    use ndarray::Array4;

    use super::*;

    #[test]
    fn decodes_spans_above_threshold_without_sigmoid() {
        let text = "Ada lives";
        let words = vec![Token::new(0, 3, "Ada"), Token::new(4, 9, "lives")];
        let labels = vec!["person".to_string()];
        let mut scores = Array4::<f32>::zeros((1, 1, 2, 2));
        scores[[0, 0, 0, 0]] = 0.9;
        let output = decode_span_scores(
            scores.into_dyn().view(),
            text,
            &words,
            &labels,
            SpanDecodeOptions {
                threshold: 0.5,
                max_width: 2,
                flat_ner: true,
                dup_label: false,
                multi_label: false,
            },
        )
        .expect("decoded");
        assert_eq!(output.spans[0].len(), 1);
        assert_eq!(output.spans[0][0].text(), "Ada");
        assert_eq!(output.spans[0][0].probability(), 0.9);
    }

    #[test]
    fn rejects_unexpected_shape() {
        let text = "Ada";
        let words = vec![Token::new(0, 3, "Ada")];
        let labels = vec!["person".to_string()];
        let scores = Array4::<f32>::zeros((1, 1, 1, 1));
        // wrong max_width argument (2, but tensor only has width 1) ~keep
        let result = decode_span_scores(
            scores.into_dyn().view(),
            text,
            &words,
            &labels,
            SpanDecodeOptions {
                threshold: 0.5,
                max_width: 2,
                flat_ner: true,
                dup_label: false,
                multi_label: false,
            },
        );
        assert!(result.is_err());
    }

    #[test]
    fn skips_spans_made_only_of_the_synthetic_period() {
        let text = "Ada lives";
        let words = vec![
            Token::new(0, 3, "ada"),
            Token::new(4, 9, "lives"),
            Token::new(9, 9, "."),
        ];
        let labels = vec!["person".to_string()];
        let mut scores = Array4::<f32>::zeros((1, 1, 3, 2));
        scores[[0, 0, 1, 1]] = 0.9;
        scores[[0, 0, 2, 0]] = 0.8;
        let output = decode_span_scores(
            scores.into_dyn().view(),
            text,
            &words,
            &labels,
            SpanDecodeOptions {
                threshold: 0.5,
                max_width: 2,
                flat_ner: true,
                dup_label: false,
                multi_label: false,
            },
        )
        .expect("an empty span must be skipped, not rejected");
        assert_eq!(output.spans[0].len(), 1);
        assert_eq!(output.spans[0][0].text(), "lives");
        assert_eq!(output.spans[0][0].offsets(), (4, 9));
    }

    #[test]
    fn keeps_one_span_when_a_second_one_only_adds_the_synthetic_period() {
        let words = vec![
            Token::new(0, 3, "ada"),
            Token::new(4, 9, "lives"),
            Token::new(9, 9, "."),
        ];
        let labels = vec!["person".to_string()];
        for (without_period, with_period) in [(0.7, 0.9), (0.9, 0.7)] {
            let mut scores = Array4::<f32>::zeros((1, 1, 3, 2));
            scores[[0, 0, 1, 0]] = without_period;
            scores[[0, 0, 1, 1]] = with_period;
            // The options under which overlapping spans of one label all survive. ~keep
            let output = decode_span_scores(
                scores.into_dyn().view(),
                "Ada lives",
                &words,
                &labels,
                SpanDecodeOptions {
                    threshold: 0.5,
                    max_width: 2,
                    flat_ner: false,
                    dup_label: true,
                    multi_label: false,
                },
            )
            .expect("decode");
            assert_eq!(output.spans[0].len(), 1);
            assert_eq!(output.spans[0][0].offsets(), (4, 9));
            assert_eq!(output.spans[0][0].probability(), 0.9);
        }
    }
}

//! NER backend backed by `xberg-gliner`'s `candle` module (GLiNER2 safetensors + optional LoRA).

use std::collections::HashSet;
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;
#[cfg(all(not(target_arch = "wasm32"), feature = "ner-candle-backend"))]
use std::path::PathBuf;
use std::sync::Mutex;
#[cfg(all(not(target_arch = "wasm32"), feature = "ner-candle-backend"))]
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use xberg_gliner::candle::{Gliner2Candle, GlinerCandleError};

use crate::Result;
use crate::cancellation::CancellationToken;
#[cfg(all(not(target_arch = "wasm32"), feature = "ner-candle-backend"))]
use crate::engine_cache::{DEFAULT_RESIDENT_ENGINES, EngineCache};
use crate::text::ner::{NerBackend, offsets};
use crate::types::entity::{Entity, EntityCategory};

const DEFAULT_THRESHOLD: f32 = 0.5;

/// Word tokens in the first window tried. The encoder limit counts subword tokens and the label
/// prompt, so [`detect_windowed`] splits a window that still does not fit.
const CANDLE_WINDOW_TOKENS: usize = 256;

/// Most characters shared by the two pieces of a word token that is cut because it does not fit.
const CANDLE_TOKEN_OVERLAP_CHARS: usize = 32;

/// Cache key: `(model_dir, lora_adapter_dir)`; mirrors `gline::get_or_init_backend`'s
/// cache-by-source-and-config pattern (not shared with it directly: `gline` is gated by
/// the independent `ner-onnx` feature, so a `ner-candle`-only build must not depend on
/// it) so a given (model, adapter) pair is loaded and LoRA-merged at most once per
/// process, instead of on every `process()` call.
#[cfg(all(not(target_arch = "wasm32"), feature = "ner-candle-backend"))]
type CandleBackendCacheKey = (PathBuf, Option<PathBuf>);

#[cfg(all(not(target_arch = "wasm32"), feature = "ner-candle-backend"))]
static CANDLE_BACKEND_CACHE: LazyLock<EngineCache<CandleBackendCacheKey, CandleBackend>> =
    LazyLock::new(|| EngineCache::bounded(DEFAULT_RESIDENT_ENGINES));

/// Wraps [`Gliner2Candle`] behind the [`NerBackend`] trait.
///
/// `Gliner2Candle` holds candle tensors which are not `Send`, so we wrap it
/// in a `Mutex` to satisfy the `Send + Sync` requirement of [`NerBackend`].
#[cfg_attr(alef, alef(skip))] // binding surface arrives with the NER dispatch follow-up ~keep
pub struct CandleBackend {
    model: Mutex<Gliner2Candle>,
}

impl CandleBackend {
    /// Load from a local model directory. Applies `lora_adapter_dir` if provided.
    ///
    /// `model_dir` must contain `tokenizer.json` and `model.safetensors`.
    /// `lora_adapter_dir`, when set, must contain `adapter_config.json` and
    /// `adapter_model.safetensors`; merged into the base weights at load time.
    ///
    /// Not available on `wasm32`; `Gliner2Candle::from_local` requires filesystem
    /// access, which wasm32 does not have. Use [`Self::from_bytes`] there instead.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn from_local(model_dir: &Path, lora_adapter_dir: Option<&Path>) -> crate::Result<Self> {
        let mut model = Gliner2Candle::from_local(model_dir)
            .map_err(|e| crate::XbergError::model_load("ner-candle", format!("CandleBackend load: {e}")))?;
        if let Some(adapter_dir) = lora_adapter_dir {
            let adapter_name = adapter_dir.file_name().and_then(|n| n.to_str()).unwrap_or("adapter");
            model
                .load_adapter(adapter_name, adapter_dir)
                .map_err(|e| crate::XbergError::model_load("ner-candle", format!("CandleBackend load_adapter: {e}")))?;
        }
        tracing::info!(
            model_dir = %model_dir.display(),
            adapter = ?lora_adapter_dir.map(std::path::Path::display),
            "Candle GLiNER2 backend loaded"
        );
        Ok(Self {
            model: Mutex::new(model),
        })
    }

    /// Load from a local model directory, reusing a cached, already-LoRA-merged
    /// backend when one exists for the same `(model_dir, lora_adapter_dir)` pair.
    ///
    /// Unlike [`Self::from_local`], which reloads and re-merges on every call, this
    /// is the entry point [`crate::plugins::processor::builtin::ner::make_backend`]
    /// should use so a document-processing pipeline pays the model-load + LoRA-merge
    /// cost once per (model, adapter) pair, not once per document.
    #[cfg(all(not(target_arch = "wasm32"), feature = "ner-candle-backend"))]
    pub fn get_or_init(model_dir: &Path, lora_adapter_dir: Option<&Path>) -> crate::Result<Arc<Self>> {
        let key: CandleBackendCacheKey = (model_dir.to_path_buf(), lora_adapter_dir.map(Path::to_path_buf));
        CANDLE_BACKEND_CACHE.get_or_try_init(key, || Self::from_local(model_dir, lora_adapter_dir))
    }

    /// Load from in-memory model bytes (no filesystem access; required on `wasm32`,
    /// also usable natively when the caller already has the model bytes in memory).
    pub fn from_bytes(safetensors: &[u8], tokenizer_json: &[u8], encoder_config_json: &[u8]) -> crate::Result<Self> {
        let model = Gliner2Candle::from_bytes(safetensors, tokenizer_json, encoder_config_json)
            .map_err(|e| crate::XbergError::model_load("ner-candle", format!("CandleBackend load: {e}")))?;
        Ok(Self {
            model: Mutex::new(model),
        })
    }
}

fn spans_to_entities(spans: Vec<xberg_gliner::Span>) -> Result<Vec<Entity>> {
    spans
        .into_iter()
        .map(|span| {
            let (start, end) = span.offsets();
            let start = offsets::checked_offset_to_u32(start, "start", span.text(), span.class())?;
            let end = offsets::checked_offset_to_u32(end, "end", span.text(), span.class())?;
            Ok(Entity {
                category: EntityCategory::from(span.class().to_string()),
                text: span.text().to_string(),
                start,
                end,
                confidence: Some(span.probability()),
            })
        })
        .collect()
}

/// Run `infer` over overlapping windows of `text` and merge the results into `text` coordinates.
///
/// A window for which `infer` fails with an error `too_long` accepts is split in half and retried,
/// down to pieces of one word token. A single character that still does not fit returns that error,
/// which happens when the label prompt alone is over the limit.
fn detect_windowed<E>(
    text: &str,
    window_tokens: usize,
    infer: &mut dyn FnMut(&str) -> std::result::Result<Vec<Entity>, E>,
    too_long: fn(&E) -> bool,
) -> std::result::Result<Vec<Entity>, E> {
    let mut window_offsets = Vec::new();
    let mut per_window = Vec::new();
    let mut pending = vec![(0usize, text.to_string(), window_tokens)];
    let mut tried = HashSet::new();

    while let Some((base, piece, budget)) = pending.pop() {
        // A retried window is small, so it shares half of itself to keep a mention of several words whole. ~keep
        let shared = if budget < window_tokens { budget / 2 } else { budget / 4 };
        let overlap = offsets::GLINER_WINDOW_OVERLAP_TOKENS.min(shared);
        for window in offsets::split_into_windows(&piece, budget, overlap) {
            let offset = base + window.byte_offset;
            // Overlapping pieces produce the same window again; retrying it at every level grows without bound. ~keep
            if !tried.insert((offset, window.text.len())) {
                continue;
            }
            match infer(&window.text) {
                Ok(entities) => {
                    window_offsets.push(offset);
                    per_window.push(entities);
                }
                Err(error) if too_long(&error) => {
                    // Halve what the window holds, not the budget, so a retry is always shorter. ~keep
                    let half = budget.min(offsets::token_count(&window.text)) / 2;
                    if half > 0 {
                        pending.push((offset, window.text, half));
                        continue;
                    }
                    // One word token, such as an encoded blob or unspaced script: cut it by characters. ~keep
                    let Some(pieces) = split_token(&window.text) else {
                        return Err(error);
                    };
                    pending.extend(pieces.map(|(start, piece)| (offset + start, piece.to_string(), 1)));
                }
                Err(error) => return Err(error),
            }
        }
    }

    Ok(offsets::merge_windowed_entities(&window_offsets, per_window))
}

/// [`detect_windowed`] with `cancel` asked before every forward pass, including each retry of a
/// window that was too long.
fn detect_until_stopped(
    text: &str,
    cancel: Option<&CancellationToken>,
    infer: &mut dyn FnMut(&str) -> Result<Vec<Entity>>,
) -> Result<Vec<Entity>> {
    let mut infer_unless_stopped = |window: &str| -> Result<Vec<Entity>> {
        crate::cancellation::check_stopped(cancel)?;
        infer(window)
    };
    detect_windowed(text, CANDLE_WINDOW_TOKENS, &mut infer_unless_stopped, is_input_too_long)
}

/// Two overlapping pieces of `token`, each shorter than it, with their byte offsets in it.
/// `None` when `token` is a single character.
fn split_token(token: &str) -> Option<[(usize, &str); 2]> {
    let boundaries: Vec<usize> = token
        .char_indices()
        .map(|(index, _)| index)
        .chain([token.len()])
        .collect();
    let characters = boundaries.len() - 1;
    if characters < 2 {
        return None;
    }
    let middle = characters / 2;
    let overlap = (characters / 8).min(CANDLE_TOKEN_OVERLAP_CHARS);
    let second = boundaries[middle - overlap];
    Some([(0, &token[..boundaries[middle + overlap]]), (second, &token[second..])])
}

fn inference_error(error: GlinerCandleError) -> crate::XbergError {
    crate::XbergError::inference_with_source("ner-candle", format!("CandleBackend inference: {error}"), error)
}

fn is_input_too_long(error: &crate::XbergError) -> bool {
    std::error::Error::source(error)
        .and_then(|source| source.downcast_ref::<GlinerCandleError>())
        .is_some_and(|source| matches!(source, GlinerCandleError::InputTooLong { .. }))
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl NerBackend for CandleBackend {
    async fn detect(&self, text: &str, categories: &[EntityCategory]) -> Result<Vec<Entity>> {
        let labels: Vec<&str> = if categories.is_empty() {
            default_labels().to_vec()
        } else {
            categories.iter().map(category_to_label).collect()
        };

        let model = self
            .model
            .lock()
            .map_err(|_| crate::XbergError::inference("ner-candle", "CandleBackend: model mutex poisoned"))?;

        let mut infer = |window: &str| -> Result<Vec<Entity>> {
            let spans = model
                .extract_ner(window, &labels, DEFAULT_THRESHOLD)
                .map_err(inference_error)?;
            spans_to_entities(spans)
        };

        let cancel = super::current_cancel();

        // extract_ner is CPU-bound and already synchronous; block_in_place lets tokio move
        // other tasks off this thread without requiring Send.
        //
        // Gated on tokio's presence, not the target: `ner-candle-wasm` omits `tokio-runtime`
        // and builds natively too, so a `target_arch` gate alone would reach `block_in_place`
        // with no tokio in the graph. The arms are exact complements. ~keep
        #[cfg(all(not(target_arch = "wasm32"), feature = "tokio-runtime"))]
        let entities = tokio::task::block_in_place(|| detect_until_stopped(text, cancel.as_ref(), &mut infer))?;

        #[cfg(not(all(not(target_arch = "wasm32"), feature = "tokio-runtime")))]
        let entities = detect_until_stopped(text, cancel.as_ref(), &mut infer)?;

        Ok(entities)
    }
}

/// Labels used when the caller supplies an empty `categories` slice; matches the
/// full default set the other NER backends (ONNX/LLM) use, not a narrower subset.
fn default_labels() -> &'static [&'static str] {
    &[
        "person",
        "organization",
        "location",
        "email",
        "phone",
        "date",
        "time",
        "money",
        "percent",
        "url",
    ]
}

fn category_to_label(cat: &EntityCategory) -> &str {
    match cat {
        EntityCategory::Person => "person",
        EntityCategory::Organization => "organization",
        EntityCategory::Location => "location",
        EntityCategory::Email => "email",
        EntityCategory::Phone => "phone",
        EntityCategory::Date => "date",
        EntityCategory::Time => "time",
        EntityCategory::Money => "money",
        EntityCategory::Percent => "percent",
        EntityCategory::Url => "url",
        EntityCategory::Custom(s) => s.as_str(),
    }
}

/// Bound the resident engines of this module's cache, or lift the bound with `None`.
#[cfg(all(not(target_arch = "wasm32"), feature = "ner-candle-backend"))]
pub(crate) fn set_resident_limit(max_resident: Option<std::num::NonZeroUsize>) {
    CANDLE_BACKEND_CACHE.set_limit(max_resident);
}

#[cfg(test)]
#[cfg(all(not(target_arch = "wasm32"), feature = "ner-candle-backend"))]
pub(crate) fn resident_limit() -> std::num::NonZeroUsize {
    CANDLE_BACKEND_CACHE.limit()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn category_to_label_maps_known_categories() {
        assert_eq!(category_to_label(&EntityCategory::Person), "person");
        assert_eq!(category_to_label(&EntityCategory::Organization), "organization");
        assert_eq!(category_to_label(&EntityCategory::Location), "location");
        assert_eq!(category_to_label(&EntityCategory::Email), "email");
        assert_eq!(category_to_label(&EntityCategory::Phone), "phone");
        assert_eq!(category_to_label(&EntityCategory::Date), "date");
        assert_eq!(category_to_label(&EntityCategory::Time), "time");
        assert_eq!(category_to_label(&EntityCategory::Money), "money");
        assert_eq!(category_to_label(&EntityCategory::Percent), "percent");
        assert_eq!(category_to_label(&EntityCategory::Url), "url");
        assert_eq!(
            category_to_label(&EntityCategory::Custom("product".to_string())),
            "product"
        );
    }

    #[test]
    fn from_bytes_rejects_empty_input() {
        let result = CandleBackend::from_bytes(&[], b"{}", b"{}");
        assert!(matches!(
            result,
            Err(crate::XbergError::Inference {
                component: "ner-candle",
                ..
            })
        ));
    }

    #[test]
    fn default_labels_matches_broader_backend_set() {
        // Must include the full default category set the other NER backends use,
        // not just the narrower person/organization/location/email/phone subset. ~keep
        let labels = default_labels();
        for expected in [
            "person",
            "organization",
            "location",
            "email",
            "phone",
            "date",
            "time",
            "money",
            "percent",
            "url",
        ] {
            assert!(labels.contains(&expected), "missing default label: {expected}");
        }
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "ner-candle-backend"))]
    #[test]
    fn get_or_init_propagates_load_errors_without_panicking() {
        let missing_dir = std::path::Path::new("/nonexistent/xberg-candle-cache-test-model-dir");
        let result = CandleBackend::get_or_init(missing_dir, None);
        assert!(result.is_err());
    }

    #[test]
    fn spans_to_entities_is_empty_for_no_spans() {
        let entities = spans_to_entities(vec![]).expect("entities");
        assert!(entities.is_empty());
    }

    #[test]
    fn spans_to_entities_converts_fields_correctly() {
        let span =
            xberg_gliner::Span::new(0, 0, 5, "Alice".to_string(), "person".to_string(), 0.92).expect("valid span");
        let entities = spans_to_entities(vec![span]).expect("entities");

        assert_eq!(entities.len(), 1);
        let e = &entities[0];
        assert_eq!(e.text, "Alice");
        assert_eq!(e.category, EntityCategory::Person);
        assert_eq!(e.start, 0);
        assert_eq!(e.end, 5);
        assert!((e.confidence.unwrap() - 0.92).abs() < 1e-5);
    }

    #[derive(Debug, PartialEq)]
    struct TooLong;

    /// Stands in for a model that reads at most `limit` words and reports the word `marker`.
    fn marker_model(limit: usize) -> impl FnMut(&str) -> std::result::Result<Vec<Entity>, TooLong> {
        move |window| {
            if window.split_whitespace().count() > limit {
                return Err(TooLong);
            }
            Ok(offsets::entities_for_every_occurrence(
                window,
                "marker",
                EntityCategory::Person,
                None,
            ))
        }
    }

    #[test]
    fn detect_windowed_reaches_text_past_the_first_window() {
        let text = format!("{}marker end", "filler ".repeat(2_000));

        for limit in [1_000, 40] {
            let entities = detect_windowed(&text, 256, &mut marker_model(limit), |_| true).expect("detection");

            assert_eq!(entities.len(), 1, "limit {limit}: {entities:?}");
            assert_eq!(&text[entities[0].start as usize..entities[0].end as usize], "marker");
            assert_eq!(entities[0].start, 14_000);
        }
    }

    #[test]
    fn detect_windowed_returns_the_error_when_no_split_fits() {
        let mut calls = 0;
        let result = detect_windowed(
            "one two three four",
            256,
            &mut |_| {
                calls += 1;
                Err(TooLong)
            },
            |_| true,
        );

        assert_eq!(result, Err(TooLong));
        assert_eq!(
            calls, 8,
            "four tokens, three pairs, both words of the last pair, then \"ur\" and \"r\""
        );
    }

    #[test]
    fn detect_windowed_reads_a_single_token_longer_than_the_limit() {
        for filler in ["x", "é", "字"] {
            let run = filler.repeat(3_000);
            let text = format!("{run}marker{run} {run} marker");
            let mut model = |window: &str| {
                if window.len() > 100 {
                    return Err(TooLong);
                }
                Ok(offsets::entities_for_every_occurrence(
                    window,
                    "marker",
                    EntityCategory::Person,
                    None,
                ))
            };

            let entities = detect_windowed(&text, 256, &mut model, |_| true).expect("detection");

            let found: Vec<(usize, usize)> = entities
                .iter()
                .map(|entity| (entity.start as usize, entity.end as usize))
                .collect();
            let expected: Vec<(usize, usize)> = text
                .match_indices("marker")
                .map(|(start, matched)| (start, start + matched.len()))
                .collect();
            assert_eq!(expected.len(), 2);
            assert_eq!(found, expected, "filler {filler}");
        }
    }

    #[test]
    fn detect_windowed_keeps_a_multi_word_mention_whole_when_it_retries() {
        let text = format!("Contact Jane Doe: {}", "x".repeat(200));
        let mut model = |window: &str| {
            if window.len() > 100 {
                return Err(TooLong);
            }
            Ok(offsets::entities_for_every_occurrence(
                window,
                "Jane Doe",
                EntityCategory::Person,
                None,
            ))
        };

        let entities = detect_windowed(&text, 256, &mut model, |_| true).expect("detection");

        let found: Vec<(u32, u32)> = entities.iter().map(|entity| (entity.start, entity.end)).collect();
        assert_eq!(found, vec![(8, 16)]);
    }

    #[test]
    fn detect_windowed_tries_each_window_once() {
        let words: String = (0..600).map(|index| format!("w{index} ")).collect();
        let long_token = "x".repeat(150);
        let text = format!("{words}{long_token} {words}");
        let mut calls_with_the_whole_token = 0;
        let mut model = |window: &str| {
            if window == long_token {
                calls_with_the_whole_token += 1;
            }
            if window.contains(&long_token) {
                return Err(TooLong);
            }
            Ok(Vec::new())
        };

        detect_windowed(&text, 256, &mut model, |_| true).expect("detection");

        assert_eq!(calls_with_the_whole_token, 1);
    }

    #[test]
    fn detect_windowed_does_not_retry_other_errors() {
        let mut calls = 0;
        let result = detect_windowed(
            "one two three four",
            256,
            &mut |_| {
                calls += 1;
                Err(TooLong)
            },
            |_| false,
        );

        assert_eq!(result, Err(TooLong));
        assert_eq!(calls, 1);
    }

    #[test]
    fn detect_until_stopped_starts_no_forward_pass_after_cancellation_or_the_time_limit() {
        let text = "filler ".repeat(2_000);
        let stops: [fn(&CancellationToken); 2] = [CancellationToken::cancel, CancellationToken::request_stop];

        for stop in stops {
            let token = CancellationToken::new();
            let mut calls = 0;

            let result = detect_until_stopped(&text, Some(&token), &mut |_| {
                calls += 1;
                stop(&token);
                Ok(Vec::new())
            });

            assert!(matches!(result, Err(crate::XbergError::Cancelled)));
            assert_eq!(calls, 1);
        }
    }

    #[test]
    fn detect_until_stopped_reads_every_window_with_a_live_token() {
        let text = "filler ".repeat(600);
        let token = CancellationToken::new();
        let mut calls = 0;

        detect_until_stopped(&text, Some(&token), &mut |_| {
            calls += 1;
            Ok(Vec::new())
        })
        .expect("an uncancelled run completes");

        assert_eq!(calls, 3);
    }

    #[test]
    fn only_the_input_length_error_asks_for_a_smaller_window() {
        let too_long = inference_error(GlinerCandleError::InputTooLong {
            tokens: 513,
            limit: 512,
        });
        let other = inference_error(GlinerCandleError::Backend("broken".to_string()));

        assert!(is_input_too_long(&too_long));
        assert!(!is_input_too_long(&other));
    }
}

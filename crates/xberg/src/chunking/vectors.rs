//! Attach sparse (SPLADE) and late-interaction (ColBERT) vectors to chunks.
//!
//! Mirrors the dense-embedding attachment pattern in
//! [`crate::embeddings::generate_embeddings_for_chunks`]: given one precomputed vector
//! per chunk, in the same order as the chunks, zip them onto
//! [`crate::types::Chunk::sparse_embedding`] / [`crate::types::Chunk::late_interaction`].
//!
//! The `apply_*` functions below are pure zip/assign — they always compile and carry no
//! ONNX dependency, so they are unit-tested directly with hand-built vectors. The
//! `generate_*_for_chunks` functions additionally call the ONNX-backed
//! [`crate::sparse_embeddings::embed_sparse`] / [`crate::late_interaction::embed_multi_vector`]
//! engines and are gated behind the same Cargo features those functions require.
//!
//! # Pipeline wiring
//!
//! [`crate::core::config::ChunkingConfig`] (defined in
//! `crates/xberg/src/core/config/processing.rs`) carries `sparse_embedding:
//! Option<SparseEmbeddingConfig>` and `late_interaction: Option<LateInteractionConfig>`
//! fields alongside the existing `embedding: Option<EmbeddingConfig>`.
//! `crate::core::pipeline::features::execute_chunking` calls
//! [`generate_sparse_vectors_for_chunks`] / [`generate_late_interaction_vectors_for_chunks`]
//! the same way it calls `crate::embeddings::generate_embeddings_for_chunks` — guarded by
//! an `if let Some(ref config) = chunking_config.sparse_embedding` (respectively
//! `late_interaction`) check, with failures pushed onto `result.processing_warnings`
//! rather than aborting extraction.

use crate::error::{Result, XbergError};
use crate::types::Chunk;

/// Dense vectors already computed for one document, keyed by the exact text the model was
/// given. The semantic chunker embeds its segments to find topic boundaries, and a chunk that
/// is one of those segments takes the vector from here. A preset with a document prefix gives
/// the model a different text for the chunk, so it never matches.
///
/// One value serves one embedding configuration: the key does not name the model.
#[derive(Default)]
pub(crate) struct EmbeddingMemo {
    #[cfg(feature = "embeddings")]
    vectors: std::cell::RefCell<std::collections::HashMap<String, Vec<f32>>>,
}

#[cfg(feature = "embeddings")]
impl EmbeddingMemo {
    /// One vector per text, in order. Only the texts without a stored vector reach `embed`.
    pub(crate) fn embed<T: AsRef<str>>(
        &self,
        texts: &[T],
        embed: impl FnOnce(&[&str]) -> Result<Vec<Vec<f32>>>,
    ) -> Result<Vec<Vec<f32>>> {
        let mut vectors = self.vectors.borrow_mut();
        let missing: Vec<&str> = texts
            .iter()
            .map(AsRef::as_ref)
            .filter(|text| !vectors.contains_key(*text))
            .collect();
        if !missing.is_empty() {
            let embedded = embed(&missing)?;
            if embedded.len() != missing.len() {
                return Err(XbergError::validation(format!(
                    "Embedding returned {got} vectors for {expected} texts",
                    got = embedded.len(),
                    expected = missing.len(),
                )));
            }
            vectors.extend(missing.iter().map(|&text| text.to_string()).zip(embedded));
        }
        Ok(texts
            .iter()
            .filter_map(|text| vectors.get(text.as_ref()).cloned())
            .collect())
    }
}

/// Embed `texts` `window` at a time through `embed`, asking `stop` before every window.
/// `None` when `stop` ended the run: no partial vector list is returned.
///
/// With `sort_by_length`, each window is handed to `embed` shortest text first, because a
/// tokenizer pads a batch to its longest text and a window of similar lengths wastes less
/// padding. The vectors come back in the order of `texts` either way.
#[cfg(any(feature = "embeddings", feature = "sparse-embeddings", feature = "late-interaction"))]
pub(crate) fn embed_in_windows<V>(
    texts: &[&str],
    window: usize,
    sort_by_length: bool,
    stop: &dyn Fn() -> bool,
    embed: &mut dyn FnMut(&[&str]) -> Result<Vec<V>>,
) -> Result<Option<Vec<V>>> {
    let mut vectors = Vec::with_capacity(texts.len());
    for window_texts in texts.chunks(window.max(1)) {
        if stop() {
            return Ok(None);
        }
        if !sort_by_length || window_texts.len() < 2 {
            vectors.extend(embed(window_texts)?);
            continue;
        }
        let mut order: Vec<usize> = (0..window_texts.len()).collect();
        order.sort_by_key(|&i| window_texts[i].len());
        let sorted: Vec<&str> = order.iter().map(|&i| window_texts[i]).collect();
        let embedded = embed(&sorted)?;
        if embedded.len() != sorted.len() {
            return Err(XbergError::validation(format!(
                "Embedding returned {got} vectors for {expected} texts; refusing to restore their order",
                got = embedded.len(),
                expected = sorted.len(),
            )));
        }
        let mut slots: Vec<Option<V>> = std::iter::repeat_with(|| None).take(sorted.len()).collect();
        for (index, vector) in order.into_iter().zip(embedded) {
            slots[index] = Some(vector);
        }
        vectors.extend(slots.into_iter().flatten());
    }
    Ok(Some(vectors))
}

/// The batch size the sparse and late-interaction engines fall back to for a `batch_size` of zero.
#[cfg(any(feature = "sparse-embeddings", feature = "late-interaction"))]
const DEFAULT_VECTOR_BATCH_SIZE: usize = 16;

/// Assign one precomputed [`crate::SparseEmbedding`] to each chunk, in order.
///
/// # Errors
///
/// Returns [`XbergError::Validation`] if `vectors.len() != chunks.len()` — a positional
/// zip would otherwise misalign vectors with the wrong chunks. On error, `chunks` is left
/// untouched.
///
/// `#[allow(dead_code)]`: always compiled (unlike [`generate_sparse_vectors_for_chunks`]),
/// but its only non-test caller is gated behind `sparse-embeddings`, so a build without
/// that feature (and without `--tests`) would otherwise flag this as dead code.
#[allow(dead_code)]
pub(crate) fn apply_sparse_vectors(chunks: &mut [Chunk], vectors: Vec<crate::SparseEmbedding>) -> Result<()> {
    if chunks.len() != vectors.len() {
        return Err(XbergError::Validation {
            message: format!(
                "Sparse-embedding generation returned {got} vectors for {expected} chunks; refusing to \
                 attach vectors because a positional zip would misalign them with the wrong chunks",
                got = vectors.len(),
                expected = chunks.len(),
            ),
            source: None,
        });
    }

    for (chunk, vector) in chunks.iter_mut().zip(vectors) {
        chunk.sparse_embedding = Some(vector);
    }

    Ok(())
}

/// Generate sparse (SPLADE) embeddings for `chunks`' content and attach them via
/// [`apply_sparse_vectors`].
///
/// Mirrors [`crate::embeddings::generate_embeddings_for_chunks`]. Called from
/// `crate::core::pipeline::features::execute_chunking` when
/// `ChunkingConfig::sparse_embedding` is set — see the module docs.
///
/// # Errors
///
/// Returns an error if sparse-embedding generation fails (model load, ONNX Runtime
/// unavailable, etc.) or if the returned vector count does not match `chunks.len()`.
///
/// `stop` is asked before every batch. Returns `Ok(false)`, with no vector attached, when it
/// ended the stage, and `Ok(true)` once every chunk holds its vector.
#[cfg(feature = "sparse-embeddings")]
pub(crate) fn generate_sparse_vectors_for_chunks(
    chunks: &mut [Chunk],
    config: &crate::core::config::SparseEmbeddingConfig,
    stop: &dyn Fn() -> bool,
) -> Result<bool> {
    if chunks.is_empty() {
        return Ok(true);
    }

    let window = if config.batch_size == 0 {
        DEFAULT_VECTOR_BATCH_SIZE
    } else {
        config.batch_size
    };
    let texts: Vec<&str> = chunks.iter().map(|c| c.content.as_str()).collect();
    let Some(vectors) = embed_in_windows(&texts, window, true, stop, &mut |batch| {
        crate::sparse_embeddings::embed_sparse(batch, config)
    })?
    else {
        return Ok(false);
    };
    apply_sparse_vectors(chunks, vectors)?;
    Ok(true)
}

/// Assign one precomputed [`crate::MultiVectorEmbedding`] to each chunk, in order.
///
/// # Errors
///
/// Returns [`XbergError::Validation`] if `vectors.len() != chunks.len()`. On error,
/// `chunks` is left untouched.
///
/// `#[allow(dead_code)]`: always compiled (unlike
/// [`generate_late_interaction_vectors_for_chunks`]), but its only non-test caller is
/// gated behind `late-interaction`, so a build without that feature (and without
/// `--tests`) would otherwise flag this as dead code.
#[allow(dead_code)]
pub(crate) fn apply_late_interaction_vectors(
    chunks: &mut [Chunk],
    vectors: Vec<crate::MultiVectorEmbedding>,
) -> Result<()> {
    if chunks.len() != vectors.len() {
        return Err(XbergError::Validation {
            message: format!(
                "Late-interaction embedding generation returned {got} vectors for {expected} chunks; \
                 refusing to attach vectors because a positional zip would misalign them with the wrong \
                 chunks",
                got = vectors.len(),
                expected = chunks.len(),
            ),
            source: None,
        });
    }

    for (chunk, vector) in chunks.iter_mut().zip(vectors) {
        chunk.late_interaction = Some(vector);
    }

    Ok(())
}

/// Generate ColBERT late-interaction embeddings for `chunks`' content (as documents,
/// i.e. `is_query = false`) and attach them via [`apply_late_interaction_vectors`].
///
/// See [`generate_sparse_vectors_for_chunks`] and the module docs for the pipeline
/// call-site wiring.
///
/// # Errors
///
/// Returns an error if late-interaction generation fails (model load, ONNX Runtime
/// unavailable, etc.) or if the returned vector count does not match `chunks.len()`.
///
/// `stop` is asked before every batch. Returns `Ok(false)`, with no vector attached, when it
/// ended the stage, and `Ok(true)` once every chunk holds its vector.
#[cfg(feature = "late-interaction")]
pub(crate) fn generate_late_interaction_vectors_for_chunks(
    chunks: &mut [Chunk],
    config: &crate::core::config::LateInteractionConfig,
    stop: &dyn Fn() -> bool,
) -> Result<bool> {
    if chunks.is_empty() {
        return Ok(true);
    }

    let window = if config.batch_size == 0 {
        DEFAULT_VECTOR_BATCH_SIZE
    } else {
        config.batch_size
    };
    let texts: Vec<&str> = chunks.iter().map(|c| c.content.as_str()).collect();
    let Some(vectors) = embed_in_windows(&texts, window, true, stop, &mut |batch| {
        crate::late_interaction::embed_multi_vector(batch, config, false)
    })?
    else {
        return Ok(false);
    };
    apply_late_interaction_vectors(chunks, vectors)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ChunkMetadata, ChunkType};

    #[cfg(feature = "embeddings")]
    #[test]
    fn the_memo_sends_only_texts_it_has_not_seen_and_keeps_their_order() {
        let memo = EmbeddingMemo::default();
        let mut sent = Vec::new();
        let mut embed = |texts: &[&str]| {
            sent.push(texts.join("|"));
            Ok(texts.iter().map(|text| vec![text.len() as f32]).collect())
        };

        let segments = memo.embed(&["solar", "qubits"], &mut embed).unwrap();
        // The second text is what a document prefix makes of a stored one: a different input.
        let chunks = memo.embed(&["qubits", "passage: solar", "solar"], &mut embed).unwrap();
        let repeated = memo.embed(&["solar"], &mut embed).unwrap();

        assert_eq!(segments, [vec![5.0], vec![6.0]]);
        assert_eq!(chunks, [vec![6.0], vec![14.0], vec![5.0]]);
        assert_eq!(repeated, [vec![5.0]]);
        assert_eq!(sent, ["solar|qubits", "passage: solar"]);
    }

    fn test_chunk(content: &str) -> Chunk {
        Chunk {
            content: content.to_string(),
            chunk_type: ChunkType::default(),
            embedding: None,
            sparse_embedding: None,
            late_interaction: None,
            metadata: ChunkMetadata {
                byte_start: 0,
                byte_end: content.len(),
                token_count: None,
                chunk_index: 0,
                total_chunks: 1,
                first_page: None,
                last_page: None,
                heading_context: None,
                heading_path: Vec::new(),
                image_indices: Vec::new(),
                node_ids: Vec::new(),
                page_spans: Vec::new(),
                classifications: Vec::new(),
            },
        }
    }

    #[test]
    fn should_attach_exact_sparse_vector_to_each_chunk_when_applied() {
        let mut chunks = vec![test_chunk("alpha"), test_chunk("beta")];
        let vectors = vec![
            crate::SparseEmbedding {
                indices: vec![1, 4],
                values: vec![0.9, 0.1],
            },
            crate::SparseEmbedding {
                indices: vec![2],
                values: vec![0.5],
            },
        ];

        apply_sparse_vectors(&mut chunks, vectors).expect("lengths match");

        assert_eq!(chunks[0].sparse_embedding.as_ref().unwrap().indices, vec![1, 4]);
        assert_eq!(chunks[0].sparse_embedding.as_ref().unwrap().values, vec![0.9, 0.1]);
        assert_eq!(chunks[1].sparse_embedding.as_ref().unwrap().indices, vec![2]);
        assert_eq!(chunks[1].sparse_embedding.as_ref().unwrap().values, vec![0.5]);
        assert!(
            chunks[0].late_interaction.is_none(),
            "late_interaction must stay untouched"
        );
    }

    #[test]
    fn should_leave_sparse_embedding_none_when_apply_is_never_called() {
        let chunks = [test_chunk("alpha"), test_chunk("beta")];
        assert!(chunks.iter().all(|c| c.sparse_embedding.is_none()));
    }

    #[test]
    fn should_error_and_leave_chunks_untouched_when_sparse_vector_count_mismatches() {
        let mut chunks = vec![test_chunk("alpha"), test_chunk("beta")];
        let vectors = vec![crate::SparseEmbedding {
            indices: vec![1],
            values: vec![1.0],
        }];

        let err = apply_sparse_vectors(&mut chunks, vectors).expect_err("length mismatch must error");
        assert!(err.to_string().contains("1 vectors for 2 chunks"), "got: {err}");
        assert!(
            chunks.iter().all(|c| c.sparse_embedding.is_none()),
            "chunks must be untouched on error"
        );
    }

    #[test]
    fn should_attach_exact_late_interaction_vector_to_each_chunk_when_applied() {
        let mut chunks = vec![test_chunk("alpha")];
        let vectors = vec![crate::MultiVectorEmbedding {
            num_tokens: 2,
            dim: 2,
            data: vec![0.1, 0.2, 0.3, 0.4],
        }];

        apply_late_interaction_vectors(&mut chunks, vectors).expect("lengths match");

        let late = chunks[0].late_interaction.as_ref().unwrap();
        assert_eq!(late.num_tokens, 2);
        assert_eq!(late.dim, 2);
        assert_eq!(late.data, vec![0.1, 0.2, 0.3, 0.4]);
        assert!(
            chunks[0].sparse_embedding.is_none(),
            "sparse_embedding must stay untouched"
        );
    }

    #[test]
    fn should_leave_late_interaction_none_when_apply_is_never_called() {
        let chunks = [test_chunk("alpha")];
        assert!(chunks.iter().all(|c| c.late_interaction.is_none()));
    }

    #[test]
    fn should_error_and_leave_chunks_untouched_when_late_interaction_vector_count_mismatches() {
        let mut chunks = vec![test_chunk("alpha"), test_chunk("beta")];
        let vectors = vec![];

        let err = apply_late_interaction_vectors(&mut chunks, vectors).expect_err("length mismatch must error");
        assert!(err.to_string().contains("0 vectors for 2 chunks"), "got: {err}");
        assert!(
            chunks.iter().all(|c| c.late_interaction.is_none()),
            "chunks must be untouched on error"
        );
    }

    #[cfg(any(feature = "embeddings", feature = "sparse-embeddings", feature = "late-interaction"))]
    #[test]
    fn should_return_vectors_in_input_order_when_windows_are_sorted_by_length() {
        let texts = ["ccc", "a", "bb", "dddd", "", "ee", "f"];
        let plain = embed_in_windows(&texts, 3, false, &|| false, &mut |batch| {
            Ok(batch.iter().map(|t| format!("v:{t}")).collect::<Vec<_>>())
        })
        .unwrap()
        .unwrap();
        let mut batches: Vec<Vec<String>> = Vec::new();
        let sorted = embed_in_windows(&texts, 3, true, &|| false, &mut |batch| {
            batches.push(batch.iter().map(ToString::to_string).collect());
            Ok(batch.iter().map(|t| format!("v:{t}")).collect::<Vec<_>>())
        })
        .unwrap()
        .unwrap();

        assert_eq!(sorted, plain);
        assert_eq!(sorted, ["v:ccc", "v:a", "v:bb", "v:dddd", "v:", "v:ee", "v:f"]);
        assert_eq!(
            batches[0],
            ["a", "bb", "ccc"],
            "first window handed over shortest first"
        );
        assert_eq!(batches[1], ["", "ee", "dddd"]);
        assert_eq!(batches[2], ["f"]);
    }

    #[cfg(any(feature = "embeddings", feature = "sparse-embeddings", feature = "late-interaction"))]
    #[test]
    fn should_reject_a_sorted_window_whose_vector_count_differs() {
        let result = embed_in_windows(&["aa", "b"], 2, true, &|| false, &mut |_| Ok(vec![1_u8]));
        assert!(result.is_err());
    }
}

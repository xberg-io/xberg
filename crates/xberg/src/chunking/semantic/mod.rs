//! Semantic text chunking.
//!
//! Splits text into fine-grained segments, detects topic boundaries (optionally
//! using embeddings), and merges segments into coherent chunks.

pub mod merge;

#[cfg(feature = "embeddings")]
pub mod topic;

use crate::chunking::boundaries::PageIndex;
use crate::chunking::boundary_detection::detect_plain_text_boundaries;
use crate::chunking::builder::{
    chunk_measure, heading_path_from_context, new_chunk, number_chunks, resolve_token_counter,
};
use crate::chunking::classifier::classify_chunk;
use crate::chunking::config::{ChunkingConfig, ChunkingResult};
use crate::chunking::core::{HeadingInput, Headings};
use crate::chunking::text_splitter::{MarkdownSplitter, TextSplitter};
use crate::chunking::vectors::EmbeddingMemo;
use crate::error::Result;
use crate::plugins::set::PluginSet;
use crate::types::{Chunk, PageBoundary};
use merge::Segment;

/// Default segment size (characters) for the initial fine-grained split.
const SEGMENT_SIZE: usize = 200;

/// Default cosine-similarity threshold for topic boundary detection.
#[cfg(feature = "embeddings")]
const DEFAULT_TOPIC_THRESHOLD: f32 = 0.75;

/// Splits `text` into paragraph-level segments, detects (or approximates via
/// embedding-based) topic boundaries, then merges segments into chunks that
/// respect those boundaries and the configured size budget.
///
/// `stop` is asked before every embedding batch; once it answers `true` chunking ends with
/// [`crate::XbergError::Cancelled`]. The segment vectors are left in `memo`.
pub(crate) fn chunk_semantic_until(
    plugins: &PluginSet,
    text: &str,
    config: &ChunkingConfig,
    page_boundaries: Option<&[PageBoundary]>,
    heading: HeadingInput<'_>,
    stop: &dyn Fn() -> bool,
    memo: &EmbeddingMemo,
) -> Result<ChunkingResult> {
    if text.is_empty() {
        return Ok(ChunkingResult {
            chunks: vec![],
            chunk_count: 0,
        });
    }

    warn_if_fallback_path(config);

    let segments = split_into_segments(text);

    if segments.is_empty() {
        return Ok(ChunkingResult {
            chunks: vec![],
            chunk_count: 0,
        });
    }

    let forced = forced_boundaries(text, &segments);

    for seg in &segments {
        debug_assert!(
            seg.byte_start + seg.text.len() <= text.len(),
            "segment byte range exceeds source text length"
        );
    }

    let boundaries = compute_boundaries(plugins, &segments, &forced, config, stop, memo)?;

    let sizing_config = ChunkingConfig {
        max_size: resolve_ceiling(config),
        ..config.clone()
    };
    let measure = chunk_measure(plugins, &sizing_config)?;
    let merged = merge::merge_segments(plugins, text, &segments, &boundaries, &sizing_config, &measure)?;

    let chunks = build_chunks(plugins, text, merged, page_boundaries, heading, config)?;

    Ok(ChunkingResult {
        chunk_count: chunks.len(),
        chunks,
    })
}

/// Resolve heading context, page provenance and token counts for each merged chunk.
fn build_chunks(
    plugins: &PluginSet,
    text: &str,
    merged: Vec<merge::MergedChunk>,
    page_boundaries: Option<&[PageBoundary]>,
    heading: HeadingInput<'_>,
    config: &ChunkingConfig,
) -> Result<Vec<Chunk>> {
    let mut headings = Headings::new(text, page_boundaries, heading)?;
    let page_index = match page_boundaries {
        Some(boundaries) if !merged.is_empty() => Some(PageIndex::new(boundaries)?),
        _ => None,
    };
    let mut chunks = Vec::with_capacity(merged.len());
    let token_counter = resolve_token_counter(plugins, &config.sizing);

    for mc in merged {
        // Overlap reaches into the previous group, whose heading is not this chunk's.
        let own_text = mc.text.get(mc.own_start - mc.byte_start..).unwrap_or(&mc.text);
        let heading_ctx = headings.context(mc.own_start, own_text);
        let chunk_type = classify_chunk(&mc.text, heading_ctx.as_ref());

        let (first_page, last_page, page_spans) =
            resolve_page_provenance(mc.byte_start, mc.byte_end, page_index.as_ref());

        let heading_path = heading_path_from_context(&heading_ctx);
        let token_count = token_counter.as_ref().and_then(|counter| counter(&mc.text));
        let mut chunk = new_chunk(mc.text, mc.byte_start, mc.byte_end);
        chunk.chunk_type = chunk_type;
        chunk.metadata.token_count = token_count;
        chunk.metadata.first_page = first_page;
        chunk.metadata.last_page = last_page;
        chunk.metadata.heading_context = heading_ctx;
        chunk.metadata.heading_path = heading_path;
        chunk.metadata.page_spans = page_spans;
        chunks.push(chunk);
    }
    number_chunks(&mut chunks);

    Ok(chunks)
}

/// Split `text` into fine-grained segments, recording each segment's byte offset
/// into the source.
///
/// Offsets are recovered by pointer arithmetic against the source's base address,
/// which holds because the splitters yield subslices of `text` rather than copies. ~keep
fn split_into_segments(text: &str) -> Vec<Segment<'_>> {
    let seg_size = SEGMENT_SIZE;
    let has_markdown_headers = text.lines().any(crate::utils::markdown_utils::is_markdown_header);
    let splitter_segments: Vec<&str> = if has_markdown_headers {
        let splitter = MarkdownSplitter::new(seg_size);
        splitter.chunks(text).collect()
    } else {
        let splitter = TextSplitter::new(seg_size);
        splitter.chunks(text).collect()
    };

    let source_start = text.as_ptr() as usize;
    splitter_segments
        .iter()
        .map(|&s| {
            let byte_start = s.as_ptr() as usize - source_start;
            debug_assert!(
                byte_start + s.len() <= text.len(),
                "text_splitter segment is not a subslice of the input"
            );
            Segment { text: s, byte_start }
        })
        .collect()
}

/// Mark the segments that structural boundaries force a chunk break at.
///
/// Segment 0 is always forced. `detected` boundaries are consumed in ascending
/// offset order against a single forward scan of `segments`. ~keep
fn forced_boundaries(text: &str, segments: &[Segment<'_>]) -> Vec<bool> {
    let detected = detect_plain_text_boundaries(text);
    let mut forced: Vec<bool> = vec![false; segments.len()];
    forced[0] = true;

    let mut seg_idx = 0;
    for boundary in &detected {
        while seg_idx < segments.len()
            && segments[seg_idx].byte_start + segments[seg_idx].text.len() <= boundary.byte_offset
        {
            seg_idx += 1;
        }
        if seg_idx < segments.len() {
            forced[seg_idx] = true;
        }
    }

    forced
}

/// Resolve a merged chunk's page range and page spans from the page boundaries.
///
/// Boundary-validation errors surface when the [`PageIndex`] is built, instead of silently
/// discarding page provenance (#258) — matching the non-semantic path (`chunking/builder.rs`).
fn resolve_page_provenance(
    byte_start: usize,
    byte_end: usize,
    pages: Option<&PageIndex<'_>>,
) -> (Option<u32>, Option<u32>, Vec<crate::types::PageSpan>) {
    match pages {
        Some(pages) => {
            let (first_page, last_page) = pages.range(byte_start, byte_end);
            (first_page, last_page, pages.spans(byte_start, byte_end))
        }
        None => (None, None, Vec::new()),
    }
}

/// Compute final boundary vector, incorporating embeddings when available.
#[cfg(feature = "embeddings")]
fn compute_boundaries(
    plugins: &PluginSet,
    segments: &[Segment<'_>],
    forced: &[bool],
    config: &ChunkingConfig,
    stop: &dyn Fn() -> bool,
    memo: &EmbeddingMemo,
) -> Result<Vec<bool>> {
    if let Some(ref embedding_config) = config.embedding {
        let segment_texts: Vec<&str> = segments.iter().map(|s| s.text).collect();
        let threshold = config
            .topic_threshold
            .unwrap_or(DEFAULT_TOPIC_THRESHOLD)
            .clamp(0.0, 1.0);
        topic::detect_topic_boundaries(plugins, &segment_texts, forced, embedding_config, threshold, stop, memo)
    } else {
        Ok(forced.to_vec())
    }
}

/// Compute final boundary vector (no embeddings available).
#[cfg(not(feature = "embeddings"))]
fn compute_boundaries(
    _plugins: &PluginSet,
    _segments: &[Segment<'_>],
    forced: &[bool],
    _config: &ChunkingConfig,
    _stop: &dyn Fn() -> bool,
    _memo: &EmbeddingMemo,
) -> Result<Vec<bool>> {
    Ok(forced.to_vec())
}

/// True when `chunker_type='semantic'` will fall back to the structural-boundary
/// heuristic instead of real embedding-driven topic detection — i.e. no embedding
/// model is configured, or the crate was built without the `embeddings` feature
/// (in which case there is no other path: `compute_boundaries` always returns the
/// structural `forced` boundaries).
///
/// Shared by [`warn_if_fallback_path`] (a `tracing` breadcrumb) and
/// `crate::core::pipeline::features::execute_chunking`, which surfaces the same
/// condition as a [`crate::types::ProcessingWarning`] so API and binding
/// consumers — who never see `tracing` output — can detect the degradation too (#258).
#[cfg_attr(not(feature = "embeddings"), allow(unused_variables))]
pub(crate) fn semantic_uses_structural_fallback(config: &ChunkingConfig) -> bool {
    #[cfg(feature = "embeddings")]
    {
        config.embedding.is_none()
    }
    #[cfg(not(feature = "embeddings"))]
    {
        true
    }
}

/// Warn when the semantic chunker is invoked without an embedding model.
///
/// Without an embedding, `chunk_semantic` falls back to a structural-boundary
/// heuristic (ALL-CAPS headers, numbered sections, blank-line paragraphs).
/// Topic-similarity chunking requires an embedding model. This warning makes
/// the fallback mode discoverable to callers who think they're getting
/// embedding-driven topic detection.
fn warn_if_fallback_path(config: &ChunkingConfig) {
    if semantic_uses_structural_fallback(config) {
        tracing::warn!(
            "chunker_type='semantic' falls back to a structural-boundary heuristic; this \
             happens when running without an EmbeddingConfig, or when the crate was built \
             without the 'embeddings' feature. Topic-similarity chunking requires an \
             embedding model — either configure `embedding` or switch to \
             chunker_type='text'/'markdown' to silence this warning."
        );
    }
}

/// Resolve the size ceiling for merged chunks.
///
/// When an embedding preset is configured, use its `chunk_size` so chunks fit
/// in the model's context window. The preset size counts characters, so under
/// tokenizer sizing, and without a preset, the configured `max_size` applies.
fn resolve_ceiling(config: &ChunkingConfig) -> usize {
    #[cfg(feature = "embeddings")]
    if matches!(config.sizing, crate::core::config::ChunkSizing::Characters)
        && let Some(ref emb) = config.embedding
        && let crate::EmbeddingModelType::Preset { ref name } = emb.model
        && let Some(size) = crate::embeddings::preset_chunk_size(name)
    {
        return size;
    }
    config.max_size
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunking::config::ChunkerType;

    /// [`chunk_semantic_until`] with the default plugins, never stopped.
    fn chunk_semantic(
        text: &str,
        config: &ChunkingConfig,
        page_boundaries: Option<&[PageBoundary]>,
    ) -> Result<ChunkingResult> {
        chunk_semantic_until(
            crate::plugins::set::default_plugin_set(),
            text,
            config,
            page_boundaries,
            crate::chunking::HeadingScope::Page.into(),
            &|| false,
            &Default::default(),
        )
    }

    #[test]
    fn should_read_headings_from_the_heading_source() {
        let config = ChunkingConfig {
            max_size: 500,
            overlap: 0,
            trim: true,
            chunker_type: ChunkerType::Semantic,
            ..Default::default()
        };

        let result = crate::chunking::chunk_text_with_heading_source(
            crate::plugins::set::default_plugin_set(),
            "Installation\nRun the installer and follow the prompts.",
            &config,
            None,
            Some("# Installation\n\nRun the installer and follow the prompts."),
            None,
            crate::chunking::HeadingScope::Page,
            &|| false,
            &Default::default(),
        )
        .unwrap();

        assert_eq!(result.chunks.len(), 1);
        let headings = result.chunks[0].metadata.heading_context.as_ref().map(|context| {
            context
                .headings
                .iter()
                .map(|heading| heading.text.as_str())
                .collect::<Vec<_>>()
        });
        assert_eq!(headings, Some(vec!["Installation"]));
    }

    #[test]
    fn chunk_semantic_empty_text() {
        let config = ChunkingConfig {
            max_size: 500,
            overlap: 0,
            trim: true,
            chunker_type: ChunkerType::Semantic,
            ..Default::default()
        };
        let result = chunk_semantic("", &config, None).unwrap();
        assert_eq!(result.chunks.len(), 0);
        assert_eq!(result.chunk_count, 0);
    }

    #[test]
    fn chunk_semantic_short_text() {
        let config = ChunkingConfig {
            max_size: 500,
            overlap: 0,
            trim: true,
            chunker_type: ChunkerType::Semantic,
            ..Default::default()
        };
        let result = chunk_semantic("Hello world", &config, None).unwrap();
        assert_eq!(result.chunks.len(), 1);
        assert_eq!(result.chunks[0].content, "Hello world");
    }

    #[test]
    fn chunk_semantic_multi_paragraph_merges() {
        let text = "First paragraph about cats.\n\nSecond paragraph about cats.\n\nThird paragraph about cats.";
        let config = ChunkingConfig {
            max_size: 2000,
            overlap: 0,
            trim: true,
            chunker_type: ChunkerType::Semantic,
            ..Default::default()
        };
        let result = chunk_semantic(text, &config, None).unwrap();
        assert_eq!(result.chunks.len(), 1, "all segments should merge into one chunk");
    }

    #[test]
    fn chunk_semantic_all_caps_headers_force_boundaries() {
        let intro_body = "This is the introduction. ".repeat(12);
        let method_body = "Here we describe the methodology used. ".repeat(10);
        let results_body = "The results show improvements. ".repeat(10);
        let text = format!("INTRODUCTION\n\n{intro_body}\n\nMETHODOLOGY\n\n{method_body}\n\nRESULTS\n\n{results_body}");
        let config = ChunkingConfig {
            max_size: 2000,
            overlap: 0,
            trim: true,
            chunker_type: ChunkerType::Semantic,
            ..Default::default()
        };
        let result = chunk_semantic(&text, &config, None).unwrap();
        assert!(
            result.chunks.len() >= 2,
            "ALL CAPS headers should force boundaries, got {} chunks",
            result.chunks.len()
        );
    }

    #[test]
    fn chunk_semantic_markdown_uses_markdown_splitter() {
        let text = "# Introduction\n\nThis is the intro paragraph.\n\n## Details\n\nMore detail here.";
        let config = ChunkingConfig {
            max_size: 2000,
            overlap: 0,
            trim: true,
            chunker_type: ChunkerType::Semantic,
            ..Default::default()
        };
        let result = chunk_semantic(text, &config, None).unwrap();
        assert!(!result.chunks.is_empty(), "markdown content should produce chunks");
        let combined: String = result
            .chunks
            .iter()
            .map(|c| c.content.as_str())
            .collect::<Vec<_>>()
            .join("");
        assert!(combined.contains("Introduction"));
        assert!(combined.contains("Details"));
    }

    #[test]
    fn chunk_semantic_overlap_between_topic_groups() {
        let body_a = "Alpha paragraph content. ".repeat(15);
        let body_b = "Beta paragraph content. ".repeat(15);
        let text = format!("SECTION ONE\n\n{body_a}\n\nSECTION TWO\n\n{body_b}");
        let config = ChunkingConfig {
            max_size: 2000,
            overlap: 10,
            trim: true,
            chunker_type: ChunkerType::Semantic,
            ..Default::default()
        };
        let result = chunk_semantic(&text, &config, None).unwrap();
        assert!(
            result.chunks.len() >= 2,
            "should produce at least 2 chunks from 2 sections, got {}",
            result.chunks.len()
        );
        let second = &result.chunks[1].content;
        assert!(
            second.contains("SECTION TWO") || second.contains("Beta"),
            "second chunk should contain second section content"
        );
    }

    #[test]
    fn max_size_caps_oversized_headerless_text() {
        let text = "word ".repeat(1500);
        let max = 1000;
        let config = ChunkingConfig {
            max_size: max,
            overlap: 0,
            trim: true,
            chunker_type: ChunkerType::Semantic,
            ..Default::default()
        };
        let result = chunk_semantic(&text, &config, None).unwrap();
        assert!(result.chunks.len() >= 2, "should split at max_size, got 1 chunk");
        for (i, chunk) in result.chunks.iter().enumerate() {
            assert!(
                chunk.content.chars().count() <= max,
                "chunk {} exceeds max_size: {} > {}",
                i,
                chunk.content.chars().count(),
                max
            );
        }
    }

    #[test]
    fn max_size_controls_fallback_chunk_size() {
        let sample = format!(
            "{}{}{}",
            "Solar panel efficiency improves. ".repeat(200),
            "\n\nFDA clinical trials require double-blind. ".repeat(200),
            "\n\nQuantum entanglement needs cooling. ".repeat(200),
        );

        let run = |max: usize| {
            let config = ChunkingConfig {
                max_size: max,
                overlap: 0,
                trim: true,
                chunker_type: ChunkerType::Semantic,
                ..Default::default()
            };
            chunk_semantic(&sample, &config, None).unwrap()
        };

        let small = run(500);
        let large = run(1500);

        assert!(
            small.chunks.len() > large.chunks.len(),
            "smaller max_size must yield more chunks: small={}, large={}",
            small.chunks.len(),
            large.chunks.len()
        );
        for chunk in &small.chunks {
            assert!(
                chunk.content.chars().count() <= 500,
                "small chunk exceeds cap: {}",
                chunk.content.chars().count()
            );
        }
        for chunk in &large.chunks {
            assert!(
                chunk.content.chars().count() <= 1500,
                "large chunk exceeds cap: {}",
                chunk.content.chars().count()
            );
        }
    }

    #[cfg(feature = "embeddings")]
    #[test]
    fn semantic_without_embedding_warns() {
        use std::io::Write;
        use std::sync::{Arc, Mutex};

        #[derive(Clone, Default)]
        struct Buf(Arc<Mutex<Vec<u8>>>);
        impl Write for Buf {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Buf {
            type Writer = Buf;
            fn make_writer(&'a self) -> Self::Writer {
                self.clone()
            }
        }

        let buffer = Buf::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(buffer.clone())
            .with_max_level(tracing::Level::WARN)
            .with_ansi(false)
            .finish();

        tracing::subscriber::with_default(subscriber, || {
            let config = ChunkingConfig {
                chunker_type: ChunkerType::Semantic,
                ..Default::default()
            };
            let _ = chunk_semantic("hello world", &config, None).unwrap();
        });

        let captured = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
        assert!(
            captured.contains("without an EmbeddingConfig"),
            "expected fallback warning in captured logs, got: {captured:?}"
        );
    }

    #[test]
    fn sections_with_headers_produce_separate_chunks() {
        let body = "Content paragraph with sufficient text. ".repeat(8);
        let text = format!("SECTION A\n\n{body}\n\nSECTION B\n\n{body}\n\nSECTION C\n\n{body}");
        let config = ChunkingConfig {
            overlap: 0,
            trim: true,
            chunker_type: ChunkerType::Semantic,
            ..Default::default()
        };
        let result = chunk_semantic(&text, &config, None).unwrap();
        assert!(
            result.chunks.len() >= 3,
            "3 sections with headers should produce >= 3 chunks, got {}",
            result.chunks.len()
        );
    }

    #[test]
    fn single_short_paragraph_one_chunk() {
        let text = "A short paragraph.";
        let config = ChunkingConfig {
            chunker_type: ChunkerType::Semantic,
            ..Default::default()
        };
        let result = chunk_semantic(text, &config, None).unwrap();
        assert_eq!(result.chunks.len(), 1);
    }

    #[test]
    fn topic_boundaries_keep_sections_separate() {
        let energy_body = "Solar panels have improved significantly over the past decade. ".repeat(6);
        let health_body = "AI diagnostics advanced rapidly during clinical trials. ".repeat(6);
        let quantum_body = "Qubits crossed the thousand mark in recent experiments. ".repeat(6);
        let text = format!(
            "RENEWABLE ENERGY\n\n{energy_body}\n\nHEALTHCARE\n\n{health_body}\n\nQUANTUM COMPUTING\n\n{quantum_body}"
        );

        let config = ChunkingConfig {
            chunker_type: ChunkerType::Semantic,
            ..Default::default()
        };
        let result = chunk_semantic(&text, &config, None).unwrap();

        assert!(
            result.chunks.len() >= 3,
            "3 sections should produce >= 3 chunks, got {}",
            result.chunks.len()
        );

        let energy = result.chunks.iter().find(|c| c.content.contains("Solar")).unwrap();
        assert!(
            !energy.content.contains("diagnostics"),
            "energy chunk contains healthcare content"
        );
    }

    /// Regression test for #255: `chunk_semantic` never consulted `config.sizing`, so
    /// `token_count` stayed `None` even with `ChunkSizing::Tokenizer` configured.
    #[cfg(feature = "chunking-tokenizers")]
    #[test]
    fn chunk_semantic_populates_token_count_from_registered_tokenizer_backend() {
        use crate::plugins::{Plugin, TokenizerBackend};
        use std::sync::Arc;

        struct WordCountTokenizer;
        impl Plugin for WordCountTokenizer {
            fn name(&self) -> &str {
                "chunking-semantic-word-count-tokenizer"
            }
            fn version(&self) -> String {
                "1.0.0".to_string()
            }
            fn initialize(&self) -> crate::Result<()> {
                Ok(())
            }
            fn shutdown(&self) -> crate::Result<()> {
                Ok(())
            }
        }
        impl TokenizerBackend for WordCountTokenizer {
            fn count_tokens(&self, text: &str) -> usize {
                text.split_whitespace().count()
            }
        }

        let plugins = crate::plugins::set::PluginSet::isolated();
        plugins
            .register_tokenizer_backend(Arc::new(WordCountTokenizer))
            .unwrap();

        let text = "one two three four five";
        let config = ChunkingConfig {
            max_size: 500,
            overlap: 0,
            trim: true,
            chunker_type: ChunkerType::Semantic,
            sizing: crate::core::config::ChunkSizing::Tokenizer {
                model: "chunking-semantic-word-count-tokenizer".to_string(),
                cache_dir: None,
            },
            ..Default::default()
        };
        let result = chunk_semantic_until(
            &plugins,
            text,
            &config,
            None,
            crate::chunking::HeadingScope::Page.into(),
            &|| false,
            &Default::default(),
        )
        .unwrap();

        assert_eq!(result.chunks.len(), 1);
        assert_eq!(
            result.chunks[0].metadata.token_count,
            Some(5),
            "token_count must be populated from the registered tokenizer backend"
        );
    }

    /// Regression test for #258: an invalid page boundary must propagate as an error
    /// from `chunk_semantic` (matching the non-semantic path in `chunking/builder.rs`,
    /// which propagates the same error via `?`) instead of being silently swallowed via
    /// `unwrap_or`/`unwrap_or_default`, which used to produce chunks with no page
    /// provenance and no indication anything went wrong.
    #[test]
    fn chunk_semantic_propagates_invalid_page_boundary_error_instead_of_dropping_provenance() {
        let text = "Alpha bravo charlie delta echo foxtrot golf hotel india juliet.";
        let config = ChunkingConfig {
            max_size: 500,
            overlap: 0,
            trim: true,
            chunker_type: ChunkerType::Semantic,
            ..Default::default()
        };
        // byte_start > byte_end: rejected by `validate_page_boundaries` inside
        // `PageIndex::new`.
        let boundaries = vec![PageBoundary {
            byte_start: 15,
            byte_end: 10,
            page_number: 1,
        }];

        let result = chunk_semantic(text, &config, Some(&boundaries));

        assert!(
            result.is_err(),
            "an invalid page boundary must propagate as an error, not silently drop page provenance"
        );
        let err = result.unwrap_err();
        assert!(
            err.to_string().contains("Invalid boundary range"),
            "unexpected error message: {err}"
        );
    }

    #[cfg(all(feature = "embeddings", feature = "chunking-tokenizers"))]
    #[test]
    fn preset_chunk_size_caps_chunks_only_under_character_sizing() {
        let preset_size = crate::embeddings::preset_chunk_size("balanced").expect("preset exists");
        let by_characters = ChunkingConfig {
            max_size: 77,
            chunker_type: ChunkerType::Semantic,
            embedding: Some(crate::core::config::EmbeddingConfig {
                model: crate::EmbeddingModelType::Preset {
                    name: "balanced".to_string(),
                },
                ..Default::default()
            }),
            ..Default::default()
        };
        let by_tokens = ChunkingConfig {
            sizing: crate::core::config::ChunkSizing::Tokenizer {
                model: "unused".to_string(),
                cache_dir: None,
            },
            ..by_characters.clone()
        };

        assert_eq!(resolve_ceiling(&by_characters), preset_size);
        assert_eq!(resolve_ceiling(&by_tokens), 77);
    }

    /// Every semantic chunk is the source span it reports and fits the token budget.
    #[cfg(feature = "chunking-tokenizers")]
    #[test]
    fn semantic_chunks_are_source_spans_within_the_token_budget() {
        use crate::plugins::{Plugin, TokenizerBackend};
        use std::sync::Arc;

        struct WordTokenizer;
        impl Plugin for WordTokenizer {
            fn name(&self) -> &str {
                "chunking-semantic-span-tokenizer"
            }
            fn version(&self) -> String {
                "1.0.0".to_string()
            }
            fn initialize(&self) -> crate::Result<()> {
                Ok(())
            }
            fn shutdown(&self) -> crate::Result<()> {
                Ok(())
            }
        }
        impl TokenizerBackend for WordTokenizer {
            fn count_tokens(&self, text: &str) -> usize {
                text.split_whitespace().count()
            }
        }

        let plugins = crate::plugins::set::PluginSet::isolated();
        plugins.register_tokenizer_backend(Arc::new(WordTokenizer)).unwrap();

        let body = "Die Gr\u{fc}\u{df}e \u{65e5}\u{672c}\u{8a9e} \u{1f980} word. ".repeat(20);
        let text = format!("FIRST PART\n\n{body}\n\nSECOND PART\n\n{body}");
        for (max_size, overlap) in [(5, 0), (12, 3), (40, 10), (200, 20)] {
            let config = ChunkingConfig {
                max_size,
                overlap,
                chunker_type: ChunkerType::Semantic,
                sizing: crate::core::config::ChunkSizing::Tokenizer {
                    model: "chunking-semantic-span-tokenizer".to_string(),
                    cache_dir: None,
                },
                ..Default::default()
            };

            let result = chunk_semantic_until(
                &plugins,
                &text,
                &config,
                None,
                crate::chunking::HeadingScope::Page.into(),
                &|| false,
                &Default::default(),
            )
            .unwrap();

            assert!(result.chunks.len() > 1, "{max_size}/{overlap}");
            for chunk in &result.chunks {
                assert_eq!(
                    text.get(chunk.metadata.byte_start..chunk.metadata.byte_end),
                    Some(chunk.content.as_str()),
                    "{max_size}/{overlap}"
                );
                assert!(
                    chunk.content.split_whitespace().count() <= max_size,
                    "{max_size}/{overlap}: {:?}",
                    chunk.content
                );
            }
        }
    }
}

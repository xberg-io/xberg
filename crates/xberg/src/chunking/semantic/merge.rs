//! Segment merging for semantic chunking.
//!
//! Groups segments by topic boundaries, merges within groups, and splits a merged
//! group again when it exceeds the budget. Every chunk is a span of the source.

use crate::chunking::config::{ChunkerType, ChunkingConfig};
use crate::chunking::core::split_text_by_sizing;
use crate::error::Result;
use crate::plugins::set::PluginSet;

/// A text segment with its byte offset in the original document.
#[derive(Debug, Clone, Copy)]
pub struct Segment<'a> {
    /// Borrowed text slice from the original document.
    pub text: &'a str,
    /// Byte offset of the start of this segment in the original document.
    pub byte_start: usize,
}

/// A merged chunk produced by `merge_segments`.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergedChunk {
    /// The source text from `byte_start` to `byte_end`.
    pub text: String,
    /// Byte offset of the first character in the original document.
    pub byte_start: usize,
    /// Byte offset one past the last character in the original document.
    pub byte_end: usize,
    /// Byte offset where the chunk's own text begins, after any overlap with the previous group.
    pub own_start: usize,
}

/// Where the chunk `source_text[own_start..byte_end]` starts once it reaches back into the
/// preceding chunk, which spans `previous`.
///
/// The reach stays within `overlap` of that chunk's text and keeps the whole chunk within
/// `max_size`. It never passes the preceding chunk's start, so chunk starts stay ordered.
fn overlap_start(
    source_text: &str,
    previous: (usize, usize),
    own_start: usize,
    byte_end: usize,
    config: &ChunkingConfig,
    measure: &dyn Fn(&str) -> usize,
) -> usize {
    let (previous_start, previous_end) = previous;
    let tail = &source_text[previous_start..previous_end];
    let candidates: Vec<usize> = tail
        .char_indices()
        .filter(|(_, c)| !c.is_whitespace())
        .map(|(offset, _)| previous_start + offset)
        .collect();
    let too_long = |start: &usize| {
        measure(&source_text[*start..previous_end]) > config.overlap
            || measure(&source_text[*start..byte_end]) > config.max_size
    };
    let first_fitting = candidates.partition_point(too_long);
    candidates.get(first_fitting).copied().unwrap_or(own_start)
}

/// The spans one topic group is chunked into: the whole group, or its pieces when it exceeds the
/// budget.
fn group_spans(
    plugins: &PluginSet,
    source_text: &str,
    group: (usize, usize),
    config: &ChunkingConfig,
    measure: &dyn Fn(&str) -> usize,
) -> Result<Vec<(usize, usize)>> {
    let group_text = &source_text[group.0..group.1];
    if measure(group_text) <= config.max_size {
        return Ok(vec![group]);
    }
    let (pieces, _) = split_text_by_sizing(plugins, group_text, config)?;
    let group_origin = group_text.as_ptr() as usize;
    Ok(pieces
        .into_iter()
        .map(|piece| {
            // The splitter yields subslices of `group_text`, so pointer distance is the exact
            // byte offset.
            let start = group.0 + (piece.as_ptr() as usize - group_origin);
            (start, start + piece.len())
        })
        .collect())
}

/// Merge segments into chunks guided by topic boundaries.
///
/// # Arguments
///
/// * `source_text` – the original document text that segments reference.
/// * `segments` – ordered text segments (subslices of `source_text`).
/// * `boundaries` – parallel bool slice; `true` at index `i` means segment `i`
///   starts a new topic group.
/// * `config` – `max_size` caps each chunk, in the unit of `config.sizing`; `overlap` is how far
///   a group's first chunk reaches back into the chunk before it.
/// * `measure` – the size function for `config.sizing`.
///
/// # Panics (debug)
///
/// Debug-asserts that `segments.len() == boundaries.len()`.
pub(crate) fn merge_segments(
    plugins: &PluginSet,
    source_text: &str,
    segments: &[Segment<'_>],
    boundaries: &[bool],
    config: &ChunkingConfig,
    measure: &dyn Fn(&str) -> usize,
) -> Result<Vec<MergedChunk>> {
    if segments.is_empty() {
        return Ok(Vec::new());
    }
    debug_assert_eq!(
        segments.len(),
        boundaries.len(),
        "segments and boundaries must have the same length"
    );

    let mut groups: Vec<std::ops::Range<usize>> = Vec::new();
    let mut group_start = 0;
    for (i, &is_boundary) in boundaries.iter().enumerate().skip(1) {
        if is_boundary {
            groups.push(group_start..i);
            group_start = i;
        }
    }
    groups.push(group_start..segments.len());

    let split_config = ChunkingConfig {
        chunker_type: ChunkerType::Text,
        overlap: 0,
        trim: true,
        ..config.clone()
    };
    let mut result: Vec<MergedChunk> = Vec::new();

    for group in &groups {
        let group_segments = &segments[group.clone()];
        let (Some(first), Some(last)) = (group_segments.first(), group_segments.last()) else {
            continue;
        };
        let group_byte_start = first.byte_start;
        let group_byte_end = last.byte_start + last.text.len();

        let spans = group_spans(
            plugins,
            source_text,
            (group_byte_start, group_byte_end),
            &split_config,
            measure,
        )?;

        for (index, (own_start, byte_end)) in spans.into_iter().enumerate() {
            let previous = result.last().map(|chunk| (chunk.byte_start, chunk.byte_end));
            let byte_start = match previous {
                Some(previous) if index == 0 && config.overlap > 0 => {
                    overlap_start(source_text, previous, own_start, byte_end, config, measure)
                }
                _ => own_start,
            };
            result.push(MergedChunk {
                text: source_text[byte_start..byte_end].to_string(),
                byte_start,
                byte_end,
                own_start,
            });
        }
    }

    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn merge(
        source: &str,
        segments: &[Segment<'_>],
        boundaries: &[bool],
        max: usize,
        overlap: usize,
    ) -> Vec<MergedChunk> {
        let config = ChunkingConfig {
            max_size: max,
            overlap,
            ..Default::default()
        };
        let plugins = crate::plugins::set::default_plugin_set();
        merge_segments(plugins, source, segments, boundaries, &config, &|text| {
            text.chars().count()
        })
        .unwrap()
    }

    #[test]
    fn single_segment_under_budget() {
        let source = "hello world";
        let segments = [Segment {
            text: source,
            byte_start: 0,
        }];
        let boundaries = [true];
        let chunks = merge(source, &segments, &boundaries, 100, 0);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].text, "hello world");
        assert_eq!(chunks[0].byte_start, 0);
        assert_eq!(chunks[0].byte_end, 11);
    }

    #[test]
    fn two_segments_same_topic_merged() {
        let source = "first     second";
        let segments = [
            Segment {
                text: &source[0..5],
                byte_start: 0,
            },
            Segment {
                text: &source[10..16],
                byte_start: 10,
            },
        ];
        let boundaries = [true, false];
        let chunks = merge(source, &segments, &boundaries, 200, 0);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].text, "first     second");
        assert_eq!(chunks[0].byte_start, 0);
        assert_eq!(chunks[0].byte_end, 16);
    }

    #[test]
    fn two_segments_different_topics() {
        let source = "topic one           topic two";
        let segments = [
            Segment {
                text: &source[0..9],
                byte_start: 0,
            },
            Segment {
                text: &source[20..29],
                byte_start: 20,
            },
        ];
        let boundaries = [true, true];
        let chunks = merge(source, &segments, &boundaries, 200, 0);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].text, "topic one");
        assert_eq!(chunks[1].text, "topic two");
    }

    #[test]
    fn oversized_group_falls_back_to_splitter() {
        let long_text = "word ".repeat(100);
        let trimmed = long_text.trim_end();
        let segments = [Segment {
            text: trimmed,
            byte_start: 0,
        }];
        let boundaries = [true];
        let max_chars = 50;
        let chunks = merge(trimmed, &segments, &boundaries, max_chars, 0);
        assert!(chunks.len() > 1, "should split into multiple chunks");
        for chunk in &chunks {
            assert!(
                chunk.text.len() <= max_chars,
                "chunk exceeds budget: {} > {}",
                chunk.text.len(),
                max_chars
            );
        }
    }

    #[test]
    fn overlap_at_topic_boundary() {
        let source = "abcdefghij          klmnop";
        let segments = [
            Segment {
                text: &source[0..10],
                byte_start: 0,
            },
            Segment {
                text: &source[20..26],
                byte_start: 20,
            },
        ];
        let boundaries = [true, true];
        let chunks = merge(source, &segments, &boundaries, 200, 5);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].text, "abcdefghij");
        assert!(
            chunks[1].text.starts_with("fghij"),
            "expected overlap prefix, got: {:?}",
            chunks[1].text
        );
        assert!(chunks[1].text.contains("klmnop"));
    }

    #[test]
    fn empty_segments() {
        let chunks = merge("", &[], &[], 100, 0);
        assert!(chunks.is_empty());
    }

    #[test]
    fn multiple_groups_with_merge() {
        let source = "a1   a2   b1   b2   c1";
        let segments = [
            Segment {
                text: &source[0..2],
                byte_start: 0,
            },
            Segment {
                text: &source[5..7],
                byte_start: 5,
            },
            Segment {
                text: &source[10..12],
                byte_start: 10,
            },
            Segment {
                text: &source[15..17],
                byte_start: 15,
            },
            Segment {
                text: &source[20..22],
                byte_start: 20,
            },
        ];
        let boundaries = [true, false, true, false, true];
        let chunks = merge(source, &segments, &boundaries, 200, 0);
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0].text, "a1   a2");
        assert_eq!(chunks[1].text, "b1   b2");
        assert_eq!(chunks[2].text, "c1");
    }

    #[test]
    fn oversized_group_chunks_report_the_exact_span_of_their_text() {
        let source = format!("preamble  {}", "caf\u{e9} \u{65e5}\u{672c}\u{8a9e} word ".repeat(40));
        let body = source.trim_end();
        let segments = [Segment {
            text: &body[10..],
            byte_start: 10,
        }];
        let chunks = merge(body, &segments, &[true], 30, 0);
        assert!(chunks.len() > 2, "oversized group must be re-split");
        for chunk in &chunks {
            assert_eq!(
                body.get(chunk.byte_start..chunk.byte_end),
                Some(chunk.text.as_str()),
                "offsets must locate the chunk text on char boundaries"
            );
        }
    }

    #[test]
    fn single_segment_exceeds_max_size() {
        let big = "word ".repeat(200);
        let trimmed = big.trim_end();
        let segments = [Segment {
            text: trimmed,
            byte_start: 0,
        }];
        let boundaries = [true];
        let max = 80;
        let chunks = merge(trimmed, &segments, &boundaries, max, 0);
        assert!(chunks.len() > 1, "oversized single segment must be split");
        for chunk in &chunks {
            assert!(
                chunk.text.len() <= max,
                "chunk exceeds budget: {} > {}",
                chunk.text.len(),
                max
            );
        }
    }

    #[test]
    fn three_groups_middle_oversized() {
        let small_a = "Alpha content";
        let big_b = "word ".repeat(200);
        let big_b_trimmed = big_b.trim_end();
        let small_c = "Gamma content";

        let mut source = String::new();
        source.push_str(small_a);
        source.push_str(&" ".repeat(100 - small_a.len()));
        source.push_str(big_b_trimmed);
        let pad_to = 1200usize.saturating_sub(source.len());
        source.push_str(&" ".repeat(pad_to));
        source.push_str(small_c);

        let segments = [
            Segment {
                text: &source[0..small_a.len()],
                byte_start: 0,
            },
            Segment {
                text: &source[100..100 + big_b_trimmed.len()],
                byte_start: 100,
            },
            Segment {
                text: &source[1200..1200 + small_c.len()],
                byte_start: 1200,
            },
        ];
        let boundaries = [true, true, true];
        let max = 80;
        let chunks = merge(&source, &segments, &boundaries, max, 0);

        assert_eq!(chunks[0].text, small_a);
        assert_eq!(chunks.last().unwrap().text, small_c);
        let middle_chunks: Vec<_> = chunks[1..chunks.len() - 1].to_vec();
        assert!(
            middle_chunks.len() > 1,
            "oversized middle group should produce multiple chunks"
        );
        for mc in &middle_chunks {
            assert!(mc.text.len() <= max, "middle chunk exceeds budget");
        }
    }

    #[test]
    fn merge_with_overlap_and_oversized_group() {
        let small_a = "alpha text here";
        let big_b = "word ".repeat(100);
        let big_b_trimmed = big_b.trim_end();
        let small_c = "gamma text";

        let mut source = String::new();
        source.push_str(small_a);
        source.push_str(&" ".repeat(50 - small_a.len()));
        source.push_str(big_b_trimmed);
        let pad_to = 600usize.saturating_sub(source.len());
        source.push_str(&" ".repeat(pad_to));
        source.push_str(small_c);

        let segments = [
            Segment {
                text: &source[0..small_a.len()],
                byte_start: 0,
            },
            Segment {
                text: &source[50..50 + big_b_trimmed.len()],
                byte_start: 50,
            },
            Segment {
                text: &source[600..600 + small_c.len()],
                byte_start: 600,
            },
        ];
        let boundaries = [true, true, true];
        let max = 60;
        let overlap = 5;
        let chunks = merge(&source, &segments, &boundaries, max, overlap);

        assert_eq!(chunks[0].text, small_a);

        let last = chunks.last().unwrap();
        assert!(last.text.contains(small_c), "last chunk should contain its own text");

        for chunk in &chunks[1..chunks.len() - 1] {
            assert!(
                chunk.text.len() <= max,
                "middle chunk exceeds budget: {} > {}",
                chunk.text.len(),
                max
            );
        }
    }

    #[test]
    fn overlap_is_a_source_span_within_both_limits() {
        let source = "alpha bravo\n\ncharlie";
        let segments = [
            Segment {
                text: &source[0..11],
                byte_start: 0,
            },
            Segment {
                text: &source[13..20],
                byte_start: 13,
            },
        ];
        let chunks = merge(source, &segments, &[true, true], 200, 5);
        assert_eq!(chunks[1].text, "bravo\n\ncharlie");
        assert_eq!(
            (chunks[1].byte_start, chunks[1].byte_end, chunks[1].own_start),
            (6, 20, 13)
        );

        let capped = merge(source, &segments, &[true, true], 12, 5);
        assert_eq!(capped[1].text, "avo\n\ncharlie");
    }
}

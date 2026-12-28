use std::{cell::Cell, cmp::Ordering};

use super::{super::Characters, *};

thread_local! {
    static LEVEL_COMPARISONS: Cell<usize> = const { Cell::new(0) };
}

#[derive(Clone, Copy, Debug)]
struct CountingLevel(u8);

impl CountingLevel {
    fn reset_comparisons() {
        LEVEL_COMPARISONS.set(0);
    }

    fn comparisons() -> usize {
        LEVEL_COMPARISONS.get()
    }

    fn record_comparison() {
        LEVEL_COMPARISONS.set(LEVEL_COMPARISONS.get() + 1);
    }
}

impl PartialEq for CountingLevel {
    fn eq(&self, other: &Self) -> bool {
        Self::record_comparison();
        self.0 == other.0
    }
}

impl Eq for CountingLevel {}

impl PartialOrd for CountingLevel {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for CountingLevel {
    fn cmp(&self, other: &Self) -> Ordering {
        Self::record_comparison();
        self.0.cmp(&other.0)
    }
}

impl SemanticLevel for CountingLevel {}

fn legacy_level_ranges(ranges: &SemanticSplitRanges<usize>, offset: usize, level: usize) -> Vec<(usize, Range<usize>)> {
    let remaining = ranges.ranges_after_offset(offset).collect::<Vec<_>>();
    let first_item = remaining
        .iter()
        .position(|(item_level, _)| *item_level == level)
        .map(|position| {
            let mut first = remaining[position].clone();
            if position == 0 {
                for candidate in &remaining[position + 1..] {
                    if candidate.0 != first.0 || candidate.1.start != first.1.start {
                        break;
                    }
                    first = candidate.clone();
                }
            }
            first
        });
    remaining
        .into_iter()
        .filter(|(item_level, _)| *item_level >= level)
        .skip_while(|(item_level, range)| {
            first_item.as_ref().is_some_and(|(_, first_range)| {
                (*item_level > level && range.contains(&first_range.start))
                    || (*item_level == level && range.start == first_range.start && range.end > first_range.end)
            })
        })
        .collect()
}

#[test]
fn chunk_stats_empty() {
    let stats = ChunkStats::new();
    assert_eq!(stats.max_chunk_size, None);
}

#[test]
fn chunk_stats_one() {
    let mut stats = ChunkStats::new();
    stats.update_max_chunk_size(10);
    assert_eq!(stats.max_chunk_size, Some(10));
}

#[test]
fn chunk_stats_multiple() {
    let mut stats = ChunkStats::new();
    stats.update_max_chunk_size(10);
    stats.update_max_chunk_size(20);
    stats.update_max_chunk_size(30);
    assert_eq!(stats.max_chunk_size, Some(30));
}

impl SemanticLevel for usize {}

#[test]
fn semantic_ranges_are_sorted() {
    let ranges = SemanticSplitRanges::new(vec![(0, 0..1), (1, 0..2), (0, 1..2), (2, 0..4)]);

    assert_eq!(ranges.ranges, vec![(2, 0..4), (1, 0..2), (0, 0..1), (0, 1..2)]);
}

#[test]
fn semantic_ranges_skip_previous_ranges() {
    let mut ranges = SemanticSplitRanges::new(vec![(0, 0..1), (1, 0..2), (0, 1..2), (2, 0..4)]);

    ranges.update_cursor(1);

    assert_eq!(ranges.ranges_after_offset(0).collect::<Vec<_>>(), vec![(0, 1..2)]);
}

#[test]
fn remaining_levels_do_not_rescan_all_future_ranges() {
    let input = (0..8_192)
        .map(|index| (CountingLevel((index % 2) as u8), index..index + 1))
        .collect();
    let mut ranges = SemanticSplitRanges::new(input);
    CountingLevel::reset_comparisons();

    for offset in (0..8_192).step_by(128) {
        ranges.update_cursor(offset);
        assert_eq!(ranges.levels_in_remaining_text(offset).count(), 2);
    }

    assert!(
        CountingLevel::comparisons() < 1_000,
        "remaining-level lookup performed {} level comparisons",
        CountingLevel::comparisons()
    );
}

#[test]
fn distant_higher_level_lookup_does_not_scan_lower_levels() {
    let mut input = (0..8_191)
        .map(|index| (CountingLevel(0), index..index + 1))
        .collect::<Vec<_>>();
    input.push((CountingLevel(1), 8_191..8_192));
    let ranges = SemanticSplitRanges::new(input);
    CountingLevel::reset_comparisons();

    assert_eq!(
        ranges
            .level_ranges_after_offset(0, CountingLevel(1))
            .next()
            .map(|(_, range)| range),
        Some(8_191..8_192)
    );
    assert!(
        CountingLevel::comparisons() < 256,
        "higher-level lookup performed {} level comparisons",
        CountingLevel::comparisons()
    );
}

#[test]
fn indexed_level_ranges_match_legacy_nested_range_semantics() {
    let input = vec![
        (3, 0..20),
        (2, 0..15),
        (1, 0..10),
        (1, 0..8),
        (0, 0..4),
        (0, 4..8),
        (2, 8..20),
        (1, 8..16),
        (0, 8..12),
        (0, 12..16),
        (3, 20..30),
        (0, 20..25),
    ];

    for offset in [0, 4, 8, 12, 20] {
        let mut ranges = SemanticSplitRanges::new(input.clone());
        ranges.update_cursor(offset);
        for level in 0..=3 {
            let expected = legacy_level_ranges(&ranges, offset, level);

            assert_eq!(
                ranges.level_ranges_after_offset(offset, level).collect::<Vec<_>>(),
                expected,
                "offset={offset}, level={level}"
            );
        }
    }
}

#[test]
fn reuses_the_size_of_a_probed_chunk() {
    struct ProbeCalls(Cell<usize>);

    impl ChunkSizer for ProbeCalls {
        fn size(&self, chunk: &str) -> usize {
            if chunk == "b\nc" {
                self.0.set(self.0.get() + 1);
            }
            chunk.len()
        }
    }

    let calls = ProbeCalls(Cell::new(0));
    let splitter = TextSplitter::new(ChunkConfig {
        capacity: 2.into(),
        overlap: 0,
        sizer: &calls,
        trim: false,
    });
    let chunks = splitter.chunks("a\nb\nc").collect::<Vec<_>>();

    assert_eq!(chunks, ["a\n", "b\n", "c"]);
    // The probe and the chunk selection both measure the same three bytes at offset 2.
    assert_eq!(calls.0.get(), 1);
}

#[test]
fn indivisible_oversized_chars_are_not_merged() {
    struct MinimumCharge;

    impl ChunkSizer for MinimumCharge {
        fn size(&self, chunk: &str) -> usize {
            chunk.len().max(5)
        }
    }

    let splitter = TextSplitter::new(ChunkConfig {
        capacity: 4.into(),
        overlap: 0,
        sizer: &MinimumCharge,
        trim: true,
    });

    // Every char alone already exceeds the capacity, so each is emitted on its own.
    assert_eq!(splitter.chunks("abc").collect::<Vec<_>>(), ["a", "b", "c"]);
}

#[test]
fn a_longer_prefix_can_fit_after_an_oversized_first_char() {
    struct PackedPair;

    impl ChunkSizer for PackedPair {
        fn size(&self, chunk: &str) -> usize {
            if chunk == "ab" { 1 } else { 5 + chunk.len() }
        }
    }

    let splitter = TextSplitter::new(ChunkConfig {
        capacity: 5.into(),
        overlap: 0,
        sizer: &PackedPair,
        trim: true,
    });

    assert_eq!(splitter.chunks("abcdef").next(), Some("ab"));
}

struct CountingBytes(Cell<usize>);

impl ChunkSizer for CountingBytes {
    fn size(&self, chunk: &str) -> usize {
        self.0.set(self.0.get() + chunk.len());
        chunk.chars().count()
    }
}

fn counting_config(sizer: &CountingBytes) -> ChunkConfig<&CountingBytes> {
    ChunkConfig {
        capacity: 64.into(),
        overlap: 0,
        sizer,
        trim: true,
    }
}

#[test]
fn distant_paragraph_break_is_not_sized_for_every_chunk() {
    let text = "word\n".repeat(20_000) + "\nend";
    let sizer = CountingBytes(Cell::new(0));

    let splitter = TextSplitter::new(counting_config(&sizer));
    let chunks = splitter.chunks(&text).collect::<Vec<_>>();

    // Thirteen "word" lines are exactly 64 chars once the trailing newline is trimmed.
    let full = ["word"; 13].join("\n");
    let mut expected = vec![full.as_str(); 20_000 / 13];
    let last = ["word"; 20_000 % 13].join("\n") + "\n\nend";
    expected.push(&last);
    assert_eq!(chunks, expected);
    let sized = sizer.0.get();
    assert!(sized < 50 * text.len(), "sized {sized} bytes of {}", text.len());
}

#[test]
fn distant_markdown_heading_is_not_sized_for_every_chunk() {
    let text = "word word.\n\n".repeat(5_000) + "# Title\n\nend";
    let sizer = CountingBytes(Cell::new(0));

    let splitter = MarkdownSplitter::new(counting_config(&sizer));
    let chunks = splitter.chunks(&text).collect::<Vec<_>>();

    // Five paragraphs are 58 chars; a sixth would make 70.
    let full = ["word word."; 5].join("\n\n");
    let mut expected = vec![full.as_str(); 5_000 / 5];
    expected.push("# Title\n\nend");
    assert_eq!(chunks, expected);
    let sized = sizer.0.get();
    assert!(sized < 50 * text.len(), "sized {sized} bytes of {}", text.len());
}

struct Words;

impl ChunkSizer for Words {
    fn size(&self, chunk: &str) -> usize {
        chunk.split_whitespace().count()
    }
}

#[test]
fn a_probed_prefix_within_capacity_does_not_accept_the_whole_section() {
    // The first probe, past 32 bytes, holds two long words; the whole section holds twelve.
    let line = "x".repeat(20);
    let text = [line.as_str(); 12].join("\n") + "\n\nend";
    let config = ChunkConfig {
        capacity: 4.into(),
        overlap: 0,
        sizer: Words,
        trim: true,
    };

    let chunks = TextSplitter::new(config).chunks(&text).collect::<Vec<_>>();

    let full = [line.as_str(); 4].join("\n");
    assert_eq!(chunks, [full.as_str(), full.as_str(), full.as_str(), "end"]);
}

#[test]
fn should_keep_the_mark_of_a_list_item_with_its_text() {
    let item = "**Compass**: this entry explains the compass in a few words.";
    for (mark, gap) in ["-", "*", "2.", "3)"].into_iter().cartesian_product([" ", " \n\n"]) {
        let text = format!("The harbour is old.\n\n{mark}{gap}{item}");
        for capacity in 20..=text.len() {
            let config = ChunkConfig {
                capacity: capacity.into(),
                overlap: 0,
                sizer: Characters,
                trim: true,
            };
            let chunks: Vec<_> = MarkdownSplitter::new(config).chunks(&text).collect();
            assert!(
                chunks
                    .iter()
                    .all(|chunk| !chunk.trim_end().ends_with(&format!("\n{mark}"))),
                "{capacity}: {chunks:?}"
            );
            let joined: String = chunks.concat().split_whitespace().collect();
            assert_eq!(joined, text.split_whitespace().collect::<String>(), "{capacity}");
        }
    }
}

#[test]
fn should_keep_the_opening_mark_of_a_line_with_the_line() {
    for (mark, line) in [
        ("##", "## The compass of the harbour"),
        ("{", "  {\"id\": 17, \"label\": \"the compass of the harbour\"},"),
    ] {
        let text = format!("The harbour is old.\n\n{line}\n");
        for capacity in 20..=text.len() {
            let chunks: Vec<_> = MarkdownSplitter::new(capacity).chunks(&text).collect();
            assert!(
                chunks
                    .iter()
                    .all(|chunk| chunk.lines().last().is_none_or(|last| last.trim() != mark)),
                "{capacity}: {chunks:?}"
            );
            let joined: String = chunks.concat().split_whitespace().collect();
            assert_eq!(joined, text.split_whitespace().collect::<String>(), "{capacity}");
        }
    }
}

#[test]
fn should_keep_a_closing_code_fence_with_its_code() {
    let text = "Some prose here.\n\n```\ncode\n```\n\nMore prose follows here.";
    let chunks: Vec<_> = MarkdownSplitter::new(40).chunks(text).collect();
    assert_eq!(
        chunks,
        ["Some prose here.\n\n```\ncode\n```", "More prose follows here."]
    );
}

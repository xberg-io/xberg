//! Vendored from text-splitter v0.30.1 (MIT, © 2023 Benjamin Brandt). See ATTRIBUTIONS.md.

use std::{cmp::Ordering, collections::BTreeMap, fmt, iter::once, ops::Range};

use either::Either;
use itertools::Itertools;
use strum::IntoEnumIterator;

use self::fallback::FallbackLevel;
use super::{ChunkCapacity, ChunkConfig, ChunkSizer, chunk_size::MemoizedChunkSizer, trim::Trim};

mod fallback;
mod markdown;
mod text;

pub(crate) use markdown::MarkdownSplitter;
pub(crate) use text::TextSplitter;

/// Shared interface for splitters that can generate chunks of text based on the
/// associated semantic level.
trait Splitter<Sizer>
where
    Sizer: ChunkSizer,
{
    type Level: SemanticLevel;

    /// Trimming behavior to use when trimming chunks
    const TRIM: Trim = Trim::All;

    /// Retrieve the splitter chunk configuration
    fn chunk_config(&self) -> &ChunkConfig<Sizer>;

    /// Generate a list of offsets for each semantic level within the text.
    fn parse(&self, text: &str) -> Vec<(Self::Level, Range<usize>)>;

    /// Returns an iterator over chunks of the text and their byte offsets.
    /// Each chunk will be up to the max size of the `ChunkConfig`.
    fn chunk_indices<'splitter, 'text: 'splitter>(
        &'splitter self,
        text: &'text str,
    ) -> impl Iterator<Item = (usize, &'text str)> + 'splitter
    where
        Sizer: 'splitter,
    {
        TextChunks::<Sizer, Self::Level>::new(self.chunk_config(), text, self.parse(text), Self::TRIM, false)
            .map(|(offset, chunk, _)| (offset, chunk))
    }

    #[cfg(feature = "chunking-tokenizers")]
    /// Like [`Self::chunks`], pairing each chunk with the size the sizer measured for it while
    /// splitting, so a caller needing the sizes does not measure every chunk a second time.
    fn chunks_with_sizes<'splitter, 'text: 'splitter>(
        &'splitter self,
        text: &'text str,
    ) -> impl Iterator<Item = (&'text str, usize)> + 'splitter
    where
        Sizer: 'splitter,
    {
        TextChunks::<Sizer, Self::Level>::new(self.chunk_config(), text, self.parse(text), Self::TRIM, true)
            .map(|(_, chunk, size)| (chunk, size.expect("sizes are measured when requested")))
    }

    /// Generate a list of chunks from a given text.
    /// Each chunk will be up to the max size of the `ChunkConfig`.
    fn chunks<'splitter, 'text: 'splitter>(
        &'splitter self,
        text: &'text str,
    ) -> impl Iterator<Item = &'text str> + 'splitter
    where
        Sizer: 'splitter,
    {
        self.chunk_indices(text).map(|(_, t)| t)
    }
}

/// Custom-defined levels of semantic splitting for custom document types.
trait SemanticLevel: Copy + fmt::Debug + Ord + PartialOrd + 'static {
    /// Given a level, split the text into sections based on the level.
    /// Level ranges are also provided of items that are equal to or greater than the current level.
    /// Default implementation assumes that all level ranges should be treated
    /// as their own item.
    fn sections(
        text: &str,
        level_ranges: impl Iterator<Item = (Self, Range<usize>)>,
    ) -> impl Iterator<Item = (usize, &str)> {
        let mut cursor = 0;
        let mut final_match = false;
        level_ranges
            .batching(move |it| {
                loop {
                    match it.next() {
                        None if final_match => return None,
                        None => {
                            final_match = true;
                            return text.get(cursor..).map(|t| Either::Left(once((cursor, t))));
                        }
                        Some((_, range)) => {
                            if range.start < cursor {
                                continue;
                            }
                            let offset = cursor;
                            let prev_section = text.get(offset..range.start).expect("invalid character sequence");
                            let separator = text.get(range.start..range.end).expect("invalid character sequence");
                            cursor = range.end;
                            return Some(Either::Right(
                                [(offset, prev_section), (range.start, separator)].into_iter(),
                            ));
                        }
                    }
                }
            })
            .flatten()
            .filter(|(_, s)| !s.is_empty())
    }
}

/// Captures information about document structure for a given text, and their
/// various semantic levels
#[derive(Debug)]
struct SemanticSplitRanges<Level>
where
    Level: SemanticLevel,
{
    /// Current cursor in the ranges list, so that we can skip over items we've
    /// already processed.
    cursor: usize,
    /// Indexes each level's occurrences so future chunks never rescan the remaining tail. ~keep
    level_indices: BTreeMap<Level, Vec<usize>>,
    /// Supports successor queries by minimum level without visiting lower-level ranges. ~keep
    level_tree: LevelRangeTree<Level>,
    /// Range of each semantic item and its precalculated semantic level
    ranges: Vec<(Level, Range<usize>)>,
}

#[derive(Debug)]
struct LevelRangeTree<Level>
where
    Level: SemanticLevel,
{
    leaf_count: usize,
    levels: Vec<Option<Level>>,
    range_count: usize,
}

impl<Level> LevelRangeTree<Level>
where
    Level: SemanticLevel,
{
    fn new(ranges: &[(Level, Range<usize>)]) -> Self {
        let leaf_count = ranges.len().next_power_of_two().max(1);
        let mut levels = vec![None; leaf_count * 2];
        for (index, (level, _)) in ranges.iter().enumerate() {
            levels[leaf_count + index] = Some(*level);
        }
        for index in (1..leaf_count).rev() {
            levels[index] = levels[index * 2].max(levels[index * 2 + 1]);
        }
        Self {
            leaf_count,
            levels,
            range_count: ranges.len(),
        }
    }

    fn first_at_or_above(&self, start: usize, minimum: Level) -> Option<usize> {
        if start >= self.range_count {
            return None;
        }
        self.first_in_node(1, 0, self.leaf_count, start, minimum)
            .filter(|index| *index < self.range_count)
    }

    fn first_in_node(
        &self,
        node: usize,
        node_start: usize,
        node_end: usize,
        start: usize,
        minimum: Level,
    ) -> Option<usize> {
        if node_end <= start || self.levels[node].is_none_or(|maximum| maximum < minimum) {
            return None;
        }
        if node_end - node_start == 1 {
            return Some(node_start);
        }

        let midpoint = node_start + (node_end - node_start) / 2;
        self.first_in_node(node * 2, node_start, midpoint, start, minimum)
            .or_else(|| self.first_in_node(node * 2 + 1, midpoint, node_end, start, minimum))
    }
}

impl<Level> SemanticSplitRanges<Level>
where
    Level: SemanticLevel,
{
    fn new(mut ranges: Vec<(Level, Range<usize>)>) -> Self {
        ranges.sort_unstable_by(|(_, a), (_, b)| a.start.cmp(&b.start).then_with(|| b.end.cmp(&a.end)));
        let mut level_indices = BTreeMap::<Level, Vec<usize>>::new();
        for (index, (level, _)) in ranges.iter().enumerate() {
            level_indices.entry(*level).or_default().push(index);
        }
        let level_tree = LevelRangeTree::new(&ranges);
        Self {
            cursor: 0,
            level_indices,
            level_tree,
            ranges,
        }
    }

    fn index_after_offset(&self, offset: usize) -> usize {
        self.cursor + self.ranges[self.cursor..].partition_point(|(_, range)| range.start < offset)
    }

    /// Retrieve ranges for all sections of a given level after an offset
    #[cfg(test)]
    fn ranges_after_offset(&self, offset: usize) -> impl Iterator<Item = (Level, Range<usize>)> + '_ {
        self.ranges[self.index_after_offset(offset)..]
            .iter()
            .map(|(l, r)| (*l, r.start..r.end))
    }
    /// Retrieve ranges for all sections of a given level after an offset
    fn level_ranges_after_offset(
        &self,
        offset: usize,
        level: Level,
    ) -> impl Iterator<Item = (Level, Range<usize>)> + '_ {
        let start_index = self.index_after_offset(offset);
        let first_item = self.level_indices.get(&level).and_then(|indices| {
            let position = indices.partition_point(|index| *index < start_index);
            let mut index = *indices.get(position)?;
            if index == start_index {
                let start = self.ranges[index].1.start;
                while self
                    .ranges
                    .get(index + 1)
                    .is_some_and(|(next_level, next_range)| *next_level == level && next_range.start == start)
                {
                    index += 1;
                }
            }
            let (first_level, first_range) = &self.ranges[index];
            Some((*first_level, first_range.clone()))
        });

        let mut next_index = start_index;
        std::iter::from_fn(move || {
            let index = self.level_tree.first_at_or_above(next_index, level)?;
            next_index = index + 1;
            let (item_level, range) = &self.ranges[index];
            Some((*item_level, range.clone()))
        })
        .skip_while(move |(l, r)| {
            first_item.as_ref().is_some_and(|(_, fir)| {
                (l > &level && r.contains(&fir.start)) || (l == &level && r.start == fir.start && r.end > fir.end)
            })
        })
    }

    /// Return a unique, sorted list of all line break levels present before the next max level, added
    /// to all of the base semantic levels, in order from smallest to largest
    fn levels_in_remaining_text(&self, offset: usize) -> impl Iterator<Item = Level> + '_ {
        let start_index = self.index_after_offset(offset);
        self.level_indices
            .iter()
            .filter(move |(_, indices)| indices.last().is_some_and(|index| *index >= start_index))
            .map(|(level, _)| *level)
    }

    /// Split a given text into iterator over each semantic chunk
    fn semantic_chunks<'splitter, 'text: 'splitter>(
        &'splitter self,
        offset: usize,
        text: &'text str,
        semantic_level: Level,
    ) -> impl Iterator<Item = (usize, &'text str)> + 'splitter {
        Level::sections(
            text,
            self.level_ranges_after_offset(offset, semantic_level)
                .map(move |(l, sep)| (l, sep.start - offset..sep.end - offset)),
        )
        .map(move |(i, str)| (offset + i, str))
    }

    /// Clear out ranges we have moved past so future iterations are faster
    fn update_cursor(&mut self, cursor: usize) {
        self.cursor = self.index_after_offset(cursor);
    }
}

/// Returns chunks of text with their byte offsets as an iterator.
#[derive(Debug)]
struct TextChunks<'text, 'sizer, Sizer, Level>
where
    Sizer: ChunkSizer,
    Level: SemanticLevel,
{
    /// Overall capacity of the chunk
    capacity: ChunkCapacity,
    /// How to validate chunk sizes
    chunk_sizer: MemoizedChunkSizer<'sizer, Sizer>,
    /// Average number of sections in a chunk for each level
    chunk_stats: ChunkStats,
    /// Current byte offset in the `text`
    cursor: usize,
    /// Reusable container for next sections to avoid extra allocations
    next_sections: Vec<(usize, &'text str)>,
    /// Overlap capacity
    overlap: ChunkCapacity,
    /// Previous item's end byte offset
    prev_item_end: usize,
    /// Splitter used for determining semantic levels.
    semantic_split: SemanticSplitRanges<Level>,
    /// Original text to iterate over and generate chunks from
    text: &'text str,
    /// The trimming method to apply
    trim: Trim,
    /// Whether each yielded chunk carries the size measured for it
    measure: bool,
}

impl<'sizer, 'text: 'sizer, Sizer, Level> TextChunks<'text, 'sizer, Sizer, Level>
where
    Sizer: ChunkSizer,
    Level: SemanticLevel,
{
    /// Generate new [`TextChunks`] iterator for a given text.
    /// Starts with an offset of 0
    fn new(
        chunk_config: &'sizer ChunkConfig<Sizer>,
        text: &'text str,
        offsets: Vec<(Level, Range<usize>)>,
        trim: Trim,
        measure: bool,
    ) -> Self {
        let ChunkConfig {
            capacity,
            overlap,
            sizer,
            trim: trim_enabled,
        } = chunk_config;
        let trim = if *trim_enabled { trim.for_text(text) } else { Trim::None };
        Self {
            capacity: *capacity,
            chunk_sizer: MemoizedChunkSizer::new(sizer),
            chunk_stats: ChunkStats::new(),
            cursor: 0,
            next_sections: Vec::new(),
            overlap: (*overlap).into(),
            prev_item_end: 0,
            semantic_split: SemanticSplitRanges::new(offsets),
            text,
            trim,
            measure,
        }
    }

    /// Generate the next chunk, applying trimming settings.
    /// Returns final byte offset, str and, when `measure` is set, its size.
    /// Will return `None` if given an invalid range.
    fn next_chunk(&mut self) -> Option<(usize, &'text str, Option<usize>)> {
        self.semantic_split.update_cursor(self.cursor);
        let low = self.update_next_sections(Retry::First);
        let (mut start, mut end) = self.binary_search_next_chunk(low)?;
        for retry in [Retry::SkipMarkLevels, Retry::SkipSemantic] {
            if end >= self.text.len() || !is_mark_only(self.text.get(start..end)?) {
                break;
            }
            let low = self.update_next_sections(retry);
            (start, end) = self.binary_search_next_chunk(low)?;
        }
        // An overlap is measured trimmed, but a chunk spanning several lines keeps its leading
        // indentation, so one opening on a wide whitespace run would share far more with the
        // previous chunk than the overlap allows.
        if start < self.prev_item_end {
            let padding = leading_whitespace(self.text.get(start..end)?);
            if padding > self.overlap.max {
                start += padding;
            }
        }
        if end < self.text.len()
            && is_mark_only(self.text.get(end..)?)
            && let Some(earlier) = self.end_before_mark_tail(start, end)
        {
            end = earlier;
        }
        if let Some(earlier) = start_of_cut_mark(self.text, start, end)
            && earlier > self.prev_item_end
        {
            end = earlier;
        }
        let chunk = self.text.get(start..end)?;
        self.chunk_stats.update_max_chunk_size(end - start);

        let size = self
            .measure
            .then(|| self.chunk_sizer.chunk_size(start, chunk, self.trim));

        self.chunk_sizer.clear_cache();
        self.update_cursor(end);

        let (offset, trimmed) = self.trim.trim(start, chunk);
        Some((offset, trimmed, size))
    }

    /// An earlier end for the chunk `start..end` when everything after `end` is only marks.
    ///
    /// A closing quote, bracket or bullet that spills one section past a full chunk would
    /// otherwise become a chunk of its own. Ending the chunk one content section sooner lets the
    /// final chunk carry that section along with the marks, provided it fits the capacity.
    fn end_before_mark_tail(&mut self, start: usize, end: usize) -> Option<usize> {
        let text = self.text;
        let tail_end = text.len();
        let earlier = self
            .next_sections
            .iter()
            .rev()
            .map(|&(offset, section)| offset + section.len())
            .filter(|&section_end| section_end < end && section_end > start)
            .find(|&section_end| !lacks_content(&text[section_end..end]))?;
        if lacks_content(&text[start..earlier]) {
            return None;
        }
        let tail_size = self
            .chunk_sizer
            .chunk_size(earlier, &text[earlier..tail_end], self.trim);
        self.capacity.fits(tail_size).is_le().then_some(earlier)
    }

    /// Use binary search to find the next chunk that fits within the chunk size
    fn binary_search_next_chunk(&mut self, mut low: usize) -> Option<(usize, usize)> {
        let start = self.cursor;
        let mut end = self.cursor;
        let mut equals_found = false;
        let mut high = self.next_sections.len().saturating_sub(1);
        let mut lookahead_from = None;

        while low <= high {
            let mid = low + (high - low) / 2;
            let (offset, str) = self.next_sections[mid];
            let text_end = offset + str.len();
            let chunk = self.text.get(start..text_end)?;
            let chunk_size = self.chunk_sizer.chunk_size(start, chunk, self.trim);
            let fits = self.capacity.fits(chunk_size);

            match fits {
                Ordering::Less => {
                    if text_end > end {
                        end = text_end;
                        lookahead_from = Some((mid, chunk_size));
                    }
                }
                Ordering::Equal => {
                    if text_end < end || !equals_found {
                        end = text_end;
                        lookahead_from = Some((mid, chunk_size));
                    }
                    equals_found = true;
                }
                Ordering::Greater => {
                    if mid == 0 && start == end {
                        // Not accepted yet: a longer prefix can still size within capacity.
                        lookahead_from = Some((mid, chunk_size));
                    }
                }
            }

            if fits.is_lt() {
                low = mid + 1;
            } else if mid > 0 {
                high = mid - 1;
            } else {
                break;
            }
        }

        if let Some((index, chunk_size)) = lookahead_from {
            for &(offset, str) in &self.next_sections[index + 1..] {
                let text_end = offset + str.len();
                let chunk = self.text.get(start..text_end)?;
                let size = self.chunk_sizer.chunk_size(start, chunk, self.trim);
                if size <= chunk_size {
                    if size <= self.capacity.max && text_end > end {
                        end = text_end;
                    }
                } else {
                    break;
                }
            }
        }

        // No prefix fits, which only happens after level selection fell back to `Char` because no
        // level's first section fits, so the first section is a single `char`: emit it alone rather
        // than merged with a neighbour the sizer charges no more for, which would also be over capacity.
        if end == start {
            let (offset, first) = self.next_sections[0];
            end = offset + first.len();
        }

        Some((start, end))
    }

    /// Use binary search to find the sections that fit within the overlap size.
    /// If no overlap deisired, return end.
    fn update_cursor(&mut self, end: usize) {
        if self.overlap.max == 0 {
            self.cursor = end;
            return;
        }

        let mut start = end;
        let mut low = 0;
        let mut high = match self
            .next_sections
            .binary_search_by_key(&end, |(offset, str)| offset + str.len())
        {
            Ok(i) | Err(i) => i,
        };

        while low <= high {
            let mid = low + (high - low) / 2;
            let (offset, _) = self.next_sections[mid];
            let chunk_size =
                self.chunk_sizer
                    .chunk_size(offset, self.text.get(offset..end).expect("Invalid range"), self.trim);
            let fits = self.overlap.fits(chunk_size);

            if fits.is_le() && offset < start && offset > self.cursor {
                start = offset;
            }

            if fits.is_lt() && mid > 0 {
                high = mid - 1;
            } else {
                low = mid + 1;
            }
        }

        self.cursor = start;
    }

    /// The deepest semantic level whose first section still fits, with the offset cap it implies.
    fn semantic_level_and_offset(
        &mut self,
        remaining_text: &'text str,
        retry: Retry,
    ) -> (Option<Level>, Option<usize>) {
        if retry == Retry::SkipSemantic {
            return (None, None);
        }
        let mut previous_level = None;
        self.chunk_sizer.find_correct_level(
            self.cursor,
            &self.capacity,
            self.semantic_split
                .levels_in_remaining_text(self.cursor)
                .filter_map(|level| {
                    let lower_level = previous_level.replace(level);
                    self.semantic_split
                        .semantic_chunks(self.cursor, remaining_text, level)
                        .next()
                        .map(|(_, str)| (level, str, lower_level))
                })
                .filter(|&(_, str, _)| !(retry != Retry::First && is_mark_only(str))),
            |lower_level, section_end| {
                lower_level
                    .into_iter()
                    .flat_map(|level| self.semantic_split.semantic_chunks(self.cursor, remaining_text, level))
                    .map(|(offset, str)| offset + str.len())
                    .take_while(move |end| *end <= section_end)
            },
            self.trim,
        )
    }

    /// The prefix of `remaining_text` the fallback levels need to look at.
    ///
    /// Unicode sentence and dictionary word segmentation scan the whole remaining text to find
    /// the first segment, which made every chunk of a document with no newline levels cost
    /// O(remaining) and the whole split quadratic. A chunk can never extend past the first
    /// prefix that already exceeds the capacity, so the levels are computed on a prefix that
    /// does, grown by doubling.
    ///
    /// The prefix ends where segmentation is independent of the text that was cut off. Sentence
    /// rules can look arbitrarily far ahead only through an `ATerm` (`.`) that is not yet
    /// followed by a letter, newline or other sentence terminator, so the prefix stops before
    /// such a trailing `.`; other rules look a few characters ahead, covered by a fixed margin.
    /// It relies on `size` never shrinking when text is appended, which holds for every sizer
    /// the splitter ships.
    fn fallback_window(&mut self, remaining_text: &'text str) -> &'text str {
        let total = remaining_text.len();
        let mut len = self.capacity.max.saturating_mul(4).max(MIN_WINDOW_BYTES);
        loop {
            if len >= total {
                return remaining_text;
            }
            let end = stable_prefix_end(remaining_text, len);
            let window = &remaining_text[..end];
            if end > 0 {
                let size = self.chunk_sizer.chunk_size(self.cursor, window, self.trim);
                if self.capacity.fits(size).is_gt() {
                    return window;
                }
            }
            len = len.saturating_mul(2);
        }
    }

    /// The fallback level to split on when no semantic level fits, with `max_offset` narrowed to it.
    fn fallback_level_and_offset(
        &mut self,
        window: &'text str,
        max_offset: Option<usize>,
        retry: Retry,
    ) -> (FallbackLevel, Option<usize>) {
        let (semantic_level, fallback_max_offset) = self.chunk_sizer.find_correct_level(
            self.cursor,
            &self.capacity,
            FallbackLevel::iter()
                .filter_map(|level| level.sections(window).next().map(|(_, str)| (level, str, None)))
                .filter(|&(level, str, _)| {
                    !(retry != Retry::First && level == FallbackLevel::Sentence && is_mark_only(str))
                }),
            |_, _| std::iter::empty(),
            self.trim,
        );

        let max_offset = match (fallback_max_offset, max_offset) {
            (Some(fallback), Some(max)) => Some(fallback.min(max)),
            (fallback, max) => fallback.or(max),
        };

        (semantic_level.unwrap_or(FallbackLevel::Char), max_offset)
    }

    /// Find the ideal next sections, breaking it up until we find the largest chunk.
    /// Increasing length of chunk until we find biggest size to minimize validation time
    /// on huge chunks
    fn update_next_sections(&mut self, retry: Retry) -> usize {
        self.next_sections.clear();

        let remaining_text = self.text.get(self.cursor..).unwrap();

        let (semantic_level, mut max_offset) = self.semantic_level_and_offset(remaining_text, retry);

        let sections = if let Some(semantic_level) = semantic_level {
            Either::Left(
                self.semantic_split
                    .semantic_chunks(self.cursor, remaining_text, semantic_level),
            )
        } else {
            let window = self.fallback_window(remaining_text);
            let (fallback_level, merged_max_offset) = self.fallback_level_and_offset(window, max_offset, retry);
            max_offset = merged_max_offset;

            Either::Right(
                fallback_level
                    .sections(window)
                    .map(|(offset, text)| (self.cursor + offset, text)),
            )
        };

        let mut sections = sections
            .take_while(move |(offset, _)| max_offset.is_none_or(|max| *offset <= max))
            .filter(|(_, str)| !str.is_empty());

        let mut low = 0;
        let mut prev_equals: Option<usize> = None;
        let max = self.capacity.max;
        let mut target_offset = self.chunk_stats.max_chunk_size.unwrap_or(max);

        loop {
            let offset_limit = self.cursor.saturating_add(target_offset);
            let added = push_sections_until(&mut self.next_sections, &mut sections, offset_limit);
            let new_num = self.next_sections.len();
            if added == 0 {
                break;
            }

            if let Some(&(offset, str)) = self.next_sections.last() {
                let text_end = offset + str.len();
                if (text_end - self.cursor) < target_offset {
                    break;
                }
                let chunk_size = self.chunk_sizer.chunk_size(
                    self.cursor,
                    self.text.get(self.cursor..text_end).expect("Invalid range"),
                    self.trim,
                );
                let fits = self.capacity.fits(chunk_size);

                if fits.is_le() {
                    let final_offset = offset + str.len() - self.cursor;
                    target_offset = grown_target_offset(final_offset, chunk_size, max);
                }

                match fits {
                    Ordering::Less => {
                        low = new_num.saturating_sub(1);
                    }
                    Ordering::Equal => {
                        if let Some(prev) = prev_equals
                            && prev < chunk_size
                        {
                            break;
                        }
                        prev_equals = Some(chunk_size);
                    }
                    Ordering::Greater => {
                        break;
                    }
                }
            }
        }

        low
    }
}

/// Whether `text` holds only punctuation, markup marks and whitespace, with no letter or digit.
///
/// A cut that lands just before a sentence's closing mark, or a list bullet, heading marker or
/// table pipe that is followed by a unit too long to join it, can leave a chunk that carries no
/// content at all. Such a chunk is redone without anchoring to the level that produced it, which
/// fills it from finer units instead. Anything that is neither alphanumeric nor whitespace counts
/// as a mark, so typographic bullets and quotes are covered along with ASCII punctuation.
fn is_mark_only(text: &str) -> bool {
    !text.trim().is_empty() && lacks_content(text)
}

/// Where the last line of the chunk `start..end` starts, when that line must go to the next chunk: it
/// holds only the mark of a list item, or the opening mark of a line that goes on after `end` (a heading
/// or quote marker, a table pipe). The mark belongs with the text that follows it.
fn start_of_cut_mark(text: &str, start: usize, end: usize) -> Option<usize> {
    let chunk = text.get(start..end)?.trim_end();
    let line_start = start + chunk.rfind('\n')? + 1;
    let mark = text[line_start..start + chunk.len()].trim_start();
    let number = mark.strip_suffix(['.', ')']).unwrap_or_default();
    let is_item_mark =
        matches!(mark, "-" | "*" | "+") || (!number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()));
    let rest = &text[start + chunk.len()..];
    let rest_of_line = rest.split('\n').next().unwrap_or_default();
    let is_cut = if is_item_mark {
        !lacks_content(rest)
    } else {
        !mark.is_empty() && lacks_content(mark) && !lacks_content(rest_of_line)
    };
    (is_cut && !lacks_content(&text[start..line_start])).then_some(line_start)
}

/// How a chunk is rebuilt after the previous attempt produced only marks.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Retry {
    /// The first attempt, anchored to the deepest semantic level whose first section fits.
    First,
    /// Skip levels that open on a mark, so a bullet or quote is filled from finer units.
    SkipMarkLevels,
    /// Ignore the semantic levels, for marks hidden behind a leading line break or space that
    /// make every level look like it opens on content.
    SkipSemantic,
}

/// Bytes of whitespace `text` opens with.
fn leading_whitespace(text: &str) -> usize {
    text.len() - text.trim_start().len()
}

/// Whether `text` has no letter or digit.
fn lacks_content(text: &str) -> bool {
    !text.chars().any(char::is_alphanumeric)
}

/// Smallest fallback lookahead window, so tiny capacities still see a few words.
const MIN_WINDOW_BYTES: usize = 256;

/// Bytes kept clear of the window end for rules that look a few characters ahead.
const LOOKAHEAD_MARGIN_BYTES: usize = 64;

/// End of the longest prefix of `text[..len]` whose fallback segmentation matches the full text.
fn stable_prefix_end(text: &str, len: usize) -> usize {
    let cut = text.floor_char_boundary(len.saturating_sub(LOOKAHEAD_MARGIN_BYTES));
    let head = &text[..cut];
    let last_terminator = head.char_indices().rev().find(|&(_, c)| {
        c.is_alphabetic() || matches!(c, '.' | '!' | '?' | '\n' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}')
    });
    match last_terminator {
        Some((position, '.')) => position,
        _ => cut,
    }
}

/// Drain `sections` into `next_sections` until one reaches past `offset_limit`, returning how many were added.
fn push_sections_until<'text>(
    next_sections: &mut Vec<(usize, &'text str)>,
    sections: &mut impl Iterator<Item = (usize, &'text str)>,
    offset_limit: usize,
) -> usize {
    let prev_num = next_sections.len();
    for (offset, str) in sections.by_ref() {
        next_sections.push((offset, str));
        if offset + str.len() > offset_limit {
            break;
        }
    }
    next_sections.len() - prev_num
}

fn grown_target_offset(final_offset: usize, chunk_size: usize, max: usize) -> usize {
    let size = chunk_size.max(1);
    let diff = (max - size).max(1);
    let avg_size = final_offset.div_ceil(size);
    final_offset
        .saturating_add(diff.saturating_mul(avg_size))
        .saturating_add(final_offset.div_ceil(10))
}

impl<'sizer, 'text: 'sizer, Sizer, Level> Iterator for TextChunks<'text, 'sizer, Sizer, Level>
where
    Sizer: ChunkSizer,
    Level: SemanticLevel,
{
    type Item = (usize, &'text str, Option<usize>);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if self.cursor >= self.text.len() {
                return None;
            }

            match self.next_chunk()? {
                (_, "", _) => {}
                c => {
                    let item_end = c.0 + c.1.len();
                    if item_end <= self.prev_item_end {
                        continue;
                    }
                    self.prev_item_end = item_end;
                    return Some(c);
                }
            }
        }
    }
}

/// Keeps track of the average size of chunks as we go
#[derive(Debug, Default)]
struct ChunkStats {
    /// The size of the biggest chunk we've seen, if we have seen at least one
    max_chunk_size: Option<usize>,
}

impl ChunkStats {
    fn new() -> Self {
        Self::default()
    }

    /// Update statistics after the chunk has been produced
    fn update_max_chunk_size(&mut self, size: usize) {
        self.max_chunk_size = self.max_chunk_size.map(|s| s.max(size)).or(Some(size));
    }
}

#[cfg(test)]
mod tests;

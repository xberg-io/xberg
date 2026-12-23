//! Vendored from text-splitter v0.30.1 (MIT, © 2023 Benjamin Brandt). See ATTRIBUTIONS.md.

use std::{
    borrow::Cow,
    cell::{Ref, RefMut},
    cmp::Ordering,
    fmt,
    ops::{Deref, Range, RangeFrom, RangeFull, RangeInclusive, RangeTo, RangeToInclusive},
    rc::Rc,
    sync::Arc,
};

use ahash::AHashMap;
use itertools::Itertools;
use thiserror::Error;

mod characters;
#[cfg(feature = "chunking-tokenizers")]
mod huggingface;

use super::trim::Trim;
pub use characters::Characters;

/// Byte multiple of the max capacity a section must exceed before prefixes of it are probed.
const PROBE_START_BYTE_FACTOR: usize = 8;

/// A prefix over `max + max / PROBE_OVERSHOOT_DIVISOR` proves its whole section is over `max`.
const PROBE_OVERSHOOT_DIVISOR: usize = 4;

/// Indicates there was an error with the chunk capacity configuration.
/// The `Display` implementation will provide a human-readable error message to
/// help debug the issue that caused the error.
#[derive(Error, Debug)]
#[error(transparent)]
pub struct ChunkCapacityError(#[from] ChunkCapacityErrorRepr);

/// Private error and free to change across minor version of the crate.
#[derive(Error, Debug)]
enum ChunkCapacityErrorRepr {
    #[error("Max chunk size must be greater than or equal to the desired chunk size")]
    MaxLessThanDesired,
}

/// Describes the valid chunk size(s) that can be generated.
///
/// The `desired` size is the target size for the chunk. In most cases, this
/// will also serve as the maximum size of the chunk. It is always possible
/// that a chunk may be returned that is less than the `desired` value, as
/// adding the next piece of text may have made it larger than the `desired`
/// capacity.
///
/// The `max` size is the maximum possible chunk size that can be generated.
/// By setting this to a larger value than `desired`, it means that the chunk
/// should be as close to `desired` as possible, but can be larger if it means
/// staying at a larger semantic level.
///
/// The splitter will consume text until at maximum somewhere between `desired`
/// and `max`, if they differ, but never above `max`.
///
/// If you need to ensure a fixed size, set `desired` and `max` to the same
/// value. For example, if you are trying to maximize the context window for an
/// embedding.
///
/// If you are loosely targeting a size, but have some extra room, for example
/// in a RAG use case where you roughly want a certain part of a document, you
/// can set `max` to your absolute maximum, and the splitter can stay at a
/// higher semantic level when determining the chunk.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct ChunkCapacity {
    pub(crate) desired: usize,
    pub(crate) max: usize,
}

impl ChunkCapacity {
    /// Create a new `ChunkCapacity` with the same `desired` and `max` size.
    #[must_use]
    pub fn new(size: usize) -> Self {
        Self {
            desired: size,
            max: size,
        }
    }

    /// If you need to ensure a fixed size, set `desired` and `max` to the same
    /// value. For example, if you are trying to maximize the context window for an
    /// embedding.
    ///
    /// If you are loosely targeting a size, but have some extra room, for example
    /// in a RAG use case where you roughly want a certain part of a document, you
    /// can set `max` to your absolute maximum, and the splitter can stay at a
    /// higher semantic level when determining the chunk.
    ///
    /// # Errors
    ///
    /// If the `max` size is less than the `desired` size, an error is returned.
    pub fn with_max(mut self, max: usize) -> Result<Self, ChunkCapacityError> {
        if max < self.desired {
            Err(ChunkCapacityError(ChunkCapacityErrorRepr::MaxLessThanDesired))
        } else {
            self.max = max;
            Ok(self)
        }
    }

    /// Validate if a given chunk fits within the capacity
    ///
    /// - `Ordering::Less` indicates more could be added
    /// - `Ordering::Equal` indicates the chunk is within the capacity range
    /// - `Ordering::Greater` indicates the chunk is larger than the capacity
    #[must_use]
    pub fn fits(&self, chunk_size: usize) -> Ordering {
        if chunk_size < self.desired {
            Ordering::Less
        } else if chunk_size > self.max {
            Ordering::Greater
        } else {
            Ordering::Equal
        }
    }
}

impl From<usize> for ChunkCapacity {
    fn from(size: usize) -> Self {
        ChunkCapacity::new(size)
    }
}

impl From<Range<usize>> for ChunkCapacity {
    fn from(range: Range<usize>) -> Self {
        ChunkCapacity::new(range.start)
            .with_max(range.end.saturating_sub(1).max(range.start))
            .expect("invalid range")
    }
}

impl From<RangeFrom<usize>> for ChunkCapacity {
    fn from(range: RangeFrom<usize>) -> Self {
        ChunkCapacity::new(range.start)
            .with_max(usize::MAX)
            .expect("invalid range")
    }
}

impl From<RangeFull> for ChunkCapacity {
    fn from(_: RangeFull) -> Self {
        ChunkCapacity::new(usize::MIN)
            .with_max(usize::MAX)
            .expect("invalid range")
    }
}

impl From<RangeInclusive<usize>> for ChunkCapacity {
    fn from(range: RangeInclusive<usize>) -> Self {
        ChunkCapacity::new(*range.start())
            .with_max(*range.end())
            .expect("invalid range")
    }
}

impl From<RangeTo<usize>> for ChunkCapacity {
    fn from(range: RangeTo<usize>) -> Self {
        ChunkCapacity::new(usize::MIN)
            .with_max(range.end.saturating_sub(1))
            .expect("invalid range")
    }
}

impl From<RangeToInclusive<usize>> for ChunkCapacity {
    fn from(range: RangeToInclusive<usize>) -> Self {
        ChunkCapacity::new(usize::MIN)
            .with_max(range.end)
            .expect("invalid range")
    }
}

/// Determines the size of a given chunk.
pub trait ChunkSizer {
    /// Determine the size of a given chunk to use for validation
    fn size(&self, chunk: &str) -> usize;

    /// The largest `size` a chunk of `byte_len` bytes can have, when the sizer can bound it
    /// without measuring. `None`, the default, makes the splitter measure every candidate.
    ///
    /// Tokenizers return `None`: neither special tokens nor byte-fallback pieces are bounded by
    /// the byte length plus a constant probed once (#3291).
    fn max_size_for_bytes(&self, _byte_len: usize) -> Option<usize> {
        None
    }

    /// Whether the size of `prefix` also rules out longer texts that start with it. A sizer that
    /// substitutes another measure for some texts returns `false` for them.
    fn prefix_can_reject(&self, _prefix: &str) -> bool {
        true
    }
}

impl<T> ChunkSizer for &T
where
    T: ChunkSizer,
{
    fn size(&self, chunk: &str) -> usize {
        (*self).size(chunk)
    }

    fn max_size_for_bytes(&self, byte_len: usize) -> Option<usize> {
        (*self).max_size_for_bytes(byte_len)
    }

    fn prefix_can_reject(&self, prefix: &str) -> bool {
        (*self).prefix_can_reject(prefix)
    }
}

impl<T> ChunkSizer for Ref<'_, T>
where
    T: ChunkSizer,
{
    fn size(&self, chunk: &str) -> usize {
        self.deref().size(chunk)
    }

    fn max_size_for_bytes(&self, byte_len: usize) -> Option<usize> {
        self.deref().max_size_for_bytes(byte_len)
    }

    fn prefix_can_reject(&self, prefix: &str) -> bool {
        self.deref().prefix_can_reject(prefix)
    }
}

impl<T> ChunkSizer for RefMut<'_, T>
where
    T: ChunkSizer,
{
    fn size(&self, chunk: &str) -> usize {
        self.deref().size(chunk)
    }

    fn max_size_for_bytes(&self, byte_len: usize) -> Option<usize> {
        self.deref().max_size_for_bytes(byte_len)
    }

    fn prefix_can_reject(&self, prefix: &str) -> bool {
        self.deref().prefix_can_reject(prefix)
    }
}

impl<T> ChunkSizer for Box<T>
where
    T: ChunkSizer,
{
    fn size(&self, chunk: &str) -> usize {
        self.deref().size(chunk)
    }

    fn max_size_for_bytes(&self, byte_len: usize) -> Option<usize> {
        self.deref().max_size_for_bytes(byte_len)
    }

    fn prefix_can_reject(&self, prefix: &str) -> bool {
        self.deref().prefix_can_reject(prefix)
    }
}

impl<T> ChunkSizer for Cow<'_, T>
where
    T: ChunkSizer + ToOwned + ?Sized,
    <T as ToOwned>::Owned: ChunkSizer,
{
    fn size(&self, chunk: &str) -> usize {
        self.as_ref().size(chunk)
    }

    fn max_size_for_bytes(&self, byte_len: usize) -> Option<usize> {
        self.as_ref().max_size_for_bytes(byte_len)
    }

    fn prefix_can_reject(&self, prefix: &str) -> bool {
        self.as_ref().prefix_can_reject(prefix)
    }
}

impl<T> ChunkSizer for Rc<T>
where
    T: ChunkSizer,
{
    fn size(&self, chunk: &str) -> usize {
        self.deref().size(chunk)
    }

    fn max_size_for_bytes(&self, byte_len: usize) -> Option<usize> {
        self.deref().max_size_for_bytes(byte_len)
    }

    fn prefix_can_reject(&self, prefix: &str) -> bool {
        self.deref().prefix_can_reject(prefix)
    }
}

impl<T> ChunkSizer for Arc<T>
where
    T: ChunkSizer,
{
    fn size(&self, chunk: &str) -> usize {
        self.as_ref().size(chunk)
    }

    fn max_size_for_bytes(&self, byte_len: usize) -> Option<usize> {
        self.as_ref().max_size_for_bytes(byte_len)
    }

    fn prefix_can_reject(&self, prefix: &str) -> bool {
        self.as_ref().prefix_can_reject(prefix)
    }
}

/// Indicates there was an error with the chunk configuration.
/// The `Display` implementation will provide a human-readable error message to
/// help debug the issue that caused the error.
#[derive(Error, Debug)]
#[error(transparent)]
pub struct ChunkConfigError(#[from] ChunkConfigErrorRepr);

/// Private error and free to change across minor version of the crate.
#[derive(Error, Debug)]
enum ChunkConfigErrorRepr {
    #[error("The overlap is larger than or equal to the desired chunk capacity")]
    OverlapLargerThanCapacity,
}

/// Configuration for how chunks should be created
#[derive(Debug)]
pub struct ChunkConfig<Sizer>
where
    Sizer: ChunkSizer,
{
    /// The chunk capacity to use for filling chunks
    pub(crate) capacity: ChunkCapacity,
    /// The amount of overlap between chunks. Defaults to 0.
    pub(crate) overlap: usize,
    /// The chunk sizer to use for determining the size of each chunk
    pub(crate) sizer: Sizer,
    /// Whether whitespace will be trimmed from the beginning and end of each chunk
    pub(crate) trim: bool,
}

impl ChunkConfig<Characters> {
    /// Create a basic configuration for chunking with only the required value a chunk capacity.
    ///
    /// By default, chunk sizes will be calculated based on the number of characters in each chunk.
    /// You can set a custom chunk sizer by calling [`Self::with_sizer`].
    ///
    /// By default, chunks will be trimmed. If you want to preserve whitespace,
    /// call [`Self::with_trim`] and set it to `false`.
    #[must_use]
    pub fn new(capacity: impl Into<ChunkCapacity>) -> Self {
        Self {
            capacity: capacity.into(),
            overlap: 0,
            sizer: Characters,
            trim: true,
        }
    }
}

impl<Sizer> ChunkConfig<Sizer>
where
    Sizer: ChunkSizer,
{
    /// Set the amount of overlap between chunks.
    ///
    /// # Errors
    ///
    /// Will return an error if the overlap is larger than or equal to the chunk capacity.
    pub fn with_overlap(mut self, overlap: usize) -> Result<Self, ChunkConfigError> {
        if overlap >= self.capacity.desired {
            Err(ChunkConfigError(ChunkConfigErrorRepr::OverlapLargerThanCapacity))
        } else {
            self.overlap = overlap;
            Ok(self)
        }
    }

    /// Set a custom chunk sizer to use for determining the size of each chunk
    ///
    /// ```text
    /// let config = ChunkConfig::new(512).with_sizer(Characters);
    /// ```
    #[cfg(feature = "chunking-tokenizers")]
    #[must_use]
    pub fn with_sizer<S: ChunkSizer>(self, sizer: S) -> ChunkConfig<S> {
        ChunkConfig {
            capacity: self.capacity,
            overlap: self.overlap,
            sizer,
            trim: self.trim,
        }
    }

    /// Specify whether chunks should have whitespace trimmed from the
    /// beginning and end or not.
    ///
    /// If `false` (default), joining all chunks should return the original
    /// string.
    /// If `true`, all chunks will have whitespace removed from beginning and end.
    ///
    /// ```text
    /// let config = ChunkConfig::new(512).with_trim(false);
    /// ```
    #[must_use]
    pub fn with_trim(mut self, trim: bool) -> Self {
        self.trim = trim;
        self
    }
}

impl<T> From<T> for ChunkConfig<Characters>
where
    T: Into<ChunkCapacity>,
{
    fn from(capacity: T) -> Self {
        Self::new(capacity)
    }
}

/// A memoized chunk sizer that caches the size of chunks.
/// Very helpful when the same chunk is being validated multiple times, which
/// happens often, and can be expensive to compute, such as with tokenizers.
#[derive(Debug)]
pub struct MemoizedChunkSizer<'sizer, Sizer>
where
    Sizer: ChunkSizer,
{
    /// Cache of chunk sizes per byte offset range for base capacity
    size_cache: AHashMap<Range<usize>, usize>,
    /// The sizer used for calculating chunk sizes
    sizer: &'sizer Sizer,
}

impl<'sizer, Sizer> MemoizedChunkSizer<'sizer, Sizer>
where
    Sizer: ChunkSizer,
{
    /// Wrap any chunk sizer for memoization
    pub fn new(sizer: &'sizer Sizer) -> Self {
        Self {
            size_cache: AHashMap::new(),
            sizer,
        }
    }

    /// Determine the size of a given chunk to use for validation,
    /// returning a cached value if it exists, and storing the result if not.
    pub fn chunk_size(&mut self, offset: usize, chunk: &str, trim: Trim) -> usize {
        let (offset, chunk) = trim.trim(offset, chunk);
        *self
            .size_cache
            .entry(offset..(offset + chunk.len()))
            .or_insert_with(|| self.sizer.size(chunk))
    }

    /// Find the best level to start splitting the text.
    ///
    /// Each entry carries the next lower level, whose section ends (from `lower_boundaries_for`)
    /// are where a long section is probed instead of being measured whole.
    pub fn find_correct_level<'text, L, Boundaries>(
        &mut self,
        offset: usize,
        capacity: &ChunkCapacity,
        levels_with_first_chunk: impl Iterator<Item = (L, &'text str, Option<L>)>,
        mut lower_boundaries_for: impl FnMut(Option<L>, usize) -> Boundaries,
        trim: Trim,
    ) -> (Option<L>, Option<usize>)
    where
        L: Copy + fmt::Debug,
        Boundaries: Iterator<Item = usize>,
    {
        let mut semantic_level = None;
        let mut max_offset = None;

        let levels_with_first_chunk =
            levels_with_first_chunk.coalesce(|a, b| if a.1.len() >= b.1.len() { Ok(b) } else { Err((a, b)) });

        // A section is skipped only when the sizer bounds its size within `max` without measuring;
        // a tokenizer has no such bound, since special tokens can exceed a short section's
        // byte count (#3291), so its sections are all measured.
        for (level, str, lower_level) in levels_with_first_chunk {
            let bounded_fit = self
                .sizer
                .max_size_for_bytes(str.len())
                .is_some_and(|bound| bound <= capacity.max);
            if !bounded_fit
                && self
                    .section_fits(
                        offset,
                        str,
                        capacity,
                        &mut lower_boundaries_for(lower_level, offset + str.len()),
                        trim,
                    )
                    .is_gt()
            {
                max_offset = Some(offset + str.len());
                break;
            }
            semantic_level = Some(level);
        }

        (semantic_level, max_offset)
    }

    /// How `section` compares to the capacity, without measuring all of a long one when a prefix
    /// ending on a lower boundary is already far enough over. Probes are spaced exponentially.
    ///
    /// A prefix only decides when the sizer says it can ([`ChunkSizer::prefix_can_reject`]),
    /// which assumes such a text is never counted much below that prefix.
    fn section_fits(
        &mut self,
        offset: usize,
        section: &str,
        capacity: &ChunkCapacity,
        lower_boundaries: &mut impl Iterator<Item = usize>,
        trim: Trim,
    ) -> Ordering {
        let section_end = offset + section.len();
        let probe_max = capacity
            .max
            .saturating_add((capacity.max / PROBE_OVERSHOOT_DIVISOR).max(1));
        let probe_start = offset.saturating_add(capacity.max.saturating_mul(PROBE_START_BYTE_FACTOR).max(1));

        if probe_start < section_end {
            let mut step: usize = 1;
            let mut next_boundary = lower_boundaries.find(|&boundary| boundary >= probe_start);
            while let Some(boundary) = next_boundary.filter(|&boundary| boundary < section_end) {
                let prefix = &section[..boundary - offset];
                let size = self.chunk_size(offset, prefix, trim);
                if size > probe_max && self.sizer.prefix_can_reject(trim.trim(offset, prefix).1) {
                    return capacity.fits(size);
                }
                next_boundary = lower_boundaries.nth(step - 1);
                step = step.saturating_mul(2);
            }
        }

        capacity.fits(self.chunk_size(offset, section, trim))
    }

    /// Clear the cached values. Once we've moved the cursor,
    /// we don't need to keep the old values around.
    pub fn clear_cache(&mut self) {
        self.size_cache.clear();
    }
}

#[cfg(test)]
mod tests {
    // Both `RefCell` uses sit behind `chunking-tokenizers`; without the same gate the import
    // is unused in any build without that feature, which `-D warnings` turns into an error.
    #[cfg(feature = "chunking-tokenizers")]
    use std::cell::RefCell;
    use std::sync::atomic::{self, AtomicUsize};

    use super::super::trim::Trim;

    use super::*;

    #[test]
    fn check_chunk_capacity() {
        let chunk = "12345";

        assert_eq!(ChunkCapacity::from(4).fits(Characters.size(chunk)), Ordering::Greater);
        assert_eq!(ChunkCapacity::from(5).fits(Characters.size(chunk)), Ordering::Equal);
        assert_eq!(ChunkCapacity::from(6).fits(Characters.size(chunk)), Ordering::Less);
    }

    #[test]
    fn check_chunk_capacity_for_range() {
        let chunk = "12345";

        assert_eq!(
            ChunkCapacity::from(0..0).fits(Characters.size(chunk)),
            Ordering::Greater
        );
        assert_eq!(
            ChunkCapacity::from(0..5).fits(Characters.size(chunk)),
            Ordering::Greater
        );
        assert_eq!(ChunkCapacity::from(5..6).fits(Characters.size(chunk)), Ordering::Equal);
        assert_eq!(ChunkCapacity::from(6..100).fits(Characters.size(chunk)), Ordering::Less);
    }

    #[test]
    fn check_chunk_capacity_for_range_from() {
        let chunk = "12345";

        assert_eq!(ChunkCapacity::from(0..).fits(Characters.size(chunk)), Ordering::Equal);
        assert_eq!(ChunkCapacity::from(5..).fits(Characters.size(chunk)), Ordering::Equal);
        assert_eq!(ChunkCapacity::from(6..).fits(Characters.size(chunk)), Ordering::Less);
    }

    #[test]
    fn check_chunk_capacity_for_range_full() {
        let chunk = "12345";

        assert_eq!(ChunkCapacity::from(..).fits(Characters.size(chunk)), Ordering::Equal);
    }

    #[test]
    fn check_chunk_capacity_for_range_inclusive() {
        let chunk = "12345";

        assert_eq!(
            ChunkCapacity::from(0..=4).fits(Characters.size(chunk)),
            Ordering::Greater
        );
        assert_eq!(ChunkCapacity::from(5..=6).fits(Characters.size(chunk)), Ordering::Equal);
        assert_eq!(ChunkCapacity::from(4..=5).fits(Characters.size(chunk)), Ordering::Equal);
        assert_eq!(
            ChunkCapacity::from(6..=100).fits(Characters.size(chunk)),
            Ordering::Less
        );
    }

    #[test]
    fn check_chunk_capacity_for_range_to() {
        let chunk = "12345";

        assert_eq!(ChunkCapacity::from(..0).fits(Characters.size(chunk)), Ordering::Greater);
        assert_eq!(ChunkCapacity::from(..5).fits(Characters.size(chunk)), Ordering::Greater);
        assert_eq!(ChunkCapacity::from(..6).fits(Characters.size(chunk)), Ordering::Equal);
    }

    #[test]
    fn check_chunk_capacity_for_range_to_inclusive() {
        let chunk = "12345";

        assert_eq!(
            ChunkCapacity::from(..=4).fits(Characters.size(chunk)),
            Ordering::Greater
        );
        assert_eq!(ChunkCapacity::from(..=5).fits(Characters.size(chunk)), Ordering::Equal);
        assert_eq!(ChunkCapacity::from(..=6).fits(Characters.size(chunk)), Ordering::Equal);
    }

    #[derive(Default)]
    struct CountingSizer {
        calls: AtomicUsize,
    }

    impl ChunkSizer for CountingSizer {
        fn size(&self, chunk: &str) -> usize {
            self.calls.fetch_add(1, atomic::Ordering::SeqCst);
            Characters.size(chunk)
        }
    }

    #[test]
    fn memoized_sizer_only_calculates_once_per_text() {
        let sizer = CountingSizer::default();
        let mut memoized_sizer = MemoizedChunkSizer::new(&sizer);
        let text = "1234567890";
        for _ in 0..10 {
            memoized_sizer.chunk_size(0, text, Trim::All);
        }

        assert_eq!(memoized_sizer.sizer.calls.load(atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn memoized_sizer_calculates_once_per_different_text() {
        let sizer = CountingSizer::default();
        let mut memoized_sizer = MemoizedChunkSizer::new(&sizer);
        let text = "1234567890";
        for i in 0..10 {
            memoized_sizer.chunk_size(0, text.get(0..i).unwrap(), Trim::All);
        }

        assert_eq!(memoized_sizer.sizer.calls.load(atomic::Ordering::SeqCst), 10);
    }

    #[test]
    fn can_clear_cache_on_memoized_sizer() {
        let sizer = CountingSizer::default();
        let mut memoized_sizer = MemoizedChunkSizer::new(&sizer);
        let text = "1234567890";
        for _ in 0..10 {
            memoized_sizer.chunk_size(0, text, Trim::All);
            memoized_sizer.clear_cache();
        }

        assert_eq!(memoized_sizer.sizer.calls.load(atomic::Ordering::SeqCst), 10);
    }

    /// Counts calls like [`CountingSizer`] but declares the character sizer's byte bound.
    #[derive(Default)]
    struct BoundedCountingSizer {
        calls: AtomicUsize,
    }

    impl ChunkSizer for BoundedCountingSizer {
        fn size(&self, chunk: &str) -> usize {
            self.calls.fetch_add(1, atomic::Ordering::SeqCst);
            Characters.size(chunk)
        }

        fn max_size_for_bytes(&self, byte_len: usize) -> Option<usize> {
            Characters.max_size_for_bytes(byte_len)
        }
    }

    const FIRST_SECTIONS: [(usize, &str); 4] = [(0, "ab"), (1, "abcde"), (2, "abcdefghi"), (3, "abcdefghijklmnopqrst")];

    fn correct_level<S: ChunkSizer>(sizer: &mut MemoizedChunkSizer<'_, S>) -> (Option<usize>, Option<usize>) {
        sizer.find_correct_level(
            0,
            &10.into(),
            FIRST_SECTIONS.into_iter().map(|(level, str)| (level, str, None)),
            |_, _| std::iter::empty(),
            Trim::All,
        )
    }

    #[test]
    fn find_correct_level_skips_sections_bounded_within_capacity() {
        let sizer = BoundedCountingSizer::default();
        let mut memoized_sizer = MemoizedChunkSizer::new(&sizer);

        let level = correct_level(&mut memoized_sizer);

        assert_eq!(level, (Some(2), Some(20)));
        assert_eq!(sizer.calls.load(atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn find_correct_level_measures_every_section_without_a_bound() {
        let sizer = CountingSizer::default();
        let mut memoized_sizer = MemoizedChunkSizer::new(&sizer);

        let level = correct_level(&mut memoized_sizer);

        assert_eq!(level, (Some(2), Some(20)));
        assert_eq!(sizer.calls.load(atomic::Ordering::SeqCst), 4);
    }

    #[test]
    fn splitter_with_a_byte_bound_makes_fewer_sizer_calls_for_identical_chunks() {
        use crate::chunking::text_splitter::TextSplitter;

        fn split<S: ChunkSizer>(sizer: &S, text: &str) -> Vec<String> {
            let config = ChunkConfig {
                capacity: 64.into(),
                overlap: 0,
                sizer,
                trim: true,
            };
            TextSplitter::new(config).chunks(text).map(str::to_owned).collect()
        }

        let text = (0..20_usize)
            .map(|i| {
                format!(
                    "Paragraph {i} opens here. It has a second sentence with more words in it. \
                     A third sentence follows.\nIts next line wraps once more, and ends."
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        let bounded = BoundedCountingSizer::default();
        let unbounded = CountingSizer::default();

        let bounded_chunks = split(&bounded, &text);
        let unbounded_chunks = split(&unbounded, &text);

        let bounded_calls = bounded.calls.load(atomic::Ordering::SeqCst);
        let unbounded_calls = unbounded.calls.load(atomic::Ordering::SeqCst);
        assert_eq!(bounded_chunks, unbounded_chunks);
        assert!(
            bounded_calls < unbounded_calls,
            "bounded={bounded_calls} unbounded={unbounded_calls}"
        );
    }

    #[test]
    fn basic_chunk_config() {
        let config = ChunkConfig::new(10);
        assert_eq!(config.capacity, 10.into());
        assert_eq!(config.sizer, Characters);
        assert!(config.trim);
    }

    #[test]
    fn disable_trimming() {
        let config = ChunkConfig::new(10).with_trim(false);
        assert!(!config.trim);
    }

    #[cfg(feature = "chunking-tokenizers")]
    #[test]
    fn new_sizer() {
        #[derive(Debug, PartialEq)]
        struct BasicSizer;

        impl ChunkSizer for BasicSizer {
            fn size(&self, _chunk: &str) -> usize {
                unimplemented!()
            }
        }

        let config = ChunkConfig::new(10).with_sizer(BasicSizer);
        assert_eq!(config.capacity, 10.into());
        assert_eq!(config.sizer, BasicSizer);
        assert!(config.trim);
    }

    #[test]
    fn chunk_capacity_max_and_desired_equal() {
        let capacity = ChunkCapacity::new(10);
        assert_eq!(capacity.desired, 10);
        assert_eq!(capacity.max, 10);
    }

    #[test]
    fn chunk_capacity_can_adjust_max() {
        let capacity = ChunkCapacity::new(10).with_max(20).unwrap();
        assert_eq!(capacity.desired, 10);
        assert_eq!(capacity.max, 20);
    }

    #[test]
    fn chunk_capacity_max_cant_be_less_than_desired() {
        let capacity = ChunkCapacity::new(10);
        let err = capacity.with_max(5).unwrap_err();
        assert_eq!(
            err.to_string(),
            "Max chunk size must be greater than or equal to the desired chunk size"
        );
        assert_eq!(capacity.desired, 10);
        assert_eq!(capacity.max, 10);
    }

    #[test]
    fn set_chunk_overlap() {
        let config = ChunkConfig::new(10).with_overlap(5).unwrap();
        assert_eq!(config.overlap, 5);
    }

    #[test]
    fn cant_set_overlap_larger_than_capacity() {
        let chunk_config = ChunkConfig::new(5);
        let err = chunk_config.with_overlap(10).unwrap_err();
        assert_eq!(
            err.to_string(),
            "The overlap is larger than or equal to the desired chunk capacity"
        );
    }

    #[test]
    fn cant_set_overlap_larger_than_desired() {
        let chunk_config = ChunkConfig::new(5..15);
        let err = chunk_config.with_overlap(10).unwrap_err();
        assert_eq!(
            err.to_string(),
            "The overlap is larger than or equal to the desired chunk capacity"
        );
    }

    #[cfg(feature = "chunking-tokenizers")]
    #[test]
    fn chunk_size_reference() {
        let config = ChunkConfig::new(1).with_sizer(&Characters);
        config.sizer.size("chunk");
    }

    #[cfg(feature = "chunking-tokenizers")]
    #[test]
    fn chunk_size_cow() {
        let sizer: Cow<'_, Characters> = Cow::Owned(Characters);
        let config = ChunkConfig::new(1).with_sizer(sizer);
        config.sizer.size("chunk");

        let sizer = Cow::Borrowed(&Characters);
        let config = ChunkConfig::new(1).with_sizer(sizer);
        config.sizer.size("chunk");
    }

    #[cfg(feature = "chunking-tokenizers")]
    #[test]
    fn chunk_size_arc() {
        let sizer = Arc::new(Characters);
        let config = ChunkConfig::new(1).with_sizer(sizer);
        config.sizer.size("chunk");
    }

    #[cfg(feature = "chunking-tokenizers")]
    #[test]
    fn chunk_size_ref() {
        let sizer = RefCell::new(Characters);
        let config = ChunkConfig::new(1).with_sizer(sizer.borrow());
        config.sizer.size("chunk");
    }

    #[cfg(feature = "chunking-tokenizers")]
    #[test]
    fn chunk_size_ref_mut() {
        let sizer = RefCell::new(Characters);
        let config = ChunkConfig::new(1).with_sizer(sizer.borrow_mut());
        config.sizer.size("chunk");
    }

    #[cfg(feature = "chunking-tokenizers")]
    #[test]
    fn chunk_size_box() {
        let sizer = Box::new(Characters);
        let config = ChunkConfig::new(1).with_sizer(sizer);
        config.sizer.size("chunk");
    }

    #[cfg(feature = "chunking-tokenizers")]
    #[test]
    fn chunk_size_rc() {
        let sizer = Rc::new(Characters);
        let config = ChunkConfig::new(1).with_sizer(sizer);
        config.sizer.size("chunk");
    }
}

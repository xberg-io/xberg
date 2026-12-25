//! Indexes and work budgets that keep the heuristic table passes near linear in the page. ~keep

use std::cell::{Cell, OnceCell};
use std::collections::BTreeSet;

use crate::pdf::table_reconstruct::HocrWord;

/// A count of elements visited by one pass, refused once it reaches its limit.
pub(super) struct WorkBudget {
    used: Cell<usize>,
    limit: usize,
}

impl WorkBudget {
    pub(super) fn new(limit: usize) -> Self {
        Self {
            used: Cell::new(0),
            limit,
        }
    }

    /// `None` when `amount` more visits would pass the limit; every later charge is refused too.
    pub(super) fn charge(&self, amount: usize) -> Option<()> {
        if amount > self.limit.saturating_sub(self.used.get()) {
            self.used.set(self.limit);
            return None;
        }
        self.used.set(self.used.get() + amount);
        Some(())
    }

    #[cfg(test)]
    pub(super) fn used(&self) -> usize {
        self.used.get()
    }
}

/// Each row's word centres that `include` accepts, ascending.
pub(super) fn row_centers(rows: &[Vec<&HocrWord>], include: impl Fn(&HocrWord) -> bool) -> Vec<Vec<u32>> {
    rows.iter()
        .map(|row| {
            let mut centers: Vec<u32> = row
                .iter()
                .filter(|word| include(word))
                .map(|word| word.left + word.width / 2)
                .collect();
            centers.sort_unstable();
            centers
        })
        .collect()
}

/// For each of the ascending `candidates`, the number of rows with a centre within `tolerance` of
/// it. One sweep marks each row's covered candidate ranges, so the cost does not grow with
/// candidates times rows. ~keep
pub(super) fn row_support(rows: &[Vec<u32>], candidates: &[u32], tolerance: u32) -> Vec<usize> {
    let mut starts = vec![0usize; candidates.len() + 1];
    let mut ends = vec![0usize; candidates.len() + 1];
    for row in rows {
        let mut covered = 0;
        for &center in row {
            let start = candidates
                .partition_point(|&candidate| candidate < center.saturating_sub(tolerance))
                .max(covered);
            let end = candidates.partition_point(|&candidate| candidate <= center.saturating_add(tolerance));
            if start < end {
                starts[start] += 1;
                ends[end] += 1;
                covered = end;
            }
        }
    }
    let mut open = 0usize;
    (0..candidates.len())
        .map(|index| {
            open = open + starts[index] - ends[index];
            open
        })
        .collect()
}

/// The horizontal extents of a set of words, answering whether any of them overlaps a range.
pub(super) struct WordSpans {
    lefts: Vec<u32>,
    /// The furthest right edge among the words up to and including each position of `lefts`.
    reach: Vec<u32>,
}

impl WordSpans {
    pub(super) fn new<'a>(words: impl IntoIterator<Item = &'a HocrWord>) -> Self {
        let mut spans: Vec<(u32, u32)> = words.into_iter().map(|word| (word.left, word.right())).collect();
        spans.sort_unstable();
        let mut furthest = 0;
        let (lefts, reach) = spans
            .into_iter()
            .map(|(left, right)| {
                furthest = furthest.max(right);
                (left, furthest)
            })
            .unzip();
        Self { lefts, reach }
    }

    /// Whether a word starts before `right` and ends after `left`.
    pub(super) fn overlaps(&self, left: f32, right: f32) -> bool {
        let before = self.lefts.partition_point(|&start| (start as f32) < right);
        before > 0 && left < self.reach[before - 1] as f32
    }
}

struct RegionExtent {
    top: u32,
    left: u32,
    right: u32,
    spans: OnceCell<WordSpans>,
    record_table: OnceCell<bool>,
}

/// The bounds of each candidate region, ordered by top edge.
pub(super) struct RegionExtents {
    extents: Vec<Option<RegionExtent>>,
    by_top: BTreeSet<(u32, usize)>,
}

impl RegionExtents {
    pub(super) fn new(regions: &[Vec<HocrWord>]) -> Self {
        let extents: Vec<Option<RegionExtent>> = regions
            .iter()
            .map(|region| {
                Some(RegionExtent {
                    top: region.iter().map(|word| word.top).min()?,
                    left: region.iter().map(|word| word.left).min()?,
                    right: region.iter().map(HocrWord::right).max()?,
                    spans: OnceCell::new(),
                    record_table: OnceCell::new(),
                })
            })
            .collect();
        let by_top = extents
            .iter()
            .enumerate()
            .filter_map(|(index, extent)| extent.as_ref().map(|extent| (extent.top, index)))
            .collect();
        Self { extents, by_top }
    }

    /// `(index, top)` of every region other than `excluded` whose top lies in `low..=high`, in
    /// region order.
    pub(super) fn with_top_in(
        &self,
        low: u32,
        high: u32,
        excluded: usize,
        budget: &WorkBudget,
    ) -> Option<Vec<(usize, u32)>> {
        let mut found = Vec::new();
        for &(top, index) in self.by_top.range((low, 0)..=(high, usize::MAX)) {
            budget.charge(1)?;
            if index != excluded {
                found.push((index, top));
            }
        }
        found.sort_unstable();
        Some(found)
    }

    pub(super) fn top(&self, index: usize) -> Option<u32> {
        self.extents[index].as_ref().map(|extent| extent.top)
    }

    /// `(left, right)` of the region, both zero when it holds no word.
    pub(super) fn horizontal(&self, index: usize) -> (u32, u32) {
        self.extents[index]
            .as_ref()
            .map_or((0, 0), |extent| (extent.left, extent.right))
    }

    /// The word extents of the region, built once until a word is appended to it.
    pub(super) fn spans(&self, index: usize, words: &[HocrWord], budget: &WorkBudget) -> Option<&WordSpans> {
        let extent = self.extents[index].as_ref()?;
        if extent.spans.get().is_none() {
            budget.charge(words.len())?;
        }
        Some(extent.spans.get_or_init(|| WordSpans::new(words)))
    }

    /// `classify` of the region, evaluated once until a word is appended to it.
    pub(super) fn record_table(
        &self,
        index: usize,
        words: &[HocrWord],
        budget: &WorkBudget,
        classify: impl FnOnce(&[HocrWord]) -> bool,
    ) -> Option<bool> {
        let extent = self.extents[index].as_ref()?;
        if extent.record_table.get().is_none() {
            budget.charge(words.len())?;
        }
        Some(*extent.record_table.get_or_init(|| classify(words)))
    }

    pub(super) fn remove(&mut self, index: usize) {
        if let Some(extent) = self.extents[index].take() {
            self.by_top.remove(&(extent.top, index));
        }
    }

    pub(super) fn append(&mut self, index: usize, word: &HocrWord) {
        let Some(extent) = self.extents[index].as_mut() else {
            return;
        };
        if word.top < extent.top {
            self.by_top.remove(&(extent.top, index));
            self.by_top.insert((word.top, index));
            extent.top = word.top;
        }
        extent.left = extent.left.min(word.left);
        extent.right = extent.right.max(word.right());
        extent.spans.take();
        extent.record_table.take();
    }
}

/// A region's words ordered by their foot (bottom edge).
pub(super) struct FootIndex<'a> {
    words: Vec<&'a HocrWord>,
    pub(super) max_height: u32,
}

fn foot(word: &HocrWord) -> f32 {
    word.top.saturating_add(word.height) as f32
}

impl<'a> FootIndex<'a> {
    pub(super) fn new(region: &'a [HocrWord]) -> Self {
        let mut words: Vec<&HocrWord> = region.iter().collect();
        words.sort_by_key(|word| word.top.saturating_add(word.height));
        let max_height = region.iter().map(|word| word.height).max().unwrap_or(0);
        Self { words, max_height }
    }

    /// The words whose foot lies in `low..=high`.
    pub(super) fn between(&self, low: f32, high: f32) -> &[&'a HocrWord] {
        let start = self.words.partition_point(|word| foot(word) < low);
        let end = self.words.partition_point(|word| foot(word) <= high);
        self.words.get(start..end).unwrap_or_default()
    }
}

#[cfg(test)]
#[path = "pass_bounds_tests.rs"]
mod tests;

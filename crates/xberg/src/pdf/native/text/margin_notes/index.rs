//! The indexes the margin-note pass probes instead of scanning the page for every block.

use super::super::LINE_Y_TOLERANCE_PTS;
use super::count_probed;
use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::ops::{Bound, Range};
use xberg_native_pdf::layout::TextSpan;

/// Spans ordered by lower edge, so that a probe around one height reads only the spans near it
/// rather than the whole page.
pub(super) struct ByBaseline {
    /// The spans with a finite lower edge: no probe can match any other.
    order: Vec<usize>,
    /// A max-tree over `order` of how high each span reaches, its lower edge plus `height_factor`
    /// of its height: node 1 is the root and the second half holds the leaves. One tall span then
    /// costs the probes it reaches, not a wider window for every probe. ~keep
    reach: Vec<f32>,
}

impl ByBaseline {
    pub(super) fn new(spans: &[TextSpan], indices: impl IntoIterator<Item = usize>) -> Self {
        Self::reaching_by(spans, indices, 1.0)
    }

    /// An index whose spans reach `height_factor` of their height above their lower edge.
    pub(super) fn reaching_by(
        spans: &[TextSpan],
        indices: impl IntoIterator<Item = usize>,
        height_factor: f32,
    ) -> Self {
        let mut order: Vec<usize> = indices
            .into_iter()
            .filter(|&index| spans[index].bbox.y.is_finite())
            .collect();
        order.sort_by(|&a, &b| spans[a].bbox.y.total_cmp(&spans[b].bbox.y));
        let leaves = order.len().next_power_of_two();
        let mut reach = vec![f32::NEG_INFINITY; 2 * leaves];
        for (slot, &index) in order.iter().enumerate() {
            reach[leaves + slot] = spans[index].bbox.y + height_factor * spans[index].bbox.height;
        }
        for node in (1..leaves).rev() {
            reach[node] = reach[2 * node].max(reach[2 * node + 1]);
        }
        Self { order, reach }
    }

    /// The spans reaching at least `least` among those whose lower edge is `within` the wanted
    /// heights, a test that must be monotonic in the lower edge.
    pub(super) fn reaching(&self, spans: &[TextSpan], least: f32, within: impl Fn(f32) -> bool) -> Vec<usize> {
        let end = self.order.partition_point(|&index| within(spans[index].bbox.y));
        let leaves = self.reach.len() / 2;
        let mut found = Vec::new();
        // Each node with the slot of its first leaf and the number of its leaves. ~keep
        let mut pending = vec![(1, 0, leaves)];
        while let Some((node, first, width)) = pending.pop() {
            let reaches = self.reach[node] >= least;
            if first >= end || !reaches {
                continue;
            }
            if width == 1 {
                found.push(self.order[first]);
            } else {
                let half = width / 2;
                pending.push((2 * node, first, half));
                pending.push((2 * node + 1, first + half, half));
            }
        }
        count_probed(found.len());
        found
    }

    /// The run of spans after those whose lower edge is `under` the wanted heights, while the
    /// lower edge is `within` them. Both tests must be monotonic in the lower edge.
    pub(super) fn window(
        &self,
        spans: &[TextSpan],
        under: impl Fn(f32) -> bool,
        within: impl Fn(f32) -> bool,
    ) -> &[usize] {
        let start = self.order.partition_point(|&index| under(spans[index].bbox.y));
        let rest = &self.order[start..];
        let found = &rest[..rest.partition_point(|&index| within(spans[index].bbox.y))];
        count_probed(found.len());
        found
    }

    /// The spans whose lower edge agrees with `y` (`LINE_Y_TOLERANCE_PTS`).
    pub(super) fn level_with(&self, spans: &[TextSpan], y: f32) -> &[usize] {
        self.window(
            spans,
            |lower| lower - y < -LINE_Y_TOLERANCE_PTS,
            |lower| lower - y <= LINE_Y_TOLERANCE_PTS,
        )
    }
}

/// A lower edge, ordered by `f32::total_cmp`.
#[derive(Debug, Clone, Copy)]
pub(super) struct Baseline(f32);

impl PartialEq for Baseline {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Baseline {}

impl PartialOrd for Baseline {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Baseline {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0)
    }
}

/// One column of notes being gathered, with what `note_columns` asks of it kept up to date as
/// columns join, so that a join costs the smaller column rather than both.
pub(super) struct NoteColumn {
    /// The column's spans, in no particular order.
    pub(super) members: Vec<usize>,
    /// Whether a span carries a letter.
    pub(super) lettered: bool,
    /// The finite lower edges of its spans.
    baselines: BTreeSet<Baseline>,
    /// How many consecutive `baselines` stand more than `LINE_Y_TOLERANCE_PTS` apart.
    line_gaps: usize,
    /// Whether a span has no finite lower edge, and so lies on no line.
    unplaced: bool,
}

impl NoteColumn {
    pub(super) fn new(spans: &[TextSpan], members: Vec<usize>) -> Self {
        let mut column = Self {
            lettered: false,
            baselines: BTreeSet::new(),
            line_gaps: 0,
            unplaced: false,
            members: Vec::new(),
        };
        for &index in &members {
            column.lettered |= spans[index].text.chars().any(char::is_alphabetic);
            let lower = spans[index].bbox.y;
            if lower.is_finite() {
                column.insert_baseline(lower);
            } else {
                column.unplaced = true;
            }
        }
        column.members = members;
        column
    }

    /// Whether the column's lines are all one line.
    pub(super) fn is_one_line(&self) -> bool {
        self.line_gaps == 0
    }

    pub(super) fn baselines(&self) -> &BTreeSet<Baseline> {
        &self.baselines
    }

    fn insert_baseline(&mut self, lower: f32) {
        if self.baselines.contains(&Baseline(lower)) {
            return;
        }
        let apart = |low: f32, high: f32| usize::from(high - low > LINE_Y_TOLERANCE_PTS);
        let below = self.baselines.range(..Baseline(lower)).next_back().copied();
        let above = self.baselines.range(Baseline(lower)..).next().copied();
        if let (Some(below), Some(above)) = (below, above) {
            self.line_gaps -= apart(below.0, above.0);
        }
        self.line_gaps += below.map_or(0, |below| apart(below.0, lower));
        self.line_gaps += above.map_or(0, |above| apart(lower, above.0));
        self.baselines.insert(Baseline(lower));
    }

    pub(super) fn absorb(&mut self, mut other: Self) {
        if other.members.len() > self.members.len() {
            std::mem::swap(self, &mut other);
        }
        count_probed(other.members.len());
        for baseline in other.baselines {
            self.insert_baseline(baseline.0);
        }
        self.lettered |= other.lettered;
        self.unplaced |= other.unplaced;
        self.members.append(&mut other.members);
    }

    /// Whether every span of the column lies on one of `lines` (`LINE_Y_TOLERANCE_PTS`). Each step
    /// passes all the column's baselines one line covers, so the steps, added to `steps`, are no
    /// more than the baselines of the smaller side.
    pub(super) fn lies_on(&self, lines: &BTreeSet<Baseline>, steps: &mut usize) -> bool {
        if self.unplaced {
            return false;
        }
        let mut next = self.baselines.first();
        while let Some(&Baseline(lower)) = next {
            *steps += 1;
            count_probed(1);
            let highest = Baseline(lower + LINE_Y_TOLERANCE_PTS);
            let Some(&Baseline(line)) = lines.range(..=highest).next_back() else {
                return false;
            };
            if line - lower < -LINE_Y_TOLERANCE_PTS {
                return false;
            }
            let covered = Baseline(line + LINE_Y_TOLERANCE_PTS);
            next = self
                .baselines
                .range((Bound::Excluded(covered), Bound::Unbounded))
                .next();
        }
        true
    }
}

/// For each of the non-empty horizontal `extents`, the first later one that shares some of its
/// width, found without reading the extents between them.
pub(super) fn next_sharing_width(extents: &[(f32, f32)]) -> Vec<Option<usize>> {
    let mut edges: Vec<f32> = extents.iter().flat_map(|&(left, right)| [left, right]).collect();
    edges.sort_by(f32::total_cmp);
    edges.dedup();
    let leaves = edges.len().saturating_sub(1).max(1).next_power_of_two();
    let mut lowest = LowestIndex {
        whole: vec![usize::MAX; 2 * leaves],
        any: vec![usize::MAX; 2 * leaves],
    };
    let mut next = vec![None; extents.len()];
    for (at, &(left, right)) in extents.iter().enumerate().rev() {
        let gaps = edges.partition_point(|&edge| edge < left)..edges.partition_point(|&edge| edge < right);
        if gaps.is_empty() {
            continue;
        }
        let found = lowest.query((1, 0, leaves), &gaps);
        next[at] = (found != usize::MAX).then_some(found);
        lowest.set((1, 0, leaves), &gaps, at);
    }
    next
}

/// A segment tree over the gaps between consecutive edges. Indices are set in falling order.
struct LowestIndex {
    /// The lowest index set on all of a node's gaps.
    whole: Vec<usize>,
    /// The lowest index set on any of them.
    any: Vec<usize>,
}

impl LowestIndex {
    /// `node` is the node, the first of its gaps and how many it has.
    fn set(&mut self, (node, first, width): (usize, usize, usize), gaps: &Range<usize>, index: usize) {
        if gaps.end <= first || first + width <= gaps.start {
            return;
        }
        self.any[node] = self.any[node].min(index);
        if gaps.start <= first && first + width <= gaps.end {
            self.whole[node] = self.whole[node].min(index);
            return;
        }
        let half = width / 2;
        self.set((2 * node, first, half), gaps, index);
        self.set((2 * node + 1, first + half, half), gaps, index);
    }

    fn query(&self, (node, first, width): (usize, usize, usize), gaps: &Range<usize>) -> usize {
        if gaps.end <= first || first + width <= gaps.start {
            return usize::MAX;
        }
        if gaps.start <= first && first + width <= gaps.end {
            return self.any[node];
        }
        let half = width / 2;
        self.whole[node]
            .min(self.query((2 * node, first, half), gaps))
            .min(self.query((2 * node + 1, first + half, half), gaps))
    }
}

/// A reading order as a linked list over span indices, so that moving a block costs its own
/// length.
pub(super) struct ReadingList {
    /// The span after each span; the slot past the last span heads the list.
    next: Vec<usize>,
    previous: Vec<usize>,
    pub(super) listed: Vec<bool>,
}

impl ReadingList {
    /// `None` when `order` lists a span twice.
    pub(super) fn new(span_count: usize, order: &[usize]) -> Option<Self> {
        let head = span_count;
        let mut list = Self {
            next: vec![head; span_count + 1],
            previous: vec![head; span_count + 1],
            listed: vec![false; span_count],
        };
        for &index in order {
            if std::mem::replace(&mut list.listed[index], true) {
                return None;
            }
            list.insert_before(index, head);
        }
        Some(list)
    }

    fn insert_before(&mut self, index: usize, target: usize) {
        let before = self.previous[target];
        self.next[before] = index;
        self.previous[index] = before;
        self.next[index] = target;
        self.previous[target] = index;
    }

    pub(super) fn move_before(&mut self, index: usize, target: usize) {
        let (before, after) = (self.previous[index], self.next[index]);
        self.next[before] = after;
        self.previous[after] = before;
        self.insert_before(index, target);
    }

    pub(super) fn span_before(&self, index: usize) -> Option<usize> {
        let before = self.previous[index];
        (before < self.listed.len()).then_some(before)
    }

    pub(super) fn order(&self) -> Vec<usize> {
        let head = self.listed.len();
        std::iter::successors(Some(self.next[head]), |&index| Some(self.next[index]))
            .take_while(|&index| index != head)
            .collect()
    }
}

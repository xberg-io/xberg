//! A tree over pieces by baseline and horizontal extent, so that a probe for what stands near a
//! glyph does not scan the rest of the page.

use std::ops::ControlFlow;

use super::Piece;

/// Pieces in one leaf of the tree.
const LEAF_PIECES: usize = 8;

/// Widening of a probe past its exact reach, in points, so that rounding never drops a piece the
/// caller's own test would accept.
pub(super) const PROBE_SLACK: f32 = 0.5;

#[cfg(test)]
thread_local! {
    /// Tree nodes and pieces the probes on this thread have looked at, for operation-count tests.
    static STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[inline]
pub(super) fn count_steps(_steps: usize) {
    #[cfg(test)]
    STEPS.with(|steps| steps.set(steps.get() + _steps));
}

/// The result of `run` and the steps it took on this thread.
#[cfg(test)]
pub(super) fn steps_of<T>(run: impl FnOnce() -> T) -> (T, usize) {
    STEPS.with(|steps| steps.set(0));
    let result = run();
    (result, STEPS.with(std::cell::Cell::get))
}

/// The horizontal extent of `piece` as an ordered pair; unbounded when it is not finite.
fn extent(piece: &Piece<'_>) -> (f32, f32) {
    if piece.x0.is_finite() && piece.x1.is_finite() {
        (piece.x0.min(piece.x1), piece.x0.max(piece.x1))
    } else {
        (f32::NEG_INFINITY, f32::INFINITY)
    }
}

/// The horizontal probe for pieces within `margin` of `piece`.
pub(super) fn around(piece: &Piece<'_>, margin: f32) -> (f32, f32) {
    let (low, high) = extent(piece);
    (low - margin - PROBE_SLACK, high + margin + PROBE_SLACK)
}

/// The baseline range and the horizontal range of a probe.
pub(super) type Probe = ((f32, f32), (f32, f32));

/// Size ratio past which a node is divided by size instead of position, so that oversized glyphs
/// do not widen the probes into the rest of the tree.
const MIXED_SIZES: f32 = 2.0;

struct Node {
    /// The smallest and largest size of the pieces.
    size: (f32, f32),
    base: (f32, f32),
    x: (f32, f32),
    start: usize,
    end: usize,
    children: Option<(usize, usize)>,
}

/// Pieces in a given order (their rank), probed by a baseline range and a horizontal range. A
/// probe visits every piece whose baseline lies in the first and whose extent overlaps the
/// second; the caller applies its own exact test.
pub(super) struct Neighbours<'s, 'a> {
    pieces: Vec<&'s Piece<'a>>,
    ranks: Vec<usize>,
    nodes: Vec<Node>,
}

impl<'s, 'a> Neighbours<'s, 'a> {
    pub(super) fn new(pieces: Vec<&'s Piece<'a>>) -> Self {
        let mut tree = Self {
            ranks: (0..pieces.len()).collect(),
            pieces,
            nodes: Vec::new(),
        };
        if !tree.pieces.is_empty() {
            tree.build(0, tree.pieces.len(), true);
        }
        tree
    }

    fn build(&mut self, start: usize, end: usize, split_by_base: bool) -> usize {
        let mut node = Node {
            size: (f32::INFINITY, 0.0),
            base: (f32::INFINITY, f32::NEG_INFINITY),
            x: (f32::INFINITY, f32::NEG_INFINITY),
            start,
            end,
            children: None,
        };
        for &rank in &self.ranks[start..end] {
            let piece = self.pieces[rank];
            let (low, high) = extent(piece);
            node.size = (node.size.0.min(piece.size), node.size.1.max(piece.size));
            node.base = (node.base.0.min(piece.base), node.base.1.max(piece.base));
            node.x = (node.x.0.min(low), node.x.1.max(high));
        }
        let smallest = node.size.0;
        let mixed = node.size.1 > smallest * MIXED_SIZES;
        let index = self.nodes.len();
        self.nodes.push(node);
        if end - start > LEAF_PIECES {
            let pieces = &self.pieces;
            let ranks = &mut self.ranks[start..end];
            let middle = if mixed {
                let larger = |rank: usize| pieces[rank].size > smallest * MIXED_SIZES;
                ranks.sort_unstable_by_key(|&rank| larger(rank));
                ranks.partition_point(|&rank| !larger(rank))
            } else {
                let middle = ranks.len() / 2;
                ranks.select_nth_unstable_by(middle, |&a, &b| {
                    if split_by_base {
                        pieces[a].base.total_cmp(&pieces[b].base)
                    } else {
                        extent(pieces[a]).0.total_cmp(&extent(pieces[b]).0)
                    }
                });
                middle
            };
            let left = self.build(start, start + middle, !split_by_base);
            let right = self.build(start + middle, end, !split_by_base);
            self.nodes[index].children = Some((left, right));
        }
        index
    }

    /// The pieces in rank order.
    pub(super) fn pieces(&self) -> &[&'s Piece<'a>] {
        &self.pieces
    }

    /// Call `visit` with each piece of the probe, in no particular order, until it breaks.
    pub(super) fn visit(
        &self,
        base: (f32, f32),
        x: (f32, f32),
        visit: impl FnMut(usize, &'s Piece<'a>) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        self.visit_sized(|_| (base, x), visit)
    }

    /// [`Neighbours::visit`] for a probe whose reach grows with the size of the piece it looks
    /// for: `probe` gives the ranges for pieces up to a size, and must not narrow as that size
    /// grows.
    pub(super) fn visit_sized(
        &self,
        probe: impl Fn(f32) -> Probe,
        mut visit: impl FnMut(usize, &'s Piece<'a>) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        if self.nodes.is_empty() {
            return ControlFlow::Continue(());
        }
        self.visit_node(0, &probe, &mut visit)
    }

    fn visit_node(
        &self,
        index: usize,
        probe: &impl Fn(f32) -> Probe,
        visit: &mut impl FnMut(usize, &'s Piece<'a>) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        let node = &self.nodes[index];
        count_steps(1);
        let (base, x) = probe(node.size.1);
        if node.base.1 < base.0 || node.base.0 > base.1 || node.x.1 < x.0 || node.x.0 > x.1 {
            return ControlFlow::Continue(());
        }
        if let Some((left, right)) = node.children {
            self.visit_node(left, probe, visit)?;
            return self.visit_node(right, probe, visit);
        }
        for &rank in &self.ranks[node.start..node.end] {
            count_steps(1);
            let piece = self.pieces[rank];
            let (low, high) = extent(piece);
            let (base, x) = probe(piece.size);
            if piece.base >= base.0 && piece.base <= base.1 && high >= x.0 && low <= x.1 {
                visit(rank, piece)?;
            }
        }
        ControlFlow::Continue(())
    }

    /// Whether a piece of the probe passes `test`.
    pub(super) fn any(&self, base: (f32, f32), x: (f32, f32), mut test: impl FnMut(&Piece<'a>) -> bool) -> bool {
        self.visit(base, x, |_, piece| {
            if test(piece) {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })
        .is_break()
    }

    /// The pieces of the probe that pass `test`, in rank order.
    pub(super) fn matching(
        &self,
        base: (f32, f32),
        x: (f32, f32),
        mut test: impl FnMut(usize, &Piece<'a>) -> bool,
    ) -> Vec<&'s Piece<'a>> {
        let mut ranks = Vec::new();
        let _ = self.visit(base, x, |rank, piece| {
            if test(rank, piece) {
                ranks.push(rank);
            }
            ControlFlow::Continue(())
        });
        ranks.sort_unstable();
        ranks.into_iter().map(|rank| self.pieces[rank]).collect()
    }

    /// The piece of the lowest rank in the sized probe that passes `test`.
    pub(super) fn first_sized(
        &self,
        probe: impl Fn(f32) -> Probe,
        mut test: impl FnMut(&Piece<'a>) -> bool,
    ) -> Option<&'s Piece<'a>> {
        let mut best = usize::MAX;
        let _ = self.visit_sized(probe, |rank, piece| {
            if rank < best && test(piece) {
                best = rank;
            }
            ControlFlow::Continue(())
        });
        self.pieces.get(best).copied()
    }
}

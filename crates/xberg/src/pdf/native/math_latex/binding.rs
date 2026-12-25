//! Which row a script belongs to: the glyph it hangs on, and the rows it may stack with.

use std::cell::RefCell;
use std::collections::HashMap;

use super::glyphs::{is_operator, is_relation};
use super::index::{Neighbours, PROBE_SLACK, count_steps};
use super::{
    AXIS_OVERLAP_EM, BASE_REACH_EM, CLUSTER_GAP_EM, Class, FRACTION_OFFSET_EM, LIMIT_EM, Piece, ROW_GAP_EM,
    ROW_TOLERANCE_EM, SAME_ROW_EM, SCRIPT_REACH_EM, SCRIPT_SIZE_RATIO, STACK_EM, STACK_SHARE, STRUCTURE_OFFSET_EM,
    is_problem_label, stacks_beside_label,
};

/// Horizontal reach, in ems, of a fraction's axis relation or operator from the rows stacked
/// around it.
const AXIS_REACH_EM: f32 = 2.0;
/// Horizontal reach, in ems, of the prose an inline fraction sits in from its stacked rows.
const PROSE_AXIS_REACH_EM: f32 = 1.0;
/// Glyphs the indexed rows may hold together, per candidate on the page.
const CACHED_GLYPHS_PER_PIECE: usize = 4;
/// Glyphs sorted into row indexes on a page before an unindexed row counts as the piece alone.
/// Baselines that differ slightly give each piece a page-wide row of its own.
const MAX_SORTED_ROW_GLYPHS: usize = 2_000_000;

/// The pieces a script's row is looked for among: the formula candidates and the prose, both
/// sorted by baseline, indexed once.
pub(super) struct Surroundings<'s, 'a> {
    pub(super) by_base: Neighbours<'s, 'a>,
    pub(super) prose: Neighbours<'s, 'a>,
    /// The problem labels of both, which are an axis at any distance left of the rows.
    labels: Neighbours<'s, 'a>,
    rows: RefCell<RowCache>,
}

/// Rows already indexed, by their range in `by_base` and the size they are read at. Baselines
/// that differ slightly give each its own range, so the cache is emptied before it outgrows
/// [`CACHED_GLYPHS_PER_PIECE`].
#[derive(Default)]
struct RowCache {
    by_range: HashMap<(usize, usize, u32), RowSpans>,
    /// The total length of the ranges held.
    glyphs: usize,
    /// The total length of the ranges ever indexed.
    sorted: usize,
}

impl<'s, 'a> Surroundings<'s, 'a> {
    pub(super) fn new(by_base: Vec<&'s Piece<'a>>, prose: Vec<&'s Piece<'a>>) -> Self {
        let labels = by_base
            .iter()
            .chain(&prose)
            .copied()
            .filter(|piece| is_problem_label(piece.text))
            .collect();
        Self {
            by_base: Neighbours::new(by_base),
            prose: Neighbours::new(prose),
            labels: Neighbours::new(labels),
            rows: RefCell::default(),
        }
    }

    /// The full-size glyph whose right edge `piece` hugs as a raised or lowered script on its own
    /// row, among the candidates and then the prose.
    pub(super) fn scripted_base(&self, piece: &Piece<'_>) -> Option<&'s Piece<'a>> {
        // A base reaches as far as its own size allows.
        let probe = |size: f32| {
            let reach = size * SAME_ROW_EM;
            let x = if piece.x0.is_finite() {
                (
                    piece.x0 - size * SCRIPT_REACH_EM - PROBE_SLACK,
                    piece.x0 + size * BASE_REACH_EM + PROBE_SLACK,
                )
            } else {
                (f32::NEG_INFINITY, f32::INFINITY)
            };
            ((piece.base - reach, piece.base + reach), x)
        };
        let scripts = |base: &Piece<'a>| {
            let rise = (piece.base - base.base).abs();
            !base.is_blank()
                && piece.size <= base.size * SCRIPT_SIZE_RATIO
                && rise > base.size * STRUCTURE_OFFSET_EM
                && rise <= base.size * SAME_ROW_EM
                && piece.x0 >= base.x1 - base.size * BASE_REACH_EM
                && piece.x0 - base.x1 <= base.size * SCRIPT_REACH_EM
        };
        self.by_base
            .first_sized(probe, scripts)
            .or_else(|| self.prose.first_sized(probe, scripts))
    }

    /// The horizontal extent of the candidates on `piece`'s row, scripts included, that chain to
    /// it within a row gap; the extent of `piece` alone once [`MAX_SORTED_ROW_GLYPHS`] is spent
    /// and its row is not held.
    fn row_extent(&self, piece: &Piece<'_>) -> (f32, f32) {
        let tolerance = piece.size * SAME_ROW_EM;
        let pieces = self.by_base.pieces();
        let start = pieces.partition_point(|other| other.base < piece.base - tolerance);
        let end = pieces
            .partition_point(|other| other.base <= piece.base + tolerance)
            .max(start);
        let key = (start, end, piece.size.to_bits());
        let cache = &mut *self.rows.borrow_mut();
        if !cache.by_range.contains_key(&key) {
            if cache.sorted + (end - start) > MAX_SORTED_ROW_GLYPHS {
                return (piece.x0, piece.x1);
            }
            cache.sorted += end - start;
            if cache.glyphs + (end - start) > CACHED_GLYPHS_PER_PIECE * pieces.len() {
                cache.by_range.clear();
                cache.glyphs = 0;
            }
            cache.glyphs += end - start;
        }
        cache
            .by_range
            .entry(key)
            .or_insert_with(|| RowSpans::new(&pieces[start..end], piece.size * ROW_GAP_EM))
            .extent(piece)
    }
}

/// One row's glyphs sorted by left edge, with the answers to "how far does the chain of glyphs
/// within `reach` of each other go from here" worked out once.
struct RowSpans {
    reach: f32,
    x0: Vec<f32>,
    x1: Vec<f32>,
    /// The first glyph after `i` that no glyph from `i` up to it reaches.
    stop: Vec<usize>,
    /// The rightmost edge of the glyphs from `i` up to `stop[i]`.
    right: Vec<f32>,
    /// The leftmost edge of the chain that ends at glyph `i`.
    left: Vec<f32>,
}

impl RowSpans {
    fn new(row: &[&Piece<'_>], reach: f32) -> Self {
        count_steps(row.len());
        let mut glyphs: Vec<(f32, f32)> = row
            .iter()
            .filter(|piece| !piece.is_blank() && piece.x0.is_finite())
            .map(|piece| (piece.x0, piece.x1))
            .collect();
        glyphs.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (x0, x1): (Vec<f32>, Vec<f32>) = glyphs.into_iter().unzip();
        let count = x0.len();
        let mut stop = vec![count; count];
        let mut right = vec![f32::NEG_INFINITY; count];
        let mut left = x0.clone();
        // Glyphs that no later, farther right glyph hides, right edges decreasing.
        let mut edges: Vec<usize> = Vec::new();
        // Glyphs whose chain is still open, each with the rightmost edge up to the next one.
        let mut open: Vec<(usize, f32)> = Vec::new();
        for i in 0..count {
            if i > 0 && x0[i] - x1[i - 1] <= reach {
                left[i] = left[i - 1];
            }
            let reaching = edges.partition_point(|&j| x0[i] - x1[j] <= reach);
            let back = reaching.checked_sub(1).map(|at| edges[at]);
            let mut closed = f32::NEG_INFINITY;
            while let Some(&(start, edge)) = open.last()
                && back.is_none_or(|back| start > back)
            {
                open.pop();
                closed = closed.max(edge);
                right[start] = closed;
                stop[start] = i;
            }
            if let Some(last) = open.last_mut() {
                last.1 = last.1.max(closed);
            }
            open.push((i, x1[i]));
            while edges.last().is_some_and(|&j| x1[j] <= x1[i]) {
                edges.pop();
            }
            edges.push(i);
        }
        let mut closed = f32::NEG_INFINITY;
        while let Some((start, edge)) = open.pop() {
            closed = closed.max(edge);
            right[start] = closed;
        }
        Self {
            reach,
            x0,
            x1,
            stop,
            right,
            left,
        }
    }

    /// The extent of `piece` widened by every glyph that chains to it: rightwards through the
    /// glyphs starting at or after it, leftwards through those starting before it.
    fn extent(&self, piece: &Piece<'_>) -> (f32, f32) {
        let after = self.x0.partition_point(|&x0| x0 < piece.x0);
        let mut x1 = piece.x1;
        let mut next = after;
        while next < self.x0.len() && self.x0[next] - x1 <= self.reach {
            count_steps(1);
            x1 = x1.max(self.right[next]);
            next = self.stop[next];
        }
        let x0 = match after.checked_sub(1) {
            Some(before) if piece.x0 - self.x1[before] <= self.reach => piece.x0.min(self.left[before]),
            _ => piece.x0,
        };
        (x0, x1)
    }
}

/// Whether `a` and `b` are a numerator and its denominator: stacked past a fraction part's
/// reach of each other, sharing most of the narrower one's width, with a binary operator or
/// relation between their baselines beside them. A narrow denominator centred under a wide
/// numerator (`2` under `x + 1` in Gutenberg 36670 p. 133's `1. (x+1)/2 + ...`) stands too far
/// from the operators of its bar line to link to them, and was left out of the formula.
pub(super) fn stacked_across_operator(a: &Piece<'_>, b: &Piece<'_>, surroundings: &Surroundings<'_, '_>) -> bool {
    let size = a.size.max(b.size);
    let (low, high) = if a.base < b.base { (a, b) } else { (b, a) };
    let rise = high.base - low.base;
    // A fraction's parts are set at the formula's size: a script of a row above is no numerator.
    if a.size.min(b.size) <= size * SCRIPT_SIZE_RATIO
        || rise <= size * STACK_EM
        || rise > size * LIMIT_EM
        || a.is_blank()
        || b.is_blank()
    {
        return false;
    }
    if a.overlap(b.x0, b.x1) <= STACK_SHARE * a.width().min(b.width()) {
        return false;
    }
    let margin = size * FRACTION_OFFSET_EM;
    let (x0, x1) = (a.x0.min(b.x0), a.x1.max(b.x1));
    let probe = (
        x0 - size * AXIS_REACH_EM - PROBE_SLACK,
        x1 + size * AXIS_REACH_EM + PROBE_SLACK,
    );
    surroundings
        .by_base
        .any((low.base + margin, high.base - margin), probe, |axis| {
            !axis.is_blank()
                && axis.size >= size * SCRIPT_SIZE_RATIO
                && axis.text.chars().any(|c| is_relation(c) || is_operator(c))
                && axis.x0.max(x0) - axis.x1.min(x1) <= size * AXIS_REACH_EM
        })
}

/// The runs of a component: for each piece that continues a run, the piece before it, on its
/// baseline, at its size and touching it, and the reverse. A run arrives split at font changes
/// (`+3.7` as `+3`, a math-font `.` and `7`; `29c` as `29` and a math-font `c`) and only one of
/// its pieces may show where it belongs: `+3` hugs its base, `29` covers the row above, the
/// `−` of `(1−2α_F)` covers the column head `a₃` above the numerator. The rest, bound to
/// nothing, joined that row through a mark, a comma or a script beside them.
#[derive(Default)]
pub(super) struct Runs {
    before: std::collections::HashMap<usize, usize>,
    after: std::collections::HashMap<usize, Vec<usize>>,
}

impl Runs {
    pub(super) fn of(component: &[&Piece<'_>]) -> Self {
        let mut by_x = component.to_vec();
        by_x.sort_by(|a, b| a.x0.total_cmp(&b.x0));
        let mut runs = Self::default();
        for (index, piece) in by_x.iter().enumerate() {
            let before = by_x[..index].iter().rev().find(|before| {
                before.size == piece.size
                    && (before.base - piece.base).abs() <= piece.size * ROW_TOLERANCE_EM
                    && piece.x0 >= before.x1 - piece.size * AXIS_OVERLAP_EM
                    && piece.x0 - before.x1 <= piece.size * CLUSTER_GAP_EM
            });
            if let Some(before) = before {
                runs.before.insert(piece.span, before.span);
                runs.after.entry(before.span).or_default().push(piece.span);
            }
        }
        runs
    }

    /// Whether a run kept out of a formula holds `piece` out with it: a piece of its run on
    /// either side, up to one that `joined`, is `blocked` (covers the axis, or scripts a glyph
    /// elsewhere). A run waits only for such a piece, never for one still to join: a numerator
    /// joins from its relation outward, right to left. A comma or semicolon ends the term, as
    /// between `F,V,` and `Y,Q` of one set of limits.
    pub(super) fn holds<'p, 'a>(
        &self,
        piece: &'p Piece<'a>,
        by_span: &std::collections::HashMap<usize, &'p Piece<'a>>,
        joined: impl Fn(usize) -> bool,
        blocked: impl Fn(&Piece<'_>) -> bool,
    ) -> bool {
        let separated = |left: &Piece<'_>, right: &Piece<'_>| {
            left.text.trim_end().ends_with([',', ';']) || right.text.trim_start().starts_with([',', ';'])
        };
        let mut after = piece;
        while let Some(&before) = self.before.get(&after.span).and_then(|span| by_span.get(span)) {
            if separated(before, after) || joined(before.span) {
                break;
            }
            if blocked(before) {
                return true;
            }
            after = before;
        }
        let mut ahead = vec![piece];
        while let Some(current) = ahead.pop() {
            for next in self
                .after
                .get(&current.span)
                .into_iter()
                .flatten()
                .filter_map(|span| by_span.get(span).copied())
            {
                if separated(current, next) || joined(next.span) {
                    continue;
                }
                if blocked(next) {
                    return true;
                }
                ahead.push(next);
            }
        }
        false
    }
}

/// The row a raised or lowered script belongs to: the baseline, size and extent of the
/// full-size row glyph it hangs on, through its base's own base for a nested script.
///
/// In a column of worked lines (`10c² stands for` over `5b² stands for`) a row's exponent
/// sits a little over a line pitch below the row above, close enough to pass as that row's
/// lower limit, which wrote `10c_{2}^{2}`; a subscript likewise passed as a stacked part of
/// the next line. Such a script reaches past its row's own stacking reach only across a
/// fraction axis ([`RowBinding::reaches_among`]). A script on an extension-font glyph is bound to
/// no row: an integral's limits stack with the rest of their formula.
#[derive(Clone, Copy)]
pub(super) struct RowBinding {
    base: f32,
    size: f32,
    x0: f32,
    x1: f32,
}

impl RowBinding {
    /// [`Surroundings::binding`] over unindexed pieces.
    #[cfg(test)]
    pub(super) fn of<'s, 'a>(piece: &Piece<'_>, by_base: &[&'s Piece<'a>], prose: &[&'s Piece<'a>]) -> Option<Self> {
        Surroundings::new(by_base.to_vec(), prose.to_vec()).binding(piece)
    }

    /// [`RowBinding::reaches_among`] over unindexed pieces.
    #[cfg(test)]
    pub(super) fn reaches<'s, 'a>(
        &self,
        other: &Piece<'_>,
        by_base: &[&'s Piece<'a>],
        prose: &[&'s Piece<'a>],
    ) -> bool {
        self.reaches_among(other, &Surroundings::new(by_base.to_vec(), prose.to_vec()))
    }

    /// Whether `other` is within this row's stacking reach, or on the far side of an axis the
    /// two rows share: a relation or binary operator between them and beside them, or the
    /// prose an inline fraction sits in. Such rows are a fraction's numerator and denominator,
    /// which TeX centres on that axis (`(10) y =` between `1` and `log_ϵ x`). Worked lines have
    /// no glyph between them, and an equation number centred between two lines of one
    /// equation is no axis.
    pub(super) fn reaches_among(&self, other: &Piece<'_>, surroundings: &Surroundings<'_, '_>) -> bool {
        if (other.base - self.base).abs() <= self.size * STACK_EM {
            return true;
        }
        let margin = self.size * FRACTION_OFFSET_EM;
        let window = (self.base.min(other.base) + margin, self.base.max(other.base) - margin);
        let (other_x0, other_x1) = surroundings.row_extent(other);
        let (x0, x1) = (self.x0.min(other_x0), self.x1.max(other_x1));
        let full_size = |axis: &Piece<'_>| !axis.is_blank() && axis.size >= self.size * SCRIPT_SIZE_RATIO;
        // A problem label level with the rows is the axis of the fraction they stack into when
        // they stand beside it; two lines of a display span a centred equation number, and that
        // number is no axis between them.
        let beside = |label_end: f32| stacks_beside_label(label_end, (self.x0, self.x1), (other_x0, other_x1));
        let left_of_rows = (f32::NEG_INFINITY, self.x0.min(other_x0) + PROBE_SLACK);
        if beside(f32::NEG_INFINITY)
            && surroundings
                .labels
                .any(window, left_of_rows, |label| full_size(label) && beside(label.x1))
        {
            return true;
        }
        let probe = (
            x0 - self.size * AXIS_REACH_EM - PROBE_SLACK,
            x1 + self.size * AXIS_REACH_EM + PROBE_SLACK,
        );
        let is_axis = |axis: &Piece<'_>| {
            if !full_size(axis) || is_problem_label(axis.text) {
                return false;
            }
            let gap = axis.x0.max(x0) - axis.x1.min(x1);
            let reach = if axis.text.chars().any(|c| is_relation(c) || is_operator(c)) {
                AXIS_REACH_EM
            } else if axis.class == Class::Prose {
                PROSE_AXIS_REACH_EM
            } else {
                return false;
            };
            gap <= self.size * reach
        };
        surroundings.by_base.any(window, probe, is_axis) || surroundings.prose.any(window, probe, is_axis)
    }
}

impl Surroundings<'_, '_> {
    /// The row `piece` scripts, if any.
    pub(super) fn binding(&self, piece: &Piece<'_>) -> Option<RowBinding> {
        let base = self.scripted_base(piece)?;
        if base.extension {
            return None;
        }
        let mut root = base;
        while let Some(outer) = self.scripted_base(root) {
            root = outer;
        }
        let (x0, x1) = self.row_extent(root);
        Some(RowBinding {
            base: root.base,
            size: root.size,
            x0,
            x1,
        })
    }
}

#[cfg(test)]
mod row_span_tests {
    use super::super::index::steps_of;
    use super::{MAX_SORTED_ROW_GLYPHS, Piece, RowSpans, Surroundings};
    use xberg_native_pdf::geometry::Rect;
    use xberg_native_pdf::layout::TextSpan;

    /// The row extent as a walk over every glyph of the row.
    fn walked(row: &[&Piece<'_>], piece: &Piece<'_>, reach: f32) -> (f32, f32) {
        let mut sorted = row.to_vec();
        sorted.sort_by(|a, b| a.x0.total_cmp(&b.x0));
        let (mut x0, mut x1) = (piece.x0, piece.x1);
        for other in sorted.iter().filter(|other| other.x0 >= piece.x0) {
            if other.x0 - x1 > reach {
                break;
            }
            x1 = x1.max(other.x1);
        }
        for other in sorted.iter().rev().filter(|other| other.x0 < piece.x0) {
            if x0 - other.x1 > reach {
                break;
            }
            x0 = x0.min(other.x0);
        }
        (x0, x1)
    }

    #[test]
    fn indexed_row_extents_match_a_walk_over_the_row() {
        let mut state = 0x2545_f491_u32;
        let mut next = |bound: u32| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state % bound) as f32
        };
        for case in 0..500 {
            let spans: Vec<TextSpan> = (0..24)
                .map(|_| TextSpan {
                    text: "x".to_owned(),
                    bbox: Rect::new(next(300), 700.0, 1.0 + next(40), 10.0),
                    font_size: 10.0,
                    ..TextSpan::default()
                })
                .collect();
            let pieces: Vec<Piece<'_>> = spans
                .iter()
                .enumerate()
                .filter_map(|(index, source)| Piece::new(index, source, source.bbox.y))
                .collect();
            let (probes, row) = pieces.split_at(4);
            let row: Vec<&Piece<'_>> = row.iter().collect();
            let spans = RowSpans::new(&row, 12.0);
            for piece in probes.iter().chain(row.iter().copied()) {
                assert_eq!(
                    spans.extent(piece),
                    walked(&row, piece, 12.0),
                    "case {case}, x0 {}",
                    piece.x0
                );
            }
        }
    }

    #[test]
    fn row_indexing_stops_at_the_page_budget() {
        let spans: Vec<TextSpan> = (0..8_000)
            .map(|index| TextSpan {
                text: "x".to_owned(),
                bbox: Rect::new(index as f32 * 9.0, 700.0 + index as f32 * 0.012, 5.0, 10.0),
                font_size: 10.0,
                ..TextSpan::default()
            })
            .collect();
        let pieces: Vec<Piece<'_>> = spans
            .iter()
            .enumerate()
            .filter_map(|(index, source)| Piece::new(index, source, source.bbox.y))
            .collect();
        let row: Vec<&Piece<'_>> = pieces.iter().collect();
        let surroundings = Surroundings::new(row.clone(), Vec::new());

        let (extents, steps) = steps_of(|| {
            row.iter()
                .map(|piece| surroundings.row_extent(piece))
                .collect::<Vec<_>>()
        });

        assert!(surroundings.rows.borrow().sorted <= MAX_SORTED_ROW_GLYPHS);
        assert!(steps <= MAX_SORTED_ROW_GLYPHS * 3 / 2, "{steps} steps");
        // Unbounded, every extent would be the whole row's.
        let alone = extents
            .iter()
            .zip(&row)
            .filter(|(extent, piece)| **extent == (piece.x0, piece.x1))
            .count();
        assert!(alone > 5_000, "{alone} pieces left unindexed");
    }

    #[test]
    fn the_row_cache_stays_within_its_bound_on_many_distinct_baselines() {
        let spans: Vec<TextSpan> = (0..1_000)
            .map(|index| TextSpan {
                text: "x".to_owned(),
                bbox: Rect::new(
                    (index * 37 % 1_000) as f32 * 9.0,
                    700.0 + index as f32 * 0.012,
                    5.0,
                    10.0,
                ),
                font_size: 10.0,
                ..TextSpan::default()
            })
            .collect();
        let pieces: Vec<Piece<'_>> = spans
            .iter()
            .enumerate()
            .filter_map(|(index, source)| Piece::new(index, source, source.bbox.y))
            .collect();
        let row: Vec<&Piece<'_>> = pieces.iter().collect();
        let surroundings = Surroundings::new(row.clone(), Vec::new());

        for piece in &row {
            let window: Vec<&Piece<'_>> = row
                .iter()
                .copied()
                .filter(|other| other.base >= piece.base - 6.0 && other.base <= piece.base + 6.0)
                .collect();
            assert_eq!(surroundings.row_extent(piece), walked(&window, piece, 12.0));
            let cache = surroundings.rows.borrow();
            let held: usize = cache.by_range.values().map(|spans| spans.x0.len()).sum();
            assert_eq!(held, cache.glyphs);
            assert!(held <= 4_000, "{held} glyphs held");
        }
    }
}

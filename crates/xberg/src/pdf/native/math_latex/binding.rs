//! Which row a script belongs to: the glyph it hangs on, and the rows it may stack with.

use super::glyphs::{is_operator, is_relation};
use super::{
    AXIS_OVERLAP_EM, BASE_REACH_EM, CLUSTER_GAP_EM, Class, FRACTION_OFFSET_EM, LIMIT_EM, Piece, ROW_GAP_EM,
    ROW_TOLERANCE_EM, SAME_ROW_EM, SCRIPT_REACH_EM, SCRIPT_SIZE_RATIO, STACK_EM, STACK_SHARE, STRUCTURE_OFFSET_EM,
    is_problem_label, prose_near, stacks_beside_label,
};

/// Horizontal reach, in ems, of a fraction's axis relation or operator from the rows stacked
/// around it.
const AXIS_REACH_EM: f32 = 2.0;
/// Horizontal reach, in ems, of the prose an inline fraction sits in from its stacked rows.
const PROSE_AXIS_REACH_EM: f32 = 1.0;

/// The full-size glyph whose right edge `piece` hugs as a raised or lowered script on its own
/// row, among the candidates (`by_base`) and prose, both sorted by baseline.
pub(super) fn scripted_base<'s, 'a>(
    piece: &Piece<'_>,
    by_base: &[&'s Piece<'a>],
    prose: &[&'s Piece<'a>],
    largest: f32,
) -> Option<&'s Piece<'a>> {
    let reach = largest.max(piece.size) * SAME_ROW_EM;
    let (low, high) = (piece.base - reach, piece.base + reach);
    let scripts = |base: &&&'s Piece<'a>| {
        let rise = (piece.base - base.base).abs();
        !base.is_blank()
            && piece.size <= base.size * SCRIPT_SIZE_RATIO
            && rise > base.size * STRUCTURE_OFFSET_EM
            && rise <= base.size * SAME_ROW_EM
            && piece.x0 >= base.x1 - base.size * BASE_REACH_EM
            && piece.x0 - base.x1 <= base.size * SCRIPT_REACH_EM
    };
    prose_near(by_base, low, high)
        .iter()
        .chain(prose_near(prose, low, high))
        .find(scripts)
        .copied()
}

/// Whether `a` and `b` are a numerator and its denominator: stacked past a fraction part's
/// reach of each other, sharing most of the narrower one's width, with a binary operator or
/// relation between their baselines beside them. A narrow denominator centred under a wide
/// numerator (`2` under `x + 1` in Gutenberg 36670 p. 133's `1. (x+1)/2 + ...`) stands too far
/// from the operators of its bar line to link to them, and was left out of the formula.
pub(super) fn stacked_across_operator(a: &Piece<'_>, b: &Piece<'_>, by_base: &[&Piece<'_>]) -> bool {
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
    prose_near(by_base, low.base + margin, high.base - margin)
        .iter()
        .any(|axis| {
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
/// fraction axis ([`RowBinding::reaches`]). A script on an extension-font glyph is bound to
/// no row: an integral's limits stack with the rest of their formula.
#[derive(Clone, Copy)]
pub(super) struct RowBinding {
    base: f32,
    size: f32,
    x0: f32,
    x1: f32,
}

impl RowBinding {
    pub(super) fn of<'s, 'a>(
        piece: &Piece<'_>,
        by_base: &[&'s Piece<'a>],
        prose: &[&'s Piece<'a>],
        largest: f32,
    ) -> Option<Self> {
        let base = scripted_base(piece, by_base, prose, largest)?;
        if base.extension {
            return None;
        }
        let mut root = base;
        while let Some(outer) = scripted_base(root, by_base, prose, largest) {
            root = outer;
        }
        let (x0, x1) = row_extent(root, by_base);
        Some(Self {
            base: root.base,
            size: root.size,
            x0,
            x1,
        })
    }

    /// Whether `other` is within this row's stacking reach, or on the far side of an axis the
    /// two rows share: a relation or binary operator between them and beside them, or the
    /// prose an inline fraction sits in. Such rows are a fraction's numerator and denominator,
    /// which TeX centres on that axis (`(10) y =` between `1` and `log_ϵ x`). Worked lines have
    /// no glyph between them, and an equation number centred between two lines of one
    /// equation is no axis.
    pub(super) fn reaches<'s, 'a>(
        &self,
        other: &Piece<'_>,
        by_base: &[&'s Piece<'a>],
        prose: &[&'s Piece<'a>],
    ) -> bool {
        if (other.base - self.base).abs() <= self.size * STACK_EM {
            return true;
        }
        let margin = self.size * FRACTION_OFFSET_EM;
        let (low, high) = (self.base.min(other.base) + margin, self.base.max(other.base) - margin);
        let (other_x0, other_x1) = row_extent(other, by_base);
        let (x0, x1) = (self.x0.min(other_x0), self.x1.max(other_x1));
        prose_near(by_base, low, high)
            .iter()
            .chain(prose_near(prose, low, high))
            .any(|axis| {
                if axis.is_blank() || axis.size < self.size * SCRIPT_SIZE_RATIO {
                    return false;
                }
                // A problem label level with the rows is the axis of the fraction they stack
                // into when they stand beside it; two lines of a display span a centred equation
                // number, and that number is no axis between them.
                if is_problem_label(axis.text) {
                    return stacks_beside_label(axis.x1, (self.x0, self.x1), (other_x0, other_x1));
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
            })
    }
}

/// The horizontal extent of the candidates on `piece`'s row, scripts included, that chain to
/// it within a row gap.
fn row_extent(piece: &Piece<'_>, by_base: &[&Piece<'_>]) -> (f32, f32) {
    let tolerance = piece.size * SAME_ROW_EM;
    let reach = piece.size * ROW_GAP_EM;
    let mut row: Vec<&Piece<'_>> = prose_near(by_base, piece.base - tolerance, piece.base + tolerance)
        .iter()
        .copied()
        .filter(|other| !other.is_blank())
        .collect();
    row.sort_by(|a, b| a.x0.total_cmp(&b.x0));
    let (mut x0, mut x1) = (piece.x0, piece.x1);
    for other in row.iter().filter(|other| other.x0 >= piece.x0) {
        if other.x0 - x1 > reach {
            break;
        }
        x1 = x1.max(other.x1);
    }
    for other in row.iter().rev().filter(|other| other.x0 < piece.x0) {
        if x0 - other.x1 > reach {
            break;
        }
        x0 = x0.min(other.x0);
    }
    (x0, x1)
}

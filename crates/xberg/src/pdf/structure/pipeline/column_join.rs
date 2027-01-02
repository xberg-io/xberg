use super::loose_entries::SAME_SIZE_TOLERANCE_PT;
use super::{INLINE_STYLE_BASELINE_TOLERANCE, SegmentData, heading_line_ran_out_of_room, looks_like_list_item};
use crate::pdf::structure::paragraphs::text_starts_lowercase;

/// How far above the foot of the left column, in font sizes of its last line, the right column's first
/// line must start for the two to be a column break. A side note, a diagram cell or an index column
/// beside the last line sits on that line's own row, level with it or a few points off; the next column
/// of running text starts above the foot of the one before it by the height of its text block. ~keep
const COLUMN_BREAK_MIN_RISE_FONT_SIZES: f32 = 1.0;

/// The most that two lines of one block may be apart, baseline to baseline, in font sizes: one row up,
/// with room for the leading of a loose line. ~keep
const BLOCK_MAX_LINE_PITCH_FONT_SIZES: f32 = 2.0;

/// How far two lines of one panel may start apart horizontally, in points, to read as one column. ~keep
const PANEL_LEFT_EDGE_TOLERANCE_PT: f32 = 2.0;

/// Fewest lines that make a stack a column rather than a single stray line. ~keep
const PANEL_MIN_LINES: usize = 2;

/// One printed line of the left column: the segments that share a baseline.
struct PrintedLine<'a> {
    first: &'a SegmentData,
    /// The segment of the line that reaches furthest right.
    last: &'a SegmentData,
}

/// The printed lines of `segments`, in order. A segment that shares the rotation and the baseline of the
/// line before it is part of that line. Empty segments take no part.
fn printed_lines<'a>(segments: impl Iterator<Item = &'a SegmentData>) -> Vec<PrintedLine<'a>> {
    let mut printed: Vec<PrintedLine<'a>> = Vec::new();
    for segment in segments.filter(|segment| !segment.text.trim().is_empty()) {
        if let Some(open) = printed.last_mut()
            && open.first.has_same_rotation(segment)
            && (open.first.upright_baseline() - segment.upright_baseline()).abs() <= INLINE_STYLE_BASELINE_TOLERANCE
        {
            if segment.upright_advance_extent().1 > open.last.upright_advance_extent().1 {
                open.last = segment;
            }
            continue;
        }
        printed.push(PrintedLine {
            first: segment,
            last: segment,
        });
    }
    printed
}

/// Whether `line`, the first line of the column to the right of the corridor, carries on the paragraph
/// that `prev`, the last line of the column to its left, leaves open. The caller has found that `prev`
/// does not end a sentence and `line` opens in lowercase. Three things must hold, or the paragraph does
/// not run on and the two columns stay apart (#4499):
///
/// - The left column's own text holds an uppercase letter. A prose sentence whose line does not open
///   in a capital still carries it inside the line; a panel of lowercase words carries none (#4493).
/// - `line` starts at least one font size of `prev` higher on the page than `prev`. A line level with
///   `prev`, or a few points off, is beside it: a side note, a cell of a diagram, an entry of an index.
/// - No wrapped line of the block that `prev` ends stopped short of the left column's edge. A wrapped
///   line of running text runs out of room before the next word; a list of words set in lines of its
///   own does not. A block of one line, a tail alone, has no wrapped line: the rise decides.
///
/// A `prev` with no letter or digit, a column of icon glyphs, tells neither: the join stands. ~keep
pub(super) fn carries_on_across_corridor(
    lines: &[SegmentData],
    prev: &SegmentData,
    line: &SegmentData,
    corridor_left: f32,
) -> bool {
    if !prev.text.chars().any(char::is_alphanumeric) {
        return true;
    }
    let left_column_has_capital = lines.iter().any(|segment| {
        !segment.text.trim().is_empty()
            && segment.has_same_rotation(prev)
            && segment.upright_advance_extent().1 <= corridor_left
            && segment.text.chars().any(char::is_uppercase)
    });
    if !left_column_has_capital {
        return false;
    }
    starts_above_the_foot_of(prev, line) && wrap_of_block(lines, prev, corridor_left) != BlockWrap::StoppedShort
}

/// Whether `line` starts far enough above `prev`, the foot of the left column, to be a column break.
fn starts_above_the_foot_of(prev: &SegmentData, line: &SegmentData) -> bool {
    line.upright_baseline() - prev.upright_baseline() >= COLUMN_BREAK_MIN_RISE_FONT_SIZES * prev.font_size
}

/// Whether `prev` ends a block whose wrapped lines all ran out of room against `edge`. A single line gives
/// no such sign: on a page with no corridor it may be a title or an entry set beside other text. ~keep
pub(super) fn ends_a_wrapped_block(lines: &[SegmentData], prev: &SegmentData, edge: f32) -> bool {
    wrap_of_block(lines, prev, edge) == BlockWrap::RanOutOfRoom
}

/// The right edge of the left panel when `prev` and `line` are consecutive lines of two aligned
/// columns across a gutter too wide for the page corridor (#4499), as on a word-list page without
/// a title whose short lines leave the gutter wider than the page heuristic accepts.
///
/// A transition from a stack on the left to a stack at `line`'s left edge on the right is a column
/// break whatever the gutter width, when `line` starts above the foot of the left stack by the rise of
/// [`carries_on_across_corridor`]. A `line` on the row of `prev`, or a few points off it, is the rest of
/// that row: the text after a script, the sign after a wide fraction, a cell of a form, a row read across the columns. Its edge is the
/// rightmost ink of the left stack, the same edge the page corridor gives a denser page. ~keep
pub(super) fn panel_corridor_left(lines: &[SegmentData], prev: &SegmentData, line: &SegmentData) -> Option<f32> {
    let (_, prev_right) = prev.upright_advance_extent();
    let (line_left, _) = line.upright_advance_extent();
    let min_gutter = super::PARAGRAPH_COLUMN_GUTTER_MIN_PTS;
    if !prev_right.is_finite() || !line_left.is_finite() || line_left - prev_right < min_gutter {
        return None;
    }
    if !starts_above_the_foot_of(prev, line) {
        return None;
    }
    let starts_at_line = |segment: &&SegmentData| {
        !segment.text.trim().is_empty()
            && segment.has_same_rotation(line)
            && (segment.upright_advance_extent().0 - line_left).abs() <= PANEL_LEFT_EDGE_TOLERANCE_PT
    };
    if lines.iter().filter(starts_at_line).count() < PANEL_MIN_LINES {
        return None;
    }
    let mut left_lines = 0usize;
    let mut edge = f32::NEG_INFINITY;
    for segment in lines {
        if segment.text.trim().is_empty() || !segment.has_same_rotation(prev) {
            continue;
        }
        let (_, right) = segment.upright_advance_extent();
        if right.is_finite() && right <= line_left - min_gutter {
            left_lines += 1;
            edge = edge.max(right);
        }
    }
    (left_lines >= PANEL_MIN_LINES && edge.is_finite()).then_some(edge)
}

/// Whether the column to the right of the corridor runs on under `prev`, past the line read back.
///
/// `prev` is the last line of a right-hand paragraph that the reading order interrupts: `line`, the next
/// line, is read back into the column to the left. The right-hand paragraph is unfinished only when a
/// line of it stands under both: a segment that starts right of the corridor, shares `prev`'s horizontal
/// extent, has its baseline under `prev`'s and `line`'s by more than the baseline tolerance, and lies
/// no more than two font sizes of `prev` under `prev`. On a page of one column, or of two columns whose
/// rows line up, the next line of the column of `prev` is level with `line` or two rows under `prev`.
/// While the line pitch is larger than the font size, no segment is in that window. Staggered columns,
/// where `line` is read between two lines of the right-hand column, put one there (#4499).
///
/// A `prev` with no letter or digit, such as the `=` of a formula, leaves no word open: nothing runs on. ~keep
pub(super) fn right_column_runs_on_under(
    lines: &[SegmentData],
    prev: &SegmentData,
    line: &SegmentData,
    corridor_right: f32,
) -> bool {
    if !prev.text.chars().any(char::is_alphanumeric) {
        return false;
    }
    let (prev_left, prev_right) = prev.upright_advance_extent();
    let floor = prev.upright_baseline() - BLOCK_MAX_LINE_PITCH_FONT_SIZES * prev.font_size;
    let ceiling = prev.upright_baseline().min(line.upright_baseline()) - INLINE_STYLE_BASELINE_TOLERANCE;
    lines.iter().any(|segment| {
        let (left, right) = segment.upright_advance_extent();
        let baseline = segment.upright_baseline();
        !segment.text.trim().is_empty()
            && segment.has_same_rotation(prev)
            && left >= corridor_right
            && left < prev_right
            && right > prev_left
            && baseline < ceiling
            && baseline >= floor
    })
}

/// What the wrapped lines of a block show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BlockWrap {
    /// The block has one line, so no line of it wraps.
    OneLine,
    /// Every wrapped line ran out of room, as running text does.
    RanOutOfRoom,
    /// A wrapped line stopped short, as an entry of a list does.
    StoppedShort,
}

/// Whether the wrapped lines of the block that `prev` ends ran out of room against `edge`.
///
/// The block is read from the lines of the left column, not from the paragraph the grouper has open:
/// lines of the other column that lie between two baselines of this one cut that paragraph into pieces.
/// Going up from the line of `prev`, a line belongs to the block while it shares `prev`'s horizontal
/// extent, is set at `prev`'s size, lies one row up, the line under it opens in lowercase, and no list
/// item starts on the line under it. A line under a heading opens with a capital, so a short heading
/// is not a wrapped line of the paragraph it heads. Each line of the block above `prev` is a wrapped
/// line. `prev`, the last line, is not tested: it ends the paragraph. ~keep
fn wrap_of_block(lines: &[SegmentData], prev: &SegmentData, edge: f32) -> BlockWrap {
    let left = printed_lines(
        lines
            .iter()
            .filter(|segment| segment.upright_advance_extent().1 <= edge),
    );
    let (prev_left, prev_right) = prev.upright_advance_extent();
    let shares_extent = |printed: &PrintedLine<'_>| {
        printed.first.upright_advance_extent().0 < prev_right && printed.last.upright_advance_extent().1 > prev_left
    };
    let Some(mut under) = left.iter().rposition(|printed| {
        (printed.first.upright_baseline() - prev.upright_baseline()).abs() <= INLINE_STYLE_BASELINE_TOLERANCE
            && shares_extent(printed)
    }) else {
        return BlockWrap::OneLine;
    };
    let mut wrap = BlockWrap::OneLine;
    while under > 0 {
        let (above, below) = (&left[under - 1], &left[under]);
        if !shares_extent(above) || !continues_block(above, below, prev) {
            return wrap;
        }
        if !heading_line_ran_out_of_room(above.last, below.first, edge) {
            return BlockWrap::StoppedShort;
        }
        wrap = BlockWrap::RanOutOfRoom;
        under -= 1;
    }
    wrap
}

/// Whether `above` and `below`, two lines of the left column, belong to one block of `prev`'s size: set
/// at that size, one row apart, `below` opening in lowercase, and no list item starting on `below`.
fn continues_block(above: &PrintedLine<'_>, below: &PrintedLine<'_>, prev: &SegmentData) -> bool {
    let pitch = above.first.upright_baseline() - below.first.upright_baseline();
    (above.last.font_size - prev.font_size).abs() < SAME_SIZE_TOLERANCE_PT
        && pitch > 0.0
        && pitch <= BLOCK_MAX_LINE_PITCH_FONT_SIZES * prev.font_size
        && text_starts_lowercase(&below.first.text)
        && !looks_like_list_item(&below.first.text)
}

//! XY-Cut recursive spatial partitioning for multi-column text layout.
//!
//! This module implements the XY-Cut algorithm per PDF Spec Section 9.4 for
//! recursive geometric analysis without semantic heuristics. Uses projection
//! profiles to detect column boundaries in complex layouts.
//!
//! Per ISO 32000-1:2008:
//! - Section 9.4: Text Objects and coordinates
//! - Section 14.7: Logical Structure (prefers structure tree when available)
//!
//! # Algorithm Overview
//!
//! 1. Compute horizontal projection (white space density across X)
//! 2. Find valleys (gaps) where density < threshold
//! 3. Split region at widest valley (vertical line)
//! 4. Recursively partition left and right sub-regions
//! 5. Alternate to vertical projection if no horizontal valleys found
//! 6. Base case: Sort spans top-to-bottom, left-to-right
//!
//! # Performance
//!
//! Typical newspaper page: ~100 spans, < 5ms processing time
//! Recursive depth: O(log n) for balanced columns

// TODO(xberg-io/xberg#1567): 4 cyclomatic-complexity and 13 size/complexity findings
// in this file, currently excluded via the quality-debt baseline in alef.toml. Splitting
// these needs compiler-in-the-loop verification, not a mechanical pass. Delete this
// note and the file's baseline entry together once it goes green. Help wanted.

use super::{ReadingOrderContext, ReadingOrderStrategy};
use crate::error::Result;
use crate::geometry::Rect;
use crate::layout::TextSpan;
use crate::layout::column_tail::{ColumnLine, closes_column_set, column_line_of};
use crate::pipeline::{OrderedTextSpan, ReadingOrderInfo};
use crate::text::region_reads_right_to_left;

/// Maximum density-array length for XY-cut projection profiles.
///
/// A normal PDF page is at most a few thousand points wide/tall. This limit of
/// 100 000 bins is generous (≈ 33× a 3000-point A0 page) while being small
/// enough to never cause an allocation problem. Spans whose bounding-box span
/// exceeds this limit are the result of a degenerate CTM; returning `None` from
/// the projection safely skips the split instead of attempting a multi-terabyte
/// allocation that would abort the process via `handle_alloc_error`.
const MAX_PROJECTION_SIZE: usize = 100_000;

/// Coarse classification of a region for the multi-column-prose
/// fix. Used to gate the tight-gutter cut: tight cuts are only accepted on
/// regions that *positively* identify as prose, so the same XY-cut recursion
/// no longer corrupts table cells (the lesson — see lines 73–101).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RegionKind {
    /// Tall stack of wide lines OR tall stack of half-column lines with
    /// substantial content per line. Safe to apply tight-gutter cuts.
    Prose,
    /// Short cells in a grid (mean characters per line < 8). Tight cuts
    /// here corrupt cell ordering — the canonical google_doc population
    /// table that reverted two earlier attempts is the prototype.
    Table,
    /// Anything else — too few lines, mixed shapes, decorative regions.
    /// Default to the behaviour (no tight cut).
    Mixed,
}

/// Contiguous run of bold-or-larger-font spans spanning ≥ 2 visual lines
/// that the XY-cut splitter must treat as an atomic block. Built by
/// `find_heading_runs` BEFORE recursive partitioning,
/// then substituted into the partition input as a single wide synthetic
/// span so cluster-detection / valley-finding can't drive a vertical
/// cut THROUGH a wrapped heading.
///
/// After partition completes, `expand_blocks` projects the synthetic
/// placeholder back into its constituent original spans, preserving
/// each span's per-glyph metadata for downstream consumers
/// (markdown converter heading-level inference, layout-preserving
/// DOCX export, etc.).
#[derive(Debug, Clone)]
struct HeadingRun {
    /// Indices into the original `&[TextSpan]` slice, in reading order
    /// (top-to-bottom, left-to-right within a line).
    span_indices: Vec<usize>,
    /// Union of the constituent spans' bboxes. Substituted for each
    /// individual bbox during partition so the heading appears as one
    /// wide bbox.
    combined_bbox: Rect,
}

/// Within a valley run `[start, end)` of a projection profile's density
/// array, choose the split OFFSET at the run's deepest (lowest-density)
/// point rather than its arithmetic midpoint (GH#1763).
///
/// A wide interior run classified "below threshold" is not uniformly
/// empty: `horizontal_projection_indexed` only excludes spans wider than
/// 55% of the region and spans with fewer than 2 non-whitespace
/// characters, so a full-width caption line or a single-char table-cell
/// row can still occupy bins inside the run with nonzero (but
/// sub-threshold) density. The run's arithmetic midpoint has no relation
/// to where that content sits, so it can land squarely inside a figure
/// caption even though a genuinely empty gutter exists elsewhere in the
/// same run.
///
/// Tie-break order, applied to the contiguous sub-runs that attain the
/// run's minimum density value:
///   1. Widest sub-run wins — a genuine open gutter is wide; an isolated
///      single-bin dip that happens to share the same minimum density
///      is not a gutter and should not win over a real one.
///   2. On a width tie, the sub-run whose center is nearest the WHOLE
///      run's arithmetic midpoint wins — keeps the choice deterministic
///      and, when nothing else distinguishes the candidates, close to
///      the pre-fix behavior.
///
/// When the run is uniformly at its minimum density throughout (the
/// common case: a real, empty column gutter with no stray content), the
/// single minimal sub-run IS the whole run, so this returns exactly the
/// old midpoint — the fix only changes behavior in the buggy case where
/// sub-threshold content is unevenly distributed inside the run. That
/// exactness is why centers are computed in f32 as `(lo + hi) / 2`:
/// an integer `lo + width / 2` truncates, which would shift the split
/// by half a unit on every odd-width run. That arithmetic is pinned by
/// `a_candidate_that_would_cut_a_span_is_rejected`, whose chosen gap has
/// odd width -- NOT by `uniform_run_split_is_unchanged_from_the_legacy_midpoint`,
/// which cannot reach it: a uniform run's midpoint is by definition at the
/// floor, so the guard below returns before any centre is computed. ~keep
/// Share of the projected region a below-threshold run must exceed before its midpoint is
/// treated as untrustworthy (GH#1763).
///
/// A real column gutter is narrow -- 15 to 80 pt on a region of roughly 500 pt, so 3% to 16%
/// -- and its midpoint is the gutter, which is why splitting there worked for years. The
/// GH#1763 page is the opposite case: its "valley" is 254 pt of a 523 pt region, 48.6%,
/// because the left column is a figure and a 7.2 pt caption that fall below the density
/// threshold almost everywhere. A run that wide is not a gutter at all, it is a sparse
/// region, and its arithmetic midpoint says nothing about where the columns divide.
///
/// 35% sits well above any plausible gutter and well below the reporting page. Relocating
/// regardless of run width was measured across 230 corpus documents and was not an
/// improvement: 23 documents changed and, by absolute dictionary-valid word count, more got
/// worse than better. ~keep
const SPARSE_VALLEY_REGION_SHARE: f32 = 0.35;

fn deepest_valley_point(density: &[f32], start: usize, end: usize, split_is_clear: &dyn Fn(f32) -> bool) -> f32 {
    debug_assert!(start < end && end <= density.len());
    if start >= end || end > density.len() {
        return (start + end) as f32 / 2.0;
    }
    let run_mid = (start + end) as f32 / 2.0;
    let min_density = density[start..end].iter().copied().fold(f32::INFINITY, f32::min);

    // A narrow run IS the gutter, and its midpoint is the right place to split; only a run
    // too wide to be a gutter has an untrustworthy midpoint. See SPARSE_VALLEY_REGION_SHARE. ~keep
    if ((end - start) as f32) <= density.len() as f32 * SPARSE_VALLEY_REGION_SHARE {
        return (start + end) as f32 / 2.0;
    }

    // Relocate ONLY when the midpoint actually lands on content -- the defect's own
    // precondition. If the midpoint already sits at the run's density floor, the split is
    // already falling through empty space and cutting nothing, so moving it to some wider
    // empty region elsewhere changes reading order for no benefit. Measured: without this
    // guard the fix altered 23 of 230 corpus documents and, counted by dictionary-valid
    // words, made 11 worse against 8 better -- the split was being relocated on pages that
    // had nothing wrong with them. A split line of odd width falls between two bins; either
    // one being at the floor is enough to leave it alone. ~keep
    let mid_low = run_mid.floor() as usize;
    let mid_high = (run_mid.ceil() as usize).min(end - 1);
    if density[mid_low] == min_density || density[mid_high] == min_density {
        return run_mid;
    }

    let mut candidates: Vec<(usize, f32)> = Vec::new();
    let mut i = start;
    while i < end {
        if density[i] != min_density {
            i += 1;
            continue;
        }
        let sub_start = i;
        while i < end && density[i] == min_density {
            i += 1;
        }
        candidates.push((i - sub_start, (sub_start + i) as f32 / 2.0));
    }

    candidates.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then_with(|| crate::utils::safe_float_cmp((left.1 - run_mid).abs(), (right.1 - run_mid).abs()))
    });

    // A zero in this profile does NOT mean no glyphs: `horizontal_projection_indexed`
    // deliberately omits spans wider than 55% of the region, spans of fewer than two
    // non-whitespace characters, and the part of every span beyond its estimated text core.
    // Seeking the deepest point therefore steers the split straight at the regions those
    // omissions create, which is the opposite of what a midpoint did by accident. Measured
    // without this check: 22 of 230 corpus documents changed and words came apart at
    // single-character spans -- "virgin" into "v" + "irgin", "test" into "t" + "est" --
    // because the split landed between two spans of one word. Candidates are therefore
    // checked against the real span extents, not the profile, and a run whose candidates all
    // cut something keeps the midpoint, which is exactly the pre-GH#1763 behaviour. ~keep
    for (_, center) in candidates {
        if split_is_clear(center) {
            return center;
        }
    }
    run_mid
}

/// Union of the bboxes of `spans[indices]`. Empty index list yields a
/// zero-sized rect at the origin (never built in practice — guarded by
/// the caller).
fn union_bboxes(spans: &[TextSpan], indices: &[usize]) -> Rect {
    let mut x_min = f32::MAX;
    let mut y_min = f32::MAX;
    let mut x_max = f32::MIN;
    let mut y_max = f32::MIN;
    for &i in indices {
        let b = spans[i].bbox;
        x_min = x_min.min(b.left());
        x_max = x_max.max(b.right());
        y_min = y_min.min(b.top());
        y_max = y_max.max(b.bottom());
    }
    if x_min == f32::MAX {
        return Rect::default();
    }
    Rect::from_points(x_min, y_min, x_max, y_max)
}

/// XY-Cut recursive spatial partitioning strategy.
///
/// Detects columns using projection profiles and white space analysis.
/// Suitable for newspapers, academic papers, and multi-column layouts.
pub struct XYCutStrategy {
    /// Minimum number of spans in a region before attempting split (default: 5).
    /// Prevents excessive recursion on small regions.
    pub min_spans_for_split: usize,

    /// Valley threshold as fraction of peak projection density (default: 0.3).
    /// Lower values detect narrower gutters, higher values only detect wide gaps.
    pub valley_threshold: f32,

    /// Minimum valley width in points (default: 15.0).
    /// Prevents detecting single-character gaps as column boundaries.
    pub min_valley_width: f32,

    /// Enable horizontal partitioning first, fallback to vertical (default: true).
    ///
    /// Per PDF Spec ISO 32000-1:2008 §14.8.4 (Logical Structure reading order),
    /// column detection is the primary purpose of XY-Cut — horizontal-first
    /// (vertical cut line) splits columns before rows, matching Western
    /// top-down-left-to-right reading order in multi-column documents.
    /// Callers with row-dominant layouts can override via
    /// `with_prefer_horizontal(false)`.
    pub prefer_horizontal: bool,
}

/// Cap on `partition_indexed` recursion depth. Real layouts nest only a few
/// splits deep; this bound only fires on the singleton-peel pathology (many
/// distinct-Y header/footer strips) where unbounded depth is O(n² log n). Set
/// high enough that no real document reaches it.
const MAX_PARTITION_DEPTH: u32 = 64;

// GH#1808: visual-line y-tolerance for the full-width-line peel and the whole-line
// partition assignment. Matches `find_heading_runs`'s own `same_line` tolerance rather than
// introducing a second answer to "are these two spans on the same line".
pub(super) const XYCUT_LINE_Y_TOLERANCE_PTS: f32 = 1.0;
// A line whose inked extent reaches this fraction of the region's own width is full-width
// furniture (a legend, a running header, a caption) rather than column content -- no real
// two-column body line's own width can reach here, since a column is bounded by the page
// margin AND the gutter (never much past ~48% of the region on a normal two-column split).
const FULL_WIDTH_LINE_FRACTION: f32 = 0.90;
// A single full-width line is an ordinary title or footer -- already handled by
// `is_single_column_region`'s bridge exclusion elsewhere -- and peeling it alone would cost
// a recursive call for no benefit. The population this fix targets starts at multi-line
// legends and table notes (GH#1808's own reproducer is 8 lines).
const MIN_PEELED_FULL_WIDTH_LINES: usize = 2;
// The gap, in ems of the line's own max font size, at which a line stops being "continuous"
// across a column cut. A row's two cells are separated by the gutter (several ems); a
// legend's own font runs abut at normal word/kern spacing.
const MAX_INTRA_LINE_GAP_EM: f32 = 1.0;
// A span at most this fraction of a line's font size is a script mark, and it may sit in the
// line's gap within this slack of the gap's edges.
const SCRIPT_FONT_RATIO: f32 = 0.8;
const SCRIPT_GAP_SLACK_PTS: f32 = 1.0;
// A script mark sits within one em of its base line: a superscript's top rises at most about that
// far above the baseline, and anything further off belongs to another line.
const SCRIPT_VERTICAL_TOLERANCE_EM: f32 = 1.0;
// What is left of the gap once the script is taken out is at most a word space or two.
const SCRIPT_GAP_REMAINDER_EM: f32 = 0.75;
// A run narrower than this many ems is a label, a marker or a cell rather than a prose line.
const LABEL_RUN_MAX_EM: f32 = 8.0;
const MIN_LABEL_VALUE_ROWS: usize = 3;
/// Rows of a numeric table, one after the other, that keep a column cut out of a region whose other rows are prose.
const MIN_NUMERIC_TABLE_RUN: usize = 6;
// Body lines starting left of a column cut, beside a strip of short runs, that make the strip the
// body's hanging margin rather than a column. One is a stray; two are the body's own left edge.
const MIN_MARGIN_BODY_LINES: usize = 2;
// GH#2110: a continuous line with at least this much ink on each side of a candidate column
// cut is prose running across the gutter, not column content. Matches the minimum column
// width a cut must leave on each side. ~keep
const MIN_STRADDLING_INK_PTS: f32 = 60.0;
// GH#3446: a column row's line on a side inks at least this fraction of that side's width; a
// shorter one is a heading or a cell of an author row, not body text running down a column.
const COLUMN_ROW_MIN_INK_FRACTION: f32 = 0.3;
// A side needs this many column rows before it is a column; a form's label rows and caption
// are fewer.
const MIN_COLUMN_ROWS: usize = 3;
// The shorter side's column rows span at least this fraction of the taller side's height.
const COLUMN_EXTENT_RATIO: f32 = 0.5;
// A line inking less than this many ems of its own font on a side is a raised dagger or
// footnote mark, not a line: a mark is about one em wide and a word at least two.
const MARK_MAX_INK_EM: f32 = 2.0;
// Lines join one row when their vertical extents overlap by this fraction of the shorter line:
// a raised mark overlaps its line, the next line of body text does not.
const ROW_OVERLAP_FRACTION: f32 = 0.5;
// A within-line gap at least this fraction of the line's widest gap is another cell boundary,
// not word spacing inside a column line.
const TABLE_ROW_GAP_RATIO: f32 = 0.5;
// Gaps beyond the widest that make a line a table row: three comparable gaps are four cells,
// more than the two column lines a narrow gutter separates.
const TABLE_ROW_MIN_EXTRA_GAPS: usize = 2;
// A side holding several column lines in one row (a body of more than two columns) fills at least
// this fraction of its share of the side with each line: table cells beside each other fill less.
const MULTI_COLUMN_LINE_MIN_FILL: f32 = 0.6;
// Two column lines on one baseline that the line grouping joined stand at least this many ems
// apart at the cut: a word space inside one line is about a third of an em.
const COLUMN_SEAM_MIN_GAP_EM: f32 = 0.8;
// A span at least this many ems of its own font tall holds several lines: a wrapped title that
// heading synthesis merged into one span. One line of text is about one em tall.
const MERGED_LINES_MIN_HEIGHT_EM: f32 = 1.8;

/// A list or reference label: `[12]`, `(3)`, `4.`, `b)`, or one letter, digit or symbol.
fn is_label_marker(text: &str) -> bool {
    let text = text.trim();
    let core = text
        .strip_prefix(['[', '('])
        .and_then(|rest| rest.strip_suffix([']', ')']))
        .or_else(|| text.strip_suffix(['.', ')']))
        .unwrap_or(text);
    let mut chars = core.chars();
    match (chars.next(), chars.next()) {
        (Some(only), None) => !only.is_whitespace(),
        _ => (1..=3).contains(&core.len()) && core.bytes().all(|byte| byte.is_ascii_digit()),
    }
}

/// A table's decimal data values, `9.35`, `.3683`, a misread `9, 39`, or a stack of them read
/// as one line (`9.35 9.36`): digits and decimal separators only, no two separators together.
fn is_decimal_value(text: &str) -> bool {
    let core: Vec<char> = text.chars().filter(|character| !character.is_whitespace()).collect();
    let separator = |character: char| matches!(character, '.' | ',');
    core.iter().any(|&character| separator(character))
        && core
            .iter()
            .all(|&character| character.is_ascii_digit() || separator(character))
        && core.last().is_some_and(char::is_ascii_digit)
        && !core.windows(2).any(|pair| separator(pair[0]) && separator(pair[1]))
}

/// A line of table data: most of its words carry a digit.
fn is_dense_numeric_line(text: &str) -> bool {
    let words: Vec<&str> = text.split_whitespace().collect();
    let numeric = words
        .iter()
        .filter(|word| word.chars().any(|character| character.is_ascii_digit()))
        .count();
    words.len() >= 2 && numeric * 2 > words.len()
}

/// A run of a display formula's operator: `lim`, a sum, product or integral sign.
fn is_formula_operator(text: &str) -> bool {
    text.split_whitespace().any(|word| {
        word.strip_prefix("lim")
            .is_some_and(|rest| !rest.starts_with(char::is_alphabetic))
    }) || text.chars().any(|character| matches!(character, '∑' | '∏' | '∫' | '∮'))
}

/// Whether the columns cut from `indices` read right to left, by the letters of those spans; the
/// page's letters decide for a region without any.
fn columns_read_right_to_left(all_spans: &[TextSpan], indices: &[usize]) -> bool {
    region_reads_right_to_left(
        indices.iter().map(|&index| all_spans[index].text.as_str()),
        all_spans.iter().map(|span| span.text.as_str()),
    )
}

/// `true` at each span index listed in `members`.
fn span_mask(len: usize, members: &[usize]) -> Vec<bool> {
    let mut mask = vec![false; len];
    for &i in members {
        mask[i] = true;
    }
    mask
}

/// The regions a split of one region yields, in reading order: `read_as_is` is a finished group,
/// `header` a header band to partition, then `parts`.
struct RegionSplit {
    /// Whether the parts of the split are still inside the header band the region belongs to.
    /// A column cut that emitted a running head hands it to both parts and, through them, to every
    /// region their row, peel and prose splits yield: limiting it to the two parts leaves the
    /// crossing table title below the head (fr-2026-08190-hcbs p15) to be read after the cells.
    parts_in_header: bool,
    read_as_is: Vec<usize>,
    header: Vec<usize>,
    parts: Vec<Vec<usize>>,
}

/// A column cut: the `header` rows above both columns, then the `left` and `right` columns.
struct ColumnCut {
    header: Vec<usize>,
    /// `header` is already in reading order, row by row; it is read as it stands, not cut again.
    header_in_rows: bool,
    /// `header` is the running head found by `leading_crossing_row_spans`, not a header band.
    header_is_leading_row: bool,
    left: Vec<usize>,
    right: Vec<usize>,
}

/// A visual row of lines: the lines overlapping one band of the page, with its vertical extent.
struct LineRow {
    lines: Vec<usize>,
    top: f32,
    bottom: f32,
}

/// Group `lines` (indices into `lines`) into rows, top row first. A line joins the row whose
/// first line it overlaps by half the shorter of the two: a raised mark overlaps its line's
/// height, adjacent lines of text do not.
fn rows_top_down(all_spans: &[TextSpan], lines: &[Vec<usize>]) -> Vec<LineRow> {
    let interval = |line: &[usize]| {
        let top = line
            .iter()
            .map(|&i| all_spans[i].bbox.y + all_spans[i].bbox.height.abs())
            .fold(f32::MIN, f32::max);
        let bottom = line.iter().map(|&i| all_spans[i].bbox.y).fold(f32::MAX, f32::min);
        (top, bottom)
    };
    let mut order: Vec<usize> = (0..lines.len()).collect();
    order.sort_by(|&a, &b| interval(&lines[b]).0.total_cmp(&interval(&lines[a]).0));
    let mut rows: Vec<LineRow> = Vec::new();
    for index in order {
        let (top, bottom) = interval(&lines[index]);
        if let Some(row) = rows.last_mut() {
            let overlap = row.top.min(top) - row.bottom.max(bottom);
            if overlap >= ROW_OVERLAP_FRACTION * (row.top - row.bottom).min(top - bottom) {
                row.lines.push(index);
                continue;
            }
        }
        rows.push(LineRow {
            lines: vec![index],
            top,
            bottom,
        });
    }
    rows
}

/// The ink of `line` on each side of `split_x`: the summed widths of its spans clipped to the side.
fn line_ink(all_spans: &[TextSpan], line: &[usize], split_x: f32) -> (f32, f32) {
    line.iter().fold((0.0f32, 0.0f32), |(left, right), &i| {
        let bbox = &all_spans[i].bbox;
        (
            left + (bbox.right().min(split_x) - bbox.left()).max(0.0),
            right + (bbox.right() - bbox.left().max(split_x)).max(0.0),
        )
    })
}

/// The left edge of each of `lines`, sorted.
fn sorted_line_lefts(all_spans: &[TextSpan], lines: &[Vec<usize>]) -> Vec<f32> {
    let mut lefts: Vec<f32> = lines
        .iter()
        .map(|line| line.iter().map(|&i| all_spans[i].bbox.left()).fold(f32::MAX, f32::min))
        .collect();
    lefts.sort_by(f32::total_cmp);
    lefts
}

/// Whether at least `MIN_COLUMN_ROWS` of the sorted `lefts` lie within one `font` em of `left`:
/// an edge column lines start at.
fn edge_recurs(lefts: &[f32], left: f32, font: f32) -> bool {
    let low = lefts.partition_point(|&x| x < left - font);
    let high = lefts.partition_point(|&x| x <= left + font);
    high - low >= MIN_COLUMN_ROWS
}

/// `line` as two pieces, one on each side of `split_x`, when a gap between its spans at least
/// `COLUMN_SEAM_MIN_GAP_EM` wide parts it into a piece inked mostly left of `split_x` and one inked
/// mostly right of it that starts at an edge other lines of the region (`lefts`, from
/// `sorted_line_lefts`) start at: two column lines on one baseline set closer than the line
/// grouping's gap, a column heading beside the next column's first line (fr-2026-08190-hcbs p15,
/// #3490). `None` for a line that is one run of ink across the gutter.
fn column_seam_pieces(
    all_spans: &[TextSpan],
    line: &[usize],
    split_x: f32,
    lefts: &[f32],
) -> Option<(Vec<usize>, Vec<usize>)> {
    let mut order = line.to_vec();
    order.sort_by(|&a, &b| all_spans[a].bbox.left().total_cmp(&all_spans[b].bbox.left()));
    let font = line.iter().map(|&i| all_spans[i].font_size).fold(0.0f32, f32::max);
    let mut run_right = f32::MIN;
    for at in 1..order.len() {
        run_right = run_right.max(all_spans[order[at - 1]].bbox.right());
        let start = all_spans[order[at]].bbox.left();
        if start - run_right < COLUMN_SEAM_MIN_GAP_EM * font || !edge_recurs(lefts, start, font) {
            continue;
        }
        let (left_piece, right_piece) = order.split_at(at);
        let (left_of_left, right_of_left) = line_ink(all_spans, left_piece, split_x);
        let (left_of_right, right_of_right) = line_ink(all_spans, right_piece, split_x);
        if left_of_left >= right_of_left.max(MIN_STRADDLING_INK_PTS)
            && right_of_right > left_of_right.max(MIN_STRADDLING_INK_PTS)
        {
            return Some((left_piece.to_vec(), right_piece.to_vec()));
        }
    }
    None
}

/// Group `indices` into visual lines: anchored (not chained) on `y`, top to bottom, and
/// further split on `x` wherever consecutive items are more than `MAX_INTRA_LINE_GAP_EM`
/// ems apart -- so two unrelated fragments that merely share a baseline (a header printed
/// once per column, at the same `y` but 50pt apart) are never treated as one line. A line
/// returned by this function is therefore a genuinely CONTINUOUS run of ink, which is what
/// both `peel_full_width_line_bands` and `partition_lines_at` need "line" to mean. ~keep
fn group_indices_into_lines(all_spans: &[TextSpan], indices: &[usize]) -> Vec<Vec<usize>> {
    group_lines(all_spans, indices, false)
}

/// `group_indices_into_lines`, optionally reading a gap that a script mark fills as part of the
/// line (`bridge_scripts`). Only the straddling-line guard asks for it: bridging everywhere moves
/// the line bands and column assignments of unrelated pages.
fn group_lines(all_spans: &[TextSpan], indices: &[usize], bridge_scripts: bool) -> Vec<Vec<usize>> {
    if let Some(lines) = source_stepped_prose_lines(all_spans, indices) {
        return lines;
    }
    let mut order: Vec<usize> = indices.to_vec();
    order.sort_by(|&a, &b| {
        all_spans[b]
            .reading_order_y()
            .total_cmp(&all_spans[a].reading_order_y())
            .then_with(|| all_spans[a].bbox.left().total_cmp(&all_spans[b].bbox.left()))
    });
    let mut y_buckets: Vec<Vec<usize>> = Vec::new();
    let mut anchor_y = f32::NAN;
    for index in order {
        let y = all_spans[index].reading_order_y();
        if y_buckets.is_empty() || (anchor_y - y).abs() > XYCUT_LINE_Y_TOLERANCE_PTS {
            anchor_y = y;
            y_buckets.push(Vec::new());
        }
        y_buckets.last_mut().expect("just pushed above").push(index);
    }
    let mut lines: Vec<Vec<usize>> = Vec::new();
    // Collected at the first wide gap: a region of table cells has a wide gap in every row
    // and no script-sized span at all, and scanning the region per gap was quadratic. ~keep
    let mut script_candidates: Option<Vec<usize>> = None;
    for mut bucket in y_buckets {
        // A bucket is in `y` order, and a right-column line set up to 1pt higher sorts before
        // the left column's line, so the gap test below needs `x` order. ~keep
        bucket.sort_by(|&a, &b| all_spans[a].bbox.left().total_cmp(&all_spans[b].bbox.left()));
        let mut run: Vec<usize> = Vec::new();
        // Measured from the run's rightmost edge, so a span nested inside a longer one
        // never opens a gap. ~keep
        let mut run_right = f32::MIN;
        for index in bucket {
            if let Some(&last) = run.last() {
                let gap = all_spans[index].bbox.left() - run_right;
                let max_font = all_spans[last].font_size.max(all_spans[index].font_size);
                if gap > max_font * MAX_INTRA_LINE_GAP_EM
                    && !(bridge_scripts
                        && script_fills_gap(
                            all_spans,
                            script_candidates.get_or_insert_with(|| script_sized_spans(all_spans, indices)),
                            (run_right, all_spans[index].bbox.left()),
                            all_spans[last].bbox.y,
                            max_font,
                        ))
                {
                    lines.push(std::mem::take(&mut run));
                    run_right = f32::MIN;
                }
            }
            run_right = run_right.max(all_spans[index].bbox.right());
            run.push(index);
        }
        if !run.is_empty() {
            lines.push(run);
        }
    }
    lines
}

/// The spans of `indices`, in order, small enough to be a script mark beside some line of the
/// region: `SCRIPT_FONT_RATIO` of its largest font at most. A line's font is never larger than
/// that, so every span `script_fills_gap` accepts for any line is among them. ~keep
fn script_sized_spans(all_spans: &[TextSpan], indices: &[usize]) -> Vec<usize> {
    let largest_font = indices
        .iter()
        .map(|&i| all_spans[i].font_size)
        .fold(f32::NEG_INFINITY, f32::max);
    indices
        .iter()
        .copied()
        .filter(|&i| {
            let font_size = all_spans[i].font_size;
            font_size > 0.0 && font_size <= largest_font * SCRIPT_FONT_RATIO
        })
        .collect()
}

/// Whether a script-sized span (a superscript or subscript, which sorts into a `y` bucket of
/// its own) sits in the horizontal `gap` beside a line at `baseline_y` set in `font_size`.
/// Without it the gap reads as a break in the line, because the script that fills it was
/// bucketed away: an inline equation's `e^{i theta}` then tears the sentence around it in
/// two, and a column cut can run through the middle of the paragraph. GH#2925. ~keep
fn script_fills_gap(
    all_spans: &[TextSpan],
    indices: &[usize],
    gap: (f32, f32),
    baseline_y: f32,
    font_size: f32,
) -> bool {
    indices.iter().any(|&i| {
        let span = &all_spans[i];
        span.font_size > 0.0
            && span.font_size <= font_size * SCRIPT_FONT_RATIO
            && (span.bbox.y - baseline_y).abs() <= font_size * SCRIPT_VERTICAL_TOLERANCE_EM
            && span.bbox.left() >= gap.0 - SCRIPT_GAP_SLACK_PTS
            && span.bbox.right() <= gap.1 + SCRIPT_GAP_SLACK_PTS
            && (gap.1 - gap.0) - span.bbox.width <= font_size * SCRIPT_GAP_REMAINDER_EM
    })
}

/// Whether a run's text is a table number: at least one digit, and otherwise only signs,
/// separators, a percent sign or the parentheses of a negative amount.
fn is_numeric_cell_run<'a>(texts: impl Iterator<Item = &'a str>) -> bool {
    let mut has_digit = false;
    for character in texts.flat_map(str::chars) {
        if character.is_ascii_digit() {
            has_digit = true;
        } else if !(character.is_whitespace()
            || matches!(character, '.' | ',' | '+' | '-' | '\u{2212}' | '%' | '(' | ')'))
        {
            return false;
        }
    }
    has_digit
}

const MIN_STEPPED_PROSE_LINES: usize = 4;
const MIN_PROSE_WORDS_PER_LINE: usize = 4;
const MAX_STEPPED_PROSE_SLOPE: f32 = 0.05;
const MAX_SOURCE_PROSE_COLUMNS: usize = 2;
const SOURCE_ROW_RESET_EM: f32 = 0.5;

/// Internal bridge for retaining certified native rows during structure projection.
#[doc(hidden)]
pub fn certified_stepped_prose_rows(spans: &[TextSpan]) -> Option<Vec<Vec<usize>>> {
    source_stepped_prose_lines(spans, &(0..spans.len()).collect::<Vec<_>>())
}

// Quantized y bands can split each stepped baseline into several pieces. Trust
// stream order only when every retained run certifies complete adjacent prose rows. ~keep
fn source_stepped_prose_lines(spans: &[TextSpan], indices: &[usize]) -> Option<Vec<Vec<usize>>> {
    let first = spans.get(*indices.first()?)?;
    if !indices
        .iter()
        .all(|&index| plain_stepped_prose_span(&spans[index], first))
    {
        return None;
    }
    let mut order = indices.to_vec();
    order.sort_by_key(|&index| spans[index].sequence);
    if order
        .windows(2)
        .any(|pair| spans[pair[0]].sequence == spans[pair[1]].sequence)
    {
        return None;
    }
    let mut lines: Vec<Vec<usize>> = Vec::new();
    for index in order {
        let continues = lines
            .last()
            .is_some_and(|line| prose_run_continues(&spans[line[0]], &spans[*line.last().unwrap()], &spans[index]));
        if !continues {
            lines.push(Vec::new());
        }
        lines.last_mut()?.push(index);
    }
    stepped_prose_lines_are_complete(spans, &lines).then_some(lines)
}

fn plain_stepped_prose_span(span: &TextSpan, first: &TextSpan) -> bool {
    same_stepped_prose_style(span, first)
        && span.rotation_degrees == 0.0
        && span.page_rotation_applied == 0
        && span.wmode == 0
        && !span.rtl_draw_logical
        && !span.mirrored
        && span.mcid.is_none()
        && span.mcid_scope == first.mcid_scope
        && !span.offset_semantic
        && !span.split_boundary_before
        && span.heading_level.is_none()
        && span.artifact_type.is_none()
        && plain_stepped_prose_geometry(span)
}

fn same_stepped_prose_style(span: &TextSpan, first: &TextSpan) -> bool {
    span.font_size.is_finite()
        && span.font_size > 0.0
        && span.font_size == first.font_size
        && span.font_name == first.font_name
        && span.font_weight == crate::layout::FontWeight::Normal
        && !span.is_italic
        && !span.is_monospace
        && span.color == first.color
        && span.text_rise == 0.0
        && span.char_spacing == 0.0
        && span.word_spacing == 0.0
        && span.horizontal_scaling == 100.0
}

fn plain_stepped_prose_geometry(span: &TextSpan) -> bool {
    span.bbox.x.is_finite()
        && span.bbox.y.is_finite()
        && span.bbox.width.is_finite()
        && span.bbox.width > 0.0
        && span.bbox.height.is_finite()
        && span.bbox.height > 0.0
        && !span.text.is_empty()
        && span
            .text
            .chars()
            .all(|character| character.is_ascii_alphabetic() || character == ' ')
}

fn prose_run_continues(first: &TextSpan, previous: &TextSpan, current: &TextSpan) -> bool {
    let dx = current.bbox.x - first.bbox.x;
    current.bbox.x > previous.bbox.x
        && dx > 0.0
        && (current.bbox.x - previous.bbox.right()).abs() <= first.font_size * MAX_INTRA_LINE_GAP_EM
        && (current.bbox.y - first.bbox.y).abs() <= MAX_STEPPED_PROSE_SLOPE * dx
}

fn stepped_prose_lines_are_complete(spans: &[TextSpan], lines: &[Vec<usize>]) -> bool {
    if lines.len() < MIN_STEPPED_PROSE_LINES {
        return false;
    }
    let first = &spans[lines[0][0]];
    let mut stepped = 0;
    let mut columns = 1;
    for (line_number, line) in lines.iter().enumerate() {
        let start = &spans[line[0]];
        let end = &spans[*line.last().unwrap()];
        if line.len() < 2
            || line
                .iter()
                .map(|&i| spans[i].text.split_whitespace().count())
                .sum::<usize>()
                < MIN_PROSE_WORDS_PER_LINE
        {
            return false;
        }
        stepped += usize::from((end.bbox.y - start.bbox.y).abs() > XYCUT_LINE_Y_TOLERANCE_PTS);
        if line_number > 0 {
            let previous = &spans[lines[line_number - 1][0]];
            if !prose_source_row_reset(first, previous, start, &mut columns) {
                return false;
            }
        }
    }
    stepped >= MIN_STEPPED_PROSE_LINES && columns <= MAX_SOURCE_PROSE_COLUMNS
}

fn prose_source_row_reset(first: &TextSpan, previous: &TextSpan, current: &TextSpan, columns: &mut usize) -> bool {
    let half_em = first.font_size * SOURCE_ROW_RESET_EM;
    if (current.bbox.x - previous.bbox.x).abs() < half_em {
        return previous.bbox.y - current.bbox.y > half_em;
    }
    if current.bbox.x > previous.bbox.x + first.font_size && (current.bbox.y - first.bbox.y).abs() < half_em {
        *columns += 1;
        return true;
    }
    false
}

impl Default for XYCutStrategy {
    fn default() -> Self {
        Self {
            min_spans_for_split: 5,
            valley_threshold: 0.3,
            // 15pt. A fix for multi-column prose interleaving was attempted
            // TWICE and REVERTED both times — the 70-PDF sweep caught data
            // corruption in the google_doc population table's digits
            // ("273.879.7501" -> "1273.879.750") each time:
            //
            //   Attempt 1 — lower min_valley_width 15 -> 12 so the tight
            //   ~12pt two-column gutter is detected. Also split the
            //   table's ~12pt inter-cell gaps -> reordered digits.
            //
            //   Attempt 2 — a structural find_two_column_prose_split
            //   (exactly-two recurring left-edge clusters, wide columns,
            //   clean gutter) tried before the single-column check. It
            //   never fired on the target page's WHOLE extent (three left-edge
            //   clusters: full-width intro/footer @60 + left @82 + right
            //   @312, because is_single_column blocks band separation
            //   first), yet it DID fire on a 2-column sub-region of the
            //   google_doc table and reordered cells.
            //
            // Root cause: the same XY-Cut machinery orders both
            // prose-columns and table-cells. Any sensitivity increase
            // that catches tight 2-column prose also splits
            // table cells and corrupts data. A correct fix needs a
            // real table-vs-prose classifier (column cells are short
            // values; prose columns are tall stacks of wide lines) AND
            // recursive band-separation of full-width header/footer rows
            // before column detection — a substantial XY-Cut redesign,
            // validated against the full CI corpus, not a local tweak. ~keep
            min_valley_width: Self::DEFAULT_MIN_VALLEY_WIDTH,
            prefer_horizontal: true,
        }
    }
}

impl XYCutStrategy {
    /// Narrowest empty corridor, in points, the default strategy cuts through. A gutter
    /// narrower than this is invisible to its projection-valley search, so a caller
    /// repairing the pages the cut misses can use it as the boundary of that population. ~keep
    pub const DEFAULT_MIN_VALLEY_WIDTH: f32 = 15.0;

    /// Create a new XY-Cut strategy with default parameters.
    pub fn new() -> Self {
        Self::default()
    }

    /// Create with custom valley threshold (0.0-1.0).
    pub fn with_valley_threshold(mut self, threshold: f32) -> Self {
        self.valley_threshold = threshold.clamp(0.0, 1.0);
        self
    }

    /// Create with custom minimum valley width.
    pub fn with_min_valley_width(mut self, width: f32) -> Self {
        self.min_valley_width = width.max(1.0);
        self
    }

    /// Enable or disable horizontal partitioning first preference.
    pub fn with_prefer_horizontal(mut self, prefer: bool) -> Self {
        self.prefer_horizontal = prefer;
        self
    }

    /// Core recursive partitioning algorithm.
    ///
    /// Public for use by MarkdownConverter's ColumnAware reading order mode.
    ///
    /// Runs a pre-pass that detects multi-line heading runs
    /// (bold or larger-than-body font, ≥ 2 wrapped lines with matching
    /// X-extent) and locks them as atomic blocks the recursive splitter
    /// cannot split. Without this, a wrapped heading whose tail lines
    /// Y-overlap with adjacent-column dense content (table caption, table
    /// row, image label) gets bucketed across columns: line 1 glued to the
    /// body paragraph, line 2..N orphaned into the wrong block — and the
    /// markdown converter then promotes the orphan tail to a phantom
    /// heading (`### …`) in the wrong location.
    ///
    /// `column_gutter` is the mid-X of the page's column gutter when the
    /// caller has detected one; it keeps the heading-run pre-pass from
    /// folding a heading that opens the other column into a wrapped
    /// heading's run (GH#1757). `None` leaves that fold unconditional.
    pub fn partition_region(&self, spans: &[TextSpan], column_gutter: Option<f32>) -> Vec<Vec<TextSpan>> {
        let heading_runs = self.find_heading_runs(spans, column_gutter);
        if heading_runs.is_empty() {
            // Hot path: no headings found, skip the synthesize/expand
            // pair entirely so the cost is bounded to one O(n log n) sort
            // inside find_heading_runs. ~keep
            let indices: Vec<usize> = (0..spans.len()).collect();
            let index_groups = self.partition_indexed(spans, &indices);
            return index_groups
                .into_iter()
                .map(|group| group.into_iter().map(|i| spans[i].clone()).collect())
                .collect();
        }

        let (synthetic, synthetic_origin) = self.synthesize_for_partition(spans, &heading_runs);
        let synth_indices: Vec<usize> = (0..synthetic.len()).collect();
        let synth_groups = self.partition_indexed(&synthetic, &synth_indices);

        self.expand_blocks(synth_groups, spans, &synthetic_origin)
    }

    /// Order `spans` for reading, consuming them. This is [`ReadingOrderStrategy::apply`]
    /// without the `Result`: the XY-cut cannot fail, so a caller that owns its spans can
    /// hand them over without keeping a copy for an error path. `column_gutter` is as for
    /// [`Self::partition_region`]. ~keep
    pub fn order_spans(&self, mut spans: Vec<TextSpan>, column_gutter: Option<f32>) -> Vec<OrderedTextSpan> {
        // The `bbox` of a turned run lies along its own baseline. Where it reaches over the gutter
        // from a run that stands in one column, the cuts need the area the run covers. Any other
        // turned run keeps its box: a narrow one opens cuts through the words around it. ~keep
        let mut turned_boxes: Vec<Option<Rect>> = vec![None; spans.len()];
        if let Some(gutter) = column_gutter {
            let crosses = |area: &Rect| area.left() < gutter && area.right() > gutter;
            for (span, turned_box) in spans.iter_mut().zip(&mut turned_boxes) {
                let painted = span.page_bbox();
                if crosses(&span.bbox) && !crosses(&painted) {
                    *turned_box = Some(std::mem::replace(&mut span.bbox, painted));
                }
            }
        }

        // Detects multi-line heading runs and partitions with each
        // wrapped heading standing as a single atomic block. The groups
        // are ORIGINAL-span indices either way, so the move-out below
        // works on the input Vec. ~keep
        let heading_runs = self.find_heading_runs(&spans, column_gutter);

        let index_groups: Vec<Vec<usize>> = if heading_runs.is_empty() {
            let indices: Vec<usize> = (0..spans.len()).collect();
            self.partition_indexed(&spans, &indices)
        } else {
            self.partition_with_heading_runs(&mut spans, &heading_runs)
        };

        // Build result — moves spans out by index (no extra clone) ~keep
        let mut ordered = Vec::with_capacity(spans.len());
        // Convert spans to indexable storage for O(1) moves ~keep
        let mut span_slots: Vec<Option<TextSpan>> = spans.into_iter().map(Some).collect();
        let mut order_index = 0usize;

        for (group_idx, group) in index_groups.iter().enumerate() {
            for &i in group {
                if let Some(mut span) = span_slots[i].take() {
                    if let Some(turned_box) = turned_boxes[i] {
                        span.bbox = turned_box;
                    }
                    ordered.push(
                        OrderedTextSpan::with_info(span, order_index, ReadingOrderInfo::xycut()).with_group(group_idx),
                    );
                    order_index += 1;
                }
            }
        }

        ordered
    }

    /// Detect contiguous bold/large-font runs that span ≥ 2 lines with
    /// matching X-extent (i.e. wrapped subsection headings).
    ///
    /// Per the fix-543 plan §A.2: two adjacent spans (in reading
    /// order) are considered to belong to the same heading run when
    /// ALL of the following hold:
    ///
    /// 1. Both are heading-like (bold, OR font_size > median × 1.15).
    /// 2. Same font_size (within 0.5 pt epsilon).
    /// 3. Same bold flag.
    /// 4. Next span's left edge is within `[prev.left, prev.left + 6pt]`
    ///    (wrapped heading lines often re-indent by up to ~6pt).
    /// 5. Next span sits ≤ 1.5 × line-height below the previous span
    ///    (a single-line gap; double-line gaps are paragraph breaks).
    ///
    /// `median_font_size` is computed across non-bold spans so heavy
    /// bold runs don't bias the body-size estimate upward.
    fn find_heading_runs(&self, spans: &[TextSpan], column_gutter: Option<f32>) -> Vec<HeadingRun> {
        if spans.len() < 2 {
            return Vec::new();
        }

        // Median body font size from NON-bold spans only. Bold spans
        // typically sit at heading sizes (bigger than body), so including
        // them biases the median high and we'd miss bold headings whose
        // size sits between body and the heavier weight tier. ~keep
        let mut non_bold_sizes: Vec<f32> = spans
            .iter()
            .filter(|s| !s.font_weight.is_bold())
            .map(|s| s.font_size)
            .filter(|&sz| sz > 0.0)
            .collect();
        let median_body = if non_bold_sizes.is_empty() {
            let mut sizes: Vec<f32> = spans.iter().map(|s| s.font_size).filter(|&sz| sz > 0.0).collect();
            if sizes.is_empty() {
                return Vec::new();
            }
            sizes.sort_by(|a, b| crate::utils::safe_float_cmp(*a, *b));
            sizes[sizes.len() / 2]
        } else {
            non_bold_sizes.sort_by(|a, b| crate::utils::safe_float_cmp(*a, *b));
            non_bold_sizes[non_bold_sizes.len() / 2]
        };
        let heading_size_floor = median_body * 1.15;

        let is_heading_like = |s: &TextSpan| -> bool { s.font_weight.is_bold() || s.font_size > heading_size_floor };

        // Sort indices by reading order (top of page first; Rect::top()
        // is the SMALLER Y of the normalized rect — see comment at
        // line ~885 — so larger Y = higher on page in PDF coords;
        // we want DESCENDING Y here). ~keep
        let mut order: Vec<usize> = (0..spans.len()).collect();
        crate::layout::column_tail::sort_by_exact_y_reading_order(
            &mut order,
            |&index| spans[index].reading_order_y(),
            |&index| spans[index].bbox.x,
            |&index| spans[index].wmode != 0,
            |&index| !spans[index].text.trim().is_empty(),
        );

        // Cluster reading-order-adjacent heading-like spans into runs.
        // The same line may carry multiple bold spans (one per Tj
        // segment); we collapse runs across lines, not within a line. ~keep
        let indent_tolerance = 6.0_f32;
        let font_eps = 0.5_f32;
        let mut runs: Vec<Vec<usize>> = Vec::new();
        let mut current: Vec<usize> = Vec::new();

        for &idx in &order {
            let span = &spans[idx];

            // A whitespace-only span carries no ink, so it must not break an
            // otherwise-continuous heading run. A `TJ` array's tab kern
            // (`[(3.)-1329.5(Title)] TJ`) turns into exactly such a span,
            // always `FontWeight::Normal` regardless of the surrounding
            // bold context (see `advance.rs`'s synthetic-space
            // construction) — so `is_heading_like` below would reject it
            // and sever the run at the marker/title boundary, splitting a
            // numbered heading's marker from its own title into two
            // separate (non-heading, single-span) fragments while the
            // wrapped continuation line still merges into one. The
            // narrower fragment's union bbox then no longer covers the
            // marker's column position, letting an unrelated span at the
            // marker's row/column slot in between during partitioning.
            // Skipping (not breaking, not joining) the whitespace span
            // keeps the run open across it, exactly as the same producer
            // setting the marker in a separate text object (no kern, no
            // synthetic space) already does. ~keep
            if span.text.chars().all(char::is_whitespace) {
                continue;
            }

            if !is_heading_like(span) {
                if !current.is_empty() {
                    runs.push(std::mem::take(&mut current));
                }
                continue;
            }

            if current.is_empty() {
                current.push(idx);
                continue;
            }

            let last_idx = *current.last().unwrap();
            let last = &spans[last_idx];

            let size_ok = (span.font_size - last.font_size).abs() <= font_eps;
            let bold_ok = span.font_weight.is_bold() == last.font_weight.is_bold();

            // Same-line: top within 1 pt of last's top — fold without
            // applying indent/leading checks (both spans belong to the
            // SAME wrapped-heading line, e.g. two bold Tj segments). ~keep
            let same_line = (span.reading_order_y() - last.reading_order_y()).abs() <= 1.0;

            // Rows are sorted by top across the WHOLE page, so a heading
            // opening the other column can sort between a wrapped heading's
            // two lines (GH#1757: 0.25 pt below line 1, 78.9 pt away across
            // the gutter). Skip it — neither fold it in nor let it close the
            // run — so the run stays open for the real continuation line,
            // which is the whole point of this pre-pass. Folding it in makes
            // it the run's last span and the continuation line then fails the
            // indent test against the WRONG column's x; letting it break the
            // run leaves two single-line candidates that the >= 2 distinct
            // lines filter below drops. This sits BEFORE the size/weight
            // tests because both failure modes cost the run: the issue's
            // 10 pt variant fails `size_ok` and breaks it instead.
            //
            // Inert unless the caller supplied a gutter, so every XY-cut
            // entry point on an output path must pass one — see
            // `PdfDocument::detect_column_gutter`. ~keep
            if same_line && Self::same_line_span_belongs_to_other_column(span, last, column_gutter) {
                continue;
            }

            if size_ok && bold_ok && same_line {
                current.push(idx);
                continue;
            }

            // Different line: enforce indent (4) + leading (5).
            // line_height = max of the two spans' bbox heights, plus a
            // floor of font_size to handle ascender-only / descender-only
            // glyphs with collapsed bboxes. ~keep
            let line_h = last
                .reading_order_height()
                .max(span.reading_order_height())
                .max(last.font_size)
                .max(1.0);
            let leading_tolerance = line_h * 1.5;

            // PDF coords: y grows up, so the wrapped line sits at a
            // SMALLER bbox.top than the previous line. The gap between
            // last's bottom and span's top should fit inside the leading
            // tolerance. ~keep
            let last_bottom = last.reading_order_y();
            // ~keep
            let span_top = span.reading_order_y();
            let vertical_gap = (last_bottom - span_top).abs();

            let indent_ok = span.bbox.left() >= last.bbox.left() - indent_tolerance
                && span.bbox.left() <= last.bbox.left() + indent_tolerance;
            let leading_ok = vertical_gap <= leading_tolerance;

            if size_ok && bold_ok && indent_ok && leading_ok {
                current.push(idx);
            } else {
                runs.push(std::mem::take(&mut current));
                current.push(idx);
            }
        }
        if !current.is_empty() {
            runs.push(current);
        }

        // A run becomes a HeadingRun only when it spans ≥ 2 distinct
        // lines. Single-line bold spans (inline emphasis, lone short
        // headings) don't need locking — XY-cut handles them correctly
        // already, and locking them would be a no-op for the splitter
        // but adds overhead. ~keep
        runs.into_iter()
            .filter_map(|span_indices| {
                if span_indices.len() < 2 {
                    return None;
                }
                let mut distinct_lines = std::collections::BTreeSet::new();
                for &i in &span_indices {
                    distinct_lines.insert(spans[i].reading_order_y().round() as i32);
                }
                if distinct_lines.len() < 2 {
                    return None;
                }
                // Parallel legend entries are independent rows even if the font marks every entry bold.
                if super::xycut_legend::is_paired_legend_run(
                    spans,
                    &order,
                    &span_indices,
                    column_gutter,
                    heading_size_floor,
                ) {
                    return None;
                }
                Some(HeadingRun {
                    combined_bbox: union_bboxes(spans, &span_indices),
                    span_indices,
                })
            })
            .collect()
    }

    /// Whether `span`, which shares a line with the current run's last span
    /// `last`, in fact belongs to a DIFFERENT column — in which case it is
    /// neither run material nor a reason to close the run.
    ///
    /// The answer is geometric and exact: the two spans are in different
    /// columns when one ends before the gutter and the other begins after it.
    /// A span that straddles the gutter (a full-width banner heading) is in
    /// neither column and is never separated from anything by this test.
    ///
    /// `None` — a caller with no gutter to give — answers `false`, so the
    /// fold is unconditional exactly as it was before GH#1757. A width-based
    /// stand-in was measured and rejected: on a page with no detected gutter
    /// the gaps it would have to reject are the same size as the gaps inside
    /// legitimate heading lines (median 82 pt, half at or above the 79 pt of
    /// GH#1757's own gutter, on one corpus document), so no threshold
    /// separates the two populations and every such page would change. ~keep
    fn same_line_span_belongs_to_other_column(span: &TextSpan, last: &TextSpan, column_gutter: Option<f32>) -> bool {
        let Some(gutter_x) = column_gutter else {
            return false;
        };
        let (left_box, right_box) = if span.bbox.left() <= last.bbox.left() {
            (span, last)
        } else {
            (last, span)
        };
        left_box.bbox.right() <= gutter_x && right_box.bbox.left() >= gutter_x
    }

    /// Build a synthetic span list where each detected `HeadingRun`
    /// collapses to ONE wide synthetic span carrying the union bbox.
    /// Non-heading spans pass through unchanged.
    ///
    /// Returns:
    /// - `synthetic`: the input to `partition_indexed`.
    /// - `synthetic_origin[k]`: indices of ORIGINAL spans backing
    ///   synthetic span `k`. Length 1 for pass-throughs, ≥ 2 for
    ///   heading-run placeholders. Used by `expand_blocks` to project
    ///   partition output back into original-span space.
    fn synthesize_for_partition(&self, spans: &[TextSpan], runs: &[HeadingRun]) -> (Vec<TextSpan>, Vec<Vec<usize>>) {
        let mut in_run: Vec<Option<usize>> = vec![None; spans.len()];
        for (r_idx, run) in runs.iter().enumerate() {
            for &i in &run.span_indices {
                in_run[i] = Some(r_idx);
            }
        }

        let mut synthetic: Vec<TextSpan> = Vec::with_capacity(spans.len());
        let mut origins: Vec<Vec<usize>> = Vec::with_capacity(spans.len());
        let mut emitted_run = vec![false; runs.len()];

        for (i, span) in spans.iter().enumerate() {
            match in_run[i] {
                None => {
                    synthetic.push(span.clone());
                    origins.push(vec![i]);
                }
                Some(r_idx) if !emitted_run[r_idx] => {
                    let run = &runs[r_idx];
                    let mut placeholder = span.clone();
                    placeholder.bbox = run.combined_bbox;
                    // Concatenate the run's text with single spaces so
                    // is_single_column_region's core-width estimate is
                    // proportional to the actual heading length, not the
                    // single first-line fragment. ~keep
                    let mut combined_text = String::new();
                    for (k, &si) in run.span_indices.iter().enumerate() {
                        if k > 0 {
                            combined_text.push(' ');
                        }
                        combined_text.push_str(&spans[si].text);
                    }
                    placeholder.text = combined_text;
                    synthetic.push(placeholder);
                    origins.push(run.span_indices.clone());
                    emitted_run[r_idx] = true;
                }
                Some(_) => {}
            }
        }

        (synthetic, origins)
    }

    /// Project partition groups from synthetic-span space back into
    /// original-span space, expanding each heading-run placeholder into
    /// its constituent original spans (in their original ordering).
    fn expand_blocks(
        &self,
        synth_groups: Vec<Vec<usize>>,
        original: &[TextSpan],
        synthetic_origin: &[Vec<usize>],
    ) -> Vec<Vec<TextSpan>> {
        synth_groups
            .into_iter()
            .map(|group| {
                let mut out = Vec::with_capacity(group.len());
                for synth_idx in group {
                    for &orig_idx in &synthetic_origin[synth_idx] {
                        out.push(original[orig_idx].clone());
                    }
                }
                out
            })
            .collect()
    }

    /// `partition_indexed` over `spans` with every heading run standing as one wide span,
    /// answered as groups of ORIGINAL indices: what partitioning `synthesize_for_partition`'s
    /// list and mapping the groups back through its origins gives, without cloning a span.
    /// A run's first span in slice order carries the run's union bbox and joined text while
    /// the partition runs, and the run's other spans are left out of the index list -- the
    /// partition reads spans only through that list, and never an index's own value. `spans`
    /// is as it was on return. ~keep
    fn partition_with_heading_runs(&self, spans: &mut [TextSpan], runs: &[HeadingRun]) -> Vec<Vec<usize>> {
        let mut in_run: Vec<Option<usize>> = vec![None; spans.len()];
        for (r_idx, run) in runs.iter().enumerate() {
            for &i in &run.span_indices {
                in_run[i] = Some(r_idx);
            }
        }

        let mut indices: Vec<usize> = Vec::with_capacity(spans.len());
        let mut placeholders: Vec<(usize, Rect, String)> = Vec::with_capacity(runs.len());
        let mut emitted_run = vec![false; runs.len()];
        for (i, run_of_span) in in_run.iter().enumerate() {
            match *run_of_span {
                None => indices.push(i),
                Some(r_idx) if !emitted_run[r_idx] => {
                    let run = &runs[r_idx];
                    let mut combined_text = String::new();
                    for (k, &si) in run.span_indices.iter().enumerate() {
                        if k > 0 {
                            combined_text.push(' ');
                        }
                        combined_text.push_str(&spans[si].text);
                    }
                    placeholders.push((i, run.combined_bbox, combined_text));
                    indices.push(i);
                    emitted_run[r_idx] = true;
                }
                Some(_) => {}
            }
        }

        for (i, bbox, text) in &mut placeholders {
            std::mem::swap(&mut spans[*i].bbox, bbox);
            std::mem::swap(&mut spans[*i].text, text);
        }
        let groups = self.partition_indexed(spans, &indices);
        for (i, bbox, text) in placeholders {
            spans[i].bbox = bbox;
            spans[i].text = text;
        }

        groups
            .into_iter()
            .map(|group| {
                let mut out = Vec::with_capacity(group.len());
                for i in group {
                    match in_run[i] {
                        Some(r_idx) => out.extend(runs[r_idx].span_indices.iter().copied()),
                        None => out.push(i),
                    }
                }
                out
            })
            .collect()
    }

    /// The lowest line of the region and the indices above it, when that line closes the column
    /// set split at `gutter_x` (`closes_column_set`, the rule the dense two-column repair applies
    /// too): the line is read after every column above it.
    fn split_column_set_tail(
        all_spans: &[TextSpan],
        indices: &[usize],
        gutter_x: f32,
    ) -> Option<(Vec<usize>, Vec<usize>)> {
        let lines = group_indices_into_lines(all_spans, indices);
        let (tail_line, rest) = lines.split_last()?;
        let tail = column_line_of(all_spans, tail_line, gutter_x)?;
        let above: Vec<ColumnLine> = rest
            .iter()
            .filter_map(|line| column_line_of(all_spans, line, gutter_x))
            .collect();
        closes_column_set(&above, &tail).then(|| (rest.concat(), tail_line.clone()))
    }

    /// Index-based recursive partitioning — returns groups of indices into the input span slice.
    ///
    /// Avoids cloning TextSpan at every recursive split level. Spans are only
    /// read through shared reference; indices are partitioned instead.
    fn partition_indexed(&self, all_spans: &[TextSpan], indices: &[usize]) -> Vec<Vec<usize>> {
        self.partition_indexed_depth(all_spans, indices, 0)
    }

    /// Depth-bounded recursive partition. `find_vertical_split_indexed` permits
    /// singleton peels, so without a cap a page with many distinct-Y
    /// header/footer strips can recurse O(n) deep (O(n² log n) work);
    /// `MAX_PARTITION_DEPTH` bounds it.
    fn partition_indexed_depth(&self, all_spans: &[TextSpan], indices: &[usize], depth: u32) -> Vec<Vec<usize>> {
        self.partition_indexed_in(all_spans, indices, depth, false)
    }

    /// `partition_indexed_depth` for a region that may lie inside a header band (`in_header`):
    /// the rows above both columns, whose own recursion reads a running head first.
    fn partition_indexed_in(
        &self,
        all_spans: &[TextSpan],
        indices: &[usize],
        depth: u32,
        in_header: bool,
    ) -> Vec<Vec<usize>> {
        if indices.is_empty() {
            return Vec::new();
        }

        // Base case: small region, don't split further via the recursive
        // partitioner. Below `min_spans_for_split`, the statistical
        // prose/table classifiers (`classify_region_kind`,
        // `detect_two_column_prose`, `detect_narrow_gutter_prose`) all have
        // their own internal minimum-span floors (6/8/24) far above this
        // one and unconditionally decline to classify — so a flat
        // "impose Y-then-X row-major order" was applied even to a genuine
        // sparse 2-column page (a 2-column, 2-row prose page —
        // 4 spans — read back row-major/interleaved instead of
        // column-major).
        //
        // A geometric gutter check alone can't distinguish "sparse 2-column
        // prose" from "a 2x2 row-major table" at this scale either — both
        // produce an identical clean-gutter signature, and the table-row
        // guard inside `find_horizontal_split_indexed` needs >=3 rows to
        // reach confidence, so it's a no-op at 2 rows. Rather than commit
        // to a (left, right) column grouping we can't justify being
        // correct, fall back to the page's own content-stream emission
        // order when a clean gutter exists at all (PDFium parity, per the
        // reporter's own cross-tool probe: PDFium performs no prose/table
        // decision here either, it just follows stream order). This
        // relies on the empirical tendency of table generators to emit
        // cells row-major and column-generators to emit column-major, in
        // the absence of any other geometric signal being decidable at
        // this scale. Falls back to the flat Y-then-X sort when no clean
        // gutter is found at all (ordinary short single-column snippets). ~keep
        if indices.len() < self.min_spans_for_split {
            if self.find_horizontal_split_indexed(all_spans, indices).is_some() {
                let mut stream_order: Vec<usize> = indices.to_vec();
                stream_order.sort_by_key(|&i| all_spans[i].sequence);
                return vec![stream_order];
            }
            return vec![self.sort_indices(all_spans, indices)];
        }

        if depth >= MAX_PARTITION_DEPTH {
            return vec![self.sort_indices(all_spans, indices)];
        }

        // Two-column-prose probe BEFORE the
        // single-column short-circuit. Tight gutters (~10-15pt) that
        // sit below `min_valley_width` defeat the standard projection-
        // valley detector, and the wide+dense heuristic inside
        // `is_single_column_region` mis-classifies the body as one
        // column because each line's bbox spans the narrow gutter.
        // The probe positively identifies the 2-column-prose shape
        // (gutter-radius left-edge clusters + ≥6 narrow lines +
        // classify_region_kind == Prose) and only fires when ALL of
        // those signals agree. Critically, the Prose gate prevents
        // the false positive that reverted earlier attempts on a
        // 2-column sub-region of the google_doc population table
        // (mean_chars < 8 → Table → bail).
        //
        // **Band-separation first**: when the probe would fire AND a
        // clean vertical band-separation (top header / body / bottom
        // footer) is available, peel the band off BEFORE the column
        // cut. Without this step, full-width header / footer rows
        // get absorbed into one of the two column halves and end up
        // mid-page in reading order — the failure mode on the
        // 1256-page French Bible where the chapter-header
        // band and page-number footer were full-width and span the
        // gutter. The signal for "band": a vertical split whose
        // smaller side has ≤ 25 % of the region's spans (a tight
        // band relative to the body it sits next to).
        // Two-column-prose detector based on line-start clustering.
        // When it fires, peel any wide Y-band first (title / authors
        // / abstract / footer often span the gutter) before the
        // column cut, so they don't get fragmented across columns.
        // Each peeled band is re-classified inside the recursive
        // call.
        //
        // Classify once and pass to both prose detectors below; each gated on
        // `classify_region_kind == Prose` and re-ran the same line clustering. ~keep
        let region_kind = self.classify_region_kind(all_spans, indices);
        let prose_gutter = self.detect_two_column_prose(all_spans, indices, region_kind);
        let mut narrow_gutter: Option<Option<f32>> = None;
        let column_gutter = prose_gutter
            .or_else(|| *narrow_gutter.insert(self.detect_narrow_gutter_prose(all_spans, indices, region_kind)));
        // A line set below both columns is read after both, as the dense two-column repair reads it:
        // a column cut would read it with the column it stands under, between the two halves. ~keep
        if let Some((above, tail)) =
            column_gutter.and_then(|gutter_x| Self::split_column_set_tail(all_spans, indices, gutter_x))
        {
            tracing::trace!(
                above = above.len(),
                tail = tail.len(),
                "line below the column set read last"
            );
            let mut result = self.partition_indexed_in(all_spans, &above, depth + 1, in_header);
            result.push(self.sort_indices(all_spans, &tail));
            return result;
        }
        if let Some(gutter_x) = prose_gutter {
            if let Some((above, below)) = self.find_vertical_split_indexed(all_spans, indices) {
                tracing::trace!(
                    above = above.len(),
                    below = below.len(),
                    "peeling Y-band before column cut"
                );
                let mut result = self.partition_indexed_in(all_spans, &above, depth + 1, in_header);
                result.extend(self.partition_indexed_in(all_spans, &below, depth + 1, in_header));
                return result;
            }
            let (left, right): (Vec<usize>, Vec<usize>) = indices
                .iter()
                .copied()
                .partition(|&i| all_spans[i].bbox.left() < gutter_x);
            // A right block wholly above the left block would be read last by this cut; the
            // rows are read top-down instead, as in `find_horizontal_split_indexed`. ~keep
            if !left.is_empty() && !right.is_empty() && !Self::right_side_sits_above_left_side(all_spans, &left, &right)
            {
                tracing::trace!(
                    gutter_x,
                    left = left.len(),
                    right = right.len(),
                    "two-column-prose detected"
                );
                return self.partition_prose_columns(all_spans, indices, left, right, depth, in_header);
            }
        }

        // Narrow-gutter prose detector — second pass for layouts
        // where the line-start cluster shape is masked by outlier
        // singletons (title / caption / equation rows scattering
        // extra clusters that block the primary detector). Cuts
        // directly at the gap-cluster centre WITHOUT peeling a
        // Y-band first: for these pages `find_vertical_split`
        // tends to fire on mid-body paragraph gaps and bisect
        // the body across the peel — both halves then lose
        // enough gutter signal that the column cut never reaches
        // them on recursion. ~keep
        if let Some(gutter_x) =
            narrow_gutter.unwrap_or_else(|| self.detect_narrow_gutter_prose(all_spans, indices, region_kind))
        {
            let (left, right): (Vec<usize>, Vec<usize>) = indices
                .iter()
                .copied()
                .partition(|&i| all_spans[i].bbox.left() < gutter_x);
            if !left.is_empty() && !right.is_empty() {
                tracing::trace!(
                    gutter_x,
                    left = left.len(),
                    right = right.len(),
                    "narrow-gutter prose detected"
                );
                return self.partition_prose_columns(all_spans, indices, left, right, depth, in_header);
            }
        }

        // Detect single-column body text up-front and skip all spatial
        // splits. Real body text has density dips (indented code, short
        // last-lines, paragraph breaks) that would otherwise trigger
        // spurious horizontal (column) or vertical (row) splits,
        // scrambling reading order. The subsequent sort-by-Y already
        // handles row order within a column. ~keep
        if self.is_single_column_region(all_spans, indices) {
            return vec![self.sort_indices(all_spans, indices)];
        }

        // GH#1808: a figure legend, a running header, or a table's own caption runs the
        // FULL width of the region. `find_horizontal_split_indexed` below assigns content
        // by inked width majority per LINE (GH#1808 fix), which already keeps a torn line
        // whole, but a full-width line still ends up entirely on one side of a column cut
        // that should not have run through it at all -- reading the legend as a body line
        // of whichever column it landed on, instead of as its own band before or after
        // both columns. Peeling such a run off as its own band first, rather than refusing
        // the column cut outright, is what keeps ordinary two-column prose (a full-width
        // title, an abstract header, a running header, a footer) from losing its column
        // split entirely: `partition_region` already does the same for Y-bands via
        // `find_vertical_split_indexed` peeling ahead of `detect_two_column_prose`, for the
        // same reason. ~keep
        // One line grouping per node: the peel and the column cut both read it. ~keep
        let lines = group_indices_into_lines(all_spans, indices);
        if let Some(bands) = self.peel_full_width_line_bands(all_spans, indices, &lines) {
            let mut result = Vec::new();
            for band in bands {
                result.extend(self.partition_indexed_in(all_spans, &band, depth + 1, in_header));
            }
            return result;
        }

        let split = |horizontal: bool| -> Option<RegionSplit> {
            if horizontal {
                let cut = self.find_column_cut(all_spans, indices, Some(&lines), in_header)?;
                // A header band is its own region, read before the columns it crosses; one
                // already in row order is read as it stands. ~keep
                let (read_as_is, header) = if cut.header_in_rows {
                    (cut.header, Vec::new())
                } else {
                    (Vec::new(), cut.header)
                };
                Some(RegionSplit {
                    parts_in_header: in_header && cut.header_is_leading_row,
                    read_as_is,
                    header,
                    parts: if columns_read_right_to_left(all_spans, indices) {
                        vec![cut.right, cut.left]
                    } else {
                        vec![cut.left, cut.right]
                    },
                })
            } else {
                self.find_vertical_split_indexed(all_spans, indices)
                    .map(|(top, bottom)| RegionSplit {
                        parts_in_header: in_header,
                        read_as_is: Vec::new(),
                        header: Vec::new(),
                        parts: vec![top, bottom],
                    })
            }
        };

        for horizontal in [self.prefer_horizontal, !self.prefer_horizontal] {
            if let Some(RegionSplit {
                parts_in_header,
                read_as_is,
                header,
                parts,
            }) = split(horizontal)
            {
                let mut result = Vec::new();
                if !read_as_is.is_empty() {
                    result.push(read_as_is);
                }
                result.extend(self.partition_indexed_in(all_spans, &header, depth + 1, true));
                for part in parts.iter().filter(|part| !part.is_empty()) {
                    result.extend(self.partition_indexed_in(all_spans, part, depth + 1, parts_in_header));
                }
                return result;
            }
        }

        vec![self.sort_indices(all_spans, indices)]
    }

    /// The `left` and `right` columns of a prose cut, each partitioned in turn. A wrapped title
    /// merged into one tall span above both, which the cut's left-edge test sends to the right, is
    /// read first instead (#3489).
    fn partition_prose_columns(
        &self,
        all_spans: &[TextSpan],
        indices: &[usize],
        mut left: Vec<usize>,
        mut right: Vec<usize>,
        depth: u32,
        in_header: bool,
    ) -> Vec<Vec<usize>> {
        let mut result = Vec::new();
        let title = Self::merged_title_over_columns(all_spans, indices, &left, &right);
        if !title.is_empty() {
            let in_title = span_mask(all_spans.len(), &title);
            left.retain(|&i| !in_title[i]);
            right.retain(|&i| !in_title[i]);
            result.push(title);
        }
        if columns_read_right_to_left(all_spans, indices) {
            std::mem::swap(&mut left, &mut right);
        }
        result.extend(self.partition_indexed_in(all_spans, &left, depth + 1, in_header));
        result.extend(self.partition_indexed_in(all_spans, &right, depth + 1, in_header));
        result
    }

    /// The spans of the top row of `indices`, left to right, when it holds a span
    /// `MERGED_LINES_MIN_HEIGHT_EM` ems tall that runs from left of the `right` column's first
    /// edge to right of the `left` column's last edge and the row lies in `right`: a wrapped
    /// title merged into one span above both columns. Empty otherwise.
    fn merged_title_over_columns(
        all_spans: &[TextSpan],
        indices: &[usize],
        left: &[usize],
        right: &[usize],
    ) -> Vec<usize> {
        let lines = group_lines(all_spans, indices, true);
        let rows = rows_top_down(all_spans, &lines);
        let [top, _, ..] = rows.as_slice() else {
            return Vec::new();
        };
        let mut row: Vec<usize> = top.lines.iter().flat_map(|&line| lines[line].iter().copied()).collect();
        let on_right = span_mask(all_spans.len(), right);
        if !row.iter().all(|&i| on_right[i]) {
            return Vec::new();
        }
        // The column extents come from the column spans below the title, span by span: rows set a
        // tight gutter apart join into lines as wide as the region, and a span of the left column
        // that runs on into the right one (a full-width footer or rule line) is no column edge.
        // The right column starts where its lines do, at a line's first span or after a seam-wide
        // gap: the prose cut splits at the midpoint of the line starts, so the later piece of a
        // left-column line can fall on its right. ~keep
        let in_row = span_mask(all_spans.len(), &row);
        let mut starts_line = vec![false; all_spans.len()];
        for line in &lines {
            let mut order = line.clone();
            order.sort_by(|&a, &b| all_spans[a].bbox.left().total_cmp(&all_spans[b].bbox.left()));
            let mut run_right = f32::MIN;
            for &i in &order {
                let span = &all_spans[i];
                starts_line[i] = span.bbox.left() - run_right >= COLUMN_SEAM_MIN_GAP_EM * span.font_size;
                run_right = run_right.max(span.bbox.right());
            }
        }
        let right_start = right
            .iter()
            .filter(|&&i| !in_row[i] && starts_line[i])
            .map(|&i| all_spans[i].bbox.left())
            .fold(f32::MAX, f32::min);
        let left_end = left
            .iter()
            .map(|&i| all_spans[i].bbox.right())
            .filter(|&end| end <= right_start)
            .fold(f32::MIN, f32::max);
        let spans_both = row.iter().any(|&i| {
            let span = &all_spans[i];
            span.bbox.height.abs() >= MERGED_LINES_MIN_HEIGHT_EM * span.font_size
                && span.bbox.left() < right_start
                && span.bbox.right() > left_end
        });
        if !spans_both || left_end == f32::MIN || right_start == f32::MAX {
            return Vec::new();
        }
        row.sort_by(|&a, &b| all_spans[a].bbox.left().total_cmp(&all_spans[b].bbox.left()));
        row
    }

    /// Classifier verdict for a region — used to gate the tight-gutter
    /// column-split path so the same XY-cut recursion no longer
    /// corrupts table cells (the lesson).
    ///
    /// See the inline post-mortem at lines 73–101: two prior attempts at
    /// the multi-column-prose fix were reverted by the 70-PDF sweep when
    /// they accidentally fired on a 2-column sub-region of a real table
    /// and reordered digits. The fix has to *positively identify prose*
    /// before allowing the tight cut — not merely *fail to identify
    /// table*. This classifier is that positive identification.
    fn classify_region_kind(&self, all_spans: &[TextSpan], indices: &[usize]) -> RegionKind {
        if indices.len() < 6 {
            return RegionKind::Mixed;
        }

        let mut x_min = f32::MAX;
        let mut x_max = f32::MIN;
        for &i in indices {
            x_min = x_min.min(all_spans[i].bbox.left());
            x_max = x_max.max(all_spans[i].bbox.right());
        }
        let region_width = x_max - x_min;
        if region_width <= 10.0 {
            return RegionKind::Mixed;
        }

        let mut lines: std::collections::BTreeMap<i32, (f32, f32, usize)> = std::collections::BTreeMap::new();
        for &i in indices {
            let s = &all_spans[i];
            let y_key = s.bbox.top().round() as i32;
            let nonws_chars = s.text.chars().filter(|c| !c.is_whitespace()).count();
            let entry = lines.entry(y_key).or_insert((f32::MAX, f32::MIN, 0));
            entry.0 = entry.0.min(s.bbox.left());
            entry.1 = entry.1.max(s.bbox.right());
            entry.2 += nonws_chars;
        }

        let line_count = lines.len();
        if line_count < 6 {
            // Too few lines to be a substantial prose body. Headings,
            // captions, single paragraphs all land here — leave them to
            // the default XY-cut behaviour. ~keep
            return RegionKind::Mixed;
        }

        // Per-line statistics: average char count and the count of
        // "narrow" lines whose extent < 0.6 × region_width (a column-half
        // line) and "wide" lines whose extent ≥ 0.6 × region_width (a
        // body-text or table-row line). Table cells are narrow; tables
        // have many such narrow lines but with very short content. ~keep
        let mut total_chars = 0usize;
        let mut narrow_lines = 0usize;
        let mut wide_lines = 0usize;
        for (left, right, chars) in lines.values() {
            total_chars += chars;
            let extent = (*right - *left).max(0.0);
            if extent < region_width * 0.6 {
                narrow_lines += 1;
            } else {
                wide_lines += 1;
            }
        }
        let mean_chars = total_chars as f32 / line_count as f32;

        // PROSE: tall stack of wide lines OR tall stack of half-column
        // lines with substantial content per line.
        //   - mean_chars > 20: real prose, not table cells
        //   - line_count ≥ 6: substantial column
        //   - either:
        //     * majority of lines are wide (single-column body), OR
        //     * majority of lines are narrow with mean_chars > 20
        //       (two half-column lines with prose content) ~keep
        let mostly_wide = wide_lines * 2 > line_count;
        let mostly_narrow = narrow_lines * 2 > line_count;
        if mean_chars > 20.0 && (mostly_wide || mostly_narrow) {
            return RegionKind::Prose;
        }

        // SHORT-LINE PROSE (short-verse two-column bodies): the
        // `mean_chars > 20` guard above deliberately rejected short-verse
        // two-column bodies (Bible / lexicon editions — a verse fragment
        // per column-line is often < 20 non-whitespace chars) along with
        // short-cell tables. The guard was doing two jobs at once. Here we
        // re-admit ONLY the short-line case that carries a *strong central
        // gutter corridor* a short-cell table cannot fake: a single
        // persistent vertical gutter near the region centre, present on a
        // high fraction of lines, with balanced left/right char mass and
        // ≤ 2 left-edge clusters. A label+data table fails this on
        // concentration/coverage (its gaps scatter across cell
        // boundaries), centre (the dominant gap sits off-centre),
        // char-balance (the label column is tiny), or left-edge clusters
        // (≥ 3 columns). The long-line accept path above is byte-unchanged. ~keep
        if mean_chars <= 20.0 && self.short_line_central_corridor_prose(all_spans, indices, x_min, region_width) {
            return RegionKind::Prose;
        }

        // TABLE: lots of narrow lines, short content per line (mean_chars
        // < 8). The google_doc population table —
        // the canonical regression that reverted attempts 1 & 2 — sits
        // squarely here (digit-only cells, ≤ 7 chars each). ~keep
        if mean_chars < 8.0 {
            return RegionKind::Table;
        }

        // Anything in between (e.g. captions with headings, mixed
        // figure-and-text bands) → don't risk the tight cut. ~keep
        RegionKind::Mixed
    }

    /// Short-line two-column-prose admission.
    ///
    /// Called from `classify_region_kind` ONLY for the short-line case
    /// (`mean_chars <= 20`) that the long-line prose guard rejects. A
    /// short-verse two-column body (verse-per-line bibles/lexicons) has
    /// short lines yet a strong, table-independent central gutter; a
    /// short-cell numeric table has short lines and NO such corridor.
    ///
    /// Returns `true` only when ALL of the following hold — each one a
    /// length-independent discriminator a short-cell label+data table
    /// cannot satisfy:
    ///   - a single persistent vertical gutter exists: per-line largest
    ///     within-line gap clusters at one X (10 pt radius) covering
    ///     **≥ 70 %** of gap-bearing lines (concentration) and present on
    ///     **≥ 60 %** of all lines (coverage) — a table's dominant gap
    ///     scatters across cell boundaries and appears on a minority of
    ///     rows;
    ///   - that gutter sits near the region centre: offset ∈
    ///     **[0.30, 0.70]·region_width** — a label+data table's dominant
    ///     gap sits off-centre;
    ///   - **left/right char balance:** non-whitespace char mass on each
    ///     side of the gutter is **≥ 35 %** of the total — a label column
    ///     is lopsided (one side is tiny numeric labels);
    ///   - **≤ 2 left-edge clusters** left of the gutter (30 pt radius) —
    ///     a real two-column body starts each column at one X; an
    ///     N-column table has ≥ 3 left-edge clusters (the fix-534
    ///     `left_edge_clusters >= 3 → Mixed` rule).
    fn short_line_central_corridor_prose(
        &self,
        all_spans: &[TextSpan],
        indices: &[usize],
        x_min: f32,
        region_width: f32,
    ) -> bool {
        if region_width <= 0.0 {
            return false;
        }

        // Re-cluster spans into lines, keeping PER-SPAN (left, right, chars)
        // so we can find the within-line gutter gap and split char mass. ~keep
        let mut lines: std::collections::BTreeMap<i32, Vec<(f32, f32, usize)>> = std::collections::BTreeMap::new();
        for &i in indices {
            let s = &all_spans[i];
            let y_key = s.bbox.top().round() as i32;
            let nonws = s.text.chars().filter(|c| !c.is_whitespace()).count();
            lines
                .entry(y_key)
                .or_default()
                .push((s.bbox.left(), s.bbox.right(), nonws));
        }
        let total_lines = lines.len();
        if total_lines == 0 {
            return false;
        }

        // Per-line: largest within-line gap and its midpoint X. A gap of
        // ≥ 6 pt suppresses ordinary 2–5 pt word spacing. ~keep
        const MIN_GAP_PT: f32 = 6.0;
        let mut gap_positions: Vec<f32> = Vec::new();
        for line_spans in lines.values() {
            if line_spans.len() < 2 {
                continue;
            }
            let mut sorted = line_spans.clone();
            sorted.sort_by(|a, b| crate::utils::safe_float_cmp(a.0, b.0));
            let mut largest_gap = 0.0_f32;
            let mut largest_mid = 0.0_f32;
            for w in sorted.windows(2) {
                let gap = w[1].0 - w[0].1;
                if gap > largest_gap {
                    largest_gap = gap;
                    largest_mid = (w[0].1 + w[1].0) * 0.5;
                }
            }
            if largest_gap >= MIN_GAP_PT {
                gap_positions.push(largest_mid);
            }
        }
        if gap_positions.is_empty() {
            return false;
        }

        const CLUSTER_RADIUS_PT: f32 = 10.0;
        let mut sorted_gaps = gap_positions.clone();
        sorted_gaps.sort_by(|a, b| crate::utils::safe_float_cmp(*a, *b));
        let mut best_size = 0usize;
        let mut best_center = 0.0_f32;
        for &pivot in &sorted_gaps {
            let lo = pivot - CLUSTER_RADIUS_PT;
            let hi = pivot + CLUSTER_RADIUS_PT;
            let mut count = 0usize;
            let mut sum = 0.0_f32;
            for &g in &sorted_gaps {
                if g >= lo && g <= hi {
                    count += 1;
                    sum += g;
                }
            }
            if count > best_size {
                best_size = count;
                best_center = sum / count as f32;
            }
        }
        if best_size == 0 {
            return false;
        }

        // Concentration ≥ 70 % of gap-bearing lines at one X. ~keep
        if best_size * 10 < gap_positions.len() * 7 {
            return false;
        }
        // Coverage ≥ 60 % of ALL lines carry the corridor. ~keep
        if best_size * 10 < total_lines * 6 {
            return false;
        }
        let gutter_offset = best_center - x_min;
        if gutter_offset < region_width * 0.30 || gutter_offset > region_width * 0.70 {
            return false;
        }

        // Left/right non-whitespace char balance about the corridor:
        // each side ≥ 35 % of total. A label-column table is lopsided. ~keep
        let mut left_chars = 0usize;
        let mut right_chars = 0usize;
        for line_spans in lines.values() {
            for &(l, r, chars) in line_spans {
                let mid = (l + r) * 0.5;
                if mid < best_center {
                    left_chars += chars;
                } else {
                    right_chars += chars;
                }
            }
        }
        let total_chars = left_chars + right_chars;
        if total_chars == 0 {
            return false;
        }
        if (left_chars as f32) < total_chars as f32 * 0.35 || (right_chars as f32) < total_chars as f32 * 0.35 {
            return false;
        }

        // ≤ 2 left-edge clusters left of the corridor (30 pt radius). A
        // real two-column body starts its left column at one X (one
        // cluster, maybe two counting a paragraph indent); an N-column
        // table left of the corridor has several cell-start X's → ≥ 3
        // clusters. Cluster EVERY span left-edge that lies left of the
        // corridor (not just each line's minimum) so multi-column cell
        // starts are not collapsed into one cluster. ~keep
        const LEFT_CLUSTER_RADIUS_PT: f32 = 30.0;
        let mut clusters: Vec<(f32, usize)> = Vec::new();
        for line_spans in lines.values() {
            for &(l, _, _) in line_spans {
                if l >= best_center {
                    continue;
                }
                if let Some(c) = clusters
                    .iter_mut()
                    .find(|(c, _)| (*c - l).abs() <= LEFT_CLUSTER_RADIUS_PT)
                {
                    let count = c.1 as f32;
                    c.0 = (c.0 * count + l) / (count + 1.0);
                    c.1 += 1;
                } else {
                    clusters.push((l, 1));
                }
            }
        }
        // Drop singleton/noise clusters (< 2 lines) before counting, so a
        // lone outlier left-edge doesn't inflate the count. ~keep
        let dominant_left_clusters = clusters.iter().filter(|(_, n)| *n >= 2).count();
        dominant_left_clusters < 3
    }

    /// Two-column-prose probe — does this region look like two
    /// side-by-side columns of prose with a tight gutter (~10-15pt)?
    ///
    /// Called from `is_single_column_region` when the wide+dense
    /// heuristic would otherwise short-circuit the region as
    /// single-column. Distinguishing signal: most lines fit inside
    /// **one** half of the region width (column-half lines), and the
    /// left edges cluster into exactly **two** groups separated by
    /// approximately half the region width.
    ///
    /// Gated on `classify_region_kind == Prose` so the same machinery
    /// doesn't fire on a 2-column sub-region of a table (an earlier
    /// failure mode).
    ///
    /// Returns `Some(gutter_x)` when a 2-column prose layout is
    /// detected — the caller treats that as a non-single-column verdict
    /// and lets `find_horizontal_split_indexed` cut at the gutter.
    fn detect_two_column_prose(
        &self,
        all_spans: &[TextSpan],
        indices: &[usize],
        region_kind: RegionKind,
    ) -> Option<f32> {
        // Positive identification of prose — required by the
        // classifier to avoid the google_doc 2-col table
        // sub-region false positive. Tested first: nothing below
        // can answer `Some` without it. ~keep
        if region_kind != RegionKind::Prose {
            return None;
        }

        if indices.len() < 8 {
            return None;
        }

        let mut x_min = f32::MAX;
        let mut x_max = f32::MIN;
        for &i in indices {
            x_min = x_min.min(all_spans[i].bbox.left());
            x_max = x_max.max(all_spans[i].bbox.right());
        }
        let region_width = x_max - x_min;
        if region_width < 200.0 {
            // Real two-column bodies span at least ~200pt (the
            // narrowest two-column layout in the corpus is ~250pt for a
            // letter-page body inside ~250pt margins). ~keep
            return None;
        }

        // Cluster spans into lines by rounded Y. Keep PER-SPAN
        // (left, right) data so we can detect within-line gaps —
        // the canonical multi-column interleave puts
        // a left-col span (left=82) and a right-col span (left=312)
        // on the same Y baseline. The whole-line bbox.right -
        // bbox.left = 358 pt looks "wide" (358 > 0.6 × 500 = 300)
        // even though each side is a narrow column half. ~keep
        let mut lines_spans: std::collections::BTreeMap<i32, Vec<(f32, f32)>> = std::collections::BTreeMap::new();
        for &i in indices {
            let s = &all_spans[i];
            let y_key = s.bbox.top().round() as i32;
            lines_spans
                .entry(y_key)
                .or_default()
                .push((s.bbox.left(), s.bbox.right()));
        }
        if lines_spans.len() < 6 {
            return None;
        }

        // For each line, find the largest gap between adjacent spans.
        // A line is treated as multiple "half-lines" if a gap ≥ 10 pt
        // splits it; each side of the gap contributes its leftmost-x
        // to `narrow_lefts`. This is the lesson: the row-by-
        // row interleave shape spans the gutter as bbox
        // but has a clear gap within each line. ~keep
        let narrow_threshold = region_width * 0.6;
        let intra_line_gap_threshold = 10.0_f32;
        let mut narrow_lefts: Vec<f32> = Vec::new();
        // Count "narrow" lines for the majority check — a line with
        // a within-line gap contributes 1 to this count regardless of
        // how many half-lines it produces, so the majority threshold
        // stays comparable to single-column reasoning. ~keep
        let mut narrow_line_count = 0usize;
        for line_spans in lines_spans.values() {
            let mut sorted = line_spans.clone();
            sorted.sort_by(|a, b| crate::utils::safe_float_cmp(a.0, b.0));
            let mut largest_gap = 0.0_f32;
            let mut split_idx: Option<usize> = None;
            for (i, w) in sorted.windows(2).enumerate() {
                let gap = w[1].0 - w[0].1;
                if gap > largest_gap {
                    largest_gap = gap;
                    split_idx = Some(i);
                }
            }
            let line_left = sorted.first().map(|(l, _)| *l).unwrap_or(0.0);
            let line_right = sorted.last().map(|(_, r)| *r).unwrap_or(0.0);
            let line_extent = (line_right - line_left).max(0.0);

            if let Some(si) = split_idx
                && largest_gap >= intra_line_gap_threshold
            {
                narrow_lefts.push(line_left);
                if let Some(&(right_side_left, _)) = sorted.get(si + 1) {
                    narrow_lefts.push(right_side_left);
                }
                narrow_line_count += 1;
                continue;
            }

            if line_extent < narrow_threshold {
                narrow_lefts.push(line_left);
                narrow_line_count += 1;
            }
        }
        // Majority of lines must be narrow — otherwise this isn't a
        // 2-column body, it's a single-column body with a few short
        // last-lines. ~keep
        if narrow_line_count * 2 < lines_spans.len() {
            return None;
        }

        // Cluster the narrow left-edges. Two clusters separated by
        // approximately half the region width = 2-column prose. ~keep
        let cluster_radius = 30.0_f32;
        let mut clusters: Vec<(f32, usize)> = Vec::new();
        for &x in &narrow_lefts {
            if let Some(c) = clusters.iter_mut().find(|(c, _)| (*c - x).abs() <= cluster_radius) {
                let count = c.1 as f32;
                c.0 = (c.0 * count + x) / (count + 1.0);
                c.1 += 1;
            } else {
                clusters.push((x, 1));
            }
        }

        // Want exactly 2 substantial clusters separated by ~half-width.
        // ≥ 3 clusters = either a table or a band-mixed region — bail. ~keep
        if clusters.len() != 2 {
            return None;
        }
        clusters.sort_by(|a, b| crate::utils::safe_float_cmp(a.0, b.0));
        let (c1_x, c1_n) = clusters[0];
        let (c2_x, c2_n) = clusters[1];

        // Each cluster needs substantial coverage — ≥ 3 lines, or 20 %
        // of the line count, whichever is larger. Reject lopsided
        // shapes (header + body-paragraph). ~keep
        let min_cluster = 3usize.max(narrow_lefts.len() / 5);
        if c1_n < min_cluster || c2_n < min_cluster {
            return None;
        }

        // Gap between cluster centres ≥ 30 % of region width (the
        // gutter + right-column left-margin). For a tight gutter of
        // ~12pt with two ~250pt columns the gap is ~250pt out of 512pt
        // → ~49 %, well above the floor. ~keep
        let gap = c2_x - c1_x;
        if gap < region_width * 0.30 {
            return None;
        }

        // Gutter midpoint as the cut. The cluster centres are the left
        // edges of the two columns; the gutter sits between the right
        // edge of column 1 and the left edge of column 2. We don't
        // track right edges per cluster, so approximate the gutter
        // centre as halfway between the two cluster centres — that's
        // close enough; the actual partition uses `bbox.left()` per
        // span so individual spans land cleanly on either side. ~keep
        let gutter_x = (c1_x + c2_x) * 0.5;
        Some(gutter_x)
    }

    /// Second-pass 2-column-prose detector for the narrow-gutter case
    /// that `detect_two_column_prose` (the line-start-cluster detector)
    /// misses.
    ///
    /// Two-column papers that emit body text at character-cluster
    /// granularity (each glyph its own span) confuse the line-start
    /// detector: titles, captions, and equation labels contribute
    /// outlier singleton clusters in addition to the two body
    /// columns, so the `clusters.len() != 2` gate rejects. Their
    /// gutters are also often narrower than `min_valley_width` so
    /// the primary projection-valley path in
    /// `find_horizontal_split_indexed` rejects as well.
    ///
    /// Distinguishing signal that works regardless of outlier rows:
    /// the **largest within-line gap** on each body line lives at
    /// roughly the same X coordinate (the gutter) across a strong
    /// majority of lines. Cluster those gap positions; if one cluster
    /// covers ≥ 60 % of the body lines AND the region classifies as
    /// `Prose`, the page is two-column prose and the cluster centre
    /// is the gutter X.
    ///
    /// Returns the gutter X coordinate (an actual gap position, not
    /// a midpoint estimate) when the pattern is detected.
    ///
    /// The Prose-classifier gate keeps tables out: table rows have
    /// their largest gap at variable X across rows (different cell
    /// widths), so the gap-position cluster never dominates.
    fn detect_narrow_gutter_prose(
        &self,
        all_spans: &[TextSpan],
        indices: &[usize],
        region_kind: RegionKind,
    ) -> Option<f32> {
        // Prose gate — same safety as `detect_two_column_prose`.
        // Tables with narrow cell gaps fail the classifier
        // (`mean_chars < 8` → `Table`), preventing the gap-cluster
        // signal from misfiring on tabular content. Short-verse
        // two-column bodies now also pass this gate: although
        // their `mean_chars <= 20`, `classify_region_kind`'s short-line
        // central-corridor admission arm returns `Prose` for them, so a
        // routed short-verse body is cut here rather than re-collapsed.
        // Tested first: nothing below can answer `Some` without it. ~keep
        if region_kind != RegionKind::Prose {
            return None;
        }

        if indices.len() < 24 {
            return None;
        }
        let mut x_min = f32::MAX;
        let mut x_max = f32::MIN;
        for &i in indices {
            x_min = x_min.min(all_spans[i].bbox.left());
            x_max = x_max.max(all_spans[i].bbox.right());
        }
        let region_width = x_max - x_min;
        if region_width < 200.0 {
            return None;
        }

        let mut lines: std::collections::BTreeMap<i32, Vec<(f32, f32)>> = std::collections::BTreeMap::new();
        for &i in indices {
            let s = &all_spans[i];
            let y_key = s.bbox.top().round() as i32;
            lines.entry(y_key).or_default().push((s.bbox.left(), s.bbox.right()));
        }
        if lines.len() < 12 {
            return None;
        }

        // For each line, find the largest within-line gap (≥ 6 pt
        // suppresses ordinary word-spacing of 2–5 pt). Record the gap's
        // midpoint X. ~keep
        const MIN_GAP_PT: f32 = 6.0;
        let mut gap_positions: Vec<f32> = Vec::new();
        // Midpoints of the gap-bearing lines that are table rows rather than two column lines.
        let mut table_row_gaps: Vec<f32> = Vec::new();
        for line_spans in lines.values() {
            if line_spans.len() < 2 {
                continue;
            }
            let mut sorted = line_spans.clone();
            sorted.sort_by(|a, b| crate::utils::safe_float_cmp(a.0, b.0));
            let mut largest_gap = 0.0_f32;
            let mut largest_mid = 0.0_f32;
            for w in sorted.windows(2) {
                let gap = w[1].0 - w[0].1;
                if gap > largest_gap {
                    largest_gap = gap;
                    largest_mid = (w[0].1 + w[1].0) * 0.5;
                }
            }
            if largest_gap >= MIN_GAP_PT {
                gap_positions.push(largest_mid);
                let comparable_gaps = sorted
                    .windows(2)
                    .map(|w| w[1].0 - w[0].1)
                    .filter(|&gap| gap >= MIN_GAP_PT && gap >= largest_gap * TABLE_ROW_GAP_RATIO)
                    .count();
                if comparable_gaps > TABLE_ROW_MIN_EXTRA_GAPS {
                    table_row_gaps.push(largest_mid);
                }
            }
        }

        // Need at least 12 gap-bearing lines to cluster — fewer is
        // statistical noise. ~keep
        if gap_positions.len() < 12 {
            return None;
        }

        // Cluster the gap positions with a 10 pt radius (tight; the
        // gutter is at one specific X with minor line-to-line drift).
        // Sliding-window two-pointer scan over the sorted positions —
        // both `left` and `right` only advance forward, so total
        // work is O(n) instead of the previous O(n²) pivot scan
        // (thesis-style PDFs with hundreds of gap-bearing rows pay
        // visibly in that nested loop). ~keep
        const CLUSTER_RADIUS_PT: f32 = 10.0;
        let mut sorted_gaps = gap_positions.clone();
        sorted_gaps.sort_by(|a, b| crate::utils::safe_float_cmp(*a, *b));
        // Prefix sums let us read window-sum in O(1) given (left, right). ~keep
        let mut prefix: Vec<f32> = Vec::with_capacity(sorted_gaps.len() + 1);
        prefix.push(0.0);
        for &x in &sorted_gaps {
            prefix.push(prefix.last().unwrap() + x);
        }
        let mut best_size = 0usize;
        let mut best_center = 0.0_f32;
        let mut left = 0usize;
        let mut right = 0usize;
        for &pivot in &sorted_gaps {
            while left < sorted_gaps.len() && sorted_gaps[left] < pivot - CLUSTER_RADIUS_PT {
                left += 1;
            }
            while right < sorted_gaps.len() && sorted_gaps[right] <= pivot + CLUSTER_RADIUS_PT {
                right += 1;
            }
            let count = right - left;
            let sum = prefix[right] - prefix[left];
            if count > best_size {
                best_size = count;
                best_center = sum / count as f32;
            }
        }

        // Concentration: ≥ 70 % of gap-bearing lines cluster at the
        // same X. Distinguishes 2-col prose (one gutter) from
        // tables (gaps at several cell boundaries, lower
        // concentration). ~keep
        if best_size * 10 < gap_positions.len() * 7 {
            return None;
        }
        if best_size < 12 {
            return None;
        }
        if best_size * 5 < lines.len() {
            return None;
        }

        // A two-column line has one gap the width of the gutter; a table row has a gap at
        // every cell boundary, several of them as wide as the widest. When table rows carry
        // the cluster, the "gutter" is a column boundary of a table set in a single-column
        // body (1509.07624 page 37), and cutting there reads the table's columns and every
        // prose line around it as two halves. ~keep
        let table_rows_in_cluster = table_row_gaps
            .iter()
            .filter(|&&mid| (mid - best_center).abs() <= CLUSTER_RADIUS_PT)
            .count();
        if table_rows_in_cluster * 2 >= best_size {
            return None;
        }

        let gutter_offset = best_center - x_min;
        if gutter_offset < region_width * 0.2 || gutter_offset > region_width * 0.8 {
            return None;
        }

        // The rows of a table with one label and one number per row have one gap each, as prose lines do. ~keep
        let lines = group_indices_into_lines(all_spans, indices);
        if self.cuts_numeric_table_rows(all_spans, indices, &lines, best_center) {
            return None;
        }

        Some(best_center)
    }

    /// Heuristic: does the region look like a single column of body text?
    ///
    /// Called **before** horizontal split attempts. When true, the region
    /// is returned as a single sorted group, bypassing both horizontal
    /// (column) and vertical (row) splits. This prevents XY-Cut from
    /// fragmenting body text at density dips caused by indentation or
    /// short last-lines.
    ///
    /// Detection: cluster spans into lines by rounded top-Y, then count
    /// lines that are both **wide** (extent ≥ 60% region width) and
    /// **dense** (covered ratio ≥ 80%). Body-text lines satisfy both.
    /// Aligned multi-column rows look "wide" because their extent spans
    /// the gutter, but fail the density check because the gutter is empty.
    /// Split `indices` into y-ordered bands at the boundaries of every contiguous run of
    /// FULL-WIDTH lines, or `None` when there is no such run (the overwhelmingly common
    /// case -- the hot path pays one line grouping).
    ///
    /// A line (already a continuous run of ink -- see `group_indices_into_lines`) is
    /// full-width when its inked extent reaches `FULL_WIDTH_LINE_FRACTION` of the region's
    /// own width. GH#1808.
    ///
    /// `lines` is `group_indices_into_lines(all_spans, indices)`. ~keep
    fn peel_full_width_line_bands(
        &self,
        all_spans: &[TextSpan],
        indices: &[usize],
        lines: &[Vec<usize>],
    ) -> Option<Vec<Vec<usize>>> {
        if lines.len() < MIN_PEELED_FULL_WIDTH_LINES {
            return None;
        }
        let region_left = indices
            .iter()
            .map(|&i| all_spans[i].bbox.left())
            .fold(f32::MAX, f32::min);
        let region_right = indices
            .iter()
            .map(|&i| all_spans[i].bbox.right())
            .fold(f32::MIN, f32::max);
        let region_width = region_right - region_left;
        if !(region_width.is_finite() && region_width > 0.0) {
            return None;
        }

        let is_full_width = |line: &[usize]| -> bool {
            let line_left = line.iter().map(|&i| all_spans[i].bbox.left()).fold(f32::MAX, f32::min);
            let line_right = line.iter().map(|&i| all_spans[i].bbox.right()).fold(f32::MIN, f32::max);
            (line_right - line_left) / region_width >= FULL_WIDTH_LINE_FRACTION
        };
        let flags: Vec<bool> = lines.iter().map(|line| is_full_width(line)).collect();
        if !flags.contains(&true) {
            return None;
        }

        let mut bands: Vec<Vec<usize>> = Vec::new();
        let mut normal: Vec<usize> = Vec::new();
        let mut peeled_any = false;
        let mut index = 0usize;
        while index < lines.len() {
            if !flags[index] {
                normal.extend(&lines[index]);
                index += 1;
                continue;
            }
            let run_start = index;
            while index < lines.len() && flags[index] {
                index += 1;
            }
            let run = &lines[run_start..index];
            if run.len() >= MIN_PEELED_FULL_WIDTH_LINES {
                if !normal.is_empty() {
                    bands.push(std::mem::take(&mut normal));
                }
                bands.push(run.iter().flatten().copied().collect());
                peeled_any = true;
            } else {
                for line in run {
                    normal.extend(line);
                }
            }
        }
        if !normal.is_empty() {
            bands.push(normal);
        }
        (peeled_any && bands.len() >= 2).then_some(bands)
    }

    /// Assign each of `indices`' visual lines, whole, to the side holding the majority of
    /// its inked width -- never split a single line's spans across `split_x`. A line
    /// entirely on one side is unaffected: its majority side is trivially its only side, so
    /// this partitions identically to a per-span `left edge < split_x` test there. Ties (a
    /// line whose inked width splits exactly evenly) go left, matching the pre-existing
    /// left-edge bias. GH#1808.
    ///
    /// `lines` is `group_indices_into_lines(all_spans, indices)`. ~keep
    fn partition_lines_at(
        &self,
        all_spans: &[TextSpan],
        indices: &[usize],
        lines: &[Vec<usize>],
        split_x: f32,
    ) -> (Vec<usize>, Vec<usize>) {
        let mut goes_right = vec![false; all_spans.len()];
        for line in lines {
            let mut left_width = 0.0f32;
            let mut right_width = 0.0f32;
            for &i in line {
                let bbox = &all_spans[i].bbox;
                left_width += (bbox.right().min(split_x) - bbox.left()).max(0.0);
                right_width += (bbox.right() - bbox.left().max(split_x)).max(0.0);
            }
            let line_goes_right = right_width > left_width;
            for &i in line {
                goes_right[i] = line_goes_right;
            }
        }
        // `Iterator::partition` sends predicate-true items into its FIRST returned vec, so
        // the predicate must test "belongs on the left" to produce `(left, right)` in that
        // order -- inverted, this silently swaps every region's two sides. ~keep
        indices.iter().copied().partition(|&i| !goes_right[i])
    }

    fn straddling_line_count(&self, all_spans: &[TextSpan], indices: &[usize], split_x: f32) -> usize {
        group_lines(all_spans, indices, true)
            .iter()
            .filter(|line| {
                let (left_ink, right_ink) = line_ink(all_spans, line, split_x);
                left_ink >= MIN_STRADDLING_INK_PTS && right_ink >= MIN_STRADDLING_INK_PTS
            })
            .count()
    }

    /// The lines of the top row of `indices` that `column_seam_pieces` parts at `split_x`, as
    /// (left piece, right piece): a column heading set beside the next column's first line at the
    /// top of the body (fr-2026-08190-hcbs p15, #3490). Lower down, a line joined across the gutter
    /// still counts as crossing it.
    fn top_row_column_seams(
        &self,
        all_spans: &[TextSpan],
        indices: &[usize],
        split_x: f32,
    ) -> Vec<(Vec<usize>, Vec<usize>)> {
        let lines = group_lines(all_spans, indices, true);
        let lefts = sorted_line_lefts(all_spans, &lines);
        let rows = rows_top_down(all_spans, &lines);
        let Some(top) = rows.first() else {
            return Vec::new();
        };
        top.lines
            .iter()
            .filter_map(|&line| column_seam_pieces(all_spans, &lines[line], split_x, &lefts))
            .collect()
    }

    /// GH#3446: the spans of the rows above both columns -- a centred title, an author and
    /// affiliation block, an abstract set across the page -- when `split_x` really has a column
    /// on each side below them. They are a header, read first, not prose running across the
    /// gutter, so they must not make the column cut refuse. Empty when either side lacks a
    /// column or no row above the columns crosses the gutter.
    ///
    /// A column row holds at most one line of real ink on each side (a raised dagger or footnote
    /// mark is no line); a row of author or affiliation cells holds several on one side. A side
    /// holding several lines is still a column row when the body below runs in more than two
    /// columns: each line starts at an edge `MIN_COLUMN_ROWS` rows share (fr-2026-08190-hcbs p15,
    /// #3490), where author cells move from row to row. The
    /// body starts at the first column row. Each side needs `MIN_COLUMN_ROWS` column rows, each inking
    /// `COLUMN_ROW_MIN_INK_FRACTION` of that side's width, over comparable heights: a form's few
    /// label rows beside a lone caption are not columns. The header is every row above the body
    /// down to the last that is not a pair of column headings, provided one crosses the gutter.
    fn header_band_spans(&self, all_spans: &[TextSpan], indices: &[usize], split_x: f32) -> (Vec<usize>, bool) {
        let lines = group_lines(all_spans, indices, true);
        let rows = rows_top_down(all_spans, &lines);

        let left_edge = indices
            .iter()
            .map(|&i| all_spans[i].bbox.left())
            .fold(f32::MAX, f32::min);
        let right_edge = indices
            .iter()
            .map(|&i| all_spans[i].bbox.right())
            .fold(f32::MIN, f32::max);
        let side_width = [split_x - left_edge, right_edge - split_x];

        // Each row's lines of real ink on each side, as (left edge, ink, font size), and whether a
        // line of it crosses the gutter.
        struct RowInk {
            crosses: bool,
            sides: [Vec<(f32, f32, f32)>; 2],
        }
        let lefts = sorted_line_lefts(all_spans, &lines);
        let row_inks: Vec<RowInk> = rows
            .iter()
            .map(|row| {
                let mut row_ink = RowInk {
                    crosses: false,
                    sides: [Vec::new(), Vec::new()],
                };
                for &line_index in &row.lines {
                    let line = &lines[line_index];
                    let (left_ink, right_ink) = line_ink(all_spans, line, split_x);
                    let pieces: Vec<Vec<usize>> =
                        if let Some((left_piece, right_piece)) = column_seam_pieces(all_spans, line, split_x, &lefts) {
                            vec![left_piece, right_piece]
                        } else if left_ink >= MIN_STRADDLING_INK_PTS && right_ink >= MIN_STRADDLING_INK_PTS {
                            row_ink.crosses = true;
                            continue;
                        } else {
                            vec![line.clone()]
                        };
                    for piece in pieces {
                        let (left_ink, right_ink) = line_ink(all_spans, &piece, split_x);
                        let font = piece.iter().map(|&i| all_spans[i].font_size).fold(0.0f32, f32::max);
                        let side = usize::from(right_ink > left_ink);
                        if left_ink.max(right_ink) >= font * MARK_MAX_INK_EM {
                            let left = piece.iter().map(|&i| all_spans[i].bbox.left()).fold(f32::MAX, f32::min);
                            row_ink.sides[side].push((left, left_ink.max(right_ink), font));
                        }
                    }
                }
                row_ink
            })
            .collect();

        // `column[side]`: the row is body ink on that side -- one line, or several lines of a body
        // set in more than two columns, each starting at an edge other rows' lines share -- and
        // the other side holds no line or is such body too; `paired`: one line on each side, a
        // pair of column headings or two author cells.
        struct Shape {
            crosses: bool,
            paired: bool,
            column: [bool; 2],
        }
        // A side of several lines is body only below every crossing row, with its edges shared by
        // lines there: an author block above a crossing abstract supplies its own recurring edges,
        // but the body starts below the abstract. ~keep
        let tail_start = row_inks
            .iter()
            .rposition(|row_ink| row_ink.crosses)
            .map_or(0, |last| last + 1);
        let mut tail_lefts: Vec<f32> = row_inks[tail_start..]
            .iter()
            .flat_map(|row_ink| row_ink.sides.iter().flatten().map(|&(left, _, _)| left))
            .collect();
        tail_lefts.sort_by(f32::total_cmp);
        let shapes: Vec<Shape> = row_inks
            .iter()
            .enumerate()
            .map(|(row_index, row_ink)| {
                let line_count = [0, 1].map(|side| row_ink.sides[side].len());
                let body = [0, 1].map(|side| {
                    let side_lines = &row_ink.sides[side];
                    match side_lines.len() {
                        0 => false,
                        1 => side_lines[0].1 >= COLUMN_ROW_MIN_INK_FRACTION * side_width[side],
                        count => {
                            row_index >= tail_start
                                && side_lines.iter().all(|&(left, ink, font)| {
                                    ink * count as f32 >= MULTI_COLUMN_LINE_MIN_FILL * side_width[side]
                                        && edge_recurs(&tail_lefts, left, font)
                                })
                        }
                    }
                });
                Shape {
                    crosses: row_ink.crosses,
                    paired: !row_ink.crosses && line_count == [1, 1],
                    column: [0, 1].map(|side| {
                        let other = 1 - side;
                        !row_ink.crosses && body[side] && (line_count[other] <= 1 || body[other])
                    }),
                }
            })
            .collect();

        // The body starts at the first column row. A row with a cell on each side directly above
        // a line crossing the gutter -- two author names over a shared affiliation -- is header
        // text, not a column row.
        let Some(body_start) = (0..shapes.len()).find(|&index| {
            shapes[index].column.iter().any(|&on| on) && !shapes.get(index + 1).is_some_and(|next| next.crosses)
        }) else {
            return (Vec::new(), false);
        };
        let mut column_rows: [Vec<(f32, f32)>; 2] = [Vec::new(), Vec::new()];
        for (shape, row) in shapes[body_start..].iter().zip(&rows[body_start..]) {
            for side in 0..2 {
                if shape.column[side] {
                    column_rows[side].push((row.top, row.bottom));
                }
            }
        }
        if column_rows.iter().any(|side| side.len() < MIN_COLUMN_ROWS) {
            return (Vec::new(), false);
        }
        let extent = |side: &[(f32, f32)]| {
            let top = side.iter().map(|row| row.0).fold(f32::MIN, f32::max);
            let bottom = side.iter().map(|row| row.1).fold(f32::MAX, f32::min);
            top - bottom
        };
        let (left_extent, right_extent) = (extent(&column_rows[0]), extent(&column_rows[1]));
        if left_extent.min(right_extent) < COLUMN_EXTENT_RATIO * left_extent.max(right_extent) {
            return (Vec::new(), false);
        }
        // A pair of column headings sits just above the body and belongs to its own columns,
        // so the header ends at the last row that is not such a pair.
        let header_end = (0..body_start)
            .rev()
            .find(|&row_index| !shapes[row_index].paired)
            .map_or(0, |row_index| row_index + 1);
        if !shapes[..header_end].iter().any(|shape| shape.crosses) {
            return (Vec::new(), false);
        }
        // A header whose top row pairs a cell on each side and whose other rows mostly cross the
        // gutter, with no two paired rows in a row, is a table of full rows: cutting it again
        // reads the right-hand cells after everything on the left. Consecutive paired rows are
        // two stacks of cells, which the cut reads column by column.
        let header_shapes = &shapes[..header_end];
        let crossing_rows = header_shapes[1..].iter().filter(|shape| shape.crosses).count();
        let in_rows = header_shapes[0].paired
            && crossing_rows * 2 > header_shapes.len() - 1
            && !header_shapes.windows(2).any(|pair| pair[0].paired && pair[1].paired);
        let spans = rows[..header_end].iter().flat_map(|row| {
            let mut row_spans: Vec<usize> = row
                .lines
                .iter()
                .flat_map(|&line_index| lines[line_index].iter().copied())
                .collect();
            if in_rows {
                row_spans.sort_by(|&a, &b| all_spans[a].bbox.left().total_cmp(&all_spans[b].bbox.left()));
            }
            row_spans
        });
        (spans.collect(), in_rows)
    }

    /// The spans of the top row of `indices` when a line of it runs across `split_x`: a running
    /// head or title set above everything else, read before either column rather than assigned
    /// to the side holding most of its ink. A line crosses when it keeps at least a straddling
    /// line's ink on the left and reaches one em past the cut. Empty when no line of the top
    /// row crosses, or the row is the only one.
    ///
    /// With `merged_only`, the crossing line must also hold a span `MERGED_LINES_MIN_HEIGHT_EM`
    /// ems tall: a wrapped title merged into one span.
    fn leading_crossing_row_spans(
        &self,
        all_spans: &[TextSpan],
        indices: &[usize],
        split_x: f32,
        merged_only: bool,
    ) -> Vec<usize> {
        let lines = group_lines(all_spans, indices, true);
        let rows = rows_top_down(all_spans, &lines);
        let [top, _, ..] = rows.as_slice() else {
            return Vec::new();
        };
        let crosses = top.lines.iter().any(|&line_index| {
            let line = &lines[line_index];
            let (left_ink, right_ink) = line_ink(all_spans, line, split_x);
            let font = line.iter().map(|&i| all_spans[i].font_size).fold(0.0f32, f32::max);
            let merged = line
                .iter()
                .any(|&i| all_spans[i].bbox.height.abs() >= MERGED_LINES_MIN_HEIGHT_EM * all_spans[i].font_size);
            left_ink >= MIN_STRADDLING_INK_PTS && right_ink >= font && (merged || !merged_only)
        });
        if !crosses {
            return Vec::new();
        }
        let mut spans: Vec<usize> = top
            .lines
            .iter()
            .flat_map(|&line_index| lines[line_index].iter().copied())
            .collect();
        spans.sort_by(|&a, &b| all_spans[a].bbox.left().total_cmp(&all_spans[b].bbox.left()));
        spans
    }

    fn is_single_column_region(&self, all_spans: &[TextSpan], indices: &[usize]) -> bool {
        if indices.len() < 3 {
            return false;
        }
        let mut x_min = f32::MAX;
        let mut x_max = f32::MIN;
        for &i in indices {
            x_min = x_min.min(all_spans[i].bbox.left());
            x_max = x_max.max(all_spans[i].bbox.right());
        }
        let region_width = x_max - x_min;
        if region_width <= 10.0 {
            return true;
        }

        // Store both bbox.right and core_right for each span. bbox.right
        // can be over-estimated by extractors (trailing whitespace,
        // stretched advance widths) which makes multi-column lines look
        // like one wide continuous run; core_right (char_count × em) is
        // a conservative fallback used ONLY when adjacent bbox edges
        // overlap (a signal of bbox inflation).
        // ~keep
        let mut lines: std::collections::BTreeMap<i32, Vec<(f32, f32, f32)>> = std::collections::BTreeMap::new();
        for &i in indices {
            let s = &all_spans[i];
            let y_key = s.bbox.top().round() as i32;
            let char_count = s.text.chars().filter(|c| !c.is_whitespace()).count().max(1) as f32;
            let approx_char_width = (s.font_size * 0.45).max(2.5);
            let core_right = s.bbox.left() + char_count * approx_char_width;
            lines
                .entry(y_key)
                .or_default()
                .push((s.bbox.left(), s.bbox.right(), core_right));
        }
        if lines.len() < 3 {
            return false;
        }

        // A real column gutter recurs at roughly the SAME X position
        // across multiple lines. Sparse title-page layouts (Title /
        // Subtitle / Byline) also have wide inter-word gaps, but their
        // gap positions are scattered — not a gutter. Collect all gap
        // positions (mid-gap X), then check whether a consistent cluster
        // of gap positions appears on ≥30% of lines.
        //
        // Gap uses bbox.right, but if adjacent bboxes OVERLAP (classic
        // signature of extractor-inflated bbox widths), re-check with
        // conservative core_right estimates so column detection is not
        // defeated by trailing whitespace inflation. ~keep
        let max_gap = self.min_valley_width;
        let mut gap_positions: Vec<f32> = Vec::new();
        for line_spans in lines.values() {
            let mut sorted = line_spans.clone();
            sorted.sort_by(|a, b| crate::utils::safe_float_cmp(a.0, b.0));
            for w in sorted.windows(2) {
                let bbox_gap = w[1].0 - w[0].1;
                let (effective_gap, gap_end_left) = if bbox_gap < 0.0 {
                    (w[1].0 - w[0].2, w[0].2)
                } else {
                    (bbox_gap, w[0].1)
                };
                if effective_gap >= max_gap {
                    gap_positions.push((gap_end_left + w[1].0) * 0.5);
                }
            }
        }
        // Centered-block guard: a CENTERED title/subtitle/
        // byline block (each line horizontally centered, varying widths)
        // produces accidental gap clusters that look like a column
        // gutter — but it is NOT columnar, and treating it as columns
        // scrambles reading order ("Quarterly Inventory Review" centered
        // title read as 3 columns → "Quarterly" / "Spring" / ... ).
        //
        // The distinguishing signal: a REAL multi-column layout has the
        // left column starting at a consistent left edge across rows
        // (low variance of per-line leftmost x). Centered text has its
        // leftmost x scattered (each line centered with a different
        // width). Compute the spread of per-line leftmost edges; if it
        // is large relative to the region width, the block is centered,
        // not columnar, so do NOT treat the gap cluster as a gutter.
        // Centered iff the per-line leftmost edges do NOT share a common
        // left margin. A left-aligned layout (single column OR real
        // multi-column) has most rows starting at the same x (the left
        // margin), so the largest cluster of leftmost edges covers a
        // majority of lines. Centered text has each line's leftmost edge
        // scattered (different per line), so no cluster dominates.
        //
        // Using a cluster fraction (not raw spread) is robust to rows
        // that only contain right-column content — those push the spread
        // up but do not change the fact that the left margin still
        // dominates the remaining rows. (Raw spread mis-classified the
        // two-column test where the last row held only a right cell.) ~keep
        let looks_centered = {
            let mins: Vec<f32> = lines
                .values()
                .map(|ls| ls.iter().map(|(l, _, _)| *l).fold(f32::MAX, f32::min))
                .collect();
            if mins.len() < 2 {
                false
            } else {
                let tol = 10.0_f32;
                // Largest count of leftmost-edges within ±tol of any single edge.
                // Sort once + binary-search the window instead of the O(k^2)
                // all-pairs scan; the max count is a multiset property so this is
                // identical to the pairwise version. ~keep
                let largest = {
                    let mut sorted = mins.clone();
                    sorted.sort_by(|a, b| crate::utils::safe_float_cmp(*a, *b));
                    sorted
                        .iter()
                        .map(|&a| {
                            let lo = sorted.partition_point(|&x| x < a - tol);
                            let hi = sorted.partition_point(|&x| x <= a + tol);
                            hi - lo
                        })
                        .max()
                        .unwrap_or(0)
                };
                (largest as f32) < (mins.len() as f32) * 0.5
            }
        };

        // A SMALL centered block (title / subtitle / byline — few lines,
        // scattered leftmost edges) is treated as a single column so its
        // lines stay in top-to-bottom order and a centered multi-word
        // title is not split into per-word "columns". Gated
        // to <= 6 lines so it only catches title-page-style blocks: a
        // real multi-column body has many lines and is never classified
        // centered here (its left column starts at a consistent margin,
        // giving a small leftmost-spread anyway). ~keep
        if looks_centered && lines.len() <= 6 {
            return true;
        }

        // Cluster gap positions: count, for each observed gap, how many
        // other gaps fall within ±20pt. If any cluster contains gaps
        // from ≥30% of lines, it's a genuine column gutter. ~keep
        if !gap_positions.is_empty() && !looks_centered {
            let cluster_radius = 20.0_f32;
            // Require ≥3 gap positions (or 20% of lines, whichever is
            // larger) clustered within ±20pt. 20% accommodates pages
            // where header/footer/title rows dilute the body-line count
            // but a real multi-column body still dominates. ~keep
            let min_cluster = (3usize).max(lines.len() / 5);
            // Sort once + binary-search each gap's ±radius window instead of the
            // O(k^2) all-pairs scan. Returns false iff some gap's window holds
            // >= min_cluster gaps — identical to the pairwise version. ~keep
            let mut sorted_gaps = gap_positions.clone();
            sorted_gaps.sort_by(|a, b| crate::utils::safe_float_cmp(*a, *b));
            for &pos in &sorted_gaps {
                let lo = sorted_gaps.partition_point(|&p| p < pos - cluster_radius);
                let hi = sorted_gaps.partition_point(|&p| p <= pos + cluster_radius);
                if hi - lo >= min_cluster {
                    return false;
                }
            }
        }

        let width_threshold = region_width * 0.6;
        let mut wide_dense_lines = 0usize;
        for line_spans in lines.values() {
            let mut sorted = line_spans.clone();
            sorted.sort_by(|a, b| crate::utils::safe_float_cmp(a.0, b.0));
            let extent_left = sorted.first().unwrap().0;
            let extent_right = sorted.iter().map(|(_, r, _)| *r).fold(f32::MIN, f32::max);
            let extent = extent_right - extent_left;
            if extent < width_threshold {
                continue;
            }
            // Use core_right (char-count estimate) rather than bbox.right
            // for coverage. bbox.right is inflated by tab characters and
            // trailing whitespace — tab-expanded table rows would otherwise
            // score 100% coverage and be misidentified as dense body text. ~keep
            let mut covered = 0.0f32;
            let mut last_end = f32::MIN;
            for &(l, _, cr) in &sorted {
                let effective_right = cr.min(extent_right);
                let start = l.max(last_end);
                if effective_right > start {
                    covered += effective_right - start;
                    last_end = effective_right;
                }
            }
            if covered >= extent * 0.8 {
                wide_dense_lines += 1;
            }
        }
        wide_dense_lines * 2 >= lines.len()
    }

    /// Find vertical line (X-axis) split using index-based partitioning.
    ///
    /// Rejects lopsided splits where one side contains fewer than ~10% of
    /// the region's spans — those come from single-column pages where
    /// indentation or stray content creates a spurious density dip at
    /// one edge of the projection, not from a real column boundary.
    fn find_horizontal_split_indexed(
        &self,
        all_spans: &[TextSpan],
        indices: &[usize],
    ) -> Option<(Vec<usize>, Vec<usize>)> {
        self.find_horizontal_split_with_lines(all_spans, indices, None)
    }

    /// `find_horizontal_split_indexed` for a caller that already holds
    /// `group_indices_into_lines(all_spans, indices)`; `None` groups them here, and only once
    /// a candidate cut has survived the checks that do not need lines. ~keep
    fn find_horizontal_split_with_lines(
        &self,
        all_spans: &[TextSpan],
        indices: &[usize],
        lines: Option<&[Vec<usize>]>,
    ) -> Option<(Vec<usize>, Vec<usize>)> {
        self.find_column_cut(all_spans, indices, lines, false)
            .map(|cut| (cut.header.into_iter().chain(cut.left).collect(), cut.right))
    }

    /// The column cut of `find_horizontal_split_with_lines`, with the header band (GH#3446)
    /// kept apart: the rows above both columns, read before either.
    fn find_column_cut(
        &self,
        all_spans: &[TextSpan],
        indices: &[usize],
        lines: Option<&[Vec<usize>]>,
        in_header: bool,
    ) -> Option<ColumnCut> {
        let profile = self.horizontal_projection_indexed(all_spans, indices)?;

        let split_x = if let Some((vs, ve, vw)) = self.find_valley(&profile) {
            if vw < self.min_valley_width {
                return None;
            }
            // Deepest point within the valley run, not its midpoint
            // (GH#1763) — see `deepest_valley_point` for why. ~keep
            let x_min = profile.x_min;
            let split_is_clear = |offset: f32| {
                let x = x_min + offset;
                !indices.iter().any(|&i| {
                    let bbox = &all_spans[i].bbox;
                    bbox.left() < x && x < bbox.right()
                })
            };
            x_min + deepest_valley_point(&profile.density, vs, ve, &split_is_clear)
        } else {
            self.find_split_between_peaks(&profile)?
        };

        // Reject splits where either resulting sub-column would be
        // narrower than ~60 pt (about 6 body-text characters at
        // 10 pt). Without this check, XY-cut recursion sub-splits
        // a single body column into sliver sub-blocks at internal
        // whitespace valleys (paragraph indentation, justified-line
        // trailing gaps, isolated short words), turning what should
        // be a clean column-major emit of a multi-column page into
        // a band-chunked stream. PDF spec §9.4.4 mentions "natural
        // reading order" but does not mandate a
        // minimum column width; this is a descriptive heuristic —
        // a real body column holds at least ~6 characters. ~keep
        const MIN_RESULT_WIDTH_PT: f32 = 60.0;
        let mut left_x_min = f32::MAX;
        let mut left_x_max = f32::MIN;
        let mut right_x_min = f32::MAX;
        let mut right_x_max = f32::MIN;
        for &i in indices {
            let l = all_spans[i].bbox.left();
            let r = all_spans[i].bbox.right();
            if l < split_x {
                left_x_min = left_x_min.min(l);
                left_x_max = left_x_max.max(r);
            } else {
                right_x_min = right_x_min.min(l);
                right_x_max = right_x_max.max(r);
            }
        }
        let left_w = left_x_max - left_x_min;
        let right_w = right_x_max - right_x_min;
        if left_w < MIN_RESULT_WIDTH_PT || right_w < MIN_RESULT_WIDTH_PT {
            return None;
        }

        // GH#2110: two or more prose lines that run across the cut -- the paragraphs above and
        // below a two-column table -- have no column to belong to, and assigning each to the
        // side holding most of its ink scatters one paragraph over both columns. Refuse the
        // cut so the row split peels them off as bands first. The margin note that widens the
        // region is why `peel_full_width_line_bands` never saw them as full-width. ~keep
        //
        // GH#3446: a header band above both columns also crosses the gutter, but no row split
        // peels it when it is narrower than a full-width line and set close to the body, so
        // refusing there read the page row by row. It does not count; it is read first.
        let grouped;
        let lines: &[Vec<usize>] = match lines {
            Some(lines) => lines,
            None => {
                grouped = group_indices_into_lines(all_spans, indices);
                &grouped
            }
        };
        let straddling = self.straddling_line_count(all_spans, indices, split_x);
        let mut header = Vec::new();
        let mut header_in_rows = false;
        let mut header_is_leading_row = false;
        let mut seams: Vec<(Vec<usize>, Vec<usize>)> = Vec::new();
        if straddling >= MIN_PEELED_FULL_WIDTH_LINES {
            (header, header_in_rows) = self.header_band_spans(all_spans, indices, split_x);
            let in_header = span_mask(all_spans.len(), &header);
            let body: Vec<usize> = indices.iter().copied().filter(|&i| !in_header[i]).collect();
            if !header.is_empty() {
                seams = self.top_row_column_seams(all_spans, &body, split_x);
            }
            let in_seam = span_mask(
                all_spans.len(),
                &seams
                    .iter()
                    .flat_map(|(left, right)| left.iter().chain(right))
                    .copied()
                    .collect::<Vec<_>>(),
            );
            let body: Vec<usize> = body.into_iter().filter(|&i| !in_seam[i]).collect();
            if self.straddling_line_count(all_spans, &body, split_x) > 0 {
                return None;
            }
        } else {
            // A running head above the whole region that the whole-line assignment would send,
            // in part, to the right side is read after every left cell: it heads both. Outside a
            // header band only a wrapped title merged into one tall span is lifted (#3489): a
            // one-line heading there keeps its side. ~keep
            let leading = self.leading_crossing_row_spans(all_spans, indices, split_x, !in_header);
            if !leading.is_empty() {
                let (_, right_side) = self.partition_lines_at(all_spans, indices, lines, split_x);
                let on_right = span_mask(all_spans.len(), &right_side);
                if leading.iter().any(|&i| on_right[i]) {
                    header = leading;
                    header_is_leading_row = true;
                }
            }
        }

        // GH#1808: assign whole LINES, not individual spans. A line whose inked spans
        // straddle `split_x` -- a figure legend or a table note broken across the gutter
        // at its own font-run boundaries -- is not column content, and partitioning it
        // span-by-span tears it in two: its own comment used to claim "the column split
        // boundary will still assign them correctly by left edge", which only holds while
        // a full-width LINE is exactly one span. `partition_lines_at` sends the whole line
        // to the side holding the majority of its inked width, so a line entirely on one
        // side partitions exactly as `left edge < split_x` already did (unaffected), and
        // only a straddling line's assignment changes. ~keep
        let (left, right) = self.partition_lines_at(all_spans, indices, lines, split_x);
        // Below a header band, the two column lines the line grouping joined at the top of the body
        // go to their own sides, as the straddling check above read them. ~keep
        let (left, right) = if seams.is_empty() {
            (left, right)
        } else {
            let on_left = span_mask(all_spans.len(), &left);
            let mut seam_side: Vec<Option<bool>> = vec![None; all_spans.len()];
            for (left_piece, right_piece) in &seams {
                left_piece.iter().for_each(|&i| seam_side[i] = Some(true));
                right_piece.iter().for_each(|&i| seam_side[i] = Some(false));
            }
            indices
                .iter()
                .copied()
                .partition(|&i| seam_side[i].unwrap_or(on_left[i]))
        };
        let in_header = span_mask(all_spans.len(), &header);
        let left: Vec<usize> = left.into_iter().filter(|&i| !in_header[i]).collect();
        let right: Vec<usize> = right.into_iter().filter(|&i| !in_header[i]).collect();

        if left.is_empty() || right.is_empty() {
            return None;
        }

        // Real column splits produce balanced partitions. A 95/5 split is
        // almost always from edge dips or stray content, not a column. ~keep
        let min_side = ((left.len() + right.len()) / 10).max(2);
        if left.len() < min_side || right.len() < min_side {
            return None;
        }

        // A column cut reads the left side first. A right side wholly above the left side (a
        // letterhead above the address that starts below it) would be read last; the row split
        // reads them top-down. A left side above the right side (GH#1763) keeps its cut. ~keep
        if Self::right_side_sits_above_left_side(all_spans, &left, &right) {
            return None;
        }

        if Self::cuts_hanging_label_strip(all_spans, lines, &left, &right, split_x) {
            return None;
        }

        // Table-row guard (PMC8025747). A genuine column gutter is a
        // vertical CORRIDOR: the left column's glyphs END before the gutter
        // and the right column's glyphs BEGIN after it, so the two sides are
        // X-disjoint. A data-table row, by contrast, starts at the left
        // margin but its cells run the FULL width of the region; partitioning
        // such rows by left edge throws the wide rows into `left` while the
        // right-hand cells (their own spans) land in `right`. Taking the cut
        // anyway slices the table's rows into shattered left/right cell groups
        // — the canonical PMC8025747 p2 failure (a prose column stacked above
        // a full-width data table), and the google_doc population-table hazard
        // the post-mortem at lines 73–101 records.
        //
        // Table-row SIGNATURE: SEVERAL left-side rows each span the ENTIRE
        // right column — their glyph content reaches past the right column's
        // far edge (`right_x_max`). A data table has MANY full-width rows (the
        // header and every data row run the whole region width), so when rows
        // are bucketed into `left` by their left edge, multiple of them blanket
        // the whole right column. By contrast:
        //   * a genuine left prose / reference column ENDS before the gutter,
        //     so its lines stop well short of `right_x_max` (never counted);
        //   * a single wide mis-split OCR line (alice) yields at most one or
        //     two straddling spans — never the recurring full-width pattern;
        //   * the single-column google_doc population table short-circuits at
        //     `is_single_column_region` and never reaches here.
        // Requiring ≥ 3 such rows is what isolates the real table from those
        // cases, so the guard is SUBTRACTIVE: it only ever REJECTS a column
        // cut that would shred a table (the recursion then falls back to a row
        // cut and reads the table row-major), never adds or reorders anything.
        //
        // `core_right` (left edge + non-whitespace-char count × ~0.5 em) is
        // used instead of `bbox.right` so trailing-whitespace / advance-width
        // bbox inflation on a real left column's last word is not mistaken for
        // a glyph crossing the gutter. `overlap_tol` (~ one body em) lets a
        // single straddling glyph slip past. ~keep
        let mut right_x_max = f32::MIN;
        let mut max_font = 0.0f32;
        for &i in &right {
            right_x_max = right_x_max.max(all_spans[i].bbox.right());
            max_font = max_font.max(all_spans[i].bbox.height.abs());
        }
        let overlap_tol = max_font.max(10.0);
        let full_width_left_rows = left
            .iter()
            .filter(|&&i| {
                let s = &all_spans[i];
                let nonws = s.text.chars().filter(|c| !c.is_whitespace()).count().max(1) as f32;
                let approx_char_width = (s.font_size * 0.45).max(2.5);
                s.bbox.left() + nonws * approx_char_width >= right_x_max - overlap_tol
            })
            .count();
        if full_width_left_rows >= 3 {
            // ≥ 3 left rows each blanket the right column ⇒ this is a table-row
            // slice, not a column gutter. Don't take the column cut; the
            // recursion falls back to a row (horizontal) split and reads the
            // table row-major. ~keep
            return None;
        }

        if self.cuts_label_value_rows(all_spans, lines, split_x) {
            return None;
        }

        if self.cuts_numeric_table_rows(all_spans, indices, lines, split_x) {
            return None;
        }

        let header = if header_in_rows {
            header
        } else {
            indices.iter().copied().filter(|&i| in_header[i]).collect()
        };
        Some(ColumnCut {
            header,
            header_in_rows,
            header_is_leading_row,
            left,
            right,
        })
    }

    /// True when the lowest y of the right side is at or above the highest y of the left side
    /// (page space, y up): the two sides share no rows and the right side is the upper block.
    /// `Rect::top` is the lower y edge and `Rect::bottom` the upper one. ~keep
    fn right_side_sits_above_left_side(all_spans: &[TextSpan], left: &[usize], right: &[usize]) -> bool {
        let left_box = union_bboxes(all_spans, left);
        let right_box = union_bboxes(all_spans, right);
        right_box.top() >= left_box.bottom()
    }

    /// True when the left side of the cut at `split_x` is no column but the body's own hanging
    /// strip: every left line is a short run (`LABEL_RUN_MAX_EM`), such as a reference label, a
    /// list marker or a lone word between two display formulas, and either at least
    /// `MIN_MARGIN_BODY_LINES` right-side lines start left of the cut, at the strip's own margin,
    /// or the strip is all markers
    /// (`is_label_marker`), `MIN_LABEL_VALUE_ROWS` or more, each on the baseline of the line it
    /// labels. A strip of decimal values or beside rows of numbers is a table's stub column,
    /// and one with a formula operator is a display formula's (NACA 1135 p. 32 read its table
    /// rows as one paragraph, NIST SP 800-22 p. 64 its numerator before `lim P(`); both keep
    /// their cut. A column's lines are long and never start inside the
    /// other column. Cutting read the strip before the whole body (NIST SP 800-22 p. 81 opened
    /// with `[1] [2] [3] [4]` and the "and" of a formula), so the caller falls back to a row
    /// cut, which reads each label with its line. `cuts_label_value_rows` leaves exact-baseline
    /// rows alone because two prose columns share baselines; a prose column line is not short.
    /// ~keep
    fn cuts_hanging_label_strip(
        all_spans: &[TextSpan],
        lines: &[Vec<usize>],
        left: &[usize],
        right: &[usize],
        split_x: f32,
    ) -> bool {
        let on_left = span_mask(all_spans.len(), left);
        let on_right = span_mask(all_spans.len(), right);
        let extent = |line: &[usize]| -> (f32, f32, f32, f32) {
            line.iter().fold((f32::MAX, f32::MIN, f32::MIN, 0.0f32), |acc, &i| {
                let span = &all_spans[i];
                (
                    acc.0.min(span.bbox.left()),
                    acc.1.max(span.bbox.right()),
                    acc.2.max(span.bbox.y),
                    acc.3.max(span.font_size),
                )
            })
        };
        let strip: Vec<&Vec<usize>> = lines
            .iter()
            .filter(|line| !line.is_empty() && line.iter().all(|&i| on_left[i]))
            .collect();
        let is_short = |line: &[usize]| {
            let (line_min, line_max, _, font) = extent(line);
            line_max - line_min < LABEL_RUN_MAX_EM * font
        };
        if strip.is_empty() || !strip.iter().all(|line| is_short(line)) {
            return false;
        }
        let text = |line: &[usize]| -> String {
            line.iter()
                .map(|&i| all_spans[i].text.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        };
        let body: Vec<&Vec<usize>> = lines
            .iter()
            .filter(|line| !line.is_empty() && line.iter().all(|&i| on_right[i]))
            .collect();
        // A table's stub column of values beside its data rows, a table whose short cells pair
        // up row by row across the cut, or the operator column of a display formula (`lim P(`
        // over `n→∞`), is read before what it stands beside, as a column is. A label strip's
        // labels sit beside long lines, and its lone words beside nothing. ~keep
        let data_values = strip.iter().filter(|line| is_decimal_value(&text(line))).count();
        let data_rows = body.iter().filter(|line| is_dense_numeric_line(&text(line))).count();
        let cell_rows = strip
            .iter()
            .filter(|line| {
                let y = extent(line).2;
                body.iter()
                    .any(|other| is_short(other) && (extent(other).2 - y).abs() <= XYCUT_LINE_Y_TOLERANCE_PTS)
            })
            .count();
        if data_values * 2 >= strip.len()
            || data_rows * 2 >= body.len()
            || cell_rows * 2 >= strip.len()
            || strip.iter().any(|line| is_formula_operator(&text(line)))
        {
            return false;
        }
        if body.iter().filter(|line| extent(line).0 < split_x).count() >= MIN_MARGIN_BODY_LINES {
            return true;
        }
        let labels = strip
            .iter()
            .filter(|line| {
                let text: String = line.iter().map(|&i| all_spans[i].text.as_str()).collect();
                let (_, _, y, _) = extent(line);
                is_label_marker(&text)
                    && body
                        .iter()
                        .any(|other| (extent(other).2 - y).abs() <= XYCUT_LINE_Y_TOLERANCE_PTS)
            })
            .count();
        labels == strip.len() && labels >= MIN_LABEL_VALUE_ROWS
    }

    /// True when the cut at `split_x` would separate short label/value pairs that share a
    /// row but sit a hair off each other's baseline (a key-value form, a numbered list's
    /// marker from its text, a table's row header from its cells): at least
    /// `MIN_LABEL_VALUE_ROWS` such rows have a left-side run and a right-side run, and most
    /// have one side narrower than `LABEL_RUN_MAX_EM`. Prose columns fail the width test --
    /// a column line is a full column wide -- so a real gutter is unaffected. Cutting here
    /// would read every label before any value, so the caller falls back to a row cut.
    /// Rows on one exact baseline are not counted: they were never joined by the line
    /// grouping either, and their handling is left as it was. `lines` is the region's
    /// `group_indices_into_lines`. ~keep
    fn cuts_label_value_rows(&self, all_spans: &[TextSpan], lines: &[Vec<usize>], split_x: f32) -> bool {
        let extent = |line: &[usize]| -> (f32, f32, f32, f32) {
            line.iter().fold((f32::MAX, f32::MIN, f32::MIN, 0.0f32), |acc, &i| {
                let span = &all_spans[i];
                (
                    acc.0.min(span.bbox.left()),
                    acc.1.max(span.bbox.right()),
                    acc.2.max(span.bbox.y),
                    acc.3.max(span.font_size),
                )
            })
        };
        let mut left_lines = 0usize;
        let mut right_lines = 0usize;
        for line in lines {
            let (line_min, line_max, _, _) = extent(line);
            if line_max <= split_x {
                left_lines += 1;
            } else if line_min >= split_x {
                right_lines += 1;
            }
        }
        let mut paired_rows = 0usize;
        let mut short_rows = 0usize;
        for pair in lines.windows(2) {
            let (left_min, left_max, left_y, left_font) = extent(&pair[0]);
            let (right_min, right_max, right_y, right_font) = extent(&pair[1]);
            let offset = (left_y - right_y).abs();
            if left_max > split_x || right_min < split_x || offset == 0.0 || offset > XYCUT_LINE_Y_TOLERANCE_PTS {
                continue;
            }
            paired_rows += 1;
            let narrow_side = (left_max - left_min).min(right_max - right_min);
            if narrow_side < LABEL_RUN_MAX_EM * left_font.max(right_font) {
                short_rows += 1;
            }
        }
        // Two columns of different leading meet within a point of each other's baseline by
        // chance now and then; a form pairs (nearly) every row. Require the pairs to cover at
        // least half of the sparser side's lines. ~keep
        paired_rows >= MIN_LABEL_VALUE_ROWS
            && short_rows * 5 >= paired_rows * 3
            && paired_rows * 2 >= left_lines.min(right_lines)
    }

    /// True when the cut at `split_x` would run between the cells of a numeric table's rows:
    /// at least `MIN_LABEL_VALUE_ROWS` rows have a number just right of the cut and, on the
    /// same baseline just left of it, another number or a short label, and such rows are most
    /// of the rows the cut separates. `cuts_label_value_rows` leaves exact-baseline rows alone
    /// because two prose columns share baselines; a prose line is neither a number nor short,
    /// so it never counts here. Cutting would read a table column by column (1602.03238 page
    /// 24 read the first value column before the second), so the caller falls back to a row
    /// cut. A table above a list in two columns shares the region with the list, whose rows can
    /// outnumber its own, so a run of `MIN_NUMERIC_TABLE_RUN` such rows is enough where a row cut can
    /// part the table from the list, which then gets its column cut. Without one the list would be read
    /// across its columns. `lines` is the region's `group_indices_into_lines`. ~keep
    fn cuts_numeric_table_rows(
        &self,
        all_spans: &[TextSpan],
        indices: &[usize],
        lines: &[Vec<usize>],
        split_x: f32,
    ) -> bool {
        let run = |line: &[usize]| -> (f32, f32, f32, f32, bool) {
            let (left, right, y, font) = line.iter().fold((f32::MAX, f32::MIN, f32::MIN, 0.0f32), |acc, &i| {
                let span = &all_spans[i];
                (
                    acc.0.min(span.bbox.left()),
                    acc.1.max(span.bbox.right()),
                    acc.2.max(span.bbox.y),
                    acc.3.max(span.font_size),
                )
            });
            let numeric = is_numeric_cell_run(line.iter().map(|&i| all_spans[i].text.as_str()));
            (left, right, y, font, numeric)
        };
        let mut paired_rows = 0usize;
        let mut numeric_rows = 0usize;
        let mut run_rows = 0usize;
        let mut longest_run = 0usize;
        for pair in lines.windows(2) {
            let (left_min, left_max, left_y, left_font, left_numeric) = run(&pair[0]);
            let (right_min, _, right_y, _, right_numeric) = run(&pair[1]);
            if left_max > split_x || right_min < split_x || (left_y - right_y).abs() > XYCUT_LINE_Y_TOLERANCE_PTS {
                continue;
            }
            paired_rows += 1;
            let left_is_cell = left_numeric || left_max - left_min < LABEL_RUN_MAX_EM * left_font;
            if right_numeric && left_is_cell {
                numeric_rows += 1;
                run_rows += 1;
                longest_run = longest_run.max(run_rows);
            } else {
                run_rows = 0;
            }
        }
        numeric_rows >= MIN_LABEL_VALUE_ROWS && numeric_rows * 5 >= paired_rows * 3
            || longest_run >= MIN_NUMERIC_TABLE_RUN && self.find_vertical_split_indexed(all_spans, indices).is_some()
    }

    /// Fallback column split: find the deepest trough between the two
    /// strongest density peaks. Used when the standard valley detection
    /// fails because narrow table-cell spans partially fill the gutter.
    ///
    /// Returns the split X coordinate (absolute, not relative to x_min) if
    /// a genuine trough exists — i.e., the minimum between the peaks is ≤
    /// 50% of the weaker peak density.
    fn find_split_between_peaks(&self, profile: &ProjectionProfile) -> Option<f32> {
        let density = &profile.density;
        let n = density.len();
        if n < 3 {
            return None;
        }

        // Smooth with a small box filter (window = min_valley_width) to
        // average out individual narrow peaks before finding mass centres. ~keep
        let smooth_window = (self.min_valley_width as usize).max(3);
        let half = smooth_window / 2;

        // Smooth into a reused thread-local buffer instead of a fresh `Vec` per
        // failed-valley node. Window-mean is unchanged. (Confirmed not a source
        // of the p.692 non-determinism: the buffer is cleared+refilled to exactly
        // `n` each call and never read out of range.) ~keep
        thread_local! {
            static SMOOTH_SCRATCH: std::cell::RefCell<Vec<f32>> =
                const { std::cell::RefCell::new(Vec::new()) };
        }
        SMOOTH_SCRATCH.with(|cell| {
            let mut smoothed = cell.borrow_mut();
            smoothed.clear();
            smoothed.extend((0..n).map(|i| {
                let s = i.saturating_sub(half);
                let e = (i + half + 1).min(n);
                let sum: f32 = density[s..e].iter().sum();
                sum / (e - s) as f32
            }));

            // Find the strongest peak in each half. Use `safe_float_cmp` for
            // NaN-safe total ordering — matches the comparator used elsewhere
            // in the reading-order code so `density` sentinel values can't
            // reach a `partial_cmp` that maps them to `Equal`. ~keep
            let mid = n / 2;
            let left_peak = (0..mid).max_by(|&a, &b| crate::utils::safe_float_cmp(smoothed[a], smoothed[b]))?;
            let right_peak = (mid..n).max_by(|&a, &b| crate::utils::safe_float_cmp(smoothed[a], smoothed[b]))?;

            if smoothed[left_peak] == 0.0 || smoothed[right_peak] == 0.0 {
                return None;
            }

            let search_start = left_peak.min(right_peak) + 1;
            let search_end = left_peak.max(right_peak);
            if search_start >= search_end {
                return None;
            }

            let trough_pos =
                (search_start..search_end).min_by(|&a, &b| crate::utils::safe_float_cmp(smoothed[a], smoothed[b]))?;

            let weaker_peak = smoothed[left_peak].min(smoothed[right_peak]);
            if smoothed[trough_pos] > weaker_peak * 0.5 {
                return None;
            }

            if trough_pos < self.min_valley_width as usize || trough_pos + self.min_valley_width as usize > n {
                return None;
            }

            Some(profile.x_min + trough_pos as f32)
        })
    }

    /// Find horizontal line (Y-axis) split using index-based partitioning.
    ///
    /// Returns `(above, below)` where `above` holds spans whose rectangle
    /// edge is at larger Y (higher on page in PDF coordinates) and must be
    /// processed first in reading order. PDF Spec ISO 32000-1:2008 §8.3.2.3
    /// defines the default user-space coordinate system with origin at the
    /// lower-left corner and Y increasing upward.
    fn find_vertical_split_indexed(
        &self,
        all_spans: &[TextSpan],
        indices: &[usize],
    ) -> Option<(Vec<usize>, Vec<usize>)> {
        let profile = self.vertical_projection_indexed(all_spans, indices)?;
        let (valley_start, valley_end, valley_width) = self.find_valley(&profile)?;

        if valley_width < self.min_valley_width {
            return None;
        }

        // Deepest point within the valley run, not its midpoint (GH#1763,
        // same fix as the horizontal split — see `deepest_valley_point`). ~keep
        let y_min = profile.y_min;
        let split_is_clear = |offset: f32| {
            let y = y_min + offset;
            !indices.iter().any(|&i| {
                let bbox = &all_spans[i].bbox;
                bbox.top() < y && y < bbox.bottom()
            })
        };
        let split_y = y_min + deepest_valley_point(&profile.density, valley_start, valley_end, &split_is_clear);

        // `Rect::top()` returns `self.y`, the SMALLER Y coordinate of the
        // normalized rectangle — the method name follows a screen-coordinate
        // convention (Y grows downward) but PDF user space has Y growing
        // upward, so in PDF terms `bbox.top()` is actually the LOWER edge of
        // the glyph's bounding box. The predicate `bbox.top() >= split_y`
        // therefore classifies a span into `above` only when its *lowest*
        // point is already above the split line, i.e. the entire span sits
        // above the cut. Since `split_y` is the midpoint of a horizontal
        // projection valley (an empty band by construction), spans should
        // not straddle it in practice -- and since GH#1763 the chosen point is
        // additionally checked against the real span extents, because a zero in
        // the profile does not by itself mean no glyphs are there. Any span that
        // still straddles (e.g. a tall header glyph whose ascenders dip into the
        // valley) falls into `below`. ~keep
        let (above, below): (Vec<usize>, Vec<usize>) =
            indices.iter().partition(|&&i| all_spans[i].bbox.top() >= split_y);

        if above.is_empty() || below.is_empty() {
            return None;
        }

        // Row (vertical) splits legitimately produce singleton top
        // partitions for lone headers/titles, so we accept down to 1
        // span per side. The column (horizontal) split is stricter since
        // single-span columns are almost always spurious. ~keep
        let min_side = (indices.len() / 10).max(1);
        if above.len() < min_side || below.len() < min_side {
            return None;
        }

        Some((above, below))
    }

    /// Calculate horizontal projection profile from indexed spans.
    fn horizontal_projection_indexed(&self, all_spans: &[TextSpan], indices: &[usize]) -> Option<ProjectionProfile> {
        if indices.is_empty() {
            return None;
        }

        let mut x_min = f32::MAX;
        let mut x_max = f32::MIN;
        let mut y_min = f32::MAX;
        let mut y_max = f32::MIN;

        for &i in indices {
            let span = &all_spans[i];
            x_min = x_min.min(span.bbox.left());
            x_max = x_max.max(span.bbox.right());
            y_min = y_min.min(span.bbox.top());
            y_max = y_max.max(span.bbox.bottom());
        }

        let width = (x_max - x_min).ceil() as usize;
        if width > MAX_PROJECTION_SIZE {
            tracing::warn!(
                width,
                max = MAX_PROJECTION_SIZE,
                "horizontal projection width exceeds MAX_PROJECTION_SIZE, skipping region (degenerate CTM?)"
            );
            return None;
        }
        let mut density = vec![0.0; width];

        // Text extractors frequently over-estimate span bbox widths
        // (trailing whitespace, stretched advance widths). That makes a
        // full-width projection falsely fill the inter-column gutter on
        // multi-column pages. We project each span's TEXT CORE footprint
        // anchored to its LEFT edge (where glyphs actually start), with
        // length proportional to character count. The left edge is
        // reliable; the right edge is not.
        //
        // Additionally, spans whose core width exceeds 55% of the region
        // width are full-width elements (section headers, figure captions,
        // table titles) that span both columns. Including them fills the
        // inter-column gutter in the density array and prevents valley
        // detection. They are excluded from the projection; the column
        // split boundary will still assign them correctly by left edge. ~keep
        let region_width = (x_max - x_min).max(1.0);
        for &i in indices {
            let span = &all_spans[i];
            let height = span.bbox.bottom() - span.bbox.top();
            let char_count = span.text.chars().filter(|c| !c.is_whitespace()).count().max(1);
            // 0.45em per char is a reasonable average across common PDF
            // fonts (Helvetica/Times/Arial at body size) and narrower
            // than the 0.5em advance used for monospace. ~keep
            let approx_char_width = (span.font_size * 0.45).max(2.5);
            let core_width = char_count as f32 * approx_char_width;
            let span_width = span.bbox.right() - span.bbox.left();
            if span_width > region_width * 0.55 {
                continue;
            }
            // Skip isolated single-character/digit spans (table cell values
            // like 'G', 'T', '1', 'A') that scatter across the full X range
            // and fill the column gutter in the density profile. Body text
            // spans always contain multiple characters. ~keep
            if char_count < 2 {
                continue;
            }
            let core_left = span.bbox.left();
            let core_right = (core_left + core_width).min(span.bbox.right());
            let x_start = (core_left - x_min).max(0.0).ceil() as usize;
            let x_end = (core_right - x_min).ceil() as usize;

            for j in x_start..x_end.min(width) {
                density[j] += height;
            }
        }

        Some(ProjectionProfile { density, x_min, y_min })
    }

    /// Calculate vertical projection profile from indexed spans.
    fn vertical_projection_indexed(&self, all_spans: &[TextSpan], indices: &[usize]) -> Option<ProjectionProfile> {
        if indices.is_empty() {
            return None;
        }

        let mut x_min = f32::MAX;
        let mut x_max = f32::MIN;
        let mut y_min = f32::MAX;
        let mut y_max = f32::MIN;

        for &i in indices {
            let span = &all_spans[i];
            x_min = x_min.min(span.bbox.left());
            x_max = x_max.max(span.bbox.right());
            y_min = y_min.min(span.bbox.top());
            y_max = y_max.max(span.bbox.bottom());
        }

        let height = (y_max - y_min).ceil() as usize;
        if height > MAX_PROJECTION_SIZE {
            tracing::warn!(
                height,
                max = MAX_PROJECTION_SIZE,
                "vertical projection height exceeds MAX_PROJECTION_SIZE, skipping region (degenerate CTM?)"
            );
            return None;
        }
        let mut density = vec![0.0; height];

        for &i in indices {
            let span = &all_spans[i];
            let y_start = (span.bbox.top() - y_min).max(0.0).ceil() as usize;
            let y_end = (span.bbox.bottom() - y_min).ceil() as usize;
            let w = span.bbox.right() - span.bbox.left();

            for j in y_start..y_end.min(height) {
                density[j] += w;
            }
        }

        Some(ProjectionProfile { density, x_min, y_min })
    }

    /// Find the widest valley (white space gap) in projection profile.
    ///
    /// Only considers INTERIOR valleys — gaps sandwiched between two
    /// non-empty regions. Leading/trailing empty bands (margin space
    /// outside the actual content extent) are ignored; they represent
    /// page margins, not column gutters, and picking them would produce
    /// meaningless splits.
    fn find_valley(&self, profile: &ProjectionProfile) -> Option<(usize, usize, f32)> {
        if profile.density.is_empty() {
            return None;
        }

        let peak = profile.density.iter().copied().fold(0.0, f32::max);

        if peak == 0.0 {
            return None;
        }

        let first_nonzero = profile.density.iter().position(|&d| d > 0.0)?;
        let last_nonzero = profile.density.iter().rposition(|&d| d > 0.0)?;

        let threshold = peak * self.valley_threshold;
        let mut valleys = Vec::new();
        let mut in_valley = false;
        let mut valley_start = 0;

        for (i, &density) in profile.density.iter().enumerate() {
            if density < threshold {
                if !in_valley {
                    valley_start = i;
                    in_valley = true;
                }
            } else if in_valley {
                valleys.push((valley_start, i));
                in_valley = false;
            }
        }

        if in_valley {
            valleys.push((valley_start, profile.density.len()));
        }

        // Merge adjacent interior valley segments separated by a narrow
        // bridge (≤ half the minimum valley width). A callout box or small
        // figure positioned in the column gutter creates a density bump
        // that splits what should be a single valley into two fragments.
        // Bridging re-joins them so the gap is still recognised as a
        // column boundary. ~keep
        let bridge_limit = (self.min_valley_width / 2.0).ceil() as usize;
        let interior: Vec<(usize, usize)> = valleys
            .into_iter()
            .filter(|&(start, end)| start > first_nonzero && end <= last_nonzero + 1)
            .collect();
        let mut merged: Vec<(usize, usize)> = Vec::with_capacity(interior.len());
        for seg in interior {
            if let Some(last) = merged.last_mut()
                && seg.0 <= last.1 + bridge_limit
            {
                last.1 = last.1.max(seg.1);
                continue;
            }
            merged.push(seg);
        }
        merged
            .into_iter()
            .map(|(start, end)| (start, end, (end - start) as f32))
            .max_by(|a, b| crate::utils::safe_float_cmp(a.2, b.2))
    }

    /// Test-only wrapper exposing `deepest_valley_point` (a free function)
    /// as an associated fn so tests can call it the same way as the other
    /// `#[cfg(test)]` wrappers in this file.
    #[cfg(test)]
    fn deepest_point_wrapper(density: &[f32], start: usize, end: usize) -> f32 {
        deepest_valley_point(density, start, end, &|_| true)
    }

    /// As [`Self::deepest_point_wrapper`], but with the span-straddle check the real
    /// callers supply, so a test can pin that a candidate cutting a span is rejected.
    #[cfg(test)]
    fn deepest_point_wrapper_checked(
        density: &[f32],
        start: usize,
        end: usize,
        split_is_clear: &dyn Fn(f32) -> bool,
    ) -> f32 {
        deepest_valley_point(density, start, end, split_is_clear)
    }

    /// Old (pre-GH#1763) split-point formula, kept only so the fixed
    /// behaviour can be asserted against what the bug used to produce. ~keep
    #[cfg(test)]
    fn legacy_valley_midpoint(start: usize, end: usize) -> f32 {
        (start + end) as f32 / 2.0
    }

    /// Test-only wrapper for horizontal projection on a contiguous slice.
    #[cfg(test)]
    fn horizontal_projection(&self, spans: &[TextSpan]) -> Option<ProjectionProfile> {
        let indices: Vec<usize> = (0..spans.len()).collect();
        self.horizontal_projection_indexed(spans, &indices)
    }

    /// Test-only wrapper for vertical projection on a contiguous slice.
    #[cfg(test)]
    fn vertical_projection(&self, spans: &[TextSpan]) -> Option<ProjectionProfile> {
        let indices: Vec<usize> = (0..spans.len()).collect();
        self.vertical_projection_indexed(spans, &indices)
    }

    /// Sort spans in reading order (top-to-bottom, left-to-right).
    #[cfg(test)]
    fn sort_spans<'a>(&self, spans: &'a [TextSpan]) -> Vec<&'a TextSpan> {
        let mut sorted: Vec<_> = spans.iter().collect();

        crate::layout::column_tail::sort_by_exact_y_reading_order(
            &mut sorted,
            |span| span.reading_order_y(),
            |span| span.bbox.x,
            |span| span.wmode != 0,
            |span| !span.text.trim().is_empty(),
        );

        sorted
    }

    /// Sort indices in reading order (top-to-bottom, left-to-right).
    ///
    /// Uses [`crate::utils::row_aware_span_cmp`]'s row-banded baseline
    /// comparator rather than a strict `bbox.top()` sort (GH#1600). A
    /// subscript or superscript run shares its base run's baseline
    /// (`bbox.y`) to within a fraction of a point but is drawn in a
    /// visibly smaller font, so its `top()` (`y + height`) differs from
    /// the base run's by roughly the height difference — several points,
    /// comfortably more than any OTHER same-row cell's `top()` gap. A
    /// strict `top()` sort therefore treats the subscript as a separate,
    /// lower "line" and can insert an unrelated same-row cell between a
    /// base glyph and its own subscript. `row_aware_span_cmp` quantizes Y
    /// into `ROW_BAND_TOLERANCE_PT`-wide bands before comparing, so runs
    /// sharing a baseline band stay ordered by X regardless of height. ~keep
    fn sort_indices(&self, all_spans: &[TextSpan], indices: &[usize]) -> Vec<usize> {
        if let Some(lines) = source_stepped_prose_lines(all_spans, indices) {
            return lines.into_iter().flatten().collect();
        }
        let mut sorted: Vec<usize> = indices.to_vec();
        crate::layout::column_tail::sort_by_reading_order(
            &mut sorted,
            |&index| all_spans[index].reading_order_y(),
            |&index| all_spans[index].bbox.x,
            |&index| all_spans[index].wmode != 0,
            |&index| !all_spans[index].text.trim().is_empty(),
        );
        sorted
    }
}

/// Internal projection profile representation.
struct ProjectionProfile {
    /// Density values (height or width accumulated per bin)
    density: Vec<f32>,

    /// Origin coordinates
    x_min: f32,
    y_min: f32,
}

impl ReadingOrderStrategy for XYCutStrategy {
    fn apply(&self, spans: Vec<TextSpan>, context: &ReadingOrderContext) -> Result<Vec<OrderedTextSpan>> {
        Ok(self.order_spans(spans, context.column_gutter))
    }

    fn name(&self) -> &'static str {
        "XYCutStrategy"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Rect;

    fn make_span(x: f32, y: f32, width: f32, height: f32) -> TextSpan {
        make_span_text(x, y, width, height, "test", 12.0)
    }

    /// Ten rows of two columns, then `page_rows` full-width rows below them.
    fn two_columns_over_page_rows(left: &str, right: &str, page_row: &str, page_rows: usize) -> Vec<TextSpan> {
        let mut spans = Vec::new();
        for row in 0..10 {
            let y = 700.0 - row as f32 * 14.0;
            spans.push(make_span_text(60.0, y, 200.0, 11.0, &format!("{left} {row}"), 11.0));
            spans.push(make_span_text(320.0, y, 200.0, 11.0, &format!("{right} {row}"), 11.0));
        }
        for row in 0..page_rows {
            let y = 500.0 - row as f32 * 14.0;
            spans.push(make_span_text(60.0, y, 460.0, 11.0, &format!("{page_row} {row}"), 11.0));
        }
        spans
    }

    fn column_block_xs(spans: &[TextSpan]) -> Vec<f32> {
        let block: Vec<usize> = (0..20).collect();
        XYCutStrategy::new()
            .partition_indexed(spans, &block)
            .into_iter()
            .flatten()
            .map(|index| spans[index].bbox.x)
            .collect()
    }

    #[test]
    fn a_left_to_right_block_on_a_right_to_left_page_reads_its_left_column_first() {
        let spans = two_columns_over_page_rows(
            "a line in the left column of it",
            "a line in the right column of it",
            "שורה ברוחב מלא של המסמך הזה שנכתב כולו בעברית מימין לשמאל",
            30,
        );

        assert_eq!(column_block_xs(&spans), [[60.0_f32; 10], [320.0_f32; 10]].concat());
    }

    #[test]
    fn a_right_to_left_block_on_a_left_to_right_page_reads_its_right_column_first() {
        let spans = two_columns_over_page_rows(
            "שורה בטור השמאלי של המסמך הזה",
            "שורה בטור הימני של המסמך הזה",
            "a full width line of a page that is written left to right in English",
            30,
        );

        assert_eq!(column_block_xs(&spans), [[320.0_f32; 10], [60.0_f32; 10]].concat());
    }

    #[test]
    fn a_right_to_left_page_reads_its_right_column_first() {
        let mut spans = Vec::new();
        for row in 0..10 {
            let y = 700.0 - row as f32 * 14.0;
            let left = format!("שורה בטור השמאלי של המסמך הזה {row}");
            let right = format!("שורה בטור הימני של המסמך הזה {row}");
            spans.push(make_span_text(60.0, y, 200.0, 11.0, &left, 11.0));
            spans.push(make_span_text(320.0, y, 200.0, 11.0, &right, 11.0));
        }

        let xs: Vec<f32> = XYCutStrategy::new()
            .partition_region(&spans, Some(290.0))
            .into_iter()
            .flatten()
            .map(|span| span.bbox.x)
            .collect();

        assert_eq!(xs, [[320.0_f32; 10], [60.0_f32; 10]].concat());
    }

    /// Like make_span but with realistic body-text density (~72 non-whitespace chars
    /// at 12pt, matching a full Letter-width column). Used when is_single_column_region
    /// must correctly identify a wide single-column page as not multi-column.
    fn make_body_span(x: f32, y: f32, width: f32, height: f32) -> TextSpan {
        // 72 non-whitespace characters at 12pt → core_width = 72 × 5.4 = 388.8pt
        // which is 83% of a 468pt column — enough to pass the 80% dense check. ~keep
        let text = "abcdefghijklmnopqrstuvwxyz".repeat(3); // 78 non-whitespace chars ~keep
        make_span_text(x, y, width, height, &text, 12.0)
    }

    fn make_span_text(x: f32, y: f32, width: f32, height: f32, text: &str, font_size: f32) -> TextSpan {
        use crate::layout::{Color, FontWeight};

        TextSpan {
            provenance: None,
            text_rise: 0.0,
            artifact_type: None,
            text: text.to_string(),
            bbox: Rect::new(x, y, width, height),
            font_size,
            font_name: "Arial".into(),
            font_weight: FontWeight::Normal,
            is_italic: false,
            is_monospace: false,
            color: Color { r: 0.0, g: 0.0, b: 0.0 },
            mcid: None,
            mcid_scope: None,
            sequence: 0,
            split_boundary_before: false,
            offset_semantic: false,
            char_spacing: 0.0,
            word_spacing: 0.0,
            horizontal_scaling: 100.0,
            primary_detected: false,
            char_widths: vec![],
            char_x_offsets: Vec::new(),
            heading_level: None,
            rotation_degrees: 0.0,
            wmode: 0,
            rtl_draw_logical: false,
            ligature_glyph: false,
            sheared: false,
            mirrored: false,
            page_rotation_applied: 0,
            ink_extent: None,
            style: None,
            inferred_space_offsets: Vec::new(),
        }
    }

    /// GH#2925: a superscript sorts into a `y` bucket of its own, so the gap it fills read as a
    /// break and an inline equation tore the sentence around it into two lines.
    #[test]
    fn a_script_filling_a_gap_keeps_the_line_whole_gh2925() {
        let spans = vec![
            make_span_text(59.0, 643.4, 100.0, 10.0, "Where e", 10.0),
            make_span_text(162.0, 647.0, 7.0, 7.0, "iθ", 7.0),
            make_span_text(172.0, 643.4, 100.0, 10.0, "symbolize the amplitude", 10.0),
        ];
        let indices: Vec<usize> = (0..spans.len()).collect();
        let lines = group_lines(&spans, &indices, true);
        assert!(
            lines.iter().any(|line| line.contains(&0) && line.contains(&2)),
            "the sentence must stay one line: {lines:?}"
        );

        let without_script = vec![spans[0].clone(), spans[2].clone()];
        let lines = group_lines(&without_script, &[0, 1], true);
        assert_eq!(
            lines.len(),
            2,
            "a gap with no script in it still breaks the line: {lines:?}"
        );
        let lines = group_lines(&spans, &indices, false);
        assert!(
            !lines.iter().any(|line| line.contains(&0) && line.contains(&2)),
            "ordinary line grouping is unchanged: {lines:?}"
        );
    }

    fn bridged(script_font: f32, script_width: f32, next_left: f32) -> bool {
        let spans = vec![
            make_span_text(59.0, 643.4, 100.0, 10.0, "Where e", 10.0),
            make_span_text(162.0, 647.0, script_width, 7.0, "iθ", script_font),
            make_span_text(next_left, 643.4, 100.0, 10.0, "symbolize the amplitude", 10.0),
        ];
        let indices: Vec<usize> = (0..spans.len()).collect();
        group_lines(&spans, &indices, true)
            .iter()
            .any(|line| line.contains(&0) && line.contains(&2))
    }

    #[test]
    fn a_script_larger_than_the_ratio_does_not_bridge_a_gap_gh2925() {
        assert!(bridged(7.0, 7.0, 172.0));
        assert!(!bridged(9.0, 7.0, 172.0));
    }

    #[test]
    fn a_gap_wider_than_the_script_plus_remainder_is_not_bridged_gh2925() {
        assert!(bridged(7.0, 7.0, 172.0));
        assert!(!bridged(7.0, 7.0, 180.0));
    }

    #[test]
    fn a_small_span_in_a_column_gutter_neither_bridges_nor_adds_a_straddling_line_gh2925() {
        let strategy = XYCutStrategy::new();
        let mut spans = Vec::new();
        for row in 0..4 {
            let y = 700.0 - row as f32 * 12.0;
            spans.push(make_span_text(40.0, y, 100.0, 10.0, "left column prose", 10.0));
            spans.push(make_span_text(156.0, y + 3.0, 7.0, 7.0, "n", 7.0));
            spans.push(make_span_text(172.0, y, 100.0, 10.0, "right column prose", 10.0));
        }
        let indices: Vec<usize> = (0..spans.len()).collect();
        let lines = group_lines(&spans, &indices, true);
        assert!(
            !lines.iter().any(|line| line.contains(&0) && line.contains(&2)),
            "a 16pt gutter with a small span in it is still a break: {lines:?}"
        );
        assert_eq!(strategy.straddling_line_count(&spans, &indices, 156.0), 0);
    }

    #[test]
    fn a_script_off_the_line_by_more_than_an_em_does_not_bridge_gh2925() {
        let spans = vec![
            make_span_text(59.0, 643.4, 100.0, 10.0, "Where e", 10.0),
            make_span_text(162.0, 665.0, 7.0, 7.0, "iθ", 7.0),
            make_span_text(172.0, 643.4, 100.0, 10.0, "symbolize the amplitude", 10.0),
        ];
        let indices: Vec<usize> = (0..spans.len()).collect();
        let lines = group_lines(&spans, &indices, true);
        assert!(!lines.iter().any(|line| line.contains(&0) && line.contains(&2)));
    }

    /// The gap is 159..172 (13 pt, past the 10 pt line break). A script of `width` starting at `left`
    /// bridges it only when it lies within the gap, give or take the 1 pt slack.
    fn bridged_script(left: f32, width: f32, font_size: f32) -> bool {
        let spans = vec![
            make_span_text(59.0, 643.4, 100.0, 10.0, "Where e", 10.0),
            make_span_text(left, 647.0, width, 7.0, "iθ", font_size),
            make_span_text(172.0, 643.4, 100.0, 10.0, "symbolize the amplitude", 10.0),
        ];
        let indices: Vec<usize> = (0..spans.len()).collect();
        group_lines(&spans, &indices, true)
            .iter()
            .any(|line| line.contains(&0) && line.contains(&2))
    }

    #[test]
    fn a_script_left_of_the_gap_does_not_bridge_it_gh2925() {
        assert!(bridged_script(162.0, 7.0, 7.0));
        assert!(!bridged_script(150.0, 7.0, 7.0));
    }

    #[test]
    fn a_script_right_of_the_gap_does_not_bridge_it_gh2925() {
        assert!(bridged_script(162.0, 7.0, 7.0));
        assert!(!bridged_script(170.0, 7.0, 7.0));
    }

    /// A script 0.5 pt out of the gap still bridges it; one 1.5 pt out does not.
    #[test]
    fn a_script_bridges_a_gap_only_within_one_point_of_its_edges_gh2925() {
        assert!(bridged_script(158.5, 7.0, 7.0), "0.5 pt left of the gap");
        assert!(bridged_script(165.5, 7.0, 7.0), "0.5 pt right of the gap");
        assert!(!bridged_script(157.5, 7.0, 7.0), "1.5 pt left of the gap");
        assert!(!bridged_script(166.5, 7.0, 7.0), "1.5 pt right of the gap");
    }

    #[test]
    fn should_bridge_a_script_at_either_exact_gap_edge() {
        assert!(bridged_script(158.0, 7.0, 7.0), "1 pt left of the gap");
        assert!(bridged_script(166.0, 7.0, 7.0), "1 pt right of the gap");
        assert!(!bridged_script(157.875, 7.0, 7.0), "more than 1 pt left");
        assert!(!bridged_script(166.125, 7.0, 7.0), "more than 1 pt right");
    }

    #[test]
    fn should_bridge_a_subscript_only_within_one_em_of_the_baseline() {
        for (y, expected) in [(90.0, true), (89.875, false)] {
            let script = make_span_text(162.0, y, 7.0, 7.0, "i", 7.0);
            assert_eq!(script_fills_gap(&[script], &[0], (159.0, 172.0), 100.0, 10.0), expected);
        }
    }

    #[test]
    fn script_sized_spans_keeps_every_span_a_line_of_the_region_could_take_as_a_script() {
        let fonts = [10.0, 7.0, 12.0, 9.0, 0.0, f32::NAN, 9.7];
        let spans: Vec<TextSpan> = fonts
            .iter()
            .map(|&font| make_span_text(0.0, 0.0, 5.0, 5.0, "x", font))
            .collect();
        let indices = [6, 5, 4, 3, 2, 1, 0];
        assert_eq!(script_sized_spans(&spans, &indices), vec![3, 1]);

        for &line_font in &fonts {
            for &i in &indices {
                let fills = script_fills_gap(&spans, &[i], (-1.0, 6.0), 0.0, line_font);
                assert!(
                    !fills || script_sized_spans(&spans, &indices).contains(&i),
                    "span {i} is a script beside a {line_font} pt line but was not collected"
                );
            }
        }
    }

    #[test]
    fn a_zero_size_span_in_the_gap_does_not_bridge_it_gh2925() {
        assert!(bridged_script(162.0, 7.0, 7.0));
        assert!(!bridged_script(162.0, 7.0, 0.0));
    }

    #[test]
    fn a_line_bridged_by_an_inline_script_is_a_straddling_line_gh2925() {
        let strategy = XYCutStrategy::new();
        let spans = vec![
            make_span_text(59.0, 643.4, 100.0, 10.0, "Where e", 10.0),
            make_span_text(162.0, 647.0, 7.0, 7.0, "iθ", 7.0),
            make_span_text(172.0, 643.4, 100.0, 10.0, "symbolize the amplitude", 10.0),
        ];
        let indices: Vec<usize> = (0..spans.len()).collect();
        assert_eq!(strategy.straddling_line_count(&spans, &indices, 165.0), 1);
        let without_script = [0, 2];
        assert_eq!(strategy.straddling_line_count(&spans, &without_script, 165.0), 0);
    }

    #[test]
    fn column_split_should_decline_when_two_prose_lines_cross_the_gutter() {
        let strategy = XYCutStrategy::new();
        let mut spans: Vec<_> = [300.0, 280.0, 260.0]
            .into_iter()
            .flat_map(|y| {
                [
                    make_span_text(40.0, y, 100.0, 10.0, "left column body text", 10.0),
                    make_span_text(200.0, y, 100.0, 10.0, "right column body text", 10.0),
                ]
            })
            .collect();
        for y in [240.0, 220.0] {
            spans.push(make_span_text(40.0, y, 230.0, 10.0, "A note across both columns", 10.0));
        }

        assert_eq!(
            strategy.find_horizontal_split_indexed(&spans, &[0, 1, 2, 3, 4, 5, 6]),
            Some((vec![0, 2, 4, 6], vec![1, 3, 5]))
        );
        assert_eq!(
            strategy.find_horizontal_split_indexed(&spans, &[0, 1, 2, 3, 4, 5, 6, 7]),
            None
        );
    }

    #[test]
    fn column_split_keeps_the_cut_below_a_centred_title_block_gh3446() {
        let strategy = XYCutStrategy::new();
        let mut spans = vec![
            make_span_text(95.0, 360.0, 200.0, 12.0, &"T".repeat(30), 12.0),
            make_span_text(95.0, 344.0, 200.0, 10.0, &"a".repeat(44), 10.0),
        ];
        for y in [300.0, 288.0, 276.0, 264.0] {
            spans.push(make_span_text(40.0, y, 150.0, 10.0, &"l".repeat(33), 10.0));
            spans.push(make_span_text(215.0, y, 135.0, 10.0, &"r".repeat(30), 10.0));
        }
        let indices: Vec<usize> = (0..spans.len()).collect();

        assert_eq!(
            strategy.find_horizontal_split_indexed(&spans, &indices),
            Some((vec![0, 1, 2, 4, 6, 8], vec![3, 5, 7, 9]))
        );
    }

    #[test]
    fn column_split_declines_when_prose_crosses_the_gutter_between_column_lines_gh3446() {
        let strategy = XYCutStrategy::new();
        let build = |with_prose: bool| {
            let mut spans = vec![make_span_text(95.0, 360.0, 200.0, 12.0, &"T".repeat(30), 12.0)];
            for y in [300.0, 288.0] {
                spans.push(make_span_text(40.0, y, 150.0, 10.0, &"l".repeat(33), 10.0));
                spans.push(make_span_text(215.0, y, 135.0, 10.0, &"r".repeat(30), 10.0));
            }
            if with_prose {
                for y in [276.0, 264.0] {
                    spans.push(make_span_text(40.0, y, 310.0, 10.0, &"n".repeat(68), 10.0));
                }
            }
            for y in [252.0, 240.0] {
                spans.push(make_span_text(40.0, y, 150.0, 10.0, &"l".repeat(33), 10.0));
                spans.push(make_span_text(215.0, y, 135.0, 10.0, &"r".repeat(30), 10.0));
            }
            spans
        };
        let cut = |spans: &[TextSpan]| {
            let indices: Vec<usize> = (0..spans.len()).collect();
            strategy.find_horizontal_split_indexed(spans, &indices)
        };

        assert_eq!(cut(&build(true)), None);
        assert!(cut(&build(false)).is_some(), "without the prose the columns are cut");
    }

    fn text_of(len: usize, ch: char) -> String {
        ch.to_string().repeat(len)
    }

    /// Two body columns of `rows` lines each, tops at `first_y` stepping down by `pitch`:
    /// the left at x 54..290, the right at x 322..558. Returns (left span ids, right span ids).
    fn push_columns(spans: &mut Vec<TextSpan>, first_y: f32, rows: usize, pitch: f32) -> (Vec<usize>, Vec<usize>) {
        let (mut left, mut right) = (Vec::new(), Vec::new());
        for row in 0..rows {
            let y = first_y - pitch * row as f32;
            left.push(spans.len());
            spans.push(make_span_text(54.0, y, 236.0, 8.4, &text_of(52, 'l'), 8.5));
            right.push(spans.len());
            spans.push(make_span_text(322.0, y, 236.0, 8.4, &text_of(51, 'r'), 8.5));
        }
        (left, right)
    }

    /// The p5753 shape of GH#3446: a title over four author columns, affiliation rows of cells
    /// and an email row, then two body columns. The header rows cross no gutter except the
    /// title and the first email line, and no row but those is a column row.
    #[test]
    fn column_split_reads_four_author_columns_before_the_body_columns_gh3446() {
        let strategy = XYCutStrategy::new();
        let mut spans = vec![
            make_span_text(57.0, 690.0, 498.0, 22.0, &text_of(60, 'T'), 19.9),
            make_span_text(129.0, 670.0, 356.0, 22.0, &text_of(44, 'T'), 19.9),
        ];
        let mut header: Vec<usize> = vec![0, 1];
        let rows: [(f32, &[(f32, f32)]); 4] = [
            (645.0, &[(93.0, 57.0), (216.0, 58.0), (348.0, 41.0), (471.0, 39.0)]),
            (630.0, &[(72.0, 100.0), (198.0, 93.0), (322.0, 93.0), (453.0, 76.0)]),
            (618.0, &[(72.0, 100.0), (196.0, 98.0), (319.0, 98.0), (467.0, 48.0)]),
            (606.0, &[(189.0, 227.0), (450.0, 82.0)]),
        ];
        for (y, cells) in rows {
            for &(x, width) in cells {
                header.push(spans.len());
                spans.push(make_span_text(x, y, width, 13.7, &text_of(14, 'h'), 11.5));
            }
        }
        let (left, right) = push_columns(&mut spans, 575.0, 6, 11.0);
        let indices: Vec<usize> = (0..spans.len()).collect();

        let cut = strategy
            .find_column_cut(&spans, &indices, None, false)
            .expect("the columns are cut below the header");
        assert_eq!((cut.header, cut.left, cut.right), (header, left, right));
    }

    /// The p1166 shape of GH#3446: author and affiliation lines carry raised dagger marks, set
    /// as spans of their own a few points above the baseline.
    #[test]
    fn column_split_reads_a_daggered_author_block_before_the_body_columns_gh3446() {
        let strategy = XYCutStrategy::new();
        let mut spans = vec![
            make_span_text(69.0, 690.0, 475.0, 16.0, &text_of(60, 'T'), 14.3),
            make_span_text(169.0, 670.0, 276.0, 16.0, &text_of(40, 'T'), 14.3),
        ];
        let mut header: Vec<usize> = vec![0, 1];
        let lines: [(f32, f32, f32); 3] = [(137.0, 340.0, 250.0), (221.0, 170.0, 330.0), (133.0, 350.0, 389.0)];
        for (index, &(x, width, dagger_x)) in lines.iter().enumerate() {
            let y = 640.0 - 14.0 * index as f32;
            header.push(spans.len());
            spans.push(make_span_text(x, y, width, 11.2, &text_of(50, 'a'), 11.96));
            header.push(spans.len());
            spans.push(make_span_text(dagger_x, y + 2.2, 4.4, 7.5, "\u{2020}", 11.96));
        }
        let (left, right) = push_columns(&mut spans, 600.0, 16, 11.0);
        let indices: Vec<usize> = (0..spans.len()).collect();

        let cut = strategy
            .find_column_cut(&spans, &indices, None, false)
            .expect("the columns are cut below the header");
        assert_eq!((cut.header, cut.left, cut.right), (header, left, right));
    }

    /// An abstract set across the page above two columns is a header too: read first, whole.
    #[test]
    fn column_split_reads_a_page_wide_abstract_before_the_body_columns_gh3446() {
        let strategy = XYCutStrategy::new();
        let mut spans = vec![make_span_text(150.0, 700.0, 300.0, 14.0, &text_of(30, 'T'), 14.0)];
        let mut header = vec![0];
        for row in 0..3 {
            header.push(spans.len());
            spans.push(make_span_text(
                54.0,
                680.0 - 10.0 * row as f32,
                504.0,
                8.4,
                &text_of(105, 'a'),
                8.5,
            ));
        }
        let (left, right) = push_columns(&mut spans, 640.0, 6, 11.0);
        let indices: Vec<usize> = (0..spans.len()).collect();

        let cut = strategy
            .find_column_cut(&spans, &indices, None, false)
            .expect("the columns are cut below the header");
        assert_eq!((cut.header, cut.left, cut.right), (header, left, right));
    }

    /// The SF298 shape: label rows of cells and two unrelated captions at the bottom of a form
    /// are not columns, so lines crossing the gutter above them keep the cut refused.
    #[test]
    fn column_split_declines_a_form_whose_bottom_rows_are_not_columns_gh3446() {
        let strategy = XYCutStrategy::new();
        let build = |with_crossing: bool| {
            let mut spans = Vec::new();
            if with_crossing {
                for y in [700.0, 688.0] {
                    spans.push(make_span_text(40.0, y, 520.0, 8.0, &text_of(110, 'U'), 8.0));
                }
            }
            for y in [660.0, 648.0] {
                for x in [40.0, 220.0, 400.0] {
                    spans.push(make_span_text(x, y, 100.0, 8.0, &text_of(20, 'c'), 8.0));
                }
            }
            spans.push(make_span_text(40.0, 600.0, 180.0, 8.0, &text_of(36, 'n'), 8.0));
            spans.push(make_span_text(380.0, 600.0, 170.0, 8.0, &text_of(34, 's'), 8.0));
            spans
        };
        let cut = |spans: &[TextSpan]| {
            let indices: Vec<usize> = (0..spans.len()).collect();
            strategy.find_horizontal_split_indexed(spans, &indices)
        };

        assert_eq!(cut(&build(true)), None);
        assert!(
            cut(&build(false)).is_some(),
            "without the crossing lines the cut stands"
        );
    }

    /// Three columns under a centred title: the cut may fall at either gutter, and the title
    /// stays with the columns it crosses rather than being torn from them.
    #[test]
    fn column_split_keeps_a_centred_title_with_three_columns_gh3446() {
        let strategy = XYCutStrategy::new();
        let mut spans = vec![
            make_span_text(150.0, 700.0, 300.0, 16.0, &text_of(30, 'T'), 14.0),
            make_span_text(200.0, 680.0, 200.0, 12.0, &text_of(24, 'a'), 10.0),
        ];
        for row in 0..6 {
            let y = 640.0 - 11.0 * row as f32;
            for x in [40.0, 235.0, 430.0] {
                spans.push(make_span_text(x, y, 150.0, 8.4, &text_of(40, 'c'), 8.5));
            }
        }
        let indices: Vec<usize> = (0..spans.len()).collect();

        let cut = strategy
            .find_column_cut(&spans, &indices, None, false)
            .expect("a gutter between the columns is cut once the title is read first");
        assert_eq!(cut.header, Vec::<usize>::new());
        assert_eq!(cut.left, vec![0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15, 17, 18]);
        assert_eq!(cut.right, vec![4, 7, 10, 13, 16, 19]);
    }

    /// A header line as wide as a table row must not trip the table-row guard.
    #[test]
    fn column_split_ignores_wide_header_lines_in_the_table_row_guard_gh3446() {
        let strategy = XYCutStrategy::new();
        let mut spans = Vec::new();
        let mut header = Vec::new();
        for y in [700.0, 688.0, 676.0] {
            header.push(spans.len());
            spans.push(make_span_text(70.0, y, 250.0, 10.0, &text_of(60, 'T'), 10.0));
        }
        let (mut left, mut right) = (Vec::new(), Vec::new());
        for row in 0..8 {
            let y = 640.0 - 11.0 * row as f32;
            left.push(spans.len());
            spans.push(make_span_text(54.0, y, 140.0, 8.4, &text_of(30, 'l'), 8.5));
            right.push(spans.len());
            spans.push(make_span_text(215.0, y, 135.0, 8.4, &text_of(30, 'r'), 8.5));
        }
        let indices: Vec<usize> = (0..spans.len()).collect();

        let cut = strategy
            .find_column_cut(&spans, &indices, None, false)
            .expect("header lines are not table rows");
        assert_eq!((cut.header, cut.left, cut.right), (header, left, right));
    }

    /// Crossing lines below an existing column start are not a header: reading them before the
    /// upper right-column lines would reorder the page, so the cut stays refused.
    #[test]
    fn column_split_declines_crossing_lines_below_an_existing_column_start_gh3446() {
        let strategy = XYCutStrategy::new();
        let build = |with_crossing: bool| {
            let mut spans = Vec::new();
            for y in [400.0, 388.0] {
                spans.push(make_span_text(322.0, y, 236.0, 8.4, &text_of(51, 'r'), 8.5));
            }
            if with_crossing {
                for y in [370.0, 358.0] {
                    spans.push(make_span_text(60.0, y, 480.0, 8.4, &text_of(100, 'p'), 8.5));
                }
            }
            for row in 0..8 {
                let y = 330.0 - 11.0 * row as f32;
                spans.push(make_span_text(54.0, y, 236.0, 8.4, &text_of(52, 'l'), 8.5));
                spans.push(make_span_text(322.0, y, 236.0, 8.4, &text_of(51, 'r'), 8.5));
            }
            spans
        };
        let cut = |spans: &[TextSpan]| {
            let indices: Vec<usize> = (0..spans.len()).collect();
            strategy.find_column_cut(spans, &indices, None, false)
        };

        assert!(cut(&build(true)).is_none());
        assert!(
            cut(&build(false)).is_some(),
            "without the crossing lines the cut stands"
        );
    }

    /// Crossing prose between established body columns still refuses the cut (GH#2110).
    #[test]
    fn column_split_declines_crossing_lines_inside_the_body_columns_gh3446() {
        let strategy = XYCutStrategy::new();
        let build = |with_crossing: bool| {
            let mut spans = vec![make_span_text(150.0, 700.0, 300.0, 16.0, &text_of(30, 'T'), 14.0)];
            spans.push(make_span_text(150.0, 680.0, 300.0, 16.0, &text_of(30, 'T'), 14.0));
            for row in 0..8 {
                let y = 640.0 - 11.0 * row as f32;
                if with_crossing && (row == 4 || row == 5) {
                    spans.push(make_span_text(60.0, y, 480.0, 8.4, &text_of(100, 'p'), 8.5));
                    continue;
                }
                spans.push(make_span_text(54.0, y, 236.0, 8.4, &text_of(52, 'l'), 8.5));
                spans.push(make_span_text(322.0, y, 236.0, 8.4, &text_of(51, 'r'), 8.5));
            }
            spans
        };
        let cut = |spans: &[TextSpan]| {
            let indices: Vec<usize> = (0..spans.len()).collect();
            strategy.find_column_cut(spans, &indices, None, false)
        };

        assert!(cut(&build(true)).is_none());
        assert!(
            cut(&build(false)).is_some(),
            "without the crossing lines the cut stands"
        );
    }

    /// One author cell per side above a crossing affiliation line is a header, not the body.
    #[test]
    fn column_split_reads_two_authors_and_their_affiliation_before_the_columns_gh3446() {
        let strategy = XYCutStrategy::new();
        let mut spans = vec![
            make_span_text(70.0, 700.0, 460.0, 16.0, &text_of(60, 'T'), 14.0),
            make_span_text(120.0, 680.0, 360.0, 16.0, &text_of(46, 'T'), 14.0),
            make_span_text(80.0, 660.0, 100.0, 12.0, &text_of(14, 'a'), 11.0),
            make_span_text(432.0, 660.0, 100.0, 12.0, &text_of(14, 'a'), 11.0),
            make_span_text(150.0, 645.0, 300.0, 10.0, &text_of(70, 'f'), 9.0),
        ];
        let (left, right) = push_columns(&mut spans, 620.0, 8, 11.0);
        let indices: Vec<usize> = (0..spans.len()).collect();

        let cut = strategy
            .find_column_cut(&spans, &indices, None, false)
            .expect("the affiliation line belongs to the header");
        assert_eq!((cut.header, cut.left, cut.right), (vec![0, 1, 2, 3, 4], left, right));
    }

    /// Short headings, one per column, stay ahead of their own column rather than joining the
    /// page header.
    #[test]
    fn column_split_keeps_short_column_headings_with_their_columns_gh3446() {
        let strategy = XYCutStrategy::new();
        let mut spans = vec![
            make_span_text(70.0, 700.0, 460.0, 16.0, &text_of(60, 'T'), 14.0),
            make_span_text(120.0, 680.0, 360.0, 16.0, &text_of(46, 'T'), 14.0),
            make_span_text(54.0, 655.0, 50.0, 10.0, &text_of(8, 'A'), 9.0),
            make_span_text(322.0, 655.0, 50.0, 10.0, &text_of(8, 'B'), 9.0),
        ];
        let (left, right) = push_columns(&mut spans, 635.0, 8, 11.0);
        let indices: Vec<usize> = (0..spans.len()).collect();

        let cut = strategy
            .find_column_cut(&spans, &indices, None, false)
            .expect("the columns start below the title");
        let left: Vec<usize> = std::iter::once(2).chain(left).collect();
        let right: Vec<usize> = std::iter::once(3).chain(right).collect();
        assert_eq!((cut.header, cut.left, cut.right), (vec![0, 1], left, right));
    }

    fn flattened_partition(strategy: &XYCutStrategy, spans: &[TextSpan]) -> Vec<usize> {
        let indices: Vec<usize> = (0..spans.len()).collect();
        strategy
            .partition_indexed_depth(spans, &indices, 0)
            .into_iter()
            .flatten()
            .collect()
    }

    /// Through the whole recursion, the header band is emitted first, then the left column,
    /// then the right column.
    #[test]
    fn partition_reads_header_then_left_column_then_right_column_gh3446() {
        let strategy = XYCutStrategy::new();
        let mut spans = vec![
            make_span_text(70.0, 700.0, 460.0, 16.0, &text_of(60, 'T'), 14.0),
            make_span_text(120.0, 680.0, 360.0, 16.0, &text_of(46, 'T'), 14.0),
        ];
        let (left, right) = push_columns(&mut spans, 650.0, 8, 11.0);

        let expected: Vec<usize> = [0, 1].into_iter().chain(left).chain(right).collect();
        assert_eq!(flattened_partition(&strategy, &spans), expected);
    }

    /// The IRS shape: a title and a tag row above a worksheet of two columns of rows.
    #[test]
    fn partition_reads_a_title_and_tag_row_before_the_worksheet_columns_gh3446() {
        let strategy = XYCutStrategy::new();
        let mut spans = vec![
            make_span_text(60.0, 720.0, 420.0, 16.0, &text_of(40, 'W'), 14.0),
            make_span_text(200.0, 698.0, 200.0, 12.0, &text_of(24, 'K'), 10.0),
        ];
        let (left, right) = push_columns(&mut spans, 670.0, 8, 11.0);

        let expected: Vec<usize> = [0, 1].into_iter().chain(left).chain(right).collect();
        assert_eq!(flattened_partition(&strategy, &spans), expected);
    }

    #[test]
    fn test_single_column_no_split() {
        let strategy = XYCutStrategy::new();
        let spans = vec![
            make_span(10.0, 100.0, 50.0, 10.0),
            make_span(10.0, 85.0, 50.0, 10.0),
            make_span(10.0, 70.0, 50.0, 10.0),
        ];

        let groups = strategy.partition_region(&spans, None);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].len(), 3);
    }

    /// Realistic A4/Letter single-column page: 60 lines of body text,
    /// 14pt leading, one paragraph gap (30pt) mid-page. Only one body
    /// column exists, so XY-Cut must return exactly one group and
    /// preserve top-to-bottom reading order. A density-dip split at the
    /// paragraph gap would fragment the page and non-monotonically
    /// interleave paragraph contents.
    #[test]
    fn test_single_column_body_text_no_fragmentation() {
        let strategy = XYCutStrategy::new();
        let mut spans = Vec::new();
        let line_height = 12.0;
        let leading = 14.0;
        let left = 72.0;
        let right = 540.0;
        let width = right - left;
        let mut y = 720.0;
        for i in 0..60 {
            // Insert a paragraph gap in the middle (30pt, larger than min_valley_width=15pt) ~keep
            if i == 30 {
                y -= 30.0;
            }
            // Use realistic body text density (78 non-whitespace chars at 12pt) so
            // is_single_column_region correctly classifies the region as single-column. ~keep
            spans.push(make_body_span(left, y, width, line_height));
            y -= leading;
        }

        let groups = strategy.partition_region(&spans, None);
        assert_eq!(
            groups.len(),
            1,
            "single-column body text must not be split by XY-Cut (got {} groups)",
            groups.len()
        );
        assert_eq!(groups[0].len(), 60, "all 60 spans must be preserved");

        let mut last_y = f32::MAX;
        for s in &groups[0] {
            assert!(
                s.bbox.top() <= last_y + 0.01,
                "reading order must be top-to-bottom: {} > {}",
                s.bbox.top(),
                last_y
            );
            last_y = s.bbox.top();
        }
    }

    /// After a vertical (row) split, the partition at higher Y (top of
    /// page in PDF coords) must be processed first in reading order so
    /// that header content appears before body content.
    #[test]
    fn test_vertical_split_preserves_top_to_bottom_order() {
        use crate::pipeline::reading_order::{ReadingOrderContext, ReadingOrderStrategy};

        let mut strategy = XYCutStrategy::new();
        strategy.min_spans_for_split = 2;

        let make = |text: &str, x: f32, y: f32, w: f32| {
            let mut s = make_span(x, y, w, 12.0);
            s.text = text.to_string();
            s
        };
        // Two columns at y ∈ {200, 180, 160} (body), header at y=400.
        // Horizontal split will find the column gutter first; within each
        // column the header must still come out first in reading order. ~keep
        let spans = vec![
            make("HEADER LEFT", 50.0, 400.0, 200.0),
            make("HEADER RIGHT", 300.0, 400.0, 200.0),
            make("body-L1", 50.0, 200.0, 150.0),
            make("body-R1", 300.0, 200.0, 150.0),
            make("body-L2", 50.0, 180.0, 150.0),
            make("body-R2", 300.0, 180.0, 150.0),
        ];
        let context = ReadingOrderContext::new();
        let ordered = strategy.apply(spans, &context).unwrap();

        let texts: Vec<&str> = ordered.iter().map(|o| o.span.text.as_str()).collect();
        assert!(
            texts[0].contains("HEADER"),
            "expected HEADER first, got sequence {:?}",
            texts
        );
    }

    /// Single-column page with a tall header band ("Title" or "Chapter
    /// heading") at the top. XY-Cut may validly split the header from
    /// the body (vertical Y-split) but must not further split the body
    /// into per-paragraph chunks.
    #[test]
    fn test_single_column_with_header_at_most_two_groups() {
        let strategy = XYCutStrategy::new();
        let mut spans = Vec::new();

        spans.push(make_span(72.0, 750.0, 468.0, 24.0));

        let mut y = 670.0;
        for _ in 0..40 {
            spans.push(make_span(72.0, y, 468.0, 12.0));
            y -= 14.0;
        }

        let groups = strategy.partition_region(&spans, None);
        assert!(
            groups.len() <= 2,
            "single-column with header should produce at most 2 groups, got {}",
            groups.len()
        );
        let total: usize = groups.iter().map(|g| g.len()).sum();
        assert_eq!(total, 41);
    }

    #[test]
    fn test_two_column_split() {
        let mut strategy = XYCutStrategy::new();
        strategy.min_spans_for_split = 2;

        let spans = vec![
            make_span(10.0, 100.0, 50.0, 10.0),
            make_span(10.0, 85.0, 50.0, 10.0),
            make_span(100.0, 100.0, 50.0, 10.0),
            make_span(100.0, 85.0, 50.0, 10.0),
        ];

        let groups = strategy.partition_region(&spans, None);
        assert!(!groups.is_empty(), "Expected at least 1 group");
        let total_spans: usize = groups.iter().map(|g| g.len()).sum();
        assert_eq!(total_spans, 4, "Expected all 4 spans to be preserved");
    }

    /// GH#1600. A subscript run (shorter height, baseline dropped a
    /// fraction of a point below its base run) must sort immediately after
    /// its base run, not after a sibling cell in the next column whose
    /// `top()` happens to land between them.
    ///
    /// Geometry lifted from the reporter's reproducer (`Q`/`HE`/`GJ`
    /// row): base "Q" at y=612.13 h=11.59 (top=623.72), subscript "HE" at
    /// y=611.50 h=7.34 (top=618.84 — baseline only 0.63pt below the base,
    /// but top() differs by ~4.9pt because subscript glyphs are drawn in a
    /// visibly smaller font), unit cell "GJ" in the next column at
    /// y=612.13 h=11.59 (top=623.72, tied with the base). Sorting by
    /// `top()` descending places GJ (tied top, lower x than nothing to its
    /// left) ahead of HE, tearing "QHE" into "Q" ... "HE" with "GJ" wedged
    /// between them. All three share one baseline band (`ROW_BAND_TOLERANCE_PT`
    /// = 3.0pt covers the 0.63pt baseline gap easily), so a baseline-aware,
    /// row-banded comparator keeps Q and HE adjacent. ~keep
    #[test]
    fn test_subscript_sorts_immediately_after_base_not_after_next_column() {
        let strategy = XYCutStrategy::new();
        let spans = vec![
            make_span_text(206.74, 612.13, 8.20, 11.59, "Q", 11.59),
            make_span_text(212.76, 611.50, 6.83, 7.34, "HE", 7.34),
            make_span_text(253.33, 612.13, 12.08, 11.59, "GJ", 11.59),
        ];

        let groups = strategy.partition_region(&spans, None);
        let texts: Vec<&str> = groups.iter().flatten().map(|s| s.text.as_str()).collect();
        assert_eq!(
            texts,
            vec!["Q", "HE", "GJ"],
            "subscript HE must stay adjacent to base Q, ahead of the next column's GJ"
        );
    }

    /// GH#1600 negative control. Two ordinary body-text lines at a real
    /// line-height apart (14pt — typical single-spaced 12pt body leading)
    /// must NOT be treated as one row band and interleaved by X, even
    /// though they land in the same tiny (`n < min_spans_for_split`)
    /// region that reaches `sort_indices`. `ROW_BAND_TOLERANCE_PT` is
    /// 3.0pt; a 14pt gap is 4.6x that, so the two lines fall into
    /// different bands and stay in top-to-bottom, row-major order. This
    /// guards the fix above from overreaching: the row-band tolerance is
    /// narrow enough to keep a subscript with its base (0.63pt baseline
    /// gap) without also merging two genuinely separate lines whose
    /// columns would otherwise look identical to the subscript case (each
    /// side narrower than `MIN_RESULT_WIDTH_PT`, so no column split is
    /// found and both lines land in the same `sort_indices` call). ~keep
    #[test]
    fn test_row_band_does_not_merge_two_distinct_lines() {
        let strategy = XYCutStrategy::new();
        let spans = vec![
            make_span_text(10.0, 200.0, 50.0, 10.0, "A1", 10.0),
            make_span_text(100.0, 200.0, 50.0, 10.0, "A2", 10.0),
            make_span_text(10.0, 186.0, 50.0, 10.0, "B1", 10.0),
            make_span_text(100.0, 186.0, 50.0, 10.0, "B2", 10.0),
        ];

        let groups = strategy.partition_region(&spans, None);
        let texts: Vec<&str> = groups.iter().flatten().map(|s| s.text.as_str()).collect();
        assert_eq!(
            texts,
            vec!["A1", "A2", "B1", "B2"],
            "two distinct 14pt-apart lines must stay in row-major order, not interleave by X"
        );
    }

    /// #4944: XY-cut's final sort starts a vertical span at its top/start, not at the lower end
    /// of its column, and reads a row of vertical columns right-to-left: the shorter column to
    /// the right comes before the longer one to its left when both start on the same line. ~keep
    #[test]
    fn sort_indices_orders_vertical_spans_by_start_not_lower_end() {
        let mut long_left = make_span_text(440.0, 500.0, 20.0, 200.0, "long", 20.0);
        long_left.wmode = 1;
        let mut short_right = make_span_text(500.0, 640.0, 20.0, 60.0, "short", 20.0);
        short_right.wmode = 1;
        let spans = vec![long_left, short_right];
        let strategy = XYCutStrategy::new();
        assert_eq!(strategy.sort_indices(&spans, &[0, 1]), vec![1, 0]);
    }

    /// #4944: vertical columns of equal height that start on the same line read right-to-left,
    /// while horizontal spans on one line keep left-to-right order. ~keep
    #[test]
    fn sort_indices_vertical_tie_reads_right_to_left_and_horizontal_stays_left_to_right() {
        let mut vertical_left = make_span_text(440.0, 580.0, 20.0, 120.0, "left", 20.0);
        vertical_left.wmode = 1;
        let mut vertical_right = make_span_text(500.0, 580.0, 20.0, 120.0, "right", 20.0);
        vertical_right.wmode = 1;
        let strategy = XYCutStrategy::new();
        assert_eq!(
            strategy.sort_indices(&[vertical_left.clone(), vertical_right.clone()], &[0, 1]),
            vec![1, 0]
        );

        let horizontal_left = make_span_text(440.0, 580.0, 20.0, 20.0, "left", 20.0);
        let horizontal_right = make_span_text(500.0, 580.0, 20.0, 20.0, "right", 20.0);
        assert_eq!(
            strategy.sort_indices(&[horizontal_right, horizontal_left], &[0, 1]),
            vec![1, 0]
        );
    }

    fn stepped_prose_spans(slope: f32) -> Vec<TextSpan> {
        let mut spans = Vec::new();
        for x in [72.0, 320.0] {
            for row in 0..4 {
                for (run, text) in ["harbor meadow ", "lantern orchard ", "compass thimble"]
                    .iter()
                    .enumerate()
                {
                    let mut span = make_span_text(
                        x + run as f32 * 55.0,
                        700.0 - row as f32 * 9.0 + run as f32 * 55.0 * slope,
                        54.0,
                        8.0,
                        text,
                        8.0,
                    );
                    span.sequence = spans.len();
                    spans.push(span);
                }
            }
        }
        spans
    }

    #[test]
    fn stepped_prose_runs_keep_source_order_inside_existing_column_partitions() {
        for slope in [-0.022, 0.022] {
            let mut spans = stepped_prose_spans(slope);
            spans.sort_by(|a, b| b.bbox.y.total_cmp(&a.bbox.y));
            let strategy = XYCutStrategy::new();
            let context = ReadingOrderContext::new().with_column_gutter(276.0);
            let ordered = strategy.apply(spans, &context).unwrap();
            let actual = ordered.iter().map(|item| item.span.sequence).collect::<Vec<_>>();
            assert_eq!(actual, (0..24).collect::<Vec<_>>(), "slope {slope}");
        }
    }

    #[test]
    fn source_row_evidence_abstains_for_normal_columns_and_unsafe_runs() {
        let indices = (0..24).collect::<Vec<_>>();
        let level = stepped_prose_spans(0.0);
        assert!(source_stepped_prose_lines(&level, &indices).is_none());
        let valid = stepped_prose_spans(0.022);
        assert!(source_stepped_prose_lines(&valid, &indices).is_some());
        let changes: [(&str, fn(&mut TextSpan)); 10] = [
            ("math", |span| span.text.push_str(" + x")),
            ("RTL", |span| span.rtl_draw_logical = true),
            ("tagged", |span| span.mcid = Some(7)),
            ("heading", |span| span.heading_level = Some(2)),
            ("bold", |span| span.font_weight = crate::layout::FontWeight::Bold),
            ("character spacing", |span| span.char_spacing = 1.0),
            ("source split", |span| span.split_boundary_before = true),
            ("wide gap", |span| span.bbox.x += 80000.0),
            ("nonfinite", |span| span.bbox.y = f32::NAN),
            ("wide slope", |span| span.bbox.y += 10.0),
        ];
        for (name, change) in changes {
            let mut spans = valid.clone();
            change(&mut spans[1]);
            assert!(source_stepped_prose_lines(&spans, &indices).is_none(), "{name}");
        }
        let mut duplicate = valid;
        duplicate[1].sequence = duplicate[0].sequence;
        assert!(source_stepped_prose_lines(&duplicate, &indices).is_none());
    }

    #[test]
    fn test_three_column_layout() {
        let strategy = XYCutStrategy::new();
        // Realistic column widths (≥ 60 pt per column, ≥ 6 body chars at
        // 10 pt — find_horizontal_split rejects narrower splits since
        // body columns are never sliver-wide). ~keep
        let spans = vec![
            make_span(10.0, 100.0, 100.0, 10.0),
            make_span(10.0, 85.0, 100.0, 10.0),
            make_span(180.0, 100.0, 100.0, 10.0),
            make_span(180.0, 85.0, 100.0, 10.0),
            make_span(350.0, 100.0, 100.0, 10.0),
            make_span(350.0, 85.0, 100.0, 10.0),
        ];

        let groups = strategy.partition_region(&spans, None);
        assert!(groups.len() >= 2, "Expected at least 2 groups, got {}", groups.len());
    }

    #[test]
    fn test_small_region_no_split() {
        let strategy = XYCutStrategy::new();
        let spans = vec![make_span(10.0, 100.0, 50.0, 10.0)];

        let groups = strategy.partition_region(&spans, None);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].len(), 1);
    }

    #[test]
    fn test_sort_order() {
        let strategy = XYCutStrategy::new();
        let spans = vec![
            make_span(100.0, 70.0, 50.0, 10.0),
            make_span(10.0, 100.0, 50.0, 10.0),
            make_span(100.0, 100.0, 50.0, 10.0),
            make_span(10.0, 70.0, 50.0, 10.0),
        ];

        let sorted = strategy.sort_spans(&spans);

        assert_eq!(sorted[0].bbox.top(), 100.0);
        assert_eq!(sorted[0].bbox.left(), 10.0);
        assert_eq!(sorted[1].bbox.top(), 100.0);
        assert_eq!(sorted[1].bbox.left(), 100.0);
    }

    #[test]
    fn test_horizontal_projection() {
        let strategy = XYCutStrategy::new();
        let spans = vec![make_span(10.0, 100.0, 30.0, 10.0), make_span(100.0, 100.0, 30.0, 10.0)];

        if let Some(profile) = strategy.horizontal_projection(&spans) {
            assert!(!profile.density.is_empty());
            assert!(profile.density.len() >= 120);

            let gap_start = 30;
            let gap_end = 90;
            if gap_end <= profile.density.len() {
                let gap_region = &profile.density[gap_start..gap_end];
                let gap_density: f32 = gap_region.iter().sum();
                assert!(gap_density < 1.0);
            }
        }
    }

    #[test]
    fn test_vertical_projection() {
        let strategy = XYCutStrategy::new();
        let spans = vec![make_span(10.0, 100.0, 50.0, 20.0), make_span(10.0, 50.0, 50.0, 20.0)];

        if let Some(profile) = strategy.vertical_projection(&spans) {
            assert!(!profile.density.is_empty());
            assert!(profile.density.len() > 50);
        }
    }

    #[test]
    fn test_narrow_gap_rejected() {
        let strategy = XYCutStrategy::new();
        let spans = vec![make_span(10.0, 100.0, 30.0, 10.0), make_span(45.0, 100.0, 30.0, 10.0)];

        let groups = strategy.partition_region(&spans, None);
        assert_eq!(groups.len(), 1);
    }

    /// Regression test for Bug 2: degenerate CTM places spans at ~100 trillion PDF points.
    /// horizontal_projection_indexed must return None instead of attempting a
    /// ~100-trillion-element vec allocation (which triggers handle_alloc_error → abort).
    #[test]
    fn test_degenerate_ctm_horizontal_projection_returns_none() {
        let strategy = XYCutStrategy::new();
        // Observed crash coordinate: 99_992_777_785_344 PDF points on a ~3968-point page. ~keep
        let degenerate_x: f32 = 99_992_777_785_344.0;
        let spans = vec![
            make_span(10.0, 100.0, 30.0, 10.0),
            make_span(degenerate_x, 100.0, 30.0, 10.0),
        ];

        let result = strategy.horizontal_projection(&spans);
        assert!(
            result.is_none(),
            "expected None for projection spanning ~100 trillion points, got Some"
        );
    }

    /// Vertical projection must also return None for degenerate CTM y-coordinates.
    #[test]
    fn test_degenerate_ctm_vertical_projection_returns_none() {
        let strategy = XYCutStrategy::new();
        let degenerate_y: f32 = 99_992_777_785_344.0;
        let spans = vec![
            make_span(10.0, 100.0, 30.0, 10.0),
            make_span(10.0, degenerate_y, 30.0, 10.0),
        ];

        let result = strategy.vertical_projection(&spans);
        assert!(
            result.is_none(),
            "expected None for projection spanning ~100 trillion points, got Some"
        );
    }

    /// A CENTERED title/subtitle/byline block (each line
    /// centered, scattered leftmost edges) must NOT be split into
    /// per-word "columns". The centered "Quarterly Inventory Review"
    /// title (3 large words at the same Y with wide gaps) plus centered
    /// subtitle/byline previously aligned accidentally into fake columns,
    /// scrambling reading order. The centered-block guard must keep the
    /// whole block as ONE group so the title line stays intact.
    #[test]
    fn test_issue1_centered_title_block_not_split_into_columns() {
        let strategy = XYCutStrategy::new();
        // Centered title (y=612, fs=28), subtitle (y=572), byline (y=532).
        // Leftmost edges scattered: 145 / 185 / 210 (centered, not columnar). ~keep
        let spans = vec![
            make_span_text(145.0, 612.0, 115.0, 28.0, "Quarterly", 28.0),
            make_span_text(300.0, 612.0, 115.0, 28.0, "Inventory", 28.0),
            make_span_text(430.0, 612.0, 92.0, 28.0, "Review", 28.0),
            make_span_text(185.0, 572.0, 40.0, 14.0, "Spring", 14.0),
            make_span_text(238.0, 572.0, 31.0, 14.0, "2025", 14.0),
            make_span_text(300.0, 572.0, 70.0, 14.0, "Distribution", 14.0),
            make_span_text(210.0, 532.0, 45.0, 10.0, "Northwind", 10.0),
            make_span_text(290.0, 532.0, 34.0, 10.0, "Traders", 10.0),
        ];
        let groups = strategy.partition_region(&spans, None);
        assert_eq!(
            groups.len(),
            1,
            "centered title block must stay one group, got {} groups",
            groups.len()
        );
        let g0: Vec<&str> = groups[0].iter().map(|s| s.text.as_str()).collect();
        let qi = g0.iter().position(|t| *t == "Quarterly").unwrap();
        let ii = g0.iter().position(|t| *t == "Inventory").unwrap();
        let ri = g0.iter().position(|t| *t == "Review").unwrap();
        assert!(qi < ii && ii < ri, "title words out of order: {:?}", g0);
    }

    /// XYCut must assign distinct group_id values to spans in different
    /// spatial partitions so that converters can keep each column's content
    /// contiguous instead of interleaving by Y-coordinate.
    #[test]
    fn test_xycut_group_id_two_column_layout() {
        use crate::pipeline::reading_order::{ReadingOrderContext, ReadingOrderStrategy};

        let mut strategy = XYCutStrategy::new();
        strategy.min_spans_for_split = 2;

        let make = |text: &str, x: f32, y: f32, w: f32| {
            let mut s = make_span(x, y, w, 12.0);
            s.text = text.to_string();
            s
        };
        let spans = vec![
            make("Description", 50.0, 100.0, 150.0),
            make("Amount", 400.0, 100.0, 150.0),
            make("Widget A", 50.0, 120.0, 150.0),
            make("$150.00", 400.0, 120.0, 150.0),
            make("Widget B", 50.0, 140.0, 150.0),
            make("Discount", 400.0, 140.0, 150.0),
            make("$25.00", 400.0, 160.0, 150.0),
        ];

        let context = ReadingOrderContext::new();
        let ordered = strategy.apply(spans, &context).unwrap();

        assert!(
            ordered.iter().all(|s| s.group_id.is_some()),
            "all spans should have group_id set by XYCut"
        );

        let left_groups: Vec<usize> = ordered
            .iter()
            .filter(|s| s.span.bbox.left() < 300.0)
            .map(|s| s.group_id.unwrap())
            .collect();
        let right_groups: Vec<usize> = ordered
            .iter()
            .filter(|s| s.span.bbox.left() >= 300.0)
            .map(|s| s.group_id.unwrap())
            .collect();

        assert!(
            left_groups.windows(2).all(|w| w[0] == w[1]),
            "left column spans should share the same group_id: {:?}",
            left_groups
        );
        assert!(
            right_groups.windows(2).all(|w| w[0] == w[1]),
            "right column spans should share the same group_id: {:?}",
            right_groups
        );

        assert_ne!(
            left_groups[0], right_groups[0],
            "left and right columns should have different group_ids"
        );

        let left_orders: Vec<usize> = ordered
            .iter()
            .filter(|s| s.span.bbox.left() < 300.0)
            .map(|s| s.reading_order)
            .collect();
        let right_orders: Vec<usize> = ordered
            .iter()
            .filter(|s| s.span.bbox.left() >= 300.0)
            .map(|s| s.reading_order)
            .collect();
        let left_max = *left_orders.iter().max().unwrap();
        let right_min = *right_orders.iter().min().unwrap();
        let left_min = *left_orders.iter().min().unwrap();
        let right_max = *right_orders.iter().max().unwrap();
        assert!(
            left_max < right_min || right_max < left_min,
            "columns must be contiguous in reading order: left={:?} right={:?}",
            left_orders,
            right_orders
        );
    }

    /// Plain-text rendering must keep group_id-separated columns as
    /// contiguous blocks, not interleave them by Y-coordinate.
    #[test]
    fn test_group_id_plain_text_no_interleave() {
        use crate::pipeline::reading_order::{ReadingOrderContext, ReadingOrderStrategy};

        let mut strategy = XYCutStrategy::new();
        strategy.min_spans_for_split = 2;

        let make = |text: &str, x: f32, y: f32, w: f32| {
            let mut s = make_span(x, y, w, 12.0);
            s.text = text.to_string();
            s
        };
        let spans = vec![
            make("Description", 50.0, 100.0, 150.0),
            make("Amount", 400.0, 100.0, 150.0),
            make("Widget A", 50.0, 120.0, 150.0),
            make("$150.00", 400.0, 120.0, 150.0),
            make("Widget B", 50.0, 140.0, 150.0),
            make("Discount", 400.0, 140.0, 150.0),
            make("$25.00", 400.0, 160.0, 150.0),
        ];

        let context = ReadingOrderContext::new();
        let ordered = strategy.apply(spans, &context).unwrap();

        let order: Vec<&str> = ordered.iter().map(|o| o.span.text.as_str()).collect();

        for expected in ["Description", "Amount", "Widget A", "$150.00"] {
            assert!(order.contains(&expected), "missing {expected:?}: {order:?}");
        }

        // Each group_id-separated column must occupy one contiguous run of the
        // reading order. Interleaving them by Y — the defect this guards — would
        // scatter each column's spans through the other's. ~keep
        let run_is_contiguous = |members: &[&str]| {
            let mut indices: Vec<usize> = members
                .iter()
                .map(|t| order.iter().position(|s| s == t).expect("span present"))
                .collect();
            indices.sort_unstable();
            indices.windows(2).all(|w| w[1] == w[0] + 1)
        };
        assert!(
            run_is_contiguous(&["Description", "Widget A", "Widget B"]),
            "left column must be one contiguous run: {order:?}"
        );
        assert!(
            run_is_contiguous(&["Amount", "$150.00", "Discount", "$25.00"]),
            "right column must be one contiguous run: {order:?}"
        );
    }

    /// Builder for a bold heading span at a given font size. Used by the
    /// fix-543 tests to construct the "bold/large-font run spanning ≥ 2
    /// lines" shape the pre-partition heading lock must catch.
    fn make_bold_span(x: f32, y: f32, width: f32, text: &str, font_size: f32) -> TextSpan {
        use crate::layout::FontWeight;
        let mut s = make_span_text(x, y, width, font_size, text, font_size);
        s.font_weight = FontWeight::Bold;
        s
    }

    fn paired_legend_spans() -> Vec<TextSpan> {
        vec![
            make_bold_span(77.0, 59.3, 87.0, "RL = Reporting Limit", 9.4),
            make_bold_span(325.0, 59.3, 213.0, "B = Found in the blank", 9.4),
            make_bold_span(77.0, 48.0, 175.0, "E = Exceeds calibration range", 9.4),
            make_bold_span(325.0, 48.0, 199.0, "N = Presumptive evidence", 9.4),
        ]
    }

    #[test]
    fn should_keep_geometrically_paired_legend_rows_separate_regardless_of_text() {
        let cases = [
            ("equals", ["", "", "", ""]),
            (
                "colon",
                [
                    "AB: Alpha bravo",
                    "C: Charlie delta",
                    "E: Echo foxtrot golf",
                    "H: Hotel india",
                ],
            ),
            ("digits", ["AB = Alpha 2", "", "E = Echo 17", ""]),
            ("lowercase keys", ["ab = Alpha bravo", "", "e = Echo foxtrot golf", ""]),
            ("heading text", ["Calibration and", "", "Reporting Limits", ""]),
            ("formulas", ["A = sin x + cos y", "", "D = tan x + cot y", ""]),
        ];
        let merged: Vec<_> = cases
            .into_iter()
            .filter_map(|(case, texts)| {
                let mut spans = paired_legend_spans();
                for (span, text) in spans.iter_mut().zip(texts).filter(|(_, text)| !text.is_empty()) {
                    span.text = text.into();
                }
                let runs = XYCutStrategy::new().find_heading_runs(&spans, Some(280.0));
                (!runs.is_empty()).then_some((case, runs))
            })
            .collect();
        assert!(merged.is_empty(), "paired rows merged: {merged:?}");
    }

    #[test]
    fn should_keep_heading_synthesis_without_a_complete_parallel_legend() {
        let has_left_run = |spans: &[TextSpan]| {
            XYCutStrategy::new()
                .find_heading_runs(spans, Some(280.0))
                .iter()
                .any(|run| run.span_indices == [0, 2])
        };
        let mut missing_pair = paired_legend_spans();
        missing_pair.pop();
        assert!(has_left_run(&missing_pair));

        let mut wrapped_heading = paired_legend_spans();
        wrapped_heading[0].text = "Calibration and".into();
        wrapped_heading[2].text = "Reporting Limits".into();
        wrapped_heading[0].font_size = 12.0;
        wrapped_heading[2].font_size = 12.0;
        assert!(has_left_run(&wrapped_heading));

        let mut formulas = paired_legend_spans();
        formulas[0].text = "A = sin x + cos y".into();
        formulas[2].text = "D = tan x + cot y".into();
        formulas[3].font_name = "Independent font".into();
        assert!(has_left_run(&formulas));

        let mut unaligned_right_track = paired_legend_spans();
        unaligned_right_track[3].bbox.x += 24.0;
        assert!(has_left_run(&unaligned_right_track));

        let mut indented_continuation = paired_legend_spans();
        indented_continuation[2].bbox.x += 4.0;
        assert!(has_left_run(&indented_continuation));

        let mut blank_right_entry = paired_legend_spans();
        blank_right_entry[3].text = "   ".into();
        assert!(has_left_run(&blank_right_entry));
    }

    #[test]
    fn should_keep_heading_synthesis_when_right_entry_ownership_is_ambiguous() {
        let has_left_run = |spans: &[TextSpan]| {
            XYCutStrategy::new()
                .find_heading_runs(spans, Some(280.0))
                .iter()
                .any(|run| run.span_indices == [0, 2])
        };
        let mut duplicate_pair = paired_legend_spans();
        duplicate_pair.push(make_bold_span(350.0, 59.3, 150.0, "D = Duplicate entry", 9.4));
        assert!(has_left_run(&duplicate_pair));

        let mut shared_pair = paired_legend_spans();
        shared_pair.pop();
        shared_pair[1].bbox.y = 58.5;
        shared_pair[2].bbox.y = 57.7;
        assert!(has_left_run(&shared_pair));
    }

    /// fix-543 unit: `find_heading_runs` must detect a 2-line bold
    /// heading whose wrapped tail line sits below the first line with
    /// matching X-extent. Single-line bold spans or paragraph-gap
    /// shapes must NOT be returned.
    #[test]
    fn find_heading_runs_detects_2_line_bold_heading() {
        let strategy = XYCutStrategy::new();

        // Body baseline (12pt regular) — establishes the median. ~keep
        let mut spans = Vec::new();
        let body_left = 72.0;
        let body_width = 200.0;
        let mut y = 720.0;
        for _ in 0..10 {
            spans.push(make_body_span(body_left, y, body_width, 12.0));
            y -= 14.0;
        }

        spans.push(make_bold_span(body_left, 500.0, 180.0, "2.3 Performance and", 14.0));
        spans.push(make_bold_span(
            body_left,
            484.0,
            180.0,
            "Advantages of Vari-linear Network",
            14.0,
        ));

        let runs = strategy.find_heading_runs(&spans, None);
        assert_eq!(runs.len(), 1, "expected exactly one heading run, got {runs:?}");
        assert_eq!(
            runs[0].span_indices.len(),
            2,
            "expected the run to cover both heading lines"
        );

        // A LONE bold span (no second line) must NOT be locked: that
        // case is a single-line heading that XY-cut already handles. ~keep
        let mut spans_single = vec![make_body_span(body_left, 720.0, body_width, 12.0); 5];
        spans_single.push(make_bold_span(body_left, 500.0, 180.0, "Lone Heading", 14.0));
        let runs_single = strategy.find_heading_runs(&spans_single, None);
        assert!(
            runs_single.is_empty(),
            "single-line bold runs must not produce a HeadingRun"
        );
    }

    /// `partition_with_heading_runs` must answer exactly what the synthetic-list route does,
    /// and hand the spans back untouched. The heading's second line comes first in the slice
    /// and its first line mid-slice, so the placeholder slot is not the run's first span and
    /// the synthetic list's indices run one behind the originals past the omitted span. ~keep
    #[test]
    fn partition_with_heading_runs_matches_the_synthetic_route_and_restores_spans() {
        let strategy = XYCutStrategy::new();
        let mut spans = vec![make_bold_span(72.0, 484.0, 220.0, "Advantages of Vari-linear", 14.0)];
        for row in 0..8 {
            if row == 4 {
                spans.push(make_bold_span(72.0, 500.0, 180.0, "2.3 Performance and", 14.0));
            }
            let y = 460.0 - row as f32 * 14.0;
            spans.push(make_body_span(72.0, y, 260.0, 12.0));
            spans.push(make_body_span(362.0, y + 10.0, 260.0, 12.0));
        }

        let runs = strategy.find_heading_runs(&spans, None);
        assert_eq!(runs.len(), 1, "the fixture must hold one heading run: {runs:?}");
        assert_eq!(runs[0].span_indices, vec![9, 0]);

        let (synthetic, origins) = strategy.synthesize_for_partition(&spans, &runs);
        let synth_indices: Vec<usize> = (0..synthetic.len()).collect();
        let expected: Vec<Vec<usize>> = strategy
            .partition_indexed(&synthetic, &synth_indices)
            .into_iter()
            .map(|group| group.into_iter().flat_map(|k| origins[k].iter().copied()).collect())
            .collect();
        assert!(expected.len() > 1, "the fixture must split: {expected:?}");

        let before: Vec<(String, Rect)> = spans.iter().map(|span| (span.text.clone(), span.bbox)).collect();
        let groups = strategy.partition_with_heading_runs(&mut spans, &runs);
        let after: Vec<(String, Rect)> = spans.iter().map(|span| (span.text.clone(), span.bbox)).collect();

        assert_eq!(groups, expected);
        assert_eq!(after, before, "the placeholder bbox and text outlived the partition");
    }

    /// The title of a chart's right axis stands in the left column. Its unturned box reaches over the
    /// gutter, but it must not print between two lines of the right column (#5156).
    #[test]
    fn a_turned_axis_title_stays_in_its_own_column() {
        let mut spans = Vec::new();
        for row in 0..20 {
            let y = 700.0 - row as f32 * 14.0;
            spans.push(make_body_span(72.0, y, 200.0, 12.0));
            spans.push(make_body_span(320.0, y, 200.0, 12.0));
        }
        let mut title = make_body_span(290.0, 500.0, 94.0, 9.0);
        title.text = "speedup (4-way SIMD)".to_owned();
        title.rotation_degrees = 90.0;
        let unturned_box = title.bbox;
        spans.push(title);

        let ordered = XYCutStrategy::new().order_spans(spans, Some(300.0));

        let place = ordered
            .iter()
            .position(|item| item.span.rotation_degrees != 0.0)
            .unwrap();
        assert_eq!(ordered.len(), 41);
        assert_eq!(ordered[place].span.bbox, unturned_box, "the box is given back");
        assert!(
            ordered[place + 1..]
                .iter()
                .filter(|item| item.span.bbox.x == 320.0)
                .count()
                == 20,
            "the title is at place {place}, inside or after the right column"
        );
    }

    /// A table above a list in two columns: the rows of the table keep their numbers, with a turned label at
    /// their left as in table 14-21 of the Intel manual (#5156) and without one. The list still reads by column.
    #[test]
    fn a_numeric_table_above_a_list_in_two_columns_keeps_its_rows() {
        let named = |text: String, x: f32, y: f32, width: f32| {
            let mut span = make_body_span(x, y, width, 9.0);
            span.text = text;
            span
        };
        for turned_label in [false, true] {
            let mut spans = Vec::new();
            for row in 0..18 {
                let y = 680.0 - row as f32 * 15.0;
                spans.push(named(format!("tree {row}"), 120.0, y, 60.0));
                spans.push(named(format!("{}", 3000 + row * 137), 290.0, y, 22.0));
            }
            for row in 0..20 {
                let y = 370.0 - row as f32 * 15.0;
                spans.push(named(format!("left words of row {row}"), 120.0, y, 130.0));
                spans.push(named(format!("right words of row {row}"), 340.0, y, 130.0));
            }
            if turned_label {
                let mut label = named("a turned label of the rows".to_owned(), 90.0, 435.0, 240.0);
                label.rotation_degrees = 90.0;
                spans.push(label);
            }

            let ordered = XYCutStrategy::new().order_spans(spans, Some(300.0));

            let texts: Vec<&str> = ordered
                .iter()
                .filter(|item| item.span.rotation_degrees == 0.0)
                .map(|item| item.span.text.as_str())
                .collect();
            let mut expected: Vec<String> = (0..18)
                .flat_map(|row| [format!("tree {row}"), format!("{}", 3000 + row * 137)])
                .collect();
            expected.extend((0..20).map(|row| format!("left words of row {row}")));
            expected.extend((0..20).map(|row| format!("right words of row {row}")));
            assert_eq!(texts, expected, "turned label: {turned_label}");
        }
    }

    /// A right column of prose that starts with a list of years: the left lines are prose, not labels.
    #[test]
    fn numbers_at_the_head_of_a_prose_column_do_not_join_the_columns() {
        let mut spans = Vec::new();
        for row in 0..24 {
            let y = 680.0 - row as f32 * 12.0;
            let mut left = make_body_span(72.0, y, 210.0, 10.0);
            left.text = format!("left prose of the line number {row} here");
            let mut right = make_body_span(320.0, y, if row < 8 { 22.0 } else { 210.0 }, 10.0);
            right.text = if row < 8 {
                format!("{}", 1990 + row)
            } else {
                format!("right prose of the line number {row} here")
            };
            spans.extend([left, right]);
        }

        let ordered = XYCutStrategy::new().order_spans(spans, Some(300.0));

        let first_right = ordered.iter().position(|item| item.span.bbox.x > 300.0).unwrap();
        assert_eq!(first_right, 24, "the whole left column is read first");
    }

    /// fix-543 unit: the canonical repro shape — left-column 2-line
    /// bold heading whose wrapped tail line Y-overlaps right-column
    /// dense content (table caption + rows). Pre-fix, line 2 of the
    /// heading was bucketed into the RIGHT block; post-fix the lock
    /// keeps both heading lines in the LEFT block, adjacent to the
    /// left-column body paragraph.
    #[test]
    fn partition_keeps_heading_in_left_block() {
        let strategy = XYCutStrategy::new();

        let left_col_x = 72.0_f32;
        let right_col_x = 362.0_f32;
        let col_width = 260.0_f32;

        let mut spans = Vec::new();

        // Left column: 2-line bold heading at Y=500/484, then 8 body
        // lines below at Y=460..360 (so the body paragraph anchors the
        // left block in reading order). ~keep
        spans.push(make_bold_span(left_col_x, 500.0, 180.0, "2.3 Performance and", 14.0));
        spans.push(make_bold_span(
            left_col_x,
            484.0,
            220.0,
            "Advantages of Vari-linear Network",
            14.0,
        ));
        let mut y = 460.0_f32;
        for _ in 0..8 {
            spans.push(make_body_span(left_col_x, y, col_width, 12.0));
            y -= 14.0;
        }

        // Right column: dense table-caption-style content that
        // Y-overlaps the heading's second line (Y=484). The
        // pre-fix block-assignment step pulled the heading's tail
        // into THIS column because the geometry was alone in
        // deciding bucket membership. ~keep
        spans.push(make_body_span(right_col_x, 500.0, col_width, 12.0));
        spans.push(make_body_span(right_col_x, 484.0, col_width, 12.0));
        spans.push(make_body_span(right_col_x, 468.0, col_width, 12.0));
        spans.push(make_body_span(right_col_x, 452.0, col_width, 12.0));
        spans.push(make_body_span(right_col_x, 436.0, col_width, 12.0));
        spans.push(make_body_span(right_col_x, 420.0, col_width, 12.0));
        spans.push(make_body_span(right_col_x, 404.0, col_width, 12.0));

        let groups = strategy.partition_region(&spans, None);

        let heading_first_group = groups
            .iter()
            .position(|g| g.iter().any(|s| s.text.contains("2.3 Performance and")))
            .expect("heading line 1 must land in some group");
        let heading_second_group = groups
            .iter()
            .position(|g| g.iter().any(|s| s.text.contains("Advantages of Vari-linear Network")))
            .expect("heading line 2 must land in some group");

        assert_eq!(
            heading_first_group, heading_second_group,
            "both heading lines must end up in the SAME block — pre-fix \
             they split across left/right column blocks"
        );

        let group = &groups[heading_first_group];
        for s in group {
            assert!(
                s.bbox.left() < right_col_x,
                "heading + body group must stay in the LEFT column; \
                 stray span at x={} (right_col starts at {}): {:?}",
                s.bbox.left(),
                right_col_x,
                s.text
            );
        }
    }

    /// fix-543 unit: a wrapped heading's tail line must stay in its own
    /// column block. Pre-fix the tail was bucketed into the right-hand
    /// column and ordered after that column's body, orphaning it from the
    /// heading it belongs to.
    #[test]
    fn wrapped_heading_tail_stays_in_its_column_block() {
        use crate::pipeline::reading_order::ReadingOrderContext;

        let strategy = XYCutStrategy::new();

        let left_col_x = 72.0_f32;
        let right_col_x = 362.0_f32;
        let col_width = 260.0_f32;

        let mut spans = Vec::new();
        spans.push(make_bold_span(left_col_x, 500.0, 180.0, "Performance and", 14.0));
        spans.push(make_bold_span(
            left_col_x,
            484.0,
            220.0,
            "Advantages of Vari-linear Network",
            14.0,
        ));
        let mut y = 460.0_f32;
        for _ in 0..6 {
            spans.push(make_body_span(left_col_x, y, col_width, 12.0));
            y -= 14.0;
        }
        for ky in [500.0, 484.0, 468.0, 452.0, 436.0, 420.0] {
            spans.push(make_body_span(right_col_x, ky, col_width, 12.0));
        }

        let context = ReadingOrderContext::new();
        let ordered = strategy.apply(spans, &context).expect("apply");
        let order: Vec<&str> = ordered.iter().map(|o| o.span.text.as_str()).collect();

        // Both heading halves must appear, and BOTH must precede any
        // right-column content. Pre-fix, the wrapped-heading tail was
        // bucketed into the right-column block and emitted AFTER the
        // right column's body, then promoted to a fresh heading level
        // by `heading_level_ratio` (since it lost its body
        // continuation) — that's the phantom `### …` in the wrong
        // location. Post-fix the lock keeps both heading lines in the
        // left block adjacent to each other. ~keep
        let pos_first = order
            .iter()
            .position(|t| t.contains("Performance and"))
            .expect("heading line 1 must appear in reading order");
        let pos_second = order
            .iter()
            .position(|t| t.contains("Advantages of Vari-linear Network"))
            .expect("heading line 2 must appear in reading order");

        assert_eq!(
            pos_second,
            pos_first + 1,
            "the wrapped heading's two lines must stay adjacent: {order:?}"
        );
        // Both heading lines belong at the very top of the left-column
        // block, not floating somewhere after the right-column body.
        // (Pre-fix the orphan tail landed deep into the document.) ~keep
        let cap = ((order.len() as f32) * 0.30) as usize;
        assert!(
            pos_second < cap.max(2),
            "heading-line-2 ordered late — likely the pre-fix \
             orphan-in-wrong-column behaviour. pos_second={pos_second}, \
             cap={cap}, order={order:?}"
        );
    }

    /// GH#1738: mid-X between the left column's right edge (237.56) and the
    /// right column's left edge (312.60) on the reproducer's page 1.
    const GH1738_GUTTER_X: f32 = 275.08;

    /// The GH#1738 reproducer's page 1 as a fixture, with the right column's
    /// caption parameterised. `(10.0, 810.40)` is the measured original; the
    /// GH#1757 negative control re-runs the same page with the caption at the
    /// heading's own size and on its row.
    ///
    /// Geometry transcribed verbatim from `PdfDocument::extract_spans` on
    /// page 1 of the GH#1738 reproducer (a two-column A4 page: a bold
    /// numbered heading opening the top of the left column, a bold
    /// caption at the top of the right column, and a body underneath
    /// each) — `x`, `y` (top-origin) and `font_size` are the measured
    /// values, and `y` decreases top-to-bottom exactly like every other
    /// `y` in this file's `dense_two_column_*` fixtures. No position is
    /// invented. ~keep
    fn gh1738_page(caption_font_size: f32, caption_top: f32) -> Vec<TextSpan> {
        let kern_space = |x: f32, y: f32, width: f32, font_size: f32| {
            let mut s = make_span_text(x, y, width, font_size, " ", font_size);
            s.offset_semantic = true;
            s
        };
        let body = |x: f32, y: f32, width: f32, text: &str| make_span_text(x, y, width, 8.3, text, 8.3);

        #[rustfmt::skip]
        let spans = vec![
            make_bold_span(30.07, 809.09, 7.51, "3.", 9.0),
            kern_space(37.58, 809.09, 0.28, 9.0),
            make_bold_span(312.60, caption_top, 129.00, "Fig. 6. Branderdruk (P1-P2)", caption_font_size),
            make_bold_span(49.54, 809.09, 188.02, "INSTRUCTIES VOOR DE GASTECHNISCHE ", 9.0),
            make_bold_span(49.54, 799.39, 67.66, "INSTALLATEUR", 9.0),
            make_bold_span(30.07, 782.02, 12.51, "3.1", 9.0),
            kern_space(42.58, 782.02, 0.28, 9.0),
            make_bold_span(49.54, 782.02, 158.68, "GASAANSLUITING EN INSTALLATIE.", 9.0),
            body(30.10, 764.00, 6.92, "1."),
            body(42.80, 764.00, 224.46, "Werk altijd volgens de laatste eisen van de geldende normen"),
            body(42.80, 755.00, 116.33, "en de plaatselijke voorschriften."),
            body(30.10, 737.00, 6.92, "2."),
            body(42.80, 737.00, 202.33, "Plaats bij te verwachten vuil in het gas bij voorkeur een"),
            body(42.80, 728.00, 78.05, "gaszeef in de leiding."),
            body(30.10, 710.00, 6.92, "3."),
            body(42.80, 710.00, 225.82, "Als het gasblok op dichtheid wordt gecontroleerd, gebeurt dat"),
            body(42.80, 701.00, 189.36, "met een druk van ten hoogste 500 mm waterkolom."),
            body(30.10, 683.00, 6.92, "4."),
            body(42.80, 683.00, 223.45, "De fabrieksafstelling van de tweetrapsregeling bedraagt 21,6"),
            body(42.80, 674.00, 224.47, "kW voor warm water en 14 kW voor de verwarming. Voor het"),
            body(42.80, 665.00, 219.31, "aanpassen van de verwarmingsinstelling, zie het kopje over"),
            body(42.80, 656.00, 199.91, "de tweetrapsregeling. De branderdruk is de uitlaatdruk"),
            body(42.80, 647.00, 220.75, "gemeten ten opzichte van de vuurhaarddruk. Voor de plaats"),
            body(42.80, 638.00, 213.45, "van de meetnippels, zie fig. 5. Sluit voor het meten van de"),
            body(42.80, 629.00, 210.56, "branderdruk de slangen van de drukverschilmeter aan op"),
            body(42.80, 620.00, 196.75, "beide meetnippels. In fig. 6 is het nominale vermogen"),
            body(42.80, 611.00, 113.12, "uitgezet tegen de branderdruk."),
            make_bold_span(30.10, 519.00, 135.65, "Fig. 5. Branderdrukinstelling", 10.0),
            make_bold_span(312.60, 518.40, 79.52, "Tweetrapsregeling", 9.0),
            body(312.60, 500.30, 227.13, "Als de verwarmingsinstallatie meer of minder vermogen nodig"),
            body(312.60, 491.30, 234.65, "heeft dan de fabrieksafstelling van 14 kW, kan de capaciteit van"),
            body(312.60, 482.30, 223.06, "de ketel met de tweetrapsregeling worden aangepast aan de"),
            body(312.60, 473.30, 220.77, "installatie. Op de fabriek wordt de hoogste belasting voor de"),
            body(312.60, 464.30, 234.97, "warmwatervoorziening afgesteld op het nominale vermogen. De"),
            body(312.60, 455.30, 197.63, "tweetrapsregeling (zie fig. 7) wordt als volgt ingesteld:"),
            body(312.60, 446.30, 87.90, "a. Spoel onbekrachtigd."),
            body(322.50, 437.30, 225.84, "Lage belasting instellen met de zeskante stelschroef A (let op"),
            body(322.50, 428.30, 128.87, "dat deze vrij ligt van stelschroef B)."),
            body(312.60, 419.30, 76.36, "b. Spoel bekrachtigd"),
            body(322.50, 410.30, 205.03, "Hoogste belasting controleren en zo nodig afstellen met"),
            body(322.50, 401.30, 50.31, "stelschroef B."),
            body(322.50, 392.30, 191.66, "Stift tegenhouden met een inbussleutel van 2,5 mm."),
            body(312.60, 383.30, 94.84, "c. Stelschroef A aflakken."),
            body(312.60, 374.30, 115.11, "d. Branderdrukken controleren."),
            make_bold_span(312.60, 293.20, 120.10, "Fig. 7. Tweetrapsregeling", 10.0),
        ];
        spans
    }

    /// GH#1738: a numbered heading whose producer set the marker and title
    /// in ONE `TJ` array with a kern for the tab (`[(3.)-1329.5(Title )] TJ`)
    /// must not absorb a right-column caption that Y-overlaps its first
    /// line. The kern becomes a space-only span that is always
    /// `FontWeight::Normal` (see `extractors/text/advance.rs`), which used
    /// to break `find_heading_runs`'s clustering right at the
    /// marker/title boundary: the marker ("3.") was left out of the run
    /// while the wrapped title ("…GASTECHNISCHE" / "INSTALLATEUR")
    /// formed a run on its own, whose narrower union bbox no longer
    /// covered the marker's column position and let the caption's span
    /// land between the run's two original lines once expanded. ~keep
    #[test]
    fn gh1738_kern_tab_heading_does_not_absorb_other_column_caption() {
        use crate::pipeline::reading_order::ReadingOrderContext;

        let strategy = XYCutStrategy::new();
        let spans = gh1738_page(10.0, 810.40);

        let context = ReadingOrderContext::new();
        let ordered = strategy.apply(spans, &context).expect("apply");
        let order: Vec<&str> = ordered.iter().map(|o| o.span.text.as_str()).collect();

        let pos_marker = order
            .iter()
            .position(|&t| t == "3.")
            .expect("the heading marker must appear in reading order");
        let pos_title = order
            .iter()
            .position(|&t| t == "INSTRUCTIES VOOR DE GASTECHNISCHE ")
            .expect("the heading title must appear in reading order");
        let pos_wrap = order
            .iter()
            .position(|&t| t == "INSTALLATEUR")
            .expect("the heading's wrapped second line must appear in reading order");
        let pos_caption = order
            .iter()
            .position(|&t| t == "Fig. 6. Branderdruk (P1-P2)")
            .expect("the other column's caption must appear in reading order");

        assert_eq!(
            pos_title,
            pos_marker + 1,
            "the marker and title must stay adjacent: {order:?}"
        );
        assert_eq!(
            pos_wrap,
            pos_title + 1,
            "the wrapped second line must stay adjacent to the title, not have \
             the other column's caption spliced in between: {order:?}"
        );
        assert!(
            pos_caption < pos_marker || pos_caption > pos_wrap,
            "the other column's caption must not land inside the heading run \
             (marker={pos_marker}, title={pos_title}, wrap={pos_wrap}, \
             caption={pos_caption}): {order:?}"
        );
    }

    /// GH#1757 left column, line 1: the chapter title following the `3.` marker.
    const GH1757_TITLE: &str = "INSTRUKTIES VOOR DE GASTECHNISCHE ";
    /// GH#1757 right column: the section heading that hijacked the run.
    const GH1757_RIGHT_HEADING: &str = "3.2 VERBRANDINGSGASAFVOER EN LUCHTTOEVOER";
    /// GH#1757: mid-X of the gutter between the page's two detected columns
    /// (`Detected 2 columns: [(34.622, 276.310), (276.310, 560.031)]`).
    const GH1757_GUTTER_X: f32 = 276.31;

    /// GH#1757: page 4 of the installation manual (A4, 595 × 842). A numbered
    /// chapter heading wraps to a second line at the top of the LEFT column
    /// while the RIGHT column opens with a section heading in the same face,
    /// 0.25 pt lower. `right_top`, `right_bold` and `right_font_size` select
    /// the rows of the issue's variants table.
    ///
    /// Heading positions are the reporter's measured values, in PDF
    /// coordinates (`y` = box top, decreasing down the page) — the left
    /// heading's two lines at 804.93 / 794.13 and the right heading at
    /// 804.68 are the content stream's own `Tm` operands. Body lines carry
    /// the manual's measured leading with paraphrased text, exactly as the
    /// reporter's reproducer sets them. ~keep
    fn gh1757_wrapped_heading_over_two_columns(
        right_top: f32,
        right_bold: bool,
        right_font_size: f32,
    ) -> Vec<TextSpan> {
        let kern_space = |x: f32, y: f32, width: f32, font_size: f32| {
            let mut s = make_span_text(x, y, width, font_size, " ", font_size);
            s.offset_semantic = true;
            s
        };
        let body = |x: f32, y: f32, width: f32, text: &str| make_span_text(x, y, width, 8.3, text, 8.3);

        let right_heading = if right_bold {
            make_bold_span(322.7, right_top, 237.1, GH1757_RIGHT_HEADING, right_font_size)
        } else {
            make_span_text(
                322.7,
                right_top,
                237.1,
                right_font_size,
                GH1757_RIGHT_HEADING,
                right_font_size,
            )
        };

        // The producer draws the whole RIGHT column as one text object and the
        // whole LEFT column as a second, so the right heading precedes the
        // left heading in span order. ~keep
        let mut spans = vec![right_heading];
        for (i, text) in [
            "Het afvoersysteem en de uitmonding voldoen aan de geldende",
            "norm voor gesloten toestellen met ventilator in een",
            "opstellingsruimte. De afvoerleiding mag op afschot naar het",
            "toestel liggen, want bij de toegestane lengte en de",
            "voorgeschreven mantel ontstaat er geen condens. Een",
            "doorvoer naar buiten ligt op een afschot van ten minste vijf",
            "millimeter per meter naar buiten, zodat er geen regen in kan",
            "lopen. Het toestel vangt zelf geen condens of regenwater op.",
        ]
        .into_iter()
        .enumerate()
        {
            spans.push(body(322.7, 784.8 - (i as f32) * 10.5, 237.3, text));
        }
        spans.push(make_bold_span(
            322.7,
            668.0,
            149.8,
            "3.2.1 AANSLUITING OP DE KETEL",
            9.0,
        ));
        for (i, text) in [
            "Het toestel wordt geleverd met een aansluitset voor een",
            "bovenaansluiting met twee stompen van rond 80 mm. Op",
            "bestelling is een set voor een achteraansluiting leverbaar,",
            "eveneens met twee stompen van rond 80 mm.",
        ]
        .into_iter()
        .enumerate()
        {
            spans.push(body(322.7, 648.2 - (i as f32) * 10.5, 237.3, text));
        }

        spans.push(make_bold_span(34.6, 804.93, 7.5, "3.", 9.0));
        spans.push(kern_space(42.14, 804.93, 0.28, 9.0));
        spans.push(make_bold_span(55.9, 804.93, 185.2, GH1757_TITLE, 9.0));
        spans.push(make_bold_span(55.9, 794.13, 67.6, "INSTALLATEUR", 9.0));
        spans.push(make_bold_span(
            34.6,
            773.3,
            179.9,
            "3.1 GASAANSLUITING EN INSTALLATIE.",
            9.0,
        ));
        for (i, text) in [
            "1. Werk altijd volgens de laatste eisen en de plaatselijke",
            "voorschriften.",
            "2. Plaats bij te verwachten vuil in het gas bij voorkeur een",
            "gaszeef.",
            "3. Een dichtheidscontrole van het gasblok gebeurt met een druk",
            "van ten hoogste 500 mm waterkolom.",
            "4. Heeft de installatie minder vermogen nodig dan de",
            "fabrieksafstelling, dan kan de branderdruk naar de gewenste",
            "capaciteit worden aangepast volgens figuur 3.",
        ]
        .into_iter()
        .enumerate()
        {
            spans.push(body(34.6, 753.5 - (i as f32) * 10.5, 236.8, text));
        }
        spans
    }

    /// Texts of the spans backing each detected heading run, in run order.
    fn heading_run_texts<'a>(spans: &'a [TextSpan], runs: &[HeadingRun]) -> Vec<Vec<&'a str>> {
        runs.iter()
            .map(|r| r.span_indices.iter().map(|&i| spans[i].text.as_str()).collect())
            .collect()
    }

    /// GH#1757: the left column's wrapped chapter heading must be locked as
    /// ONE run even though the right column's section heading sorts between
    /// its two lines. The right heading sits across the detected gutter, so
    /// it is neither folded into the run nor allowed to close it.
    #[test]
    fn wrapped_heading_run_survives_other_column_heading_gh1757() {
        let strategy = XYCutStrategy::new();
        let spans = gh1757_wrapped_heading_over_two_columns(804.68, true, 9.0);

        let runs = strategy.find_heading_runs(&spans, Some(GH1757_GUTTER_X));
        let texts = heading_run_texts(&spans, &runs);

        assert_eq!(
            texts,
            vec![vec!["3.", GH1757_TITLE, "INSTALLATEUR"]],
            "expected exactly one locked heading run covering the marker, the \
             title and its wrapped continuation line"
        );
        assert!(
            !texts.iter().flatten().any(|t| *t == GH1757_RIGHT_HEADING),
            "the other column's heading must not be part of any heading run: {texts:?}"
        );
    }

    /// GH#1757: the skip is gated entirely on a known gutter. A caller with
    /// none must get the pre-GH#1757 behaviour verbatim — the far span folds
    /// in and the run is lost — so that pages nobody classified as
    /// multi-column are untouched.
    ///
    /// A width-based stand-in for the gutter was built and measured, and it
    /// is why this test asserts the defect rather than the fix: on one corpus
    /// document it fired 1385 times with a median gap of 82 pt, half of them
    /// at or above the 79 pt gap of GH#1757's own gutter. No threshold
    /// separates a cross-gutter gap from an in-line one without a gutter to
    /// measure against. The fix is to give every output path the gutter (see
    /// `PdfDocument::detect_column_gutter`), not to guess at one here. ~keep
    #[test]
    fn heading_run_fold_is_unchanged_without_a_known_gutter_gh1757() {
        let strategy = XYCutStrategy::new();
        let spans = gh1757_wrapped_heading_over_two_columns(804.68, true, 9.0);

        assert!(
            strategy.find_heading_runs(&spans, None).is_empty(),
            "with no gutter the far span must still fold in, exactly as before"
        );
    }

    /// GH#1757 at the entry points that actually reach the output lenses.
    ///
    /// `find_heading_runs` runs about a dozen times per page from several
    /// call sites; `postprocess_spans` is only one of them, and threading the
    /// gutter through it alone left the reproducer welded because the text
    /// and markdown lenses read the ordering produced by `partition_region`
    /// and by `apply`. Both must honour the gutter, so both are asserted
    /// here: the marker, its title and the wrapped continuation line come out
    /// adjacent and ahead of the other column's heading. ~keep
    #[test]
    fn output_path_entry_points_honour_the_gutter_gh1757() {
        use crate::pipeline::reading_order::ReadingOrderContext;

        let strategy = XYCutStrategy::new();
        let spans = gh1757_wrapped_heading_over_two_columns(804.68, true, 9.0);

        let partition_groups = strategy.partition_region(&spans, Some(GH1757_GUTTER_X));
        let from_partition: Vec<&str> = partition_groups.iter().flatten().map(|s| s.text.as_str()).collect();

        let context = ReadingOrderContext::new().with_column_gutter(GH1757_GUTTER_X);
        let applied = strategy.apply(spans.clone(), &context).expect("apply");
        let from_apply: Vec<&str> = applied.iter().map(|o| o.span.text.as_str()).collect();

        for (label, order) in [("partition_region", &from_partition), ("apply", &from_apply)] {
            let position = |needle: &str| {
                order
                    .iter()
                    .position(|t| *t == needle)
                    .unwrap_or_else(|| panic!("{label}: {needle:?} missing from {order:?}"))
            };
            let marker = position("3.");
            let title = position(GH1757_TITLE);
            let wrap = position("INSTALLATEUR");
            let other = position(GH1757_RIGHT_HEADING);

            assert_eq!(
                title,
                marker + 1,
                "{label}: marker and title must stay adjacent: {order:?}"
            );
            assert_eq!(
                wrap,
                title + 1,
                "{label}: the wrapped line must follow the title: {order:?}"
            );
            assert!(
                other > wrap,
                "{label}: the other column's heading must not precede or split the \
                 heading run (marker={marker}, title={title}, wrap={wrap}, \
                 other={other}): {order:?}"
            );
        }
    }

    /// GH#1757 control (the reproducer's page 2): the right column's heading
    /// 1.5 pt ABOVE line 1 sorts before it and falls outside the 1 pt
    /// same-line window, so the left heading already locks correctly today.
    /// It must keep doing so.
    #[test]
    fn wrapped_heading_run_intact_when_other_column_heading_sits_higher_gh1757() {
        let strategy = XYCutStrategy::new();
        let spans = gh1757_wrapped_heading_over_two_columns(806.43, true, 9.0);

        assert_eq!(
            heading_run_texts(&spans, &strategy.find_heading_runs(&spans, Some(GH1757_GUTTER_X))),
            vec![vec!["3.", GH1757_TITLE, "INSTALLATEUR"]],
            "the control page's heading run must stay intact"
        );
    }

    /// GH#1757 variants table, the two rows that weld on the stock build:
    /// the right heading on exactly the same baseline as line 1, and the
    /// right heading one point larger. Both must leave the left column's run
    /// whole.
    ///
    /// Asserting the run's exact membership matters here: "the right heading
    /// is in no run" is also true of the defect, which produces no runs at
    /// all. ~keep
    #[test]
    fn other_column_bold_heading_variants_keep_the_run_gh1757() {
        let strategy = XYCutStrategy::new();

        for (right_top, right_font_size, label) in [
            (804.9295_f32, 9.0_f32, "same baseline"),
            (804.68_f32, 10.0_f32, "10 pt"),
        ] {
            let spans = gh1757_wrapped_heading_over_two_columns(right_top, true, right_font_size);
            let texts = heading_run_texts(&spans, &strategy.find_heading_runs(&spans, Some(GH1757_GUTTER_X)));
            assert_eq!(
                texts,
                vec![vec!["3.", GH1757_TITLE, "INSTALLATEUR"]],
                "variant '{label}': the left column's heading run must stay whole"
            );
        }
    }

    /// GH#1757 variants table, the regular-face row. It never welded — a
    /// 9 pt regular span on a 8.3 pt body page is not heading-like, so
    /// clustering rejects it before any same-line test. Green before and
    /// after the fix; pinned so a later widening of `is_heading_like` cannot
    /// quietly turn the other column's opening line into run material.
    ///
    /// The left column's run is still lost on this variant — a far
    /// non-heading-like span BREAKS the run rather than being skipped, which
    /// is the issue's option 3 and is not addressed here. ~keep
    #[test]
    fn other_column_regular_face_line_never_joins_the_run_gh1757() {
        let strategy = XYCutStrategy::new();
        let spans = gh1757_wrapped_heading_over_two_columns(804.68, false, 9.0);

        let texts = heading_run_texts(&spans, &strategy.find_heading_runs(&spans, Some(GH1757_GUTTER_X)));

        assert!(
            !texts.iter().flatten().any(|t| *t == GH1757_RIGHT_HEADING),
            "a regular-face line in the other column must not join a heading run: {texts:?}"
        );
    }

    /// GH#1757 negative control for GH#1738. That test's caption clears
    /// `size_ok` (10 pt against the heading's 9 pt) AND sits 1.31 pt above
    /// the heading row, outside the 1 pt same-line window — two independent
    /// reasons it never reached the same-line fold. Put it at the heading's
    /// own size and 0.25 pt below its row, as GH#1757's page has it, and it
    /// takes exactly the GH#1757 path: the stock build folds it in, the
    /// wrapped line then fails the indent test against it, and the run is
    /// lost. `apply` then welds the whole top row into one line.
    #[test]
    fn gh1738_equal_size_caption_on_the_heading_row_is_not_absorbed_gh1757() {
        use crate::pipeline::reading_order::ReadingOrderContext;

        let strategy = XYCutStrategy::new();
        let spans = gh1738_page(9.0, 808.84);

        assert_eq!(
            heading_run_texts(&spans, &strategy.find_heading_runs(&spans, Some(GH1738_GUTTER_X))),
            vec![vec!["3.", "INSTRUCTIES VOOR DE GASTECHNISCHE ", "INSTALLATEUR"]],
            "the caption must not be folded into the heading run"
        );

        let context = ReadingOrderContext::new().with_column_gutter(GH1738_GUTTER_X);
        let ordered = strategy.apply(spans, &context).expect("apply");
        let order: Vec<&str> = ordered.iter().map(|o| o.span.text.as_str()).collect();

        let position = |needle: &str| {
            order
                .iter()
                .position(|t| *t == needle)
                .unwrap_or_else(|| panic!("{needle:?} must appear in reading order: {order:?}"))
        };
        let pos_marker = position("3.");
        let pos_title = position("INSTRUCTIES VOOR DE GASTECHNISCHE ");
        let pos_wrap = position("INSTALLATEUR");
        let pos_caption = position("Fig. 6. Branderdruk (P1-P2)");

        assert_eq!(
            pos_title,
            pos_marker + 1,
            "the marker and title must stay adjacent: {order:?}"
        );
        assert_eq!(
            pos_wrap,
            pos_title + 1,
            "the wrapped second line must stay adjacent to the title: {order:?}"
        );
        assert!(
            pos_caption < pos_marker || pos_caption > pos_wrap,
            "an equal-size caption on the heading's own row must not land inside \
             the heading run (marker={pos_marker}, title={pos_title}, \
             wrap={pos_wrap}, caption={pos_caption}): {order:?}"
        );
    }

    /// A 2-column body where the gutter is narrower than
    /// `min_valley_width` AND the line-start cluster shape carries
    /// outlier singletons (title / caption / equation labels) so
    /// `detect_two_column_prose` bails on `clusters.len() != 2`.
    /// The narrow-gutter prose detector should catch this via
    /// gap-position clustering.
    #[test]
    fn test_narrow_gutter_prose_with_outlier_singletons() {
        let strategy = XYCutStrategy::new();
        let make_word = |x: f32, y: f32, text: &str| {
            let w = (text.chars().count() as f32 * 5.4).max(3.0);
            make_span_text(x, y, w, 12.0, text, 12.0)
        };

        let mut spans = Vec::new();
        // 14 body lines with a tight gutter at x ≈ 295 (gap is
        // ~10 pt: left column ends at ~285, right column starts at
        // ~305). Each side has multiple per-word spans so the line
        // density is realistic. ~keep
        for i in 0..14 {
            let y = 600.0 - (i as f32) * 14.0;
            let left_words = ["Dwarf", "spheroidal", "galaxies", "of", "the", "Local", "Group", "are"];
            let mut x = 40.0;
            for w in left_words {
                spans.push(make_word(x, y, w));
                x += (w.chars().count() as f32 * 5.4) + 2.5;
            }
            let right_words = [
                "The",
                "Schwarzschild",
                "modeling",
                "technique",
                "offers",
                "another",
                "approach",
                "to",
            ];
            let mut x = 305.0;
            for w in right_words {
                spans.push(make_word(x, y, w));
                x += (w.chars().count() as f32 * 5.4) + 2.5;
            }
        }
        // Outlier singletons (title / caption / equation labels)
        // whose left edges don't align with either column. Under
        // detect_two_column_prose these produce extra clusters and
        // block detection — the narrow-gutter detector should still
        // catch the body via gap-position clustering. ~keep
        spans.push(make_word(145.0, 700.0, "Title text spanning"));
        spans.push(make_word(214.0, 680.0, "Caption that wraps somewhere"));
        spans.push(make_word(455.0, 670.0, "(1)"));
        spans.push(make_word(505.0, 660.0, "(2)"));

        let groups = strategy.partition_region(&spans, None);
        assert!(
            groups.len() >= 2,
            "expected at least 2 groups (column split) for narrow-gutter 2-col body \
             with outlier singletons; got {} group(s)",
            groups.len()
        );

        for (gi, g) in groups.iter().enumerate() {
            let has_left = g.iter().any(|s| s.bbox.left() < 200.0);
            let has_right = g.iter().any(|s| s.bbox.left() >= 305.0);
            assert!(
                !(has_left && has_right),
                "group {} contains spans from both columns — the column split did \
                 not separate them: {:?}",
                gi,
                g.iter().map(|s| (s.text.clone(), s.bbox.left())).collect::<Vec<_>>()
            );
        }
    }

    /// Negative: a single-column body with one large figure caption
    /// produces a strong within-line gap on the caption row but no
    /// recurring gap pattern across body lines. The narrow-gutter
    /// detector must NOT fire (would scramble reading order).
    #[test]
    fn test_narrow_gutter_prose_negative_single_col_with_caption() {
        let strategy = XYCutStrategy::new();
        let make_word = |x: f32, y: f32, text: &str| {
            let w = (text.chars().count() as f32 * 5.4).max(3.0);
            make_span_text(x, y, w, 12.0, text, 12.0)
        };

        let mut spans = Vec::new();
        for i in 0..14 {
            let y = 600.0 - (i as f32) * 14.0;
            let words = [
                "This",
                "is",
                "an",
                "ordinary",
                "single",
                "column",
                "body",
                "paragraph",
                "with",
                "no",
                "interior",
                "gutter",
                "or",
                "wide",
                "gap",
            ];
            let mut x = 40.0;
            for w in words {
                spans.push(make_word(x, y, w));
                x += (w.chars().count() as f32 * 5.4) + 2.5;
            }
        }
        // One row that DOES have a within-line gap (figure caption
        // with a label on the right). This single outlier must not
        // make the page look 2-column. ~keep
        spans.push(make_word(40.0, 410.0, "Figure"));
        spans.push(make_word(80.0, 410.0, "caption"));
        spans.push(make_word(300.0, 410.0, "(continued)"));

        let groups = strategy.partition_region(&spans, None);
        // For a true single-column page, partition_region should
        // return either ONE group or a small number from row/header
        // splits — never a column split that lands left-side spans
        // in one group and right-side spans in another.
        // Count groups that contain at least one body span (x < 100): ~keep
        let body_groups = groups
            .iter()
            .filter(|g| g.iter().any(|s| s.bbox.left() < 100.0 && s.text != "Figure"))
            .count();
        assert!(
            body_groups <= 1,
            "narrow-gutter detector wrongly column-split a single-column body: \
             body spans landed in {} groups",
            body_groups
        );
    }

    /// xycut mirror: a short-verse two-column body —
    /// short tokens per column-line (`mean_chars <= 20`) but a strong
    /// balanced central gutter — must classify as `Prose` (so it gets
    /// cut) and be accepted by `detect_narrow_gutter_prose`, even though
    /// the long-line `mean_chars > 20` guard would reject it.
    #[test]
    fn test_short_verse_two_column_classified_prose_and_cut() {
        let strategy = XYCutStrategy::new();
        let make_word = |x: f32, y: f32, text: &str| {
            let w = (text.chars().count() as f32 * 5.4).max(3.0);
            make_span_text(x, y, w, 12.0, text, 12.0)
        };

        // Two columns: left starts at x=40, right at x=240. Each verse
        // line carries two short, EQUAL-length 4-char tokens per side
        // (8 non-whitespace chars/side → 16 chars/line, so mean_chars
        // ≤ 20 and the long-line prose guard does NOT apply — this
        // exercises the new short-line admission arm). The left column's
        // right edge lands consistently near x≈94 and the gutter gap
        // midpoint is stable at ≈167 every line (region x≈40..≈294,
        // width≈254, gutter offset ≈0.50·width). Stable gap → high
        // corridor concentration; equal token counts → balanced char
        // mass; two tight left-column start X's (40, 72) within one
        // column → ≤ 2 left-edge clusters. Uniform token widths keep the
        // within-line gap midpoint inside the 10 pt clustering radius. ~keep
        let left_lines = [
            ["comm", "lalu"],
            ["crea", "ciel"],
            ["terr", "etai"],
            ["info", "vide"],
            ["surf", "labi"],
            ["espr", "leau"],
        ];
        let right_lines = [
            ["EtD1", "ditq"],
            ["lumi", "soit"],
            ["etla", "fut1"],
            ["Dieu", "vitq"],
            ["bonn", "ilse"],
            ["aral", "obsc"],
        ];
        let mut spans = Vec::new();
        // 24 lines total (4 verse-stanzas of 6) so the body clears the
        // ≥12 gap-bearing-line floor in detect_narrow_gutter_prose. ~keep
        for rep in 0..4 {
            for i in 0..6 {
                let y = 600.0 - ((rep * 6 + i) as f32) * 14.0;
                spans.push(make_word(40.0, y, left_lines[i][0]));
                spans.push(make_word(72.0, y, left_lines[i][1]));
                spans.push(make_word(240.0, y, right_lines[i][0]));
                spans.push(make_word(272.0, y, right_lines[i][1]));
            }
        }

        let indices: Vec<usize> = (0..spans.len()).collect();
        assert_eq!(
            strategy.classify_region_kind(&spans, &indices),
            RegionKind::Prose,
            "short-verse two-column body with a strong balanced central \
             corridor must classify as Prose despite mean_chars <= 20"
        );
        assert!(
            strategy
                .detect_narrow_gutter_prose(&spans, &indices, strategy.classify_region_kind(&spans, &indices),)
                .is_some(),
            "detect_narrow_gutter_prose must accept the routed short-verse \
             body (gutter found) so it is cut at the gutter"
        );
    }

    /// xycut mirror — negative: a short-cell multi-column
    /// numeric table (four narrow digit columns → short cells with ≥ 3
    /// left-edge clusters and scattered within-line gaps) must STILL
    /// classify as `Table` and NOT be accepted for cutting.
    #[test]
    fn test_short_cell_label_table_still_table_not_cut() {
        let strategy = XYCutStrategy::new();
        let make_word = |x: f32, y: f32, text: &str| {
            let w = (text.chars().count() as f32 * 5.4).max(3.0);
            make_span_text(x, y, w, 12.0, text, 12.0)
        };

        // A lopsided label+data table: a tiny numeric label column at
        // x=40 (a single digit, ~1 char) and a wide data column at x=100
        // (~8 chars). The within-line gutter is consistent, so the
        // corridor concentration/coverage/centre guards alone would NOT
        // reject it — but the left/right non-whitespace char balance is
        // grossly lopsided (label side ≈ 11 % of chars, well under the
        // 35 % floor), the length-independent table discriminator. A
        // genuine two-column verse body has balanced sides; this table
        // does not, so the short-line admission must reject it.
        // mean_chars ≈ 9 (≥ 8), so it does NOT fall through the
        // `mean_chars < 8 → Table` branch either — the balance check is
        // what keeps it out of Prose. ~keep
        let mut spans = Vec::new();
        let labels = ["7", "8", "9", "5", "3", "1"];
        let data = ["12345678", "23456781", "34567812", "45678123"];
        for i in 0..24 {
            let y = 600.0 - (i as f32) * 14.0;
            spans.push(make_word(40.0, y, labels[i % labels.len()]));
            spans.push(make_word(100.0, y, data[i % data.len()]));
        }

        let indices: Vec<usize> = (0..spans.len()).collect();
        assert_ne!(
            strategy.classify_region_kind(&spans, &indices),
            RegionKind::Prose,
            "lopsided label+data table must NOT be admitted as Prose \
             (left/right char mass is unbalanced — label column is tiny)"
        );
        assert!(
            strategy
                .detect_narrow_gutter_prose(&spans, &indices, strategy.classify_region_kind(&spans, &indices),)
                .is_none(),
            "detect_narrow_gutter_prose must reject the short-cell table \
             (no central-corridor Prose admission) so it is NOT cut"
        );
    }

    #[test]
    fn test_degenerate_ctm_partition_region_does_not_abort() {
        let strategy = XYCutStrategy::new();
        let degenerate_x: f32 = 99_992_777_785_344.0;
        let spans = vec![
            make_span(10.0, 100.0, 30.0, 10.0),
            make_span(10.0, 85.0, 30.0, 10.0),
            make_span(10.0, 70.0, 30.0, 10.0),
            make_span(10.0, 55.0, 30.0, 10.0),
            make_span(10.0, 40.0, 30.0, 10.0),
            make_span(degenerate_x, 100.0, 30.0, 10.0),
        ];

        let groups = strategy.partition_region(&spans, None);
        let total: usize = groups.iter().map(|g| g.len()).sum();
        assert_eq!(total, spans.len(), "all spans must be preserved");
    }

    /// Many distinct-Y single spans is the singleton-peel pathology. With the
    /// depth cap, `partition_region` must still terminate and preserve every
    /// span (the cap falls back to a flat sort, which keeps all indices).
    #[test]
    fn test_partition_indexed_depth_guard_preserves_all_spans() {
        let mut strategy = XYCutStrategy::new();
        strategy.min_spans_for_split = 2;

        // 300 spans, each on its own Y band — deeper than MAX_PARTITION_DEPTH. ~keep
        let spans: Vec<TextSpan> = (0..300)
            .map(|i| make_span(10.0, (i as f32) * 11.0, 30.0, 10.0))
            .collect();

        let groups = strategy.partition_region(&spans, None);
        let total: usize = groups.iter().map(|g| g.len()).sum();
        assert_eq!(total, spans.len(), "depth guard must not drop spans");
    }

    /// Reproduces GH#1763: a figure-caption block (left) beside a body
    /// column (right) whose true empty gutter sits OFF the interior
    /// valley's arithmetic midpoint.
    ///
    /// Geometry (all X in points, region x_min = 0):
    ///   - `CAP1`/`CAP2` (2/3 non-ws chars, 10pt font ⇒ core width 9/13.5pt,
    ///     both left-edge 0) overlap at bin 0, giving density 20 there —
    ///     ABOVE the run's threshold (18 = 0.3 × peak 60) so `find_valley`'s
    ///     interior filter (`start > first_nonzero`) admits the run that
    ///     follows instead of treating the whole region as one leading
    ///     margin. This is the "super-threshold strip at the left content
    ///     edge" the bug fix's interior-run gate requires.
    ///   - `FIG.3.A` (bold, 14pt, 7 non-ws chars ⇒ core width 44.1pt,
    ///     left-edge 60) and `CAP4`/`CAP5` (30/25 non-ws chars, 10pt,
    ///     left-edges 150/320) are ragged sub-threshold caption content —
    ///     real ink, never above 18 density, ending at x = 342 (CAP5's
    ///     core right edge = 320 + 25×4.5 = 432.5, ceil 433 — the LAST
    ///     content before the true gutter).
    ///   - `BODY1..BODY6` (56 non-ws chars, 10pt ⇒ core width 252pt,
    ///     left-edge 500, six identical lines) set the peak: 6 × 10 = 60.
    ///
    /// The resulting horizontal-projection run below threshold spans bins
    /// [9, 500) (width 491, comfortably the widest and only interior
    /// valley — `BODY` is uniform so it contributes no valley of its
    /// own). Within that run the true empty gutter is [433, 500) (width
    /// 67) — clearly off-center: the run's own arithmetic midpoint,
    /// (9 + 500) / 2 = 254.5, lands inside `CAP4`'s span (density 10 at
    /// that x), not in the empty band.
    ///
    /// All five upstream column/prose detectors decline on this fixture
    /// before reaching the valley split, so the bug path is genuinely
    /// exercised: `detect_two_column_prose` sees 5 left-edge clusters
    /// (0, 60, 150, 320, 500 — the staggered caption starts plus the
    /// body's own), not the exactly-2 it requires; `detect_narrow_gutter_prose`
    /// declines outright (11 spans < its 24-span floor); and
    /// `is_single_column_region` returns false because no single line's
    /// extent reaches 60% of the 752pt region width. ~keep
    fn gh1763_page() -> Vec<TextSpan> {
        let cap1 = make_span_text(0.0, 740.0, 9.0, 10.0, "c1", 10.0);
        let cap2 = make_span_text(0.0, 725.0, 13.5, 10.0, "c2z", 10.0);
        let fig3 = make_bold_span(60.0, 760.0, 44.1, "FIG.3.A", 14.0);
        let cap4 = make_span_text(150.0, 705.0, 135.0, 10.0, &format!("CAP4{}", "x".repeat(26)), 10.0);
        let cap5 = make_span_text(320.0, 685.0, 112.5, 10.0, &format!("CAP5{}", "x".repeat(21)), 10.0);

        let mut spans = vec![cap1, cap2, fig3, cap4, cap5];
        for (i, y) in [655.0, 635.0, 615.0, 595.0, 575.0, 555.0].into_iter().enumerate() {
            spans.push(make_span_text(
                500.0,
                y,
                252.0,
                10.0,
                &format!("BODY{}{}", i, "x".repeat(51)),
                10.0,
            ));
        }
        spans
    }

    /// RED-then-GREEN unit test for the GH#1763 fix. Asserts the profile,
    /// the chosen valley run, and the resulting split coordinate
    /// explicitly — not just inferred from final group membership. Before
    /// the fix, `find_horizontal_split_indexed` used
    /// `legacy_valley_midpoint(vs, ve)` (254.5) here; that value falls
    /// inside `CAP4`'s span, which this test also pins down. ~keep
    /// Center of the widest zero-density sub-run in the GH#1763 fixture's
    /// valley. It falls BETWEEN two bins because that sub-run has odd
    /// width; both neighbouring bins are asserted empty below, which is
    /// the property that matters. Pinned as a constant so the split-point
    /// assertion and the density lookups that prove it lands in real empty
    /// space cannot drift apart. ~keep
    const DEEPEST_POINT: f32 = 466.5;

    /// The GH#1763 fix must be a NO-OP on a uniformly empty valley run --
    /// the ordinary case of a real column gutter. It is not enough that the
    /// new split be "close": `find_horizontal_split_indexed` feeds the value
    /// straight into a coordinate comparison, so a half-unit shift reassigns
    /// any span whose edge falls in between. An earlier revision computed the
    /// sub-run center as `start + width / 2` in `usize`, which truncates and
    /// moved the split by 0.5 on EVERY odd-width run -- silently changing the
    /// common case this fix exists to leave alone. ~keep
    /// The guard that keeps the GH#1763 relocation to pages that actually have the defect.
    /// Here the midpoint already falls in empty space, and a WIDER empty region sits
    /// off-centre. Relocating would be pointless -- the split was cutting nothing where it
    /// was -- and it is exactly this case that made the unguarded fix rewrite the reading
    /// order of 23 of 230 corpus documents, 11 of which got worse by dictionary-valid word
    /// count. The split must not move. ~keep
    /// A zero in the projection does not mean no glyphs sit there:
    /// `horizontal_projection_indexed` omits spans under two non-whitespace characters,
    /// spans wider than 55% of the region, and everything past a span's estimated text core.
    /// Seeking the deepest point walks straight into those blind spots, and the corpus showed
    /// the result -- words coming apart at single-character spans, "virgin" into "v" +
    /// "irgin". A candidate that cuts a real span must be rejected in favour of the next, and
    /// a run whose candidates all cut something must keep the midpoint. ~keep
    #[test]
    fn a_candidate_that_would_cut_a_span_is_rejected() {
        // content | gap A (narrow, clear) | content over the midpoint | gap B (wider, crossed)
        let mut density = vec![0.0f32; 40];
        for bin in (0..10).chain(18..23) {
            density[bin] = 3.0;
        }
        let (start, end) = (0usize, 40usize);
        // The midpoint must sit ON content, or the floor guard returns it before any
        // candidate is considered and this pins nothing.
        assert_eq!(density[20], 3.0, "midpoint must be on content for this test to bite");

        // Gap B (23..40, width 17) beats gap A (10..18, width 8) on width, but an invisible
        // span -- one the projection omitted -- runs straight through gap B's centre.
        let invisible_span = 28.0f32..35.0f32;
        let clear = |offset: f32| !(invisible_span.start < offset && offset < invisible_span.end);

        assert_eq!(
            XYCutStrategy::deepest_point_wrapper(&density, start, end),
            31.5,
            "unchecked, the widest gap wins and the split lands inside the hidden span"
        );
        assert_eq!(
            XYCutStrategy::deepest_point_wrapper_checked(&density, start, end, &clear),
            14.0,
            "checked, the split falls back to the narrower gap that cuts nothing"
        );
    }

    /// When every candidate would cut a span, the split must stay exactly where it was
    /// before GH#1763 -- the midpoint -- rather than picking the least-bad cut. ~keep
    #[test]
    fn a_run_whose_candidates_all_cut_something_keeps_the_midpoint() {
        let mut density = vec![0.0f32; 40];
        for bin in (0..10).chain(18..23) {
            density[bin] = 3.0;
        }
        let (start, end) = (0usize, 40usize);
        let midpoint = XYCutStrategy::legacy_valley_midpoint(start, end);
        assert_eq!(
            density[20], 3.0,
            "midpoint must be on content, or the floor guard decides this"
        );

        assert_eq!(
            XYCutStrategy::deepest_point_wrapper_checked(&density, start, end, &|_| false),
            midpoint,
            "no clear candidate means the pre-GH#1763 midpoint stands"
        );
    }

    #[test]
    fn a_split_already_falling_through_empty_space_does_not_move() {
        // content | narrow gap (holds the midpoint) | content | WIDER gap, off-centre
        let mut density = vec![0.0f32; 40];
        for bin in (0..17).chain(23..26) {
            density[bin] = 3.0;
        }
        let (start, end) = (0usize, 40usize);
        let midpoint = XYCutStrategy::legacy_valley_midpoint(start, end);
        assert_eq!(midpoint, 20.0);
        assert_eq!(density[20], 0.0, "the midpoint must start out in empty space");
        assert!(
            (26..40).len() > (17..23).len(),
            "the off-centre empty region must be the WIDER one, or this pins nothing"
        );

        assert_eq!(
            XYCutStrategy::deepest_point_wrapper(&density, start, end),
            midpoint,
            "a split already falling through empty space must stay where it is"
        );
    }

    #[test]
    fn uniform_run_split_is_unchanged_from_the_legacy_midpoint() {
        // This pins a behavioural guarantee -- a uniformly empty run splits exactly where it
        // always did -- and not the centre arithmetic, which it cannot reach: a uniform run's
        // midpoint is by definition at the density floor, so the floor guard returns first.
        // `a_candidate_that_would_cut_a_span_is_rejected` is what pins the f32 centre.
        // The runs are still sized to clear the sparse-run gate so the guarantee is delivered
        // by the floor guard rather than by short-circuiting earlier still.
        for (start, end) in [(3usize, 8usize), (3, 9), (0, 5), (0, 4), (10, 17), (2, 5), (1, 64)] {
            let density = vec![0.0f32; end];
            let share = (end - start) as f32 / end as f32;
            assert!(
                share > SPARSE_VALLEY_REGION_SHARE,
                "run [{start},{end}) is {share} of its region; the sparse gate would short-circuit it"
            );
            assert_eq!(
                XYCutStrategy::deepest_point_wrapper(&density, start, end),
                XYCutStrategy::legacy_valley_midpoint(start, end),
                "uniformly empty run [{start},{end}) must split exactly where it always did"
            );
        }
    }

    /// A below-threshold run narrow enough to BE a gutter keeps its midpoint without the
    /// candidate search running at all -- that is the case GH#1763 must not disturb, and it
    /// is most of the corpus. ~keep
    #[test]
    fn a_run_narrow_enough_to_be_a_gutter_keeps_its_midpoint() {
        // 20 empty bins in a 200-bin region: 10%, the shape of a real column gutter. An
        // off-centre single-bin dip would otherwise win the candidate search.
        let mut density = vec![5.0f32; 200];
        for bin in 90..110 {
            density[bin] = 1.0;
        }
        density[92] = 0.0;
        let (start, end) = (90usize, 110usize);
        assert!(
            ((end - start) as f32) <= density.len() as f32 * SPARSE_VALLEY_REGION_SHARE,
            "this run must be narrow enough for the gate to fire, or the test pins nothing"
        );
        assert_eq!(
            XYCutStrategy::deepest_point_wrapper(&density, start, end),
            XYCutStrategy::legacy_valley_midpoint(start, end),
            "a gutter-width run must split at its midpoint, as it always did"
        );
    }

    /// The GH#1763 reporter could not supply a reproducing PDF, but did attach the
    /// horizontal projection their page 8 actually produced under stock v1.2.7. Running
    /// the real profile is what binds this fix to the reported page rather than to a
    /// hand-built approximation of it: the synthetic `gh1763_page` fixture exercises the
    /// same mechanism, but only this asserts the reported page now splits where the
    /// reporter said it should.
    ///
    /// Their stated numbers, all reproduced below: threshold 98.03, valley run
    /// x 53.6..307.6, buggy midpoint x 180.6, target x 301.6. The valley's empty core is
    /// 12 pt wide -- UNDER `min_valley_width` (15) -- which is why the width gate must
    /// keep applying to the run as a whole and not to its core, as the issue warns. ~keep
    #[test]
    fn the_reported_gh1763_profile_now_splits_at_its_empty_core() {
        const PROFILE: &str = include_str!("../../../tests/fixtures/gh1763_horizontal_density_profile.txt");
        const X_MIN: f32 = 37.587;
        const VALLEY_THRESHOLD: f32 = 0.3;
        const MIN_VALLEY_WIDTH: f32 = 15.0;

        let density: Vec<f32> = PROFILE
            .lines()
            .filter(|line| !line.starts_with('#'))
            .map(|line| line.parse().expect("fixture must hold one float per line"))
            .collect();
        assert_eq!(density.len(), 523, "fixture must be the reporter's full profile");

        let peak = density.iter().copied().fold(f32::MIN, f32::max);
        let threshold = VALLEY_THRESHOLD * peak;
        assert_eq!(
            (peak * 100.0).round() / 100.0,
            326.77,
            "profile peak must match the reporter's"
        );
        assert_eq!(
            (threshold * 100.0).round() / 100.0,
            98.03,
            "valley threshold must match the reporter's"
        );

        let mut runs: Vec<(usize, usize)> = Vec::new();
        let mut index = 0usize;
        while index < density.len() {
            if density[index] < threshold {
                let start = index;
                while index < density.len() && density[index] < threshold {
                    index += 1;
                }
                if start > 0 && index < density.len() {
                    runs.push((start, index));
                }
            } else {
                index += 1;
            }
        }
        let (valley_start, valley_end) = runs
            .into_iter()
            .max_by_key(|(start, end)| end - start)
            .expect("the profile must contain an interior valley");
        assert_eq!(
            (X_MIN + valley_start as f32, X_MIN + valley_end as f32),
            (53.587, 307.587),
            "widest interior valley run must be the one the reporter measured"
        );

        let run_width = (valley_end - valley_start) as f32;
        assert!(
            run_width >= MIN_VALLEY_WIDTH,
            "the width gate applies to the whole run, which passes it"
        );

        let buggy = X_MIN + XYCutStrategy::legacy_valley_midpoint(valley_start, valley_end);
        assert_eq!(buggy, 180.587, "pre-fix split must be the midpoint the reporter saw");

        let fixed = X_MIN + XYCutStrategy::deepest_point_wrapper(&density, valley_start, valley_end);
        assert_eq!(
            fixed, 301.587,
            "fixed split must be the empty core the reporter identified"
        );
        assert_eq!(
            density[(fixed - X_MIN) as usize],
            0.0,
            "the fixed split must land on a zero-density bin"
        );
    }

    #[test]
    fn find_valley_selects_the_deepest_point_not_the_midpoint_gh1763() {
        let strategy = XYCutStrategy::new();
        let spans = gh1763_page();

        let profile = strategy
            .horizontal_projection(&spans)
            .expect("non-empty span set must produce a projection profile");

        let (valley_start, valley_end, valley_width) = strategy
            .find_valley(&profile)
            .expect("a wide interior valley must be found");
        assert_eq!(
            (valley_start, valley_end, valley_width),
            (9, 500, 491.0),
            "unexpected valley run bounds"
        );

        let buggy_midpoint = XYCutStrategy::legacy_valley_midpoint(valley_start, valley_end);
        assert_eq!(buggy_midpoint, 254.5, "pre-fix formula must land inside CAP4's span");
        assert_eq!(
            profile.density[254], 10.0,
            "the pre-fix midpoint must land on real (sub-threshold) caption content, not empty space"
        );

        let deepest = XYCutStrategy::deepest_point_wrapper(&profile.density, valley_start, valley_end);
        assert_eq!(
            deepest, DEEPEST_POINT,
            "fixed split must land at the center of the widest zero-density sub-run"
        );
        assert_eq!(
            (profile.density[466], profile.density[467]),
            (0.0, 0.0),
            "the bins either side of the fixed split must be truly empty, not caption content"
        );
        assert_ne!(deepest, buggy_midpoint, "the fix must actually move the split point");
    }

    /// Behavioral counterpart: `find_horizontal_split_indexed` (the real
    /// caller, not a hand-rolled reimplementation) must partition the
    /// GH#1763 fixture so every caption fragment (`CAP1`, `CAP2`,
    /// `FIG.3.A`, `CAP4`, `CAP5`) stays on the left and every body line
    /// (`BODY*`) stays on the right — pre-fix, `CAP5` crossed into the
    /// body side because the buggy midpoint (254.5) sits to the LEFT of
    /// CAP5's own left edge (320). ~keep
    #[test]
    fn find_horizontal_split_indexed_keeps_caption_fragments_together_gh1763() {
        let strategy = XYCutStrategy::new();
        let spans = gh1763_page();
        let indices: Vec<usize> = (0..spans.len()).collect();

        let (left, right) = strategy
            .find_horizontal_split_indexed(&spans, &indices)
            .expect("a valid column split must be found");

        assert_eq!(
            left,
            vec![0, 1, 2, 3, 4],
            "left side must hold exactly the 5 caption fragments"
        );
        assert_eq!(
            right,
            vec![5, 6, 7, 8, 9, 10],
            "right side must hold exactly the 6 body lines"
        );
    }

    /// Integration-level counterpart via the public `partition_region`
    /// entry point. Column purity — no caption fragment sharing a final
    /// group with any body line, and vice versa — is asserted rather
    /// than "same group_id for all 5 caption fragments", because the
    /// sparse, widely-spaced caption fragments legitimately subdivide
    /// further under recursion (each such sub-split is rejected by
    /// `MIN_RESULT_WIDTH_PT`, so in practice they land in one group, but
    /// the invariant that must hold regardless is column purity). ~keep
    #[test]
    fn gh1763_caption_fragments_never_bleed_into_the_body_column() {
        let strategy = XYCutStrategy::new();
        let spans = gh1763_page();

        let groups = strategy.partition_region(&spans, None);

        let group_of = |text: &str| -> usize {
            groups
                .iter()
                .position(|g| g.iter().any(|s| s.text == text))
                .unwrap_or_else(|| panic!("{text} missing from output: {groups:?}"))
        };

        let caption_texts = ["c1", "c2z", "FIG.3.A"];
        let caption_groups: Vec<usize> = caption_texts.iter().map(|t| group_of(t)).collect();
        let cap4_group = groups
            .iter()
            .position(|g| g.iter().any(|s| s.text.starts_with("CAP4")))
            .expect("CAP4 fragment missing");
        let cap5_group = groups
            .iter()
            .position(|g| g.iter().any(|s| s.text.starts_with("CAP5")))
            .expect("CAP5 fragment missing");
        let body_groups: Vec<usize> = (0..6)
            .map(|i| {
                groups
                    .iter()
                    .position(|g| g.iter().any(|s| s.text.starts_with(&format!("BODY{i}"))))
                    .unwrap_or_else(|| panic!("BODY{i} missing from output: {groups:?}"))
            })
            .collect();

        for &cg in caption_groups.iter().chain([&cap4_group, &cap5_group]) {
            assert!(
                !body_groups.contains(&cg),
                "a caption fragment must never share a group with body content: {groups:?}"
            );
        }
        // The specific manifestation of the bug: CAP5 must stay with FIG.3.A,
        // not fall into the body group. ~keep
        assert_eq!(
            cap5_group, caption_groups[2],
            "CAP5 must group with FIG.3.A, not drift to the body column: {groups:?}"
        );
    }

    /// GH#1808 reproducer: a two-column region (left/right lines at y=300/285/270) sits
    /// above an 8-line figure legend that runs the full region width (x 40..300). Each
    /// legend line is written as 3 font-run fragments with small (5pt) inter-run gaps --
    /// the shape a `Tm`+`TJ`-per-run producer emits for a caption. Region width is 260pt
    /// (40..300), so a legend line's own 260pt extent is exactly full width.
    fn gh1808_two_columns_over_torn_legend_spans() -> Vec<TextSpan> {
        let mut spans = Vec::new();
        for &y in &[300.0, 285.0, 270.0] {
            spans.push(make_span_text(40.0, y, 100.0, 10.0, "left column line", 10.0));
            spans.push(make_span_text(200.0, y, 100.0, 10.0, "right column line", 10.0));
        }
        for row in 0..8 {
            let y = 150.0 - row as f32 * 12.0;
            spans.push(make_span_text(40.0, y, 60.0, 7.17, "LEG-A", 7.17)); // 40..100
            spans.push(make_span_text(105.0, y, 95.0, 7.17, "LEG-B", 7.17)); // 105..200, gap 5
            spans.push(make_span_text(205.0, y, 95.0, 7.17, "LEG-C", 7.17)); // 205..300, gap 5
        }
        spans
    }

    /// RED-then-GREEN unit test for GH#1808's peel (`peel_full_width_line_bands`). Before
    /// the fix (no peeling at all) this method did not exist and every legend fragment
    /// reached `find_horizontal_split_indexed` ungrouped, where a column cut near x=150-190
    /// would tear each legend line at its own font-run boundary. Neutering the fix (see the
    /// commit message for the verbatim pre-fix failure) makes this method return `None`;
    /// with the fix, the legend is peeled into its own band, entirely separate from the two
    /// column lines, and every legend line's 3 fragments stay together in that one band. ~keep
    #[test]
    fn peel_full_width_line_bands_keeps_a_torn_legend_whole_gh1808() {
        let strategy = XYCutStrategy::new();
        let spans = gh1808_two_columns_over_torn_legend_spans();
        let indices: Vec<usize> = (0..spans.len()).collect();

        let bands = strategy
            .peel_full_width_line_bands(&spans, &indices, &group_indices_into_lines(&spans, &indices))
            .expect("an 8-line full-width legend must be peeled off as its own band(s)");

        assert_eq!(bands.len(), 2, "expected exactly [column band, legend band]: {bands:?}");
        let column_band = &bands[0];
        let legend_band = &bands[1];
        assert_eq!(
            column_band.len(),
            6,
            "the two columns' 6 lines must form the first band"
        );
        assert_eq!(
            legend_band.len(),
            24,
            "all 8 legend lines' 24 fragments must form the second band"
        );

        // No legend line's 3 fragments may be split across bands: each of LEG-A/B/C's 8
        // occurrences must appear only in `legend_band`, never in `column_band`.
        for &index in legend_band {
            assert!(
                spans[index].text.starts_with("LEG-"),
                "a legend fragment landed outside the legend band: {}",
                spans[index].text
            );
        }
        for &index in column_band {
            assert!(
                !spans[index].text.starts_with("LEG-"),
                "a column line leaked into the legend band: {}",
                spans[index].text
            );
        }
    }

    /// Control for the peel: when each legend line is already ONE span (the reporter's own
    /// p2, which passed before the fix), the peel still fires identically -- the fix must
    /// not change behavior for input that was never torn in the first place. ~keep
    #[test]
    fn peel_full_width_line_bands_control_single_span_legend_gh1808() {
        let strategy = XYCutStrategy::new();
        let mut spans = Vec::new();
        for &y in &[300.0, 285.0, 270.0] {
            spans.push(make_span_text(40.0, y, 100.0, 10.0, "left column line", 10.0));
            spans.push(make_span_text(200.0, y, 100.0, 10.0, "right column line", 10.0));
        }
        for row in 0..8 {
            let y = 150.0 - row as f32 * 12.0;
            spans.push(make_span_text(40.0, y, 260.0, 7.17, "LEGEND", 7.17));
        }
        let indices: Vec<usize> = (0..spans.len()).collect();

        let bands = strategy
            .peel_full_width_line_bands(&spans, &indices, &group_indices_into_lines(&spans, &indices))
            .expect("the single-span legend must still be peeled off");
        assert_eq!(bands.len(), 2);
        assert_eq!(
            bands[1].len(),
            8,
            "8 single-span legend lines must form the legend band"
        );
    }

    /// RED-then-GREEN unit test for GH#1808's assignment fix (`partition_lines_at`), in
    /// isolation from the peel. A continuous 5-fragment line (font-run gaps of 4pt at
    /// 20pt font, well under `MAX_INTRA_LINE_GAP_EM`) runs from x=40 to x=420, straddling
    /// `split_x = 200.0` with the majority of its inked width (212 of 394pt) on the right.
    /// Before the fix (a per-span `left edge < split_x` test) this line tore: its first two
    /// fragments (left edge < 200) landed in `left`, the remaining three in `right`. ~keep
    #[test]
    fn partition_lines_at_keeps_a_straddling_line_whole_gh1808() {
        let strategy = XYCutStrategy::new();
        let mut spans = vec![
            make_span_text(40.0, 300.0, 50.0, 10.0, "clear-left-1", 10.0),
            make_span_text(40.0, 285.0, 50.0, 10.0, "clear-left-2", 10.0),
            make_span_text(300.0, 300.0, 50.0, 10.0, "clear-right-1", 10.0),
            make_span_text(300.0, 285.0, 50.0, 10.0, "clear-right-2", 10.0),
        ];
        let straddling_start = spans.len();
        for (left, right) in [
            (40.0, 116.0),
            (120.0, 196.0),
            (200.0, 276.0),
            (280.0, 356.0),
            (360.0, 420.0),
        ] {
            spans.push(make_span_text(left, 200.0, right - left, 20.0, "STRADDLE", 20.0));
        }
        let indices: Vec<usize> = (0..spans.len()).collect();

        let (left, right) =
            strategy.partition_lines_at(&spans, &indices, &group_indices_into_lines(&spans, &indices), 200.0);

        assert_eq!(left, vec![0, 1], "only the two clear-left lines belong on the left");
        let mut expected_right: Vec<usize> = vec![2, 3];
        expected_right.extend(straddling_start..straddling_start + 5);
        expected_right.sort_unstable();
        let mut actual_right = right;
        actual_right.sort_unstable();
        assert_eq!(
            actual_right, expected_right,
            "the straddling line's 5 fragments must all move to its majority side (right), none left behind"
        );
    }

    /// Two columns whose baselines differ by 0.6pt (the right column set higher) share
    /// `y` buckets. Without the per-bucket `x` sort the right line sorts first, the gap to
    /// the left line is negative, and both columns' lines merge into one "line" that
    /// `partition_lines_at` then sends to one side. ~keep
    #[test]
    fn partition_lines_at_separates_columns_whose_baselines_differ() {
        let strategy = XYCutStrategy::new();
        let mut spans = Vec::new();
        for row in 0..3 {
            let y = 300.0 - row as f32 * 15.0;
            spans.push(make_span_text(40.0, y, 140.0, 10.0, "left column line", 10.0));
            spans.push(make_span_text(220.0, y + 0.6, 140.0, 10.0, "right column line", 10.0));
        }
        let indices: Vec<usize> = (0..spans.len()).collect();

        let (left, right) =
            strategy.partition_lines_at(&spans, &indices, &group_indices_into_lines(&spans, &indices), 200.0);

        assert_eq!(left, vec![0, 2, 4], "the left column's lines");
        assert_eq!(right, vec![1, 3, 5], "the right column's lines");
    }

    /// A span nested inside a longer one on the same line (a fake-bold overprint, a
    /// superscript set 0.5pt higher) must not open a gap: measured from the nested span's
    /// own right edge, the next span looked 350pt away and the line tore at the split. ~keep
    #[test]
    fn partition_lines_at_keeps_a_line_with_a_nested_span_whole() {
        let strategy = XYCutStrategy::new();
        let spans = vec![
            make_span_text(40.0, 300.0, 360.0, 10.0, "long run", 10.0),
            make_span_text(50.0, 300.5, 10.0, 10.0, "nested", 10.0),
            make_span_text(405.0, 300.0, 60.0, 10.0, "tail", 10.0),
        ];
        let indices: Vec<usize> = (0..spans.len()).collect();

        let (left, right) =
            strategy.partition_lines_at(&spans, &indices, &group_indices_into_lines(&spans, &indices), 402.0);

        assert_eq!(left, indices, "the whole line stays together on one side");
        assert!(right.is_empty(), "no span of the line is torn off: {right:?}");
    }

    /// The reporter's layout for GH#2097 at the level the column cut is decided: 13-line
    /// prose columns at x=69 and x=444 whose baselines differ by 1.0pt. The cut must be
    /// taken and each column's lines must land whole on their own side. ~keep
    #[test]
    fn horizontal_split_cuts_prose_columns_whose_baselines_differ_gh2097() {
        let strategy = XYCutStrategy::new();
        let mut spans = Vec::new();
        for row in 0..13 {
            let y = 600.0 - row as f32 * 12.0;
            spans.push(make_span_text(
                69.0,
                y,
                200.0,
                10.0,
                "left prose column line of words",
                10.0,
            ));
            spans.push(make_span_text(
                444.0,
                y + 1.0,
                200.0,
                10.0,
                "right prose column line of words",
                10.0,
            ));
        }
        let indices: Vec<usize> = (0..spans.len()).collect();

        let (left, right) = strategy
            .find_horizontal_split_indexed(&spans, &indices)
            .expect("two prose columns must be cut at the gutter");

        assert_eq!(left, (0..spans.len()).step_by(2).collect::<Vec<_>>(), "left column");
        assert_eq!(right, (1..spans.len()).step_by(2).collect::<Vec<_>>(), "right column");
    }

    /// The reference block of NIST SP 800-22 p. 81 at its measured geometry (page height 792):
    /// a centred heading, then `[n]` labels at x 72 on the baselines of entries at x 108.
    fn nist_reference_block() -> Vec<TextSpan> {
        let mut spans = vec![make_span_text(260.5, 707.4, 91.0, 12.0, "References for Test", 12.0)];
        let entries: [(f32, f32, &str, f32, f32, &str); 4] = [
            (
                682.1,
                417.4,
                "I. J. Good (1953), The serial test for sampling numbers and other tests for randomness, Proc.",
                669.5,
                181.8,
                "Cambridge Philos. Soc.. 47, pp. 276-284.",
            ),
            (
                644.2,
                427.1,
                "M. Kimberley (1987), Comparison of two statistical tests for keystream sequences, Electronics",
                631.6,
                108.4,
                "Letters. 23, pp. 365-366.",
            ),
            (
                606.3,
                402.3,
                "D. E. Knuth (1998), The Art of Computer Programming. Vol. 2, 3rd ed. Reading: Addison-",
                593.6,
                105.7,
                "Wesley, Inc., pp. 61-80.",
            ),
            (
                568.4,
                375.5,
                "A. J. Menezes, P. C. van Oorschot, and S. A. Vanstone (1997), Handbook of Applied",
                555.6,
                226.1,
                "Cryptography. Boca Raton, FL: CRC Press, p. 181.",
            ),
        ];
        for (number, (y, width, text, next_y, next_width, next_text)) in entries.into_iter().enumerate() {
            spans.push(make_span_text(72.0, y, 12.8, 12.0, &format!("[{}]", number + 1), 12.0));
            spans.push(make_span_text(108.0, y, width, 12.0, text, 12.0));
            spans.push(make_span_text(108.0, next_y, next_width, 12.0, next_text, 12.0));
        }
        spans
    }

    /// NIST SP 800-22 p. 81: below the references, a section's heading and body lines start at
    /// the labels' x, and a lone "and" between two display formulas sits there too. The labels
    /// and the "and" are no column; cutting read them before the whole page.
    #[test]
    fn column_split_declines_a_label_strip_beside_body_lines_at_its_margin() {
        let strategy = XYCutStrategy::new();
        let mut spans = nist_reference_block();
        spans.extend([
            make_span_text(72.0, 518.2, 169.3, 12.0, "3.12 Approximate Entropy Test", 12.0),
            make_span_text(
                72.0,
                502.7,
                382.7,
                12.0,
                "Approximate entropy characteristics [1] are based on repeating patterns in the string. If",
                12.0,
            ),
            make_span_text(72.0, 432.4, 15.8, 12.0, "and", 12.0),
            make_span_text(241.1, 408.8, 30.0, 12.0, "\u{3a6}(m) =", 12.0),
            make_span_text(336.5, 407.6, 35.9, 12.0, "logC im ,", 12.0),
            make_span_text(
                72.0,
                357.2,
                362.5,
                12.0,
                "the empirical distribution arising on the set of all possible patterns of length m,",
                12.0,
            ),
        ]);
        let indices: Vec<usize> = (0..spans.len()).collect();

        assert_eq!(strategy.find_horizontal_split_indexed(&spans, &indices), None);
    }

    /// The same references alone: every label is a marker on the baseline of its entry, so the
    /// row cut reads `[1]` with the entry it numbers.
    #[test]
    fn column_split_keeps_reference_labels_with_their_entries() {
        let strategy = XYCutStrategy::new();
        let spans = nist_reference_block();
        let indices: Vec<usize> = (0..spans.len()).collect();

        assert_eq!(strategy.find_horizontal_split_indexed(&spans, &indices), None);
    }

    /// Two prose columns whose left column ends paragraphs on short lines keep their cut: a
    /// column holds long lines, so it is no label strip.
    #[test]
    fn column_split_keeps_two_columns_with_short_paragraph_ends() {
        let strategy = XYCutStrategy::new();
        let mut spans = Vec::new();
        let (mut left, right) = push_columns(&mut spans, 700.0, 8, 12.0);
        for y in [604.0, 592.0] {
            left.push(spans.len());
            spans.push(make_span_text(54.0, y, 60.0, 8.4, "ends here.", 8.5));
        }
        let indices: Vec<usize> = (0..spans.len()).collect();

        let (cut_left, cut_right) = strategy
            .find_horizontal_split_indexed(&spans, &indices)
            .expect("two prose columns are cut at the gutter");
        let sorted = |mut ids: Vec<usize>| {
            ids.sort_unstable();
            ids
        };
        assert_eq!(sorted(cut_left), sorted(left));
        assert_eq!(sorted(cut_right), sorted(right));
    }

    /// Each span its own line, split into the spans left of `split_x` and the rest, as
    /// `cuts_hanging_label_strip` takes them.
    fn strip_sides(spans: &[TextSpan], split_x: f32) -> (Vec<Vec<usize>>, Vec<usize>, Vec<usize>) {
        let lines: Vec<Vec<usize>> = (0..spans.len()).map(|i| vec![i]).collect();
        let (left, right): (Vec<usize>, Vec<usize>) = (0..spans.len()).partition(|&i| spans[i].bbox.right() <= split_x);
        (lines, left, right)
    }

    /// NIST SP 800-22 p. 115 at its measured geometry: the `D.3` heading number and the
    /// footnote marks `12` and `13` hang at the margin the body's own lines start from. The
    /// strip is the body's margin, and the row cut reads each mark with its line.
    #[test]
    fn hanging_label_strip_refuses_a_heading_number_and_footnote_marks_at_the_margin() {
        let spans = vec![
            make_span_text(72.0, 187.44, 17.07, 10.92, "D.3", 10.92),
            make_span_text(72.0, 119.28, 6.0, 6.0, "12", 6.0),
            make_span_text(72.0, 98.64, 6.0, 6.0, "13", 6.0),
            make_span_text(
                72.0,
                162.96,
                374.57,
                10.92,
                "The input parameter to the QCG-II is fixed in code, but may be modified by the user.",
                10.92,
            ),
            make_span_text(
                78.0,
                115.32,
                460.7,
                9.0,
                "Fishman, G. S. and L. R. Moore (1986). An exhaustive analysis of multiplicative congruential",
                9.0,
            ),
            make_span_text(
                90.0,
                105.0,
                305.98,
                9.0,
                "modulus 2**31-1, SIAM Journal on Scientific and Statistical Computation, 7, 24-45.",
                9.0,
            ),
            make_span_text(
                78.0,
                94.68,
                453.69,
                9.0,
                "Additional information may be found in Chapter 16 (Pseudo-Random Sequence Generators",
                9.0,
            ),
        ];
        let split_x = 89.5;
        let (lines, left, right) = strip_sides(&spans, split_x);
        assert_eq!(left, [0, 1, 2]);

        assert!(XYCutStrategy::cuts_hanging_label_strip(
            &spans, &lines, &left, &right, split_x
        ));
    }

    /// NIST SP 800-22 p. 64's display formula `lim_{n→∞} P((V_n − 2nπ(1−π))/(2√(2n)π(1−π)) ≤ z)`:
    /// `lim P(` and `n→∞` stand left of the fraction, beside formula lines that start inside
    /// them. They are the formula's operator column, read before the fraction as before.
    #[test]
    fn hanging_label_strip_keeps_the_operator_column_of_a_display_formula() {
        let spans = vec![
            make_span_text(219.44, 186.62, 29.5, 11.99, "lim P(", 11.99),
            make_span_text(219.56, 179.63, 16.0, 7.0, "n →∞", 7.0),
            make_span_text(249.44, 194.11, 73.52, 11.99, "V − 2 nπ(1 −π)", 11.99),
            make_span_text(256.69, 176.89, 59.39, 11.99, "2 nπ(1 −π)", 11.99),
            make_span_text(218.0, 160.0, 160.0, 11.99, "≤ z) = Φ( z). spanning the formula", 11.99),
            make_span_text(
                218.0,
                150.84,
                240.0,
                10.92,
                "To evaluate V, define for k = 1,…,n-1, r(k) = 0",
                10.92,
            ),
        ];
        let split_x = 249.0;
        let (lines, left, right) = strip_sides(&spans, split_x);
        assert_eq!(left, [0, 1]);

        assert!(!XYCutStrategy::cuts_hanging_label_strip(
            &spans, &lines, &left, &right, split_x
        ));
    }

    /// NACA Report 1135 p. 32's supersonic flow table: a stub column of Mach numbers `9.35`,
    /// `9.36`, ... beside rows of values, with the header's lines starting left of it. The
    /// stub is the table's first column; refusing the cut read the whole table as one
    /// paragraph.
    #[test]
    fn hanging_label_strip_keeps_a_table_stub_column_of_values() {
        let mut spans = Vec::new();
        for (row, value) in ["9.35", "9.36", "9.37", "9.38", "9, 39"].into_iter().enumerate() {
            let y = 667.0 - 4.0 * row as f32;
            spans.push(make_span_text(50.0, y, 7.0, 4.0, value, 4.0));
        }
        for (row, cells) in [".3683 -4 .6807 -z .5410", ".3657 -t .6773 -s .5399"]
            .into_iter()
            .enumerate()
        {
            spans.push(make_span_text(75.0, 667.0 - 4.0 * row as f32, 82.0, 4.0, cells, 4.0));
        }
        spans.push(make_span_text(48.0, 693.0, 190.0, 7.0, "M p L T q__ A V", 7.0));
        spans.push(make_span_text(48.0, 686.0, 183.0, 7.0, "_, p, ., T-7 _ p,", 7.0));
        let split_x = 60.0;
        let (lines, left, right) = strip_sides(&spans, split_x);
        assert_eq!(left, [0, 1, 2, 3, 4]);

        assert!(!XYCutStrategy::cuts_hanging_label_strip(
            &spans, &lines, &left, &right, split_x
        ));
    }

    /// NACA Report 1135 p. 32 read column-aware: every cell of the supersonic flow table is its
    /// own short line, `9.35`, `"-4`, `-z` on the left of a gutter and `.6807`, `-1`, `.5410`
    /// on its right, under header lines that start left of it. Short runs on both sides are a
    /// table's cells, not a label strip beside a body; refusing read the table as one paragraph.
    #[test]
    fn hanging_label_strip_keeps_a_table_of_short_cells_on_both_sides() {
        let mut spans = Vec::new();
        for row in 0..3 {
            let y = 667.0 - 4.0 * row as f32;
            for (x, text) in [
                (50.0, "9.35"),
                (75.0, "\"-4"),
                (95.0, "-z"),
                (111.0, ".6807"),
                (131.0, "-1"),
            ] {
                spans.push(make_span_text(x, y, 9.0, 4.0, text, 4.0));
            }
            spans.push(make_span_text(148.0, y, 9.0, 4.0, ".5410", 4.0));
        }
        spans.push(make_span_text(48.0, 693.0, 190.0, 7.0, "M p L T q__ A V", 7.0));
        spans.push(make_span_text(48.0, 686.0, 183.0, 7.0, "_, p, ., T-7 _ p,", 7.0));
        let split_x = 105.0;
        let (lines, left, right) = strip_sides(&spans, split_x);
        assert_eq!(left.len(), 9);

        assert!(!XYCutStrategy::cuts_hanging_label_strip(
            &spans, &lines, &left, &right, split_x
        ));
    }

    /// NIST SP 800-22 p. 81's references and Approximate Entropy section at their measured
    /// geometry: the labels `[3]`, `[4]`, the heading number `3.12` and the lone `and` between
    /// two display formulas stand left of the cut, beside long entries and a formula whose
    /// scripts and pieces are short runs of their own. Those short runs are no table cells
    /// beside the labels: no label shares a baseline with one, so the strip is still refused.
    #[test]
    fn hanging_label_strip_refuses_labels_beside_a_formula_of_short_pieces() {
        let spans = vec![
            make_span_text(72.0, 608.64, 12.8, 10.92, "[3]", 10.92),
            make_span_text(
                108.0,
                608.64,
                402.34,
                10.92,
                "D. E. Knuth (1998), The Art of Computer Programming. Vol. 2, 3rd ed. Reading: Addison-",
                10.92,
            ),
            make_span_text(72.0, 570.72, 12.8, 10.92, "[4]", 10.92),
            make_span_text(
                108.0,
                570.72,
                375.52,
                10.92,
                "A. J. Menezes, P. C. van Oorschot, and S. A. Vanstone (1997), Handbook of Applied",
                10.92,
            ),
            make_span_text(72.0, 520.56, 21.36, 10.92, "3.12", 10.92),
            make_span_text(103.86, 520.56, 137.48, 10.92, "Approximate Entropy Test", 10.92),
            make_span_text(
                72.0,
                505.08,
                382.69,
                10.92,
                "Approximate entropy characteristics [1] are based on repeating patterns in the string.",
                10.92,
            ),
            make_span_text(179.46, 468.58, 160.0, 12.01, "C = # j : 1 ≤ j < n − m,", 12.01),
            make_span_text(225.45, 476.09, 6.0, 12.01, "1", 12.01),
            make_span_text(187.71, 465.57, 1.94, 7.0, "i", 7.0),
            make_span_text(207.96, 459.31, 41.15, 12.01, "n + 1 − m", 12.01),
            make_span_text(72.0, 434.76, 15.84, 10.92, "and", 10.92),
            make_span_text(241.14, 412.38, 9.15, 11.99, "Φ", 11.99),
            make_span_text(264.51, 412.38, 9.58, 11.99, "=", 11.99),
            make_span_text(336.49, 412.38, 24.24, 11.99, "log C", 11.99),
            make_span_text(275.0, 403.14, 41.15, 11.99, "n + 1 − m", 11.99),
            make_span_text(
                72.0,
                359.52,
                225.43,
                10.92,
                "the empirical distribution arising on the set of all 2",
                10.92,
            ),
        ];
        let split_x = 100.0;
        let (lines, left, right) = strip_sides(&spans, split_x);
        assert_eq!(left, [0, 2, 4, 11]);

        assert!(XYCutStrategy::cuts_hanging_label_strip(
            &spans, &lines, &left, &right, split_x
        ));
    }

    /// NIST SP 800-22 p. 115 with the rule `x_{i+1} = x_i^2 mod p` above `D.3`, at its measured
    /// geometry: the rule's base, scripts and pieces are short runs of their own. Taking them
    /// for table cells cut `D.3` off as a column, which read the rule's subscripts after `D.3`;
    /// the heading number and footnote marks are still the body's hanging margin.
    #[test]
    fn hanging_label_strip_refuses_a_heading_number_beside_a_rule_of_short_pieces() {
        let spans = vec![
            make_span_text(
                72.0,
                239.04,
                167.41,
                10.92,
                "numbers) in the sequence via the rule:",
                10.92,
            ),
            make_span_text(286.09, 218.88, 5.22, 6.96, "2", 6.96),
            make_span_text(248.55, 213.83, 4.84, 10.92, "x", 10.92),
            make_span_text(253.42, 212.28, 11.89, 6.96, "i+1", 6.96),
            make_span_text(269.09, 213.84, 15.03, 10.92, "= x", 10.92),
            make_span_text(284.15, 212.28, 1.93, 6.96, "i", 6.96),
            make_span_text(292.34, 213.84, 27.16, 10.92, "mod p", 10.92),
            make_span_text(319.53, 213.84, 43.91, 10.92, ", for i ≥ 0.", 10.92),
            make_span_text(72.0, 187.44, 17.07, 10.92, "D.3", 10.92),
            make_span_text(
                136.8,
                187.44,
                232.22,
                10.92,
                "Quadratic Congruential Generator II (QCG-II)",
                10.92,
            ),
            make_span_text(
                72.0,
                162.96,
                374.57,
                10.92,
                "The input parameter to the QCG-II is fixed in code, but may be modified by the user.",
                10.92,
            ),
            make_span_text(72.0, 119.28, 6.0, 6.0, "12", 6.0),
            make_span_text(
                78.0,
                115.32,
                460.7,
                9.0,
                "Fishman, G. S. and L. R. Moore (1986). An exhaustive analysis of multiplicative congruential",
                9.0,
            ),
            make_span_text(72.0, 98.64, 6.0, 6.0, "13", 6.0),
            make_span_text(
                78.0,
                94.68,
                453.69,
                9.0,
                "Additional information may be found in Chapter 16 (Pseudo-Random Sequence Generators",
                9.0,
            ),
        ];
        let split_x = 89.5;
        let (lines, left, right) = strip_sides(&spans, split_x);
        assert_eq!(left, [8, 11, 13]);

        assert!(XYCutStrategy::cuts_hanging_label_strip(
            &spans, &lines, &left, &right, split_x
        ));
    }

    /// The part of NIST SP 800-22 p. 115 below the rule that the row cut leaves together: `D.3`
    /// and the footnote mark `12` are the strip, two lines, beside the rule's subscripts, the
    /// section title and body lines that start at the strip's margin. Two strip lines are a
    /// hanging margin as well; cutting read `D.3` before the rule's subscripts `i+1 i`.
    #[test]
    fn hanging_label_strip_refuses_two_margin_labels_beside_body_lines() {
        let spans = vec![
            make_span_text(253.42, 212.28, 11.89, 6.96, "i+1", 6.96),
            make_span_text(284.15, 212.28, 1.93, 6.96, "i", 6.96),
            make_span_text(72.0, 187.44, 17.07, 10.92, "D.3", 10.92),
            make_span_text(
                136.8,
                187.44,
                232.22,
                10.92,
                "Quadratic Congruential Generator II (QCG-II)",
                10.92,
            ),
            make_span_text(
                72.0,
                162.96,
                374.57,
                10.92,
                "The input parameter to the QCG-II is fixed in code, but may be modified by the user.",
                10.92,
            ),
            make_span_text(72.0, 119.28, 6.0, 6.0, "12", 6.0),
            make_span_text(
                78.0,
                115.32,
                460.7,
                9.0,
                "Fishman, G. S. and L. R. Moore (1986). An exhaustive analysis of multiplicative congruential",
                9.0,
            ),
        ];
        let split_x = 89.5;
        let (lines, left, right) = strip_sides(&spans, split_x);
        assert_eq!(left, [2, 5]);

        assert!(XYCutStrategy::cuts_hanging_label_strip(
            &spans, &lines, &left, &right, split_x
        ));
    }

    /// A strip label beside one body line at the strip's margin is a column of one line, which a
    /// cut leaves alone; the second margin line makes it the body's hanging margin.
    #[test]
    fn hanging_label_strip_needs_two_body_lines_at_its_margin() {
        let body = |y: f32| {
            make_span_text(
                72.0,
                y,
                374.57,
                10.92,
                "The input parameter to the QCG-II is fixed in code, but may be modified by the user.",
                10.92,
            )
        };
        let label = make_span_text(72.0, 187.44, 17.07, 10.92, "D.3", 10.92);
        let split_x = 89.5;

        let one_line = vec![label.clone(), body(162.96)];
        let (lines, left, right) = strip_sides(&one_line, split_x);
        assert_eq!(left, [0]);
        assert!(!XYCutStrategy::cuts_hanging_label_strip(
            &one_line, &lines, &left, &right, split_x
        ));

        let two_lines = vec![label, body(162.96), body(140.0)];
        let (lines, left, right) = strip_sides(&two_lines, split_x);
        assert!(XYCutStrategy::cuts_hanging_label_strip(
            &two_lines, &lines, &left, &right, split_x
        ));
    }

    #[test]
    fn decimal_values_dense_numeric_lines_and_formula_operators_are_recognized() {
        for value in ["9.35", "9, 39", "9. 51", "0,5", "9.35 9.36 9.37", ".3683"] {
            assert!(is_decimal_value(value), "{value}");
        }
        // A value split into adjacent `9` and `.35` spans is one decimal once the line joins.
        assert!(!is_decimal_value("9"));
        assert!(is_decimal_value("9 .35"));
        for text in ["908", "D.3", "1544SP", "3.12 Approximate", "(EN/SP)", "9.2_"] {
            assert!(!is_decimal_value(text), "{text}");
        }
        assert!(is_dense_numeric_line(".3683 \"-4 .6807 -z .5410"));
        assert!(!is_dense_numeric_line("Letters. 23, pp. 365-366."));
        assert!(!is_dense_numeric_line("908"));
        for operator in ["lim P(", "∑ n", "∫ dx"] {
            assert!(is_formula_operator(operator), "{operator}");
        }
        for text in ["[1]", "and", "limit-free"] {
            assert!(!is_formula_operator(text), "{text}");
        }
    }

    #[test]
    fn label_markers_are_short_numbered_or_single_glyph_labels() {
        for marker in ["[1]", "[12]", "(3)", "4.", "b)", "a", "\u{2022}"] {
            assert!(is_label_marker(marker), "{marker}");
        }
        for text in ["and", "3.12", "[1234]", "Yi", "(x+1)", ""] {
            assert!(!is_label_marker(text), "{text}");
        }
    }

    /// Short label / value rows whose value sits a hair above the label are a table, not
    /// two columns: cutting between them reads every label before every value. Before the
    /// `x`-ordered line grouping the value sorted first, the pair measured as one line and
    /// the cut was refused; the grouping alone would now accept it. ~keep
    #[test]
    fn horizontal_split_keeps_label_value_rows_together() {
        let strategy = XYCutStrategy::new();
        for value_offset in [0.24f32, 0.6] {
            let mut spans = Vec::new();
            for row in 0..8 {
                let y = 600.0 - row as f32 * 14.0;
                let label_width = if row % 2 == 0 { 70.0 } else { 46.0 };
                spans.push(make_span_text(40.0, y, label_width, 10.0, "Label", 10.0));
                spans.push(make_span_text(220.0, y + value_offset, 70.0, 10.0, "Value", 10.0));
            }
            let indices: Vec<usize> = (0..spans.len()).collect();

            assert!(
                strategy.find_horizontal_split_indexed(&spans, &indices).is_none(),
                "label/value rows with the value {value_offset}pt higher must not be cut into columns"
            );
        }
    }

    /// The twenty spans of a letter's top at their measured widths, with neutral words of the
    /// measured lengths: a fifteen-span left block (date, address, "Sent via e-mail", "Re:",
    /// salutation; x 69 to 339, y 318 to 580) and a five-line letterhead at the right (x 212
    /// to 482, y 596 to 669). The "Re:" line reaches x 339, so no empty x-valley separates the
    /// sides: the split falls between the two density peaks and the lines go to the side that
    /// holds most of their ink. `right_shift_down` lowers the letterhead; at 0 it sits wholly
    /// above the left block, at 240 it shares the left block's rows. ~keep
    fn letter_top(right_shift_down: f32) -> Vec<TextSpan> {
        let left: [(f32, f32, f32, f32, &str); 15] = [
            (69.38, 569.89, 80.16, 10.30, "Weekday 10, 2000 "),
            (69.42, 526.68, 155.20, 10.30, "Anna Lastnames, Executive Director "),
            (69.44, 505.09, 53.08, 10.30, "Northlands "),
            (120.91, 505.09, 130.03, 10.30, "Watershed Resources Board "),
            (69.84, 483.13, 54.82, 10.30, "101 B 1000 "),
            (123.80, 483.13, 23.59, 10.30, "10th "),
            (146.14, 483.13, 10.01, 10.30, "B "),
            (154.06, 483.13, 30.74, 10.30, "venue "),
            (69.46, 469.81, 78.70, 10.30, "Springfield, ST "),
            (146.86, 469.81, 45.44, 10.30, "A1B 2C3 "),
            (69.42, 447.85, 123.61, 10.30, "E-mail: person@example.org "),
            (68.74, 404.65, 69.57, 11.30, "Sent via e-mail "),
            (
                68.71,
                361.09,
                270.03,
                10.60,
                "Re: 2021-2024 Plan Revised Joint Management Proposal ",
            ),
            (68.71, 317.89, 25.86, 10.30, "Dear "),
            (92.82, 317.89, 68.49, 10.30, "Anna Lastnames, "),
        ];
        let right: [(f32, f32, f32, f32, &str); 5] = [
            (212.41, 651.97, 269.61, 16.60, "Harbor Watershed Resource Council "),
            (277.35, 636.85, 56.86, 10.00, "P.O Box 100 "),
            (261.85, 623.53, 85.46, 10.00, "Harbor, ST A0B0C0 "),
            (215.78, 609.85, 178.84, 10.00, "Ph: (555) 010-0001 Fax: (555) 010-0002 "),
            (237.50, 596.17, 129.80, 10.00, "unit manager@org.harbor.ca "),
        ];
        let mut spans: Vec<TextSpan> = left
            .iter()
            .map(|&(x, y, w, h, t)| make_span_text(x, y, w, h, t, h))
            .collect();
        spans.extend(
            right
                .iter()
                .map(|&(x, y, w, h, t)| make_span_text(x, y - right_shift_down, w, h, t, h)),
        );
        spans
    }

    /// The letterhead at the right sits wholly above the left block (its lowest line at y 596,
    /// the left block's highest at 580). A column cut would read the left block first, so the
    /// cut is refused and the row split reads the letterhead first.
    #[test]
    fn a_right_block_wholly_above_the_left_block_is_not_cut_into_columns() {
        let strategy = XYCutStrategy::new();
        let spans = letter_top(0.0);
        let indices: Vec<usize> = (0..spans.len()).collect();

        assert!(
            strategy.find_horizontal_split_indexed(&spans, &indices).is_none(),
            "a right block wholly above the left block must not be cut into columns"
        );
        let groups = strategy.partition_region(&spans, None);
        let order: Vec<&str> = groups.iter().flatten().map(|s| s.text.as_str()).collect();
        let last_upper = order
            .iter()
            .rposition(|t| {
                t.starts_with("Harbor") || t.starts_with("P.O") || t.starts_with("Ph:") || t.starts_with("unit")
            })
            .unwrap();
        let first_lower = order.iter().position(|t| t.starts_with("Weekday")).unwrap();
        assert!(
            last_upper < first_lower,
            "the letterhead must read first, got {order:?}"
        );
    }

    /// The same letterhead lowered by 240 pt shares the left block's rows (y 356 to 432 against
    /// 318 to 580): a true two-column region, cut as before, the fifteen left spans on the left
    /// and the five letterhead spans on the right.
    #[test]
    fn a_right_block_that_shares_rows_with_the_left_block_is_still_cut() {
        let strategy = XYCutStrategy::new();
        let spans = letter_top(240.0);
        let indices: Vec<usize> = (0..spans.len()).collect();

        let (mut left, mut right) = strategy
            .find_horizontal_split_indexed(&spans, &indices)
            .expect("two blocks on the same rows are cut into columns");
        left.sort_unstable();
        right.sort_unstable();
        assert_eq!(left, (0..15).collect::<Vec<_>>());
        assert_eq!(right, (15..20).collect::<Vec<_>>());
    }

    /// One line of 200 pt width and 10 pt height at x, one per `ys` baseline.
    fn column_lines(x: f32, ys: &[f32]) -> Vec<TextSpan> {
        ys.iter()
            .map(|&y| make_span_text(x, y, 200.0, 10.0, &"x".repeat(40), 10.0))
            .collect()
    }

    fn cut_of(spans: &[TextSpan]) -> Option<(Vec<usize>, Vec<usize>)> {
        let indices: Vec<usize> = (0..spans.len()).collect();
        XYCutStrategy::new().find_horizontal_split_indexed(spans, &indices)
    }

    /// Left lines at y 440..500 (highest edge 510). The row is the boundary: a right block whose
    /// lowest edge is 510 touches it and is the upper block; one point lower shares a row.
    /// Integer geometry, so the comparison is exact in f32.
    #[test]
    fn the_right_block_is_the_upper_block_until_it_overlaps_a_row_of_the_left_block() {
        let left = column_lines(50.0, &[500.0, 480.0, 460.0, 440.0]);
        let stack = |lowest_right_y: f32| {
            let mut spans = left.clone();
            let ys: Vec<f32> = (0..4).map(|i| lowest_right_y + 20.0 * i as f32).collect();
            spans.extend(column_lines(350.0, &ys));
            spans
        };

        assert!(
            cut_of(&stack(511.0)).is_none(),
            "a gap above the left block's highest edge"
        );
        assert!(
            cut_of(&stack(510.0)).is_none(),
            "touching the left block's highest edge"
        );
        let (l, r) = cut_of(&stack(509.0)).expect("one point of overlap shares a row");
        assert_eq!((l, r), ((0..4).collect::<Vec<_>>(), (4..8).collect::<Vec<_>>()));
    }

    /// The rule has no slack: a right block whose lowest edge is half a point under the left
    /// block's highest edge shares that row and is cut. Half a point is exact in f32.
    #[test]
    fn a_half_point_of_overlap_with_the_left_block_shares_a_row_and_is_cut() {
        let mut spans = column_lines(50.0, &[500.0, 480.0, 460.0, 440.0]);
        spans.extend(column_lines(350.0, &[509.5, 529.5, 549.5, 569.5]));
        let (l, r) = cut_of(&spans).expect("half a point of overlap shares a row");
        assert_eq!((l, r), ((0..4).collect::<Vec<_>>(), (4..8).collect::<Vec<_>>()));
    }

    /// The left side's highest edge is the highest of all its spans, not the edge of its first
    /// span. The first left span here is the lowest line (edge 450); the highest line reaches 510,
    /// so a right block starting at 505 overlaps it and is cut.
    #[test]
    fn the_left_blocks_highest_edge_is_taken_over_all_its_spans_not_the_first() {
        let mut spans = column_lines(50.0, &[440.0, 500.0, 460.0, 480.0]);
        spans.extend(column_lines(350.0, &[505.0, 525.0, 545.0, 565.0]));
        let (mut l, mut r) = cut_of(&spans).expect("the highest left line shares rows with the right block");
        l.sort_unstable();
        r.sort_unstable();
        assert_eq!((l, r), ((0..4).collect::<Vec<_>>(), (4..8).collect::<Vec<_>>()));
    }

    /// Ten prose lines of one span each at x, from y 760 down at `leading`, prefixed `tag`.
    fn prose_block(x: f32, tag: &str, y_top: f32, leading: f32) -> Vec<TextSpan> {
        (0..10)
            .map(|i| {
                make_span_text(
                    x,
                    y_top - i as f32 * leading,
                    240.0,
                    12.0,
                    &format!("{tag}{i} line of prose text in the block"),
                    12.0,
                )
            })
            .collect()
    }

    /// Ten two-run prose lines at x, from `y_top` down at 20 pt leading: each line is a
    /// left run and a right run, both `run_width` wide, separated by a `gap_pt` seam at
    /// the same X on every line.
    fn gap_block(x: f32, tag: &str, y_top: f32, run_width: f32, gap_pt: f32) -> Vec<TextSpan> {
        (0..10)
            .flat_map(|i| {
                let y = y_top - i as f32 * 20.0;
                [
                    make_span_text(
                        x,
                        y,
                        run_width,
                        12.0,
                        &format!("{tag}{i} left half of the stacked prose body"),
                        12.0,
                    ),
                    make_span_text(
                        x + run_width + gap_pt,
                        y,
                        run_width,
                        12.0,
                        &format!("{tag}{i} right half of the stacked prose body"),
                        12.0,
                    ),
                ]
            })
            .collect()
    }

    fn reading_order(spans: &[TextSpan]) -> Vec<String> {
        XYCutStrategy::new()
            .partition_region(spans, None)
            .iter()
            .flatten()
            .map(|s| s.text.clone())
            .collect()
    }

    fn block_order(tag: &str, count: usize) -> Vec<String> {
        (0..count)
            .map(|i| format!("{tag}{i} line of prose text in the block"))
            .collect()
    }

    /// The two-column-prose branch cuts by left edge. A right block wholly above the left block, with
    /// the same leading across the seam so no row gap separates them, is read first: the sides share
    /// no rows, as for the main column gate. The blocks' 8 pt gap is the vertical leading gap (one
    /// 20 pt leading step minus the 12 pt line height), the same gap as between the blocks' own
    /// lines. The default Y-band peel declines this layout. The column gap is 30 pt.
    /// The `None` split pins the decline conjunct (right side wholly above left) as the only
    /// signal keeping the left-first cut away, the top-down fallback reading the right block first.
    #[test]
    fn two_column_prose_branch_reads_a_right_block_above_the_left_block_first() {
        let mut spans = prose_block(320.0, "R", 760.0, 20.0);
        spans.extend(prose_block(50.0, "L", 760.0 - 200.0, 20.0));
        let indices: Vec<usize> = (0..spans.len()).collect();
        let strategy = XYCutStrategy::new();
        let kind = strategy.classify_region_kind(&spans, &indices);
        assert_eq!(strategy.detect_two_column_prose(&spans, &indices, kind), Some(185.0));
        assert_eq!(strategy.find_vertical_split_indexed(&spans, &indices), None);

        let expected: Vec<String> = [block_order("R", 10), block_order("L", 10)].concat();
        assert_eq!(reading_order(&spans), expected);
    }

    /// With a row gap between the blocks the Y-band peel reads them top-down. The right
    /// block's last line spills one leading step below the left block's bottom line, so
    /// the right side does not sit wholly above the left side and the decline conjunct
    /// cannot order these blocks: the band-wide row gap between the blocks is the only
    /// signal reading the right block first, and turning the peel off flips the order
    /// to left-first. No line sits inside that row gap, so the below half -- the left
    /// block plus the spilled line -- has no split of its own and the flat row-banded
    /// fallback reads it L0..L9 then R9.
    #[test]
    fn two_column_prose_branch_peels_a_right_block_above_the_left_block_across_a_row_gap() {
        let mut spans = prose_block(320.0, "R", 760.0, 20.0);
        // Re-emit the block's last line one leading step below the left block's bottom
        // line: the right side then does not sit wholly above the left side, so the
        // decline conjunct no longer declines, and only the peel orders the blocks
        // top-down. The spilled line sits clear of every left line, so nothing rides
        // the row gap and the below half reads as one flat row-banded run. ~keep
        spans.truncate(9);
        spans.push(make_span_text(
            320.0,
            360.0,
            240.0,
            12.0,
            "R9 line of prose text in the block",
            12.0,
        ));
        spans.extend(prose_block(50.0, "L", 560.0, 20.0));
        let indices: Vec<usize> = (0..spans.len()).collect();
        let strategy = XYCutStrategy::new();
        let kind = strategy.classify_region_kind(&spans, &indices);
        assert_eq!(strategy.detect_two_column_prose(&spans, &indices, kind), Some(185.0));
        assert!(
            strategy.find_vertical_split_indexed(&spans, &indices).is_some(),
            "the block-to-block row gap must be band-wide so the Y-band peel can fire on it"
        );

        let mut expected = block_order("R", 9);
        expected.extend(block_order("L", 10));
        expected.push("R9 line of prose text in the block".to_string());
        assert_eq!(reading_order(&spans), expected);
    }

    /// A short line set under the left column is read after both columns, not between the halves.
    /// The columns have a 20 pt step; the line follows a 40 pt step with nothing beside it.
    #[test]
    fn a_line_below_the_column_set_is_read_after_both_columns() {
        let mut spans = prose_block(50.0, "L", 760.0, 20.0);
        spans.extend(prose_block(320.0, "R", 760.0, 20.0));
        spans.push(make_span_text(
            50.0,
            540.0,
            120.0,
            12.0,
            "Published by Example Town",
            12.0,
        ));

        let mut expected: Vec<String> = [block_order("L", 10), block_order("R", 10)].concat();
        expected.push("Published by Example Town".to_string());
        assert_eq!(reading_order(&spans), expected);
    }

    /// A column that runs on one line past the other keeps that line: it follows at the column's
    /// own 20 pt step.
    #[test]
    fn a_longer_left_column_keeps_its_last_line_before_the_right_column() {
        let mut spans = prose_block(50.0, "L", 760.0, 20.0);
        spans.extend(prose_block(320.0, "R", 760.0, 20.0));
        spans.push(make_span_text(
            50.0,
            560.0,
            120.0,
            12.0,
            "Left column runs on by one more line",
            12.0,
        ));

        let mut expected: Vec<String> = block_order("L", 10);
        expected.push("Left column runs on by one more line".to_string());
        expected.extend(block_order("R", 10));
        assert_eq!(reading_order(&spans), expected);
    }

    /// Two columns on the same rows are still cut by the two-column-prose branch, left column first.
    #[test]
    fn two_column_prose_branch_still_cuts_columns_that_share_rows() {
        let mut spans = prose_block(50.0, "L", 760.0, 20.0);
        spans.extend(prose_block(320.0, "R", 760.0, 20.0));
        let indices: Vec<usize> = (0..spans.len()).collect();
        let strategy = XYCutStrategy::new();
        let kind = strategy.classify_region_kind(&spans, &indices);
        assert_eq!(strategy.detect_two_column_prose(&spans, &indices, kind), Some(185.0));

        let expected: Vec<String> = [block_order("L", 10), block_order("R", 10)].concat();
        assert_eq!(reading_order(&spans), expected);
    }

    /// The narrow-gutter branch needs at least twelve lines whose largest within-line gap
    /// reaches the detector's 6 pt `MIN_GAP_PT`, clustered at one X. Each line here is two
    /// runs split by a 5.5 pt seam aligned at one X across all twenty lines, so the branch
    /// declines on the gap rule alone and the main path reads the stacked blocks top-down:
    /// relaxing the rule fires the branch and scrambles that order into column halves.
    #[test]
    fn narrow_gutter_branch_declines_a_seam_just_under_min_gap() {
        let mut spans = gap_block(50.0, "R", 760.0, 195.0, 5.5);
        spans.extend(gap_block(50.0, "L", 530.0, 195.0, 5.5));
        let indices: Vec<usize> = (0..spans.len()).collect();
        let strategy = XYCutStrategy::new();
        let kind = strategy.classify_region_kind(&spans, &indices);
        assert_eq!(kind, RegionKind::Prose);
        assert_eq!(strategy.detect_narrow_gutter_prose(&spans, &indices, kind), None);

        let mut expected: Vec<String> = Vec::new();
        for tag in ["R", "L"] {
            for i in 0..10 {
                expected.push(format!("{tag}{i} left half of the stacked prose body"));
                expected.push(format!("{tag}{i} right half of the stacked prose body"));
            }
        }
        assert_eq!(reading_order(&spans), expected);
    }

    /// 1509.07624 page 37: a six-column table above full-width prose in one column. Every
    /// table row's widest gap is the one before the `Real` column, at one X, so the twelve
    /// rows form the narrow-gutter cluster while the prose lines bear no gap at all. The rows
    /// have a gap at every cell boundary, so the cluster is a table's column boundary, not a
    /// gutter: cutting there read the labels with the prose and the value columns after it.
    #[test]
    fn narrow_gutter_branch_declines_a_table_column_boundary_in_a_single_column_body() {
        let cells: [(&str, f32, f32); 6] = [
            ("1", 168.7, 5.0),
            ("centre", 188.2, 26.3),
            ("0", 228.9, 5.0),
            ("10", 248.4, 10.0),
            ("-0.0227049145535", 279.7, 75.9),
            ("0.951481194735", 375.0, 67.5),
        ];
        let mut spans = Vec::new();
        for row in 0..12 {
            let y = 700.0 - row as f32 * 19.0;
            for (text, x, width) in cells {
                spans.push(make_span_text(x, y, width, 10.0, text, 10.0));
            }
        }
        for line in 0..12 {
            spans.push(make_span_text(
                133.8,
                450.0 - line as f32 * 12.0,
                343.7,
                10.0,
                "with s and g as given, the solutions become increasingly oscillatory as kappa grows",
                10.0,
            ));
        }
        let indices: Vec<usize> = (0..spans.len()).collect();
        let strategy = XYCutStrategy::new();
        let kind = strategy.classify_region_kind(&spans, &indices);
        assert_eq!(kind, RegionKind::Prose);
        assert_eq!(strategy.detect_narrow_gutter_prose(&spans, &indices, kind), None);
    }

    #[test]
    fn prose_corridors_should_require_at_least_six_points_of_whitespace() {
        let strategy = XYCutStrategy::new();
        for (gap, kind, gutter) in [(5.5, RegionKind::Mixed, None), (6.0, RegionKind::Prose, Some(153.0))] {
            let spans: Vec<_> = (0..12)
                .flat_map(|row| {
                    let y = 700.0 - row as f32 * 16.0;
                    [
                        make_span_text(40.0, y, 110.0, 10.0, "short line", 10.0),
                        make_span_text(150.0 + gap, y, 110.0, 10.0, "short verse", 10.0),
                    ]
                })
                .collect();
            let indices: Vec<_> = (0..spans.len()).collect();
            assert_eq!(strategy.classify_region_kind(&spans, &indices), kind, "gap {gap} pt");
            assert_eq!(
                strategy.detect_narrow_gutter_prose(&spans, &indices, RegionKind::Prose),
                gutter,
                "gap {gap} pt"
            );
        }
    }

    #[test]
    fn row_split_should_require_the_minimum_valley_width() {
        let spans = [0.0, 10.0, 28.0, 38.0].map(|y| make_span(40.0, y, 110.0, 10.0));
        let indices = [0, 1, 2, 3];
        assert_eq!(XYCutStrategy::new().find_vertical_split_indexed(&spans, &indices), None);
        assert_eq!(
            XYCutStrategy::new()
                .with_min_valley_width(8.0)
                .find_vertical_split_indexed(&spans, &indices),
            Some((vec![2, 3], vec![0, 1]))
        );
    }

    /// A left block above a right block (GH#1763 shape, a caption beside the body that starts
    /// below it) keeps its cut: the column order and the page order agree.
    #[test]
    fn a_left_block_wholly_above_the_right_block_is_still_cut() {
        let mut spans = column_lines(50.0, &[700.0, 680.0, 660.0, 640.0]);
        spans.extend(column_lines(350.0, &[600.0, 580.0, 560.0, 540.0]));
        let (l, r) = cut_of(&spans).expect("left above right is a column cut");
        assert_eq!((l, r), ((0..4).collect::<Vec<_>>(), (4..8).collect::<Vec<_>>()));
    }

    /// A table whose right-aligned header band sits above rows of a label and a value: the band
    /// is not a column of its own, so the region is not cut into label and value columns.
    #[test]
    fn a_table_with_a_right_aligned_header_band_is_not_cut_into_columns() {
        let mut spans = vec![
            make_span_text(350.0, 700.0, 100.0, 10.0, "Amount (USD)", 10.0),
            make_span_text(480.0, 700.0, 60.0, 10.0, "Change", 10.0),
        ];
        for (i, y) in [670.0, 650.0, 630.0, 610.0, 590.0].into_iter().enumerate() {
            spans.push(make_span_text(50.0, y, 150.0, 10.0, &format!("Revenue line {i}"), 10.0));
            spans.push(make_span_text(350.0, y - 0.5, 60.0, 10.0, "1,234", 10.0));
            spans.push(make_span_text(480.0, y - 0.5, 40.0, 10.0, "5.6%", 10.0));
        }
        assert!(
            cut_of(&spans).is_none(),
            "label and value cells must not become two columns"
        );
    }

    /// 1602.03238 page 24: a fee column and two price columns under their headers, every row
    /// on one baseline. The empty corridor between the price columns is a valid valley, but
    /// the cut separates a number from the number beside it on every row, so it is refused
    /// and the table reads row by row.
    #[test]
    fn a_numeric_table_on_exact_baselines_is_not_cut_between_its_value_columns() {
        let mut spans = vec![
            make_span_text(223.6, 654.6, 5.9, 9.0, "α", 9.0),
            make_span_text(245.4, 652.5, 74.1, 9.0, "GHQC (ρ = −0.3)", 9.0),
            make_span_text(331.6, 652.5, 66.8, 9.0, "GHQC (ρ = 0.3)", 9.0),
        ];
        let rows = [
            ("0", "1.08348", "1.10173"),
            ("25", "1.06651", "1.08367"),
            ("50", "1.05107", "1.06707"),
            ("75", "1.03719", "1.05184"),
            ("100", "1.02484", "1.03804"),
            ("125", "1.01389", "1.02558"),
            ("150", "1.00408", "1.01446"),
            ("175", "0.995356", "1.00463"),
            ("200", "0.987673", "0.996057"),
        ];
        for (i, (fee, negative, positive)) in rows.into_iter().enumerate() {
            let y = 634.8 - i as f32 * 14.25;
            spans.push(make_span_text(222.0, y, 9.2, 9.0, fee, 9.0));
            spans.push(make_span_text(267.4, y, 29.9, 9.0, negative, 9.0));
            spans.push(make_span_text(349.9, y, 29.9, 9.0, positive, 9.0));
        }
        assert!(
            cut_of(&spans).is_none(),
            "the value columns of a numeric table must not become two columns"
        );
    }

    /// A right block taller than the left block, on offset baselines, shares rows with it and
    /// is cut.
    #[test]
    fn a_taller_right_block_on_offset_baselines_is_still_cut() {
        let mut spans = column_lines(50.0, &[600.0, 580.0, 560.0, 540.0]);
        spans.extend(column_lines(
            350.0,
            &[683.0, 663.0, 643.0, 623.0, 603.0, 583.0, 563.0, 543.0, 523.0],
        ));
        let (l, r) = cut_of(&spans).expect("overlapping rows are a column cut");
        assert_eq!((l, r), ((0..4).collect::<Vec<_>>(), (4..13).collect::<Vec<_>>()));
    }

    /// GH#2116 geometry on an 842 x 595 pt two-up sheet: a left slide of short 6pt bullet
    /// lines (x 138..208, y 340..450) beside right body text of full 295pt lines at 9.9pt
    /// leading 11.9 (x 484, y 270..472). The two leadings differ, so four of the bullets sit
    /// 0.5pt off a body baseline by chance. Returns `(spans, left_count)`; the left spans
    /// come first. ~keep
    fn gh2116_two_up_sheet() -> (Vec<TextSpan>, usize) {
        let body_y = |k: usize| 270.0 + k as f32 * 11.9;
        let mut spans = Vec::new();
        for k in [6, 8, 10, 12] {
            spans.push(make_span_text(
                138.0,
                body_y(k) + 0.5,
                70.0,
                6.0,
                "slide bullet text",
                6.0,
            ));
        }
        for k in 6..16 {
            spans.push(make_span_text(
                138.0,
                body_y(k) + 6.0,
                70.0,
                6.0,
                "slide bullet text",
                6.0,
            ));
        }
        let left_count = spans.len();
        for k in 0..18 {
            spans.push(make_span_text(
                484.0,
                body_y(k),
                295.0,
                9.9,
                "right page body text line of words",
                9.9,
            ));
        }
        (spans, left_count)
    }

    /// A column cut was refused here since 1.3.9: `cuts_label_value_rows` read four
    /// coincidentally near baselines as label/value rows, the page fell through to the row
    /// split, and the two halves were read line by line. Four paired rows out of 14 left
    /// lines are not a form. ~keep
    #[test]
    fn horizontal_split_cuts_two_up_pages_with_chance_baseline_matches_gh2116() {
        let (spans, left_count) = gh2116_two_up_sheet();
        let indices: Vec<usize> = (0..spans.len()).collect();
        let strategy = XYCutStrategy::new();

        let (left, right) = strategy
            .find_horizontal_split_indexed(&spans, &indices)
            .expect("the 160pt gutter between the halves must be cut");

        assert_eq!(left, (0..left_count).collect::<Vec<_>>(), "left half");
        assert_eq!(right, (left_count..spans.len()).collect::<Vec<_>>(), "right half");
    }

    #[test]
    fn partition_reads_the_left_page_before_the_right_page_gh2116() {
        let (spans, left_count) = gh2116_two_up_sheet();
        let indices: Vec<usize> = (0..spans.len()).collect();
        let strategy = XYCutStrategy::new();

        let order: Vec<usize> = strategy
            .partition_indexed(&spans, &indices)
            .into_iter()
            .flatten()
            .collect();

        assert_eq!(order.len(), spans.len(), "no span may be dropped");
        let last_left = order.iter().rposition(|&i| i < left_count).expect("left spans present");
        let first_right = order
            .iter()
            .position(|&i| i >= left_count)
            .expect("right spans present");
        assert!(
            last_left < first_right,
            "every left span precedes every right span: {order:?}"
        );
    }

    /// Real span geometry (x, y, width, height, font size, text) of irs-p590b--2024 p29, above y 300.
    #[rustfmt::skip]
    const IRS_P590B_P29: &[(f32, f32, f32, f32, f32, &str)] = &[
        (42.0, 738.5, 239.664, 12.0, 12.0, "Early Distribution Repayments Worksheet"),
        (423.87598, 738.5, 118.091995, 12.0, 12.0, "Keep for Your Records"),
        (54.73003, 717.46484, 6.672001, 8.0, 8.0, "1."),
        (65.50012, 717.46484, 85.816, 8.0, 8.0, "Total distribution amount"),
        (159.50012, 717.46484, 282.08047, 8.0, 8.0, "............................................................"),
        (454.70422, 717.46484, 6.672001, 8.0, 8.0, "1."),
        (54.73003, 701.66486, 6.672001, 8.0, 8.0, "2."),
        (65.50012, 701.66486, 111.328, 8.0, 8.0, "Current year repayment amount"),
        (182.99612, 701.66486, 258.5737, 8.0, 8.0, "......................................................."),
        (454.70422, 701.66486, 6.672001, 8.0, 8.0, "2."),
        (54.73003, 685.86487, 6.672001, 8.0, 8.0, "3."),
        (65.50012, 685.86487, 100.784004, 8.0, 8.0, "Amount repaid in prior years "),
        (173.60413, 685.86487, 267.9764, 8.0, 8.0, "........................................................."),
        (454.70422, 685.86487, 6.672001, 8.0, 8.0, "3."),
        (54.73003, 670.0649, 6.672001, 8.0, 8.0, "4."),
        (65.50012, 670.0649, 124.856, 8.0, 8.0, "Total repayments. Add lines 2 and 3"),
        (197.10011, 670.0649, 244.46968, 8.0, 8.0, "...................................................."),
        (454.70422, 670.0649, 6.672001, 8.0, 8.0, "4."),
        (54.73003, 654.26483, 6.672001, 8.0, 8.0, "5."),
        (65.50012, 654.26483, 198.63202, 8.0, 8.0, "Distribution amount not repaid. Subtract line 4 from line 1"),
        (272.3001, 654.26483, 169.24825, 8.0, 8.0, "...................................."),
        (454.70422, 654.26483, 6.672001, 8.0, 8.0, "5."),
        (54.73003, 638.46484, 6.672001, 8.0, 8.0, "6."),
        (65.50012, 638.46484, 95.26399, 8.0, 8.0, "Basis in the retirement plan"),
        (168.90012, 638.46484, 272.67776, 8.0, 8.0, ".........................................................."),
        (454.70422, 638.46484, 6.672001, 8.0, 8.0, "6."),
        (54.73003, 622.66486, 6.672001, 8.0, 8.0, "7."),
        (65.50012, 622.66486, 171.67203, 8.0, 8.0, "Value of the retirement plan at the end of the year"),
        (244.10013, 622.66486, 197.45628, 8.0, 8.0, ".........................................."),
        (454.70422, 622.66486, 6.672001, 8.0, 8.0, "7."),
        (54.73003, 606.86487, 6.672001, 8.0, 8.0, "8."),
        (65.50012, 606.86487, 341.39203, 8.0, 8.0, "Divide line 6 by line 7. Enter the result as a decimal (rounded to at least three places). This is your "),
        (406.93216, 606.86487, 10.608, 8.0, 8.0, "tax"),
        (417.54016, 606.86487, 2.664, 8.0, 8.0, "-"),
        (420.20416, 606.86487, 15.832001, 8.0, 8.0, "free/"),
        (65.50018, 596.86487, 42.912003, 8.0, 8.0, "taxable ratio"),
        (112.50018, 596.86487, 329.09402, 8.0, 8.0, "......................................................................"),
        (454.70422, 596.86487, 6.672001, 8.0, 8.0, "8."),
        (54.73003, 581.0649, 6.672001, 8.0, 8.0, "9."),
        (65.50012, 581.0649, 78.888, 8.0, 8.0, "Multiply line 2 by line 8"),
        (150.10013, 581.0649, 291.4832, 8.0, 8.0, ".............................................................."),
        (454.70422, 581.0649, 6.672001, 8.0, 8.0, "9."),
        (50.282032, 565.26483, 11.120001, 8.0, 8.0, "10."),
        (65.50012, 565.26483, 373.80002, 8.0, 8.0, "Subtract line 9 from line 2. Reduce your AGI by this amount (in addition to any other changes you make) on "),
        (65.50015, 555.26483, 73.176, 8.0, 8.0, "your amended return"),
        (145.39615, 555.26483, 296.18454, 8.0, 8.0, "..............................................................."),
        (450.25623, 555.26483, 11.120001, 8.0, 8.0, "10."),
        (42.0, 534.7824, 257.46002, 10.0, 10.0, "an additional tax of $300 (10% (0.10) × $3,000). He files "),
        (315.0, 534.7824, 141.55533, 10.0, 10.0, "Figuring the taxable amount. "),
        (458.86533, 534.7824, 111.110016, 10.0, 10.0, "When you make a repay-"),
        (42.00004, 523.2824, 89.15, 10.0, 10.0, "Form 5329. See the "),
        (131.16003, 523.2824, 20.61, 10.0, 10.0, "filled"),
        (151.78003, 523.2824, 3.3300002, 10.0, 10.0, "-"),
        (155.11005, 523.2824, 57.680004, 10.0, 10.0, "in Form 5329"),
        (212.79005, 523.2824, 26.760002, 10.0, 10.0, ", later."),
        (315.00238, 523.2824, 257.43, 10.0, 10.0, "ment in a year other than the distribution year, you must "),
        (314.99603, 511.7824, 257.44003, 10.0, 10.0, "figure the amount you must reduce your taxable income in "),
        (78.000046, 506.7824, 218.99, 10.0, 10.0, "Early distributions of funds from a SIMPLE retire-"),
        (315.00476, 500.2824, 257.46997, 10.0, 10.0, "the year of the distribution. If you are repaying less than "),
        (104.41661, 495.2824, 195.05003, 10.0, 10.0, "account made within 2 years of beginning "),
        (54.11539, 491.69452, 6.3398104, 19.03847, 19.03847, "!"),
        (77.99661, 491.69452, 24.570002, 10.0, 10.0, "ment "),
        (314.99554, 488.7824, 255.04001, 10.0, 10.0, "the full distribution, you must figure the part of the distribu-"),
        (43.471153, 484.6849, 27.71759, 5.365387, 5.365387, "CAUTION"),
        (78.00454, 483.7824, 221.41003, 10.0, 10.0, "participation in the SIMPLE are subject to a 25%, "),
        (314.99817, 477.2824, 257.46008, 10.0, 10.0, "tion that was taxable when distributed. This will be the "),
        (42.00206, 472.2824, 178.72, 10.0, 10.0, "rather than a 10%, early distributions tax."),
        (314.999, 465.7824, 243.84003, 10.0, 10.0, "amount you lower your income on your amended return."),
        (315.0, 445.2824, 128.22656, 10.0, 10.0, "The tax-free/taxable ratio. "),
        (445.53656, 445.2824, 126.898315, 10.0, 10.0, "The tax-free/taxable ratio is "),
        (42.0, 442.55, 175.212, 12.0, 12.0, "Early Distribution Repayments"),
        (314.9997, 433.7824, 254.99004, 10.0, 10.0, "that fraction arrived at by dividing the retirement plans ba-"),
        (315.0031, 422.2824, 257.38007, 10.0, 10.0, "sis by the value of the retirement plan at the end of the "),
        (42.00201, 419.3379, 254.95003, 10.0, 10.0, "Certain early distributions are excepted from the 10% ad-"),
        (315.00458, 410.7824, 257.44006, 10.0, 10.0, "year. This ratio is used to determine what portion of the "),
        (41.99793, 407.8379, 257.38004, 10.0, 10.0, "ditional tax and may be repaid to an eligible retirement "),
        (315.00116, 399.2824, 254.96997, 10.0, 10.0, "distribution you are repaying was taxable when distrib-"),
        (41.9966, 396.3379, 257.42, 10.0, 10.0, "plan, which includes an IRA. These distributions are "),
        (314.9975, 387.7824, 257.44, 10.0, 10.0, "uted. This will be the amount you reduce your income on "),
        (41.99586, 384.8379, 255.00996, 10.0, 10.0, "known as “early distributions whose repayments are trea-"),
        (315.00345, 376.2824, 94.25, 10.0, 10.0, "your amended return."),
        (42.00365, 373.3379, 71.47, 10.0, 10.0, "ted as rollovers.”"),
        (42.0, 352.8379, 257.72, 10.0, 10.0, "Early distributions whose repayments are treated as "),
        (467.89386, 352.01483, 77.832, 8.0, 8.0, "Retirement Plan Basis"),
        (42.00355, 341.3379, 51.773052, 10.0, 10.0, "rollovers.  "),
        (96.08661, 341.3379, 200.89005, 10.0, 10.0, "This phrase describes the following distribu-"),
        (329.888, 337.61484, 75.600006, 8.0, 8.0, "Tax-free/taxable ratio "),
        (429.66946, 337.61484, 4.688, 8.0, 8.0, "="),
        (452.85382, 337.21484, 110.119995, 8.0, 8.0, "Value of the Retirement Plan at "),
        (42.00188, 329.8379, 23.860003, 10.0, 10.0, "tions:"),
        (475.29382, 327.21484, 65.256004, 8.0, 8.0, "the end of the year"),
        (48.00588, 312.85547, 4.692, 12.0, 12.0, "•"),
        (58.99788, 312.85547, 169.37, 10.0, 10.0, "Qualified birth or adoption distributions"),
        (228.36787, 313.3379, 2.7800002, 10.0, 10.0, "."),
    ];
    /// Real span geometry of fr-2026-08190-hcbs p15.
    #[rustfmt::skip]
    const FR_HCBS_P15: &[(f32, f32, f32, f32, f32, &str)] = &[
        (145.72, 750.0, 76.78791, 10.0, 10.0, "Federal Register"),
        (224.1298, 750.0, 246.93056, 10.0, 10.0, "/ Vol. 91, No. 81 / Tuesday, April 28, 2026 / Notices "),
        (536.42, 750.0, 33.638004, 11.0, 11.0, "22837 "),
        (84.8, 724.0, 195.5537, 10.0, 10.0, "TABLE 5—PROPOSED VOLUNTARY MEASURES"),
        (280.3537, 724.0, 30.640015, 8.1882, 8.1882, " IN THE"),
        (314.3128, 724.0, 215.5658, 10.0, 10.0, "2028 HCBS QUALITY MEASURE SET—Continued "),
        (308.379, 707.5, 41.999306, 7.0, 7.0, "Type of data "),
        (388.494, 707.5, 33.835205, 7.0, 7.0, "Method of "),
        (497.176, 707.5, 31.899002, 7.0, 7.0, "Technical "),
        (76.0, 704.0, 32.652203, 7.0, 7.0, "CMIT No. "),
        (144.817, 704.0, 56.389206, 7.0, 7.0, "Measure steward "),
        (228.6161, 704.0, 49.389206, 7.0, 7.0, "Measure name "),
        (317.69598, 700.5, 22.953001, 7.0, 7.0, "source "),
        (377.434, 700.5, 55.99231, 7.0, 7.0, "reporting to CMS "),
        (487.537, 700.5, 42.014008, 7.0, 7.0, "specifications"),
        (530.6947, 700.5, 6.0559525, 4.55, 4.55, "46"),
        (536.7507, 700.5002, 1.9460002, 7.0, 7.0, " "),
        (457.3, 685.1, 43.960007, 7.0, 7.0, "Denominator: "),
        (501.638, 685.1, 59.87731, 7.0, 7.0, "A statistically valid "),
        (464.3, 677.099, 99.17041, 7.0, 7.0, "random sample of inpatient dis-"),
        (464.3, 669.098, 101.10451, 7.0, 7.0, "charges drawn from the eligible "),
        (464.3, 661.09705, 99.56941, 7.0, 7.0, "population. The denominator is "),
        (464.3, 653.09607, 91.7875, 7.0, 7.0, "based on discharges, not on "),
        (464.3, 645.0951, 94.5063, 7.0, 7.0, "participants. Participants may "),
        (464.3, 637.0941, 95.6676, 7.0, 7.0, "appear more than once in the "),
        (464.3, 629.09314, 26.453003, 7.0, 7.0, "sample. "),
        (45.3, 621.1001, 92.289215, 7.0, 7.0, "01255–01–C–LTSS .............. "),
        (144.59851, 621.1001, 54.806305, 7.0, 7.0, "CMS .................. "),
        (206.39801, 621.1001, 87.11431, 7.0, 7.0, "MLTSS–5: Screening, Risk "),
        (305.19598, 621.10016, 42.014004, 7.0, 7.0, "Assessment/ "),
        (358.494, 621.1002, 91.5061, 7.0, 7.0, "MDCT ..................................."),
        (457.292, 621.1002, 36.953003, 7.0, 7.0, "Numerator: "),
        (494.623, 621.1002, 64.55331, 7.0, 7.0, "The number of Med-"),
        (213.398, 613.0991, 80.89341, 7.0, 7.0, "Assessment, and Plan of "),
        (312.19598, 613.0992, 34.610104, 7.0, 7.0, "Case Man-"),
        (464.292, 613.09924, 95.6634, 7.0, 7.0, "icaid MLTSS participants who "),
        (213.398, 605.09814, 74.66341, 7.0, 7.0, "Care to Prevent Future "),
        (312.19598, 605.0982, 29.183004, 7.0, 7.0, "agement "),
        (464.292, 605.09827, 99.1844, 7.0, 7.0, "have documentation of an eval-"),
        (213.398, 597.09717, 16.723001, 7.0, 7.0, "Falls."),
        (312.19598, 597.0972, 25.284002, 7.0, 7.0, "System."),
        (464.292, 597.0973, 103.4565, 7.0, 7.0, "uation of whether the participant "),
        (464.292, 589.0963, 96.44251, 7.0, 7.0, "has experienced a fall or prob-"),
        (464.292, 581.09534, 82.82051, 7.0, 7.0, "lems with balance or gait. "),
        (457.3, 573.1003, 43.960007, 7.0, 7.0, "Denominator: "),
        (501.638, 573.1003, 59.87731, 7.0, 7.0, "A statistically valid "),
        (464.3, 565.0993, 89.440414, 7.0, 7.0, "random sample of Medicaid "),
        (464.3, 557.0983, 101.494415, 7.0, 7.0, "MLTSS participants drawn from "),
        (464.3, 549.09735, 72.73631, 7.0, 7.0, "the eligible population. "),
        (45.3, 541.1003, 92.31229, 7.0, 7.0, "Varies ................................... "),
        (144.59848, 541.1003, 54.7986, 7.0, 7.0, "Varies ................ "),
        (206.39798, 541.1003, 82.818405, 7.0, 7.0, "Any HCBS CAHPS, NCI– "),
        (305.19598, 541.0933, 37.345, 7.0, 7.0, "Participant- "),
        (358.494, 541.0934, 81.283295, 7.0, 7.0, "HCBS CAHPS database, "),
        (457.292, 541.0864, 23.730003, 7.0, 7.0, "Varies. "),
        (213.398, 533.0993, 73.08842, 7.0, 7.0, "AD, NCI–IDD, or POM "),
        (312.19598, 533.09235, 30.737001, 7.0, 7.0, "Reported "),
        (365.494, 533.0924, 78.16131, 7.0, 7.0, "NCI–AD survey data col-"),
        (213.398, 525.0983, 77.778404, 7.0, 7.0, "measure not included in "),
        (312.19598, 525.0914, 40.460003, 7.0, 7.0, "Data/Survey."),
        (365.494, 525.09143, 77.7693, 7.0, 7.0, "lection, NCI–IDD survey "),
        (213.398, 517.09735, 78.55541, 7.0, 7.0, "the proposed list of man-"),
        (365.494, 517.09045, 82.43342, 7.0, 7.0, "data collection, or MDCT, "),
        (213.398, 509.09634, 54.45511, 7.0, 7.0, "datory measures."),
        (365.494, 509.08945, 43.17811, 7.0, 7.0, "as applicable."),
        (45.0, 476.7, 168.19559, 9.0, 9.0, "C. Proposed Stratification Requirements "),
        (222.00299, 476.72723, 147.34259, 9.0, 9.0, "proposed mandatory measures that "),
        (399.00598, 476.77246, 145.25641, 9.0, 9.0, "measures and the factors by which "),
        (222.00299, 466.62924, 156.27602, 9.0, 9.0, "would require stratification using the "),
        (399.00598, 466.77347, 160.27202, 9.0, 9.0, "States must report stratified measures, "),
        (54.0, 462.696, 155.20679, 9.0, 9.0, "As discussed earlier in section I.B. of "),
        (222.00299, 456.53125, 156.312, 9.0, 9.0, "likely maximum number of measures "),
        (399.00598, 456.77448, 149.78702, 9.0, 9.0, "the Secretary will consider whether "),
        (45.0, 452.69702, 150.2514, 9.0, 9.0, "this notice with comment period, at "),
        (399.00598, 446.77548, 130.779, 9.0, 9.0, "such stratified sampling can be "),
        (222.00299, 446.43326, 164.21579, 9.0, 9.0, "that States would need to report, rather "),
        (45.0, 442.69803, 161.3043, 9.0, 9.0, "§ 441.312(f), we established a phase-in "),
        (399.00598, 436.7765, 164.27701, 9.0, 9.0, "accomplished based on valid statistical "),
        (222.00299, 436.33527, 143.2674, 9.0, 9.0, "than the total number of proposed "),
        (45.0, 432.69904, 151.776, 9.0, 9.0, "schedule for stratified reporting that "),
        (399.00598, 426.7775, 145.32661, 9.0, 9.0, "methods, without risking violating "),
        (222.00299, 426.23727, 163.78738, 9.0, 9.0, "mandatory measures in the 2028 HCBS "),
        (45.0, 422.70004, 167.24341, 9.0, 9.0, "requires States to provide stratified data "),
        (399.00598, 416.7785, 159.81299, 9.0, 9.0, "beneficiary privacy, and, for measures "),
        (222.00299, 416.23828, 157.284, 9.0, 9.0, "Quality Measure Set. Specifically, we "),
        (45.0, 412.70105, 153.1872, 9.0, 9.0, "for 25 percent of the measures in the "),
        (399.00598, 406.7795, 148.806, 9.0, 9.0, "obtained from surveys, whether the "),
        (222.00299, 406.2393, 160.7544, 9.0, 9.0, "are soliciting comments on whether to "),
        (45.0, 402.70206, 154.7388, 9.0, 9.0, "HCBS Quality Measure Set by July 9, "),
        (399.00598, 396.78052, 161.78401, 9.0, 9.0, "original survey instrument collects the "),
        (222.00299, 396.2403, 170.20981, 9.0, 9.0, "require States to report stratified data for "),
        (45.0, 392.70306, 155.24818, 9.0, 9.0, "2028, 50 percent by July 9, 2030, and "),
        (399.00598, 386.78152, 164.7594, 9.0, 9.0, "variables or factors necessary to stratify "),
        (222.00299, 386.2413, 150.2694, 9.0, 9.0, "five of the mandatory measures. We "),
        (45.0, 382.70407, 153.24117, 9.0, 9.0, "100 percent by July 9, 2032. To meet "),
        (399.00598, 376.78253, 141.76439, 9.0, 9.0, "the measures. We believe that our "),
        (222.00299, 376.2423, 159.804, 9.0, 9.0, "believe this approach more effectively "),
        (45.0, 372.70508, 163.2564, 9.0, 9.0, "this requirement, States are required to "),
        (399.00598, 366.78354, 136.296, 9.0, 9.0, "proposal to not require stratified "),
        (222.00299, 366.24332, 164.781, 9.0, 9.0, "recognizes the practical implications of "),
        (45.0, 362.7061, 164.22478, 9.0, 9.0, "provide stratified data for 25 percent of "),
        (399.00598, 356.78455, 148.2624, 9.0, 9.0, "reporting of survey measures in the "),
        (222.00299, 356.24432, 153.73979, 9.0, 9.0, "the design of the 2028 HCBS Quality "),
        (45.0, 352.7071, 152.2764, 9.0, 9.0, "the mandatory measures in the 2028 "),
        (399.00598, 346.78555, 145.27441, 9.0, 9.0, "2028 HCBS Quality Measure Set is "),
        (222.00299, 346.24533, 166.22281, 9.0, 9.0, "Measure Set than an approach based on "),
        (45.0, 342.7081, 158.75641, 9.0, 9.0, "HCBS Quality Measure Set. In section "),
        (399.00598, 336.78656, 167.30731, 9.0, 9.0, "consistent with § 441.312(f). We request "),
        (222.00299, 336.24634, 165.76738, 9.0, 9.0, "the total number of proposed measures. "),
        (45.0, 332.7091, 139.2534, 9.0, 9.0, "II.A. of this notice with comment "),
        (399.00598, 326.78757, 157.806, 9.0, 9.0, "comment on our proposals, including "),
        (45.0, 322.7101, 135.75241, 9.0, 9.0, "period, we indicated that we are "),
        (231.00299, 323.04333, 148.79701, 9.0, 9.0, "The specific measures proposed for "),
        (399.00598, 316.78857, 161.7624, 9.0, 9.0, "whether any of the measures proposed "),
        (45.0, 312.71112, 145.791, 9.0, 9.0, "soliciting comments on whether to "),
        (222.00299, 313.04434, 161.27101, 9.0, 9.0, "required stratification are identified in "),
        (399.00598, 306.78958, 163.25641, 9.0, 9.0, "for required stratification would not be "),
        (45.0, 302.71213, 131.7744, 9.0, 9.0, "include a total of 23 mandatory "),
        (222.00299, 303.04535, 152.6832, 9.0, 9.0, "Table 4 in section II.A. of this notice "),
        (399.00598, 296.7906, 151.7364, 9.0, 9.0, "feasible for States to stratify without "),
        (45.0, 292.71313, 150.2784, 9.0, 9.0, "measures in the 2028 HCBS Quality "),
        (222.00299, 293.04636, 161.75339, 9.0, 9.0, "with comment period and include two "),
        (399.00598, 286.7916, 156.7584, 9.0, 9.0, "undue burden or cost, whether States "),
        (45.0, 282.71414, 167.75641, 9.0, 9.0, "Measure Set. However, we also clarified "),
        (222.00299, 283.04736, 166.27501, 9.0, 9.0, "assessment and care planning measures "),
        (399.00598, 276.7926, 165.6882, 9.0, 9.0, "should be required to stratify any of the "),
        (45.0, 272.71515, 150.2298, 9.0, 9.0, "that we are not proposing to require "),
        (222.00299, 273.04837, 135.315, 9.0, 9.0, "(LTSS–1 and LTSS–2) and three "),
        (399.00598, 266.7936, 162.88022, 9.0, 9.0, "mandatory participant-reported survey "),
        (45.0, 262.71616, 146.72879, 9.0, 9.0, "States to report on all 23 measures. "),
        (222.00299, 263.04938, 163.8306, 9.0, 9.0, "administrative data measures (LTSS–6, "),
        (399.00598, 256.79462, 154.29599, 9.0, 9.0, "measures, and whether the proposed "),
        (45.0, 252.71716, 154.75139, 9.0, 9.0, "Instead, the number of measures that "),
        (222.00299, 253.05038, 162.2844, 9.0, 9.0, "LTSS–7, and LTSS–8). We believe that "),
        (399.00598, 246.79562, 166.8096, 9.0, 9.0, "stratification requirements would result "),
        (45.0, 242.71817, 167.2002, 9.0, 9.0, "each State would need to report in 2028 "),
        (222.00299, 243.05139, 165.20581, 9.0, 9.0, "these measures are feasible for States to "),
        (399.00598, 236.79663, 93.8466, 9.0, 9.0, "in undue privacy risk. "),
        (45.0, 232.71918, 155.7684, 9.0, 9.0, "would vary based on the populations "),
        (222.00299, 233.0524, 168.2334, 9.0, 9.0, "stratify, and that the administrative data "),
        (408.00598, 227.59863, 134.2278, 9.0, 9.0, "For each of the measures we are "),
        (45.0, 222.72018, 153.2664, 9.0, 9.0, "served in the State’s HCBS programs "),
        (222.00299, 223.0534, 135.792, 9.0, 9.0, "measures in particular would be "),
        (399.00598, 217.59964, 145.791, 9.0, 9.0, "soliciting comments on whether to "),
        (45.0, 212.72119, 162.7128, 9.0, 9.0, "and the survey(s) selected by the State. "),
        (222.00299, 213.05441, 128.304, 9.0, 9.0, "relatively low burden for State "),
        (399.00598, 207.60065, 132.7554, 9.0, 9.0, "require States to stratify, we are "),
        (45.0, 202.7222, 167.2038, 9.0, 9.0, "We further clarified that we believe that "),
        (222.00299, 203.05542, 169.2504, 9.0, 9.0, "reporting, particularly for States that opt "),
        (399.00598, 197.60165, 145.791, 9.0, 9.0, "soliciting comments on whether to "),
        (45.0, 192.7232, 157.68718, 9.0, 9.0, "each State would need to report up to "),
        (222.00299, 193.05643, 154.6812, 9.0, 9.0, "for CMS to report the results on their "),
        (399.00598, 187.60266, 146.8476, 9.0, 9.0, "require stratification by geography, "),
        (45.0, 182.72421, 167.7744, 9.0, 9.0, "19 proposed mandatory measures in the "),
        (222.00299, 183.05743, 159.76439, 9.0, 9.0, "behalf. Further, we are concerned that "),
        (399.00598, 177.60367, 147.2544, 9.0, 9.0, "using a minimum standard of core- "),
        (45.0, 172.72522, 158.7438, 9.0, 9.0, "2028 HCBS Quality Measure Set. As a "),
        (222.00299, 173.05844, 130.8276, 9.0, 9.0, "requiring stratified reporting of "),
        (399.00598, 167.60468, 117.862206, 9.0, 9.0, "based statistical area (CBSA)"),
        (518.3622, 167.60468, 7.7862244, 5.85, 5.85, "47"),
        (528.6083, 167.5, 28.414803, 9.0, 9.0, "with a "),
        (45.0, 162.72623, 156.7494, 9.0, 9.0, "result, we are soliciting comments on "),
        (222.00299, 163.05945, 148.8672, 9.0, 9.0, "participant-reported measures from "),
        (398.99927, 157.501, 143.35559, 9.0, 9.0, "recommendation to move towards "),
        (45.0, 152.72723, 151.7634, 9.0, 9.0, "whether to determine the number of "),
        (222.00299, 153.06046, 149.27939, 9.0, 9.0, "experience of care surveys could be "),
        (398.99927, 147.50201, 153.8982, 9.0, 9.0, "Rural-Urban Commuting Area Codes."),
        (552.8986, 147.50201, 7.7862244, 5.85, 5.85, "48"),
        (560.6847, 147.5, 2.5020003, 9.0, 9.0, " "),
        (222.00299, 143.06146, 163.19879, 9.0, 9.0, "difficult for States to implement due to "),
        (398.9997, 137.501, 133.2774, 9.0, 9.0, "We are not proposing to require "),
        (52.0, 134.9147, 6.0559525, 4.55, 4.55, "46"),
        (59.1959, 133.1, 153.43863, 7.0, 7.0, "For the measure with separate FFS and MLTSS "),
        (222.00299, 133.06247, 116.31061, 9.0, 9.0, "small sample sizes, missing "),
        (398.9997, 127.50201, 158.7564, 9.0, 9.0, "stratification for any other factors. We "),
        (44.9999, 125.09901, 167.0662, 7.0, 7.0, "versions, there may be some wording differences in "),
        (222.00299, 123.06347, 143.8416, 9.0, 9.0, "demographic information, and the "),
        (398.9997, 117.503006, 163.24739, 9.0, 9.0, "acknowledge that stratified data can be "),
        (44.9999, 117.09801, 150.73381, 7.0, 7.0, "the technical specifications for the FFS and/or "),
        (222.00299, 113.06447, 163.2384, 9.0, 9.0, "potential need to increase sample sizes "),
        (44.9999, 109.09701, 148.8242, 7.0, 7.0, "MLTSS versions compared to the information "),
        (398.9997, 107.504005, 167.78702, 9.0, 9.0, "beneficial for identifying populations or "),
        (222.00299, 103.06547, 146.34361, 9.0, 9.0, "or oversample certain populations, "),
        (44.9999, 101.09601, 127.383194, 7.0, 7.0, "presented in this table. This table is for "),
        (398.9997, 97.505005, 161.2764, 9.0, 9.0, "groups that receive poorer quality care "),
        (44.9999, 93.09501, 139.85791, 7.0, 7.0, "informational purposes only for the ease of "),
        (222.00299, 93.06647, 161.7534, 9.0, 9.0, "which could increase survey costs and "),
        (44.9999, 85.09401, 158.91893, 7.0, 7.0, "commenting on the proposed measures. We refer "),
        (222.00299, 83.06747, 168.291, 9.0, 9.0, "beneficiary burden. As discussed earlier "),
        (406.0, 79.9147, 6.0559525, 4.55, 4.55, "47"),
        (413.196, 78.1, 40.405403, 7.0, 7.0, "Available at "),
        (453.6014, 78.1, 79.08111, 7.0, 7.0, "https://www.census.gov/"),
        (44.9999, 77.09301, 160.05782, 7.0, 7.0, "the reader to the detailed technical specifications "),
        (222.00299, 73.06847, 137.2068, 9.0, 9.0, "in section I.B. of this notice with "),
        (399.0, 70.099, 160.4099, 7.0, 7.0, "geographies/reference-maps/2020/geo/cbsa.html. "),
        (44.9999, 69.09201, 167.03334, 7.0, 7.0, "maintained by the measure steward for the most up "),
        (222.00299, 63.069466, 150.33331, 9.0, 9.0, "comment period, at § 441.312(f), we "),
        (406.0, 62.9147, 6.0559525, 4.55, 4.55, "48"),
        (44.9999, 61.09101, 150.35022, 7.0, 7.0, "to date technical specifications and additional "),
        (413.196, 61.1, 40.405403, 7.0, 7.0, "Available at "),
        (453.6014, 61.1, 102.81671, 7.0, 7.0, "https://www.ers.usda.gov/data- "),
        (44.9999, 53.09001, 95.9728, 7.0, 7.0, "information on the measures. "),
        (222.00299, 53.070465, 141.27301, 9.0, 9.0, "established that, in specifying the "),
        (399.0, 53.099, 150.67079, 7.0, 7.0, "products/rural-urban-commuting-area-codes/. "),
    ];

    fn spans_from_rows(rows: &[(f32, f32, f32, f32, f32, &str)]) -> Vec<TextSpan> {
        rows.iter()
            .map(|&(x, y, width, height, font, text)| make_span_text(x, y, width, height, text, font))
            .collect()
    }

    fn partition_texts(rows: &[(f32, f32, f32, f32, f32, &str)]) -> Vec<String> {
        let spans = spans_from_rows(rows);
        flattened_partition(&XYCutStrategy::new(), &spans)
            .into_iter()
            .map(|i| spans[i].text.clone())
            .collect()
    }

    /// The page tag in the title row is read with the title, before the worksheet it sits above.
    #[test]
    fn partition_reads_the_page_tag_before_the_worksheet_gh3465() {
        let texts = partition_texts(IRS_P590B_P29);
        assert_eq!(
            &texts[..8],
            [
                "Early Distribution Repayments Worksheet",
                "Keep for Your Records",
                "1.",
                "Total distribution amount",
                "............................................................",
                "1.",
                "2.",
                "Current year repayment amount",
            ]
        );
    }

    /// A running head set above a table's first rows is read before them.
    #[test]
    fn partition_reads_the_running_head_before_the_table_cells_gh3465() {
        let texts = partition_texts(FR_HCBS_P15);
        assert_eq!(
            &texts[..8],
            [
                "Federal Register",
                "/ Vol. 91, No. 81 / Tuesday, April 28, 2026 / Notices ",
                "22837 ",
                "TABLE 5—PROPOSED VOLUNTARY MEASURES",
                " IN THE",
                "2028 HCBS QUALITY MEASURE SET—Continued ",
                "CMIT No. ",
                "Measure steward ",
            ]
        );
    }

    /// Inside a header band, a wrapped title merged into one tall span is a single crossing line,
    /// mostly right of the cut: it is still read before the columns beneath it.
    #[test]
    fn column_split_reads_a_merged_wrapped_title_first_inside_a_header_band_gh3465() {
        let strategy = XYCutStrategy::new();
        let mut spans = vec![make_span_text(190.0, 700.0, 340.0, 30.0, &text_of(60, 'T'), 14.0)];
        let (left, right) = push_columns(&mut spans, 690.0, 8, 11.0);
        let indices: Vec<usize> = (0..spans.len()).collect();

        let cut = strategy
            .find_column_cut(&spans, &indices, None, true)
            .expect("the columns start below the title");
        assert_eq!((cut.header, cut.left, cut.right), (vec![0], left, right));
    }

    /// The IRS shape through `find_column_cut`: a title and a tag paired on one row, then rows that
    /// each cross the gutter, then the columns. The header is read row by row, left to right.
    #[test]
    fn column_split_reads_a_paired_title_row_over_crossing_rows_in_rows_gh3465() {
        let strategy = XYCutStrategy::new();
        let mut spans = vec![
            make_span_text(54.0, 720.0, 200.0, 12.0, &text_of(30, 'W'), 12.0),
            make_span_text(400.0, 720.0, 150.0, 12.0, &text_of(20, 'K'), 12.0),
        ];
        for y in [700.0, 688.0, 676.0] {
            spans.push(make_span_text(54.0, y, 400.0, 8.0, &text_of(60, 'd'), 8.0));
            spans.push(make_span_text(500.0, y, 8.0, 8.0, "9.", 8.0));
        }
        let (left, right) = push_columns(&mut spans, 640.0, 8, 11.0);
        let indices: Vec<usize> = (0..spans.len()).collect();

        let cut = strategy
            .find_column_cut(&spans, &indices, None, false)
            .expect("the columns start below the worksheet");
        assert!(cut.header_in_rows);
        assert_eq!(cut.header, vec![0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!((cut.left, cut.right), (left, right));
    }

    /// Two authors on one row over a shared abstract line are an author block, not a worksheet:
    /// the header is cut again into columns, not read row by row.
    #[test]
    fn column_split_does_not_read_an_author_block_in_rows_gh3465() {
        let strategy = XYCutStrategy::new();
        let mut spans = vec![
            make_span_text(70.0, 700.0, 60.0, 11.0, &text_of(12, 'A'), 11.0),
            make_span_text(340.0, 700.0, 60.0, 11.0, &text_of(12, 'B'), 11.0),
            make_span_text(70.0, 686.0, 60.0, 10.0, &text_of(10, 'M'), 9.0),
            make_span_text(340.0, 686.0, 60.0, 10.0, &text_of(10, 'S'), 9.0),
            make_span_text(70.0, 672.0, 60.0, 10.0, &text_of(14, 'e'), 9.0),
            make_span_text(340.0, 672.0, 60.0, 10.0, &text_of(14, 'f'), 9.0),
            make_span_text(54.0, 656.0, 504.0, 10.0, &text_of(110, 'x'), 9.0),
            make_span_text(54.0, 644.0, 504.0, 10.0, &text_of(110, 'y'), 9.0),
        ];
        let (left, right) = push_columns(&mut spans, 618.0, 8, 11.0);
        let indices: Vec<usize> = (0..spans.len()).collect();

        let cut = strategy
            .find_column_cut(&spans, &indices, None, false)
            .expect("the columns start below the abstract");
        assert!(!cut.header_in_rows);
        assert_eq!(cut.header, vec![0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!((cut.left, cut.right), (left, right));
    }

    /// Outside a header band too, a wrapped title merged into one tall span over both columns is
    /// read before them, not after the left column with the side holding most of its ink.
    #[test]
    fn column_split_reads_a_merged_wrapped_title_first_outside_a_header_band_gh3489() {
        let strategy = XYCutStrategy::new();
        let mut spans = vec![make_span_text(190.0, 700.0, 340.0, 30.0, &text_of(60, 'T'), 14.0)];
        let (left, right) = push_columns(&mut spans, 690.0, 8, 11.0);
        let indices: Vec<usize> = (0..spans.len()).collect();

        let cut = strategy
            .find_column_cut(&spans, &indices, None, false)
            .expect("the columns start below the title");
        assert_eq!((cut.header, cut.left, cut.right), (vec![0], left, right));
    }

    /// Through the whole recursion, where the prose detector cuts at the gap between the column
    /// line starts, the merged title is still read before both columns.
    #[test]
    fn partition_reads_a_merged_wrapped_title_before_both_prose_columns_gh3489() {
        let mut spans = vec![make_span_text(190.0, 700.0, 340.0, 30.0, &text_of(60, 'T'), 14.0)];
        let (left, right) = push_columns(&mut spans, 690.0, 8, 11.0);

        let expected: Vec<usize> = [0].into_iter().chain(left).chain(right).collect();
        assert_eq!(flattened_partition(&XYCutStrategy::new(), &spans), expected);
    }

    /// A full-width footer under the columns does not stretch the left column past the merged
    /// title: the title is still read first.
    #[test]
    fn partition_reads_a_merged_wrapped_title_first_above_a_full_width_footer_gh3489() {
        let mut spans = vec![make_span_text(190.0, 700.0, 340.0, 30.0, &text_of(60, 'T'), 14.0)];
        let (left, _) = push_columns(&mut spans, 690.0, 8, 11.0);
        spans.push(make_span_text(54.0, 602.0, 504.0, 8.4, &text_of(110, 'f'), 8.5));

        let order = flattened_partition(&XYCutStrategy::new(), &spans);
        assert_eq!(&order[..2], [0, left[0]]);
    }

    /// Over columns a 10 pt gutter apart, whose rows the line grouping joins into lines as wide as
    /// the region, the merged title is still read first; a full-width footer still does not count.
    #[test]
    fn partition_reads_a_merged_wrapped_title_first_over_a_tight_gutter_gh3489() {
        let mut spans = vec![make_span_text(190.0, 700.0, 340.0, 30.0, &text_of(60, 'T'), 14.0)];
        let mut left = Vec::new();
        for row in 0..8 {
            let y = 690.0 - 12.0 * row as f32;
            left.push(spans.len());
            spans.push(make_span_text(54.0, y, 236.0, 10.0, &text_of(52, 'l'), 10.0));
            spans.push(make_span_text(300.0, y, 236.0, 10.0, &text_of(52, 'r'), 10.0));
        }
        spans.push(make_span_text(54.0, 592.0, 482.0, 10.0, &text_of(105, 'f'), 10.0));

        let order = flattened_partition(&XYCutStrategy::new(), &spans);
        assert_eq!(&order[..2], [0, left[0]]);
    }

    /// A left-column line set as two spans, whose second piece starts past the prose cut, does not
    /// pull the right column's start left of the merged title: the title is still read first.
    #[test]
    fn partition_reads_a_merged_wrapped_title_first_over_split_left_column_lines_gh3489() {
        let mut spans = vec![make_span_text(200.0, 700.0, 330.0, 30.0, &text_of(60, 'T'), 14.0)];
        for row in 0..8 {
            let y = 690.0 - 11.0 * row as f32;
            spans.push(make_span_text(54.0, y, 136.0, 8.4, &text_of(30, 'l'), 8.5));
            spans.push(make_span_text(195.0, y, 95.0, 8.4, &text_of(21, 'm'), 8.5));
            spans.push(make_span_text(322.0, y, 236.0, 8.4, &text_of(51, 'r'), 8.5));
        }

        let order = flattened_partition(&XYCutStrategy::new(), &spans);
        assert_eq!(order[0], 0);
    }

    /// Four authors of three aligned lines each, between a crossing title and a crossing abstract,
    /// stay in the header band: their edges recur only among themselves, above the abstract, so
    /// they are not rows of a body set in more than two columns.
    #[test]
    fn column_split_keeps_an_aligned_four_author_block_in_the_header_gh3490() {
        let strategy = XYCutStrategy::new();
        let mut spans = vec![make_span_text(100.0, 700.0, 380.0, 12.0, &text_of(60, 'T'), 12.0)];
        for y in [686.0, 674.0, 662.0] {
            for x in [40.0, 170.0, 300.0, 430.0] {
                spans.push(make_span_text(x, y, 100.0, 10.0, &text_of(22, 'a'), 10.0));
            }
        }
        for y in [648.0, 636.0] {
            spans.push(make_span_text(60.0, y, 430.0, 10.0, &text_of(95, 'x'), 10.0));
        }
        let header: Vec<usize> = (0..spans.len()).collect();
        let (mut left, mut right) = (Vec::new(), Vec::new());
        for row in 0..6 {
            let y = 622.0 - 12.0 * row as f32;
            left.push(spans.len());
            spans.push(make_span_text(40.0, y, 230.0, 10.0, &text_of(50, 'l'), 10.0));
            right.push(spans.len());
            spans.push(make_span_text(300.0, y, 230.0, 10.0, &text_of(50, 'r'), 10.0));
        }
        let indices: Vec<usize> = (0..spans.len()).collect();

        let cut = strategy
            .find_column_cut(&spans, &indices, None, false)
            .expect("the columns start below the abstract");
        assert_eq!((cut.header, cut.left, cut.right), (header, left, right));
    }

    /// Lines the grouping joined across a seam are no exemption from the straddling check when no
    /// header band was found: the cut stays refused, as the whole-line assignment would put each
    /// joined line on one side.
    #[test]
    fn column_split_declines_joined_seam_lines_without_a_header_band_gh3490() {
        let strategy = XYCutStrategy::new();
        let mut spans = Vec::new();
        for y in [700.0, 676.0] {
            spans.push(make_span_text(40.0, y, 120.0, 12.0, &text_of(26, 'l'), 12.0));
            spans.push(make_span_text(170.5, y, 100.0, 12.0, &text_of(22, 'r'), 12.0));
        }
        for y in [688.0, 664.0, 652.0, 640.0] {
            spans.push(make_span_text(170.5, y, 100.0, 12.0, &text_of(22, 'r'), 12.0));
        }
        let indices: Vec<usize> = (0..spans.len()).collect();
        let split_x = 165.0;

        assert_eq!(strategy.straddling_line_count(&spans, &indices, split_x), 2);
        assert_eq!(
            strategy.header_band_spans(&spans, &indices, split_x),
            (Vec::new(), false)
        );
        assert!(strategy.find_column_cut(&spans, &indices, None, false).is_none());
    }

    /// A one-line heading in the same place is not a merged title: outside a header band it stays
    /// with the side holding most of its ink.
    #[test]
    fn column_split_leaves_a_one_line_heading_with_its_side_outside_a_header_band_gh3489() {
        let strategy = XYCutStrategy::new();
        let mut spans = vec![make_span_text(190.0, 705.0, 340.0, 15.0, &text_of(60, 'T'), 14.0)];
        let (left, right) = push_columns(&mut spans, 690.0, 8, 11.0);
        let indices: Vec<usize> = (0..spans.len()).collect();

        let cut = strategy
            .find_column_cut(&spans, &indices, None, false)
            .expect("the columns start below the heading");
        assert_eq!(cut.header, Vec::<usize>::new());
        assert_eq!(cut.left, left);
        assert_eq!(cut.right, [0].into_iter().chain(right).collect::<Vec<_>>());
    }

    /// A column heading set within an em of the next column's first line is two lines, one on each
    /// side; a short cell beside a title at the same gap is one run of ink.
    #[test]
    fn column_seam_pieces_parts_two_column_lines_but_not_a_short_cell_gh3490() {
        let mut spans = vec![
            make_span_text(45.0, 476.7, 168.0, 9.0, &text_of(40, 'h'), 9.0),
            make_span_text(222.0, 476.7, 147.0, 9.0, &text_of(34, 'b'), 9.0),
            make_span_text(150.0, 400.0, 60.0, 9.0, &text_of(6, 'c'), 9.0),
            make_span_text(218.0, 400.0, 147.0, 9.0, &text_of(34, 't'), 9.0),
        ];
        for y in [466.6, 456.5, 446.4] {
            spans.push(make_span_text(222.0, y, 156.0, 9.0, &text_of(36, 'b'), 9.0));
        }
        let lines: Vec<Vec<usize>> = (0..spans.len()).map(|i| vec![i]).collect();
        let lefts = sorted_line_lefts(&spans, &lines);

        assert_eq!(
            column_seam_pieces(&spans, &[0, 1], 199.0, &lefts),
            Some((vec![0], vec![1]))
        );
        assert_eq!(column_seam_pieces(&spans, &[2, 3], 199.0, &lefts), None);
    }

    /// The first rows of a three-column body under the table on fr-2026-08190-hcbs p15 are read
    /// column by column, not as a header band whose columns interleave with the rest of the body.
    #[test]
    fn partition_reads_the_first_rows_of_a_three_column_body_by_column_gh3490() {
        let texts = partition_texts(FR_HCBS_P15);
        let after = |line: &str| -> &str {
            let at = texts.iter().position(|text| text == line).expect("the line is read");
            &texts[at + 1]
        };
        assert_eq!(
            after("As discussed earlier in section I.B. of "),
            "this notice with comment period, at "
        );
        assert_eq!(
            after("HCBS Quality Measure Set by July 9, "),
            "2028, 50 percent by July 9, 2030, and "
        );
        assert_eq!(
            after("proposed mandatory measures that "),
            "would require stratification using the "
        );
        assert_eq!(
            after("are soliciting comments on whether to "),
            "require States to report stratified data for "
        );
        assert_eq!(
            after("measures and the factors by which "),
            "States must report stratified measures, "
        );
        assert_eq!(
            after("obtained from surveys, whether the "),
            "original survey instrument collects the "
        );
    }

    /// A column cut that is not a running-head cut does not hand the header scope to its parts: a
    /// crossing top row of the right part stays in that part instead of leading the page, read
    /// after the left column and, as a merged title (#3489), before the columns under it.
    #[test]
    fn header_scope_does_not_reach_the_parts_of_an_ordinary_column_cut_gh3465() {
        let strategy = XYCutStrategy::new();
        // A left column, then a right part holding the merged-title shape over two columns.
        let mut spans = vec![make_span_text(590.0, 700.0, 340.0, 30.0, &text_of(60, 'T'), 14.0)];
        for row in 0..8 {
            let y = 690.0 - 11.0 * row as f32;
            spans.push(make_span_text(54.0, y, 236.0, 8.4, &text_of(52, 'l'), 8.5));
            if row < 4 {
                spans.push(make_span_text(454.0, y, 236.0, 8.4, &text_of(52, 'm'), 8.5));
                spans.push(make_span_text(722.0, y, 236.0, 8.4, &text_of(51, 'r'), 8.5));
            }
        }
        let indices: Vec<usize> = (0..spans.len()).collect();
        let order = |in_header: bool| -> Vec<usize> {
            strategy
                .partition_indexed_in(&spans, &indices, 0, in_header)
                .into_iter()
                .flatten()
                .collect()
        };

        let outside = order(false);
        assert_eq!(order(true), outside);
        assert_eq!(
            outside,
            [1, 4, 7, 10, 13, 14, 15, 16, 0, 2, 5, 8, 11, 3, 6, 9, 12],
            "the title stays with the right part"
        );
    }

    /// The author block shape with a crossing line under the names: two stacks of cells, read column
    /// by column, not row by row.
    #[test]
    fn column_split_does_not_read_names_over_a_shared_line_and_cells_in_rows_gh3465() {
        let strategy = XYCutStrategy::new();
        let mut spans = vec![
            make_span_text(70.0, 700.0, 60.0, 11.0, &text_of(12, 'A'), 11.0),
            make_span_text(340.0, 700.0, 60.0, 11.0, &text_of(12, 'B'), 11.0),
            make_span_text(54.0, 686.0, 504.0, 10.0, &text_of(110, 'x'), 9.0),
            make_span_text(70.0, 672.0, 60.0, 10.0, &text_of(10, 'M'), 9.0),
            make_span_text(340.0, 672.0, 60.0, 10.0, &text_of(10, 'S'), 9.0),
            make_span_text(70.0, 658.0, 60.0, 10.0, &text_of(14, 'e'), 9.0),
            make_span_text(340.0, 658.0, 60.0, 10.0, &text_of(14, 'f'), 9.0),
            make_span_text(54.0, 644.0, 504.0, 10.0, &text_of(110, 'y'), 9.0),
            make_span_text(54.0, 632.0, 504.0, 10.0, &text_of(110, 'z'), 9.0),
        ];
        let (left, right) = push_columns(&mut spans, 616.0, 8, 11.0);
        let indices: Vec<usize> = (0..spans.len()).collect();

        let cut = strategy
            .find_column_cut(&spans, &indices, None, false)
            .expect("the columns start below the abstract");
        assert!(!cut.header_in_rows);
        assert_eq!((cut.left, cut.right), (left, right));
    }

    /// A form title and number paired on one row over full-width instructions are read as rows; the
    /// two stacks of field rows below them stay with the columns.
    #[test]
    fn column_split_reads_a_form_title_row_and_instructions_in_rows_gh3465() {
        let strategy = XYCutStrategy::new();
        let mut spans = vec![
            make_span_text(54.0, 720.0, 200.0, 14.0, &text_of(30, 'F'), 14.0),
            make_span_text(400.0, 720.0, 150.0, 14.0, &text_of(14, 'N'), 14.0),
            make_span_text(54.0, 700.0, 504.0, 10.0, &text_of(110, 'i'), 9.0),
            make_span_text(54.0, 688.0, 504.0, 10.0, &text_of(110, 'j'), 9.0),
        ];
        for y in [670.0, 658.0] {
            spans.push(make_span_text(54.0, y, 60.0, 10.0, &text_of(10, 'a'), 9.0));
            spans.push(make_span_text(340.0, y, 60.0, 10.0, &text_of(10, 'b'), 9.0));
        }
        let (left, right) = push_columns(&mut spans, 640.0, 8, 11.0);
        let indices: Vec<usize> = (0..spans.len()).collect();

        let cut = strategy
            .find_column_cut(&spans, &indices, None, false)
            .expect("the columns start below the fields");
        assert!(cut.header_in_rows);
        assert_eq!(cut.header, vec![0, 1, 2, 3]);
        assert_eq!(cut.left, [4, 6].into_iter().chain(left).collect::<Vec<_>>());
        assert_eq!(cut.right, [5, 7].into_iter().chain(right).collect::<Vec<_>>());
    }
}

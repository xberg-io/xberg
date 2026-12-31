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

use super::{ReadingOrderContext, ReadingOrderStrategy};
use crate::error::Result;
use crate::geometry::Rect;
use crate::layout::TextSpan;
use crate::layout::column_tail::{ColumnLine, closes_column_set, column_line_of};
use crate::pipeline::{OrderedTextSpan, ReadingOrderInfo};
use crate::text::region_reads_right_to_left;
use ahash::{AHashMap, AHashSet};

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

#[derive(Clone, Copy, PartialEq, Eq)]
enum PageFooter {
    Centered(usize),
    LeftAlignedPair,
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

/// The span indices listed in `members`, for membership tests. A region builds its own, so its
/// cost follows the region and not the page. ~keep
fn span_mask(members: &[usize]) -> AHashSet<usize> {
    let mask: AHashSet<usize> = members.iter().copied().collect();
    #[cfg(test)]
    SPAN_MASK_ENTRIES.with(|entries| entries.set(entries.get() + mask.len()));
    mask
}

#[cfg(test)]
thread_local! {
    static SPAN_MASK_ENTRIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Weights up to this size leave the running sum of [`fill_projection`] exact enough for any
/// smaller one beside them. No page measures this many points. ~keep
const MAX_SUMMED_WEIGHT: f32 = 1.0e6;

/// The projection profile of `len` bins: each bin is the sum of `weight` over the ranges
/// `start..end` that hold it. A range is never written bin by bin, so the cost does not grow with
/// the product of ranges and bins. A bin that no range holds is exactly zero, and bins between two
/// range edges are equal. ~keep
fn fill_projection(len: usize, ranges: impl Iterator<Item = (usize, usize, f32)>) -> Vec<f32> {
    let mut change = vec![0.0f64; len + 1];
    let mut range_count_change = vec![0isize; len + 1];
    // A non-finite weight would stay in a running sum past the end of its range, and a very large
    // one would absorb the weights added while it is open. Both are summed in a `SumTree`. ~keep
    let mut outsized: Vec<(usize, usize, f32)> = Vec::new();
    for (start, end, weight) in ranges {
        let end = end.min(len);
        if start >= end {
            continue;
        }
        if !weight.is_finite() || weight.abs() > MAX_SUMMED_WEIGHT {
            outsized.push((start, end, weight));
            continue;
        }
        change[start] += f64::from(weight);
        change[end] -= f64::from(weight);
        range_count_change[start] += 1;
        range_count_change[end] -= 1;
    }
    let mut edges: Vec<(usize, usize, f64)> = outsized
        .iter()
        .enumerate()
        .flat_map(|(leaf, &(start, end, weight))| [(start, leaf, f64::from(weight)), (end, leaf, 0.0)])
        .collect();
    edges.sort_unstable_by_key(|&(bin, ..)| bin);
    let mut edges = edges.into_iter().peekable();
    let mut outsized_sum = SumTree::new(outsized.len());

    let (mut sum, mut holding) = (0.0f64, 0isize);
    change
        .iter()
        .zip(&range_count_change)
        .take(len)
        .enumerate()
        .map(|(bin, (&change, &count_change))| {
            holding += count_change;
            sum = if holding == 0 { 0.0 } else { sum + change };
            while let Some((_, leaf, value)) = edges.next_if(|&(edge, ..)| edge <= bin) {
                outsized_sum.set(leaf, value);
            }
            #[cfg(test)]
            PROJECTION_WRITES.with(|writes| writes.set(writes.get() + 1));
            (sum + outsized_sum.total()) as f32
        })
        .collect()
}

/// The sum of the values set in the leaves. Each node is added up again from its two children, so a
/// value that is taken out leaves no residue behind, finite or not. ~keep
struct SumTree {
    /// The root is at 1, the children of `node` at `2 * node` and `2 * node + 1`, and the leaves
    /// are the second half.
    nodes: Vec<f64>,
}

impl SumTree {
    fn new(leaves: usize) -> Self {
        Self {
            nodes: vec![0.0; 2 * leaves.max(1)],
        }
    }

    fn set(&mut self, leaf: usize, value: f64) {
        let mut node = self.nodes.len() / 2 + leaf;
        self.nodes[node] = value;
        while node > 1 {
            node /= 2;
            self.nodes[node] = self.nodes[2 * node] + self.nodes[2 * node + 1];
            #[cfg(test)]
            PROJECTION_WRITES.with(|writes| writes.set(writes.get() + 1));
        }
    }

    fn total(&self) -> f64 {
        self.nodes[1]
    }
}

#[cfg(test)]
thread_local! {
    static PROJECTION_WRITES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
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

/// A narrow seam needs repeated long-line starts at the measured right edge.
/// A single styled continuation near that edge is insufficient evidence.
fn supported_narrow_edge(spans: &[TextSpan], indices: &[usize], right_start: f32) -> bool {
    let rows: AHashSet<_> = indices
        .iter()
        .filter_map(|&i| {
            let span = &spans[i];
            (span.wmode == 0
                && span.font_size > 0.0
                && (span.bbox.left() - right_start).abs() <= (span.font_size * 0.1).min(1.0)
                && span.bbox.width >= MIN_STRADDLING_INK_PTS
                && span
                    .text
                    .split_whitespace()
                    .filter(|w| w.chars().any(char::is_alphabetic))
                    .take(3)
                    .count()
                    == 3)
                .then_some(span.bbox.top().round() as i32)
        })
        .collect();
    rows.len() >= MIN_COLUMN_ROWS
}

/// A positive gap at the independently supported right edge is a column seam,
/// even when the ordinary intra-line gap threshold would join the spans.
fn supported_narrow_seam(start: f32, end: f32, right_start: f32, font: f32) -> bool {
    start > end && (start - right_start).abs() <= (font * 0.1).min(1.0)
}

/// Whether a visual line spans the corridor as one connected heading, rather
/// than two independently supported column lines sharing a baseline.
fn line_crosses_corridor(
    spans: &[TextSpan],
    line: &[usize],
    left_end: f32,
    right_start: f32,
    supported_edge: bool,
) -> bool {
    if line.iter().any(|&i| spans[i].wmode != 0) {
        return false;
    }
    let mut order = line.to_vec();
    order.sort_by(|&a, &b| spans[a].bbox.left().total_cmp(&spans[b].bbox.left()));
    let Some(&first) = order.first() else { return false };
    let mut left = spans[first].bbox.left();
    let mut right = spans[first].bbox.right();
    for &i in order.iter().skip(1) {
        let span = &spans[i];
        if span.bbox.left() - right >= COLUMN_SEAM_MIN_GAP_EM * span.font_size
            || (supported_edge && supported_narrow_seam(span.bbox.left(), right, right_start, span.font_size))
        {
            if left < left_end && right > right_start {
                return true;
            }
            left = span.bbox.left();
            right = span.bbox.right();
        } else {
            right = right.max(span.bbox.right());
        }
    }
    left < left_end && right > right_start
}

/// Extend a long left-column line through adjacent styled spans without
/// crossing the independently measured start of the right column.
fn connected_left_end(spans: &[TextSpan], indices: &[usize], left: &[usize], right_start: f32) -> f32 {
    let mut end = left
        .iter()
        .map(|&i| spans[i].bbox.right())
        .fold(f32::NEG_INFINITY, f32::max);
    if indices.len() > 512 {
        return end;
    }
    let seeds = span_mask(left);
    for mut line in group_indices_into_lines(spans, indices) {
        line.sort_by(|&a, &b| spans[a].bbox.left().total_cmp(&spans[b].bbox.left()));
        for (at, &seed) in line.iter().enumerate() {
            if !seeds.contains(&seed) {
                continue;
            }
            let mut right = spans[seed].bbox.right();
            for &i in &line[at + 1..] {
                let span = &spans[i];
                if span.wmode != 0
                    || span.bbox.left() >= right_start
                    || span.bbox.right() > right_start
                    || span.bbox.left() - right > COLUMN_SEAM_MIN_GAP_EM * span.font_size
                {
                    break;
                }
                right = right.max(span.bbox.right());
            }
            end = end.max(right);
        }
    }
    end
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

    /// Find an isolated footer immediately above a page number. Centered lines must cross the
    /// caller's measured corridor. A left-aligned pair needs stronger isolation from the body.
    fn styled_footer_before_page_number(
        spans: &[TextSpan],
        indices: &[usize],
        number: usize,
        layout: PageFooter,
    ) -> Option<(Vec<usize>, Vec<usize>, f32, f32)> {
        let line_count = match layout {
            PageFooter::Centered(count) => count,
            PageFooter::LeftAlignedPair => 2,
        };
        let left_aligned = layout == PageFooter::LeftAlignedPair;
        let n = &spans[number];
        let others: Vec<_> = indices.iter().copied().filter(|&i| i != number).collect();
        let mut lines = group_indices_into_lines(spans, &others);
        let first = lines.len().checked_sub(line_count)?;
        let (body_lines, footer_lines) = lines.split_at_mut(first);
        if body_lines.is_empty() {
            return None;
        }
        let mut footer = Vec::new();
        let mut common_left = f32::NEG_INFINITY;
        let mut common_right = f32::INFINITY;
        let mut previous: Option<(Rect, f32)> = None;
        let mut upper_bottom = None;
        let mut max_note_size: f32 = 0.0;
        for line in footer_lines {
            // Keep the existing single-line path scoped to styled runs. A two-line
            // footer can have an ordinary unsplit span on either line.
            if line_count == 1 && line.len() <= 1 {
                return None;
            }
            line.sort_by(|&a, &b| spans[a].bbox.left().total_cmp(&spans[b].bbox.left()));
            let mut bounds = spans[*line.first()?].bbox;
            let mut size: f32 = 0.0;
            for &i in line.iter() {
                let span = &spans[i];
                if span.wmode != 0 || span.bbox.left() - bounds.right() > span.font_size * 0.5 {
                    return None;
                }
                bounds = bounds.union(&span.bbox);
                size = size.max(span.font_size);
            }
            let center_distance = (n.bbox.center().x - bounds.center().x).abs();
            if left_aligned {
                if bounds.width < size * 4.0 {
                    return None;
                }
            } else if !(0.0..=(bounds.width * 0.1).max(size * 2.0)).contains(&center_distance) {
                return None;
            }
            if let Some((upper, upper_size)) = previous {
                let separation = upper.top() - bounds.bottom();
                let max_size = size.max(upper_size);
                if !(0.0..=max_size).contains(&separation)
                    || (upper_size - size).abs() > max_size * 0.1
                    || (left_aligned && (upper.left() - bounds.left()).abs() > 1.0)
                {
                    return None;
                }
            } else {
                upper_bottom = Some(bounds.bottom());
                let (footer_edge, body_edge): (f32, fn(&Rect) -> f32) = if line_count == 2 {
                    (bounds.bottom(), Rect::top)
                } else {
                    (bounds.top(), Rect::bottom)
                };
                if !body_lines
                    .iter()
                    .flatten()
                    .all(|&i| footer_edge + size * 0.5 <= body_edge(&spans[i].bbox))
                {
                    return None;
                }
            }
            common_left = common_left.max(bounds.left());
            common_right = common_right.min(bounds.right());
            footer.extend(line.iter().copied());
            max_note_size = max_note_size.max(size);
            previous = Some((bounds, size));
        }
        let (lowest, size) = previous?;
        let (number_edge, footer_edge) = if line_count == 2 {
            (n.bbox.bottom(), lowest.top())
        } else {
            (n.bbox.top(), lowest.bottom())
        };
        let in_footer = span_mask(&footer);
        let body: Vec<_> = others.into_iter().filter(|i| !in_footer.contains(i)).collect();
        if left_aligned {
            let body_bounds = body.iter().map(|&i| spans[i].bbox).reduce(|a, b| a.union(&b))?;
            let mut body_sizes: Vec<_> = body
                .iter()
                .map(|&i| &spans[i])
                .filter(|span| span.bbox.width >= 8.0 * span.font_size)
                .map(|span| span.font_size)
                .collect();
            body_sizes.sort_by(f32::total_cmp);
            let body_size = *body_sizes.get(body_sizes.len() / 2)?;
            // A left-aligned note can end before the gutter. Only treat it as a footer
            // when smaller type and a large blank band distinguish it from a body tail.
            if !(max_note_size <= body_size * 0.85
                && body_bounds.top() - upper_bottom? >= body_size * 8.0
                && (common_left - body_bounds.left()).abs() <= 2.0
                && (n.bbox.center().x - body_bounds.center().x).abs() <= body_size * 2.0)
            {
                return None;
            }
        }
        (number_edge + size * 0.5 <= footer_edge).then_some((body, footer, common_left, common_right))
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
        // A page number can prevent the recovered-column gate from firing.
        // Remove a connected, isolated styled footer only after the remaining
        // text independently establishes the physical two-column corridor.
        if region_kind == RegionKind::Prose
            && indices.len() <= 512
            && let Some(number) = indices
                .iter()
                .copied()
                .min_by(|&a, &b| all_spans[a].bbox.bottom().total_cmp(&all_spans[b].bbox.bottom()))
        {
            let n = &all_spans[number];
            let text = n.text.trim();
            if n.wmode == 0
                && !text.is_empty()
                && text.len() <= 4
                && text.bytes().all(|b| b.is_ascii_digit())
                && n.bbox.width <= n.font_size * 4.0
            {
                for layout in [
                    PageFooter::Centered(2),
                    PageFooter::LeftAlignedPair,
                    PageFooter::Centered(1),
                ] {
                    if let Some((body, footer, left, right)) =
                        Self::styled_footer_before_page_number(all_spans, indices, number, layout)
                    {
                        let body_kind = self.classify_region_kind(all_spans, &body);
                        if let Some((_, Some((left_end, right_start)))) =
                            self.detect_columns_with_terminal_label(all_spans, &body, body_kind)
                            && (layout == PageFooter::LeftAlignedPair || (left < left_end && right > right_start))
                        {
                            let mut result = self.partition_indexed_in(all_spans, &body, depth + 1, in_header);
                            result.push(footer);
                            result.push(vec![number]);
                            proof_4799_branch("numeric_footer");
                            return result;
                        }
                    }
                }
            }
        }
        let original_prose = self.detect_two_column_prose(all_spans, indices, region_kind);
        let recovered = original_prose
            .is_none()
            .then(|| self.detect_columns_with_terminal_label(all_spans, indices, region_kind))
            .flatten()
            .filter(|(cut, physical)| {
                let gutter_x = physical.map_or(*cut, |(left_end, right_start)| {
                    left_end + (right_start - left_end) * 0.5
                });
                let (left, right): (Vec<usize>, Vec<usize>) = indices
                    .iter()
                    .copied()
                    .partition(|&i| all_spans[i].bbox.left() < gutter_x);
                if left.is_empty()
                    || right.is_empty()
                    || Self::right_side_sits_above_left_side(all_spans, &left, &right)
                {
                    return false;
                }
                let lines = group_indices_into_lines(all_spans, indices);
                !self.cuts_numeric_table_rows(all_spans, indices, &lines, gutter_x)
            });
        // A genuine full-width heading/footer can still be peeled before
        // the recovered cut. Never peel a shared paragraph gap: both sides
        // contain ordinary column lines there.
        if let Some((_, Some((left_end, right_start)))) = recovered {
            // An isolated full-width heading between two independently
            // supported column sets must stay between those sets. Do not
            // apply this to ordinary cuts or shared paragraph gaps.
            if indices.len() <= 512 {
                let lines = group_indices_into_lines(all_spans, indices);
                let supported_edge = supported_narrow_edge(all_spans, indices, right_start);
                let crosses =
                    |line: &[usize]| line_crosses_corridor(all_spans, line, left_end, right_start, supported_edge);
                let mut start = 0;
                while start < lines.len() {
                    if !crosses(&lines[start]) {
                        start += 1;
                        continue;
                    }
                    let mut end = start + 1;
                    while end < lines.len() && crosses(&lines[end]) {
                        end += 1;
                    }
                    let band: Vec<_> = lines[start..end].iter().flatten().copied().collect();
                    let above: Vec<_> = lines[..start].iter().flatten().copied().collect();
                    let below: Vec<_> = lines[end..].iter().flatten().copied().collect();
                    let top = band
                        .iter()
                        .map(|&i| all_spans[i].bbox.top())
                        .fold(f32::NEG_INFINITY, f32::max);
                    let bottom = band
                        .iter()
                        .map(|&i| all_spans[i].bbox.bottom())
                        .fold(f32::INFINITY, f32::min);
                    let gap = band.iter().map(|&i| all_spans[i].font_size).fold(0.0, f32::max) * 0.25;
                    let supported = |side: &[usize]| {
                        let mut left = 0;
                        let mut right = 0;
                        for &i in side {
                            let s = &all_spans[i];
                            if s.text
                                .split_whitespace()
                                .filter(|w| w.chars().any(char::is_alphabetic))
                                .take(3)
                                .count()
                                < 3
                            {
                                continue;
                            }
                            if s.bbox.right() <= left_end {
                                left += 1;
                            }
                            if s.bbox.left() >= right_start {
                                right += 1;
                            }
                        }
                        left >= 4 && right >= 4
                    };
                    if supported(&above)
                        && supported(&below)
                        && above.iter().all(|&i| all_spans[i].bbox.bottom() >= top + gap)
                        && below.iter().all(|&i| all_spans[i].bbox.top() + gap <= bottom)
                    {
                        let mut result = self.partition_indexed_in(all_spans, &above, depth + 1, in_header);
                        result.push(self.sort_indices(all_spans, &band));
                        result.extend(self.partition_indexed_in(all_spans, &below, depth + 1, in_header));
                        return result;
                    }
                    start = end;
                }
            }
            // A centered page number can sit below a full-width footer. The
            // absolute bottom span alone then hides the footer from the usual
            // outer-band peel. Require both spans to be isolated and the
            // footer to cross the measured corridor before separating them.
            let page_number = indices
                .iter()
                .copied()
                .min_by(|&a, &b| all_spans[a].bbox.bottom().total_cmp(&all_spans[b].bbox.bottom()));
            if let Some(number) = page_number {
                let n = &all_spans[number];
                let text = n.text.trim();
                let is_page_number = !text.is_empty()
                    && text.len() <= 4
                    && text.bytes().all(|b| b.is_ascii_digit())
                    && n.wmode == 0
                    && n.bbox.width <= n.font_size * 4.0;
                if is_page_number {
                    for line_count in [2, 1] {
                        if let Some((body, footer, left, right)) = Self::styled_footer_before_page_number(
                            all_spans,
                            indices,
                            number,
                            PageFooter::Centered(line_count),
                        ) && left < left_end
                            && right > right_start
                        {
                            let mut result = self.partition_indexed_in(all_spans, &body, depth + 1, in_header);
                            result.push(footer);
                            result.push(vec![number]);
                            return result;
                        }
                    }
                    let footer = indices
                        .iter()
                        .copied()
                        .filter(|&i| i != number)
                        .min_by(|&a, &b| all_spans[a].bbox.bottom().total_cmp(&all_spans[b].bbox.bottom()));
                    if let Some(footer) = footer {
                        let f = &all_spans[footer];
                        let center_distance =
                            ((n.bbox.left() + n.bbox.right()) - (f.bbox.left() + f.bbox.right())).abs() * 0.5;
                        let body: Vec<_> = indices
                            .iter()
                            .copied()
                            .filter(|&i| i != number && i != footer)
                            .collect();
                        if !body.is_empty()
                            && f.wmode == 0
                            && f.bbox.left() < left_end
                            && f.bbox.right() > right_start
                            && center_distance <= (f.bbox.width * 0.1).max(f.font_size * 2.0)
                            && n.bbox.bottom() + f.font_size * 0.5 <= f.bbox.top()
                            && body
                                .iter()
                                .all(|&i| f.bbox.bottom() + f.font_size * 0.5 <= all_spans[i].bbox.top())
                        {
                            let mut result = self.partition_indexed_in(all_spans, &body, depth + 1, in_header);
                            result.push(vec![footer]);
                            result.push(vec![number]);
                            return result;
                        }
                    }
                }
            }
            // The largest projection valley can lie inside the body even
            // when both a full-width header and footer are present. Peel a
            // separated outer line first, then re-evaluate the remaining
            // region. A line must cross the measured physical corridor and
            // have clear vertical space from every other span.
            let top = indices
                .iter()
                .copied()
                .max_by(|&a, &b| all_spans[a].bbox.top().total_cmp(&all_spans[b].bbox.top()));
            let bottom = indices
                .iter()
                .copied()
                .min_by(|&a, &b| all_spans[a].bbox.bottom().total_cmp(&all_spans[b].bbox.bottom()));
            for (candidate, is_header) in [(top, true), (bottom, false)] {
                let Some(i) = candidate else { continue };
                let span = &all_spans[i];
                if span.bbox.left() >= left_end || span.bbox.right() <= right_start || span.wmode != 0 {
                    continue;
                }
                let gap = span.font_size * 0.5;
                let others = indices.iter().copied().filter(|&j| j != i);
                let separated = if is_header {
                    others
                        .clone()
                        .all(|j| all_spans[j].bbox.bottom() + gap <= span.bbox.top())
                } else {
                    others
                        .clone()
                        .all(|j| span.bbox.bottom() + gap <= all_spans[j].bbox.top())
                };
                if indices.len() > 1 && separated {
                    let body: Vec<_> = others.collect();
                    let body = self.partition_indexed_in(all_spans, &body, depth + 1, in_header);
                    return if is_header {
                        std::iter::once(vec![i]).chain(body).collect()
                    } else {
                        body.into_iter().chain(std::iter::once(vec![i])).collect()
                    };
                }
            }
        }
        if let Some((_, Some((left_end, right_start)))) = recovered
            && let Some((above, below)) = self.find_vertical_split_indexed(all_spans, indices)
        {
            let full_width_band = |band: &[usize]| {
                band.iter().all(|&i| {
                    let bbox = all_spans[i].bbox;
                    bbox.left() < left_end && bbox.right() > right_start
                })
            };
            if full_width_band(&above) || full_width_band(&below) {
                let mut result = self.partition_indexed_in(all_spans, &above, depth + 1, in_header);
                result.extend(self.partition_indexed_in(all_spans, &below, depth + 1, in_header));
                return result;
            }
        }
        // The start-cluster midpoint can lie inside the left column. Keep
        // ownership on the measured corridor, including separately styled
        // continuations, through the whole column partition. In particular,
        // do not peel the terminal line and re-detect the remaining body:
        // that loses the physical evidence and can send continuations right.
        if let Some((_, Some((left_end, right_start)))) = recovered {
            let gutter_x = left_end + (right_start - left_end) * 0.5;
            if let Some((above, tail)) = Self::split_column_set_tail(all_spans, indices, gutter_x) {
                let (left, right): (Vec<usize>, Vec<usize>) = above
                    .iter()
                    .copied()
                    .partition(|&i| all_spans[i].bbox.left() < gutter_x);
                if !left.is_empty() && !right.is_empty() {
                    let mut result = self.partition_prose_columns(all_spans, &above, left, right, depth, in_header);
                    result.push(self.sort_indices(all_spans, &tail));
                    proof_4799_branch("terminal_tail");
                    return result;
                }
            }
            let (left, right): (Vec<usize>, Vec<usize>) = indices
                .iter()
                .copied()
                .partition(|&i| all_spans[i].bbox.left() < gutter_x);
            if !left.is_empty() && !right.is_empty() {
                proof_4799_branch("terminal_columns");
                return self.partition_prose_columns(all_spans, indices, left, right, depth, in_header);
            }
        }
        // A few short labels can create extra start clusters even when two
        // prose columns have strong independent support. Do not peel a
        // paragraph gap: only a physical corridor and separated outer bands
        // justify this fallback. ~keep
        if original_prose.is_none()
            && let Some((gutter_x, right_start, header, body, footer)) =
                self.detect_supported_columns_with_outer_bands(all_spans, indices, region_kind)
        {
            // Keep a styled continuation with the preceding column when the
            // gap on its own baseline is too small to be a column seam.
            // This applies only to the independently supported fallback.
            let mut left = Vec::new();
            let mut right = Vec::new();
            proof_4799_branch("outer_bands");
            let supported_edge = supported_narrow_edge(all_spans, &body, right_start);
            for mut line in group_indices_into_lines(all_spans, &body) {
                line.sort_by(|&a, &b| all_spans[a].bbox.left().total_cmp(&all_spans[b].bbox.left()));
                let mut run_right = f32::NEG_INFINITY;
                let mut on_left = true;
                for i in line {
                    let span = &all_spans[i];
                    if span.bbox.left() - run_right >= COLUMN_SEAM_MIN_GAP_EM * span.font_size
                        || (supported_edge
                            && supported_narrow_seam(span.bbox.left(), run_right, right_start, span.font_size))
                    {
                        on_left = span.bbox.left() < gutter_x;
                    }
                    if on_left {
                        left.push(i);
                    } else {
                        right.push(i);
                    }
                    run_right = run_right.max(span.bbox.right());
                }
            }
            let mut result = Vec::new();
            if !header.is_empty() {
                result.push(self.sort_indices(all_spans, &header));
            }
            result.extend(self.partition_prose_columns(all_spans, &body, left, right, depth, in_header));
            if !footer.is_empty() {
                result.push(self.sort_indices(all_spans, &footer));
            }
            return result;
        }

        let prose_gutter = original_prose;
        let mut narrow_gutter: Option<Option<f32>> = None;
        let column_gutter = prose_gutter.or_else(|| {
            // Abutting columns can recover a start-cluster cut with no physical corridor.
            let gutter = self
                .detect_narrow_gutter_prose(all_spans, indices, region_kind)
                .or(recovered.map(|(cut, _)| cut));
            *narrow_gutter.insert(gutter)
        });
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
            let in_title = span_mask(&title);
            left.retain(|i| !in_title.contains(i));
            right.retain(|i| !in_title.contains(i));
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
        let on_right = span_mask(right);
        if !row.iter().all(|i| on_right.contains(i)) {
            return Vec::new();
        }
        // The column extents come from the column spans below the title, span by span: rows set a
        // tight gutter apart join into lines as wide as the region, and a span of the left column
        // that runs on into the right one (a full-width footer or rule line) is no column edge.
        // The right column starts where its lines do, at a line's first span or after a seam-wide
        // gap: the prose cut splits at the midpoint of the line starts, so the later piece of a
        // left-column line can fall on its right. ~keep
        let in_row = span_mask(&row);
        let mut starts_line = AHashSet::new();
        for line in &lines {
            let mut order = line.clone();
            order.sort_by(|&a, &b| all_spans[a].bbox.left().total_cmp(&all_spans[b].bbox.left()));
            let mut run_right = f32::MIN;
            for &i in &order {
                let span = &all_spans[i];
                if span.bbox.left() - run_right >= COLUMN_SEAM_MIN_GAP_EM * span.font_size {
                    starts_line.insert(i);
                }
                run_right = run_right.max(span.bbox.right());
            }
        }
        let right_start = right
            .iter()
            .filter(|&i| !in_row.contains(i) && starts_line.contains(i))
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

    /// The narrow lines and half-lines that vote for column starts.
    /// Keep the constituent spans so recovery can measure whole lines rather
    /// than treating styled continuations as independent starts.
    fn prose_line_segments(spans: &[TextSpan], indices: &[usize], region_width: f32) -> Option<Vec<Vec<usize>>> {
        let mut lines: std::collections::BTreeMap<i32, Vec<usize>> = std::collections::BTreeMap::new();
        for &i in indices {
            lines.entry(spans[i].bbox.top().round() as i32).or_default().push(i);
        }
        if lines.len() < 6 {
            return None;
        }
        let line_count = lines.len();
        let mut narrow_lines = 0;
        let mut segments = Vec::new();
        for mut line in lines.into_values() {
            line.sort_by(|&a, &b| crate::utils::safe_float_cmp(spans[a].bbox.left(), spans[b].bbox.left()));
            let mut largest_gap = 0.0_f32;
            let mut split = None;
            for (i, pair) in line.windows(2).enumerate() {
                let gap = spans[pair[1]].bbox.left() - spans[pair[0]].bbox.right();
                if gap > largest_gap {
                    largest_gap = gap;
                    split = Some(i + 1);
                }
            }
            if let Some(split) = split
                && largest_gap >= 10.0
            {
                let right = line.split_off(split);
                segments.push(line);
                segments.push(right);
                narrow_lines += 1;
            } else if spans[*line.last()?].bbox.right() - spans[*line.first()?].bbox.left() < region_width * 0.6 {
                segments.push(line);
                narrow_lines += 1;
            }
        }
        (narrow_lines * 2 >= line_count).then_some(segments)
    }

    fn prose_start_clusters(spans: &[TextSpan], segments: &[Vec<usize>]) -> Vec<(f32, usize)> {
        let mut clusters: Vec<(f32, usize)> = Vec::new();
        for segment in segments {
            let Some(&first) = segment.first() else { continue };
            let x = spans[first].bbox.left();
            if let Some(c) = clusters.iter_mut().find(|(c, _)| (*c - x).abs() <= 30.0) {
                let count = c.1 as f32;
                c.0 = (c.0 * count + x) / (count + 1.0);
                c.1 += 1;
            } else {
                clusters.push((x, 1));
            }
        }
        clusters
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

        let segments = Self::prose_line_segments(all_spans, indices, region_width)?;
        let mut clusters = Self::prose_start_clusters(all_spans, &segments);
        let vote_count = segments.len();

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
        let min_cluster = 3usize.max(vote_count / 5);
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

    /// Recover a physical two-column corridor when a small number of
    /// incidental starts defeat the exact-two-cluster detector. Crossing
    /// spans must be outside the supported body, never in an interior
    /// paragraph gap. Reject a third sustained column and table-shaped rows.
    fn detect_supported_columns_with_outer_bands(
        &self,
        spans: &[TextSpan],
        indices: &[usize],
        kind: RegionKind,
    ) -> Option<(f32, f32, Vec<usize>, Vec<usize>, Vec<usize>)> {
        if kind != RegionKind::Prose || !(20..=512).contains(&indices.len()) {
            return None;
        }
        let x_min = indices
            .iter()
            .map(|&i| spans[i].bbox.left())
            .fold(f32::INFINITY, f32::min);
        let x_max = indices
            .iter()
            .map(|&i| spans[i].bbox.right())
            .fold(f32::NEG_INFINITY, f32::max);
        let width = x_max - x_min;
        if !width.is_finite() || width < 200.0 {
            return None;
        }
        let segments = Self::prose_line_segments(spans, indices, width)?;
        let mut clusters = Self::prose_start_clusters(spans, &segments);
        clusters.sort_by(|a, b| b.1.cmp(&a.1));
        let [(a, a_count), (b, b_count), rest @ ..] = clusters.as_slice() else {
            return None;
        };
        if *a_count < 6
            || *b_count < 6
            || rest.iter().map(|(_, count)| *count).sum::<usize>() * 5 > segments.len()
            || rest.iter().any(|(_, count)| count * 5 >= *b_count)
        {
            return None;
        }
        let (left_x, right_x) = if a < b { (*a, *b) } else { (*b, *a) };
        if right_x - left_x < width * 0.30 {
            return None;
        }
        // Measure the corridor from line extents, not from individual
        // styled spans or the midpoint between column starts.
        let mut lines = Vec::new();
        for segment in &segments {
            let first = *segment.first()?;
            let x = spans[first].bbox.left();
            let right = segment
                .iter()
                .map(|&i| spans[i].bbox.right())
                .fold(f32::NEG_INFINITY, f32::max);
            let low = segment
                .iter()
                .map(|&i| spans[i].bbox.top())
                .fold(f32::INFINITY, f32::min);
            let high = segment
                .iter()
                .map(|&i| spans[i].bbox.bottom())
                .fold(f32::NEG_INFINITY, f32::max);
            let words = segment
                .iter()
                .flat_map(|&i| spans[i].text.split_whitespace())
                .filter(|word| word.chars().any(char::is_alphabetic))
                .take(3)
                .count();
            if right - x >= width * 0.23 && words == 3 {
                lines.push((x, right, low, high));
            }
        }
        let mut right_starts: Vec<_> = lines
            .iter()
            .filter(|(x, _, _, _)| (*x - right_x).abs() <= 30.0)
            .map(|(x, _, _, _)| *x)
            .collect();
        if right_starts.len() < 6 {
            return None;
        }
        right_starts.sort_by(f32::total_cmp);
        let right_start = right_starts[right_starts.len() / 10];
        let mut left_ends: Vec<_> = lines
            .iter()
            .filter(|(x, end, _, _)| (*x - left_x).abs() <= 30.0 && *end < right_start)
            .map(|(_, end, _, _)| *end)
            .collect();
        if left_ends.len() < 6 {
            return None;
        }
        left_ends.sort_by(f32::total_cmp);
        // A supported long line still belongs to the left column when its
        // styled continuation extends beyond the percentile of other lines.
        let left_end = *left_ends.last()?;
        if right_start - left_end < 4.0 {
            return None;
        }
        let gutter = (left_end + right_start) * 0.5;
        let left_lines: Vec<_> = lines
            .iter()
            .copied()
            .filter(|(x, end, _, _)| (*x - left_x).abs() <= 30.0 && *end <= gutter)
            .collect();
        let right_lines: Vec<_> = lines
            .iter()
            .copied()
            .filter(|(x, _, _, _)| (*x - right_x).abs() <= 30.0 && *x >= gutter)
            .collect();
        if left_lines.len() < 6 || right_lines.len() < 6 {
            return None;
        }
        let extent = |lines: &[(f32, f32, f32, f32)]| {
            lines
                .iter()
                .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), &(_, _, low, high)| {
                    (lo.min(low), hi.max(high))
                })
        };
        let (left_lo, left_hi) = extent(&left_lines);
        let (right_lo, right_hi) = extent(&right_lines);
        let overlap = left_hi.min(right_hi) - left_lo.max(right_lo);
        if overlap < 40.0 || overlap < (left_hi - left_lo).min(right_hi - right_lo) * 0.5 {
            return None;
        }
        // Text tables tend to align their cells on the same baseline. The
        // fallback requires independent, staggered lines in both columns.
        let aligned = |line: &(f32, f32, f32, f32), others: &[(f32, f32, f32, f32)]| {
            others.iter().any(|other| (line.2 - other.2).abs() <= 1.5)
        };
        if left_lines.iter().filter(|line| !aligned(line, &right_lines)).count() < 4
            || right_lines.iter().filter(|line| !aligned(line, &left_lines)).count() < 4
        {
            return None;
        }
        let core_lo = left_lo.max(right_lo);
        let core_hi = left_hi.min(right_hi);
        let supported_edge = supported_narrow_edge(spans, indices, right_start);
        let mut band_spans = AHashSet::new();
        for line in group_indices_into_lines(spans, indices) {
            if line_crosses_corridor(spans, &line, left_end, right_start, supported_edge) {
                band_spans.extend(line);
            }
        }
        let crosses =
            |i: usize| band_spans.contains(&i) || (spans[i].bbox.left() < gutter && spans[i].bbox.right() > gutter);
        // A column may end earlier than the other. Bound each outer band
        // by the first crossing on that side so the remaining single-column
        // lines are still ordered with their column.
        let header_start = indices
            .iter()
            .copied()
            .filter(|&i| crosses(i) && spans[i].bbox.top() >= core_hi)
            .map(|i| spans[i].bbox.top())
            .min_by(f32::total_cmp);
        let footer_end = indices
            .iter()
            .copied()
            .filter(|&i| crosses(i) && spans[i].bbox.bottom() <= core_lo)
            .map(|i| spans[i].bbox.bottom())
            .max_by(f32::total_cmp);
        let mut header = Vec::new();
        let mut body = Vec::new();
        let mut footer = Vec::new();
        for &i in indices {
            if header_start.is_some_and(|y| spans[i].bbox.top() >= y) {
                header.push(i);
            } else if footer_end.is_some_and(|y| spans[i].bbox.bottom() <= y) {
                footer.push(i);
            } else if crosses(i) {
                return None;
            } else {
                body.push(i);
            }
        }
        let (left_body, right_body): (Vec<usize>, Vec<usize>) =
            body.iter().copied().partition(|&i| spans[i].bbox.left() < gutter);
        let lines = group_indices_into_lines(spans, &body);
        if Self::right_side_sits_above_left_side(spans, &left_body, &right_body)
            || Self::cuts_hanging_label_strip(spans, &lines, &left_body, &right_body, gutter)
            || self.cuts_label_value_rows(spans, &lines, gutter)
            || self.cuts_numeric_table_rows(spans, &body, &lines, gutter)
        {
            return None;
        }
        Some((gutter, right_start, header, body, footer))
    }

    /// Recover two-column prose masked by a short terminal label after the
    /// line-start detector declines. Preserve the measured gutter when one
    /// exists so a shared paragraph gap cannot bisect the columns.
    fn detect_columns_with_terminal_label(
        &self,
        all_spans: &[TextSpan],
        indices: &[usize],
        region_kind: RegionKind,
    ) -> Option<(f32, Option<(f32, f32)>)> {
        if region_kind != RegionKind::Prose || indices.len() < 9 {
            return None;
        }
        let x_min = indices
            .iter()
            .map(|&i| all_spans[i].bbox.left())
            .fold(f32::INFINITY, f32::min);
        let x_max = indices
            .iter()
            .map(|&i| all_spans[i].bbox.right())
            .fold(f32::NEG_INFINITY, f32::max);
        let region_width = x_max - x_min;
        if region_width < 200.0 {
            return None;
        }

        // A short final label inside the right column is not a third column
        // start. Exclude it from the start-cluster vote only when the two
        // columns independently have several long lines, and the label sits
        // below the right column's long lines within its horizontal extent.
        // The label remains in the original spans for ordering and output.
        let midpoint = (x_min + x_max) * 0.5;
        // Inline styled continuations may also be short alphabetic spans.
        // Count their baselines before selecting the unique isolated label.
        let mut baseline_counts: AHashMap<i32, usize> = AHashMap::new();
        for &i in indices {
            *baseline_counts
                .entry(all_spans[i].bbox.top().round() as i32)
                .or_default() += 1;
        }
        let candidate = {
            let candidates: Vec<usize> = indices
                .iter()
                .copied()
                .filter(|&i| {
                    let span = &all_spans[i];
                    let text = span.text.trim();
                    span.bbox.left() >= midpoint
                        && baseline_counts.get(&(span.bbox.top().round() as i32)) == Some(&1)
                        && !text.is_empty()
                        && text.chars().count() <= 8
                        && text.chars().all(char::is_alphabetic)
                })
                .collect();
            if let [candidate] = candidates.as_slice() {
                let label = &all_spans[*candidate];
                let long_line = |i: usize| {
                    let span = &all_spans[i];
                    span.bbox.width >= region_width * 0.25
                        && span
                            .text
                            .split_whitespace()
                            .filter(|word| word.chars().any(char::is_alphabetic))
                            .take(3)
                            .count()
                            == 3
                };
                let right: Vec<&TextSpan> = indices
                    .iter()
                    .copied()
                    .filter(|&i| long_line(i) && all_spans[i].bbox.left() >= midpoint)
                    .map(|i| &all_spans[i])
                    .collect();
                let right_start = right.iter().map(|s| s.bbox.left()).fold(f32::INFINITY, f32::min);
                let right_end = right.iter().map(|s| s.bbox.right()).fold(f32::NEG_INFINITY, f32::max);
                let aligned: Vec<&TextSpan> = right
                    .into_iter()
                    .filter(|s| (s.bbox.left() - right_start).abs() <= 30.0)
                    .collect();
                let left: Vec<usize> = indices
                    .iter()
                    .copied()
                    .filter(|&i| {
                        long_line(i)
                            && all_spans[i].bbox.left() < right_start
                            && all_spans[i].bbox.right() <= right_start
                    })
                    .collect();
                // Measure the physical corridor from body lines, excluding the
                // terminal label and full-width headings. The start-cluster
                // midpoint can be inside the left column.
                let left_end = connected_left_end(all_spans, indices, &left, right_start);
                let right_start = aligned.iter().map(|s| s.bbox.left()).fold(f32::INFINITY, f32::min);
                (left.len() >= 4
                    && aligned.len() >= 4
                    && label.bbox.left() > right_start + 30.0
                    && label.bbox.right() <= right_end
                    && aligned.iter().all(|s| s.bbox.top() > label.bbox.top()))
                .then_some((*candidate, (left_end < right_start).then_some((left_end, right_start))))
            } else {
                None
            }
        };

        let (candidate, physical_gutter) = candidate?;
        let body: Vec<_> = indices.iter().copied().filter(|&i| i != candidate).collect();
        self.detect_two_column_prose(all_spans, &body, region_kind)
            .map(|cut| (cut, physical_gutter))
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
        let mut goes_right = AHashSet::new();
        for line in lines {
            let mut left_width = 0.0f32;
            let mut right_width = 0.0f32;
            for &i in line {
                let bbox = &all_spans[i].bbox;
                left_width += (bbox.right().min(split_x) - bbox.left()).max(0.0);
                right_width += (bbox.right() - bbox.left().max(split_x)).max(0.0);
            }
            if right_width > left_width {
                goes_right.extend(line.iter().copied());
            }
        }
        // `Iterator::partition` sends predicate-true items into its FIRST returned vec, so
        // the predicate must test "belongs on the left" to produce `(left, right)` in that
        // order -- inverted, this silently swaps every region's two sides. ~keep
        indices.iter().copied().partition(|i| !goes_right.contains(i))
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
            let in_header = span_mask(&header);
            let body: Vec<usize> = indices.iter().copied().filter(|i| !in_header.contains(i)).collect();
            if !header.is_empty() {
                seams = self.top_row_column_seams(all_spans, &body, split_x);
            }
            let in_seam = span_mask(
                &seams
                    .iter()
                    .flat_map(|(left, right)| left.iter().chain(right))
                    .copied()
                    .collect::<Vec<_>>(),
            );
            let body: Vec<usize> = body.into_iter().filter(|i| !in_seam.contains(i)).collect();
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
                let on_right = span_mask(&right_side);
                if leading.iter().any(|i| on_right.contains(i)) {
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
            let on_left = span_mask(&left);
            let mut seam_side: AHashMap<usize, bool> = AHashMap::new();
            for (left_piece, right_piece) in &seams {
                seam_side.extend(left_piece.iter().map(|&i| (i, true)));
                seam_side.extend(right_piece.iter().map(|&i| (i, false)));
            }
            indices
                .iter()
                .copied()
                .partition(|i| seam_side.get(i).copied().unwrap_or_else(|| on_left.contains(i)))
        };
        let in_header = span_mask(&header);
        let left: Vec<usize> = left.into_iter().filter(|i| !in_header.contains(i)).collect();
        let right: Vec<usize> = right.into_iter().filter(|i| !in_header.contains(i)).collect();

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
            indices.iter().copied().filter(|i| in_header.contains(i)).collect()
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
        let on_left = span_mask(left);
        let on_right = span_mask(right);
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
            .filter(|line| !line.is_empty() && line.iter().all(|i| on_left.contains(i)))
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
            .filter(|line| !line.is_empty() && line.iter().all(|i| on_right.contains(i)))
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
            crate::diagnostics::diag_warn!(
                width,
                max = MAX_PROJECTION_SIZE,
                "horizontal projection width exceeds MAX_PROJECTION_SIZE, skipping region (degenerate CTM?)"
            );
            return None;
        }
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
        let text_cores = indices.iter().filter_map(|&i| {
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
                return None;
            }
            // Skip isolated single-character/digit spans (table cell values
            // like 'G', 'T', '1', 'A') that scatter across the full X range
            // and fill the column gutter in the density profile. Body text
            // spans always contain multiple characters. ~keep
            if char_count < 2 {
                return None;
            }
            let core_left = span.bbox.left();
            let core_right = (core_left + core_width).min(span.bbox.right());
            let x_start = (core_left - x_min).max(0.0).ceil() as usize;
            let x_end = (core_right - x_min).ceil() as usize;

            Some((x_start, x_end, height))
        });
        let density = fill_projection(width, text_cores);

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
            crate::diagnostics::diag_warn!(
                height,
                max = MAX_PROJECTION_SIZE,
                "vertical projection height exceeds MAX_PROJECTION_SIZE, skipping region (degenerate CTM?)"
            );
            return None;
        }
        let extents = indices.iter().map(|&i| {
            let span = &all_spans[i];
            let y_start = (span.bbox.top() - y_min).max(0.0).ceil() as usize;
            let y_end = (span.bbox.bottom() - y_min).ceil() as usize;
            (y_start, y_end, span.bbox.right() - span.bbox.left())
        });
        let density = fill_projection(height, extents);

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

std::thread_local! {
    static PROOF_4799_PAGE: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
}

fn proof_4799_branch(branch: &str) {
    PROOF_4799_PAGE.with(|page| {
        if let Some(page) = page.get() {
            eprintln!("proof4799 page={page} branch={branch}");
        }
    });
}

impl ReadingOrderStrategy for XYCutStrategy {
    fn apply(&self, spans: Vec<TextSpan>, context: &ReadingOrderContext) -> Result<Vec<OrderedTextSpan>> {
        if std::env::var_os("XBERG_PROOF_4799_NATIVE").is_none() {
            return Ok(self.order_spans(spans, context.column_gutter));
        }
        let page = context.page_number + 1;
        let previous = PROOF_4799_PAGE.replace(matches!(page, 1 | 23 | 48 | 60).then_some(page));
        proof_4799_branch("xycut");
        let ordered = self.order_spans(spans, context.column_gutter);
        PROOF_4799_PAGE.set(previous);
        Ok(ordered)
    }

    fn name(&self) -> &'static str {
        "XYCutStrategy"
    }
}

#[cfg(test)]
mod tests;

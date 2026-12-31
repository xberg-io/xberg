//! Font metrics extraction for heading hierarchy detection using the xberg_native_pdf backend.
//!
//! Uses xberg_native_pdf's span extraction to get font_size, font_weight, is_italic,
//! and font_name, converting them to `SegmentData` for the backend-agnostic
//! clustering pipeline that assigns heading levels (H1-H6) to text blocks.
//!
//! When the PDF is a tagged PDF with a reliable structure tree, heading roles
//! (H1-H6) are read directly from the tree and assigned via `SegmentData::assigned_role`,
//! bypassing font-size clustering entirely for more accurate heading detection.

use crate::cancellation::CancellationToken;
use std::collections::HashMap;
use std::sync::Arc;

use super::NativeDocument;
// Inline-script rejoining measures baselines and character origins in raw page
// coordinates, so it needs the strict page-axis predicate, not the
// rotation-agnostic writing-mode one.
use super::span_geometry::{
    has_same_rotation, is_horizontal_ltr, is_unrotated, upright_advance_extent, upright_cross_extent,
};
use crate::pdf::error::Result;
use crate::pdf::hierarchy::SegmentData;

mod reading_order_memo;
mod repeated_header_columns;
mod rows;
pub(crate) mod script_evidence;
mod side_by_side_bullets;
mod side_by_side_listings;
mod stacked_header_band;
#[cfg(test)]
mod style_carry_tests;
#[cfg(test)]
mod test_spans;
mod three_prose_bands;

pub(crate) use reading_order_memo::ReadingOrderMemoScope;

const COLUMN_BRIDGE_FRACTION: f32 = 0.6;
/// When the page holds no clear vertical corridor, a midpoint split is trusted only if few body spans cross it.
/// A single-column page whose justified lines are split into fragments beside a wide gap otherwise looks like
/// two columns: fragments on both sides carry enough prose on their own, while the fragments crossing the middle
/// leave no empty corridor for `detect_gutter_x` to find. ~keep
const MAX_GUTTER_FALLBACK_CROSSING_FRACTION: f32 = 0.2;
const MIN_COLUMN_GUTTER_PTS: f32 = 8.0;
const MIN_COLUMN_SIDE_SPANS: usize = 2;
const MIN_TWO_COLUMN_CONTENT_WIDTH_PTS: f32 = 144.0;
const MIN_PROSE_LINES_PER_SIDE: usize = 4;
const MIN_PROSE_LINE_ALPHA_CHARS: usize = 8;
const MIN_PROSE_LINE_WORDS: usize = 3;
const MIN_PROSE_ALPHA_RATIO: f32 = 0.55;
const MIN_VERTICAL_OVERLAP_RATIO: f32 = 0.35;
const PROSE_LINE_Y_TOLERANCE_PTS: f32 = 4.0;
const MIN_TABLE_ROW_SPANS: usize = 3;
const MIN_TABLE_ROWS: usize = 3;
const TABLE_ROW_GAP_HEIGHTS: f32 = 3.0;
const TABLE_COLUMN_SLACK_PTS: f32 = 1.0;
/// Line numbers between the margins that must agree to make a column.
const LINE_NUMBER_COLUMN_LINES: usize = 3;
/// Numbers nearest to a margin number that vote on its column. Two small pages above each other on one sheet number
/// their lines at one edge, so the whole edge is not one column.
const LINE_NUMBER_VOTERS: usize = 7;
/// Difference allowed between the side edges of a column of line numbers.
const LINE_NUMBER_COLUMN_SLACK_PTS: f32 = 1.0;
// GH#2227: two pages printed side by side are kept apart by both pages' margins, an empty
// corridor no text crosses. One inch is two half-inch margins. ~keep
const MIN_TWO_UP_CORRIDOR_PTS: f32 = 72.0;
// GH#2227: two pages of one sheet meet near its middle; the reported sheet's gutter sits
// 23pt, 2.7% of its width, off it. ~keep
const MAX_TWO_UP_GUTTER_OFFSET_FRACTION: f32 = 0.1;
// GH#2227: the half-point baseline tolerance `cross_gutter_row_pairing_fraction` pairs rows at. ~keep
const TWO_UP_ROW_GRID_TOLERANCE_PTS: f32 = 0.5;
// GH#2227: two pages share a baseline only by chance, about one row in 7 to 12 at that
// tolerance on 7-12pt leading; the reported sheet pairs 0.056 of its rows. A table whose
// cells wrap to two or three lines still pairs a half or a third. ~keep
const MAX_TWO_UP_ROW_PAIRING_FRACTION: f32 = 0.25;
const INLINE_SCRIPT_LOOKBACK: usize = 8;
const INLINE_SCRIPT_MIN_FONT_RATIO: f32 = 0.5;
const INLINE_SCRIPT_MAX_FONT_RATIO: f32 = 0.8;
const INLINE_SCRIPT_MIN_BASELINE_SHIFT_EM: f32 = 0.08;
const INLINE_SCRIPT_MAX_BASELINE_SHIFT_EM: f32 = 0.35;
/// Turned-table cells keep their scripts as inline markup, so a script can sit as far as half an
/// em off the base line (NIST SP 811's `m²` superscript sits 0.45 em up).
const TABLE_SCRIPT_MAX_BASELINE_SHIFT_EM: f32 = 0.55;
const INLINE_SCRIPT_MAX_SUFFIX_GAP_EM: f32 = 0.12;
/// Smallest box overlap (em) treated as a same-baseline suffix: smaller overlaps are glyph-box
/// rounding of abutting spans, not a script set back over its base.
const INLINE_SCRIPT_MIN_SUFFIX_OVERLAP_EM: f32 = 0.001;
/// Overlap allowed between a same-baseline base and its suffix script: rounding leaves the
/// script's left edge a hair inside the base's right edge on tightly set tables.
const INLINE_SCRIPT_MAX_SUFFIX_OVERLAP_EM: f32 = 0.1;
const INLINE_SCRIPT_SAME_BASELINE_TOLERANCE_EM: f32 = 0.02;
const INLINE_SCRIPT_MAX_CHARS: usize = 4;
const INLINE_SCRIPT_MIN_WIDTH_COVERAGE: f32 = 0.7;
const INLINE_SCRIPT_MAX_WIDTH_COVERAGE: f32 = 1.3;
// Centered operators can cross baseline bands; compare centers at the structure path's half-point inline precision. ~keep
const INLINE_SYMBOL_ALIGNMENT_TOLERANCE_PTS: f32 = 0.5;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScriptGeometry {
    Flatten,
    /// Flatten scripts to the base line while keeping their sub/superscript range as private table
    /// cell sentinels for heuristic table reconstruction.
    FlattenTableScripts,
    Preserve,
}

impl ScriptGeometry {
    fn flattens(self) -> bool {
        !matches!(self, Self::Preserve)
    }

    fn marks_table_scripts(self) -> bool {
        matches!(self, Self::FlattenTableScripts)
    }
}

/// ~keep Pagination artifacts must honor content-filter opt-ins before hierarchy extraction drops them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ArtifactRetention {
    headers: bool,
    footers: bool,
    watermarks: bool,
}

impl ArtifactRetention {
    pub(crate) fn from_content_filter(filter: Option<&crate::core::config::ContentFilterConfig>) -> Self {
        filter.map_or_else(Self::default, |filter| Self {
            headers: filter.include_headers,
            footers: filter.include_footers,
            watermarks: filter.include_watermarks,
        })
    }

    fn keeps(self, artifact: &xberg_native_pdf::extractors::text::ArtifactType) -> bool {
        use xberg_native_pdf::extractors::text::{ArtifactType, PaginationSubtype};

        match artifact {
            ArtifactType::Pagination(PaginationSubtype::Header) => self.headers,
            ArtifactType::Pagination(PaginationSubtype::Footer) => self.footers,
            // ~keep Page numbers sit in either running region; the spec does not say which.
            ArtifactType::Pagination(PaginationSubtype::PageNumber) => self.headers || self.footers,
            ArtifactType::Pagination(PaginationSubtype::Watermark) => self.watermarks,
            // ~keep A tag typed by its place that `resolve_position_typed_artifacts` left as it was stays dropped in
            // every mode: it has no position, or it is layout decoration.
            ArtifactType::Pagination(PaginationSubtype::Other)
            | ArtifactType::Layout
            | ArtifactType::Page
            | ArtifactType::Background
            | ArtifactType::UnpaintedLayout => false,
        }
    }
}

#[derive(Debug)]
struct ProseLine {
    y: f32,
    left: f32,
    right: f32,
    horizontal: bool,
}

#[derive(Debug)]
struct ScriptAttachment {
    script_index: usize,
    insertion_index: usize,
    separate_numeric_note: bool,
}

fn is_usable_span(span: &xberg_native_pdf::layout::TextSpan) -> bool {
    span.artifact_type.is_none()
        && !span.text.trim().is_empty()
        && span.bbox.x.is_finite()
        && span.bbox.y.is_finite()
        && span.bbox.width.is_finite()
        && span.bbox.height.is_finite()
        && span.bbox.width > 0.0
        && span.bbox.height > 0.0
}

fn content_bounds(spans: &[&xberg_native_pdf::layout::TextSpan]) -> Option<(f32, f32)> {
    let min = spans.iter().map(|span| span.bbox.x).fold(f32::INFINITY, f32::min);
    let max = spans
        .iter()
        .map(|span| span.bbox.x + span.bbox.width)
        .fold(f32::NEG_INFINITY, f32::max);
    (min.is_finite() && max.is_finite() && max > min).then_some((min, max))
}

fn detect_gutter_x(spans: &[&xberg_native_pdf::layout::TextSpan]) -> Option<f32> {
    if spans.len() < MIN_COLUMN_SIDE_SPANS * 2 {
        return None;
    }
    let (content_min, content_max) = content_bounds(spans)?;
    let content_width = content_max - content_min;
    if content_width < MIN_TWO_COLUMN_CONTENT_WIDTH_PTS {
        return None;
    }

    let bridge_width = content_width * COLUMN_BRIDGE_FRACTION;
    let mut extents: Vec<(f32, f32)> = spans
        .iter()
        .filter(|span| span.bbox.width <= bridge_width)
        .map(|span| (span.bbox.x, span.bbox.x + span.bbox.width))
        .collect();
    if extents.len() < MIN_COLUMN_SIDE_SPANS * 2 {
        return None;
    }
    extents.sort_by(|left, right| left.0.total_cmp(&right.0));

    let mut cover_right = extents[0].1;
    let mut best_gap = 0.0_f32;
    let mut best_mid = 0.0_f32;
    let mut left_count = 0usize;
    for (index, extent) in extents.iter().enumerate().skip(1) {
        let gap = extent.0 - cover_right;
        if gap > best_gap {
            best_gap = gap;
            best_mid = (cover_right + extent.0) * 0.5;
            left_count = index;
        }
        cover_right = cover_right.max(extent.1);
    }

    let right_count = extents.len() - left_count;
    let relative_mid = (best_mid - content_min) / content_width;
    (best_gap >= MIN_COLUMN_GUTTER_PTS
        && (0.3..=0.7).contains(&relative_mid)
        && left_count >= MIN_COLUMN_SIDE_SPANS
        && right_count >= MIN_COLUMN_SIDE_SPANS)
        .then_some(best_mid)
}

/// Whether the spans crossing a fallback midpoint are a middle prose column rather than
/// justified line fragments. A three-column page whose table rows cover both gutters has no
/// clear corridor for `detect_gutter_x`; its middle column crosses the midpoint while its
/// lines share one left edge and stand vertically beside the two outer columns.
fn crossing_spans_form_column(crossing: &[&xberg_native_pdf::layout::TextSpan]) -> bool {
    let lefts: Vec<_> = group_spans_into_lines(crossing)
        .iter()
        .filter_map(|line| prose_line(line).map(|line| line.left))
        .collect();
    if lefts.len() < MIN_PROSE_LINES_PER_SIDE {
        return false;
    }
    let aligned = lefts
        .iter()
        .map(|left| {
            lefts
                .iter()
                .filter(|other| (*other - *left).abs() <= MIN_COLUMN_GUTTER_PTS)
                .count()
        })
        .max()
        .unwrap_or(0);
    aligned * 3 >= lefts.len() * 2
}

fn prose_like(text: &str, monospace_spans: usize, span_count: usize) -> bool {
    if monospace_spans * 2 >= span_count.max(1) {
        return false;
    }
    let alpha_chars = text.chars().filter(|ch| ch.is_alphabetic()).count();
    let alphanumeric_chars = text.chars().filter(|ch| ch.is_alphanumeric()).count();
    let words = text
        .split_whitespace()
        .filter(|word| word.chars().any(char::is_alphabetic))
        .count();
    alpha_chars >= MIN_PROSE_LINE_ALPHA_CHARS
        && words >= MIN_PROSE_LINE_WORDS
        && alpha_chars as f32 / alphanumeric_chars.max(1) as f32 >= MIN_PROSE_ALPHA_RATIO
}

/// Bucket `spans` into visual lines, anchored (not chained) on `y`, top to bottom, each
/// left-to-right x-sorted. Mirrors `pdf::native::text::group_into_lines`'s anchoring rule
/// for the same span type; this module has no `SpanLine` of its own to reuse it from. ~keep
fn group_spans_into_lines<'a>(
    spans: &[&'a xberg_native_pdf::layout::TextSpan],
) -> Vec<Vec<&'a xberg_native_pdf::layout::TextSpan>> {
    let mut order: Vec<usize> = (0..spans.len()).collect();
    xberg_native_pdf::layout::column_tail::sort_by_exact_y_reading_order(
        &mut order,
        |&index| spans[index].reading_order_y(),
        |&index| spans[index].bbox.x,
        |&index| spans[index].wmode != 0,
        |&index| !spans[index].text.trim().is_empty(),
    );
    let mut lines: Vec<Vec<&xberg_native_pdf::layout::TextSpan>> = Vec::new();
    let mut anchor_y = f32::NAN;
    for index in order {
        let y = spans[index].reading_order_y();
        if lines.is_empty() || (anchor_y - y).abs() > PROSE_LINE_Y_TOLERANCE_PTS {
            anchor_y = y;
            lines.push(Vec::new());
        }
        lines.last_mut().expect("just pushed above").push(spans[index]);
    }
    for line in &mut lines {
        xberg_native_pdf::layout::column_tail::sort_row_reading_order(
            line,
            |span| span.reading_order_y(),
            |span| span.bbox.x,
            |span| span.wmode != 0,
            |span| !span.text.trim().is_empty(),
        );
    }
    lines
}

/// True if `line` opens an internal gap at least `MIN_COLUMN_GUTTER_PTS` wide between
/// consecutive inked spans -- the shape of a table row (a label column beside a value
/// column), never one prose line.
///
/// GH#1806: joining a line's spans into one string before counting it as prose evidence,
/// without this guard, reads "Regional revenue annual total" -- a four-column financial
/// table's own header row -- as a single prose line, and a four-row table then counts as
/// two balanced columns of running text. ~keep
fn line_has_internal_gap(line: &[&xberg_native_pdf::layout::TextSpan]) -> bool {
    line.windows(2)
        .any(|pair| pair[1].bbox.x - (pair[0].bbox.x + pair[0].bbox.width) >= MIN_COLUMN_GUTTER_PTS)
}

/// GH#1806: `prose_like` wants three words and eight letters, and this used to ask it of
/// each SPAN with `span_count` hardcoded to 1. A producer that writes every word as its
/// own `Tm`+`TJ` therefore contributed ZERO prose lines and its two-column pages were
/// never recognised. The unit is the line: spans are grouped into lines first, their text
/// joined, and the line's real span and monospace counts passed through, so the
/// monospace-majority test still fires correctly on a run of numbered code lines. ~keep
fn side_support(spans: Vec<&xberg_native_pdf::layout::TextSpan>) -> Vec<ProseLine> {
    let mut prose_lines: Vec<_> = group_spans_into_lines(&spans)
        .iter()
        .filter_map(|line| prose_line(line))
        .collect();
    prose_lines.sort_by(|left, right| left.y.total_cmp(&right.y));
    prose_lines.dedup_by(|left, right| (left.y - right.y).abs() <= PROSE_LINE_Y_TOLERANCE_PTS);
    prose_lines
}

fn prose_line(spans: &[&xberg_native_pdf::layout::TextSpan]) -> Option<ProseLine> {
    if line_has_internal_gap(spans) {
        return None;
    }
    let first = spans.first()?;
    let joined = spans
        .iter()
        .map(|span| span.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let monospace_count = spans.iter().filter(|span| span.is_monospace).count();
    prose_like(&joined, monospace_count, spans.len()).then(|| ProseLine {
        y: first.reading_order_y(),
        horizontal: spans.iter().all(|span| span.wmode == 0 && is_unrotated(span)),
        left: first.bbox.x,
        right: spans
            .iter()
            .map(|span| span.bbox.right())
            .fold(f32::NEG_INFINITY, f32::max),
    })
}

/// Table labels can cross the midpoint at another left edge. Count a middle prose line only
/// where independent left and right prose occupy the same vertical band with both gutters clear.
fn has_flanked_middle_column(
    crossing: &[&xberg_native_pdf::layout::TextSpan],
    left: &[ProseLine],
    right: &[ProseLine],
) -> bool {
    let nearby = |lines: &[ProseLine], y: f32, matches: &dyn Fn(&ProseLine) -> bool| {
        let start = lines.partition_point(|line| line.y < y - PROSE_LINE_Y_TOLERANCE_PTS);
        lines[start..]
            .iter()
            .take_while(|line| line.y <= y + PROSE_LINE_Y_TOLERANCE_PTS)
            .any(|line| line.horizontal && matches(line))
    };
    let mut left_edges: Vec<_> = group_spans_into_lines(crossing)
        .iter()
        .filter_map(|line| prose_line(line))
        .filter(|middle| {
            middle.horizontal
                && nearby(left, middle.y, &|line| {
                    middle.left - line.right >= MIN_COLUMN_GUTTER_PTS
                })
                && nearby(right, middle.y, &|line| {
                    line.left - middle.right >= MIN_COLUMN_GUTTER_PTS
                })
        })
        .map(|line| line.left)
        .collect();
    left_edges.sort_by(f32::total_cmp);
    left_edges
        .windows(MIN_PROSE_LINES_PER_SIDE)
        .any(|edges| edges[MIN_PROSE_LINES_PER_SIDE - 1] - edges[0] <= MIN_COLUMN_GUTTER_PTS)
}

// GH#1809: `has_balanced_vertical_support` used to also require
// `left_count.min(right_count) / left_count.max(right_count) >= MIN_SIDE_BALANCE_RATIO`.
// How much text each side holds says nothing about whether the two sides are columns: a
// short sidebar, a declaration, or a signature block beside running text is an ordinary
// layout, not evidence against one. On the reporter's page the ratio was 10/73 = 0.137
// against a 0.15 floor -- both sides already clear `MIN_PROSE_LINES_PER_SIDE`, and what
// actually decides "these are columns" is whether the two sides stand BESIDE each other
// with a real vertical overlap, which `MIN_VERTICAL_OVERLAP_RATIO` below already tests.
// The ratio is deleted, not loosened: `academic_columns_with_crossing_regions_use_column_
// aware` passes at 7/26 = 0.27 today and keeps passing unchanged without it. ~keep
fn has_balanced_vertical_support(
    mut left: impl DoubleEndedIterator<Item = f32> + ExactSizeIterator,
    mut right: impl DoubleEndedIterator<Item = f32> + ExactSizeIterator,
) -> bool {
    if left.len() < MIN_PROSE_LINES_PER_SIDE || right.len() < MIN_PROSE_LINES_PER_SIDE {
        return false;
    }
    let (Some(left_low), Some(left_high), Some(right_low), Some(right_high)) =
        (left.next(), left.next_back(), right.next(), right.next_back())
    else {
        return false;
    };
    let overlap = (left_high.min(right_high) - left_low.max(right_low)).max(0.0);
    let shorter_extent = (left_high - left_low).min(right_high - right_low);
    shorter_extent > 0.0 && overlap / shorter_extent >= MIN_VERTICAL_OVERLAP_RATIO
}

/// Monospace type alone cannot distinguish prose from code. Admit only
/// independently supported, staggered lines of running language on both
/// sides of a physical corridor. Aligned text cells and interior bridges
/// keep the existing row order.
fn monospace_prose_column_spans(
    spans: &[xberg_native_pdf::layout::TextSpan],
    gutter: f32,
    content_width: f32,
) -> Option<std::collections::HashSet<*const xberg_native_pdf::layout::TextSpan>> {
    if spans.len() > 1024 {
        return None;
    }
    let usable: Vec<_> = spans.iter().filter(|s| is_usable_span(s)).collect();
    if usable.is_empty() || usable.iter().filter(|s| s.is_monospace).count() * 5 < usable.len() * 4 {
        return None;
    }
    let left: Vec<_> = usable.iter().copied().filter(|s| s.bbox.right() <= gutter).collect();
    let right: Vec<_> = usable.iter().copied().filter(|s| s.bbox.x >= gutter).collect();
    let support = |side: &[&xberg_native_pdf::layout::TextSpan]| {
        let lines = group_spans_into_lines(side);
        let mut ys = Vec::new();
        let mut starts = Vec::new();
        let mut qualified = Vec::new();
        let mut punctuation = 0;
        for line in &lines {
            if line_has_internal_gap(line) {
                continue;
            }
            let start = line.iter().map(|s| s.bbox.x).fold(f32::INFINITY, f32::min);
            let end = line.iter().map(|s| s.bbox.right()).fold(f32::NEG_INFINITY, f32::max);
            let text = line.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join(" ");
            if end - start < content_width * 0.23
                || text.chars().any(|c| {
                    matches!(
                        c,
                        '{' | '}' | '[' | ']' | '(' | ')' | '=' | '<' | '>' | ';' | '/' | '\\' | '|' | '_' | '`' | '*'
                    )
                })
                || text
                    .split_whitespace()
                    .filter(|word| word.chars().any(char::is_alphabetic))
                    .count()
                    < 5
                || !prose_like(&text, 0, line.len())
            {
                continue;
            }
            punctuation += usize::from(text.trim_end().ends_with(['.', ',', '-', '!', '?']));
            qualified.extend(line.iter().map(|&span| std::ptr::from_ref(span)));
            ys.push(line[0].reading_order_y());
            starts.push(start);
        }
        if ys.len() < 6 || ys.len() * 5 < lines.len() * 4 || punctuation < 2 {
            return None;
        }
        starts.sort_by(f32::total_cmp);
        let median = starts[starts.len() / 2];
        if starts.iter().filter(|&&x| (x - median).abs() <= 15.0).count() * 5 < starts.len() * 4 {
            return None;
        }
        Some((ys, qualified))
    };
    let (Some((left_ys, left_spans)), Some((right_ys, right_spans))) = (support(&left), support(&right)) else {
        return None;
    };
    let paired = |ys: &[f32], other: &[f32]| {
        ys.iter()
            .filter(|&&y| other.iter().any(|&v| (y - v).abs() <= 1.5))
            .count()
    };
    if paired(&left_ys, &right_ys) * 4 >= left_ys.len() * 3 || paired(&right_ys, &left_ys) * 4 >= right_ys.len() * 3 {
        return None;
    }
    let support_bounds = |ys: &[f32]| {
        (
            ys.iter().copied().fold(f32::INFINITY, f32::min),
            ys.iter().copied().fold(f32::NEG_INFINITY, f32::max),
        )
    };
    let (left_low, left_high) = support_bounds(&left_ys);
    let (right_low, right_high) = support_bounds(&right_ys);
    let overlap = left_high.min(right_high) - left_low.max(right_low);
    if overlap < 40.0 || overlap < (left_high - left_low).min(right_high - right_low) * MIN_VERTICAL_OVERLAP_RATIO {
        return None;
    }
    let low = left_low.min(right_low);
    let high = left_high.max(right_high);
    if usable
        .iter()
        .any(|s| s.bbox.x < gutter && s.bbox.right() > gutter && s.bbox.top() < high && s.bbox.bottom() > low)
    {
        return None;
    }
    Some(left_spans.into_iter().chain(right_spans).collect())
}

#[cfg(test)]
fn has_monospace_prose_columns(spans: &[xberg_native_pdf::layout::TextSpan], gutter: f32, content_width: f32) -> bool {
    monospace_prose_column_spans(spans, gutter, content_width).is_some()
}

/// Resolve the same physical corridor for ordering and prose projection.
fn column_gutter(body: &[&xberg_native_pdf::layout::TextSpan], content_min: f32, content_max: f32) -> Option<f32> {
    match detect_gutter_x(body) {
        Some(gutter_x) => Some(gutter_x),
        None => {
            let midpoint = (content_min + content_max) * 0.5;
            let crossing: Vec<_> = body
                .iter()
                .copied()
                .filter(|span| span.bbox.x < midpoint && span.bbox.x + span.bbox.width > midpoint)
                .collect();
            if crossing.len() as f32 > body.len() as f32 * MAX_GUTTER_FALLBACK_CROSSING_FRACTION
                && !crossing_spans_form_column(&crossing)
            {
                return None;
            }
            Some(midpoint)
        }
    }
}

fn certified_monospace_prose_spans(
    spans: &[xberg_native_pdf::layout::TextSpan],
) -> Option<std::collections::HashSet<*const xberg_native_pdf::layout::TextSpan>> {
    if spans.len() > 1024 || !spans.iter().any(|span| span.is_monospace) {
        return None;
    }
    let usable: Vec<_> = spans.iter().filter(|span| is_usable_span(span)).collect();
    let (content_min, content_max) = content_bounds(&usable)?;
    let content_width = content_max - content_min;
    if content_width < MIN_TWO_COLUMN_CONTENT_WIDTH_PTS {
        return None;
    }
    let body: Vec<_> = usable
        .into_iter()
        .filter(|span| span.bbox.width <= content_width * COLUMN_BRIDGE_FRACTION)
        .collect();
    let gutter = column_gutter(&body, content_min, content_max)?;
    monospace_prose_column_spans(spans, gutter, content_width)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PageColumnOrder {
    Row,
    Column,
    FlankedMiddle,
}

fn select_page_column_order(
    spans: &[xberg_native_pdf::layout::TextSpan],
    page_width: f32,
    page_height: f32,
) -> PageColumnOrder {
    if !page_width.is_finite() || page_width <= 0.0 || !page_height.is_finite() || page_height <= 0.0 {
        return PageColumnOrder::Row;
    }
    let usable: Vec<_> = spans.iter().filter(|span| is_usable_span(span)).collect();
    let Some((content_min, content_max)) = content_bounds(&usable) else {
        return PageColumnOrder::Row;
    };
    let content_width = content_max - content_min;
    if content_width < MIN_TWO_COLUMN_CONTENT_WIDTH_PTS {
        return PageColumnOrder::Row;
    }
    let body: Vec<_> = usable
        .into_iter()
        .filter(|span| span.bbox.width <= content_width * COLUMN_BRIDGE_FRACTION)
        .collect();
    let gutter = detect_gutter_x(&body);
    let gutter_x = gutter.unwrap_or((content_min + content_max) * 0.5);
    let left = side_support(
        body.iter()
            .copied()
            .filter(|span| span.bbox.right() <= gutter_x)
            .collect(),
    );
    let right = side_support(body.iter().copied().filter(|span| span.bbox.x >= gutter_x).collect());
    if !has_balanced_vertical_support(left.iter().map(|line| line.y), right.iter().map(|line| line.y)) {
        return if certified_monospace_prose_spans(spans).is_some() {
            PageColumnOrder::Column
        } else {
            PageColumnOrder::Row
        };
    }
    if gutter.is_none() {
        let body_count = body.len();
        let crossing: Vec<_> = body
            .into_iter()
            .filter(|span| span.bbox.x < gutter_x && span.bbox.right() > gutter_x)
            .collect();
        if crossing.len() as f32 > body_count as f32 * MAX_GUTTER_FALLBACK_CROSSING_FRACTION
            && !crossing_spans_form_column(&crossing)
        {
            if !has_flanked_middle_column(&crossing, &left, &right) {
                return PageColumnOrder::Row;
            }
            tracing::trace!(target: "xberg::pdf::column_split", "middle prose has an independent column on both sides");
            return PageColumnOrder::FlankedMiddle;
        }
    }
    PageColumnOrder::Column
}

#[cfg(test)]
fn select_reading_order(
    spans: &[xberg_native_pdf::layout::TextSpan],
    page_width: f32,
    page_height: f32,
) -> xberg_native_pdf::document::ReadingOrder {
    use xberg_native_pdf::document::ReadingOrder;

    match select_page_column_order(spans, page_width, page_height) {
        PageColumnOrder::Row => ReadingOrder::TopToBottom,
        PageColumnOrder::Column | PageColumnOrder::FlankedMiddle => ReadingOrder::ColumnAware,
    }
}

/// The gutter of a two-up sheet, two pages printed side by side on one landscape sheet,
/// if `spans` lay out as one: the gutter sits near the middle of the sheet, no text
/// crosses it, the empty corridor around it is at least `MIN_TWO_UP_CORRIDOR_PTS` wide,
/// and the two sides do not pair row for row as a table's columns do.
///
/// GH#2227: such a sheet is read as two pages, each through the single-page path. A
/// page that sets code beside its explanation leaves too few prose lines on its side
/// for `select_reading_order`, and loosening that evidence instead admitted tables and
/// code listings as columns. ~keep
fn two_up_gutter(spans: &[xberg_native_pdf::layout::TextSpan], page_width: f32, page_height: f32) -> Option<f32> {
    if !page_width.is_finite() || !page_height.is_finite() || page_width <= page_height {
        return None;
    }
    let usable: Vec<_> = spans.iter().filter(|span| is_usable_span(span)).collect();
    // `detect_gutter_x` leaves out lines wide enough to bridge a gutter, and any such line
    // that does cross this one fails the corridor check below. ~keep
    let gutter_x = detect_gutter_x(&usable)?;
    if (gutter_x - page_width * 0.5).abs() > page_width * MAX_TWO_UP_GUTTER_OFFSET_FRACTION {
        return None;
    }
    let mut left_edge = f32::NEG_INFINITY;
    let mut right_edge = f32::INFINITY;
    for span in &usable {
        let (left, right) = (span.bbox.x, span.bbox.x + span.bbox.width);
        if right <= gutter_x {
            left_edge = left_edge.max(right);
        } else if left >= gutter_x {
            right_edge = right_edge.min(left);
        } else {
            return None;
        }
    }
    if right_edge - left_edge < MIN_TWO_UP_CORRIDOR_PTS {
        return None;
    }
    let usable_indices: Vec<usize> = (0..spans.len())
        .filter(|&index| is_usable_span(&spans[index]))
        .collect();
    if super::text::cross_gutter_row_pairing_fraction(spans, &usable_indices, gutter_x)
        > MAX_TWO_UP_ROW_PAIRING_FRACTION
    {
        return None;
    }
    let line_ys = |side: Vec<&xberg_native_pdf::layout::TextSpan>| -> Vec<f32> {
        group_spans_into_lines(&side)
            .iter()
            .filter_map(|line| line.first().map(|span| span.reading_order_y()))
            .collect()
    };
    let left_ys = line_ys(usable.iter().copied().filter(|span| span.bbox.x < gutter_x).collect());
    let right_ys = line_ys(usable.iter().copied().filter(|span| span.bbox.x >= gutter_x).collect());
    (!shares_row_grid(&left_ys, &right_ys) && !shares_row_grid(&right_ys, &left_ys)).then_some(gutter_x)
}

/// True unless most of `other`'s lines miss `grid`'s row grid: its first line plus whole
/// multiples of its median leading. Also true when `grid` has too few lines to infer one.
///
/// GH#2227: a table whose rows leave cells empty pairs few rows across the gutter, yet
/// every line on both sides still sits on one row grid. Two pages each keep their own
/// leading and phase. ~keep
fn shares_row_grid(grid: &[f32], other: &[f32]) -> bool {
    let mut leadings: Vec<f32> = grid.windows(2).map(|pair| (pair[0] - pair[1]).abs()).collect();
    if leadings.len() < 2 || other.is_empty() {
        return true;
    }
    leadings.sort_by(f32::total_cmp);
    let leading = leadings[leadings.len() / 2];
    let on_grid = other
        .iter()
        .filter(|&&y| {
            let offset = (grid[0] - y).rem_euclid(leading);
            offset <= TWO_UP_ROW_GRID_TOLERANCE_PTS || leading - offset <= TWO_UP_ROW_GRID_TOLERANCE_PTS
        })
        .count();
    on_grid * 2 > other.len()
}

/// Reorder a page's spans into reading order for the element-based extraction path,
/// reading a two-up sheet (`two_up_gutter`) as its left page, then its right page.
///
/// Inside a [`ReadingOrderMemoScope`] an input identical to one already ordered for this page is
/// served the stored order instead of being ordered again.
pub(super) fn reorder_page_reading_order(
    spans: &mut Vec<xberg_native_pdf::layout::TextSpan>,
    page_width: f32,
    page_height: f32,
    page_index: usize,
) {
    reading_order_memo::reorder(spans, page_width, page_height, page_index, |spans| {
        compute_page_reading_order(spans, page_width, page_height, page_index);
    });
}

/// Reorder a page's spans into the order its text flows, for the plain-text assembly: a page
/// set as two copies of one table side by side under a repeated header row
/// (`repeated_header_columns`) reads its left half, then its right half; every other page takes
/// `reorder_page_reading_order`.
///
/// The structure and table passes keep `reorder_page_reading_order`: the table detector reads
/// the halves' rows side by side as one holdings table, and fed the halves one after the other
/// it found none (blackrock page 4 lost its table). ~keep
pub(super) fn reorder_text_flow_reading_order(
    spans: &mut Vec<xberg_native_pdf::layout::TextSpan>,
    page_width: f32,
    page_height: f32,
    page_index: usize,
) {
    if two_up_gutter(spans, page_width, page_height).is_none()
        && repeated_header_columns::read_repeated_header_halves(spans)
    {
        stacked_header_band::read_stacked_header_bands(spans);
        preserve_inline_prose_symbol_order(spans);
        return;
    }
    reorder_page_reading_order(spans, page_width, page_height, page_index);
}

fn compute_page_reading_order(
    spans: &mut Vec<xberg_native_pdf::layout::TextSpan>,
    page_width: f32,
    page_height: f32,
    page_index: usize,
) {
    let Some(gutter_x) = two_up_gutter(spans, page_width, page_height) else {
        reorder_single_page_reading_order(spans, page_width, page_height, page_index);
        stacked_header_band::read_stacked_header_bands(spans);
        preserve_inline_prose_symbol_order(spans);
        return;
    };
    tracing::debug!(target: "xberg::pdf::column_split", page = page_index, gutter_x, "two-up page split at its gutter");
    let (mut left, mut right): (Vec<_>, Vec<_>) = spans
        .drain(..)
        .partition(|span| span.bbox.x + span.bbox.width * 0.5 < gutter_x);
    // Both halves keep sheet coordinates. The single-page path reads `page_width` only as a
    // scale for its gutter and furniture fractions, so each half passes its own width. ~keep
    reorder_single_page_reading_order(&mut left, gutter_x, page_height, page_index);
    reorder_single_page_reading_order(&mut right, page_width - gutter_x, page_height, page_index);
    spans.extend(left);
    spans.extend(right);
    stacked_header_band::read_stacked_header_bands(spans);
    preserve_inline_prose_symbol_order(spans);
}

/// Reorder one page's spans into reading order for the element-based
/// extraction path (GH#1397).
///
/// A page of three or more prose columns whose content stream already reads
/// them column by column keeps that stream order
/// (`xberg_native_pdf::pipeline::reading_order::order_by_stream_columns`):
/// the gutter repairs below model one gutter, and XY-Cut finds no page-wide
/// horizontal valley once a heading spans only some of the columns, so such a
/// page used to fall back to row order and interleave its columns.
///
/// Otherwise applies the guarded sparse-column repair unconditionally, then attempts
/// the dense two-column band-split repair
/// (`super::text::reorder_dense_two_column_page`). That repair carries its
/// own conservative gates (minimum content width, per-line gutter agreement,
/// a minimum span count per column per band, and a prose/table region gate —
/// see its doc comment), so once it reports success the page's reading order
/// is already correct. xberg_native_pdf's own `ColumnAware` XY-Cut pass is then
/// skipped entirely: XY-Cut re-orders the whole span list from scratch and
/// would otherwise silently discard the band order just applied. This
/// matters because XY-Cut's own valley detection can miss exactly the narrow
/// gutter the dense repair's per-line detector picks up (XY-Cut's default
/// `min_valley_width` is wider than the dense repair's own gutter floor),
/// which is why GH#1397 saw identical output whether `ColumnAware` or
/// `TopToBottom` was requested — XY-Cut was never actually splitting the
/// page. When the dense repair does not apply (single-column page,
/// table-shaped columns, an undetectable gutter, etc.) the previous
/// heuristic-selected XY-Cut fallback runs exactly as before, so non-dense
/// pages are unaffected.
fn reorder_single_page_reading_order(
    spans: &mut Vec<xberg_native_pdf::layout::TextSpan>,
    page_width: f32,
    page_height: f32,
    page_index: usize,
) {
    if xberg_native_pdf::pipeline::reading_order::order_by_stream_columns(spans) {
        tracing::debug!(target: "xberg::pdf::column_split", page = page_index, "page kept its stream column order");
        return;
    }
    let margin_runs = take_rotated_margin_runs(spans);
    // The listing pass reads rows in order, which only a page no column pass reordered keeps. ~keep
    let reordered = reorder_upright_columns(spans, page_width, page_height, page_index);
    if !reordered {
        side_by_side_listings::read_side_by_side_listings(spans);
    }
    side_by_side_bullets::read_side_by_side_bullet_columns(spans);
    spans.extend(margin_runs);
}

/// Order a page's upright spans by its columns; `false` when no column pass reordered them.
fn reorder_upright_columns(
    spans: &mut Vec<xberg_native_pdf::layout::TextSpan>,
    page_width: f32,
    page_height: f32,
    page_index: usize,
) -> bool {
    let sparse = super::text::reorder_sparse_two_column_page(spans, page_width);
    if sparse {
        tracing::debug!(target: "xberg::pdf::column_split", page = page_index, "sparse two-column page reordered");
    }
    if super::text::reorder_dense_two_column_page(spans, page_width) {
        return true;
    }
    apply_xy_cut_if_column_aware(spans, page_width, page_height, page_index) || sparse
}

/// Remove and return the rotated runs that stand wholly beside the page's upright text, in
/// their current order, when upright text makes up most of the page.
///
/// The column passes measure `bbox`, which a rotated run flattens onto its own axis, so an
/// arXiv identifier stamped up the left margin reads as a line hundreds of points wide that
/// crosses the gutter. It became a band boundary and split the columns into two stories
/// (2001.09113 and 2305.09790 page 1 read the top of the right column before the foot of the
/// left). Such a run is not part of either column, so it is read after them; its page-space
/// box (`page_bbox`) decides that it lies outside the upright text. ~keep
fn take_rotated_margin_runs(
    spans: &mut Vec<xberg_native_pdf::layout::TextSpan>,
) -> Vec<xberg_native_pdf::layout::TextSpan> {
    let inked = |span: &&xberg_native_pdf::layout::TextSpan| !span.text.trim().is_empty();
    let upright: Vec<_> = spans.iter().filter(inked).filter(|span| is_unrotated(span)).collect();
    let rotated_count = spans.iter().filter(inked).filter(|span| !is_unrotated(span)).count();
    if rotated_count == 0 || upright.len() <= rotated_count {
        return Vec::new();
    }
    let Some((upright_left, upright_right)) = content_bounds(&upright) else {
        return Vec::new();
    };
    let is_margin_run = |span: &xberg_native_pdf::layout::TextSpan| {
        let page_box = span.page_bbox();
        !is_unrotated(span) && (page_box.right() <= upright_left || page_box.left() >= upright_right)
    };
    if !spans.iter().any(is_margin_run) {
        return Vec::new();
    }
    let (margin_runs, rest): (Vec<_>, Vec<_>) = std::mem::take(spans).into_iter().partition(is_margin_run);
    *spans = rest;
    margin_runs
}

/// Run xberg_native_pdf's `ColumnAware` XY-Cut pass when `select_reading_order`
/// judges the page a balanced two-column prose layout; `true` when it ran.
fn apply_xy_cut_if_column_aware(
    spans: &mut Vec<xberg_native_pdf::layout::TextSpan>,
    page_width: f32,
    page_height: f32,
    page_index: usize,
) -> bool {
    use xberg_native_pdf::pipeline::XYCutStrategy;

    let order = select_page_column_order(spans, page_width, page_height);
    if order == PageColumnOrder::Row {
        return false;
    }
    // The gutter is what lets the XY-cut's heading-run pre-pass tell a heading
    // opening the other column apart from a second `Tj` segment of the same
    // heading line; without it the pre-pass is inert on this path and a
    // wrapped heading is welded to the other column's opening line
    // (xberg-io/xberg#1757). This ordering reaches the markdown lens, so it
    // has to carry the gutter like every other XY-cut entry point. ~keep
    let column_gutter = xberg_native_pdf::pipeline::reading_order::detect_column_gutter(spans.as_slice());
    // `order_spans` cannot fail, so the page's spans are moved in, not cloned for a fallback. ~keep
    let ordered = XYCutStrategy::new().order_spans(std::mem::take(spans), column_gutter);
    tracing::debug!(
        target: "xberg::pdf::column_split",
        page = page_index,
        gutter_x = ?column_gutter,
        "column-aware XY-cut ordered the page"
    );
    *spans = ordered.into_iter().map(|item| item.span).collect();
    if order == PageColumnOrder::FlankedMiddle {
        three_prose_bands::read_detached_prose_bands(spans);
    }
    true
}

#[cfg(test)]
fn rejoin_inline_scripts(spans: Vec<xberg_native_pdf::layout::TextSpan>) -> Vec<xberg_native_pdf::layout::TextSpan> {
    rejoin_inline_scripts_inner(spans, ScriptGeometry::Preserve)
}

fn rejoin_inline_scripts_inner(
    spans: Vec<xberg_native_pdf::layout::TextSpan>,
    script_geometry: ScriptGeometry,
) -> Vec<xberg_native_pdf::layout::TextSpan> {
    let notes = super::text::numeric_notes(&spans);
    let mut by_base: HashMap<usize, Vec<ScriptAttachment>> = HashMap::new();
    let mut attached = vec![false; spans.len()];
    for script_index in 0..spans.len() {
        if by_base.contains_key(&script_index) {
            continue;
        }
        let Some((base_index, insertion_index)) =
            find_inline_script_base(&spans, &attached, script_index, script_geometry)
        else {
            continue;
        };
        attached[script_index] = true;
        by_base.entry(base_index).or_default().push(ScriptAttachment {
            script_index,
            insertion_index,
            separate_numeric_note: super::text::needs_numeric_script_boundary(
                &spans[base_index],
                &spans[script_index],
                &notes,
                spans.get(script_index + 1),
            ),
        });
    }

    if by_base.is_empty() {
        return rejoin_inline_prose_symbols(spans);
    }

    let mut repaired = Vec::with_capacity(spans.len());
    for (index, span) in spans.iter().enumerate() {
        if attached[index] {
            continue;
        }
        match by_base.remove(&index) {
            Some(scripts) => emit_base_with_scripts(span, scripts, &spans, &mut repaired, script_geometry),
            None => repaired.push(span.clone()),
        }
    }
    rejoin_inline_prose_symbols(repaired)
}

fn inline_symbol_center(span: &xberg_native_pdf::layout::TextSpan) -> Option<f32> {
    if !has_valid_span_geometry(span)
        || !is_horizontal_ltr(span)
        || span.artifact_type.is_some()
        || span.text.trim().is_empty()
    {
        return None;
    }
    let center = span.bbox.y + span.text_rise * span.font_size + span.bbox.height * 0.5;
    center.is_finite().then_some(center)
}

fn same_inline_prose_style(
    left: &xberg_native_pdf::layout::TextSpan,
    right: &xberg_native_pdf::layout::TextSpan,
) -> bool {
    left.font_name == right.font_name
        && left.font_size == right.font_size
        && left.font_weight == right.font_weight
        && left.is_italic == right.is_italic
        && left.color == right.color
        && !left.is_monospace
        && !right.is_monospace
        && left.mcid_scope == right.mcid_scope
        && ((left.bbox.y + left.text_rise * left.font_size) - (right.bbox.y + right.text_rise * right.font_size)).abs()
            <= INLINE_SYMBOL_ALIGNMENT_TOLERANCE_PTS
}

fn is_two_sided_inline_prose_symbol(
    left: &xberg_native_pdf::layout::TextSpan,
    symbol: &xberg_native_pdf::layout::TextSpan,
    right: &xberg_native_pdf::layout::TextSpan,
) -> bool {
    if !matches!(symbol.text.as_str(), "•" | "·")
        || !same_inline_prose_style(left, right)
        || symbol.mcid_scope != left.mcid_scope
        || symbol.font_weight != left.font_weight
        || symbol.is_italic != left.is_italic
        || symbol.color != left.color
        || !left.text.ends_with(char::is_whitespace)
        || !right.text.starts_with(char::is_alphabetic)
    {
        return false;
    }
    let left_gap = symbol.bbox.x - (left.bbox.x + left.bbox.width);
    let right_gap = right.bbox.x - (symbol.bbox.x + symbol.bbox.width);
    let gaps = 0.0..=symbol.bbox.width;
    gaps.contains(&left_gap) && gaps.contains(&right_gap) && prose_like(&format!("{} {}", left.text, right.text), 0, 2)
}

fn collect_inline_prose_symbol_pairs(
    spans: &[xberg_native_pdf::layout::TextSpan],
    row: &mut [usize],
    pairs: &mut Vec<(usize, usize)>,
) {
    xberg_native_pdf::layout::column_tail::sort_row_reading_order(
        row,
        |&index| spans[index].reading_order_y(),
        |&index| spans[index].bbox.x,
        |&index| spans[index].wmode != 0,
        |&index| !spans[index].text.trim().is_empty(),
    );
    for (position, triple) in row.windows(3).enumerate() {
        let [left, symbol, right] = [triple[0], triple[1], triple[2]];
        let overlaps_left = position.checked_sub(1).is_some_and(|previous| {
            let previous = &spans[row[previous]];
            previous.bbox.x + previous.bbox.width > spans[left].bbox.x
        });
        let overlaps_right = row
            .get(position + 3)
            .is_some_and(|&next| spans[next].bbox.x < spans[right].bbox.x + spans[right].bbox.width);
        if left < right
            && !overlaps_left
            && !overlaps_right
            && is_two_sided_inline_prose_symbol(&spans[left], &spans[symbol], &spans[right])
        {
            pairs.push((left, symbol));
        }
    }
}

fn inline_prose_symbol_pairs(spans: &[xberg_native_pdf::layout::TextSpan]) -> Vec<(usize, usize)> {
    let mut centers: Vec<_> = spans
        .iter()
        .enumerate()
        .filter_map(|(index, span)| inline_symbol_center(span).map(|center| (index, center)))
        .collect();
    centers.sort_by(|left, right| right.1.total_cmp(&left.1));
    let mut pairs = Vec::new();
    let mut row = Vec::new();
    let mut anchor = f32::NAN;
    for (index, center) in centers {
        if !row.is_empty() && (anchor - center).abs() > INLINE_SYMBOL_ALIGNMENT_TOLERANCE_PTS {
            collect_inline_prose_symbol_pairs(spans, &mut row, &mut pairs);
            row.clear();
        }
        if row.is_empty() {
            anchor = center;
        }
        row.push(index);
    }
    collect_inline_prose_symbol_pairs(spans, &mut row, &mut pairs);
    pairs
}

fn preserve_inline_prose_symbol_order(spans: &mut Vec<xberg_native_pdf::layout::TextSpan>) {
    let pairs = inline_prose_symbol_pairs(spans);
    if pairs.iter().all(|&(left, symbol)| left + 1 == symbol) {
        return;
    }
    let symbols: std::collections::HashSet<_> = pairs.iter().map(|&(_, symbol)| symbol).collect();
    let after_left: HashMap<_, _> = pairs.into_iter().collect();
    let mut slots: Vec<_> = spans.drain(..).map(Some).collect();
    for index in 0..slots.len() {
        if symbols.contains(&index) {
            continue;
        }
        spans.push(slots[index].take().expect("unconsumed source span"));
        if let Some(&symbol) = after_left.get(&index) {
            spans.push(slots[symbol].take().expect("unique inline symbol"));
        }
    }
}

// Script ownership must consume the original character geometry before an ordinary operator is folded into prose. ~keep
fn rejoin_inline_prose_symbols(
    spans: Vec<xberg_native_pdf::layout::TextSpan>,
) -> Vec<xberg_native_pdf::layout::TextSpan> {
    let pairs = inline_prose_symbol_pairs(&spans);
    if pairs.is_empty() {
        return spans;
    }
    let symbols: std::collections::HashSet<_> = pairs.iter().map(|&(_, symbol)| symbol).collect();
    let after_left: HashMap<_, _> = pairs.into_iter().collect();
    let mut slots: Vec<_> = spans.into_iter().map(Some).collect();
    let mut joined = Vec::with_capacity(slots.len() - symbols.len());
    for index in 0..slots.len() {
        if symbols.contains(&index) {
            continue;
        }
        let mut span = slots[index].take().expect("unconsumed source span");
        if let Some(&symbol) = after_left.get(&index) {
            append_span_text(&mut span, slots[symbol].as_ref().expect("unique inline symbol"));
        }
        joined.push(span);
    }
    joined
}

fn find_inline_script_base(
    spans: &[xberg_native_pdf::layout::TextSpan],
    attached: &[bool],
    script_index: usize,
    script_geometry: ScriptGeometry,
) -> Option<(usize, usize)> {
    let script = spans.get(script_index)?;
    if !is_compact_horizontal_ascii_span(script) {
        return None;
    }

    let start = script_index.saturating_sub(INLINE_SCRIPT_LOOKBACK);
    (start..if script_geometry == ScriptGeometry::Preserve || script_geometry.marks_table_scripts() {
        spans.len().min(script_index + INLINE_SCRIPT_LOOKBACK + 1)
    } else {
        script_index
    })
        .filter(|base_index| *base_index != script_index && !attached[*base_index])
        .filter(|base_index| {
            *base_index < script_index
                || has_displaced_script_geometry(&spans[*base_index], script)
                || (script_geometry.marks_table_scripts() && table_script_is_displaced(&spans[*base_index], script))
        })
        .filter_map(|base_index| {
            let base = &spans[base_index];
            inline_script_insertion(base, script, base_index + 1 == script_index, script_geometry).map(|insertion| {
                (
                    base_index,
                    insertion,
                    (script.bbox.y - base.bbox.y).abs(),
                    horizontal_attachment_distance(base, script),
                    script_index.abs_diff(base_index),
                )
            })
        })
        .min_by(|left, right| {
            left.2
                .total_cmp(&right.2)
                .then_with(|| left.3.total_cmp(&right.3))
                .then_with(|| left.4.cmp(&right.4))
        })
        .map(|(base_index, insertion_index, _, _, _)| (base_index, insertion_index))
}

fn inline_script_insertion(
    base: &xberg_native_pdf::layout::TextSpan,
    script: &xberg_native_pdf::layout::TextSpan,
    immediately_follows: bool,
    script_geometry: ScriptGeometry,
) -> Option<usize> {
    if base.artifact_type.is_some()
        || script.artifact_type.is_some()
        || !is_horizontal_ltr(base)
        || !base.text.is_ascii()
        || (!base.text.chars().any(|character| character.is_ascii_alphabetic())
            && ((script_geometry.flattens() && !script_geometry.marks_table_scripts())
                || !has_displaced_script_geometry(base, script)))
        || !has_valid_span_geometry(base)
        || !has_valid_span_geometry(script)
    {
        return None;
    }
    let font_ratio = script.font_size / base.font_size;
    if !(INLINE_SCRIPT_MIN_FONT_RATIO..=INLINE_SCRIPT_MAX_FONT_RATIO).contains(&font_ratio) {
        return None;
    }

    let base_right = base.bbox.x + base.bbox.width;
    let gap = script.bbox.x - base_right;
    let max_baseline_shift = if script_geometry.marks_table_scripts() {
        TABLE_SCRIPT_MAX_BASELINE_SHIFT_EM
    } else {
        INLINE_SCRIPT_MAX_BASELINE_SHIFT_EM
    };
    let baseline_shift = (script.bbox.y - base.bbox.y).abs();
    if baseline_shift > base.font_size * max_baseline_shift {
        return None;
    }
    let same_baseline_suffix = immediately_follows
        && gap >= -base.font_size * INLINE_SCRIPT_MAX_SUFFIX_OVERLAP_EM
        && (gap >= 0.0 || -gap >= base.font_size * INLINE_SCRIPT_MIN_SUFFIX_OVERLAP_EM)
        && gap <= base.font_size * INLINE_SCRIPT_MAX_SUFFIX_GAP_EM
        && baseline_shift <= base.font_size * INLINE_SCRIPT_SAME_BASELINE_TOLERANCE_EM;
    let shifted_script = baseline_shift >= base.font_size * INLINE_SCRIPT_MIN_BASELINE_SHIFT_EM
        && baseline_shift <= base.font_size * max_baseline_shift;
    let normalized_rise = script.text_rise.abs() * script.font_size / base.font_size;
    let explicit_rise = normalized_rise.is_finite()
        && (INLINE_SCRIPT_MIN_BASELINE_SHIFT_EM..=max_baseline_shift).contains(&normalized_rise);
    if !same_baseline_suffix && !shifted_script && !explicit_rise {
        return None;
    }
    if script.bbox.x < base.bbox.x || gap > base.font_size * INLINE_SCRIPT_MAX_SUFFIX_GAP_EM {
        return None;
    }

    let char_count = base.text.chars().count();
    if script.bbox.x >= base_right || base_right - script.bbox.x <= base.font_size * 0.05 {
        return Some(char_count);
    }
    character_origins(base).map(|origins| origins.partition_point(|origin| *origin < script.bbox.x))
}

fn has_displaced_script_geometry(
    base: &xberg_native_pdf::layout::TextSpan,
    script: &xberg_native_pdf::layout::TextSpan,
) -> bool {
    displaced_with_max_shift(base, script, INLINE_SCRIPT_MAX_BASELINE_SHIFT_EM, false)
}

fn table_script_is_displaced(
    base: &xberg_native_pdf::layout::TextSpan,
    script: &xberg_native_pdf::layout::TextSpan,
) -> bool {
    displaced_with_max_shift(base, script, TABLE_SCRIPT_MAX_BASELINE_SHIFT_EM, true)
}

fn displaced_with_max_shift(
    base: &xberg_native_pdf::layout::TextSpan,
    script: &xberg_native_pdf::layout::TextSpan,
    max_shift: f32,
    allow_monospace: bool,
) -> bool {
    if (!allow_monospace && (base.is_monospace || script.is_monospace)) || base.font_size <= 0.0 {
        return false;
    }
    let shift =
        ((script.bbox.y + script.text_rise * script.font_size) - (base.bbox.y + base.text_rise * base.font_size)).abs()
            / base.font_size;
    (INLINE_SCRIPT_MIN_BASELINE_SHIFT_EM..=max_shift).contains(&shift)
}

fn is_compact_horizontal_ascii_span(span: &xberg_native_pdf::layout::TextSpan) -> bool {
    let char_count = span.text.chars().count();
    char_count > 0
        && char_count <= INLINE_SCRIPT_MAX_CHARS
        && span.artifact_type.is_none()
        && span.text.is_ascii()
        && !span.text.chars().any(char::is_whitespace)
        && span.text.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '+' | '-' | '=' | '(' | ')' | ',' | '.')
        })
        && is_horizontal_ltr(span)
}

fn has_valid_span_geometry(span: &xberg_native_pdf::layout::TextSpan) -> bool {
    span.bbox.x.is_finite()
        && span.bbox.y.is_finite()
        && span.bbox.width.is_finite()
        && span.bbox.height.is_finite()
        && span.font_size.is_finite()
        && span.bbox.width > 0.0
        && span.bbox.height > 0.0
        && span.font_size > 0.0
}

fn character_origins(span: &xberg_native_pdf::layout::TextSpan) -> Option<Vec<f32>> {
    let char_count = span.text.chars().count();
    let bbox_right = span.bbox.x + span.bbox.width;
    if span.char_x_offsets.len() == char_count
        && span.char_x_offsets.iter().all(|origin| origin.is_finite())
        && span.char_x_offsets.windows(2).all(|pair| pair[0] < pair[1])
        && span.char_x_offsets.first().is_some_and(|origin| *origin >= span.bbox.x)
        && span.char_x_offsets.last().is_some_and(|origin| *origin <= bbox_right)
    {
        return Some(span.char_x_offsets.clone());
    }

    let width_sum: f32 = span.char_widths.iter().sum();
    let coverage = width_sum / span.bbox.width;
    if span.char_widths.len() != char_count
        || !span.char_widths.iter().all(|width| width.is_finite() && *width > 0.0)
        || !width_sum.is_finite()
        || width_sum <= 0.0
        || !(INLINE_SCRIPT_MIN_WIDTH_COVERAGE..=INLINE_SCRIPT_MAX_WIDTH_COVERAGE).contains(&coverage)
    {
        return None;
    }

    let scale = span.bbox.width / width_sum;
    let mut x = span.bbox.x;
    Some(
        span.char_widths
            .iter()
            .map(|width| {
                let origin = x;
                x += width * scale;
                origin
            })
            .collect(),
    )
}

fn horizontal_attachment_distance(
    base: &xberg_native_pdf::layout::TextSpan,
    script: &xberg_native_pdf::layout::TextSpan,
) -> f32 {
    let base_right = base.bbox.x + base.bbox.width;
    if script.bbox.x <= base_right {
        0.0
    } else {
        script.bbox.x - base_right
    }
}

fn emit_base_with_scripts(
    base: &xberg_native_pdf::layout::TextSpan,
    mut scripts: Vec<ScriptAttachment>,
    spans: &[xberg_native_pdf::layout::TextSpan],
    output: &mut Vec<xberg_native_pdf::layout::TextSpan>,
    script_geometry: ScriptGeometry,
) {
    scripts.sort_by(|left, right| {
        left.insertion_index.cmp(&right.insertion_index).then_with(|| {
            spans[left.script_index]
                .bbox
                .x
                .total_cmp(&spans[right.script_index].bbox.x)
        })
    });
    let mut range_start = 0;
    let char_count = base.text.chars().count();
    for script in scripts {
        let fragment = (script.insertion_index > range_start)
            .then(|| split_span(base, range_start, script.insertion_index))
            .flatten();
        let original = &spans[script.script_index];
        if script_geometry == ScriptGeometry::Preserve
            && !script.separate_numeric_note
            && has_displaced_script_geometry(base, original)
        {
            output.extend(fragment);
            output.push(original.clone());
            range_start = script.insertion_index;
            continue;
        }
        let mut normalized = normalize_script_span(original, base);
        // Structure assembly rejoins scripts before paragraph spacing sees them.
        // Carry the plain-text path's confirmed footnote boundary through that join;
        // normalizing the script first would discard its original font/rise evidence. ~keep
        if script.separate_numeric_note {
            normalized.text.insert(0, ' ');
            grow_style(&mut normalized, 0, 1);
            for offset in &mut normalized.inferred_space_offsets {
                *offset += 1;
            }
            normalized.char_x_offsets.clear();
            normalized.char_widths.clear();
        }
        if script_geometry.marks_table_scripts() && !normalized.text.trim().is_empty() {
            let base_y = base.bbox.y + base.text_rise * base.font_size;
            let script_y = original.bbox.y + original.text_rise * original.font_size;
            let (open, close) = if script_y >= base_y {
                (
                    crate::rendering::table_scripts::SUPERSCRIPT_OPEN,
                    crate::rendering::table_scripts::SUPERSCRIPT_CLOSE,
                )
            } else {
                (
                    crate::rendering::table_scripts::SUBSCRIPT_OPEN,
                    crate::rendering::table_scripts::SUBSCRIPT_CLOSE,
                )
            };
            let text = normalized.text.trim();
            let leading = &normalized.text[..normalized.text.len() - normalized.text.trim_start().len()];
            let trailing = &normalized.text[normalized.text.trim_end().len()..];
            let leading_chars = leading.chars().count();
            let text_chars = text.chars().count();
            let (open_chars, close_chars) = (1, 1);
            normalized.text = format!("{leading}{open}{text}{close}{trailing}");
            grow_style(&mut normalized, leading_chars, open_chars);
            grow_style(&mut normalized, leading_chars + open_chars + text_chars, close_chars);
            normalized.inferred_space_offsets.clear();
            normalized.char_x_offsets.clear();
            normalized.char_widths.clear();
        }
        if script.insertion_index == char_count {
            if let Some(mut fragment) = fragment {
                append_span_text(&mut fragment, &normalized);
                output.push(fragment);
            } else if let Some(previous) = output.last_mut() {
                append_span_text(previous, &normalized);
            }
        } else {
            output.extend(fragment);
            output.push(normalized);
        }
        range_start = script.insertion_index;
    }
    if let Some(fragment) = split_span(base, range_start, char_count) {
        output.push(fragment);
    }
}

/// Make room in the style runs of `span` for `count` characters put in its text at character `at`.
/// Runs that do not fit the text are dropped, as a consumer would ignore them.
fn grow_style(span: &mut xberg_native_pdf::layout::TextSpan, at: usize, count: usize) {
    if span.style.as_mut().is_some_and(|runs| !runs.grow(at, count)) {
        span.style = None;
    }
}

fn append_span_text(target: &mut xberg_native_pdf::layout::TextSpan, suffix: &xberg_native_pdf::layout::TextSpan) {
    let offset = target.text.len();
    let chars_before = target.text.chars().count();
    target.text.push_str(&suffix.text);
    if let Some(runs) = target.style.as_mut() {
        let carried = suffix
            .style
            .as_ref()
            .is_some_and(|other| runs.append(chars_before, chars_before, suffix.text.chars().count(), other));
        if !carried {
            target.style = None;
        }
    }
    for &inferred in &suffix.inferred_space_offsets {
        target.mark_inferred_space(offset + inferred);
    }
    let target_right = target.bbox.x + target.bbox.width;
    let suffix_right = suffix.bbox.x + suffix.bbox.width;
    target.bbox.width = target_right.max(suffix_right) - target.bbox.x;
    target.char_x_offsets.clear();
    target.char_widths.clear();
}

fn split_span(
    span: &xberg_native_pdf::layout::TextSpan,
    start: usize,
    end: usize,
) -> Option<xberg_native_pdf::layout::TextSpan> {
    if start >= end {
        return None;
    }
    let chars: Vec<char> = span.text.chars().collect();
    if start == 0 && end == chars.len() {
        return Some(span.clone());
    }
    let origins = character_origins(span)?;
    let start_byte: usize = chars[..start].iter().map(|c| c.len_utf8()).sum();
    let end_byte = start_byte + chars[start..end].iter().map(|c| c.len_utf8()).sum::<usize>();
    let mut fragment = span.clone();
    fragment.text = chars[start..end].iter().collect();
    fragment.style = span.style.as_ref().and_then(|runs| runs.slice(start, end));
    fragment.inferred_space_offsets = span
        .inferred_space_offsets
        .iter()
        .filter(|&&offset| (start_byte..end_byte).contains(&offset))
        .map(|offset| offset - start_byte)
        .collect();
    fragment.bbox.x = origins[start];
    let end_x = origins.get(end).copied().unwrap_or(span.bbox.x + span.bbox.width);
    fragment.bbox.width = (end_x - fragment.bbox.x).max(0.0);
    fragment.char_x_offsets = origins[start..end].to_vec();
    if span.char_widths.len() == chars.len() {
        fragment.char_widths = span.char_widths[start..end].to_vec();
    } else {
        fragment.char_widths.clear();
    }
    Some(fragment)
}

fn normalize_script_span(
    script: &xberg_native_pdf::layout::TextSpan,
    base: &xberg_native_pdf::layout::TextSpan,
) -> xberg_native_pdf::layout::TextSpan {
    let mut normalized = script.clone();
    normalized.bbox.y = base.bbox.y;
    normalized.bbox.height = base.bbox.height;
    normalized.font_name.clone_from(&base.font_name);
    normalized.font_size = base.font_size;
    normalized.font_weight = base.font_weight;
    normalized.is_italic = base.is_italic;
    normalized.is_monospace = base.is_monospace;
    normalized.mcid = base.mcid;
    normalized.mcid_scope.clone_from(&base.mcid_scope);
    normalized.heading_level = base.heading_level;
    normalized.text_rise = 0.0;
    normalized
}

/// Extract text segments with font metrics from a PDF page using xberg_native_pdf.
///
/// Returns `SegmentData` objects containing text, position, and font metadata
/// (size, bold, italic, monospace). These feed into the existing backend-agnostic
/// font size clustering pipeline for heading detection.
///
/// Starts with top-to-bottom reading order and switches to column-aware ordering
/// only when the page has conservative geometric evidence of two prose columns.
///
/// # Arguments
///
/// * `doc` - Mutable reference to the native document
/// * `page_index` - Zero-based page index
/// * `artifacts` - Which tagged `/Artifact` spans to keep
///
/// # Returns
///
/// Vector of `SegmentData` objects with font metrics for hierarchy detection.
///
/// The OCR layer merge and the tests call it: a `pdf` build without OCR has no caller, so the
/// gate keeps it out of that build. ~keep
#[cfg(any(test, feature = "ocr", feature = "ocr-pipeline"))]
pub(crate) fn extract_segments_from_page(
    doc: &mut NativeDocument,
    page_index: usize,
    artifacts: ArtifactRetention,
) -> Result<Vec<SegmentData>> {
    extract_segments_from_page_inner(doc, page_index, &HashMap::new(), artifacts, ScriptGeometry::Preserve)
}

/// Inner implementation of per-page segment extraction.
///
/// When `mcid_roles` is non-empty, spans with matching MCIDs receive pre-assigned
/// heading levels from the PDF structure tree.
fn extract_segments_from_page_inner(
    doc: &NativeDocument,
    page_index: usize,
    mcid_roles: &HashMap<u32, Option<u8>>,
    artifacts: ArtifactRetention,
    script_geometry: ScriptGeometry,
) -> Result<Vec<SegmentData>> {
    let spans = extract_final_spans_from_page(doc, page_index, script_geometry)?;
    Ok(project_final_spans(spans, mcid_roles, artifacts, script_geometry))
}

fn extract_final_spans_from_page(
    doc: &NativeDocument,
    page_index: usize,
    script_geometry: ScriptGeometry,
) -> Result<Vec<xberg_native_pdf::layout::TextSpan>> {
    extract_final_spans_from_page_with_primes(doc, page_index, script_geometry, NativeSpanWitnesses::default(), None)
}

#[derive(Default)]
struct NativeSpanWitnesses<'a> {
    primes: Option<&'a mut Vec<script_evidence::LiteralPrimeWitness>>,
    cmsy: Option<&'a mut Vec<xberg_native_pdf::layout::TextSpan>>,
    table_source: Option<&'a mut Option<super::table::repeated_numeric_halves::CapturedSourceOrder>>,
}

fn extract_final_spans_from_page_with_primes(
    doc: &NativeDocument,
    page_index: usize,
    script_geometry: ScriptGeometry,
    witnesses: NativeSpanWitnesses<'_>,
    math: Option<super::math_latex::Delimiters>,
) -> Result<Vec<xberg_native_pdf::layout::TextSpan>> {
    let reading_order = xberg_native_pdf::document::ReadingOrder::TopToBottom;
    // Issue #4940: the structured path must honor the same default-off optional-content
    // layers as the plain text pass, or Markdown/Djot/HTML render hidden layers.
    let excluded_layers = xberg_native_pdf::optional_content::compute_default_off_layers(&doc.doc);
    let preserve_script_geometry = script_geometry == ScriptGeometry::Preserve;
    // Only the spans and the page size are read below, so the per-character list is not built. ~keep
    let extracted = if witnesses.table_source.is_some() {
        doc.doc
            .extract_table_page_spans_with_source_order(page_index, reading_order, excluded_layers)
    } else {
        doc.doc
            .extract_page_spans_filtered_with_layers(
                page_index,
                reading_order,
                excluded_layers,
                preserve_script_geometry,
                witnesses.cmsy,
            )
            .map(|page| (page, None))
    };
    let (mut page_text_data, unordered_folds) = match extracted {
        Ok(data) => data,
        Err(e) => {
            tracing::debug!(
                page = page_index,
                "xberg_native_pdf extract_page_text_with_options failed for hierarchy: {e}"
            );
            return Ok(Vec::new());
        }
    };
    if let Some(source) = witnesses.table_source {
        *source = unordered_folds.as_deref().and_then(|folds| {
            super::table::repeated_numeric_halves::CapturedSourceOrder::read(&page_text_data.spans, page_index, folds)
        });
    }
    if let Some(witnesses) = witnesses.primes {
        let captured = capture_literal_primes_as_typed(doc, page_index, &page_text_data);
        if !captured.is_empty() && matches!(doc.doc.get_page_rotation(page_index), Ok(0)) {
            *witnesses = captured;
        }
    }
    super::text::level_uneven_pieces(&mut page_text_data.spans);
    let used_structure_order = apply_rtl_structure_order(doc, page_index, &mut page_text_data.spans);
    if !used_structure_order {
        let (page_width, page_height) = (page_text_data.page_width, page_text_data.page_height);
        let reorder = |spans: &mut Vec<xberg_native_pdf::layout::TextSpan>| {
            reorder_page_reading_order(spans, page_width, page_height, page_index);
        };
        // Preserved geometry puts a raised mark above its line; the column and row passes would cut
        // it out of its sentence, so they order on the base line and the raw baseline is restored. ~keep
        match script_geometry {
            ScriptGeometry::Flatten | ScriptGeometry::FlattenTableScripts => reorder(&mut page_text_data.spans),
            ScriptGeometry::Preserve => {
                xberg_native_pdf::document::order_on_script_base_lines(&mut page_text_data.spans, reorder);
            }
        }
        xberg_native_pdf::document::reorder_ltr_key_value_rows(&mut page_text_data.spans);
    }
    // ~keep The reading-order passes read the tags typed by place as extracted: a retyped span joins the flow that
    // the stream-column test judges, and its position can split a column that the stream order reads whole. Only the
    // repeated-halves pass counts such a span as flow before this point.
    resolve_position_typed_artifacts(doc, page_index, &mut page_text_data);
    // Formulas are rebuilt before script rejoining folds their scripts into base text. ~keep
    let spans = math
        .and_then(|delimiters| super::math_latex::rewrite_math_spans_with(&page_text_data.spans, delimiters))
        .unwrap_or(page_text_data.spans);
    let spans = if script_geometry.marks_table_scripts() {
        with_drawn_fractions_joined(doc, page_index, spans)
    } else {
        spans
    };
    Ok(rejoin_inline_scripts_inner(spans, script_geometry))
}

/// A table cell holds a drawn fraction as `a/b`; this runs before script rejoining, which would
/// fold a numerator into the sign beside it.
fn with_drawn_fractions_joined(
    doc: &NativeDocument,
    page_index: usize,
    mut spans: Vec<xberg_native_pdf::layout::TextSpan>,
) -> Vec<xberg_native_pdf::layout::TextSpan> {
    use super::table::fractions::{fraction_bars, join_drawn_fractions};

    let baselines = super::math_latex::RawBaselines::new(&doc.doc.flattened_script_baselines(page_index));
    join_drawn_fractions(&mut spans, &baselines, || {
        fraction_bars(&doc.doc.extract_paths(page_index).unwrap_or_default())
    });
    spans
}

/// ~keep A prime is a witness only on a span that no artifact tag covers. The reading-order passes read a tag typed
/// by its place as extracted, so the witnesses are captured on a copy typed by position: such a tag in the body is
/// then body text, as it is when the retention filter reads it.
fn capture_literal_primes_as_typed(
    doc: &NativeDocument,
    page_index: usize,
    page_text_data: &xberg_native_pdf::layout::PageText,
) -> Vec<script_evidence::LiteralPrimeWitness> {
    if !page_text_data.spans.iter().any(is_typed_by_place) {
        return script_evidence::capture_literal_primes(&page_text_data.spans);
    }
    let mut typed = page_text_data.clone();
    resolve_position_typed_artifacts(doc, page_index, &mut typed);
    script_evidence::capture_literal_primes(&typed.spans)
}

/// Whether the span's artifact tag names no region, so its place on the page decides: a pagination tag with no
/// recognised subtype, or a layout tag.
fn is_typed_by_place(span: &xberg_native_pdf::layout::TextSpan) -> bool {
    use xberg_native_pdf::extractors::text::{ArtifactType, PaginationSubtype};

    matches!(
        span.artifact_type,
        Some(ArtifactType::Pagination(PaginationSubtype::Other) | ArtifactType::Layout)
    )
}

/// ~keep A tag that `is_typed_by_place` accepts names no region, so its position decides. Programs put running
/// heads, footers, folios and repeated table headings under either tag. Inside the
/// running-margin band the page's other margin passes read, it becomes pagination: a tag in the top band
/// becomes a header and follows the header setting, a tag in the bottom band becomes a page number and
/// follows the page-number rule. Outside the band it is a column header or a caption, and its text is
/// ordinary body text. A line number under a layout tag that continues a column of line numbers from the body is
/// body text in a band too: the first and last line numbers of a legal transcript. A layout tag on a run that
/// `is_layout_decoration` accepts is not placed. A tag that no band can place, because the visible box has no
/// height or the span has no finite extent, keeps a value that is dropped in every mode. The band is the one the
/// structure pipeline applies to a typed header or footer, measured on the visible box and the display's vertical
/// axis, which is the horizontal axis of a page turned by 90 or 270 degrees. It runs after the reading-order
/// passes, which see the tag as extracted.
fn resolve_position_typed_artifacts(
    doc: &NativeDocument,
    page_index: usize,
    page_text_data: &mut xberg_native_pdf::layout::PageText,
) {
    use crate::pdf::structure::pipeline::PageBandFrame;
    use xberg_native_pdf::extractors::text::{ArtifactType, PaginationSubtype};

    if !page_text_data.spans.iter().any(is_typed_by_place) {
        return;
    }
    let rotation = doc.doc.get_page_rotation(page_index).unwrap_or(0);
    let (left, bottom, right, top) = doc.doc.get_page_visible_box(page_index).unwrap_or((
        0.0,
        0.0,
        page_text_data.page_width,
        page_text_data.page_height,
    ));
    // Each case maps the run's physical box to the rows `(low, high)` of the display, high being the display top.
    type DisplayRows = fn(&xberg_native_pdf::geometry::Rect) -> (f32, f32);
    // The columns `(low, high)` of the display: the physical axis across the rows. Only overlaps are compared.
    let display_cols: DisplayRows = match rotation {
        90 | 270 => |r| (r.y, r.y + r.height),
        _ => |r| (r.x, r.x + r.width),
    };
    let (frame, display_rows): (PageBandFrame, DisplayRows) = match rotation {
        90 => (PageBandFrame::new(-left, -right), |r| (-(r.x + r.width), -r.x)),
        180 => (PageBandFrame::new(-bottom, -top), |r| (-(r.y + r.height), -r.y)),
        270 => (PageBandFrame::new(right, left), |r| (r.x, r.x + r.width)),
        _ => (PageBandFrame::new(top, bottom), |r| (r.y, r.y + r.height)),
    };
    if !(frame.height().is_finite() && frame.height() > 0.0) {
        return;
    }
    let mut tables = table_extents(&page_text_data.spans, display_cols, display_rows);
    let line_height = median_line_height(&page_text_data.spans, display_rows);
    let mut pending: Vec<BandRun> = Vec::new();
    let mut tagged_body: Vec<BandRun> = Vec::new();
    let mut body_numbers: Vec<LineNumber> = Vec::new();
    let mut band_numbers: Vec<LineNumber> = Vec::new();
    let mut layout_words: Vec<BandRun> = Vec::new();
    for (index, span) in page_text_data.spans.iter_mut().enumerate() {
        if !is_typed_by_place(span) || span.is_layout_decoration() {
            continue;
        }
        let bbox = span.page_bbox();
        let rows = display_rows(&bbox);
        let is_layout = span.artifact_type == Some(ArtifactType::Layout);
        span.artifact_type = untyped_tag_at_rows(rows.0, rows.1, frame);
        let run = BandRun {
            index,
            cols: display_cols(&bbox),
            rows,
        };
        if is_layout {
            let number = span.text.trim().parse::<u16>().ok();
            match (number, &span.artifact_type) {
                (Some(value), None) => body_numbers.push(LineNumber { run, value }),
                (
                    Some(value),
                    Some(ArtifactType::Pagination(PaginationSubtype::Header | PaginationSubtype::PageNumber)),
                ) => {
                    band_numbers.push(LineNumber { run, value });
                }
                (None, None) if is_upright_words(&run, &span.text) => layout_words.push(run),
                _ => {}
            }
        }
        match span.artifact_type {
            None if !span.text.trim().is_empty() => tagged_body.push(run),
            Some(ArtifactType::Pagination(PaginationSubtype::Header | PaginationSubtype::PageNumber)) => {
                pending.push(run);
            }
            _ => {}
        }
    }
    let column_slack = TABLE_COLUMN_SLACK_PTS.max(line_height);
    grow_tables_over_tagged_header_rows(&mut tables, tagged_body, column_slack);
    release_table_lines(&mut page_text_data.spans, pending, tables, column_slack);
    // Only the number is released: a running head on its line keeps its tag.
    for number in band_numbers {
        if number.joins_column(&body_numbers, &layout_words) {
            page_text_data.spans[number.run.index].artifact_type = None;
        }
    }
}

/// True for a run of words that reads along the display's rows. A name set vertically beside a transcript is one
/// tall run, or a run for each letter, so it is not one.
fn is_upright_words(run: &BandRun, text: &str) -> bool {
    run.cols.1 - run.cols.0 > run.rows.1 - run.rows.0 && text.chars().filter(|c| c.is_alphabetic()).count() >= 2
}

#[cfg(test)]
thread_local! {
    /// Body cells [`grow_tables_over_tagged_header_rows`] has read on this thread.
    static HEADER_CELLS_VISITED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// ~keep A producer that repeats a table's header rows on every page can tag them as untyped pagination, from
/// the title down to the column heads, so the rows below the top band are body text that is not a table row: the
/// `(line 1a)` and `And the number of allowances is:` cells of the IRS wage bracket tables. Each such span inside
/// the table's columns that stands within [`TABLE_ROW_GAP_HEIGHTS`] of its own height above the table, or above a
/// span already taken, grows `grown_rows` upward, so a title stacked on those rows is judged against their top.
/// Untagged text never grows a table, so prose above a table does not carry a running head down to it.
fn grow_tables_over_tagged_header_rows(tables: &mut [TableExtent], mut body: Vec<BandRun>, column_slack: f32) {
    body.retain(|cell| {
        [cell.cols.0, cell.cols.1, cell.rows.0, cell.rows.1]
            .iter()
            .all(|v| v.is_finite())
    });
    body.sort_by(|a, b| a.rows.0.total_cmp(&b.rows.0));
    let reaches = ReachTree::new(&body);
    for table in tables {
        let mut next = body.partition_point(|cell| cell.rows.0 < table.rows.0);
        while let Some(index) = reaches.next_reaching(&body, next, table.grown_rows.1) {
            let cell = &body[index];
            next = index + 1;
            #[cfg(test)]
            HEADER_CELLS_VISITED.set(HEADER_CELLS_VISITED.get() + 1);
            let inside_columns =
                cell.cols.0 >= table.cols.0 - column_slack && cell.cols.1 <= table.cols.1 + column_slack;
            if inside_columns {
                table.grown_rows.1 = table.grown_rows.1.max(cell.rows.1);
            }
        }
    }
}

/// A max-tree over the reaches of cells sorted by their lower row, so that a walk in row order steps over every cell
/// too short to reach down to a table's top, however tall any other cell is.
struct ReachTree {
    leaves: usize,
    furthest: Vec<f32>,
}

impl ReachTree {
    fn new(cells: &[BandRun]) -> Self {
        let leaves = cells.len().next_power_of_two();
        let mut furthest = vec![f32::NEG_INFINITY; 2 * leaves];
        for (leaf, cell) in furthest[leaves..].iter_mut().zip(cells) {
            *leaf = (cell.rows.1 - cell.rows.0) * TABLE_ROW_GAP_HEIGHTS;
        }
        for node in (1..leaves).rev() {
            furthest[node] = furthest[2 * node].max(furthest[2 * node + 1]);
        }
        Self { leaves, furthest }
    }

    /// The first of `cells`, from index `from` on, whose lower row is within its own reach above `top`.
    fn next_reaching(&self, cells: &[BandRun], from: usize, top: f32) -> Option<usize> {
        self.search(cells, (1, 0, self.leaves), from, top)
    }

    fn search(&self, cells: &[BandRun], node: (usize, usize, usize), from: usize, top: f32) -> Option<usize> {
        let (node, first, width) = node;
        if first + width <= from {
            return None;
        }
        // The cells are in row order, so the first one of the node still to read is its lowest. ~keep
        if cells.get(first.max(from))?.rows.0 > top + self.furthest[node] {
            return None;
        }
        if width == 1 {
            return Some(first);
        }
        let half = width / 2;
        self.search(cells, (2 * node, first, half), from, top)
            .or_else(|| self.search(cells, (2 * node + 1, first + half, half), from, top))
    }
}

/// A span carrying a tag typed by its place, with its display extent.
#[derive(Clone, Copy)]
struct BandRun {
    index: usize,
    cols: (f32, f32),
    rows: (f32, f32),
}

/// A layout run whose whole text is a number.
#[derive(Clone, Copy)]
struct LineNumber {
    run: BandRun,
    value: u16,
}

impl LineNumber {
    /// ~keep A producer that tags the line numbers of a transcript as layout numbers the whole page, so the first and
    /// the last number can stand in a margin band. In a column of line numbers the value of a number gives its row:
    /// `row = start - pitch * value`. The [`LINE_NUMBER_VOTERS`] numbers of `body` nearest to this one at its left or
    /// its right edge give that line, and more than half of them, [`LINE_NUMBER_COLUMN_LINES`] at least, must stand on
    /// it. This number gives no part of the line, because its own error would move the line towards it. A list or
    /// notes under the layout tag have words beside more than half of their numbers, and are no such column.
    fn joins_column(&self, body: &[LineNumber], words: &[BandRun]) -> bool {
        let row = |number: &LineNumber| number.run.rows.0;
        let distance = |number: &LineNumber| (row(number) - row(self)).abs();
        let median = |mut values: Vec<f32>| {
            values.sort_by(f32::total_cmp);
            values.get(values.len() / 2).copied()
        };
        let joins_at = |edge: fn(&BandRun) -> f32| {
            let mut near: Vec<LineNumber> = body
                .iter()
                .filter(|other| (edge(&other.run) - edge(&self.run)).abs() <= LINE_NUMBER_COLUMN_SLACK_PTS)
                .copied()
                .collect();
            near.sort_by(|a, b| distance(a).total_cmp(&distance(b)));
            near.truncate(LINE_NUMBER_VOTERS);
            let pitches = near.iter().enumerate().flat_map(|(index, a)| {
                near[index + 1..]
                    .iter()
                    .filter(move |b| a.value != b.value)
                    .map(move |b| (row(a) - row(b)) / (f32::from(b.value) - f32::from(a.value)))
            });
            let pitch = median(pitches.collect())?;
            let start_of = |number: &LineNumber| row(number) + pitch * f32::from(number.value);
            let start = median(near.iter().map(start_of).collect())?;
            // Numbers that grow up the page have a pitch below 0, and nothing is on their line.
            let on_line = |number: &LineNumber| (start_of(number) - start).abs() <= pitch / 4.0;
            let voters = near.len();
            near.retain(on_line);
            let with_words = near.iter().filter(|number| number.has_beside(words)).count();
            Some(
                near.len() >= LINE_NUMBER_COLUMN_LINES
                    && 2 * near.len() > voters
                    && 2 * with_words <= near.len()
                    && on_line(self),
            )
        };
        joins_at(|run| run.cols.0) == Some(true) || joins_at(|run| run.cols.1) == Some(true)
    }

    /// True when the rows of a run of `words` overlap those of the number by a third of the smaller height, so the
    /// raised mark of a note has its words beside it.
    fn has_beside(&self, words: &[BandRun]) -> bool {
        let (low, high) = self.run.rows;
        words.iter().any(|word| {
            let overlap = high.min(word.rows.1) - low.max(word.rows.0);
            overlap >= (high - low).min(word.rows.1 - word.rows.0) / 3.0
        })
    }
}

/// A line is kept or dropped whole: a header chopped into word runs must not lose some of its words. A line of
/// band runs that a table reaches becomes body text. Lines are judged from the table upward, and a released line
/// joins the rows that a caption set across the table's full width is judged against, so a table's title above
/// the header it owns is kept without a running head standing as far from the same header being kept too. A
/// title is set a little wider than the table's grid, or centred on it, by up to a line height of the page's own
/// text (`column_slack`).
fn release_table_lines(
    spans: &mut [xberg_native_pdf::layout::TextSpan],
    mut pending: Vec<BandRun>,
    mut tables: Vec<TableExtent>,
    column_slack: f32,
) {
    pending.sort_by(|a, b| b.rows.0.total_cmp(&a.rows.0));
    let mut lines: Vec<&[BandRun]> = Vec::new();
    let mut start = 0;
    while start < pending.len() {
        let anchor = pending[start].rows.0;
        let end = pending[start..]
            .iter()
            .position(|run| (anchor - run.rows.0).abs() > PROSE_LINE_Y_TOLERANCE_PTS)
            .map_or(pending.len(), |offset| start + offset);
        lines.push(&pending[start..end]);
        start = end;
    }
    for line in lines.into_iter().rev() {
        let cols = line.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |acc, run| {
            (acc.0.min(run.cols.0), acc.1.max(run.cols.1))
        });
        let rows = line.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |acc, run| {
            (acc.0.min(run.rows.0), acc.1.max(run.rows.1))
        });
        if let Some(table) = tables.iter_mut().find(|table| table.reaches(cols, rows, column_slack)) {
            table.grown_rows = (table.grown_rows.0.min(rows.0), table.grown_rows.1.max(rows.1));
            for run in line {
                spans[run.index].artifact_type = None;
            }
        }
    }
}

/// The median height of the page's inked lines of text in the display, or `0.0` when it has none.
fn median_line_height(
    spans: &[xberg_native_pdf::layout::TextSpan],
    display_rows: fn(&xberg_native_pdf::geometry::Rect) -> (f32, f32),
) -> f32 {
    let mut heights: Vec<f32> = spans
        .iter()
        .filter(|span| !span.text.trim().is_empty())
        .map(|span| {
            let rows = display_rows(&span.page_bbox());
            rows.1 - rows.0
        })
        .filter(|height| height.is_finite() && *height > 0.0)
        .collect();
    heights.sort_by(f32::total_cmp);
    heights.get(heights.len() / 2).copied().unwrap_or(0.0)
}

/// The display box of a table inferred from the page's spans: its columns and its rows, `high` being the top.
struct TableExtent {
    cols: (f32, f32),
    rows: (f32, f32),
    /// `rows` and the lines released above or below it, which a caption across the whole table reaches.
    grown_rows: (f32, f32),
}

impl TableExtent {
    /// True when a run over `cols` and `rows` lies within the table's columns, give or take `column_slack`, inside
    /// the box or within [`TABLE_ROW_GAP_HEIGHTS`] of its own height of an edge: the spanning header or caption a
    /// table owns. A caption set across the table, or centred on it, is also judged against `grown_rows`; a
    /// running head set flush with one edge of the table is not.
    fn reaches(&self, cols: (f32, f32), rows: (f32, f32), column_slack: f32) -> bool {
        let reach = (rows.1 - rows.0) * TABLE_ROW_GAP_HEIGHTS;
        let within = |extent: (f32, f32)| rows.0 <= extent.1 + reach && rows.1 >= extent.0 - reach;
        let inside_columns = cols.0 >= self.cols.0 - column_slack && cols.1 <= self.cols.1 + column_slack;
        let across_table = cols.0 <= self.cols.0 + column_slack && cols.1 >= self.cols.1 - column_slack;
        let centred = ((cols.0 + cols.1) - (self.cols.0 + self.cols.1)).abs() / 2.0 <= column_slack;
        inside_columns && (within(self.rows) || (across_table || centred) && within(self.grown_rows))
    }
}

struct Cell {
    cols: (f32, f32),
    rows: (f32, f32),
}

/// The spans with text and a finite extent as cells of the display, grouped into lines from the top down and
/// ordered left to right within a line.
fn display_lines(
    spans: &[xberg_native_pdf::layout::TextSpan],
    display_cols: fn(&xberg_native_pdf::geometry::Rect) -> (f32, f32),
    display_rows: fn(&xberg_native_pdf::geometry::Rect) -> (f32, f32),
) -> Vec<Vec<Cell>> {
    let mut cells: Vec<Cell> = spans
        .iter()
        .filter(|span| !span.text.trim().is_empty())
        .map(|span| {
            let bbox = span.page_bbox();
            Cell {
                cols: display_cols(&bbox),
                rows: display_rows(&bbox),
            }
        })
        .filter(|cell| {
            [cell.cols.0, cell.cols.1, cell.rows.0, cell.rows.1]
                .iter()
                .all(|v| v.is_finite())
        })
        .collect();
    cells.sort_by(|a, b| {
        b.rows
            .0
            .total_cmp(&a.rows.0)
            .then_with(|| a.cols.0.total_cmp(&b.cols.0))
    });

    let mut lines: Vec<Vec<Cell>> = Vec::new();
    let mut anchor = f32::NAN;
    for cell in cells {
        if lines.is_empty() || (anchor - cell.rows.0).abs() > PROSE_LINE_Y_TOLERANCE_PTS {
            anchor = cell.rows.0;
            lines.push(Vec::new());
        }
        lines.last_mut().expect("just pushed above").push(cell);
    }
    lines
}

/// ~keep The boxes of the tables on the page, found from the spans alone because the table passes run later. A
/// row is three or more spans with two or more column gaps between them; [`MIN_TABLE_ROWS`] such rows in a
/// run, each within [`TABLE_ROW_GAP_HEIGHTS`] of its height of the one above, make a table. Spans are compared
/// in the display frame, so a turned page reads its rows along the displayed vertical axis.
fn table_extents(
    spans: &[xberg_native_pdf::layout::TextSpan],
    display_cols: fn(&xberg_native_pdf::geometry::Rect) -> (f32, f32),
    display_rows: fn(&xberg_native_pdf::geometry::Rect) -> (f32, f32),
) -> Vec<TableExtent> {
    let mut lines = display_lines(spans, display_cols, display_rows);

    let mut tables = Vec::new();
    let mut run: Vec<TableExtent> = Vec::new();
    let mut close = |run: &mut Vec<TableExtent>| {
        if run.len() >= MIN_TABLE_ROWS {
            let rows = run.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |acc, row| {
                (acc.0.min(row.rows.0), acc.1.max(row.rows.1))
            });
            tables.push(TableExtent {
                cols: run.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |acc, row| {
                    (acc.0.min(row.cols.0), acc.1.max(row.cols.1))
                }),
                rows,
                grown_rows: rows,
            });
        }
        run.clear();
    };
    for line in &mut lines {
        line.sort_by(|a, b| a.cols.0.total_cmp(&b.cols.0));
        let gaps = line
            .windows(2)
            .filter(|pair| pair[1].cols.0 - pair[0].cols.1 >= MIN_COLUMN_GUTTER_PTS)
            .count();
        if line.len() < MIN_TABLE_ROW_SPANS || gaps < MIN_TABLE_ROW_SPANS - 1 {
            close(&mut run);
            continue;
        }
        let line_rows = (
            line.iter().map(|c| c.rows.0).fold(f32::INFINITY, f32::min),
            line.iter().map(|c| c.rows.1).fold(f32::NEG_INFINITY, f32::max),
        );
        let row = TableExtent {
            cols: (
                line[0].cols.0,
                line.iter().map(|c| c.cols.1).fold(f32::NEG_INFINITY, f32::max),
            ),
            rows: line_rows,
            grown_rows: line_rows,
        };
        let continues = run.last().is_some_and(|above| {
            let height = (row.rows.1 - row.rows.0).max(above.rows.1 - above.rows.0);
            above.rows.0 - row.rows.1 <= height * TABLE_ROW_GAP_HEIGHTS
        });
        if !continues {
            close(&mut run);
        }
        run.push(row);
    }
    close(&mut run);
    tables
}

/// ~keep The tag that replaces a tag typed by its place (untyped pagination or layout) on the display rows
/// `low..high`: a header in the top band, a page number in the bottom band, none outside both. A run with no finite
/// extent has no position, so it takes the untyped pagination tag, which `ArtifactRetention` drops in every mode.
fn untyped_tag_at_rows(
    low: f32,
    high: f32,
    frame: crate::pdf::structure::pipeline::PageBandFrame,
) -> Option<xberg_native_pdf::extractors::text::ArtifactType> {
    use crate::pdf::structure::pipeline::margin_band_of_extent;
    use xberg_native_pdf::extractors::text::{ArtifactType, PaginationSubtype};

    if !(low.is_finite() && high.is_finite()) {
        return Some(ArtifactType::Pagination(PaginationSubtype::Other));
    }
    match margin_band_of_extent(low, high, frame) {
        Some(true) => Some(ArtifactType::Pagination(PaginationSubtype::Header)),
        Some(false) => Some(ArtifactType::Pagination(PaginationSubtype::PageNumber)),
        None => None,
    }
}

/// The segments of spans that a read of the page did not give, projected as that read projects its
/// own spans. No tag drops a span here: the caller already chose these spans by what the page shows.
pub(super) fn project_added_spans(mut spans: Vec<xberg_native_pdf::layout::TextSpan>) -> Vec<SegmentData> {
    for span in &mut spans {
        span.artifact_type = None;
    }
    let spans = rejoin_inline_scripts_inner(spans, ScriptGeometry::Flatten);
    project_final_spans(
        spans,
        &HashMap::new(),
        ArtifactRetention {
            headers: true,
            footers: true,
            watermarks: true,
        },
        ScriptGeometry::Flatten,
    )
}

fn project_final_spans(
    spans: Vec<xberg_native_pdf::layout::TextSpan>,
    mcid_roles: &HashMap<u32, Option<u8>>,
    artifacts: ArtifactRetention,
    script_geometry: ScriptGeometry,
) -> Vec<SegmentData> {
    let segments: Vec<SegmentData> = spans
        .into_iter()
        .filter(|span| {
            if span
                .artifact_type
                .as_ref()
                .is_some_and(|artifact| !artifacts.keeps(artifact))
            {
                return false;
            }
            !span.text.trim().is_empty()
        })
        .map(|span| project_final_span(span, mcid_roles, script_geometry))
        .collect();
    let segments = if artifacts.watermarks {
        segments
    } else {
        without_oblique_watermarks(segments)
    };

    dedupe_redrawn_segments(segments)
}

/// Least ratio of an oblique segment's font size to the page's median upright font size for it to
/// read as a watermark. A diagonal column label is set in the body size.
const WATERMARK_MIN_FONT_RATIO: f32 = 1.5;

/// The page's segments without its untagged watermark: oblique text
/// ([`SegmentData::is_oblique`]) set at least [`WATERMARK_MIN_FONT_RATIO`] times the size of the
/// upright text beside it. A diagonal `SYNTHETIC - NOT A REAL BANK STATEMENT` drawn over every
/// page of a statement carries no `/Artifact` tag, and was read as a heading on each page. A page
/// whose oblique text, of any size, outweighs its upright text, counted in characters, keeps
/// everything: its oblique text is the page (a rotated body and its larger title), and the upright
/// text beside it is furniture such as a folio. A segment the structure tree gave a role keeps
/// it: a tagged diagonal heading is no watermark. ~keep
pub(crate) fn without_oblique_watermarks(segments: Vec<SegmentData>) -> Vec<SegmentData> {
    let mut upright_sizes: Vec<f32> = segments
        .iter()
        .filter(|segment| !segment.is_oblique() && segment.font_size > 0.0)
        .map(|segment| segment.font_size)
        .collect();
    if upright_sizes.is_empty() || !segments.iter().any(SegmentData::is_oblique) {
        return segments;
    }
    upright_sizes.sort_by(f32::total_cmp);
    let body_size = upright_sizes[upright_sizes.len() / 2];
    let is_watermark = |segment: &SegmentData| {
        segment.assigned_role.is_none()
            && segment.is_oblique()
            && segment.font_size >= body_size * WATERMARK_MIN_FONT_RATIO
    };
    let chars = |segment: &SegmentData| segment.text.chars().filter(|c| !c.is_whitespace()).count();
    let oblique_chars: usize = segments.iter().filter(|segment| segment.is_oblique()).map(chars).sum();
    let upright_chars: usize = segments.iter().filter(|segment| !segment.is_oblique()).map(chars).sum();
    if oblique_chars >= upright_chars {
        return segments;
    }
    segments.into_iter().filter(|segment| !is_watermark(segment)).collect()
}

pub(super) fn project_flat_painted_span(span: &xberg_native_pdf::layout::TextSpan) -> SegmentData {
    project_final_span(span.clone(), &HashMap::new(), ScriptGeometry::Flatten)
}

fn project_final_span(
    span: xberg_native_pdf::layout::TextSpan,
    mcid_roles: &HashMap<u32, Option<u8>>,
    script_geometry: ScriptGeometry,
) -> SegmentData {
    let is_bold = span.font_weight == xberg_native_pdf::layout::text_block::FontWeight::Bold;
    let bbox = &span.bbox;

    let pdf_baseline_y = if span.wmode != 0 {
        // A vertical-writing span's box starts at the lower end of its column; its reading
        // baseline/start is the top of that box, independent of the column's length. ~keep
        span.reading_order_y()
    } else if script_geometry == ScriptGeometry::Preserve {
        bbox.y + span.text_rise * span.font_size
    } else {
        bbox.y
    };
    // A vertical-writing span's bbox.height is the advance length of the whole column, not a
    // line height: keeping it beside the top-based y would extend the segment box a second
    // column length upward and distort paragraph gaps and table bounds. ~keep
    let segment_height = if span.wmode != 0 {
        span.reading_order_height()
    } else {
        bbox.height
    };

    let assigned_role = span.mcid.and_then(|mcid| mcid_roles.get(&mcid).copied()).flatten();
    let ink = span.ink_x_range();
    let leading_word = leading_word_advance(&span);
    let style = span.style.clone();

    let mut segment = SegmentData {
        vertical_writing: span.wmode != 0,
        text: span.text,
        inferred_space_offsets: span.inferred_space_offsets,
        x: bbox.x,
        y: pdf_baseline_y,
        width: bbox.width,
        height: segment_height,
        font_size: span.font_size,
        is_bold,
        is_italic: span.is_italic,
        is_monospace: span.is_monospace,
        baseline_y: pdf_baseline_y,
        rotation_degrees: span.rotation_degrees,
        assigned_role,
        ocr_heading_spans: None,
        heading_text: None,
        ink_extent: None,
        text_style: style,
    };
    segment.set_ink_x_range(ink);
    segment.set_leading_word(leading_word);
    segment
}

/// The advance of the span's first word and of the space after it, summed from the glyph advances.
/// `None` when the span has no glyph advances or holds no space after its first word.
fn leading_word_advance(span: &xberg_native_pdf::layout::TextSpan) -> Option<(f32, f32)> {
    let chars: Vec<char> = span.text.chars().collect();
    let advances: Vec<f32> = if !chars.is_empty() && span.char_x_offsets.len() == chars.len() {
        let mut steps: Vec<f32> = span.char_x_offsets.windows(2).map(|pair| pair[1] - pair[0]).collect();
        steps.push(f32::NAN);
        steps
    } else if !chars.is_empty() && span.char_widths.len() == chars.len() {
        span.char_widths.clone()
    } else {
        return None;
    };
    let start = chars.iter().position(|c| !c.is_whitespace())?;
    let end = start + chars[start..].iter().position(|c| c.is_whitespace())?;
    let word: f32 = advances[start..end].iter().sum();
    let space = advances[end];
    (word.is_finite() && space.is_finite()).then_some((word, space))
}

/// Reorder `spans` by the structure tree when the page holds RTL text and the tree supplies
/// the order. Returns whether the structure-tree order was applied.
fn apply_rtl_structure_order(
    doc: &NativeDocument,
    page_index: usize,
    spans: &mut Vec<xberg_native_pdf::layout::TextSpan>,
) -> bool {
    let has_rtl = spans.iter().any(|span| {
        span.text
            .chars()
            .any(|character| xberg_native_pdf::text::is_rtl_text(character as u32))
    });
    if !has_rtl {
        return false;
    }
    match xberg_native_pdf::pipeline::order_page_spans(&doc.doc, page_index, spans.clone()) {
        Ok(ordered)
            if ordered.iter().any(|span| {
                span.order_info.source == xberg_native_pdf::pipeline::ordered_span::ReadingOrderSource::StructureTree
            }) =>
        {
            *spans = ordered.into_iter().map(|span| span.span).collect();
            preserve_rtl_structure_boundaries(spans);
            true
        }
        Ok(_) => false,
        Err(error) => {
            tracing::debug!(
                page = page_index,
                "RTL structure reading order failed for hierarchy: {error}"
            );
            false
        }
    }
}

fn preserve_rtl_structure_boundaries(spans: &mut [xberg_native_pdf::layout::TextSpan]) {
    for index in 1..spans.len() {
        let (previous, current) = spans.split_at_mut(index);
        let previous = &mut previous[index - 1];
        let current = &current[0];
        if current.text.chars().all(char::is_whitespace) {
            if !previous.text.ends_with(char::is_whitespace) {
                let chars = previous.text.chars().count();
                previous.text.push(' ');
                grow_style(previous, chars, 1);
            }
            continue;
        }
        if !has_same_rotation(previous, current)
            || previous.text.chars().last().is_some_and(char::is_whitespace)
            || current.text.chars().next().is_some_and(char::is_whitespace)
            || !previous
                .text
                .chars()
                .chain(current.text.chars())
                .any(|character| xberg_native_pdf::text::is_rtl_text(character as u32))
        {
            continue;
        }
        let (previous_cross, _) = upright_cross_extent(previous);
        let (current_cross, _) = upright_cross_extent(current);
        let effective_height = previous
            .bbox
            .height
            .max(current.bbox.height)
            .max(current.font_size * 0.5);
        if (previous_cross - current_cross).abs() >= effective_height * 0.5 {
            continue;
        }
        let (previous_start, _) = upright_advance_extent(previous);
        let (_, current_end) = upright_advance_extent(current);
        if previous_start - current_end > current.font_size * 0.15 {
            let chars = previous.text.chars().count();
            previous.text.push(' ');
            grow_style(previous, chars, 1);
        }
    }
}

/// Minimum positional tolerance (pt) for treating two identical-text spans as
/// one re-drawn glyph run (covers sub-point faux-bold offsets even on tiny text).
const REDRAWN_MIN_TOLERANCE_PTS: f32 = 1.0;

/// How many previously kept segments to compare against. Re-drawn duplicates are
/// emitted adjacently (same show-text operation repeated), so a short window is
/// sufficient and keeps the pass linear.
const REDRAWN_LOOKBACK: usize = 8;

/// Collapse re-drawn text spans: identical text at overlapping positions.
///
/// PDFs simulate bold by drawing the same run twice with a small offset, and some
/// generators re-draw runs with different font attributes overlaid. Keeping both
/// copies duplicates output text and fuses lines so heading classification fails
/// (issue-1114 fixture). The tolerance is relative to the span's own extent —
/// duplicates must substantially overlap — so identical short strings in adjacent
/// table cells or rows are never collapsed. The kept segment absorbs the
/// bold/italic signal of its duplicates because a double-draw is precisely a
/// boldness cue.
fn dedupe_redrawn_segments(segments: Vec<SegmentData>) -> Vec<SegmentData> {
    let mut kept: Vec<SegmentData> = Vec::with_capacity(segments.len());
    for seg in segments {
        let window_start = kept.len().saturating_sub(REDRAWN_LOOKBACK);
        if let Some(prev) = kept[window_start..].iter_mut().find(|prev| {
            let dx_tol = (prev.width.min(seg.width) * 0.5).max(REDRAWN_MIN_TOLERANCE_PTS);
            let dy_tol = (prev.height.min(seg.height) * 0.5).max(REDRAWN_MIN_TOLERANCE_PTS);
            if !prev.has_same_rotation(&seg) || prev.text != seg.text {
                return false;
            }
            // ~keep width/height are measured along the text's own axes, so the offsets must be taken in that frame too
            let (prev_advance, prev_cross) = prev.upright_origin();
            let (seg_advance, seg_cross) = seg.upright_origin();
            (prev_advance - seg_advance).abs() <= dx_tol && (prev_cross - seg_cross).abs() <= dy_tol
        }) {
            prev.is_bold |= seg.is_bold;
            prev.is_italic |= seg.is_italic;
            if seg.font_size > prev.font_size {
                prev.font_size = seg.font_size;
            }
            continue;
        }
        kept.push(seg);
    }
    kept
}

/// Try to extract segments using the PDF structure tree for heading detection.
///
/// Checks `MarkInfo` to see if the structure tree is reliable (marked && !suspects),
/// then traverses the tree to build MCID → heading-level mappings per page.
/// Spans are then extracted normally but annotated with `assigned_role` from the tree.
///
/// Returns `(segments, used_structure_tree)`. When `used_structure_tree` is true,
/// the caller should skip font-size clustering and use the pre-assigned roles.
fn extract_segments_with_structure_tree(
    doc: &NativeDocument,
    artifacts: ArtifactRetention,
    script_geometry: ScriptGeometry,
    skip_page: &(impl Fn(usize) -> bool + Sync),
    cancel: Option<&CancellationToken>,
) -> Result<(Vec<Vec<SegmentData>>, bool)> {
    let Some(page_roles) = structure_tree_page_roles(doc)? else {
        return Ok((Vec::new(), false));
    };
    let pages = read_pages(page_roles.len(), cancel, |page_idx| {
        if skip_page(page_idx) {
            return Ok(Vec::new());
        }
        extract_segments_from_page_inner(doc, page_idx, &page_roles[page_idx], artifacts, script_geometry)
    })?;
    log_structure_tree_roles(&pages, |segments| {
        segments
            .iter()
            .filter(|segment| segment.assigned_role.is_some())
            .count()
    });
    Ok((pages, true))
}

/// `read` of every page in `0..count`, in index order, run across the thread budget.
///
/// A page read here only reads the document: its caches sit behind locks and answer as an
/// uncached read would, and its recovery counts are sums. Each read uses the calling thread's
/// reading-order memo, also a cache. So the pages equal those of a page-by-page loop, and the
/// first failed page by index fails the whole read, as it would have stopped that loop.
///
/// `cancel` is asked before each page: a cancelled token fails the read, and a page reached after
/// the time limit asked for a stop records that the pass was cut and is returned as `T::default()`.
pub(super) fn read_pages<T: Send + Default>(
    count: usize,
    cancel: Option<&CancellationToken>,
    read: impl Fn(usize) -> Result<T> + Sync + Send,
) -> Result<Vec<T>> {
    let _page_loop = cancel.map(CancellationToken::enter_page_loop);
    let read = |page: usize| {
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err(crate::pdf::error::PdfError::Cancelled);
        }
        if let Some(token) = cancel.filter(|token| token.stop_requested()) {
            token.note_page_pass_cut();
            return Ok(T::default());
        }
        read(page)
    };
    // rayon's work-stealing pool needs OS threads; wasm32 has none. ~keep
    #[cfg(not(target_arch = "wasm32"))]
    {
        use crate::core::config::concurrency::ForkSafeCollect as _;
        use rayon::prelude::*;
        let memo = reading_order_memo::ReadingOrderMemoShare::of_current_thread();
        // Each page runs under the caller's subscriber and span, which rayon workers do not
        // inherit; the page span below is then a child of the caller's stage span. ~keep
        let context = crate::core::worker_context::WorkerContext::capture();
        let pages: Vec<Result<T>> = (0..count)
            .into_par_iter()
            .map(|page| {
                context.run(|| {
                    let _memo = memo.enter();
                    let _span =
                        tracing::trace_span!(target: "xberg::pdf", "xberg.pdf.page_read", page_index = page).entered();
                    read(page)
                })
            })
            .fork_safe_collect();
        pages.into_iter().collect()
    }
    #[cfg(target_arch = "wasm32")]
    {
        (0..count)
            .map(|page| {
                let _span =
                    tracing::trace_span!(target: "xberg::pdf", "xberg.pdf.page_read", page_index = page).entered();
                read(page)
            })
            .collect()
    }
}

/// One map per page from a marked-content ID to its heading level (`None`: not a heading).
type PageHeadingRoles = Vec<HashMap<u32, Option<u8>>>;

/// Each page's MCID heading roles from a reliable structure tree, or `None` when the document
/// has no structure tree its headings can be read from.
pub(super) fn structure_tree_page_roles(doc: &NativeDocument) -> Result<Option<PageHeadingRoles>> {
    let _span = tracing::debug_span!(target: "xberg::pdf", "xberg.pdf.structure_tree_roles").entered();
    let Some(all_page_content) = reliable_heading_content(doc) else {
        return Ok(None);
    };

    let page_count = doc.doc.page_count().map_err(|e| {
        crate::pdf::error::PdfError::TextExtractionFailed(format!("xberg_native_pdf: failed to get page count: {e}"))
    })?;

    Ok(Some(
        (0..page_count)
            .map(|page_idx| {
                all_page_content
                    .get(&(page_idx as u32))
                    .map(|contents| {
                        contents
                            .iter()
                            .filter_map(|c| c.mcid.map(|mcid| (mcid, c.parsed_type.heading_level())))
                            .collect()
                    })
                    .unwrap_or_default()
            })
            .collect(),
    ))
}

pub(super) fn log_structure_tree_roles<T>(pages: &[T], count_roles: impl Fn(&T) -> usize) {
    let total_role_assigned: usize = pages.iter().map(count_roles).sum();
    tracing::debug!(
        page_count = pages.len(),
        total_role_assigned,
        "xberg_native_pdf: structure tree heading detection complete"
    );
}

fn reliable_heading_content(
    doc: &NativeDocument,
) -> Option<Arc<HashMap<u32, Vec<xberg_native_pdf::structure::OrderedContent>>>> {
    let mark_info = match doc.doc.mark_info() {
        Ok(mi) => mi,
        Err(e) => {
            tracing::debug!("xberg_native_pdf: mark_info() failed, skipping structure tree: {e}");
            return None;
        }
    };

    if !mark_info.is_structure_reliable() {
        tracing::debug!(
            marked = mark_info.marked,
            suspects = mark_info.suspects,
            "xberg_native_pdf: structure tree not reliable, falling back to font-size clustering"
        );
        return None;
    }

    // Shares the document's cached parse and traversal with text extraction. ~keep
    let Some(all_page_content) = doc.doc.structure_page_content() else {
        tracing::debug!("xberg_native_pdf: no parseable structure tree despite marked=true");
        return None;
    };

    let heading_count: usize = all_page_content
        .values()
        .flatten()
        .filter(|c| c.parsed_type.heading_level().is_some())
        .count();

    if heading_count < 3 {
        tracing::debug!(
            heading_count,
            "xberg_native_pdf: structure tree has too few heading elements (< 3), falling back to font-size clustering"
        );
        return None;
    }

    Some(all_page_content)
}

#[derive(Debug, Default)]
pub(super) struct TablePageSegments {
    pub(super) segments: Vec<SegmentData>,
    pub(super) source_order: Option<super::table::repeated_numeric_halves::CapturedSourceOrder>,
}

#[cfg(test)]
pub(crate) fn extract_all_segments(
    doc: &mut NativeDocument,
    artifacts: ArtifactRetention,
) -> Result<(Vec<Vec<SegmentData>>, bool)> {
    let (pages, used_tree) =
        extract_all_segments_inner(doc, artifacts, ScriptGeometry::Preserve, &|_: usize| false, None)?;
    Ok((pages.into_iter().map(|page| page.segments).collect(), used_tree))
}

/// Heuristic table cells carry their sub/superscripts as table-cell sentinels until table
/// reconstruction lifts them into `cell_annotations`.
/// Pages skipped by `skip_page` have empty slots. See [`read_pages`] for cancellation.
pub(super) fn extract_all_segments_for_tables(
    doc: &NativeDocument,
    artifacts: ArtifactRetention,
    skip_page: impl Fn(usize) -> bool + Sync,
    cancel: Option<&CancellationToken>,
) -> Result<(Vec<TablePageSegments>, bool)> {
    extract_all_segments_inner(doc, artifacts, ScriptGeometry::FlattenTableScripts, &skip_page, cancel)
}

fn extract_all_segments_inner(
    doc: &NativeDocument,
    artifacts: ArtifactRetention,
    script_geometry: ScriptGeometry,
    skip_page: &(impl Fn(usize) -> bool + Sync),
    cancel: Option<&CancellationToken>,
) -> Result<(Vec<TablePageSegments>, bool)> {
    let (tree_segments, used_tree) =
        extract_segments_with_structure_tree(doc, artifacts, script_geometry, skip_page, cancel)?;
    if used_tree && !tree_segments.is_empty() {
        let pages = tree_segments
            .into_iter()
            .map(|segments| TablePageSegments {
                segments,
                source_order: None,
            })
            .collect();
        return Ok((pages, true));
    }

    let page_count = doc.doc.page_count().map_err(|e| {
        crate::pdf::error::PdfError::TextExtractionFailed(format!("xberg_native_pdf: failed to get page count: {e}"))
    })?;

    let no_roles = HashMap::new();
    let all_pages = read_pages(page_count, cancel, |page_idx| {
        if skip_page(page_idx) {
            return Ok(TablePageSegments::default());
        }
        let mut source_order = None;
        let witnesses = NativeSpanWitnesses {
            table_source: (script_geometry == ScriptGeometry::FlattenTableScripts).then_some(&mut source_order),
            ..Default::default()
        };
        let spans = extract_final_spans_from_page_with_primes(doc, page_idx, script_geometry, witnesses, None)?;
        let segments = project_final_spans(spans, &no_roles, artifacts, script_geometry);
        Ok(TablePageSegments { segments, source_order })
    })?;

    Ok((all_pages, false))
}

/// Extract `/Alt` (alternate description) text for `Figure` structure elements,
/// grouped by 0-based page index, in structure-tree document order (issue #62).
///
/// Tagged PDFs attach accessibility alt text to `Figure` structure elements via
/// the `/Alt` entry (ISO 32000-1:2008 §14.9.3), not to the image XObject itself.
/// Since the structure tree has no direct MCID/OBJR link back to a specific
/// `PdfImage` handle that callers can match on, this returns per-page alt-text
/// slots in tree order; callers pair the Nth `Figure` on a page with the Nth
/// image extracted from that page (both walk the page in document/paint order),
/// which holds for the common one-image-per-figure case.
///
/// Returns an empty map when the document has no `/StructTreeRoot`, no `/Pages`,
/// or either could not be read; this is not an error, most PDFs are untagged.
/// The flag is `true` when the walk stopped at [`MAX_FIGURE_WALK_ENTRIES`], so
/// later figures have no alt text.
///
/// # Implementation note
///
/// This walks the raw `/StructTreeRoot` dictionary directly via `xberg_native_pdf`'s
/// low-level `Object`/`ObjectRef` accessors rather than `PdfDocument::structure_tree()`.
/// The latter is built for reading-order/heading detection and deliberately skips
/// parsing `/A` and `/Alt` (xberg_native_pdf's `structure::parser` module never populates
/// `StructElem::alt_text`), so it cannot be used here.
pub(crate) fn extract_figure_alt_text_by_page(
    doc: &mut NativeDocument,
    page_count: usize,
    page_limited: bool,
) -> (HashMap<u32, Vec<Option<String>>>, bool) {
    let mut by_page: HashMap<u32, Vec<Option<String>>> = HashMap::new();

    let Ok(catalog) = doc.doc.catalog() else {
        return (by_page, false);
    };
    let Some(catalog_dict) = catalog.as_dict() else {
        return (by_page, false);
    };

    let visible = build_page_id_map(doc, catalog_dict, page_count);
    if visible.is_empty() {
        return (by_page, false);
    }

    let Some(struct_root_obj) = catalog_dict.get("StructTreeRoot") else {
        return (by_page, false);
    };
    let struct_root = resolve_pdf_object(doc, struct_root_obj);
    let Some(struct_root_dict) = struct_root.as_dict() else {
        return (by_page, false);
    };

    #[cfg(not(test))]
    let budget = MAX_FIGURE_WALK_ENTRIES;
    #[cfg(test)]
    let budget = FIGURE_WALK_BUDGET.get().unwrap_or(MAX_FIGURE_WALK_ENTRIES);
    let mut walk = FigureWalk::new(budget);
    if let Some(k_obj) = struct_root_dict.get("K") {
        let pages = FigurePages { visible, page_limited };
        walk_struct_kids(doc, k_obj, &pages, None, &mut by_page, &mut walk, 0);
    }

    (by_page, walk.truncated)
}

/// Depth cap for `/Pages` and `/StructTreeRoot` tree walks, guarding against
/// cyclic or pathologically deep object graphs in untrusted PDF input.
const MAX_PDF_OBJECT_TREE_DEPTH: usize = 128;

/// Cap on the `/K` entries one figure walk visits, well above what a tagged book holds.
const MAX_FIGURE_WALK_ENTRIES: usize = 1_000_000;

#[cfg(test)]
thread_local! {
    /// Replaces [`MAX_FIGURE_WALK_ENTRIES`] on this thread.
    pub(crate) static FIGURE_WALK_BUDGET: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// State of one figure walk. An indirect object is followed once, so a tree that lists an
/// element under several parents costs no more than the file holds.
struct FigureWalk {
    visited: std::collections::HashSet<xberg_native_pdf::object::ObjectRef>,
    remaining: usize,
    truncated: bool,
}

impl FigureWalk {
    fn new(budget: usize) -> Self {
        Self {
            visited: std::collections::HashSet::new(),
            remaining: budget,
            truncated: false,
        }
    }

    /// Whether `obj` is direct or a reference not followed before.
    fn first_visit(&mut self, obj: &xberg_native_pdf::object::Object) -> bool {
        obj.as_reference()
            .is_none_or(|reference| self.visited.insert(reference))
    }

    fn charge(&mut self) -> bool {
        match self.remaining.checked_sub(1) {
            Some(remaining) => {
                self.remaining = remaining;
                true
            }
            None => {
                self.truncated = true;
                false
            }
        }
    }
}

/// Resolve `obj` to its underlying value if it is an indirect reference,
/// otherwise clone it. Unresolvable references degrade to `Object::Null`.
fn resolve_pdf_object(
    doc: &NativeDocument,
    obj: &xberg_native_pdf::object::Object,
) -> xberg_native_pdf::object::Object {
    match obj.as_reference() {
        Some(object_ref) => doc
            .doc
            .load_object(object_ref)
            .unwrap_or(xberg_native_pdf::object::Object::Null),
        None => obj.clone(),
    }
}

/// Build a map from PDF object id to 0-based page index by walking the
/// `/Pages` tree from the document catalog, in the same left-to-right,
/// depth-first order `page_count()`/`get_page(idx)` use. Generation numbers
/// are ignored (a `/Pg` reference and the corresponding `/Pages` leaf always
/// share the same object id per ISO 32000-1:2008 §7.3.10).
fn build_page_id_map(
    doc: &NativeDocument,
    catalog_dict: &HashMap<String, xberg_native_pdf::object::Object>,
    page_count: usize,
) -> HashMap<xberg_native_pdf::object::ObjectRef, u32> {
    let mut map = HashMap::new();
    let Some(pages_obj) = catalog_dict.get("Pages") else {
        return map;
    };
    let Some(pages_ref) = pages_obj.as_reference() else {
        return map;
    };

    let mut index = 0u32;
    let mut visited = std::collections::HashSet::new();
    walk_pages_tree(doc, pages_ref, &mut map, &mut index, &mut visited, 0, page_count);
    map
}

fn walk_pages_tree(
    doc: &NativeDocument,
    node_ref: xberg_native_pdf::object::ObjectRef,
    map: &mut HashMap<xberg_native_pdf::object::ObjectRef, u32>,
    index: &mut u32,
    visited: &mut std::collections::HashSet<u32>,
    depth: usize,
    page_count: usize,
) {
    if depth > MAX_PDF_OBJECT_TREE_DEPTH || !visited.insert(node_ref.id) {
        return;
    }
    let Ok(node_obj) = doc.doc.load_object(node_ref) else {
        return;
    };
    let Some(node_dict) = node_obj.as_dict() else {
        return;
    };

    match node_dict.get("Kids").map(|kids_obj| resolve_pdf_object(doc, kids_obj)) {
        Some(xberg_native_pdf::object::Object::Array(kids)) => {
            for kid in &kids {
                if *index as usize >= page_count {
                    break;
                }
                if let Some(kid_ref) = kid.as_reference() {
                    walk_pages_tree(doc, kid_ref, map, index, visited, depth + 1, page_count);
                }
            }
        }
        _ => {
            // No /Kids (or an unresolvable one): this is a leaf page node.
            map.insert(node_ref, *index);
            *index += 1;
        }
    }
}

struct FigurePages {
    visible: HashMap<xberg_native_pdf::object::ObjectRef, u32>,
    page_limited: bool,
}

/// Walk a `/K` value of a structure element (or `StructTreeRoot`): a single
/// structure-element dict/reference, or an array mixing structure elements,
/// MCID integers, and marked-content-reference dicts. Only structure-element
/// entries (dicts carrying `/S`) are descended into.
fn walk_struct_kids(
    doc: &NativeDocument,
    k_obj: &xberg_native_pdf::object::Object,
    pages: &FigurePages,
    inherited_page: Option<u32>,
    by_page: &mut HashMap<u32, Vec<Option<String>>>,
    walk: &mut FigureWalk,
    depth: usize,
) {
    if depth > MAX_PDF_OBJECT_TREE_DEPTH || !walk.first_visit(k_obj) {
        return;
    }
    match resolve_pdf_object(doc, k_obj) {
        xberg_native_pdf::object::Object::Array(items) => {
            for item in &items {
                if !walk.charge() {
                    return;
                }
                walk_struct_elem(doc, item, pages, inherited_page, by_page, walk, depth + 1);
            }
        }
        resolved @ xberg_native_pdf::object::Object::Dictionary(_) if walk.charge() => {
            walk_struct_elem_resolved(doc, &resolved, pages, inherited_page, by_page, walk, depth + 1);
        }
        _ => {}
    }
}

fn walk_struct_elem(
    doc: &NativeDocument,
    elem_obj: &xberg_native_pdf::object::Object,
    pages: &FigurePages,
    inherited_page: Option<u32>,
    by_page: &mut HashMap<u32, Vec<Option<String>>>,
    walk: &mut FigureWalk,
    depth: usize,
) {
    if !walk.first_visit(elem_obj) {
        return;
    }
    let resolved = resolve_pdf_object(doc, elem_obj);
    walk_struct_elem_resolved(doc, &resolved, pages, inherited_page, by_page, walk, depth);
}

/// Core of the structure-element walk: records `/Alt` for `Figure` elements,
/// then recurses into `/K` with the page inherited down for descendants that
/// omit their own `/Pg` (ISO 32000-1:2008 §14.7.2, Table 323).
fn walk_struct_elem_resolved(
    doc: &NativeDocument,
    resolved: &xberg_native_pdf::object::Object,
    pages: &FigurePages,
    inherited_page: Option<u32>,
    by_page: &mut HashMap<u32, Vec<Option<String>>>,
    walk: &mut FigureWalk,
    depth: usize,
) {
    if depth > MAX_PDF_OBJECT_TREE_DEPTH {
        return;
    }
    let Some(dict) = resolved.as_dict() else {
        return;
    };
    // Marked-content references and OBJR dicts have no /S; only real
    // structure elements do (ISO 32000-1:2008 §14.7.2).
    let Some(struct_type) = dict.get("S").and_then(|s| s.as_name()) else {
        return;
    };

    let effective_page = match dict.get("Pg") {
        Some(page) => page
            .as_reference()
            .and_then(|page| pages.visible.get(&page).copied())
            .or_else(|| inherited_page.filter(|_| !pages.page_limited)),
        None => inherited_page,
    };

    if struct_type == "Figure"
        && let Some(page) = effective_page
    {
        let alt_text = dict
            .get("Alt")
            .and_then(|alt| alt.as_string())
            .and_then(super::metadata::decode_pdf_string);
        by_page.entry(page).or_default().push(alt_text);
    }

    if let Some(k_obj) = dict.get("K") {
        walk_struct_kids(doc, k_obj, pages, effective_page, by_page, walk, depth + 1);
    }
}

#[cfg(test)]
#[path = "hierarchy/tagged_header_rows_tests.rs"]
mod tagged_header_rows_tests;

#[cfg(test)]
#[path = "hierarchy/figure_walk_tests.rs"]
mod figure_walk_tests;

#[cfg(test)]
#[path = "inline_dot_row_tests.rs"]
mod inline_dot_row_tests;

#[cfg(test)]
mod tests {
    use xberg_native_pdf::document::ReadingOrder;
    use xberg_native_pdf::geometry::Rect;
    use xberg_native_pdf::layout::TextSpan;

    use super::{ArtifactRetention, NativeDocument, SegmentData};

    #[test]
    fn artifact_retention_maps_pagination_subtypes_to_content_filter_flags() {
        use xberg_native_pdf::extractors::text::{ArtifactType, PaginationSubtype};

        let header = ArtifactType::Pagination(PaginationSubtype::Header);
        let footer = ArtifactType::Pagination(PaginationSubtype::Footer);
        let page_number = ArtifactType::Pagination(PaginationSubtype::PageNumber);
        let watermark = ArtifactType::Pagination(PaginationSubtype::Watermark);
        let always_dropped = [
            ArtifactType::Pagination(PaginationSubtype::Other),
            ArtifactType::Layout,
            ArtifactType::Page,
            ArtifactType::Background,
        ];

        let none = ArtifactRetention::default();
        let all = ArtifactRetention {
            headers: true,
            footers: true,
            watermarks: true,
        };
        for artifact in [&header, &footer, &page_number, &watermark] {
            assert!(!none.keeps(artifact), "{artifact:?} must be dropped by default");
            assert!(all.keeps(artifact), "{artifact:?} must be kept when opted in");
        }
        for artifact in &always_dropped {
            assert!(!all.keeps(artifact), "{artifact:?} is never body text");
        }

        let headers_only = ArtifactRetention {
            headers: true,
            ..ArtifactRetention::default()
        };
        assert!(headers_only.keeps(&header));
        assert!(headers_only.keeps(&page_number));
        assert!(!headers_only.keeps(&footer));
        assert!(!headers_only.keeps(&watermark));

        let footers_only = ArtifactRetention {
            footers: true,
            ..ArtifactRetention::default()
        };
        assert!(footers_only.keeps(&footer));
        assert!(footers_only.keeps(&page_number));
        assert!(!footers_only.keeps(&header));
    }

    #[test]
    fn untyped_tag_takes_its_type_from_its_band_and_stays_untyped_without_a_position() {
        use super::untyped_tag_at_rows;
        use crate::pdf::structure::pipeline::PageBandFrame;
        use xberg_native_pdf::extractors::text::{ArtifactType, PaginationSubtype};

        let frame = PageBandFrame::new(800.0, 0.0);
        let unresolved = ArtifactType::Pagination(PaginationSubtype::Other);
        assert_eq!(
            untyped_tag_at_rows(740.0, 750.0, frame),
            Some(ArtifactType::Pagination(PaginationSubtype::Header))
        );
        assert_eq!(
            untyped_tag_at_rows(20.0, 30.0, frame),
            Some(ArtifactType::Pagination(PaginationSubtype::PageNumber))
        );
        assert_eq!(untyped_tag_at_rows(390.0, 400.0, frame), None);
        for (low, high) in [
            (f32::NAN, 30.0),
            (20.0, f32::NAN),
            (f32::NEG_INFINITY, 30.0),
            (20.0, f32::INFINITY),
        ] {
            assert_eq!(
                untyped_tag_at_rows(low, high, frame),
                Some(unresolved.clone()),
                "rows {low}..{high}"
            );
        }

        for (headers, footers) in [(false, false), (true, false), (false, true), (true, true)] {
            let retention = ArtifactRetention {
                headers,
                footers,
                watermarks: true,
            };
            assert!(
                !retention.keeps(&unresolved),
                "an unresolved tag is dropped with headers={headers} footers={footers}"
            );
        }
    }

    #[test]
    fn tagged_rtl_hierarchy_segments_follow_logical_structure_order() {
        for (fixture, anchors, spaced_fragments) in [
            (
                "pdf/rtl_hebrew_native.pdf",
                [
                    "דוח בדיקת חילוץ בעברית",
                    "מספר בקשה:",
                    "2026-104",
                    "OCR",
                    "שלבי הבדיקה",
                    "מצב",
                ],
                ["שלבי", "מצב"],
            ),
            (
                "pdf/rtl_arabic_native.pdf",
                ["تقرير", "رقم الطلب:", "2026-104", "OCR", "خطوات", "الحالة"],
                ["خطوات", "الحالة"],
            ),
        ] {
            let Some(bytes) = crate::utils::read_test_fixture(fixture) else {
                return;
            };
            let mut document = NativeDocument::open_bytes(&bytes).expect("RTL PDF fixture must parse");
            let segments = super::extract_segments_from_page(&mut document, 0, super::ArtifactRetention::default())
                .expect("RTL PDF fixture must extract");
            for fragment in spaced_fragments {
                let segment = segments
                    .iter()
                    .find(|segment| segment.text.trim() == fragment)
                    .unwrap_or_else(|| panic!("missing segment {fragment:?} in {fixture}"));
                assert!(
                    segment.text.ends_with(char::is_whitespace),
                    "missing RTL word boundary after {fragment:?} in {fixture}"
                );
            }
            let text = segments
                .iter()
                .map(|segment| segment.text.as_str())
                .collect::<Vec<_>>()
                .join(" ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let positions: Vec<_> = anchors
                .iter()
                .map(|anchor| {
                    text.find(anchor)
                        .unwrap_or_else(|| panic!("missing {anchor:?} in {text:?}"))
                })
                .collect();
            assert!(
                positions.windows(2).all(|pair| pair[0] < pair[1]),
                "wrong logical order for {fixture}: {text:?}"
            );
        }
    }

    fn text_span(text: &str, x: f32, y: f32, width: f32) -> TextSpan {
        TextSpan {
            text: text.to_string(),
            bbox: Rect::new(x, y, width, 11.0),
            ..TextSpan::default()
        }
    }

    #[test]
    fn rtl_structure_fragments_preserve_visual_word_boundaries() {
        let mut spans = vec![
            text_span("שלבי", 507.0, 552.0, 37.0),
            text_span("הבדיקה", 449.0, 552.0, 54.0),
            text_span("מחובר", 410.0, 552.0, 39.0),
        ];

        super::preserve_rtl_structure_boundaries(&mut spans);

        assert_eq!(spans[0].text, "שלבי ");
        assert_eq!(spans[1].text, "הבדיקה");
    }

    fn prose_columns() -> Vec<TextSpan> {
        let mut spans = Vec::new();
        for (index, text) in [
            "Left column has substantive prose",
            "Readers continue through this passage",
            "The final sentence completes support",
            "A fourth line strengthens the evidence",
            "The fifth line confirms a real column",
        ]
        .into_iter()
        .enumerate()
        {
            spans.push(text_span(text, 50.0, 700.0 - index as f32 * 18.0, 220.0));
        }
        for (index, text) in [
            "Right column also contains prose",
            "Its paragraph has balanced evidence",
            "Another sentence closes the column",
            "A fourth line continues on this side",
            "The fifth line completes the passage",
        ]
        .into_iter()
        .enumerate()
        {
            spans.push(text_span(text, 340.0, 700.0 - index as f32 * 18.0, 220.0));
        }
        spans
    }

    /// One span per word, each `Tm`+`TJ` of its own -- the shape a producer emits when it
    /// never merges runs on the same line. Words are spaced 6.6pt apart (an 11pt font's
    /// rough average advance) starting at `x`, on one line at `y`.
    fn text_span_words(text: &str, x: f32, y: f32) -> Vec<TextSpan> {
        const CHAR_ADVANCE_PTS: f32 = 6.6;
        const WORD_GAP_PTS: f32 = 6.6;
        let mut cursor = x;
        text.split_whitespace()
            .map(|word| {
                let width = word.len() as f32 * CHAR_ADVANCE_PTS;
                let span = text_span(word, cursor, y, width);
                cursor += width + WORD_GAP_PTS;
                span
            })
            .collect()
    }

    /// `prose_columns`, with every line's text split into one span per word. GH#1806:
    /// `side_support` used to test `prose_like` per SPAN with `span_count` hardcoded to 1,
    /// so a single word (never 3+ words, `MIN_PROSE_LINE_WORDS`) could never pass and this
    /// page counted zero prose lines on either side. ~keep
    fn per_word_prose_columns() -> Vec<TextSpan> {
        let mut spans = Vec::new();
        for (index, text) in [
            "Left column has substantive prose",
            "Readers continue through this passage",
            "The final sentence completes support",
            "A fourth line strengthens the evidence",
            "The fifth line confirms a real column",
        ]
        .into_iter()
        .enumerate()
        {
            spans.extend(text_span_words(text, 50.0, 700.0 - index as f32 * 18.0));
        }
        for (index, text) in [
            "Right column also contains prose",
            "Its paragraph has balanced evidence",
            "Another sentence closes the column",
            "A fourth line continues on this side",
            "The fifth line completes the passage",
        ]
        .into_iter()
        .enumerate()
        {
            spans.extend(text_span_words(text, 340.0, 700.0 - index as f32 * 18.0));
        }
        spans
    }

    #[test]
    fn per_word_producer_two_column_page_uses_column_aware_gh1806() {
        assert_eq!(
            super::select_reading_order(&per_word_prose_columns(), 612.0, 792.0),
            ReadingOrder::ColumnAware,
            "a page written one span per word must still be recognised as two-column prose"
        );
    }

    #[test]
    fn monospace_code_and_aligned_text_cells_do_not_admit_prose_columns() {
        for code in [false, true] {
            let mut spans = Vec::new();
            for row in 0..10 {
                for x in [49.0, 312.0] {
                    let text = if code {
                        "for item in items { process(item); }"
                    } else {
                        "Several words describing a table cell."
                    };
                    let stagger = if code && x > 300.0 { 53.0 } else { 0.0 };
                    let mut span = text_span(text, x, 700.0 - 12.0 * row as f32 - stagger, 220.0);
                    span.is_monospace = true;
                    spans.push(span);
                }
            }
            assert!(!super::has_monospace_prose_columns(&spans, 300.0, 483.0));
            assert_eq!(
                super::select_reading_order(&spans, 612.0, 792.0),
                ReadingOrder::TopToBottom
            );
        }
    }

    #[test]
    fn single_column_code_gutter_uses_top_to_bottom() {
        let mut spans = Vec::new();
        for index in 0..6 {
            spans.push(text_span(
                &(index + 1).to_string(),
                50.0,
                700.0 - index as f32 * 14.0,
                12.0,
            ));
            let mut code = text_span(
                "fn parse_value(input: &str) {",
                90.0,
                700.0 - index as f32 * 14.0,
                240.0,
            );
            code.is_monospace = true;
            spans.push(code);
        }
        assert_eq!(
            super::select_reading_order(&spans, 612.0, 792.0),
            ReadingOrder::TopToBottom
        );
    }

    #[test]
    fn hanging_indent_uses_top_to_bottom() {
        let mut spans = vec![text_span("Note", 50.0, 700.0, 70.0)];
        for (index, text) in [
            "Indented prose continues across this line",
            "More text belongs to the same paragraph",
            "The hanging block remains one column",
            "Its last sentence provides enough length",
        ]
        .into_iter()
        .enumerate()
        {
            spans.push(text_span(text, 320.0, 700.0 - index as f32 * 18.0, 230.0));
        }
        assert_eq!(
            super::select_reading_order(&spans, 612.0, 792.0),
            ReadingOrder::TopToBottom
        );
    }

    #[test]
    fn balanced_two_column_prose_uses_column_aware() {
        assert_eq!(
            super::select_reading_order(&prose_columns(), 612.0, 792.0),
            ReadingOrder::ColumnAware
        );
    }

    /// Page width shared by the GH#1397 element-path fixtures below, matching
    /// the other `select_reading_order` tests in this module.
    const GH1397_PAGE_WIDTH: f32 = 612.0;
    const GH1397_PAGE_HEIGHT: f32 = 792.0;

    /// Eight-row two-column prose page (GH#1397) with a gutter that clears
    /// `reorder_dense_two_column_page`'s own floor
    /// (`max(page_width * 0.02, 10.0)` = 12.24pt at `GH1397_PAGE_WIDTH`) but
    /// sits under xberg_native_pdf XY-Cut's default 15pt `min_valley_width`
    /// (`xberg_native_pdf::pipeline::XYCutStrategy::default().min_valley_width`) —
    /// the shape that let the reported document's `ColumnAware` and
    /// `TopToBottom` reading orders come out byte-identical: XY-Cut's own
    /// valley search never found a gutter this narrow.
    fn dense_two_column_spans_narrow_gutter() -> Vec<TextSpan> {
        const LEFT_X: f32 = 60.0;
        const LEFT_WIDTH: f32 = 200.0;
        const NARROW_GUTTER_PTS: f32 = 13.0;
        const RIGHT_X: f32 = LEFT_X + LEFT_WIDTH + NARROW_GUTTER_PTS;
        const RIGHT_WIDTH: f32 = 190.0;
        const ROW_HEIGHT_PTS: f32 = 14.0;
        const TOP_Y: f32 = 816.0;

        let left_body = [
            "The committee reviewed annual budget totals",
            "and approved new funding for the coming year",
            "after several rounds of careful review by",
            "senior staff members from every department",
            "who evaluated priorities across the whole",
            "organization before reaching a final decision",
            "that reflected both short and long term goals",
            "for sustainable growth across all programs",
        ];
        let right_body = [
            "Numerous studies have examined similar",
            "programs across comparable institutions",
            "using consistent methodology and controls",
            "for measuring outcomes over multiple years",
            "researchers found consistent positive trends",
            "supporting continued investment going forward",
            "additional citations appear in the appendix",
            "for readers seeking further detail here",
        ];

        let mut spans = Vec::new();
        for (row, (left_line, right_line)) in left_body.iter().copied().zip(right_body.iter().copied()).enumerate() {
            let y = TOP_Y - row as f32 * ROW_HEIGHT_PTS;
            spans.push(text_span(left_line, LEFT_X, y, LEFT_WIDTH));
            spans.push(text_span(right_line, RIGHT_X, y, RIGHT_WIDTH));
        }
        spans
    }

    /// GH#1397: the element-based extraction path (`extract_segments_from_page_inner`,
    /// via `reorder_page_reading_order`) must apply the same dense
    /// two-column band-split repair the plain-text path already used
    /// (`super::text::reorder_dense_two_column_page`), not rely solely on
    /// xberg_native_pdf's own `ColumnAware` XY-Cut pass.
    ///
    /// Revert check: reverting `reorder_page_reading_order` to its pre-fix
    /// form (drop the `reorder_dense_two_column_page` call and unconditionally
    /// run `apply_xy_cut_if_column_aware`, i.e. restore the old
    /// `extract_segments_from_page_inner` body) makes this test fail, because
    /// `select_reading_order` selects `ColumnAware` for this fixture (its
    /// gutter test only requires an 8pt gap) and XY-Cut's own 15pt
    /// `min_valley_width` floor then leaves the 13pt-gutter page in
    /// unrepaired top-to-bottom (row-interleaved) order.
    #[test]
    fn element_path_reorders_narrow_gutter_dense_two_column_page() {
        let mut spans = dense_two_column_spans_narrow_gutter();

        super::reorder_page_reading_order(&mut spans, GH1397_PAGE_WIDTH, GH1397_PAGE_HEIGHT, 0);

        let texts: Vec<&str> = spans.iter().map(|span| span.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "The committee reviewed annual budget totals",
                "and approved new funding for the coming year",
                "after several rounds of careful review by",
                "senior staff members from every department",
                "who evaluated priorities across the whole",
                "organization before reaching a final decision",
                "that reflected both short and long term goals",
                "for sustainable growth across all programs",
                "Numerous studies have examined similar",
                "programs across comparable institutions",
                "using consistent methodology and controls",
                "for measuring outcomes over multiple years",
                "researchers found consistent positive trends",
                "supporting continued investment going forward",
                "additional citations appear in the appendix",
                "for readers seeking further detail here",
            ],
            "dense two-column band-split repair must run in the element path and group each column together"
        );
    }

    /// 2001.09113 page 1: an arXiv identifier runs up the left margin, its flattened `bbox` a
    /// 300pt line across the gutter between the seventh and eighth rows. The columns read whole
    /// and the stamp follows them.
    #[test]
    fn rotated_margin_stamp_does_not_split_the_columns() {
        let mut spans = dense_two_column_spans_narrow_gutter();
        let expected: Vec<String> = {
            let mut control = spans.clone();
            super::reorder_page_reading_order(&mut control, GH1397_PAGE_WIDTH, GH1397_PAGE_HEIGHT, 0);
            control.into_iter().map(|span| span.text).collect()
        };
        let stamp = "arXiv:2001.09113v1 [cs.RO] 24 Jan 2020";
        spans.push(TextSpan {
            text: stamp.to_string(),
            bbox: Rect::new(30.0, 816.0 - 6.5 * 14.0, 300.0, 10.0),
            font_size: 10.0,
            rotation_degrees: 90.0,
            ..TextSpan::default()
        });

        super::reorder_page_reading_order(&mut spans, GH1397_PAGE_WIDTH, GH1397_PAGE_HEIGHT, 0);

        let texts: Vec<&str> = spans.iter().map(|span| span.text.as_str()).collect();
        let expected: Vec<&str> = expected.iter().map(String::as_str).chain([stamp]).collect();
        assert_eq!(texts, expected);
    }

    /// Regression guard for GH#1397: a genuine single-column page (numbered
    /// lines beside monospace code, from `single_column_code_gutter_uses_top_to_bottom`
    /// above) must come out of `reorder_page_reading_order` byte-identical to
    /// its input order. `reorder_dense_two_column_page`'s own gate rejects it
    /// (xberg_native_pdf's region classifier does not treat monospace code as a
    /// reorderable prose column), and `select_reading_order` already returns
    /// `TopToBottom` for this shape, so XY-Cut is never invoked either.
    #[test]
    fn element_path_leaves_single_column_code_page_unchanged() {
        let mut spans = Vec::new();
        for index in 0..6 {
            spans.push(text_span(
                &(index + 1).to_string(),
                50.0,
                700.0 - index as f32 * 14.0,
                12.0,
            ));
            let mut code = text_span(
                "fn parse_value(input: &str) {",
                90.0,
                700.0 - index as f32 * 14.0,
                240.0,
            );
            code.is_monospace = true;
            spans.push(code);
        }
        let original: Vec<String> = spans.iter().map(|span| span.text.clone()).collect();

        super::reorder_page_reading_order(&mut spans, GH1397_PAGE_WIDTH, GH1397_PAGE_HEIGHT, 0);

        let texts: Vec<&str> = spans.iter().map(|span| span.text.as_str()).collect();
        assert_eq!(
            texts,
            original.iter().map(String::as_str).collect::<Vec<_>>(),
            "a single-column page must not be reordered by either the dense repair or XY-Cut"
        );
    }

    /// A three-column page whose stream is written in reading order (2026-14578), with a
    /// heading spanning columns two and three, handed over in row order. The 13pt gutters sit
    /// under XY-Cut's 15pt `min_valley_width`, and the dense repair splits at one gutter only.
    /// `first_column_ending(row)` ends each first-column line. Returns the spans and the
    /// expected reading order.
    fn three_column_stream_page(first_column_ending: fn(usize) -> &'static str) -> (Vec<TextSpan>, Vec<String>) {
        const LEFTS: [f32; 3] = [60.0, 233.0, 406.0];
        const WIDTH: f32 = 160.0;
        const LEADING: f32 = 14.0;
        const TOP_Y: f32 = 720.0;
        let line = |label: &str, column: usize, row: usize, ending: &str| {
            let text = format!("{label} column line {row} reads on{ending}");
            text_span(&text, LEFTS[column], TOP_Y - row as f32 * LEADING, WIDTH)
        };
        let mut reading_order: Vec<TextSpan> = (0..10)
            .map(|row| line("First", 0, row, first_column_ending(row)))
            .collect();
        reading_order.push(text_span(
            "Heading Spanning The Second And Third Columns",
            LEFTS[1],
            TOP_Y,
            LEFTS[2] + WIDTH - LEFTS[1],
        ));
        reading_order.extend((2..10).map(|row| line("Second", 1, row, "")));
        reading_order.extend((2..10).map(|row| line("Third", 2, row, "")));
        let expected: Vec<String> = reading_order.iter().map(|span| span.text.clone()).collect();
        let spans: Vec<TextSpan> = reading_order
            .into_iter()
            .enumerate()
            .map(|(sequence, span)| TextSpan { sequence, ..span })
            .collect();
        (super::test_spans::rows(spans), expected)
    }

    #[test]
    fn element_path_reads_a_three_column_stream_column_by_column() {
        let (mut spans, expected) = three_column_stream_page(|_| "");

        super::reorder_page_reading_order(&mut spans, GH1397_PAGE_WIDTH, GH1397_PAGE_HEIGHT, 0);

        let texts: Vec<&str> = spans.iter().map(|span| span.text.as_str()).collect();
        assert_eq!(texts, expected.iter().map(String::as_str).collect::<Vec<_>>());
    }

    /// First-column lines ending in a colon on five consecutive rows, each beside a
    /// second-column line on its baseline within the key/value value track: every input
    /// `reorder_ltr_key_value_rows` needs except a value bracketing its label. The row pass that
    /// follows the column order in the hierarchy path must leave the accepted order intact.
    #[test]
    fn key_value_row_pass_keeps_an_accepted_three_column_order() {
        let (mut spans, expected) = three_column_stream_page(|row| if (3..=7).contains(&row) { ":" } else { "" });

        super::reorder_page_reading_order(&mut spans, GH1397_PAGE_WIDTH, GH1397_PAGE_HEIGHT, 0);
        xberg_native_pdf::document::reorder_ltr_key_value_rows(&mut spans);

        let texts: Vec<&str> = spans.iter().map(|span| span.text.as_str()).collect();
        assert_eq!(texts, expected.iter().map(String::as_str).collect::<Vec<_>>());
    }

    #[test]
    fn full_width_heading_does_not_hide_prose_columns() {
        let mut spans = prose_columns();
        let mut heading = text_span("A Full Width Heading", 50.0, 750.0, 510.0);
        heading.heading_level = Some(1);
        spans.push(heading);
        assert_eq!(
            super::select_reading_order(&spans, 612.0, 792.0),
            ReadingOrder::ColumnAware
        );
    }

    #[test]
    fn table_grid_is_not_prose_column_evidence() {
        let mut spans = Vec::new();
        for row in 0..4 {
            let y = 700.0 - row as f32 * 18.0;
            spans.push(text_span("Regional revenue", 50.0, y, 90.0));
            spans.push(text_span("annual total", 160.0, y, 80.0));
            spans.push(text_span("Operating expense", 340.0, y, 90.0));
            spans.push(text_span("annual total", 450.0, y, 80.0));
        }
        assert_eq!(
            super::select_reading_order(&spans, 612.0, 792.0),
            ReadingOrder::TopToBottom
        );
    }

    #[test]
    fn nonfinite_and_degenerate_geometry_is_deterministically_top_to_bottom() {
        let mut spans = prose_columns();
        spans[0].bbox.x = f32::NAN;
        assert_eq!(
            super::select_reading_order(&spans, f32::NAN, 792.0),
            ReadingOrder::TopToBottom
        );
        assert_eq!(
            super::select_reading_order(&spans, 612.0, 0.0),
            ReadingOrder::TopToBottom
        );
    }

    fn justified_line_fragments_and_crossing_spans(crossing_count: usize) -> Vec<TextSpan> {
        let mut spans = Vec::new();
        for index in 0..4 {
            spans.push(text_span(
                "The left column line carries prose",
                95.0,
                620.0 - index as f32 * 20.0,
                200.0,
            ));
            spans.push(text_span(
                "The right column line carries prose",
                305.0,
                625.0 - index as f32 * 20.0,
                200.0,
            ));
        }
        for index in 0..crossing_count {
            spans.push(text_span(
                "A fragment crossing the middle of the line",
                200.0,
                510.0 - index as f32 * 20.0,
                200.0,
            ));
        }
        spans
    }

    #[test]
    fn crossing_fragments_do_not_make_a_midpoint_split_gh5110() {
        let spans = justified_line_fragments_and_crossing_spans(3);
        assert_eq!(
            super::select_reading_order(&spans, 612.0, 792.0),
            ReadingOrder::TopToBottom,
            "fragments on both sides of a midpoint split do not form two columns when many cross it"
        );
    }

    #[test]
    fn a_three_column_page_with_crossing_middle_column_uses_column_aware() {
        let mut spans = Vec::new();
        for (x, label) in [(45.0, "Header"), (200.0, "Middle"), (370.0, "Values")] {
            spans.push(text_span(label, x, 700.0, 170.0));
        }
        for index in 0..8 {
            let y = 660.0 - index as f32 * 16.0;
            spans.push(text_span("The left column carries body prose", 45.0, y, 155.0));
            spans.push(text_span("The middle column carries body prose", 222.0, y, 158.0));
            spans.push(text_span("The right column carries body prose", 399.0, y, 165.0));
        }
        assert_eq!(
            super::select_reading_order(&spans, 612.0, 792.0),
            ReadingOrder::ColumnAware,
            "a middle column crossing the midpoint belongs to a three-column page"
        );
    }

    fn prose_columns_between_tables(label: &str) -> Vec<TextSpan> {
        let mut spans = Vec::new();
        // Two short prose bands separated by table rows. Each band has three side-by-side
        // tracks, and the table labels make a second family of lines crossing the midpoint.
        for y in [650.0, 638.0, 490.0, 478.0] {
            spans.push(text_span("The left paragraph continues here", 45.0, y, 155.0));
            spans.push(text_span("The middle paragraph continues here", 224.0, y, 157.0));
            spans.push(text_span("The right paragraph continues here", 400.0, y, 165.0));
        }

        let table_spans = [
            (240.0, 720.0, 175.0),
            (240.0, 708.0, 175.0),
            (44.0, 584.0, 272.0),
            (240.0, 572.0, 175.0),
            (240.0, 560.0, 175.0),
        ];
        spans.extend(table_spans.map(|(x, y, width)| text_span(label, x, y, width)));
        super::test_spans::rows(spans)
    }

    #[test]
    fn full_width_tables_do_not_hide_the_three_prose_columns_between_them() {
        // This is the same page geometry and includes the same gutter bridges. Numeric entries
        // do not vote against the independently positioned middle prose column.
        let numeric = prose_columns_between_tables("230 420 691");
        assert_eq!(
            super::select_reading_order(&numeric, 612.0, 792.0),
            ReadingOrder::ColumnAware,
        );

        let labelled = prose_columns_between_tables("Net monthly adjustment amount");
        let body = labelled.iter().collect::<Vec<_>>();
        assert_eq!(
            super::detect_gutter_x(&body),
            None,
            "table widths close both page-wide gutters"
        );
        assert_eq!(
            super::select_reading_order(&labelled, 612.0, 792.0),
            ReadingOrder::ColumnAware,
            "off-column table labels must not force across-column reading",
        );
    }

    #[test]
    fn horizontal_rtl_prose_can_prove_the_middle_column() {
        let mut spans = prose_columns_between_tables("Net monthly adjustment amount");
        let mut changed = 0;
        for span in spans
            .iter_mut()
            .filter(|span| span.text == "The middle paragraph continues here")
        {
            span.text = "הפסקה האמצעית ממשיכה כאן".to_string();
            span.rtl_draw_logical = true;
            changed += 1;
        }
        assert_eq!(changed, 4);
        assert_eq!(
            super::select_reading_order(&spans, 612.0, 792.0),
            ReadingOrder::ColumnAware,
            "logical direction does not change horizontal geometric evidence",
        );
    }

    #[test]
    fn rotated_or_vertical_tracks_do_not_prove_a_horizontal_three_column_page() {
        for track in ["left", "middle", "right"] {
            for vertical in [false, true] {
                let mut spans = prose_columns_between_tables("Net monthly adjustment amount");
                let prefix = format!("The {track} paragraph");
                let mut changed = 0;
                for span in spans.iter_mut().filter(|span| span.text.starts_with(&prefix)) {
                    let baseline = span.reading_order_y();
                    if vertical {
                        span.wmode = 1;
                        // Preserve the reading origin so only the writing orientation changes
                        // the proof, rather than a baseline falling outside the nearby band.
                        span.bbox.y = baseline - span.bbox.height;
                    } else {
                        span.rotation_degrees = 90.0;
                    }
                    assert_eq!(span.reading_order_y(), baseline);
                    changed += 1;
                }
                assert_eq!(changed, 4, "{track}, vertical={vertical}");
                assert_eq!(
                    super::select_reading_order(&spans, 612.0, 792.0),
                    ReadingOrder::TopToBottom,
                    "{track}, vertical={vertical}",
                );
            }
        }
    }

    #[test]
    fn a_centered_crossing_title_keeps_balanced_columns_recognized() {
        let spans = justified_line_fragments_and_crossing_spans(1);
        assert_eq!(
            super::select_reading_order(&spans, 612.0, 792.0),
            ReadingOrder::ColumnAware,
            "one crossing title must not reject two columns whose bodies stand apart"
        );
    }

    #[test]
    fn academic_columns_with_crossing_regions_use_column_aware() {
        const FIXTURE_LEFT_SUPPORTED_LINES: usize = 7;
        const FIXTURE_RIGHT_SUPPORTED_LINES: usize = 26;
        const FIXTURE_CROSSING_SPANS: usize = 37;

        let mut spans = Vec::new();
        for index in 0..FIXTURE_LEFT_SUPPORTED_LINES {
            spans.push(text_span(
                "Left academic prose remains substantive",
                50.0,
                680.0 - index as f32 * 16.0,
                220.0,
            ));
        }
        for index in 0..FIXTURE_RIGHT_SUPPORTED_LINES {
            spans.push(text_span(
                "Right academic prose continues beside figures",
                340.0,
                700.0 - index as f32 * 16.0,
                220.0,
            ));
        }
        for index in 0..FIXTURE_CROSSING_SPANS {
            spans.push(text_span(
                "Cross-column title author or figure content",
                50.0,
                760.0 - index as f32 * 8.0,
                510.0,
            ));
        }
        assert_eq!(
            super::select_reading_order(&spans, 612.0, 792.0),
            ReadingOrder::ColumnAware
        );
    }

    /// GH#1809: a short second column (4 lines) beside a long first one (30 lines) is an
    /// ordinary layout -- a sidebar, a signature block, a short second column that simply
    /// runs out of content -- not evidence against reading the page as two columns. The
    /// deleted balance ratio required `min(left, right) / max(left, right) >= 0.15`; here
    /// 4/30 = 0.133 falls just short of it while the two sides still stand cleanly beside
    /// each other with full vertical overlap. ~keep
    #[test]
    fn short_right_column_uses_column_aware_gh1809() {
        const LEFT_LINES: usize = 30;
        // The floor `MIN_PROSE_LINES_PER_SIDE` sets: one line fewer and the page is
        // refused by that gate instead, and the ratio's removal would prove nothing. ~keep
        const RIGHT_LINES: usize = super::MIN_PROSE_LINES_PER_SIDE;

        let mut spans = Vec::new();
        for index in 0..LEFT_LINES {
            spans.push(text_span(
                "The quick review committee examined every document",
                35.0,
                800.0 - index as f32 * 10.0,
                245.0,
            ));
        }
        for index in 0..RIGHT_LINES {
            spans.push(text_span(
                "Short right column notes appear here",
                321.0,
                800.0 - index as f32 * 10.0,
                235.0,
            ));
        }
        assert_eq!(
            super::select_reading_order(&spans, 595.0, 842.0),
            ReadingOrder::ColumnAware
        );
    }

    const GH2227_PAGE_WIDTH: f32 = 842.0;
    const GH2227_PAGE_HEIGHT: f32 = 595.0;

    fn sized_span(text: &str, x: f32, y: f32, width: f32, height: f32) -> TextSpan {
        let mut span = text_span(text, x, y, width);
        span.bbox.height = height;
        span
    }

    /// GH#2227 geometry on an 842 x 595 pt two-up sheet: the left page holds two slides, each
    /// setting 5.7pt code (x 104) beside its explanation (x 202) on shared baselines; the
    /// right page is body text in full 295pt lines (x 484). Spans come in top-to-bottom order
    /// across both pages, the interleaving the issue reports. ~keep
    fn gh2227_two_up_sheet() -> Vec<TextSpan> {
        let rows = [
            ("class Student {", "Fields hold the state of an object"),
            ("int age;", "and methods change that state"),
            ("}", "so callers never touch a field"),
            ("void main() {", "Every object keeps its own copy"),
            ("s.age = 21;", "of the fields its class declares"),
        ];
        let mut spans = Vec::new();
        for slide_top in [455.0, 255.0] {
            for (row, (code, note)) in rows.iter().enumerate() {
                let y = slide_top - row as f32 * 6.8;
                spans.push(sized_span(code, 104.0, y, 80.0, 5.7));
                spans.push(sized_span(note, 202.0, y, 100.0, 6.3));
            }
        }
        for row in 0..12 {
            spans.push(sized_span(
                "Encapsulation keeps the state of an object behind the methods of its class",
                484.0,
                460.0 - row as f32 * 11.9,
                295.0,
                9.9,
            ));
        }
        super::test_spans::rows(spans)
    }

    /// Four rows of a landscape table whose middle corridor is uncrossed and 100pt wide;
    /// `right_cells` are the `(x, width)` cells right of it. ~keep
    fn landscape_table(right_cells: &[(f32, f32)]) -> Vec<TextSpan> {
        let mut spans = Vec::new();
        for row in 0..4 {
            let y = 500.0 - row as f32 * 18.0;
            spans.push(text_span("Regional revenue growth", 50.0, y, 150.0));
            spans.push(text_span("annual total amount", 220.0, y, 150.0));
            for &(x, width) in right_cells {
                spans.push(text_span("Operating expense growth this year", x, y, width));
            }
        }
        spans
    }

    #[test]
    fn two_up_sheet_is_split_at_its_gutter_gh2227() {
        let gutter = super::two_up_gutter(&gh2227_two_up_sheet(), GH2227_PAGE_WIDTH, GH2227_PAGE_HEIGHT);
        assert!(
            gutter.is_some_and(|x| x > 302.0 && x < 484.0),
            "the gutter must fall between the two pages, got {gutter:?}"
        );
    }

    /// A one-page 842 x 595 Helvetica PDF set like the GH#2227 sheet: code beside notes
    /// on the left page, body text on the right one, written in one top-to-bottom
    /// interleaved content stream. ~keep
    fn gh2227_two_up_sheet_pdf() -> Vec<u8> {
        let mut stream = String::new();
        let mut text = |size: f32, x: f32, y: f32, content: &str| {
            stream.push_str(&format!("BT /F1 {size:.1} Tf {x:.1} {y:.1} Td ({content}) Tj ET\n"));
        };
        for row in 0..12 {
            let y = 460.0 - row as f32 * 11.9;
            text(
                9.9,
                484.0,
                y,
                &format!("Encapsulation keeps state behind methods R{row}"),
            );
            if row < 10 {
                let y = 455.0 - (row % 5) as f32 * 6.8 - (row / 5) as f32 * 200.0;
                text(6.0, 104.0, y, &format!("s.age = {row};"));
                text(6.3, 202.0, y, &format!("Fields hold the state L{row}"));
            }
        }
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 842 595] /Contents 4 0 R \
             /Resources << /Font << /F1 5 0 R >> >> >>"
                .to_string(),
            format!("<< /Length {} >>\nstream\n{stream}endstream", stream.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        ];
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (index, object) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
        }
        let xref = pdf.len();
        pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
        for offset in offsets {
            pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );
        pdf
    }

    /// The majority in `shares_row_grid`: a third of the lines on a 10pt grid is chance, two
    /// thirds is a shared grid. ~keep
    #[test]
    fn row_grid_is_shared_only_by_a_majority_of_lines_gh2227() {
        let grid: Vec<f32> = (0..10).map(|row| 500.0 - row as f32 * 10.0).collect();
        assert!(
            !super::shares_row_grid(&grid, &[480.0, 473.0, 466.0]),
            "one line in three"
        );
        assert!(
            super::shares_row_grid(&grid, &[480.0, 470.0, 466.0]),
            "two lines in three"
        );
    }

    /// A page with two lines gives no leading to infer a row grid from, so the sheet is
    /// left to the single-page path rather than split on a guess. ~keep
    #[test]
    fn page_too_short_to_show_a_row_grid_is_not_two_up_gh2227() {
        let mut spans: Vec<TextSpan> = gh2227_two_up_sheet()
            .into_iter()
            .filter(|span| span.bbox.x > GH2227_PAGE_WIDTH / 2.0)
            .collect();
        spans.push(sized_span(
            "Fields hold the state of an object",
            202.0,
            455.0,
            100.0,
            6.3,
        ));
        spans.push(sized_span("and methods change that state", 202.0, 449.3, 100.0, 6.3));
        assert_eq!(
            super::two_up_gutter(&spans, GH2227_PAGE_WIDTH, GH2227_PAGE_HEIGHT),
            None
        );
    }

    #[test]
    fn extraction_reads_the_left_page_of_a_two_up_sheet_first_gh2227() {
        let bytes = gh2227_two_up_sheet_pdf();
        let mut document = NativeDocument::open_bytes(&bytes).expect("two-up sheet must parse");
        let segments = super::extract_segments_from_page(&mut document, 0, super::ArtifactRetention::default())
            .expect("two-up sheet must extract");
        let text = segments
            .iter()
            .map(|segment| segment.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let labels: Vec<char> = text
            .split_whitespace()
            .filter(|word| {
                (word.starts_with('L') || word.starts_with('R'))
                    && word.len() > 1
                    && word[1..].chars().all(|digit| digit.is_ascii_digit())
            })
            .filter_map(|word| word.chars().next())
            .collect();
        assert_eq!(
            labels.iter().filter(|&&c| c == 'L').count(),
            10,
            "every left line extracted: {labels:?}"
        );
        assert_eq!(
            labels.iter().filter(|&&c| c == 'R').count(),
            12,
            "every right line extracted: {labels:?}"
        );
        let first_right = labels.iter().position(|&c| c == 'R').expect("right page present");
        assert!(
            labels[first_right..].iter().all(|&c| c == 'R'),
            "extraction must read the whole left page before the right page, got {labels:?}"
        );
    }

    #[test]
    fn element_path_reads_the_left_page_before_the_right_page_gh2227() {
        let mut spans = gh2227_two_up_sheet();
        let mut expected: Vec<String> = spans.iter().map(|span| span.text.clone()).collect();

        super::reorder_page_reading_order(&mut spans, GH2227_PAGE_WIDTH, GH2227_PAGE_HEIGHT, 0);

        let mut texts: Vec<String> = spans.iter().map(|span| span.text.clone()).collect();
        expected.sort();
        texts.sort();
        assert_eq!(texts, expected, "reordering must keep every span");
        let sides: Vec<bool> = spans.iter().map(|span| span.bbox.x > GH2227_PAGE_WIDTH / 2.0).collect();
        let first_right = sides.iter().position(|&right| right).expect("the right page has spans");
        assert!(
            sides[first_right..].iter().all(|&right| right),
            "the whole left page must be read before the right page, got sides {sides:?}"
        );
    }

    #[test]
    fn row_aligned_tables_on_a_landscape_sheet_are_not_two_up_gh2227() {
        for (name, right_cells) in [
            ("four columns", vec![(470.0, 150.0), (640.0, 150.0)]),
            ("three columns, the right one wide", vec![(470.0, 320.0)]),
        ] {
            assert_eq!(
                super::two_up_gutter(&landscape_table(&right_cells), GH2227_PAGE_WIDTH, GH2227_PAGE_HEIGHT),
                None,
                "{name}: every row pairs across the gutter, so this is one table"
            );
        }
    }

    /// Landscape tables each table signal catches alone: rows that alternate sides pair one
    /// row in eight, yet every line sits on one row grid (mirrored, so each direction of the
    /// grid check is needed once); wrapped left cells break the grid, yet every row starts
    /// on a shared baseline. ~keep
    #[test]
    fn alternating_and_wrapped_landscape_tables_are_not_two_up_gh2227() {
        let mut alternating = Vec::new();
        for row in 0..8 {
            let y = 500.0 - row as f32 * 18.0;
            if row % 2 == 0 {
                alternating.push(text_span("Regional revenue growth", 50.0, y, 396.0));
            }
            if row % 2 == 1 || row == 0 {
                alternating.push(text_span("Operating expense growth", 544.0, y, 198.0));
            }
        }
        let mirrored: Vec<TextSpan> = alternating
            .iter()
            .map(|span| {
                let mut span = span.clone();
                span.bbox.x = GH2227_PAGE_WIDTH - span.bbox.x - span.bbox.width;
                span
            })
            .collect();
        let mut wrapped = Vec::new();
        for row in 0..6 {
            let y = 500.0 - row as f32 * 30.0;
            wrapped.push(text_span("Regional revenue growth across", 50.0, y, 300.0));
            wrapped.push(text_span("every branch office today", 50.0, y - 11.0, 300.0));
            wrapped.push(text_span("Operating expense growth", 470.0, y, 300.0));
        }
        for (name, spans) in [
            ("alternating", alternating),
            ("alternating, mirrored", mirrored),
            ("wrapped", wrapped),
        ] {
            assert_eq!(
                super::two_up_gutter(&spans, GH2227_PAGE_WIDTH, GH2227_PAGE_HEIGHT),
                None,
                "{name} table"
            );
        }
    }

    /// The reviewer's portrait controls for the same tables: three-word cells pass
    /// `prose_like` one by one, and the page must stay on `main`'s verdict. ~keep
    #[test]
    fn portrait_tables_with_prose_cells_stay_top_to_bottom_gh2227() {
        for right_cells in [vec![(340.0, 90.0), (450.0, 80.0)], vec![(340.0, 190.0)]] {
            let mut spans = Vec::new();
            for row in 0..4 {
                let y = 700.0 - row as f32 * 18.0;
                spans.push(text_span("Regional revenue growth", 50.0, y, 90.0));
                spans.push(text_span("annual total amount", 160.0, y, 80.0));
                for &(x, width) in &right_cells {
                    spans.push(text_span("Operating expense growth", x, y, width));
                }
            }
            assert_eq!(
                super::select_reading_order(&spans, 612.0, 792.0),
                ReadingOrder::TopToBottom
            );
            assert_eq!(super::two_up_gutter(&spans, 612.0, 792.0), None);
        }
    }

    #[test]
    fn code_beside_margin_notes_on_a_portrait_page_is_not_two_up_gh2227() {
        let mut spans = Vec::new();
        for row in 0..20 {
            let y = 700.0 - row as f32 * 12.0;
            spans.push(sized_span("mov ebp, esp", 72.0, y, 60.0, 8.0));
            spans.push(sized_span("push the frame pointer", 150.0, y, 120.0, 8.0));
        }
        for row in 0..8 {
            spans.push(sized_span(
                "A margin note explains this listing",
                400.0,
                700.0 - row as f32 * 13.0,
                160.0,
                8.0,
            ));
        }
        assert_eq!(super::two_up_gutter(&spans, 612.0, 792.0), None);
    }

    #[test]
    fn narrow_corridor_is_not_two_up_gh2227() {
        // Both pages moved inward around the middle: a 60pt corridor centred at x 421.
        let mut spans = gh2227_two_up_sheet();
        for span in &mut spans {
            if span.bbox.x > GH2227_PAGE_WIDTH / 2.0 {
                span.bbox.x = 451.0;
            } else {
                span.bbox.x += 89.0;
            }
        }
        assert_eq!(
            super::two_up_gutter(&spans, GH2227_PAGE_WIDTH, GH2227_PAGE_HEIGHT),
            None
        );
    }

    #[test]
    fn line_crossing_the_gutter_is_not_two_up_gh2227() {
        let mut spans = gh2227_two_up_sheet();
        spans.insert(
            0,
            text_span("A running line set across the whole sheet", 104.0, 500.0, 600.0),
        );
        assert_eq!(
            super::two_up_gutter(&spans, GH2227_PAGE_WIDTH, GH2227_PAGE_HEIGHT),
            None
        );
    }

    #[test]
    fn gutter_far_from_the_middle_is_not_two_up_gh2227() {
        let mut spans = gh2227_two_up_sheet();
        for span in spans.iter_mut().filter(|span| span.bbox.x > GH2227_PAGE_WIDTH / 2.0) {
            span.bbox.x += 150.0;
            span.bbox.width = 100.0;
        }
        for span in spans.iter_mut().filter(|span| span.bbox.x < GH2227_PAGE_WIDTH / 2.0) {
            span.bbox.x += 150.0;
        }
        assert_eq!(
            super::two_up_gutter(&spans, GH2227_PAGE_WIDTH, GH2227_PAGE_HEIGHT),
            None
        );
    }

    fn rotated(mut segment: SegmentData, rotation_degrees: f32) -> SegmentData {
        segment.rotation_degrees = rotation_degrees;
        segment
    }

    #[test]
    fn a_diagonal_segment_with_a_structure_role_is_not_a_watermark() {
        let mut heading = rotated(seg("Appendix heading", 64.0, 187.0, 16.0, true), 45.0);
        heading.assigned_role = Some(2);
        let segments = vec![
            seg("ATM WDL 62144121 CARD PAYMENT", 36.0, 748.0, 8.0, false),
            seg("CARD PAYMENT PALM MART LAGOS NG", 36.0, 730.0, 8.0, false),
            heading,
        ];
        let kept = super::without_oblique_watermarks(segments);
        assert_eq!(kept.len(), 3);
        let mut untagged = kept;
        untagged[2].assigned_role = None;
        assert_eq!(super::without_oblique_watermarks(untagged).len(), 2);
    }

    #[test]
    fn a_large_upright_heading_beside_a_diagonal_watermark_is_kept() {
        let segments = vec![
            seg("Statement of account for the month", 36.0, 766.0, 16.0, true),
            seg("ATM WDL 62144121 CARD PAYMENT", 36.0, 748.0, 8.0, false),
            seg("Closing balance carried forward", 36.0, 730.0, 8.0, false),
            rotated(seg("SPECIMEN", 64.0, 187.0, 30.0, false), 45.0),
        ];
        let kept: Vec<String> = super::without_oblique_watermarks(segments)
            .into_iter()
            .map(|segment| segment.text)
            .collect();
        assert_eq!(
            kept,
            [
                "Statement of account for the month",
                "ATM WDL 62144121 CARD PAYMENT",
                "Closing balance carried forward"
            ]
        );
    }

    #[test]
    fn large_diagonal_text_over_upright_body_is_dropped_as_a_watermark() {
        let segments = vec![
            seg("Narration", 36.0, 766.0, 8.0, true),
            seg("ATM WDL 62144121", 36.0, 748.0, 8.0, false),
            seg("35,789.00", 346.0, 748.0, 8.0, false),
            seg("CARD PAYMENT PALM MART LAGOS NG", 36.0, 730.0, 8.0, false),
            rotated(
                seg("SYNTHETIC - NOT A REAL BANK STATEMENT", 64.0, 187.0, 30.0, true),
                45.0,
            ),
        ];
        let kept: Vec<String> = super::without_oblique_watermarks(segments)
            .into_iter()
            .map(|segment| segment.text)
            .collect();
        assert_eq!(
            kept,
            [
                "Narration",
                "ATM WDL 62144121",
                "35,789.00",
                "CARD PAYMENT PALM MART LAGOS NG"
            ]
        );
    }

    #[test]
    fn oblique_body_text_beside_a_small_upright_folio_is_kept() {
        let segments = vec![
            seg("Page 3", 300.0, 20.0, 7.0, false),
            rotated(seg("Grand opening of the north wing", 80.0, 300.0, 14.0, true), 30.0),
            rotated(seg("Doors open at nine on Saturday", 80.0, 270.0, 14.0, false), 30.0),
        ];
        assert_eq!(super::without_oblique_watermarks(segments).len(), 3);
    }

    /// The rotated body text counts towards the page's oblique text though it is smaller than a
    /// watermark: with it, the page is oblique, and its larger title is no watermark.
    #[test]
    fn rotated_page_keeps_its_title_set_larger_than_the_upright_folio() {
        let segments = vec![
            seg("Page 3 of 12", 300.0, 20.0, 7.0, false),
            rotated(seg("SALE", 80.0, 330.0, 14.0, true), 30.0),
            rotated(
                seg("Everything in the store at half price", 80.0, 300.0, 10.0, false),
                30.0,
            ),
        ];
        assert_eq!(super::without_oblique_watermarks(segments).len(), 3);
    }

    #[test]
    fn quarter_turned_skewed_and_body_size_diagonal_text_is_kept() {
        let segments = vec![
            seg("Body line", 36.0, 700.0, 10.0, false),
            rotated(seg("Sideways table cell", 500.0, 300.0, 10.0, false), 90.0),
            rotated(seg("Upside down", 300.0, 100.0, 10.0, false), 270.0),
            rotated(seg("Skewed scan line", 36.0, 650.0, 10.0, false), 2.0),
            rotated(seg("Diagonal column label", 200.0, 600.0, 10.0, false), 45.0),
        ];
        let kept = super::without_oblique_watermarks(segments.clone());
        assert_eq!(kept.len(), segments.len());
    }

    /// The watermark gate sits at 1.5 times the body size, at 10 degrees from every quarter turn, and
    /// at equal oblique and upright characters.
    #[test]
    fn watermark_gate_holds_at_its_ratio_angle_and_character_boundaries() {
        let body = || {
            vec![
                seg("Narration of the statement", 36.0, 766.0, 8.0, false),
                seg("Closing balance carried", 36.0, 748.0, 8.0, false),
            ]
        };
        let kept = |mark: SegmentData| {
            let mut segments = body();
            segments.push(mark);
            super::without_oblique_watermarks(segments).len()
        };
        assert_eq!(kept(rotated(seg("DRAFT COPY", 64.0, 187.0, 11.9, false), 45.0)), 3);
        assert_eq!(kept(rotated(seg("DRAFT COPY", 64.0, 187.0, 12.0, false), 45.0)), 2);
        assert_eq!(kept(rotated(seg("DRAFT COPY", 64.0, 187.0, 30.0, false), 9.0)), 3);
        assert_eq!(kept(rotated(seg("DRAFT COPY", 64.0, 187.0, 30.0, false), 10.0)), 2);
        assert_eq!(kept(rotated(seg("DRAFT COPY", 64.0, 187.0, 30.0, false), 80.0)), 2);
        assert_eq!(kept(rotated(seg("DRAFT COPY", 64.0, 187.0, 30.0, false), 81.0)), 3);

        let upright = ["abcde", "fghij"];
        let page = |oblique_text: &str| {
            let mut segments: Vec<SegmentData> =
                upright.iter().map(|text| seg(text, 36.0, 700.0, 8.0, false)).collect();
            segments.push(rotated(seg(oblique_text, 64.0, 187.0, 30.0, false), 45.0));
            super::without_oblique_watermarks(segments).len()
        };
        assert_eq!(
            page("abcdefghij"),
            3,
            "as many oblique characters as upright keeps the page"
        );
        assert_eq!(
            page("abcdefghi"),
            2,
            "fewer oblique characters than upright drops the watermark"
        );
    }

    /// #4944: a vertical-writing span projects to a segment box no taller than its line, starting
    /// at the column top, instead of extending another column length upward past the page. ~keep
    #[test]
    fn vertical_span_projection_keeps_the_box_at_its_start_with_a_line_height() {
        let mut span = xberg_native_pdf::layout::TextSpan {
            text: "αβγδεζηθι".to_string(),
            bbox: xberg_native_pdf::geometry::Rect::new(440.0, 480.0, 20.0, 240.0),
            font_size: 20.0,
            wmode: 1,
            ..Default::default()
        };
        let segment = super::project_flat_painted_span(&span);
        assert_eq!(segment.x, 440.0);
        assert_eq!(segment.y, 720.0);
        assert_eq!(segment.baseline_y, 720.0);
        assert_eq!(segment.height, 20.0);
        assert_eq!(segment.y + segment.height, 740.0);

        span.wmode = 0;
        let horizontal = super::project_flat_painted_span(&span);
        assert_eq!(horizontal.y, 480.0);
        assert_eq!(horizontal.height, 240.0);
    }

    /// The text hierarchy's span path drops an untagged diagonal watermark, and keeps it when the
    /// content filter includes watermarks.
    #[test]
    fn final_spans_drop_an_untagged_diagonal_watermark_unless_watermarks_are_kept() {
        let spans = || {
            let mut watermark = text_span("SYNTHETIC - NOT A REAL BANK STATEMENT", 64.0, 187.0, 600.0);
            watermark.font_size = 30.0;
            watermark.rotation_degrees = 45.0;
            let body = |text: &str, y: f32| {
                let mut span = text_span(text, 36.0, y, 140.0);
                span.font_size = 8.0;
                span
            };
            vec![
                body("Narration", 766.0),
                body("ATM WDL 62144121", 748.0),
                body("CARD PAYMENT PALM MART LAGOS NG", 730.0),
                watermark,
            ]
        };
        let texts = |artifacts: ArtifactRetention| -> Vec<String> {
            super::project_final_spans(
                spans(),
                &std::collections::HashMap::new(),
                artifacts,
                super::ScriptGeometry::Flatten,
            )
            .into_iter()
            .map(|segment| segment.text)
            .collect()
        };

        assert_eq!(
            texts(ArtifactRetention::default()),
            ["Narration", "ATM WDL 62144121", "CARD PAYMENT PALM MART LAGOS NG"]
        );
        let keep = ArtifactRetention::from_content_filter(Some(&crate::core::config::ContentFilterConfig {
            include_watermarks: true,
            ..Default::default()
        }));
        assert_eq!(texts(keep).len(), 4);
    }

    #[test]
    fn page_of_only_oblique_text_keeps_it() {
        let segments = vec![rotated(seg("Rotated poster title", 100.0, 100.0, 30.0, true), 30.0)];
        assert_eq!(super::without_oblique_watermarks(segments).len(), 1);
    }

    fn seg(text: &str, x: f32, y: f32, font_size: f32, is_bold: bool) -> SegmentData {
        SegmentData {
            vertical_writing: false,
            text: text.to_string(),
            x,
            y,
            width: text.len() as f32 * font_size * 0.5,
            height: font_size,
            font_size,
            is_bold,
            is_italic: false,
            is_monospace: false,
            baseline_y: y,
            rotation_degrees: 0.0,
            assigned_role: None,
            ocr_heading_spans: None,
            heading_text: None,
            ink_extent: None,
            text_style: None,
            inferred_space_offsets: Vec::new(),
        }
    }

    fn positioned_span(text: &str, x: f32, y: f32, width: f32, font_size: f32, char_x_offsets: Vec<f32>) -> TextSpan {
        TextSpan {
            char_x_offsets,
            ..super::test_spans::span(text, x, y, width, font_size)
        }
    }

    #[test]
    fn leading_word_advance_sums_the_origins_of_the_first_word_and_its_space() {
        let span = positioned_span("ab cd", 0.0, 0.0, 25.0, 10.0, vec![0.0, 5.0, 10.0, 17.0, 22.0]);
        assert_eq!(super::leading_word_advance(&span), Some((10.0, 7.0)));
    }

    #[test]
    fn leading_word_advance_skips_leading_blanks_and_falls_back_to_char_widths() {
        let mut span = positioned_span(" ab c", 0.0, 0.0, 12.0, 10.0, vec![]);
        span.char_widths = vec![2.0, 3.0, 3.0, 2.0, 3.0];
        assert_eq!(super::leading_word_advance(&span), Some((6.0, 2.0)));
    }

    #[test]
    fn leading_word_advance_is_none_without_a_space_or_glyph_advances() {
        let one_word = positioned_span("abc", 0.0, 0.0, 15.0, 10.0, vec![0.0, 5.0, 10.0]);
        assert_eq!(super::leading_word_advance(&one_word), None);
        let unmeasured = positioned_span("ab cd", 0.0, 0.0, 25.0, 10.0, vec![]);
        assert_eq!(super::leading_word_advance(&unmeasured), None);
    }

    #[test]
    fn projected_segment_carries_the_leading_word_advance_of_its_span() {
        let span = positioned_span("ab cd", 0.0, 0.0, 25.0, 10.0, vec![0.0, 5.0, 10.0, 17.0, 22.0]);
        let segment =
            super::project_final_span(span, &std::collections::HashMap::new(), super::ScriptGeometry::Flatten);
        assert_eq!(segment.leading_word_advance(), Some((10.0, 7.0)));
    }

    #[test]
    fn leading_word_advance_is_none_when_the_space_is_the_last_glyph() {
        let trailing = positioned_span("ab ", 0.0, 0.0, 15.0, 10.0, vec![0.0, 5.0, 10.0]);
        assert_eq!(super::leading_word_advance(&trailing), None);
        let mut widths = positioned_span("ab ", 0.0, 0.0, 15.0, 10.0, vec![]);
        widths.char_widths = vec![5.0, 5.0, f32::NAN];
        assert_eq!(super::leading_word_advance(&widths), None);
    }

    #[test]
    fn should_interleave_internal_and_suffix_subscripts_from_character_geometry() {
        let base = positioned_span("H SO", 100.0, 200.0, 20.0, 10.0, vec![100.0, 105.0, 110.0, 115.0]);
        let trailing = positioned_span(" solution", 125.0, 200.0, 40.0, 10.0, vec![]);
        let subscript_two = positioned_span("2", 105.0, 198.4, 3.0, 6.7, vec![105.0]);
        let subscript_four = positioned_span("4", 120.0, 198.4, 3.0, 6.7, vec![120.0]);

        let repaired = super::rejoin_inline_scripts(vec![base, trailing, subscript_two, subscript_four]);
        let texts: Vec<_> = repaired.iter().map(|span| span.text.as_str()).collect();

        assert_eq!(texts, ["H", "2", " SO", "4", " solution"]);
        assert_eq!(repaired[1].bbox.y, 198.4);
        assert_eq!(repaired[1].font_size, 6.7);
        assert_eq!(repaired[2].bbox.y, 200.0);
        assert_eq!(repaired[2].font_size, 10.0);
        assert_eq!(repaired[3].bbox.y, 198.4);
        assert_eq!(repaired[3].font_size, 6.7);
    }

    #[test]
    fn should_use_complete_character_widths_when_origins_are_unavailable() {
        let mut base = positioned_span("H SO", 100.0, 200.0, 20.0, 10.0, vec![]);
        base.char_widths = vec![4.5, 4.5, 4.5, 4.5];
        let trailing = positioned_span(" solution", 125.0, 200.0, 40.0, 10.0, vec![]);
        let subscript = positioned_span("2", 105.0, 198.4, 3.0, 6.7, vec![105.0]);

        let repaired = super::rejoin_inline_scripts(vec![base, trailing, subscript]);
        let texts: Vec<_> = repaired.iter().map(|span| span.text.as_str()).collect();

        assert_eq!(texts, ["H", "2", " SO", " solution"]);
    }

    #[test]
    fn should_keep_adjacent_same_baseline_unit_suffix_inline() {
        let base = positioned_span("A/cm", 100.0, 200.0, 20.0, 10.0, vec![]);
        let exponent = positioned_span("2", 120.1, 200.0, 3.0, 6.7, vec![120.1]);
        let closing = positioned_span(")", 123.2, 200.0, 3.0, 10.0, vec![123.2]);

        let repaired = super::rejoin_inline_scripts(vec![base, exponent, closing]);
        let texts: Vec<_> = repaired.iter().map(|span| span.text.as_str()).collect();

        assert_eq!(texts, ["A/cm2", ")"]);
        assert_eq!(repaired[0].font_size, 10.0);
    }

    #[test]
    fn should_preserve_native_order_when_internal_character_offsets_are_missing() {
        let base = positioned_span("H SO", 100.0, 200.0, 20.0, 10.0, vec![]);
        let trailing = positioned_span(" solution", 125.0, 200.0, 40.0, 10.0, vec![]);
        let subscript = positioned_span("2", 105.0, 198.4, 3.0, 6.7, vec![105.0]);

        let repaired = super::rejoin_inline_scripts(vec![base, trailing, subscript]);
        let texts: Vec<_> = repaired.iter().map(|span| span.text.as_str()).collect();

        assert_eq!(texts, ["H SO", " solution", "2"]);
        assert_eq!(repaired[2].font_size, 6.7);
    }

    #[test]
    fn should_preserve_native_order_for_non_strict_character_geometry() {
        for mut base in [
            positioned_span("H SO", 100.0, 200.0, 20.0, 10.0, vec![100.0, 105.0, 105.0, 115.0]),
            positioned_span("H SO", 100.0, 200.0, 20.0, 10.0, vec![]),
        ] {
            if base.char_x_offsets.is_empty() {
                base.char_widths = vec![5.0, 0.0, 5.0, 5.0];
            }
            let trailing = positioned_span(" solution", 125.0, 200.0, 40.0, 10.0, vec![]);
            let subscript = positioned_span("2", 105.0, 198.4, 3.0, 6.7, vec![105.0]);

            let repaired = super::rejoin_inline_scripts(vec![base, trailing, subscript]);
            assert_eq!(
                repaired.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
                ["H SO", " solution", "2"]
            );
        }
    }

    #[test]
    fn should_not_join_separate_same_baseline_table_cells() {
        let label = positioned_span("Total", 100.0, 200.0, 25.0, 10.0, vec![]);
        let cell = positioned_span("2", 150.0, 200.0, 3.0, 6.7, vec![150.0]);

        let repaired = super::rejoin_inline_scripts(vec![label, cell]);

        assert_eq!(repaired.len(), 2);
        assert_eq!(repaired[1].font_size, 6.7);
    }

    #[test]
    fn should_return_original_allocation_when_no_scripts_attach() {
        let spans = vec![
            positioned_span("alpha", 10.0, 20.0, 25.0, 10.0, vec![0.0, 5.0, 10.0, 15.0, 20.0]),
            positioned_span("beta", 40.0, 20.0, 20.0, 10.0, vec![0.0, 5.0, 10.0, 15.0]),
        ];
        let original_allocation = spans.as_ptr();

        let repaired = super::rejoin_inline_scripts(spans);

        assert_eq!(repaired.as_ptr(), original_allocation);
        assert_eq!(repaired.len(), 2);
        assert_eq!(repaired[0].text, "alpha");
        assert_eq!(repaired[1].text, "beta");
    }

    #[test]
    fn should_not_reorder_rotated_vertical_or_rtl_spans() {
        for configure in [
            |span: &mut TextSpan| span.rotation_degrees = 90.0,
            |span: &mut TextSpan| span.wmode = 1,
            |span: &mut TextSpan| span.rtl_draw_logical = true,
        ] {
            let mut base = positioned_span("H SO", 100.0, 200.0, 20.0, 10.0, vec![100.0, 105.0, 110.0, 115.0]);
            configure(&mut base);
            let trailing = positioned_span(" solution", 125.0, 200.0, 40.0, 10.0, vec![]);
            let subscript = positioned_span("2", 105.0, 198.4, 3.0, 6.7, vec![105.0]);

            let repaired = super::rejoin_inline_scripts(vec![base, trailing, subscript]);
            let texts: Vec<_> = repaired.iter().map(|span| span.text.as_str()).collect();

            assert_eq!(texts, ["H SO", " solution", "2"]);
        }
    }

    #[test]
    fn should_bound_and_normalize_text_rise_against_base_font() {
        let base = positioned_span("Unit", 100.0, 200.0, 20.0, 10.0, vec![]);
        let separator = positioned_span(" tail", 130.0, 200.0, 20.0, 10.0, vec![]);
        let mut insufficient_rise = positioned_span("2", 120.1, 200.0, 3.0, 6.7, vec![120.1]);
        insufficient_rise.text_rise = 0.1;
        let unrepaired = super::rejoin_inline_scripts(vec![base.clone(), separator.clone(), insufficient_rise]);
        assert_eq!(
            unrepaired.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
            ["Unit", " tail", "2"]
        );

        let mut normalized_rise = positioned_span("2", 120.1, 200.0, 3.0, 6.7, vec![120.1]);
        normalized_rise.text_rise = 0.15;
        let repaired = super::rejoin_inline_scripts(vec![base.clone(), separator.clone(), normalized_rise]);
        assert_eq!(
            repaired.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
            ["Unit", "2", " tail"]
        );

        let mut distant = positioned_span("2", 120.1, 195.0, 3.0, 6.7, vec![120.1]);
        distant.text_rise = 0.3;
        let bounded = super::rejoin_inline_scripts(vec![base, separator, distant]);
        assert_eq!(
            bounded.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
            ["Unit", " tail", "2"]
        );
    }

    #[test]
    fn should_never_attach_or_leak_artifact_spans() {
        let base = positioned_span("Unit", 100.0, 200.0, 20.0, 10.0, vec![]);
        let mut artifact_script = positioned_span("2", 120.1, 198.4, 3.0, 6.7, vec![120.1]);
        artifact_script.artifact_type = Some(xberg_native_pdf::extractors::text::ArtifactType::Layout);
        let repaired = super::rejoin_inline_scripts(vec![base, artifact_script]);
        assert_eq!(repaired[0].text, "Unit");
        assert_eq!(repaired[1].text, "2");
        assert!(repaired[1].artifact_type.is_some());

        let mut artifact_base = positioned_span("Unit", 100.0, 200.0, 20.0, 10.0, vec![]);
        artifact_base.artifact_type = Some(xberg_native_pdf::extractors::text::ArtifactType::Layout);
        let script = positioned_span("2", 120.1, 198.4, 3.0, 6.7, vec![120.1]);
        let repaired = super::rejoin_inline_scripts(vec![artifact_base, script]);
        assert_eq!(repaired.len(), 2);
        assert!(repaired[0].artifact_type.is_some());
    }

    #[test]
    fn should_choose_nearest_baseline_then_nearest_native_base() {
        let closer_old = positioned_span("Old", 100.0, 199.0, 20.0, 10.0, vec![]);
        let farther_recent = positioned_span("New", 100.0, 200.0, 20.0, 10.0, vec![]);
        let script = positioned_span("2", 120.1, 197.5, 3.0, 6.7, vec![120.1]);
        let repaired = super::rejoin_inline_scripts(vec![closer_old, farther_recent, script]);
        assert_eq!(
            repaired.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
            ["Old", "2", "New"]
        );

        let old_tie = positioned_span("Old", 100.0, 200.0, 20.0, 10.0, vec![]);
        let recent_tie = positioned_span("New", 100.0, 200.0, 20.0, 10.0, vec![]);
        let script = positioned_span("2", 120.1, 198.4, 3.0, 6.7, vec![120.1]);
        let repaired = super::rejoin_inline_scripts(vec![old_tie, recent_tie, script]);
        assert_eq!(
            repaired.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
            ["Old", "New", "2"]
        );
    }

    #[test]
    fn should_not_attach_to_a_span_that_is_already_a_script() {
        let base = positioned_span("A", 100.0, 200.0, 10.0, 10.0, vec![]);
        let script_base = positioned_span("b", 110.1, 198.4, 3.0, 6.7, vec![110.1]);
        let nested_script = positioned_span("c", 113.2, 197.2, 2.0, 4.2, vec![113.2]);
        let repaired = super::rejoin_inline_scripts(vec![base, script_base, nested_script]);
        assert_eq!(
            repaired.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
            ["A", "b", "c"]
        );
    }

    #[test]
    fn should_normalize_hierarchy_metadata_to_the_base() {
        let mut base = positioned_span("H SO", 100.0, 200.0, 20.0, 10.0, vec![100.0, 105.0, 110.0, 115.0]);
        base.font_name = "BaseFont".into();
        base.font_weight = xberg_native_pdf::layout::text_block::FontWeight::Bold;
        base.is_italic = true;
        base.is_monospace = true;
        base.mcid = Some(7);
        base.heading_level = Some(2);
        let script = positioned_span("2", 105.0, 198.4, 3.0, 6.7, vec![105.0]);

        let repaired = super::rejoin_inline_scripts(vec![base, script]);
        let normalized = &repaired[1];
        assert_eq!(normalized.font_name, "BaseFont");
        assert_eq!(
            normalized.font_weight,
            xberg_native_pdf::layout::text_block::FontWeight::Bold
        );
        assert!(normalized.is_italic);
        assert!(normalized.is_monospace);
        assert_eq!(normalized.mcid, Some(7));
        assert_eq!(normalized.heading_level, Some(2));
        assert_eq!(normalized.text_rise, 0.0);
    }

    #[test]
    fn should_collapse_exact_redrawn_duplicate() {
        let out = super::dedupe_redrawn_segments(vec![
            seg("Duplicated", 72.0, 700.0, 14.0, false),
            seg("Duplicated", 72.0, 700.0, 14.0, false),
        ]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].text, "Duplicated");
    }

    #[test]
    fn should_collapse_shifted_duplicate_and_absorb_bold_and_size() {
        let out = super::dedupe_redrawn_segments(vec![
            seg("Weight", 72.0, 650.0, 14.0, false),
            seg("Weight", 72.6, 649.5, 15.0, true),
        ]);
        assert_eq!(out.len(), 1);
        assert!(out[0].is_bold, "double-draw bold signal must be kept");
        assert_eq!(out[0].font_size, 15.0, "larger draw wins the size signal");
    }

    #[test]
    fn should_collapse_issue_1114_shift_variants() {
        let out = super::dedupe_redrawn_segments(vec![
            seg("Horizontal shift", 117.6, 237.0, 18.0, false),
            seg("Horizontal shift", 123.3, 237.0, 18.0, false),
            seg("Vertical shift", 117.6, 187.1, 18.0, false),
            seg("Vertical shift", 117.6, 183.4, 18.0, false),
        ]);
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn should_keep_identical_digits_in_adjacent_table_cells() {
        let out = super::dedupe_redrawn_segments(vec![
            seg("1", 100.0, 500.0, 10.0, false),
            seg("1", 106.0, 500.0, 10.0, false),
            seg("1", 100.0, 488.0, 10.0, false),
        ]);
        assert_eq!(out.len(), 3, "adjacent identical table cells are real text");
    }

    #[test]
    fn should_keep_repeated_word_at_distinct_position() {
        let out = super::dedupe_redrawn_segments(vec![
            seg("total", 72.0, 700.0, 10.0, false),
            seg("total", 140.0, 700.0, 10.0, false),
            seg("total", 72.0, 640.0, 10.0, false),
        ]);
        assert_eq!(out.len(), 3, "same word at different positions is real text");
    }

    #[test]
    fn should_keep_different_text_at_same_position() {
        let out = super::dedupe_redrawn_segments(vec![
            seg("a", 72.0, 700.0, 10.0, false),
            seg("b", 72.0, 700.0, 10.0, false),
        ]);
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn should_keep_repeated_prices_in_separate_rotated_rows() {
        for rotation in [90.0_f32, 270.0, 80.0] {
            let mut first = seg("50,000.00", 300.0, 200.0, 10.0, false);
            first.rotation_degrees = rotation;
            let mut second = first.clone();
            let (sin, cos) = rotation.to_radians().sin_cos();
            // second row: one 12pt line pitch along the cross axis (-sin, cos)
            second.x += -sin * 12.0;
            second.y += cos * 12.0;

            let out = super::dedupe_redrawn_segments(vec![first.clone(), second]);
            assert_eq!(out.len(), 2, "rotation {rotation}: distinct rows must both survive");

            let mut overlay = first.clone();
            overlay.x += 0.4;
            overlay.y += 0.3;
            let out = super::dedupe_redrawn_segments(vec![first, overlay]);
            assert_eq!(out.len(), 1, "rotation {rotation}: a real overlay still collapses");
        }
    }

    #[test]
    fn should_keep_identical_text_in_different_rotation_frames() {
        let upright = seg("label", 100.0, 200.0, 10.0, false);
        let mut rotated = upright.clone();
        rotated.rotation_degrees = 90.0;

        let out = super::dedupe_redrawn_segments(vec![upright, rotated]);

        assert_eq!(out.len(), 2);
    }

    /// One page whose structure tree tags MCIDs 0-2 with `heading` and MCID 3 as `/P`.
    fn tagged_headings_pdf(mark_info: &str, heading: &str) -> Vec<u8> {
        let content = b"BT /F1 12 Tf\n\
            /H1 <</MCID 0>> BDC 1 0 0 1 72 700 Tm (One) Tj EMC\n\
            /H1 <</MCID 1>> BDC 1 0 0 1 72 650 Tm (Two) Tj EMC\n\
            /H1 <</MCID 2>> BDC 1 0 0 1 72 600 Tm (Three) Tj EMC\n\
            /P <</MCID 3>> BDC 1 0 0 1 72 550 Tm (Body) Tj EMC\n\
            ET\n";
        let kids = (0..3)
            .map(|mcid| format!("<< /Type /StructElem /S /{heading} /Pg 3 0 R /K {mcid} >>"))
            .collect::<Vec<_>>()
            .join(" ");
        let objects = [
            format!("<< /Type /Catalog /Pages 2 0 R /MarkInfo {mark_info} /StructTreeRoot 5 0 R >>"),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 7 0 R >> >> \
             /Contents 4 0 R /StructParents 0 >>"
                .to_string(),
            format!(
                "<< /Length {} >>\nstream\n{}\nendstream",
                content.len(),
                String::from_utf8_lossy(content)
            ),
            "<< /Type /StructTreeRoot /K [6 0 R] >>".to_string(),
            format!("<< /Type /StructElem /S /Document /K [{kids} << /Type /StructElem /S /P /Pg 3 0 R /K 3 >>] >>"),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string(),
        ];
        let mut pdf = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (index, body) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", index + 1).as_bytes());
        }
        let xref = pdf.len();
        pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
        for offset in offsets {
            pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );
        pdf
    }

    #[test]
    fn structure_roles_reuse_the_document_structure_content() {
        let document = NativeDocument::open_bytes(&tagged_headings_pdf("<< /Marked true >>", "H1")).unwrap();
        let roles = super::structure_tree_page_roles(&document)
            .unwrap()
            .expect("a reliable tree with three headings yields roles");
        assert_eq!(
            roles[0],
            std::collections::HashMap::from([(0, Some(1)), (1, Some(1)), (2, Some(1)), (3, None)])
        );

        let shared = document.doc.structure_page_content().unwrap();
        let heading_content = super::reliable_heading_content(&document).unwrap();
        assert!(
            std::sync::Arc::ptr_eq(&shared, &heading_content),
            "the heading pass parsed or traversed the structure tree again"
        );
    }

    #[test]
    fn structure_roles_fall_back_for_suspect_or_heading_poor_trees() {
        for (mark_info, heading) in [
            ("<< /Marked true /Suspects true >>", "H1"),
            ("<< /Marked false >>", "H1"),
            ("<< /Marked true >>", "P"),
        ] {
            let document = NativeDocument::open_bytes(&tagged_headings_pdf(mark_info, heading)).unwrap();
            assert!(
                document.doc.structure_page_content().is_some(),
                "{mark_info} {heading}: the fixture tree must parse"
            );
            assert!(
                super::structure_tree_page_roles(&document).unwrap().is_none(),
                "{mark_info} {heading}: must fall back to font-size clustering"
            );
        }
    }

    /// Reads twelve pages on one thread, so in page order, running `act` inside the read of the
    /// fourth. Returns the result and the number of pages read.
    #[cfg(not(target_arch = "wasm32"))]
    fn read_twelve_pages(
        token: &crate::cancellation::CancellationToken,
        act: impl Fn() + Sync + Send,
    ) -> (crate::pdf::error::Result<Vec<usize>>, usize) {
        let visits = std::sync::atomic::AtomicUsize::new(0);
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .expect("build a one-thread pool");
        let result = pool.install(|| {
            super::read_pages(12, Some(token), |page| {
                visits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if page == 3 {
                    act();
                }
                Ok(page + 1)
            })
        });
        (result, visits.into_inner())
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_cancelled_page_read_fails_and_reads_no_further_page() {
        let token = crate::cancellation::CancellationToken::new();

        let (result, visits) = read_twelve_pages(&token, || token.cancel());

        assert!(matches!(result, Err(crate::pdf::error::PdfError::Cancelled)));
        assert_eq!(visits, 4);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_stopped_page_read_keeps_the_pages_read_and_records_the_cut() {
        let token = crate::cancellation::CancellationToken::new();

        let (result, visits) = read_twelve_pages(&token, || token.request_stop());

        assert_eq!(
            result.expect("a stop is not an error"),
            vec![1, 2, 3, 4, 0, 0, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(visits, 4);
        assert!(token.cut_short_by_time_limit());
        assert_eq!(token.first_unread_page(), None);
    }

    /// Runs in a child process. While the scoped subscriber is the only live dispatcher,
    /// tracing-core resolves a callsite's interest from the registering thread's default alone, so
    /// a sibling test that first reaches `xberg.pdf.page_read` on a subscriber-less thread
    /// caches it as `never` for the whole process and the capture records no page spans.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn read_pages_opens_each_page_span_under_the_callers_span() {
        const CHILD_VARIABLE: &str = "XBERG_READ_PAGES_SPAN_PARENT_CHILD";
        let module = module_path!().strip_prefix("xberg::").expect("crate module prefix");
        let test_name = format!("{module}::read_pages_opens_each_page_span_under_the_callers_span");
        if std::env::var(CHILD_VARIABLE).as_deref() == Ok(test_name.as_str()) {
            read_pages_page_spans_under_a_scoped_subscriber();
            return;
        }
        let output = std::process::Command::new(std::env::current_exe().expect("test executable"))
            .args(["--exact", &test_name, "--nocapture"])
            .env(CHILD_VARIABLE, &test_name)
            .output()
            .expect("isolated page span test");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success()
                && stdout.contains("running 1 test")
                && stdout.lines().any(|line| line == format!("test {test_name} ... ok"))
                && stdout.contains("test result: ok. 1 passed; 0 failed; 0 ignored;"),
            "the child must run exactly this test and pass:\n{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr),
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn read_pages_page_spans_under_a_scoped_subscriber() {
        use std::sync::{Arc, Mutex};
        use tracing_subscriber::layer::SubscriberExt;

        type Recorded = Vec<(String, Option<u64>)>;

        #[derive(Clone, Default)]
        struct PageSpans(Arc<Mutex<Recorded>>);

        impl<S> tracing_subscriber::Layer<S> for PageSpans
        where
            S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
        {
            fn on_new_span(
                &self,
                attrs: &tracing::span::Attributes<'_>,
                id: &tracing::span::Id,
                ctx: tracing_subscriber::layer::Context<'_, S>,
            ) {
                let parent = ctx.span(id).and_then(|span| span.parent()).map(|p| p.id().into_u64());
                self.0
                    .lock()
                    .unwrap()
                    .push((attrs.metadata().name().to_string(), parent));
            }
        }

        let capture = PageSpans::default();
        let _guard = tracing::subscriber::set_default(tracing_subscriber::registry().with(capture.clone()));
        let stage = tracing::debug_span!("stage");
        let stage_id = stage.id().expect("the stage span is enabled").into_u64();
        let pages = {
            let _entered = stage.enter();
            super::read_pages(4, None, Ok).unwrap()
        };

        assert_eq!(pages, vec![0, 1, 2, 3]);
        let recorded = capture.0.lock().unwrap();
        let page_spans: Vec<_> = recorded
            .iter()
            .filter(|(name, _)| name == "xberg.pdf.page_read")
            .collect();
        assert_eq!(page_spans.len(), 4);
        assert!(page_spans.iter().all(|(_, parent)| *parent == Some(stage_id)));
    }
}

//! Spatial table detection from PDF text layout.
//!
//! Implements table detection according to ISO 32000-1:2008 Section 5.2 (Coordinate Systems).
//! Uses X and Y coordinate clustering to identify table structure in PDFs that lack explicit
//! table markup in the structure tree.

use crate::geometry::Rect;

use crate::layout::text_block::TextSpan;
use crate::structure::table_extractor::{Table, TableCell, TableRow, span_text_for_cell};
use crate::text::cjk_ranges::{is_spatial_prose_cjk, suppress_table_cell_space};
use std::collections::HashMap;

mod fill_backgrounds;
mod filled_cells;
mod header_bands;
mod painted_double_rule_grid;
mod source_headers;
mod source_spanned_rows;
mod value_gutters;

/// Disjoint-set (union-find) with path compression.
struct UnionFind {
    parent: Vec<usize>,
}

impl UnionFind {
    fn new(n: usize) -> Self {
        Self {
            parent: (0..n).collect(),
        }
    }

    fn find(&mut self, i: usize) -> usize {
        let mut curr = i;
        while self.parent[curr] != curr {
            self.parent[curr] = self.parent[self.parent[curr]];
            curr = self.parent[curr];
        }
        curr
    }

    fn union(&mut self, i: usize, j: usize) {
        let ri = self.find(i);
        let rj = self.find(j);
        if ri != rj {
            self.parent[ri] = rj;
        }
    }

    fn groups(&mut self) -> HashMap<usize, Vec<usize>> {
        let mut result: HashMap<usize, Vec<usize>> = HashMap::new();
        for i in 0..self.parent.len() {
            let root = self.find(i);
            result.entry(root).or_default().push(i);
        }
        result
    }
}

/// Strategy for detecting table boundaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum TableStrategy {
    /// Use only vector lines to define boundaries.
    #[serde(rename = "lines")]
    Lines,
    /// Use only text alignment to define boundaries.
    #[serde(rename = "text")]
    Text,
    /// Use both text and lines (hybrid approach).
    #[default]
    #[serde(rename = "both")]
    Both,
}

/// Configuration for spatial table detection.
#[derive(Debug, Clone, PartialEq)]
pub struct TableDetectionConfig {
    /// Whether table detection is enabled.
    pub enabled: bool,
    /// Strategy for horizontal boundary detection.
    pub horizontal_strategy: TableStrategy,
    /// Strategy for vertical boundary detection.
    pub vertical_strategy: TableStrategy,
    /// X-coordinate tolerance for column grouping.
    pub column_tolerance: f32,
    /// Y-coordinate tolerance for row grouping.
    pub row_tolerance: f32,
    /// Minimum number of cells required for a valid table.
    pub min_table_cells: usize,
    /// Minimum number of columns required for a valid table.
    pub min_table_columns: usize,
    /// Ratio of regular rows required for a valid table structure.
    pub regular_row_ratio: f32,
    /// Maximum number of columns allowed before rejecting as false positive.
    pub max_table_columns: usize,
    /// Merge threshold for post-clustering column merge pass.
    /// Adjacent columns whose centers are within this distance are merged.
    pub column_merge_threshold: f32,
    /// Minimum gap between Y-range groups of vertical lines to trigger a cluster split.
    /// Default: 20.0. Use smaller values (e.g. 4.0) for strict mode, larger (e.g. 40.0)
    /// for relaxed mode where V-lines at mixed Y-ranges should stay together.
    pub v_split_gap: f32,
    /// Enable text-only spatial detection as a fallback when no ruling lines are found.
    ///
    /// When `true` and the page has no table-relevant paths (no ruling lines or
    /// rectangles), the detector falls through to `detect_tables_from_spans_column_aware`
    /// rather than returning an empty result.  This is the right default for structured
    /// output callers (`to_markdown`, `to_html`) that explicitly want tabular layout
    /// and is also relied on by the public `extract_tables` API for line-less PDFs.
    /// Set to `false` from callers that want the conservative
    /// "no ruling lines → no tables" behaviour (e.g. plain-text extraction paths
    /// that explicitly opt out — see `extract_page_tables`).
    ///
    /// False-positive prose / TOC / underline tables that this default would
    /// previously have surfaced are filtered post-detection by the
    /// `looks_like_prose_table` shape gate and a ≥ 3-row evidence requirement
    /// on text-only and h-rule paths.
    ///
    /// Default: `true`.
    pub text_fallback: bool,
}

/// Column cap of the default and bordered detection configurations.
pub const DEFAULT_MAX_TABLE_COLUMNS: usize = 15;

impl Default for TableDetectionConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            horizontal_strategy: TableStrategy::Both,
            vertical_strategy: TableStrategy::Both,
            column_tolerance: 15.0,
            row_tolerance: 2.8,
            min_table_cells: 4,
            min_table_columns: 2,
            regular_row_ratio: 0.3,
            max_table_columns: DEFAULT_MAX_TABLE_COLUMNS,
            column_merge_threshold: 25.0,
            v_split_gap: 20.0,
            text_fallback: true,
        }
    }
}

impl TableDetectionConfig {
    /// Create a strict table detection configuration.
    pub fn strict() -> Self {
        Self {
            enabled: true,
            horizontal_strategy: TableStrategy::Lines,
            vertical_strategy: TableStrategy::Lines,
            column_tolerance: 2.0,
            row_tolerance: 1.0,
            min_table_cells: 6,
            min_table_columns: 3,
            regular_row_ratio: 0.8,
            max_table_columns: 12,
            column_merge_threshold: 10.0,
            v_split_gap: 4.0,
            text_fallback: true,
        }
    }

    /// Create a relaxed table detection configuration.
    pub fn relaxed() -> Self {
        Self {
            enabled: true,
            horizontal_strategy: TableStrategy::Text,
            vertical_strategy: TableStrategy::Text,
            column_tolerance: 10.0,
            row_tolerance: 5.0,
            min_table_cells: 4,
            min_table_columns: 2,
            regular_row_ratio: 0.3,
            max_table_columns: 20,
            column_merge_threshold: 30.0,
            v_split_gap: 40.0,
            text_fallback: true,
        }
    }
}

/// Validate that an extracted table is not a false positive.
///
/// Rejects:
/// - Tables with too many empty cells (> 60%).
/// - 2-column tables that contain a **continuation-row signature**: any
///   row whose left-hand cell is empty while the right-hand cell is
///   non-empty. Product data sheets draw faint cell backgrounds behind
///   label/value rows, which the spatial detector can cluster into tiny
///   2-column tables; when the right-hand value wraps onto a second line,
///   the continuation row leaves an empty left-hand label cell beside
///   the wrapped value text. This exact shape is a reliable false-positive
///   signal. Sparse 2-column tables with *legitimately* missing right-hand
///   values (e.g. "Fax: ", "N/A" rows) are NOT rejected by this rule.
fn is_valid_table(table: &Table) -> bool {
    if table.rows.is_empty() || table.col_count == 0 {
        tracing::debug!(
            check = "is_valid_table",
            reason = "empty",
            rows = table.rows.len(),
            cols = table.col_count,
            bbox = ?table.bbox,
            "table candidate rejected"
        );
        return false;
    }

    let total_cells = table.rows.len() * table.col_count;
    let empty_cells = table
        .rows
        .iter()
        .flat_map(|r| &r.cells)
        .filter(|c| c.text.trim().is_empty())
        .count();
    let empty_ratio = empty_cells as f32 / total_cells.max(1) as f32;

    if empty_ratio > 0.6 {
        tracing::debug!(
            check = "is_valid_table",
            reason = "empty_ratio",
            empty_ratio,
            limit = 0.6,
            rows = table.rows.len(),
            cols = table.col_count,
            bbox = ?table.bbox,
            "table candidate rejected"
        );
        return false;
    }

    if table.col_count == 2 {
        let continuation_row = table.rows.iter().position(|r| {
            r.cells.len() == 2 && r.cells[0].text.trim().is_empty() && !r.cells[1].text.trim().is_empty()
        });
        if let Some(row) = continuation_row {
            tracing::debug!(
                check = "is_valid_table",
                reason = "two_column_continuation_row",
                row,
                rows = table.rows.len(),
                bbox = ?table.bbox,
                "table candidate rejected"
            );
            return false;
        }
    }

    true
}

/// Additional gate applied to SPATIAL-only table detection (no explicit
/// lines/rulings): reject "word-per-cell" false positives where a
/// paragraph's visual gaps accidentally align into columns.
///
/// Signature: >=5 columns AND >70% of non-empty cells contain only a
/// single word. Real data tables have multi-word labels, numeric values,
/// or dense content; a paragraph mis-read as a table reads as a sentence
/// when the cells are concatenated.
///
/// This gate is NOT applied when rulings/lines define the table — in
/// that case the author explicitly marked the structure and we trust it
/// even if cells are single-character (census forms, sparse grids).
fn passes_spatial_quality_gate(table: &Table) -> bool {
    if table.col_count < 5 {
        return true;
    }
    let non_empty: Vec<&str> = table
        .rows
        .iter()
        .flat_map(|r| &r.cells)
        .map(|c| c.text.trim())
        .filter(|t| !t.is_empty())
        .collect();
    if non_empty.is_empty() {
        return true;
    }
    // A genuine numeric data table (financial / metrics slides) is legitimately
    // almost all single tokens — every cell is a *number* — so the generic
    // single-word prose gate below would wrongly reject it and flatten it into a
    // bold label plus run-on numbers. Bypass the gate
    // ONLY when the table is clearly numeric-DOMINATED (≥50% of non-empty cells
    // are data values). This is deliberately strict: number-heavy prose (an
    // academic page with inline citations/equations whose words happen to align
    // into columns) stays below 50% numeric and is still held to the prose gate,
    // so the bypass does not manufacture false tables. ~keep
    let data_values = non_empty.iter().filter(|t| is_data_value(t)).count();
    if data_values * 2 >= non_empty.len() {
        return true;
    }
    let single_word_count = non_empty.iter().filter(|t| t.split_whitespace().count() <= 1).count();
    let ratio = single_word_count as f32 / non_empty.len() as f32;
    ratio <= 0.7
}

/// A numeric / data value token: digits plus the usual numeric punctuation
/// (decimal point, thousands comma, percent, sign, currency). Requires at least
/// one digit so a bare `+` or `$` is not treated as data. Used so numeric-table
/// cells do not read as prose fragments in the spatial quality gate.
fn is_data_value(t: &str) -> bool {
    !t.is_empty()
        && t.chars().any(|c| c.is_ascii_digit())
        && t.chars().all(|c| {
            c.is_ascii_digit()
                || matches!(
                    c,
                    '.' | ',' | '%' | '+' | '-' | '\u{2212}' | '$' | '\u{20AC}' | '\u{00A3}'
                )
        })
}

/// Reject a spatial (no-rulings) "table" whose rows are wrapped paragraph
/// lines — a flowing prose page (heading + body paragraph + footer) whose
/// inter-word gaps coincidentally aligned into columns.
///
/// Signature: at least one row, when its non-empty cells are concatenated
/// left-to-right, crosses a SENTENCE boundary mid-row — an alphanumeric
/// character, a sentence terminator, a space, then a new word (e.g. "...to
/// 23,500. Stockout rate..."). Real data-table rows hold values/labels, not
/// running sentences that span a terminator into the next clause, so this
/// almost never fires on genuine tables. Only applied to spatial tables (the
/// caller is the no-rulings path); ruled tables are author-marked and
/// trusted.
///
/// Case is checked via the Unicode general category (`char::is_uppercase` /
/// `is_lowercase`), not ASCII-only, so cased non-Latin scripts (Greek,
/// Cyrillic, Armenian, …) get the same "new sentence starts with a capital"
/// signal Latin does. Scripts with no case distinction at all (Bengali,
/// Devanagari, …) can't use that signal, so their sentence-final danda
/// (`।`, `॥`) is instead treated as a terminator in its own right: a danda
/// followed by a space and another letter mid-row is itself the
/// discriminator, since a genuine data cell doesn't embed a sentence stop
/// followed by more prose in the same row.
fn looks_like_prose_paragraph(table: &Table) -> bool {
    const CASELESS_TERMINATORS: [char; 2] = ['।', '॥'];

    for row in &table.rows {
        let joined = row
            .cells
            .iter()
            .map(|c| c.text.trim())
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let chars: Vec<char> = joined.chars().collect();
        for i in 0..chars.len() {
            // Cased terminator: the exact prior-release strict signature — a
            // lowercase/digit, then `.`/`!`/`?`, then space + capital +
            // lowercase (a genuine new sentence). Kept ASCII with immediate
            // neighbours on purpose: broadening it (any alphanumeric before,
            // skip-spaces, Unicode case) over-rejected genuine data tables
            // whose cells contain abbreviations or capitalised codes ("Fig.
            // 3", "Dr. Smith", "A. Test") as prose. ~keep
            if matches!(chars[i], '.' | '!' | '?')
                && i >= 1
                && (chars[i - 1].is_ascii_lowercase() || chars[i - 1].is_ascii_digit())
                && i + 3 < chars.len()
                && chars[i + 1] == ' '
                && chars[i + 2].is_ascii_uppercase()
                && chars[i + 3].is_ascii_lowercase()
            {
                return true;
            }
            if CASELESS_TERMINATORS.contains(&chars[i]) {
                let Some(&prev) = chars[..i].iter().rev().find(|c| **c != ' ') else {
                    continue;
                };
                if !prev.is_alphanumeric() {
                    continue;
                }
                let mut after = chars[i + 1..].iter().copied().skip_while(|c| *c == ' ');
                if after.next().is_some_and(|c| c.is_alphabetic()) {
                    return true;
                }
            }
        }
    }

    // Punctuation-independent fallback: a wrapped-prose row whose column
    // break fell mid-clause carries no sentence terminator at all (a title
    // caption, a clause with no `.`/`!`/`?`), so the checks above miss it.
    // Real data-cell values are atomic (numbers, codes, capitalised labels)
    // and essentially never start with a lowercase letter; running-sentence
    // fragments frequently do ("text with", "a smaller", "on"). This mirrors
    // `looks_like_prose_table`'s per-cell signal in document.rs, but applies
    // PER ROW with no minimum cell count — that function's ≥10-cell floor
    // (needed there to avoid over-rejecting small genuine tables under a
    // table-wide ratio) is exactly what lets a small (2–3 row) fabricated
    // table slip through untested. A 2-cell floor plus a majority-of-row
    // requirement keeps ordinary short data rows (a units column, a coded
    // abbreviation) safe: those cells are numeric/capitalised, not lowercase
    // clause fragments, so they rarely cross the 50% bar even at n=2. ~keep
    for row in &table.rows {
        let cells: Vec<&str> = row
            .cells
            .iter()
            .map(|c| c.text.trim())
            .filter(|t| !t.is_empty())
            .collect();
        if cells.len() < 2 {
            continue;
        }
        let lower_starts = cells
            .iter()
            .filter(|c| c.chars().next().is_some_and(char::is_lowercase))
            .count();
        if lower_starts as f32 / cells.len() as f32 > 0.5 {
            return true;
        }
    }

    // Vertically-stacked single-character lines: a rotated axis label or
    // figure legend, drawn one glyph per line so its bbox flattens into the
    // page's normal (unrotated) column grid, reads as a cell whose text is
    // mostly 1-character lines joined by `\n` (e.g. "k\nc\no\nc\nE-Box" for a
    // vertically-drawn "clock"-style label). A genuine multi-line data cell
    // wraps at WORD boundaries — its lines hold whole words, not lone
    // letters — so this shape is essentially unique to misread rotated text. ~keep
    for row in &table.rows {
        for cell in &row.cells {
            let lines: Vec<&str> = cell.text.split('\n').map(str::trim).filter(|l| !l.is_empty()).collect();
            if lines.len() < 3 {
                continue;
            }
            let single_char_lines = lines.iter().filter(|l| l.chars().count() == 1).count();
            if single_char_lines as f32 / lines.len() as f32 > 0.5 {
                return true;
            }
        }
    }

    false
}

/// Reject a spatial (no-rulings) "table" that is actually CJK prose split into
/// columns by the wrap geometry of an unspaced script. CJK (Chinese, Japanese,
/// Korean Han/kana) writes without inter-word spaces, so wrapped prose lines
/// align into a grid the column detector mistakes for a table. A genuine CJK
/// data cell is short (a label or a number); a prose fragment is a long run of
/// ideographs/kana. Reject when any cell holds a run of `MIN_CJK_RUN` or more
/// consecutive CJK characters. Ruled / author-marked tables never reach here.
fn looks_like_cjk_prose(table: &Table) -> bool {
    const MIN_CJK_RUN: usize = 12;
    table.rows.iter().flat_map(|r| &r.cells).any(|c| {
        let mut run = 0usize;
        for ch in c.text.chars() {
            if is_spatial_prose_cjk(ch) {
                run += 1;
                if run >= MIN_CJK_RUN {
                    return true;
                }
            } else if !ch.is_whitespace() {
                run = 0;
            }
        }
        false
    })
}

/// Reject a spatial (no-rulings) "table" that is actually a bulleted list whose
/// markers and bodies aligned into columns. A genuine data table never carries
/// a cell that is *only* a bullet glyph; an untagged list rendered into two
/// columns (`• | Ship the API.`) does. Catches the structured-document
/// false-positive where a heading + bulleted list + prose are mis-fused into a
/// grid. Ruled / author-marked tables never reach this path.
fn looks_like_bulleted_list(table: &Table) -> bool {
    /// An unambiguous bullet glyph (never a legitimate data value).
    ///
    /// Deliberately a separate list from `xberg`'s `pdf::structure::list_marker::BULLET_GLYPHS`,
    /// which lives in the dependent crate and cannot be imported here. Keep the two in step when
    /// adding a glyph; the arrowheads were added for GH#1790, where an arrow-bullet list was read
    /// as a table. Widening only ever stops a list becoming a table, never the reverse. ~keep
    fn is_bullet_glyph(c: char) -> bool {
        matches!(
            c,
            '\u{2022}'
                | '\u{2023}'
                | '\u{2043}'
                | '\u{2219}'
                | '\u{25AA}'
                | '\u{25CF}'
                | '\u{25E6}'
                | '\u{00B7}'
                | '\u{2024}'
                | '\u{27A2}'
                | '\u{27A4}'
                | '\u{25BA}'
                | '\u{25B6}'
                | '\u{25CB}'
        )
    }
    fn is_list_item(t: &str) -> bool {
        let mut chars = t.chars();
        match chars.next() {
            Some(c) if is_bullet_glyph(c) => true,
            // A lone "*" cell is also a marker (but "*5" footnote-data is not). ~keep
            Some('*') => chars.next().is_none(),
            _ => false,
        }
    }
    table
        .rows
        .iter()
        .flat_map(|r| &r.cells)
        .filter(|c| !c.text.trim().is_empty())
        .any(|c| is_list_item(c.text.trim()))
}

/// Detect page column regions from an X-projection histogram of text spans.
///
/// Builds a histogram of horizontal coverage (2pt buckets), then identifies
/// runs of empty buckets as candidate column gutters.  Only gaps wider than
/// 20pt **and** at least 4% of the total page X-extent are treated as true
/// column boundaries, preventing internal table whitespace from being
/// misidentified as page column gutters.
///
/// Returns a list of `(x_min, x_max)` column regions sorted left-to-right.
fn detect_page_columns(spans: &[TextSpan]) -> Vec<(f32, f32)> {
    if spans.is_empty() {
        return Vec::new();
    }

    // 1. Find page X extent, excluding degenerate outliers.
    //
    // Per PDF 32000-1:2008 §8.3.2.3, user space is an infinite plane and
    // the CTM can produce arbitrarily large coordinates. The visible region
    // is defined by MediaBox/CropBox. Degenerate CTM transforms (e.g.,
    // rotated dvips pages) can produce span coordinates ~1e16 pt wide,
    // which would cause a multi-petabyte histogram allocation.
    //
    // Strategy: compute the median X center, then exclude any span whose
    // center is more than MAX_EXTENT from the median. This fixed safety
    // bound covers all standard page sizes while rejecting pathological
    // outliers; pages wider than 10,000pt fall back to single column. ~keep
    const MAX_EXTENT_FROM_MEDIAN: f32 = 5_000.0;

    let mut x_centers: Vec<f32> = spans.iter().map(|s| s.bbox.x + s.bbox.width * 0.5).collect();
    x_centers.sort_by(|a, b| crate::utils::safe_float_cmp(*a, *b));
    let median_x = x_centers[x_centers.len() / 2];

    let mut page_x_min = f32::MAX;
    let mut page_x_max = f32::MIN;
    for s in spans {
        let center = s.bbox.x + s.bbox.width * 0.5;
        if (center - median_x).abs() > MAX_EXTENT_FROM_MEDIAN {
            continue;
        }
        let left = s.bbox.x;
        let right = s.bbox.x + s.bbox.width;
        if left < page_x_min {
            page_x_min = left;
        }
        if right > page_x_max {
            page_x_max = right;
        }
    }

    if page_x_min >= page_x_max {
        // All spans were outliers or no valid extent ~keep
        return vec![(
            spans.iter().map(|s| s.bbox.x).fold(f32::MAX, f32::min),
            spans.iter().map(|s| s.bbox.x + s.bbox.width).fold(f32::MIN, f32::max),
        )];
    }

    let page_width = page_x_max - page_x_min;

    // Final safety: if width is still unreasonable after outlier filtering,
    // skip column detection entirely. Typical pages are ≤2400pt (A0). ~keep
    if page_width > 10_000.0 {
        crate::diagnostics::diag_warn!(
            page_width,
            "detect_page_columns: page width still exceeds safe limit after outlier filtering, \
             falling back to single column"
        );
        return vec![(page_x_min, page_x_max)];
    }

    let bucket_size = 2.0_f32;
    let n_buckets = ((page_width) / bucket_size).ceil() as usize + 1;
    let mut histogram = vec![0u32; n_buckets];

    for s in spans {
        let center = s.bbox.x + s.bbox.width * 0.5;
        if (center - median_x).abs() > MAX_EXTENT_FROM_MEDIAN {
            continue;
        }
        let left = s.bbox.x;
        let right = s.bbox.x + s.bbox.width;
        let b_start = ((left - page_x_min) / bucket_size).floor() as usize;
        let b_end = ((right - page_x_min) / bucket_size).ceil() as usize;
        for b in b_start..b_end.min(n_buckets) {
            histogram[b] += 1;
        }
    }

    let min_gap_pt = 20.0_f32;
    let min_gap_buckets = ((min_gap_pt / bucket_size).ceil() as usize).max(1);

    struct Gap {
        start_bucket: usize,
        len_buckets: usize,
    }

    let mut gaps = Vec::new();
    let mut gap_start: Option<usize> = None;

    for (i, &count) in histogram.iter().enumerate() {
        if count == 0 {
            if gap_start.is_none() {
                gap_start = Some(i);
            }
        } else if let Some(gs) = gap_start {
            let gap_len = i - gs;
            if gap_len >= min_gap_buckets {
                gaps.push(Gap {
                    start_bucket: gs,
                    len_buckets: gap_len,
                });
            }
            gap_start = None;
        }
    }

    // 4. For each gap, determine the "immediate region" on each side
    //    (bounded by adjacent gaps or page edges).  A gap qualifies as a
    //    page column gutter only if at least one of its immediate regions
    //    contains a span wider than `min_paragraph_width` (80pt).  This
    //    prevents inter-cell whitespace in tables from being treated as
    //    column gutters. ~keep
    let min_paragraph_width = 80.0_f32;
    let qualifying_indices: Vec<usize> = (0..gaps.len())
        .filter(|&gi| {
            let gap_left_x = page_x_min + gaps[gi].start_bucket as f32 * bucket_size;
            let gap_right_x = page_x_min + (gaps[gi].start_bucket + gaps[gi].len_buckets) as f32 * bucket_size;

            let left_bound = if gi > 0 {
                page_x_min + (gaps[gi - 1].start_bucket + gaps[gi - 1].len_buckets) as f32 * bucket_size
            } else {
                page_x_min
            };
            let right_bound = if gi + 1 < gaps.len() {
                page_x_min + gaps[gi + 1].start_bucket as f32 * bucket_size
            } else {
                page_x_max
            };

            let has_wide_left = spans.iter().any(|s| {
                let center = s.bbox.x + s.bbox.width / 2.0;
                center >= left_bound && center <= gap_left_x && s.bbox.width >= min_paragraph_width
            });

            let has_wide_right = spans.iter().any(|s| {
                let center = s.bbox.x + s.bbox.width / 2.0;
                center >= gap_right_x && center <= right_bound && s.bbox.width >= min_paragraph_width
            });

            has_wide_left || has_wide_right
        })
        .collect();
    let qualifying_gaps: Vec<&Gap> = qualifying_indices.iter().map(|&i| &gaps[i]).collect();

    if qualifying_gaps.is_empty() {
        return vec![(page_x_min, page_x_max)];
    }

    let mut columns = Vec::new();

    let first_occ = match histogram.iter().position(|&c| c > 0) {
        Some(b) => b,
        None => return Vec::new(),
    };
    let mut region_start = first_occ;

    for gap in &qualifying_gaps {
        if gap.start_bucket > region_start {
            let x_min = page_x_min + region_start as f32 * bucket_size;
            let x_max = page_x_min + gap.start_bucket as f32 * bucket_size;
            columns.push((x_min, x_max));
        }
        region_start = gap.start_bucket + gap.len_buckets;
    }

    let last_occ = histogram.iter().rposition(|&c| c > 0).unwrap_or(n_buckets - 1);
    if region_start <= last_occ {
        let x_min = page_x_min + region_start as f32 * bucket_size;
        let x_max = page_x_min + (last_occ + 1) as f32 * bucket_size;
        columns.push((x_min, x_max));
    }

    columns
}

/// Column-aware text-only table detection.
///
/// Detects page columns first (via X-projection histogram), then runs
/// `detect_tables_from_spans()` independently on each column partition.
/// This prevents multi-column academic layouts from being misinterpreted
/// as wide tables spanning the whole page.
pub fn detect_tables_from_spans_column_aware(spans: &[TextSpan], config: &TableDetectionConfig) -> Vec<Table> {
    if !config.enabled || spans.is_empty() {
        return Vec::new();
    }

    let page_cols = detect_page_columns(spans);

    if page_cols.len() <= 1 {
        return detect_tables_from_spans(spans, config);
    }

    let mut all_tables = Vec::new();
    for &(col_x_min, col_x_max) in &page_cols {
        let col_spans: Vec<TextSpan> = spans
            .iter()
            .filter(|s| {
                let span_center = s.bbox.x + s.bbox.width / 2.0;
                span_center >= col_x_min && span_center <= col_x_max
            })
            .cloned()
            .collect();
        if col_spans.is_empty() {
            continue;
        }
        let mut tables = detect_tables_from_spans(&col_spans, config);
        all_tables.append(&mut tables);
    }

    all_tables
}

/// Detect tables from spatial layout of text spans.
pub fn detect_tables_from_spans(spans: &[TextSpan], config: &TableDetectionConfig) -> Vec<Table> {
    if !config.enabled || spans.is_empty() {
        return Vec::new();
    }

    let mut columns = detect_columns(spans, config.column_tolerance, config.column_merge_threshold);

    // Greedy X-center clustering fragments a single logical cell whose
    // words are internally spaced (e.g. an agenda row "Receiving Dock
    // Inspection" laid out with wide inter-word gaps) into one column
    // per word. detect_text_edge_columns instead keeps only X edges that
    // recur across >= 3 distinct rows, so single-row word positions are
    // rejected and the true column grid (Time / Activity / Team) is
    // recovered. Cross-row recurrence is a strictly stronger column
    // signal than one row's word spacing, so prefer the text-edge result
    // whenever it yields a valid, strictly-smaller column set.
    //
    // Safety: for tables with < 3 rows, text-edge can keep no column
    // (every edge appears in < 3 rows) so it returns fewer than
    // min_table_columns and the guard below leaves greedy untouched —
    // small genuine tables are unaffected. ~keep
    // If greedy clustering produced too many columns, try text-edge
    // detection which looks for X positions that recur across multiple rows.
    if columns.len() > config.max_table_columns {
        let te_columns = detect_text_edge_columns(spans, config);
        if te_columns.len() >= config.min_table_columns.max(2) && te_columns.len() < columns.len() {
            columns = te_columns;
        }
    }

    // Borderless numeric lattice (ML / results tables). When the column gap
    // is below `column_merge_threshold`, greedy clustering fuses a dense grid
    // of short numeric cells laid out on a regular ~20pt pitch, so two values
    // share one cell ("0.69 0.76"). The text-edge detector keeps only X edges
    // that recur across >=3 rows, which on a numeric lattice recovers every
    // column. Prefer it when the spans are predominantly numeric and it splits
    // a coarser greedy set into more (still bounded) columns. The numeric-
    // predominance gate keeps prose / label-value tables (e.g. Google-Docs
    // exports) on the greedy path untouched. ~keep
    let numeric_spans = spans.iter().filter(|s| is_numeric_cell(s.text.trim())).count();
    if numeric_spans >= 10 && columns.len() <= config.max_table_columns {
        let te_columns = detect_text_edge_columns(spans, config);
        if te_columns.len() > columns.len()
            && te_columns.len() >= 5
            && te_columns.len() <= config.max_table_columns
            && is_regular_lattice(&te_columns)
        {
            // Adopt the finer lattice ONLY when it still forms a fully valid
            // grid. A sparse split that fails the quality gate would otherwise
            // drop the whole table to prose — worse than the merged-column
            // baseline. Probing here means the refinement can only refine a
            // table that stays valid, never demote one. ~keep
            let probe_rows = detect_rows(spans, config.row_tolerance);
            if probe_rows.len() >= 2 {
                let probe_grid = assign_spans_to_cells(spans, &te_columns, &probe_rows);
                if validate_table_structure_internal(&probe_grid, config) {
                    let probe_table = grid_to_table(&probe_grid, spans, None);
                    if is_valid_table(&probe_table)
                        && passes_spatial_quality_gate(&probe_table)
                        && !looks_like_prose_paragraph(&probe_table)
                    {
                        columns = te_columns;
                    }
                }
            }
        }
    }

    if columns.len() < config.min_table_columns.max(2) || columns.len() > config.max_table_columns {
        return Vec::new();
    }

    let rows = detect_rows(spans, config.row_tolerance);
    if rows.len() < 2 {
        return Vec::new();
    }

    // Baseline gate (CRITICAL): the ORIGINAL (unfiltered) columns must
    // already form a table that passes EVERY emission gate baseline
    // uses — structural validation AND the final is_valid_table /
    // passes_spatial_quality_gate checks. The row-coverage cleanup
    // below only REFINES a table that would have been emitted anyway;
    // it must never CREATE a table from content baseline treated as
    // prose. Without checking the FINAL gates here, dropping phantom
    // columns can flip a borderline case that baseline rejected on the
    // quality gate into a spurious table (observed on annots.pdf link
    // lists and right_to_left_01.pdf Arabic prose in the 70-PDF sweep). ~keep
    let orig_grid = assign_spans_to_cells(spans, &columns, &rows);
    if !validate_table_structure_internal(&orig_grid, config) {
        return Vec::new();
    }
    let orig_table = grid_to_table(&orig_grid, spans, None);
    if !is_valid_table(&orig_table)
        || !passes_spatial_quality_gate(&orig_table)
        || looks_like_prose_paragraph(&orig_table)
        || looks_like_bulleted_list(&orig_table)
        || looks_like_cjk_prose(&orig_table)
    {
        return Vec::new();
    }

    // Drop "phantom" columns created by a single cell whose
    // words are spaced apart (e.g. an agenda "Receiving Dock Inspection"
    // laid out with wide gaps → one greedy column per word). A genuine
    // table column carries content in MOST rows; a per-word phantom
    // appears in only one or two. Keep only columns whose spans occupy
    // at least 60% of rows (min 2). Phantom-column spans are then
    // re-assigned to the nearest surviving column by assign_spans_to_cells,
    // re-joining the words into their true cell. Skipped for small
    // tables (< 3 rows) where every column legitimately spans all rows. ~keep
    if rows.len() >= 3 {
        columns = filter_columns_by_row_coverage(&columns, &rows, spans);
        if columns.len() < config.min_table_columns.max(2) {
            return Vec::new();
        }
    }

    let grid = assign_spans_to_cells(spans, &columns, &rows);
    if !validate_table_structure_internal(&grid, config) {
        return Vec::new();
    }

    let table = grid_to_table(&grid, spans, None);
    if !is_valid_table(&table)
        || !passes_spatial_quality_gate(&table)
        || looks_like_prose_paragraph(&table)
        || looks_like_bulleted_list(&table)
        || looks_like_cjk_prose(&table)
    {
        return Vec::new();
    }

    // Borderless counterpart of the GH#1358 fix applied to
    // `detect_tables_from_intersections`: `detect_columns`/`detect_rows`
    // bucket purely on physical page X/Y, which recovers the right
    // clusters whatever a span's own rotation is, but the caller-visible
    // labelling of which axis is "row" and which is "column" is only
    // correct for an upright table. Applying the reorientation here, on
    // the already-finished `table` (after every gate above has already
    // judged the pre-transpose candidate), reuses
    // `reorient_table_to_rotated_frame` unmodified and keeps every
    // upstream heuristic -- `detect_columns`, `filter_columns_by_row_coverage`,
    // `detect_header_row`, and the validity/quality gates just above --
    // operating on unmodified page-space geometry exactly as before this
    // fix; only the final row/column order can change. Gated by
    // `BUCKET_BORDERLESS_TABLE_GRID_IN_ROTATED_FRAME` so it can be A/B'd
    // independently of the ruled-table fix. ~keep
    let table = if BUCKET_BORDERLESS_TABLE_GRID_IN_ROTATED_FRAME {
        reorient_table_to_rotated_frame(table)
    } else {
        table
    };
    vec![table]
}

/// Borderless-pipeline counterpart of `BUCKET_TABLE_GRID_IN_ROTATED_FRAME`:
/// gates the same `reorient_table_to_rotated_frame` post-process for
/// `detect_tables_from_spans` (the text-clustering table path with no
/// ruling lines). Flip to `false` to neutralise the fix for an A/B
/// comparison -- with this `false`, `detect_tables_from_spans` returns its
/// table byte-for-byte as it did before this change. ~keep
const BUCKET_BORDERLESS_TABLE_GRID_IN_ROTATED_FRAME: bool = true;

#[derive(Debug, Clone)]
struct ColumnCluster {
    x_center: f32,
    x_min: f32,
    x_max: f32,
    span_indices: Vec<usize>,
}

#[derive(Debug, Clone)]
struct RowCluster {
    y_center: f32,
    y_min: f32,
    y_max: f32,
    span_indices: Vec<usize>,
}

#[derive(Debug, Clone)]
struct GridStructure {
    columns: Vec<ColumnCluster>,
    rows: Vec<RowCluster>,
    cells: Vec<Vec<Vec<usize>>>,
}

impl GridStructure {
    fn is_row_empty(&self, row_idx: usize) -> bool {
        self.cells[row_idx].iter().all(|cell| cell.is_empty())
    }

    fn is_column_empty(&self, col_idx: usize) -> bool {
        for row in &self.cells {
            if !row[col_idx].is_empty() {
                return false;
            }
        }
        true
    }

    fn trim_empty_columns(&self) -> GridStructure {
        let num_rows = self.cells.len();
        let num_cols = self.columns.len();

        let mut first_col = 0;
        while first_col < num_cols && self.is_column_empty(first_col) {
            first_col += 1;
        }

        let mut last_col = num_cols;
        while last_col > first_col && self.is_column_empty(last_col - 1) {
            last_col -= 1;
        }

        if first_col >= last_col {
            return self.clone();
        }

        let mut active_cols = Vec::new();
        for c in first_col..last_col {
            let col_width = self.columns[c].x_max - self.columns[c].x_min;
            if col_width < 2.0 && self.is_column_empty(c) {
                continue;
            }
            active_cols.push(c);
        }

        if active_cols.is_empty() {
            return self.clone();
        }

        let new_columns: Vec<ColumnCluster> = active_cols.iter().map(|&c| self.columns[c].clone()).collect();

        let mut new_cells = Vec::with_capacity(num_rows);
        for r in 0..num_rows {
            let row_cells = active_cols.iter().map(|&c| self.cells[r][c].clone()).collect();
            new_cells.push(row_cells);
        }

        GridStructure {
            columns: new_columns,
            rows: self.rows.clone(),
            cells: new_cells,
        }
    }
}

#[derive(Debug, Clone)]
struct CellMergeInfo {
    colspan: u32,
    rowspan: u32,
    covered: bool,
}

/// Keep only columns that carry content in a meaningful
/// fraction of rows. A real table column appears in most rows; a
/// "phantom" column produced by spaced words inside a single cell (e.g.
/// "Receiving Dock Inspection" with wide inter-word gaps) appears in
/// only one or two rows. Each column's distinct-row coverage is the
/// number of rows in which at least one of its spans falls.
///
/// Threshold: >= ceil(0.6 * num_rows), floored at 2. Phantom columns
/// (coverage 1) are removed; their spans get re-assigned to the nearest
/// surviving column downstream, rejoining the words into one cell.
fn filter_columns_by_row_coverage(
    columns: &[ColumnCluster],
    rows: &[RowCluster],
    spans: &[TextSpan],
) -> Vec<ColumnCluster> {
    let num_rows = rows.len();
    if num_rows < 3 {
        return columns.to_vec();
    }
    let min_cov = (((num_rows as f32) * 0.6).ceil() as usize).max(2);

    let span_row = |sidx: usize| -> Option<usize> {
        let cy = spans[sidx].bbox.center().y;
        rows.iter().position(|r| cy <= r.y_max && cy >= r.y_min)
    };

    let kept: Vec<ColumnCluster> = columns
        .iter()
        .filter(|col| {
            let mut seen: Vec<usize> = col.span_indices.iter().filter_map(|&s| span_row(s)).collect();
            seen.sort_unstable();
            seen.dedup();
            seen.len() >= min_cov
        })
        .cloned()
        .collect();

    // Safety: never return fewer than 2 columns from here — if the
    // coverage filter would collapse the table, fall back to the
    // original columns (the caller's min-columns guard then decides). ~keep
    if kept.len() >= 2 { kept } else { columns.to_vec() }
}

fn detect_columns(spans: &[TextSpan], column_tolerance: f32, merge_threshold: f32) -> Vec<ColumnCluster> {
    // Sort span indices by X coordinate before clustering for deterministic results. ~keep
    let mut sorted_indices: Vec<usize> = (0..spans.len()).collect();
    sorted_indices.sort_by(|&a, &b| crate::utils::safe_float_cmp(spans[a].bbox.left(), spans[b].bbox.left()));

    let mut columns: Vec<ColumnCluster> = Vec::new();
    for idx in sorted_indices {
        let x = spans[idx].bbox.left();
        let mut found = false;
        for col in &mut columns {
            if (x - col.x_center).abs() < column_tolerance {
                col.span_indices.push(idx);
                col.x_min = col.x_min.min(x);
                col.x_max = col.x_max.max(x);
                // Update running average so the cluster center tracks
                // the actual midpoint. ~keep
                let n = col.span_indices.len() as f32;
                col.x_center = col.x_center * ((n - 1.0) / n) + x / n;
                found = true;
                break;
            }
        }
        if !found {
            columns.push(ColumnCluster {
                x_center: x,
                x_min: x,
                x_max: x,
                span_indices: vec![idx],
            });
        }
    }

    columns.sort_by(|a, b| crate::utils::safe_float_cmp(a.x_center, b.x_center));

    // `merge_threshold` is a fixed absolute-point gap; on its own it breaks
    // down as column count grows and the table's actual pitch shrinks (a
    // dense numeric table with a 12pt column pitch has every adjacent pair
    // fused by even a modest fixed threshold, collapsing distinct columns
    // into one). Scale the *effective* threshold down for narrow-pitch
    // tables by capping it at a fraction of the table's own median
    // inter-column gap — same ratio-based pitch reasoning as
    // `is_regular_lattice`'s on-pitch band (`[0.6, 1.6] * median`): a gap
    // under `0.6 * median` is off-pitch-small relative to this table's own
    // columns and should merge regardless of the fixed threshold, while a
    // sparse table with few, widely-spaced columns keeps the full
    // `merge_threshold` (no median signal to scale from). ~keep
    let effective_merge_threshold = if columns.len() >= 3 {
        let mut gaps: Vec<f32> = columns
            .windows(2)
            .map(|w| w[1].x_center - w[0].x_center)
            .filter(|g| *g > 0.0)
            .collect();
        if gaps.is_empty() {
            merge_threshold
        } else {
            gaps.sort_by(|a, b| crate::utils::safe_float_cmp(*a, *b));
            let median_gap = gaps[gaps.len() / 2];
            merge_threshold.min(median_gap * 0.6)
        }
    } else {
        merge_threshold
    };

    let mut merged: Vec<ColumnCluster> = Vec::new();
    for col in columns {
        let should_merge = merged.last().is_some_and(|prev: &ColumnCluster| {
            (col.x_center - prev.x_center).abs() < effective_merge_threshold || col.x_min <= prev.x_max
        });
        if should_merge {
            let prev = merged.last_mut().unwrap();
            prev.x_min = prev.x_min.min(col.x_min);
            prev.x_max = prev.x_max.max(col.x_max);
            let total = prev.span_indices.len() as f32 + col.span_indices.len() as f32;
            prev.x_center = prev.x_center * (prev.span_indices.len() as f32 / total)
                + col.x_center * (col.span_indices.len() as f32 / total);
            prev.span_indices.extend(col.span_indices);
        } else {
            merged.push(col);
        }
    }

    merged.sort_by(|a, b| crate::utils::safe_float_cmp(a.x_center, b.x_center));
    merged
}

/// Text-edge column detection inspired by pdfplumber/Tabula "Stream" mode.
///
/// Instead of greedily clustering span X-centres, this approach:
/// 1. Collects left-edge and right-edge X positions of every span.
/// 2. Snaps nearby X values into clusters (within `snap_tolerance`).
/// 3. Keeps only X positions that appear in `min_row_count` or more distinct
///    text rows — these are consistent alignment edges.
/// 4. Returns [`ColumnCluster`]s whose centres sit at those surviving edges.
///
/// The resulting columns are fewer and more faithful to the visual grid of
/// forms that have no vector lines.
/// A short numeric cell: optional sign, digits with an optional single decimal
/// point, optional trailing `%`. Accepts `0.69`, `100`, `-1.2`, `52%`; rejects
/// words and identifiers. Used to recognise a borderless data grid.
fn is_numeric_cell(t: &str) -> bool {
    if t.is_empty() || t.len() > 8 {
        return false;
    }
    let t = t.strip_suffix('%').unwrap_or(t);
    let t = t.strip_prefix(['+', '-', '\u{2212}']).unwrap_or(t);
    let mut seen_dot = false;
    let mut seen_digit = false;
    for c in t.chars() {
        match c {
            '0'..='9' => seen_digit = true,
            '.' if !seen_dot => seen_dot = true,
            _ => return false,
        }
    }
    seen_digit
}

/// True when the column centres sit on a near-constant pitch — the signature of
/// a numeric data lattice rather than prose that happened to align. Requires
/// ≥5 columns and tolerates up to two off-pitch gaps (e.g. a wider row-label
/// column at the left edge).
fn is_regular_lattice(cols: &[ColumnCluster]) -> bool {
    if cols.len() < 5 {
        return false;
    }
    let mut centers: Vec<f32> = cols.iter().map(|c| c.x_center).collect();
    centers.sort_by(|a, b| crate::utils::safe_float_cmp(*a, *b));
    let gaps: Vec<f32> = centers.windows(2).map(|w| w[1] - w[0]).collect();
    let mut sorted = gaps.clone();
    sorted.sort_by(|a, b| crate::utils::safe_float_cmp(*a, *b));
    let median = sorted[sorted.len() / 2];
    if median <= 0.0 {
        return false;
    }
    let on_pitch = gaps.iter().filter(|&&g| g >= median * 0.6 && g <= median * 1.6).count();
    on_pitch + 2 >= gaps.len()
}

fn detect_text_edge_columns(spans: &[TextSpan], config: &TableDetectionConfig) -> Vec<ColumnCluster> {
    if spans.is_empty() {
        return Vec::new();
    }

    let snap_tolerance = config.column_tolerance;
    let min_row_count: usize = 3;

    let row_tol = config.row_tolerance;

    let mut row_ids: Vec<usize> = Vec::with_capacity(spans.len());
    let mut row_centres: Vec<f32> = Vec::new();
    for span in spans {
        let y = span.bbox.center().y;
        let mut assigned = None;
        for (rid, rc) in row_centres.iter().enumerate() {
            if (y - rc).abs() < row_tol {
                assigned = Some(rid);
                break;
            }
        }
        match assigned {
            Some(rid) => row_ids.push(rid),
            None => {
                row_ids.push(row_centres.len());
                row_centres.push(y);
            }
        }
    }

    let mut edge_obs: Vec<(f32, usize)> = Vec::with_capacity(spans.len() * 2);
    for (i, span) in spans.iter().enumerate() {
        edge_obs.push((span.bbox.left(), row_ids[i]));
        edge_obs.push((span.bbox.right(), row_ids[i]));
    }
    // Sort by X for deterministic clustering. ~keep
    edge_obs.sort_by(|a, b| crate::utils::safe_float_cmp(a.0, b.0));

    struct XCluster {
        x_center: f32,
        count: usize,
        rows: Vec<usize>,
    }

    let mut x_clusters: Vec<XCluster> = Vec::new();
    for &(x, rid) in &edge_obs {
        let mut found = false;
        for cl in &mut x_clusters {
            if (x - cl.x_center).abs() < snap_tolerance {
                let n = cl.count as f32;
                cl.x_center = cl.x_center * (n / (n + 1.0)) + x / (n + 1.0);
                cl.count += 1;
                cl.rows.push(rid);
                found = true;
                break;
            }
        }
        if !found {
            x_clusters.push(XCluster {
                x_center: x,
                count: 1,
                rows: vec![rid],
            });
        }
    }

    let mut edges: Vec<f32> = Vec::new();
    for cl in &mut x_clusters {
        cl.rows.sort_unstable();
        cl.rows.dedup();
        if cl.rows.len() >= min_row_count {
            edges.push(cl.x_center);
        }
    }
    edges.sort_by(|a, b| crate::utils::safe_float_cmp(*a, *b));

    // Deduplicate edges that ended up very close after averaging. ~keep
    let mut deduped: Vec<f32> = Vec::new();
    for &e in &edges {
        if deduped.last().is_some_and(|prev| (e - prev).abs() < snap_tolerance) {
            let prev = deduped.last_mut().unwrap();
            *prev = (*prev + e) / 2.0;
        } else {
            deduped.push(e);
        }
    }

    let mut columns: Vec<ColumnCluster> = deduped
        .iter()
        .map(|&x| ColumnCluster {
            x_center: x,
            x_min: x,
            x_max: x,
            span_indices: Vec::new(),
        })
        .collect();

    if columns.is_empty() {
        return columns;
    }

    for (idx, span) in spans.iter().enumerate() {
        let sx = span.bbox.left();
        let best = columns
            .iter()
            .enumerate()
            .min_by_key(|(_, c)| ((sx - c.x_center).abs() * 1000.0) as i32)
            .map(|(i, _)| i)
            .unwrap_or(0);
        columns[best].span_indices.push(idx);
        columns[best].x_min = columns[best].x_min.min(sx);
        columns[best].x_max = columns[best].x_max.max(sx);
    }

    columns.retain(|c| !c.span_indices.is_empty());

    columns.sort_by(|a, b| crate::utils::safe_float_cmp(a.x_center, b.x_center));
    columns
}

fn detect_rows(spans: &[TextSpan], row_tolerance: f32) -> Vec<RowCluster> {
    // Sort span indices by Y coordinate before clustering for deterministic results. ~keep
    let mut sorted_indices: Vec<usize> = (0..spans.len()).collect();
    sorted_indices.sort_by(|&a, &b| crate::utils::safe_float_cmp(spans[a].bbox.center().y, spans[b].bbox.center().y));

    let mut rows: Vec<RowCluster> = Vec::new();
    for idx in sorted_indices {
        let y = spans[idx].bbox.center().y;
        let mut found = false;
        for row in &mut rows {
            if (y - row.y_center).abs() < row_tolerance {
                row.span_indices.push(idx);
                row.y_min = row.y_min.min(y);
                row.y_max = row.y_max.max(y);
                // Update running average (same rationale as detect_columns) ~keep
                let n = row.span_indices.len() as f32;
                row.y_center = row.y_center * ((n - 1.0) / n) + y / n;
                found = true;
                break;
            }
        }
        if !found {
            rows.push(RowCluster {
                y_center: y,
                y_min: y,
                y_max: y,
                span_indices: vec![idx],
            });
        }
    }
    rows.sort_by(|a, b| crate::utils::safe_float_cmp(b.y_center, a.y_center));
    rows
}

fn assign_spans_to_cells(spans: &[TextSpan], columns: &[ColumnCluster], rows: &[RowCluster]) -> GridStructure {
    let num_cols = columns.len();
    let num_rows = rows.len();
    let mut cells: Vec<Vec<Vec<usize>>> = vec![vec![Vec::new(); num_cols]; num_rows];
    for (idx, span) in spans.iter().enumerate() {
        let span_x = span.bbox.center().x;
        let span_y = span.bbox.center().y;
        let col_idx = columns
            .iter()
            .enumerate()
            .min_by_key(|(_, col)| ((span_x - col.x_center).abs() * 1000.0) as i32)
            .map(|(i, _)| i)
            .unwrap_or(0);
        let row_idx = rows
            .iter()
            .enumerate()
            .min_by_key(|(_, row)| ((span_y - row.y_center).abs() * 1000.0) as i32)
            .map(|(i, _)| i)
            .unwrap_or(0);
        cells[row_idx][col_idx].push(idx);
    }
    GridStructure {
        columns: columns.to_vec(),
        rows: rows.to_vec(),
        cells,
    }
}

/// Maximum number of detected columns the split-column detector can
/// analyse. Grids wider than this skip the check; extremely wide
/// candidates are rare and have other defences upstream.
const MAX_MASK_COLUMNS: usize = 128;

/// Minimum share of modal rows a column-component must contain to
/// count as "significant" for split-detection purposes. Chosen to
/// admit the original split-flow shape (the DB10 reproducer's modal
/// rows split evenly across two halves) while avoiding obvious
/// overfitting. Heuristic, not corpus-calibrated.
const MIN_SPLIT_GROUP_ROW_SHARE: f32 = 0.20;

fn validate_table_structure_internal(grid: &GridStructure, config: &TableDetectionConfig) -> bool {
    let num_cols = grid.columns.len();
    let total_cells: usize = grid
        .cells
        .iter()
        .flat_map(|row| row.iter().take(num_cols))
        .map(|cell| if cell.is_empty() { 0 } else { 1 })
        .sum();
    if total_cells < config.min_table_cells {
        return false;
    }
    let cell_counts: Vec<usize> = grid
        .cells
        .iter()
        .map(|row| row.iter().take(num_cols).filter(|cell| !cell.is_empty()).count())
        .collect();
    if cell_counts.is_empty() {
        return false;
    }
    let most_common_count = *cell_counts
        .iter()
        .max_by_key(|&&count| cell_counts.iter().filter(|&&c| c == count).count())
        .unwrap_or(&0);
    if most_common_count == 0 {
        return false;
    }
    let regular_rows = cell_counts.iter().filter(|&&count| count == most_common_count).count();
    if (regular_rows as f32 / cell_counts.len() as f32) < config.regular_row_ratio {
        return false;
    }

    if has_split_modal_column_groups(grid, most_common_count) {
        return false;
    }

    true
}

/// Returns `true` when the modal rows of `grid` partition into two or
/// more disconnected column-co-occurrence components, each backed by a
/// significant share of modal rows. This signature catches "two prose
/// flows mis-clustered as one table" without rejecting hierarchical
/// tables whose modal data rows are sparse but internally connected.
///
/// The check operates only on rows whose populated-cell count equals
/// `most_common_count`. For each such row, the populated columns form
/// a co-occurrence clique. The union of those cliques forms a graph
/// over columns; its connected components are computed via bitmask
/// flood-fill. If two or more components each contain at least two
/// columns and are supported by at least `MIN_SPLIT_GROUP_ROW_SHARE`
/// of the modal rows, the grid is rejected as split-flow.
///
/// Heuristic, not corpus-calibrated.
fn has_split_modal_column_groups(grid: &GridStructure, most_common_count: usize) -> bool {
    let num_cols = grid.columns.len();

    // A meaningful split needs at least 4 columns (two groups of >=2)
    // and at least 2 populated cells per modal row. ~keep
    if !(4..=MAX_MASK_COLUMNS).contains(&num_cols) || most_common_count < 2 {
        return false;
    }

    // Collect column-occupancy masks for the modal rows. Bounded by
    // `num_cols` so `most_common_count` (computed over the same bounded
    // slice upstream) and `populated` here share one column universe;
    // also keeps every `1u128 << idx` shift in range of the u128 mask. ~keep
    let modal_masks: Vec<u128> = grid
        .cells
        .iter()
        .filter_map(|row| {
            let populated = row.iter().take(num_cols).filter(|cell| !cell.is_empty()).count();

            if populated != most_common_count {
                return None;
            }

            let mut mask = 0u128;
            for (idx, cell) in row.iter().take(num_cols).enumerate() {
                if !cell.is_empty() {
                    mask |= 1u128 << idx;
                }
            }

            if mask.count_ones() >= 2 { Some(mask) } else { None }
        })
        .collect();

    if modal_masks.len() < 4 {
        return false;
    }

    // Floor at 2 rows so a single-row outlier with a wide/narrow mask
    // can never be classified as its own "significant" component
    // — when modal_masks.len() == 4 the share alone would round to 1. ~keep
    let min_component_rows = (((modal_masks.len() as f32) * MIN_SPLIT_GROUP_ROW_SHARE).ceil() as usize).max(2);

    let mut adjacency: Vec<u128> = vec![0u128; num_cols];
    let mut active_columns: u128 = 0;

    for &mask in &modal_masks {
        active_columns |= mask;
        let mut bits = mask;
        while bits != 0 {
            let bit = bits.isolate_lowest_one();
            let col = bit.trailing_zeros() as usize;
            adjacency[col] |= mask;
            bits &= !bit;
        }
    }

    let mut remaining = active_columns;
    let mut significant_components = 0usize;

    while remaining != 0 {
        let seed_bit = remaining.isolate_lowest_one();
        let mut component: u128 = 0;
        let mut frontier: u128 = seed_bit;

        while frontier != 0 {
            let bit = frontier.isolate_lowest_one();
            frontier &= !bit;

            if component & bit != 0 {
                continue;
            }

            component |= bit;
            let col = bit.trailing_zeros() as usize;
            frontier |= adjacency[col] & !component;
        }

        remaining &= !component;

        let component_cols = component.count_ones() as usize;
        let component_row_support = modal_masks.iter().filter(|&&mask| mask & component != 0).count();

        if component_cols >= 2 && component_row_support >= min_component_rows {
            significant_components += 1;
            if significant_components >= 2 {
                return true;
            }
        }
    }

    false
}

/// Backward compatibility: Indices of spans belonging to a table.
#[derive(Debug, Clone)]
pub struct DetectedTable {
    /// Indices of spans that belong to this table.
    pub span_indices: Vec<usize>,
}

/// Backward compatibility: Table detector wrapper.
pub struct SpatialTableDetector {
    /// Configuration for this detector.
    pub config: TableDetectionConfig,
}

impl SpatialTableDetector {
    /// Create a new detector with config.
    pub fn with_config(config: TableDetectionConfig) -> Self {
        Self { config }
    }
    /// Detect tables (wrapper).
    pub fn detect_tables(&self, spans: &[TextSpan]) -> Vec<DetectedTable> {
        detect_tables_from_spans_column_aware(spans, &self.config)
            .into_iter()
            .flat_map(|_| None)
            .collect()
    }
    /// Detect tables using visual lines and text (hybrid).
    pub fn detect_tables_hybrid(&self, spans: &[TextSpan], lines: &[crate::elements::PathContent]) -> Vec<Table> {
        detect_tables_with_lines(spans, lines, &self.config)
    }
}

fn cluster_values(values: &[f32], tolerance: f32) -> Vec<f32> {
    let mut clusters: Vec<f32> = Vec::new();
    let mut counts: Vec<u32> = Vec::new();
    for &v in values {
        if let Some(idx) = clusters.iter().position(|&c| (v - c).abs() < tolerance) {
            counts[idx] += 1;
            clusters[idx] += (v - clusters[idx]) / counts[idx] as f32;
        } else {
            clusters.push(v);
            counts.push(1);
        }
    }
    clusters
}

struct LineCluster {
    lines: Vec<usize>,
    bbox: crate::geometry::Rect,
}

impl LineCluster {
    fn new(line_idx: usize, bbox: crate::geometry::Rect) -> Self {
        Self {
            lines: vec![line_idx],
            bbox,
        }
    }
    fn add(&mut self, line_idx: usize, bbox: crate::geometry::Rect) {
        self.lines.push(line_idx);
        self.bbox = self.bbox.union(&bbox);
    }
}

fn group_lines_into_clusters(
    lines: &[crate::elements::PathContent],
    config: &TableDetectionConfig,
) -> Vec<LineCluster> {
    if lines.is_empty() {
        return Vec::new();
    }
    // All clustering geometry below works on RENDERED extents: a table rule
    // encoded as a 1 pt segment with a table-height stroke width must
    // cluster with (and span) the rules its drawn bar actually touches, not
    // the ones near its geometric speck. Computed once — pure
    // arithmetic per path. ~keep
    let rendered: Vec<crate::geometry::Rect> = lines.iter().map(|p| p.rendered_bbox()).collect();
    let mut uf = UnionFind::new(lines.len());
    let mut valid_indices: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, path)| path.is_table_primitive())
        .map(|(i, _)| i)
        .collect();

    // Optimization: Sort by X-coordinate to enable sweep-line early exit (O(n log n)) ~keep
    valid_indices.sort_by(|&a, &b| crate::utils::safe_float_cmp(rendered[a].x, rendered[b].x));

    const EXPANSION: f32 = 3.0;
    for i in 0..valid_indices.len() {
        let idx_a = valid_indices[i];
        let bbox_a = &rendered[idx_a];
        let expanded_a = crate::geometry::Rect::new(
            bbox_a.x - EXPANSION,
            bbox_a.y - EXPANSION,
            bbox_a.width + EXPANSION * 2.0,
            bbox_a.height + EXPANSION * 2.0,
        );

        for j in (i + 1)..valid_indices.len() {
            let idx_b = valid_indices[j];
            let bbox_b = &rendered[idx_b];

            // Optimization: If the next path's X-start is beyond our search threshold,
            // no subsequent paths in the sorted list can possibly intersect. ~keep
            if bbox_b.x > expanded_a.x + expanded_a.width {
                break;
            }

            let expanded_b = crate::geometry::Rect::new(
                bbox_b.x - EXPANSION,
                bbox_b.y - EXPANSION,
                bbox_b.width + EXPANSION * 2.0,
                bbox_b.height + EXPANSION * 2.0,
            );

            if expanded_a.intersects(&expanded_b) {
                uf.union(idx_a, idx_b);
            }
        }
    }
    let mut cluster_map: HashMap<usize, LineCluster> = HashMap::new();
    for i in valid_indices {
        let root = uf.find(i);
        let bbox = rendered[i];
        cluster_map
            .entry(root)
            .and_modify(|c| c.add(i, bbox))
            .or_insert_with(|| LineCluster::new(i, bbox));
    }

    // Post-processing: split clusters whose vertical lines occupy distinct Y-ranges.
    // This prevents a small bordered table (e.g. an invoice header) from merging
    // with a large main table that happens to be nearby vertically.
    // Deterministic order: `cluster_map` is a HashMap (per-process-randomized
    // iteration), so sort clusters by their first (smallest) line index — each
    // cluster's `lines` Vec is already ascending — to keep downstream table
    // boundary order stable across runs. ~keep
    let mut raw_clusters: Vec<LineCluster> = cluster_map.into_values().collect();
    raw_clusters.sort_by_key(|c| c.lines.first().copied().unwrap_or(usize::MAX));
    let mut result: Vec<LineCluster> = Vec::with_capacity(raw_clusters.len());
    const LINE_AXIS_TOL: f32 = 2.0;
    let v_split_gap = config.v_split_gap;

    for cluster in raw_clusters {
        let mut v_ranges: Vec<(usize, f32, f32)> = Vec::new();
        for &idx in &cluster.lines {
            let path = &lines[idx];
            if path.is_vertical_line(LINE_AXIS_TOL) && rendered[idx].height.abs() > 5.0 {
                let y_min = rendered[idx].y;
                let y_max = rendered[idx].y + rendered[idx].height;
                let (y_min, y_max) = if y_min <= y_max { (y_min, y_max) } else { (y_max, y_min) };
                v_ranges.push((idx, y_min, y_max));
            }
        }

        if v_ranges.len() < 2 {
            result.push(cluster);
            continue;
        }

        v_ranges.sort_by(|a, b| crate::utils::safe_float_cmp(a.1, b.1));
        let mut bands: Vec<(f32, f32)> = Vec::new();
        let mut band_start = v_ranges[0].1;
        let mut band_end = v_ranges[0].2;
        for &(_, y_min, y_max) in &v_ranges[1..] {
            if y_min > band_end + v_split_gap {
                bands.push((band_start, band_end));
                band_start = y_min;
                band_end = y_max;
            } else {
                band_end = band_end.max(y_max);
            }
        }
        bands.push((band_start, band_end));

        if bands.len() < 2 {
            result.push(cluster);
            continue;
        }

        let mut sub_clusters: Vec<Vec<usize>> = vec![Vec::new(); bands.len()];
        for &idx in &cluster.lines {
            let bbox = &rendered[idx];
            let line_y_mid = bbox.y + bbox.height * 0.5;
            let mut best_band = 0;
            let mut best_dist = f32::MAX;
            for (bi, &(b_min, b_max)) in bands.iter().enumerate() {
                let dist = if line_y_mid >= b_min && line_y_mid <= b_max {
                    0.0
                } else {
                    (line_y_mid - b_min).abs().min((line_y_mid - b_max).abs())
                };
                if dist < best_dist {
                    best_dist = dist;
                    best_band = bi;
                }
            }
            sub_clusters[best_band].push(idx);
        }

        for sub in sub_clusters {
            if sub.is_empty() {
                continue;
            }
            let first_bbox = rendered[sub[0]];
            let mut lc = LineCluster::new(sub[0], first_bbox);
            for &idx in &sub[1..] {
                lc.add(idx, rendered[idx]);
            }
            result.push(lc);
        }
    }

    result
}

/// (C) WS0.3b — detect a header text row sitting just ABOVE the grid's top
/// ruling (a header boxed only by the page-top, or unruled above the grid).
///
/// `row_ys` is sorted descending (`row_ys[0]` = the grid's top edge) and
/// `col_xs` sorted ascending (the detected column boundaries). If a tight band
/// immediately above the top ruling — up to ~1.5x the median grid row height —
/// holds text whose cells align to the EXISTING columns and that both spans
/// at least 2 distinct columns and reaches across at least half the extent, this
/// returns the y of a new top boundary that brackets exactly that header row.
/// Otherwise `None` (table unchanged).
///
/// The distinct-columns + horizontal-span gates keep a centred title or a
/// left-aligned caption above an already-correct table from being mistaken for
/// a header row (their words cluster together instead of spanning the columns),
/// so this never alters a table that already detects correctly.
fn detect_header_row_above(spans: &[TextSpan], row_ys: &[f32], col_xs: &[f32]) -> Option<f32> {
    /// Header band reaches at most this multiple of the median row height above
    /// the grid's top ruling.
    const WINDOW_ROWS: f32 = 1.5;
    /// Header cells must reach across at least this fraction of the column
    /// extent (rejects titles/captions whose words cluster together).
    const MIN_SPAN_FRAC: f32 = 0.5;

    if row_ys.len() < 2 || col_xs.len() < 2 {
        return None;
    }
    let grid_top = row_ys[0];
    let col_lo = *col_xs.first().unwrap();
    let col_hi = *col_xs.last().unwrap();
    let col_extent = col_hi - col_lo;
    if col_extent <= 0.0 {
        return None;
    }

    let mut gaps: Vec<f32> = row_ys.windows(2).map(|w| (w[0] - w[1]).abs()).collect();
    gaps.sort_by(|a, b| crate::utils::safe_float_cmp(*a, *b));
    let median_row_h = gaps[gaps.len() / 2];
    if median_row_h <= 0.0 {
        return None;
    }
    let window_top = grid_top + WINDOW_ROWS * median_row_h;

    let mut cols_hit: Vec<usize> = Vec::new();
    let mut header_max_top = f32::NEG_INFINITY;
    let mut cx_min = f32::INFINITY;
    let mut cx_max = f32::NEG_INFINITY;
    let mut cy_min = f32::INFINITY;
    let mut cy_max = f32::NEG_INFINITY;
    for span in spans {
        let cy = span.bbox.center().y;
        if cy <= grid_top || cy > window_top {
            continue;
        }
        let cx = span.bbox.center().x;
        if cx < col_lo || cx > col_hi {
            continue;
        }
        let Some(ci) = (0..col_xs.len() - 1).find(|&c| cx >= col_xs[c] && cx <= col_xs[c + 1]) else {
            continue;
        };
        if !cols_hit.contains(&ci) {
            cols_hit.push(ci);
        }
        header_max_top = header_max_top.max(span.bbox.y + span.bbox.height);
        cx_min = cx_min.min(cx);
        cx_max = cx_max.max(cx);
        cy_min = cy_min.min(cy);
        cy_max = cy_max.max(cy);
    }

    if cols_hit.len() < 2 {
        return None;
    }
    if (cx_max - cx_min) < MIN_SPAN_FRAC * col_extent {
        return None;
    }
    if (cy_max - cy_min) > median_row_h {
        return None;
    }

    Some(header_max_top + 1.0)
}

fn record_cell_token(cell: &TableCell) -> &str {
    if let [span] = cell.spans.as_slice()
        && is_data_value(span.text.trim())
    {
        return span.text.trim();
    }
    cell.text.trim()
}

fn is_decimal_record(text: &str) -> bool {
    text.contains('.') && is_data_value(text)
}

fn continues_decimal_records(row: &TableRow, next: &TableRow) -> bool {
    if row.cells.len() != next.cells.len() {
        return false;
    }
    let decimal_count = row
        .cells
        .iter()
        .filter(|cell| is_decimal_record(record_cell_token(cell)))
        .count();
    if decimal_count <= row.cells.len() / 2 {
        return false;
    }
    row.cells.iter().zip(&next.cells).all(|(cell, following)| {
        let text = record_cell_token(cell);
        let next_text = record_cell_token(following);
        if text.is_empty()
            || next_text.is_empty()
            || is_data_value(text) != is_data_value(next_text)
            || is_decimal_record(text) != is_decimal_record(next_text)
            || cell.colspan != 1
            || cell.rowspan != 1
            || following.colspan != 1
            || following.rowspan != 1
            || following.spans.is_empty()
        {
            return false;
        }
        cell.spans.first().is_some_and(|style| {
            let same_regular_style = cell.spans.iter().chain(&following.spans).all(|span| {
                !span.font_weight.is_bold() && span.font_name == style.font_name && span.font_size == style.font_size
            });
            let bold_stub = !is_data_value(text)
                && cell.spans.iter().all(|span| span.font_weight.is_bold())
                && following.spans.iter().all(|span| !span.font_weight.is_bold());
            same_regular_style || bold_stub
        })
    })
}

fn decimal_point_x(cell: &TableCell) -> Option<f32> {
    let [span] = cell.spans.as_slice() else {
        return None;
    };
    if span.rotation_degrees != 0.0 || span.wmode != 0 || span.char_x_offsets.len() != span.text.chars().count() {
        return None;
    }
    let mut points = span.text.chars().enumerate().filter(|(_, glyph)| *glyph == '.');
    let (index, _) = points.next()?;
    let x = span.char_x_offsets[index];
    (points.next().is_none() && (span.bbox.left()..=span.bbox.right()).contains(&x)).then_some(x)
}

fn group_covers_decimal_leaves(
    group: &TableRow,
    leaves: &TableRow,
    owns: impl Fn(&TableCell, &[TableCell]) -> bool,
) -> bool {
    let mut start = 0;
    for cell in &group.cells {
        let end = start + cell.colspan as usize;
        if cell.colspan > 1
            && cell.rowspan == 1
            && cell.text.chars().any(char::is_alphabetic)
            && leaves.cells.get(start..end).is_some_and(|covered| {
                covered.iter().all(|leaf| is_decimal_record(record_cell_token(leaf))) && owns(cell, covered)
            })
        {
            return true;
        }
        start = end;
    }
    false
}

fn centered_decimal_labels(row: &TableRow, body: &TableRow, columns: &[ColumnCluster]) -> bool {
    if row.cells.len() != columns.len() || body.cells.len() != columns.len() {
        return false;
    }
    row.cells
        .iter()
        .zip(&body.cells)
        .zip(columns)
        .all(|((label, value), column)| centered_decimal_pair(label, value, column.x_min, column.x_max))
}

fn centered_decimal_pair(label: &TableCell, value: &TableCell, left: f32, right: f32) -> bool {
    if !is_decimal_record(record_cell_token(label)) {
        return true;
    }
    if !is_data_value(label.text.trim()) || !is_data_value(value.text.trim()) {
        return false;
    }
    let (Some(label_point), Some(value_point)) = (decimal_point_x(label), decimal_point_x(value)) else {
        return false;
    };
    let (label, value) = (label.spans[0].bbox, value.spans[0].bbox);
    const ALIGNMENT_MARGIN: f32 = 0.12;
    let margin = (right - left) * ALIGNMENT_MARGIN;
    let center = (left + right) / 2.0;
    (label.center().x - center).abs() <= margin
        && label.left() - left > margin
        && right - label.right() > margin
        && (value.right() - right).abs() <= margin
        && value.center().x > center + margin
        && value.left() - label.left() > margin
        && value.right() - label.right() > margin
        && (label_point - value_point).abs() > margin
}

fn detect_tables_in_cluster(
    spans: &[TextSpan],
    all_lines: &[crate::elements::PathContent],
    cluster: &LineCluster,
    config: &TableDetectionConfig,
) -> Vec<Table> {
    const MIN_LINE_LENGTH: f32 = 5.0;
    const LINE_AXIS_TOL: f32 = 2.0;
    let mut h_ys: Vec<f32> = Vec::new();
    let mut v_xs: Vec<f32> = Vec::new();
    for &idx in &cluster.lines {
        let path = &all_lines[idx];
        // Rendered extents: a stroke-width-encoded rule's center and length
        // come from the drawn bar, not the geometric speck. ~keep
        let bbox = path.rendered_bbox();
        if path.is_horizontal_line(LINE_AXIS_TOL) && bbox.width > MIN_LINE_LENGTH {
            h_ys.push(bbox.center().y);
        }
        if path.is_vertical_line(LINE_AXIS_TOL) && bbox.height.abs() > MIN_LINE_LENGTH {
            v_xs.push(bbox.center().x);
        }
    }
    let mut row_ys = cluster_values(&h_ys, config.row_tolerance);
    let mut col_xs = cluster_values(&v_xs, config.column_tolerance);
    if row_ys.len() < 2 || col_xs.len() < 2 {
        return Vec::new();
    }
    row_ys.sort_by(|a, b| crate::utils::safe_float_cmp(*b, *a));
    col_xs.sort_by(|a, b| crate::utils::safe_float_cmp(*a, *b));
    // (C) WS0.3b — include a header text row sitting just ABOVE the grid's top
    // ruling (boxed by page-top / unruled above the grid) when its cells align
    // to the already-detected columns. Adds ONE row boundary above the top and
    // widens the span-assignment region to reach it; never adds columns. Returns
    // `None` (unchanged) unless the tight gate in `detect_header_row_above` holds. ~keep
    let mut assign_bbox = cluster.bbox;
    let mut inserted_header_row = false;
    if let Some(header_top) = detect_header_row_above(spans, &row_ys, &col_xs) {
        row_ys.insert(0, header_top);
        inserted_header_row = true;
        let new_height = (header_top - assign_bbox.y).max(assign_bbox.height);
        assign_bbox = crate::geometry::Rect::new(assign_bbox.x, assign_bbox.y, assign_bbox.width, new_height);
    }
    let num_rows = row_ys.len() - 1;
    let num_cols = col_xs.len() - 1;
    if num_cols < config.min_table_columns || num_cols > config.max_table_columns {
        tracing::debug!(
            check = "detect_tables_in_cluster",
            reason = "column_count",
            cols = num_cols,
            min_cols = config.min_table_columns,
            max_cols = config.max_table_columns,
            rows = num_rows,
            bbox = ?cluster.bbox,
            "table candidate rejected"
        );
        return Vec::new();
    }
    let mut cells: Vec<Vec<Vec<usize>>> = vec![vec![Vec::new(); num_cols]; num_rows];
    let mut assigned_any = false;
    for (orig_idx, span) in spans.iter().enumerate() {
        if !assign_bbox.intersects(&span.bbox) {
            continue;
        }
        let cx = span.bbox.center().x;
        let cy = span.bbox.center().y;
        let row_idx = (0..num_rows).find(|&r| cy <= row_ys[r] && cy >= row_ys[r + 1]);
        let col_idx = (0..num_cols).find(|&c| cx >= col_xs[c] && cx <= col_xs[c + 1]);
        if let (Some(r), Some(c)) = (row_idx, col_idx) {
            cells[r][c].push(orig_idx);
            assigned_any = true;
        }
    }
    if !assigned_any {
        return Vec::new();
    }
    let columns: Vec<ColumnCluster> = (0..num_cols)
        .map(|c| ColumnCluster {
            x_center: (col_xs[c] + col_xs[c + 1]) / 2.0,
            x_min: col_xs[c],
            x_max: col_xs[c + 1],
            span_indices: Vec::new(),
        })
        .collect();
    let all_rows: Vec<RowCluster> = (0..num_rows)
        .map(|r| RowCluster {
            y_center: (row_ys[r] + row_ys[r + 1]) / 2.0,
            y_min: row_ys[r + 1],
            y_max: row_ys[r],
            span_indices: Vec::new(),
        })
        .collect();
    let grid_full = GridStructure {
        columns: columns.clone(),
        rows: all_rows.clone(),
        cells: cells.clone(),
    };
    let mut tables = Vec::new();
    let mut current_start_row = 0;
    while current_start_row < num_rows {
        if grid_full.is_row_empty(current_start_row) {
            current_start_row += 1;
            continue;
        }
        let mut current_end_row = current_start_row;
        while current_end_row < num_rows {
            if grid_full.is_row_empty(current_end_row) {
                break;
            }
            current_end_row += 1;
        }
        if current_end_row > current_start_row {
            let sub_cells = cells[current_start_row..current_end_row].to_vec();
            let sub_rows = all_rows[current_start_row..current_end_row].to_vec();
            let mut grid = GridStructure {
                columns: columns.clone(),
                rows: sub_rows,
                cells: sub_cells,
            };
            grid = grid.trim_empty_columns();
            if validate_table_structure_internal(&grid, config) {
                // (C) WS0.3b — the inserted header row (global row 0) lives in the
                // first non-empty run, so it is local row 0 of this sub-table when
                // `current_start_row == 0`. Protect it from colspan merging. ~keep
                let protected_header_rows = usize::from(inserted_header_row && current_start_row == 0);
                let mut table = grid_to_table(
                    &grid,
                    spans,
                    Some(detect_merged_cells_visually(
                        &grid,
                        spans,
                        cluster,
                        all_lines,
                        protected_header_rows,
                    )),
                );
                let mut min_y = f32::INFINITY;
                let mut max_y = f32::NEG_INFINITY;
                for r in &grid.rows {
                    min_y = min_y.min(r.y_min);
                    max_y = max_y.max(r.y_max);
                }
                table.bbox = Some(crate::geometry::Rect::new(
                    cluster.bbox.x,
                    min_y,
                    cluster.bbox.width,
                    max_y - min_y,
                ));
                let mut header_rows_detected = 0;
                let table_width = cluster.bbox.width;
                let long_rules_at = |row_bottom: f32| {
                    cluster.lines.iter().map(|&idx| &all_lines[idx]).filter(move |path| {
                        let rendered = path.rendered_bbox();
                        path.is_horizontal_line(LINE_AXIS_TOL)
                            && rendered.width > table_width * 0.8
                            && (rendered.center().y - row_bottom).abs() < config.row_tolerance
                    })
                };
                let solid_rule_weight = |row_bottom| {
                    long_rules_at(row_bottom)
                        .filter(|path| source_headers::dark_solid_stroke(path))
                        .map(|path| path.stroke_width)
                        .filter(|width| width.is_finite() && *width > 0.0)
                        .max_by(f32::total_cmp)
                };
                for r in 0..table.rows.len().min(3) {
                    let row_bottom = grid.rows[r].y_min;
                    let has_separator = long_rules_at(row_bottom).next().is_some();
                    // A spanning heading over centered decimal leaves can establish a header
                    // band even when the rules below the leaves and records have equal weight. ~keep
                    if r > 0
                        && table
                            .rows
                            .get(r + 1)
                            .is_some_and(|next| continues_decimal_records(&table.rows[r], next))
                    {
                        const HEADER_RULE_WEIGHT_CONTRAST: f32 = 0.5;
                        let header_boundary = solid_rule_weight(row_bottom)
                            .zip(solid_rule_weight(grid.rows[r + 1].y_min))
                            .is_some_and(|(header, body)| {
                                header - body >= HEADER_RULE_WEIGHT_CONTRAST
                                    || (r == 1
                                        && header == body
                                        && group_covers_decimal_leaves(&table.rows[0], &table.rows[r], |_, _| true))
                            });
                        if r == 1
                            && header_boundary
                            && centered_decimal_labels(&table.rows[r], &table.rows[r + 1], &grid.columns)
                            && let (Some(first), Some(last)) = (grid.columns.first(), grid.columns.last())
                            && source_headers::has_painted_header_background(
                                crate::geometry::Rect::new(
                                    first.x_min,
                                    row_bottom,
                                    last.x_max - first.x_min,
                                    grid.rows[0].y_max - row_bottom,
                                ),
                                all_lines.iter(),
                            )
                        {
                            header_rows_detected = r + 1;
                        }
                        break;
                    }
                    if has_separator {
                        header_rows_detected = r + 1;
                    } else if r == 0 && table.rows[r].has_colspan() {
                        header_rows_detected = 1;
                    } else {
                        break;
                    }
                }
                if header_rows_detected > 0 {
                    table.has_header = true;
                    for r in 0..header_rows_detected {
                        if r < table.rows.len() {
                            table.rows[r].is_header = true;
                            for cell in &mut table.rows[r].cells {
                                cell.is_header = true;
                            }
                        }
                    }
                }
                tables.push(table);
            }
        }
        current_start_row = current_end_row + 1;
    }
    tables
}

fn detect_merged_cells_visually(
    grid: &GridStructure,
    spans: &[TextSpan],
    cluster: &LineCluster,
    all_lines: &[crate::elements::PathContent],
    protected_header_rows: usize,
) -> Vec<Vec<CellMergeInfo>> {
    let num_rows = grid.cells.len();
    let num_cols = grid.columns.len();
    const LINE_TOLERANCE: f32 = 2.0;
    let mut merge_info: Vec<Vec<CellMergeInfo>> = (0..num_rows)
        .map(|_| {
            (0..num_cols)
                .map(|_| CellMergeInfo {
                    colspan: 1,
                    rowspan: 1,
                    covered: false,
                })
                .collect()
        })
        .collect();
    for r in 0..num_rows {
        // (C) WS0.3b — a header row reconstructed from the unruled strip ABOVE
        // the grid has no vertical rulings in its band, which would otherwise
        // colspan-merge its distinct column cells into one (dropping every cell
        // but the first). Its cells were already verified to align to separate
        // columns, so skip colspan merging for these leading rows. ~keep
        if r < protected_header_rows {
            continue;
        }
        let mut c = 0;
        while c < num_cols {
            if merge_info[r][c].covered {
                c += 1;
                continue;
            }
            let mut colspan = 1;
            let mut cell_text_width: f32 = 0.0;
            for &idx in &grid.cells[r][c] {
                cell_text_width = cell_text_width.max(spans[idx].bbox.width);
            }
            let mut total_cell_width = grid.columns[c].x_max - grid.columns[c].x_min;
            for next_c in (c + 1)..num_cols {
                let separator_x = grid.columns[next_c].x_min;
                let y_min = grid.rows[r].y_min;
                let y_max = grid.rows[r].y_max;
                let has_separator = cluster.lines.iter().any(|&idx| {
                    let path = &all_lines[idx];
                    // Rendered extents: a stroke-width-encoded column rule
                    // crosses every row its drawn bar spans, not just the
                    // band around its geometric midline. ~keep
                    let rendered = path.rendered_bbox();
                    path.is_vertical_line(LINE_TOLERANCE)
                        && (rendered.center().x - separator_x).abs() < LINE_TOLERANCE
                        && rendered.y < y_max
                        && (rendered.y + rendered.height) > y_min
                });
                if !has_separator || (cell_text_width > total_cell_width + 2.0) {
                    colspan += 1;
                    total_cell_width += grid.columns[next_c].x_max - grid.columns[next_c].x_min;
                } else {
                    break;
                }
            }
            if colspan > 1 {
                merge_info[r][c].colspan = colspan;
                for i in 1..colspan {
                    merge_info[r][c + i as usize].covered = true;
                }
            }
            c += colspan as usize;
        }
    }
    for c in 0..num_cols {
        let mut r = 0;
        while r < num_rows {
            if merge_info[r][c].covered {
                r += 1;
                continue;
            }
            let mut rowspan = 1;
            let current_colspan = merge_info[r][c].colspan;
            for next_r in (r + 1)..num_rows {
                let separator_y = grid.rows[next_r].y_max;
                let x_min = grid.columns[c].x_min;
                let x_max = grid.columns[c + current_colspan as usize - 1].x_max;
                let has_separator = cluster.lines.iter().any(|&idx| {
                    let path = &all_lines[idx];
                    // Rendered extents, mirroring the colspan check above: a
                    // row rule encoded as a short vertical segment with a
                    // table-width stroke spans every column its drawn bar
                    // crosses. ~keep
                    let rendered = path.rendered_bbox();
                    path.is_horizontal_line(LINE_TOLERANCE)
                        && (rendered.center().y - separator_y).abs() < LINE_TOLERANCE
                        && rendered.x < x_max
                        && (rendered.x + rendered.width) > x_min
                });
                if !has_separator {
                    rowspan += 1;
                } else {
                    break;
                }
            }
            if rowspan > 1 {
                merge_info[r][c].rowspan = rowspan;
                for i in 1..rowspan {
                    merge_info[r + i as usize][c].covered = true;
                    for j in 1..current_colspan {
                        merge_info[r + i as usize][c + j as usize].covered = true;
                    }
                }
            }
            r += rowspan as usize;
        }
    }
    merge_info
}

/// Snap tolerance: parallel lines within this distance share a coordinate.
const SNAP_TOL: f32 = 3.0;
/// Join tolerance: collinear segments within this gap are merged.
const JOIN_TOL: f32 = 3.0;
/// Minimum edge length after merging; shorter edges are discarded.
const MIN_EDGE_LEN: f32 = 5.0;
/// Minimum number of short segments at the same coordinate to consider them a
/// dotted/dashed line candidate.
const DOTTED_MIN_SEGMENTS: usize = 3;
/// Minimum total span (in pt) of collinear short segments to reconstitute them
/// as a single continuous edge.
const DOTTED_MIN_SPAN: f32 = 50.0;
/// Snap precision for grouping dotted-line segments by coordinate (0.1 pt).
const DOTTED_COORD_SNAP: f32 = 10.0; // multiplier: coord * DOTTED_COORD_SNAP → i32 key ~keep

/// A horizontal or vertical edge (segment).
#[derive(Debug, Clone, Copy)]
struct Edge {
    /// For H edges: the shared y coordinate. For V edges: the shared x coordinate.
    coord: f32,
    /// Start of the range (min x for H, min y for V).
    start: f32,
    /// End of the range (max x for H, max y for V).
    end: f32,
}

/// An intersection point on the grid.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Intersection {
    x: f32,
    y: f32,
}

/// The box (left, bottom, right, top) that holds `group_cells`.
fn group_box(group_cells: &[IntersectionCell]) -> [f32; 4] {
    let left = group_cells.iter().map(|c| c.x1).fold(f32::INFINITY, f32::min);
    let bottom = group_cells.iter().map(|c| c.y1).fold(f32::INFINITY, f32::min);
    let right = group_cells.iter().map(|c| c.x2).fold(f32::NEG_INFINITY, f32::max);
    let top = group_cells.iter().map(|c| c.y2).fold(f32::NEG_INFINITY, f32::max);
    [left, bottom, right, top]
}

/// A row whose cell is exactly one closed-box cell wide and lies inside it is the label band of that box.
/// Marked as a header row it skips the text-position row split, so the lines of one label stay one cell.
/// When the band follows only rows that lie above the box (a title spanning the labels), those rows are
/// header rows too. Left as body rows, they put the first header row below a body row, and the Markdown
/// writer then emits an empty header row above the title.
///
/// A band with no body rows under it then stays a one-row, header-only grid, and `Table::is_real_grid`
/// rejects it (a table needs two rows). That rejection keeps a box of bit fields, whose one closed-box
/// cell is a data cell, out of the output as a table. ~keep
fn mark_closed_box_label_rows(rows: &mut [TableRow], group_cells: &[IntersectionCell]) {
    for boxed in group_cells.iter().filter(|cell| cell.closed_box) {
        let above_box = |row: &TableRow| {
            let mut boxes = row.cells.iter().filter_map(|cell| cell.bbox).peekable();
            boxes.peek().is_some() && boxes.all(|b| b.y >= boxed.y2 - SNAP_TOL)
        };
        let is_band = |row: &TableRow| {
            row.cells.iter().any(|cell| {
                cell.bbox.is_some_and(|b| {
                    (b.x - boxed.x1).abs() <= SNAP_TOL
                        && (b.x + b.width - boxed.x2).abs() <= SNAP_TOL
                        && b.y >= boxed.y1 - SNAP_TOL
                        && b.y + b.height <= boxed.y2 + SNAP_TOL
                })
            })
        };
        let Some(band) = rows.iter().position(is_band) else {
            continue;
        };
        let title_rows = if rows[..band].iter().all(above_box) { band } else { 0 };
        for (index, row) in rows.iter_mut().enumerate() {
            if index < title_rows || is_band(row) {
                row.is_header = true;
                for cell in &mut row.cells {
                    cell.is_header = true;
                }
            }
        }
    }
}

/// Flag each table whose box shares at least half of the smaller area with the box of a closed-box group.
fn mark_closed_box_tables(mut tables: Vec<Table>, closed_box_groups: &[[f32; 4]]) -> Vec<Table> {
    for table in &mut tables {
        let Some(bbox) = table.bbox else { continue };
        let (left, bottom, right, top) = (bbox.x, bbox.y, bbox.x + bbox.width, bbox.y + bbox.height);
        table.closed_box = closed_box_groups.iter().any(|&[l, b, r, t]| {
            let (width, height) = (right.min(r) - left.max(l), top.min(t) - bottom.max(b));
            let smaller = ((right - left) * (top - bottom)).min((r - l) * (t - b));
            width > 0.0 && height > 0.0 && width * height >= 0.5 * smaller
        });
    }
    tables
}

/// A rectangular cell defined by four corner intersections.
#[derive(Debug, Clone, Copy)]
struct IntersectionCell {
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    /// The closed-box clause formed this cell: the base widening test would not have. ~keep
    closed_box: bool,
}

/// Extract horizontal and vertical edges from path content, decomposing rectangles.
fn extract_edges(lines: &[crate::elements::PathContent]) -> (Vec<Edge>, Vec<Edge>) {
    const LINE_AXIS_TOL: f32 = 2.0;
    let mut h_edges: Vec<Edge> = Vec::new();
    let mut v_edges: Vec<Edge> = Vec::new();

    let mut rectangles = Vec::new();
    for path in lines {
        if path.is_horizontal_line(LINE_AXIS_TOL) {
            // Rendered extents so a stroke-width-encoded rule contributes
            // the edge its drawn bar covers, not its geometric speck
            // Identical to `bbox` for ordinary thin rules. ~keep
            let rendered = path.rendered_bbox();
            h_edges.push(Edge {
                coord: rendered.center().y,
                start: rendered.left(),
                end: rendered.right(),
            });
        } else if path.is_vertical_line(LINE_AXIS_TOL) {
            let rendered = path.rendered_bbox();
            v_edges.push(Edge {
                coord: rendered.center().x,
                start: rendered.top(),
                end: rendered.bottom(),
            });
        } else if path.is_rectangle() {
            rectangles.push(path);
        }
    }

    // Thin filled bars are rules too. Merge only these explicit rules before
    // considering broad rectangles, so a background cannot justify itself. ~keep
    let mut ruled_h = h_edges.clone();
    let mut ruled_v = v_edges.clone();
    snap_and_merge(&mut ruled_h);
    snap_and_merge(&mut ruled_v);
    for path in &rectangles {
        let bbox = &path.bbox;
        let (l, r, t, b) = (bbox.left(), bbox.right(), bbox.top(), bbox.bottom());
        // Producers can paint both a cell background and an inset text background.
        // Their sides are padding, not columns, when drawn rules already close
        // this row band around them. Keep unruled fills (e.g. zebra tables). ~keep
        let inset_background = path.has_fill()
            && !path.has_stroke()
            && rectangles.iter().any(|outer| {
                outer.has_fill()
                    && !outer.has_stroke()
                    && outer.fill_color == path.fill_color
                    && outer.bbox.left() < l - SNAP_TOL
                    && outer.bbox.right() > r + SNAP_TOL
                    && (outer.bbox.top() - t).abs() <= SNAP_TOL
                    && (outer.bbox.bottom() - b).abs() <= SNAP_TOL
            });
        let inside_ruled_band = inset_background
            && ruled_h.iter().any(|top| {
                (top.coord - t).abs() <= SNAP_TOL
                    && top.start <= l + SNAP_TOL
                    && top.end >= r - SNAP_TOL
                    && ruled_h.iter().any(|bottom| {
                        (bottom.coord - b).abs() <= SNAP_TOL
                            && bottom.start <= l + SNAP_TOL
                            && bottom.end >= r - SNAP_TOL
                            && [true, false].into_iter().all(|left| {
                                ruled_v.iter().any(|side| {
                                    side.start <= t + SNAP_TOL
                                        && side.end >= b - SNAP_TOL
                                        && if left {
                                            side.coord <= l + SNAP_TOL
                                                && side.coord >= top.start.max(bottom.start) - SNAP_TOL
                                        } else {
                                            side.coord >= r - SNAP_TOL
                                                && side.coord <= top.end.min(bottom.end) + SNAP_TOL
                                        }
                                })
                            })
                    })
            });
        if inside_ruled_band || fill_backgrounds::nested_inside_ruled_fill(path, &rectangles, &ruled_h, &ruled_v) {
            continue;
        }
        h_edges.push(Edge {
            coord: t,
            start: l,
            end: r,
        });
        h_edges.push(Edge {
            coord: b,
            start: l,
            end: r,
        });
        v_edges.push(Edge {
            coord: l,
            start: t,
            end: b,
        });
        v_edges.push(Edge {
            coord: r,
            start: t,
            end: b,
        });
    }
    (h_edges, v_edges)
}

/// Snap parallel edges within `SNAP_TOL` to the same coordinate, join collinear
/// segments within `JOIN_TOL`, and discard edges shorter than `MIN_EDGE_LEN`.
fn snap_and_merge(edges: &mut Vec<Edge>) {
    snap_edges(edges);
    join_collinear_edges(edges);
    reconstitute_dotted_lines(edges);
}

/// Phase 1: Sort edges by coord and snap nearby coordinates (within `SNAP_TOL`)
/// to the first coordinate in each group.
fn snap_edges(edges: &mut [Edge]) {
    if edges.is_empty() {
        return;
    }
    edges.sort_by(|a, b| crate::utils::safe_float_cmp(a.coord, b.coord));

    let mut i = 0;
    while i < edges.len() {
        let base_coord = edges[i].coord;
        let mut j = i + 1;
        while j < edges.len() && (edges[j].coord - base_coord).abs() <= SNAP_TOL {
            edges[j].coord = base_coord;
            j += 1;
        }
        i = j;
    }
}

/// Phase 2: Sort by (coord, start) and merge overlapping or adjacent collinear
/// segments into single edges.
fn join_collinear_edges(edges: &mut Vec<Edge>) {
    if edges.is_empty() {
        return;
    }
    // Sort by coord then start so a single sweep handles chains of touching
    // segments regardless of the order they were originally collected. ~keep
    edges.sort_by(|a, b| {
        crate::utils::safe_float_cmp(a.coord, b.coord).then_with(|| crate::utils::safe_float_cmp(a.start, b.start))
    });

    let mut merged: Vec<Edge> = Vec::new();
    for &edge in edges.iter() {
        // Use SNAP_TOL for the coord comparison (not f32::EPSILON) so that
        // edges whose coords were snapped from slightly different originals
        // still join correctly. ~keep
        let should_merge = merged.last().is_some_and(|prev: &Edge| {
            (prev.coord - edge.coord).abs() <= SNAP_TOL && edge.start <= prev.end + JOIN_TOL
        });
        if should_merge {
            let prev = merged.last_mut().unwrap();
            prev.end = prev.end.max(edge.end);
        } else {
            merged.push(edge);
        }
    }

    *edges = merged;
}

/// Phase 3: Group short segments (below `MIN_EDGE_LEN`) by coordinate.  When a
/// group has >= `DOTTED_MIN_SEGMENTS` members spanning >= `DOTTED_MIN_SPAN`
/// points, replace them with a single long edge. Short segments that do not
/// qualify are discarded.
fn reconstitute_dotted_lines(edges: &mut Vec<Edge>) {
    let mut dotted_groups: HashMap<i32, Vec<Edge>> = HashMap::new();
    let mut long_edges: Vec<Edge> = Vec::new();

    for &edge in edges.iter() {
        if (edge.end - edge.start) >= MIN_EDGE_LEN {
            long_edges.push(edge);
        } else {
            let key = (edge.coord * DOTTED_COORD_SNAP).round() as i32;
            dotted_groups.entry(key).or_default().push(edge);
        }
    }

    // Iterate in sorted key order: `dotted_groups` is a HashMap (per-process-
    // randomized), and the reconstituted edges are appended to `long_edges`
    // (which becomes `*edges`), so HashMap order would leak into edge order and,
    // downstream, table-cell/region order. Sorting the snapped-coordinate keys
    // makes it deterministic. ~keep
    let mut dotted_keys: Vec<i32> = dotted_groups.keys().copied().collect();
    dotted_keys.sort_unstable();
    for key in dotted_keys {
        let segments = &dotted_groups[&key];
        if segments.len() >= DOTTED_MIN_SEGMENTS {
            let min_start = segments
                .iter()
                .map(|e| e.start)
                .min_by(|a, b| crate::utils::safe_float_cmp(*a, *b))
                .unwrap();
            let max_end = segments
                .iter()
                .map(|e| e.end)
                .max_by(|a, b| crate::utils::safe_float_cmp(*a, *b))
                .unwrap();
            let total_span = max_end - min_start;
            if total_span >= DOTTED_MIN_SPAN {
                // Use the coordinate of the first segment (they are all snapped
                // to the same value within SNAP_TOL anyway). ~keep
                long_edges.push(Edge {
                    coord: segments[0].coord,
                    start: min_start,
                    end: max_end,
                });
            }
        }
    }

    // No additional short-edge discard needed: long_edges already excludes
    // short segments that were not reconstituted. ~keep
    *edges = long_edges;
}

/// Remove orphan edges that have no plausible counterpart in the other axis.
///
/// For each H-edge, keep it only if at least one V-edge has an X coordinate
/// within the H-edge's X-range (with generous tolerance).
/// For each V-edge, keep it only if at least one H-edge has an X-range that
/// overlaps with the V-edge's X coordinate (with generous tolerance).
///
/// This is purely an X-range overlap check. The Y-axis relationship is
/// intentionally ignored because the extended grid projects V-line X positions
/// across all H-line Y positions regardless of whether they share Y ranges
/// (e.g., Census tables where H-lines and V-lines occupy different Y regions).
fn filter_edges_by_coverage(h_edges: &mut Vec<Edge>, v_edges: &mut Vec<Edge>) {
    let all_x_min = h_edges
        .iter()
        .map(|e| e.start)
        .chain(v_edges.iter().map(|e| e.coord))
        .fold(f32::INFINITY, f32::min);
    let all_x_max = h_edges
        .iter()
        .map(|e| e.end)
        .chain(v_edges.iter().map(|e| e.coord))
        .fold(f32::NEG_INFINITY, f32::max);
    let x_span = (all_x_max - all_x_min).max(1.0);
    let x_tol = x_span * 0.5;

    h_edges.retain(|h| {
        v_edges
            .iter()
            .any(|v| v.coord >= h.start - x_tol && v.coord <= h.end + x_tol)
    });

    v_edges.retain(|v| {
        h_edges
            .iter()
            .any(|h| v.coord >= h.start - x_tol && v.coord <= h.end + x_tol)
    });
}

/// Find all intersection points where an H edge and a V edge actually cross.
fn find_intersections(h_edges: &[Edge], v_edges: &[Edge]) -> Vec<Intersection> {
    let mut pts: Vec<Intersection> = Vec::new();
    for h in h_edges {
        for v in v_edges {
            if v.coord >= h.start - SNAP_TOL
                && v.coord <= h.end + SNAP_TOL
                && h.coord >= v.start - SNAP_TOL
                && h.coord <= v.end + SNAP_TOL
            {
                pts.push(Intersection { x: v.coord, y: h.coord });
            }
        }
    }
    pts.sort_by(|a, b| crate::utils::safe_float_cmp(a.x, b.x).then_with(|| crate::utils::safe_float_cmp(a.y, b.y)));
    pts.dedup_by(|a, b| (a.x - b.x).abs() <= SNAP_TOL && (a.y - b.y).abs() <= SNAP_TOL);
    pts
}

/// Tolerance for judging whether a V edge spans a *candidate cell's* Y-range, at
/// cell-construction time in `build_cells_from_intersections`.
///
/// This is deliberately a SEPARATE constant from `BAND_RULE_SPAN_TOL`, not a reuse of it, even
/// though both answer the same shape of question ("does this edge actually run through the
/// range?") on opposite axes. `BAND_RULE_SPAN_TOL` was tightened from 3.0 (`SNAP_TOL`) down to
/// 1.0 specifically because on the X axis a too-LOOSE tolerance was the bug: it let a V rule that
/// fell up to 3pt short *at each end* still count as dividing a row's columns, manufacturing a
/// phantom column boundary the drawn rule did not justify (xberg-io/xberg#1588). The fix needed
/// to be conservative in the direction of NOT crediting a short edge.
///
/// On the Y axis the failure direction is the opposite. A too-TIGHT tolerance here does not merely
/// merge columns within a row that still exists — it can stop the row's cell from forming at all
/// (xberg-io/xberg#1601), which is the more severe failure. A per-cell rule drawn a few points
/// short of its own row's true top/bottom (ordinary visual padding) must still count as spanning
/// that row, while a phantom cell bridging two physically separate ruled regions — tens of points
/// apart (40pt in this file's `gh1601_graphics_free_gap_does_not_bridge_two_tables` fixture, 54pt
/// in the reporter's carrier document) — must not. `BAND_RULE_SPAN_TOL`'s 1.0pt is too tight for
/// the first case; reusing it would silently drop legitimate padded-rule tables' rows. 6.0pt sits
/// roughly 1-3x above a "a few points" (2-5pt) legitimate inset and roughly 7x below the smallest
/// observed phantom-cell gap in either direction (40 / 6 ≈ 6.7, 54 / 6 ≈ 9), so it separates the
/// two classes with comfortable margin on both sides without conflating this axis's tolerance with
/// the X axis's differently-motivated one. ~keep
const CELL_RULE_SPAN_TOL: f32 = 6.0;

/// Cap on how many widened candidate columns `build_cells_from_intersections` tries per
/// starting corner once the nearest crossing cannot close a cell (`divider_ends_below`).
/// Each extra candidate re-scans `v_edges`/`h_edges` inside `side_closes`/`band_is_ruled`,
/// so an unbounded retry turns the outer O(nx*ny) loop into O(nx^2*ny*E) on input with a
/// broken divider at every column — PR #1807's own description reports four large corpus
/// files timing out from exactly this. Measured maximum candidate index actually needed:
/// 2 across `pdf_grouped_table_headers` + `pdf_spanning_table_cells`, 3 across the full
/// `spatial_table_detector` unit-test module (including
/// `header_cell_search_skips_nonclosing_inner_corner`). 8 leaves comfortable headroom
/// above both without reintroducing the unbounded scan. ~keep
const MAX_HEADER_CELL_WIDENING_CANDIDATES: usize = 8;

/// Widest horizontal span `build_cells_from_intersections` closes when no H rule crosses it.
///
/// Two ruled grids side by side on one sheet that share row bands put a crossing at each corner
/// of the graphics-free strip between them, so the strip reads as one very wide cell and joins
/// the grids into one table (xberg-io/xberg#3377). A cell's top and bottom are its H rules: a
/// span wider than this with no rule across it is a gap between grids, not a cell. Narrower
/// spans stay closed because a rule is often drawn a few points short of a cell edge; 60pt
/// clears that slop and the widest ordinary column separation. A real bridging rule — a shared
/// banded table's row rule or a merged cell's boundary — keeps its span at any width. ~keep
const MAX_UNRULED_CELL_X_GAP: f32 = 60.0;

/// Fewest distinct row bands that must hold text in an unruled strip for it to be a column.
const MIN_TEXT_COLUMN_ROW_BANDS: usize = 2;

/// Whether text centred strictly between `x1` and `x2` falls in at least
/// `MIN_TEXT_COLUMN_ROW_BANDS` distinct row bands of `ys`. A single caption or margin note in a
/// gutter is one band, and text of a neighbouring column (centred left or right of the strip)
/// is not the strip's. A centre belongs to the band that contains it exactly; the snap
/// tolerance only places a centre on a rule.
fn strip_holds_text_column(x1: f32, x2: f32, ys: &[f32], text_centers: &[(f32, f32)]) -> bool {
    let mut bands = std::collections::BTreeSet::new();
    for &(cx, cy) in text_centers {
        if cx <= x1 || cx >= x2 {
            continue;
        }
        let band = ys
            .windows(2)
            .position(|pair| cy >= pair[0] && cy < pair[1])
            .or_else(|| {
                ys.windows(2)
                    .position(|pair| cy >= pair[0] - SNAP_TOL && cy <= pair[1] + SNAP_TOL)
            });
        if let Some(band) = band {
            bands.insert(band);
            if bands.len() >= MIN_TEXT_COLUMN_ROW_BANDS {
                return true;
            }
        }
    }
    false
}

/// Centres of the unrotated horizontal spans: rotated or vertical text is not a table column
/// in the page's row bands.
fn horizontal_text_centers(spans: &[TextSpan]) -> Vec<(f32, f32)> {
    spans
        .iter()
        .filter(|span| span.rotation_degrees == 0.0 && span.wmode == 0)
        .map(|span| {
            let center = span.bbox.center();
            (center.x, center.y)
        })
        .collect()
}

/// Build cells from intersection points.
/// A cell exists when all four corners (x1,y1), (x2,y1), (x1,y2), (x2,y2) are present
/// and there is no intermediate intersection between them on either axis.
///
/// `text_centers` are the centres of unrotated horizontal spans; they decide whether an
/// over-wide unruled span is a text column (a cell) or an empty gap between grids.
fn build_cells_from_intersections(
    pts: &[Intersection],
    h_edges: &[Edge],
    v_edges: &[Edge],
    text_centers: &[(f32, f32)],
) -> Vec<IntersectionCell> {
    use std::collections::BTreeSet;

    let mut xs: Vec<f32> = pts.iter().map(|p| p.x).collect();
    let mut ys: Vec<f32> = pts.iter().map(|p| p.y).collect();
    xs.sort_by(|a, b| crate::utils::safe_float_cmp(*a, *b));
    xs.dedup_by(|a, b| (*a - *b).abs() <= SNAP_TOL);
    ys.sort_by(|a, b| crate::utils::safe_float_cmp(*a, *b));
    ys.dedup_by(|a, b| (*a - *b).abs() <= SNAP_TOL);

    let x_idx = |xv: f32| -> Option<usize> { xs.iter().position(|&c| (c - xv).abs() <= SNAP_TOL) };
    let y_idx = |yv: f32| -> Option<usize> { ys.iter().position(|&c| (c - yv).abs() <= SNAP_TOL) };

    let nx = xs.len();
    let ny = ys.len();
    let mut present: BTreeSet<usize> = BTreeSet::new();
    for p in pts {
        if let (Some(xi), Some(yi)) = (x_idx(p.x), y_idx(p.y)) {
            present.insert(yi * nx + xi);
        }
    }

    let has = |xi: usize, yi: usize| -> bool { present.contains(&(yi * nx + xi)) };

    // Four corners are not four sides. Two unrelated ruled grids that share column X-positions
    // (the same field layout repeated after a section heading) put crossing points at all four
    // corners of the graphics-free gap between them, and a cell there swallows whatever text
    // sits in the gap (xberg-io/xberg#1601). So a cell forms only when each side is a drawn V
    // edge spanning its Y-range, or when the band between the cell's own top and bottom H rules
    // is part of a grid: a drawn rule crosses it strictly inside those rules' ends, or drawn
    // rules close both ends. That keeps rows whose sides are not drawn in that row: merged cells
    // and full-width section rows, and a zebra-shaded table's unshaded rows, where the only edges
    // at the outer x are the shaded neighbours' fill sides. A rule at one end only (an enclosing
    // table's column rule) or past them (a page frame) runs alongside a gap without closing it.
    // `band_column_groups` (xberg-io/xberg#1580) then merges any boundary no rule divides.
    // `CELL_RULE_SPAN_TOL`'s doc comment says why this axis does not share
    // `BAND_RULE_SPAN_TOL`. ~keep
    let spans_band = |edge: &Edge, y_lo: f32, y_hi: f32| -> bool {
        edge.start <= y_lo + CELL_RULE_SPAN_TOL && edge.end >= y_hi - CELL_RULE_SPAN_TOL
    };
    let v_edge_spans = |x: f32, y_lo: f32, y_hi: f32| -> bool {
        v_edges
            .iter()
            .any(|edge| (edge.coord - x).abs() <= SNAP_TOL && spans_band(edge, y_lo, y_hi))
    };

    let h_edge_across = |y: f32, x1: f32, x2: f32| -> Option<&Edge> {
        h_edges
            .iter()
            .find(|edge| (edge.coord - y).abs() <= SNAP_TOL && edge.start <= x1 + SNAP_TOL && edge.end >= x2 - SNAP_TOL)
    };

    // An H rule drawn across both X ends of a candidate cell bounds one continuous row. ~keep
    let h_rule_spans = |x1: f32, x2: f32, y_lo: f32, y_hi: f32| -> bool {
        h_edges.iter().any(|edge| {
            edge.coord >= y_lo - SNAP_TOL
                && edge.coord <= y_hi + SNAP_TOL
                && edge.start <= x1 + SNAP_TOL
                && edge.end >= x2 - SNAP_TOL
        })
    };
    let band_is_ruled = |x1: f32, x2: f32, y_lo: f32, y_hi: f32| -> bool {
        let (Some(top), Some(bottom)) = (h_edge_across(y_lo, x1, x2), h_edge_across(y_hi, x1, x2)) else {
            return false;
        };
        let (from, to) = (top.start.max(bottom.start), top.end.min(bottom.end));
        (v_edge_spans(from, y_lo, y_hi) && v_edge_spans(to, y_lo, y_hi))
            || v_edges
                .iter()
                .any(|edge| edge.coord > from + SNAP_TOL && edge.coord < to - SNAP_TOL && spans_band(edge, y_lo, y_hi))
    };

    let mut cells = Vec::new();
    for yi in 0..ny {
        for xi in 0..nx {
            if !has(xi, yi) {
                continue;
            }
            // A divider may end at this row boundary. Try farther crossings
            // when the nearest one cannot close a cell above it. ~keep
            let nearest = ((xi + 1)..nx).find(|&next| has(next, yi));
            let base_divider_ends_below = nearest.is_some_and(|next| {
                v_edges.iter().any(|edge| {
                    (edge.coord - xs[next]).abs() <= SNAP_TOL
                        && edge.start < ys[yi] - SNAP_TOL
                        && (edge.end - ys[yi]).abs() <= CELL_RULE_SPAN_TOL
                })
            });
            // A box drawn as one closed cell holds dividers that rise from its lower rule and stop
            // inside it. The nearest crossing then has nothing above it, and the cell widens past it
            // as it does past a divider that ends below the rule. ~keep
            let divider_ends_below =
                base_divider_ends_below || nearest.is_some_and(|next| !((yi + 1)..ny).any(|above| has(next, above)));
            for (candidate, nxi) in ((xi + 1)..nx).filter(|&nxi| has(nxi, yi)).enumerate() {
                if candidate > 0 && (!divider_ends_below || candidate > MAX_HEADER_CELL_WIDENING_CANDIDATES) {
                    break;
                }
                let side_closes = |x: f32, nyi: usize| -> bool {
                    v_edge_spans(x, ys[yi], ys[nyi]) || band_is_ruled(xs[xi], xs[nxi], ys[yi], ys[nyi])
                };
                // A neighbouring row separator may end at just one side of a
                // spanning cell. Find a closing boundary on both sides rather
                // than abandoning the cell at that one-sided crossing. ~keep
                let mut next_yi = None;
                for (candidate_y, nyi) in ((yi + 1)..ny)
                    .filter(|&nyi| has(xi, nyi) && side_closes(xs[xi], nyi))
                    .enumerate()
                {
                    if has(nxi, nyi)
                        && side_closes(xs[nxi], nyi)
                        && (candidate_y == 0
                            || (v_edge_spans(xs[xi], ys[yi], ys[nyi])
                                && v_edge_spans(xs[nxi], ys[yi], ys[nyi])
                                && h_edge_across(ys[yi], xs[xi], xs[nxi]).is_some()
                                && h_edge_across(ys[nyi], xs[xi], xs[nxi]).is_some()))
                    {
                        next_yi = Some(nyi);
                        break;
                    }
                    // Only skip crossings from a neighbouring cell. A rule
                    // entering this cell is a real internal boundary, even if
                    // it cannot close at the chosen right edge. ~keep
                    if h_edges.iter().any(|edge| {
                        (edge.coord - ys[nyi]).abs() <= SNAP_TOL
                            && edge.end > xs[xi] + SNAP_TOL
                            && edge.start < xs[nxi] - SNAP_TOL
                    }) {
                        break;
                    }
                }

                if let Some(nyi) = next_yi
                    && (candidate == 0
                        || (v_edge_spans(xs[xi], ys[yi], ys[nyi])
                            && v_edge_spans(xs[nxi], ys[yi], ys[nyi])
                            && h_edge_across(ys[yi], xs[xi], xs[nxi]).is_some()
                            && h_edge_across(ys[nyi], xs[xi], xs[nxi]).is_some()))
                    // An over-wide span with no H rule across it is the graphics-free gap between
                    // two side-by-side grids, not a cell, unless text runs down it as a column: a
                    // table's text column whose own rows are unruled (xberg-io/xberg#3429, SGS lab
                    // reports). A caption or stray label in the gutter is one row band, not a
                    // column. Callers that supply only crossings and V edges keep the corner-only
                    // contract. ~keep
                    && (h_edges.is_empty()
                        || xs[nxi] - xs[xi] <= MAX_UNRULED_CELL_X_GAP
                        || h_rule_spans(xs[xi], xs[nxi], ys[yi], ys[nyi])
                        || {
                            // Only the Y levels this strip crosses at both X ends count, walked
                            // outward from the candidate cell. A level with no crossing at either
                            // end belongs to an unrelated grid and is skipped; a level crossed at
                            // one end only breaks the strip. ~keep
                            let crossed_at_both = |k: usize| has(xi, k) && has(nxi, k);
                            let crossed_at_either = |k: usize| has(xi, k) || has(nxi, k);
                            let mut levels = vec![ys[yi], ys[nyi]];
                            for k in (0..yi).rev().filter(|&k| crossed_at_either(k)) {
                                if !crossed_at_both(k) {
                                    break;
                                }
                                levels.insert(0, ys[k]);
                            }
                            for k in ((nyi + 1)..ny).filter(|&k| crossed_at_either(k)) {
                                if !crossed_at_both(k) {
                                    break;
                                }
                                levels.push(ys[k]);
                            }
                            strip_holds_text_column(xs[xi], xs[nxi], &levels, text_centers)
                        })
                {
                    cells.push(IntersectionCell {
                        x1: xs[xi],
                        y1: ys[yi],
                        x2: xs[nxi],
                        y2: ys[nyi],
                        closed_box: candidate > 0 && !base_divider_ends_below,
                    });
                    break;
                }
            }
        }
    }
    cells
}

/// Build grid cells from the Cartesian product of H-edge Y-positions and V-edge X-positions.
///
/// This "extended grid" approach handles the case where horizontal and vertical lines
/// don't physically intersect (e.g., H-lines in a header area and V tick marks in a data
/// area). Instead of requiring actual crossings, we project every unique V-line X coordinate
/// across every unique H-line Y coordinate to create virtual grid intersections.
fn build_extended_grid_cells(h_edges: &[Edge], v_edges: &[Edge]) -> Vec<IntersectionCell> {
    let mut ys: Vec<f32> = h_edges.iter().map(|e| e.coord).collect();
    ys.sort_by(|a, b| crate::utils::safe_float_cmp(*a, *b));
    ys.dedup_by(|a, b| (*a - *b).abs() <= SNAP_TOL);

    let mut xs: Vec<f32> = v_edges.iter().map(|e| e.coord).collect();
    xs.sort_by(|a, b| crate::utils::safe_float_cmp(*a, *b));
    xs.dedup_by(|a, b| (*a - *b).abs() <= SNAP_TOL);

    if xs.len() < 2 || ys.len() < 2 {
        return Vec::new();
    }

    let mut cells = Vec::new();
    for yi in 0..ys.len() - 1 {
        for xi in 0..xs.len() - 1 {
            cells.push(IntersectionCell {
                x1: xs[xi],
                y1: ys[yi],
                x2: xs[xi + 1],
                y2: ys[yi + 1],
                closed_box: false,
            });
        }
    }
    cells
}

/// The V edges that may supply columns to a projected grid.
///
/// Projection exists for rules that stand beside the ruled rows without crossing them. A V edge
/// runs through the horizontal rules it stands under (those whose extent contains its x position)
/// when it overlaps their vertical span by more than `SNAP_TOL`; a rule that merely hangs from the
/// span's edge does not. When some V edges run through, the others belong to a section beyond the
/// span, and projecting them splits the ruled rows where nothing is drawn. When none does, every
/// rule stands beside the rows and all are kept. ~keep
fn projectable_v_edges(h_edges: &[Edge], v_edges: &[Edge]) -> Vec<Edge> {
    let runs_through_rules = |v: &Edge| {
        let (low, high) = h_edges
            .iter()
            .filter(|h| h.start - SNAP_TOL <= v.coord && v.coord <= h.end + SNAP_TOL)
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(low, high), h| {
                (low.min(h.coord), high.max(h.coord))
            });
        v.end.min(high) - v.start.max(low) > SNAP_TOL
    };
    if v_edges.iter().any(runs_through_rules) {
        v_edges.iter().filter(|v| runs_through_rules(v)).copied().collect()
    } else {
        v_edges.to_vec()
    }
}

/// Group cells that share edges into tables using union-find.
fn group_cells_into_tables(cells: &[IntersectionCell]) -> Vec<Vec<usize>> {
    if cells.is_empty() {
        return Vec::new();
    }
    let n = cells.len();
    let mut uf = UnionFind::new(n);

    // Sweep-line prune for the O(n²) edge-adjacency scan (the hot loop on dense
    // ruled pages — CFR regulatory megafiles). BOTH adjacency tests below
    // require the cells' y-extents to touch within SNAP_TOL: horizontal
    // adjacency needs y1≈y1 (so cj.y1 ≤ ci.y2 + SNAP_TOL), and vertical
    // adjacency needs cj.y1 ≈ ci.y2 (also ≤ ci.y2 + SNAP_TOL). Iterating cells
    // in ascending-y1 order lets us `break` the inner loop once a candidate's
    // y1 clears ci.y2 + SNAP_TOL — every later candidate has an even larger y1
    // and cannot share an edge. We `union` by ORIGINAL index, and union is
    // order-independent, so the resulting partition is byte-identical to the
    // full O(n²) scan; only provably-non-adjacent pairs are skipped. ~keep
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| crate::utils::safe_float_cmp(cells[a].y1, cells[b].y1));
    for a in 0..n {
        let i = order[a];
        let ci = &cells[i];
        let y_limit = ci.y2 + SNAP_TOL;
        for &j in order.iter().skip(a + 1) {
            let cj = &cells[j];
            if cj.y1 > y_limit {
                break;
            }
            let shares_edge = // Horizontal adjacency (share a vertical edge) ~keep
                (((ci.x2 - cj.x1).abs() <= SNAP_TOL || (ci.x1 - cj.x2).abs() <= SNAP_TOL)
                    && (ci.y1 - cj.y1).abs() <= SNAP_TOL
                    && (ci.y2 - cj.y2).abs() <= SNAP_TOL)
                || // Vertical adjacency (share a horizontal edge) ~keep
                (((ci.y2 - cj.y1).abs() <= SNAP_TOL || (ci.y1 - cj.y2).abs() <= SNAP_TOL)
                    && (ci.x1 - cj.x1).abs() <= SNAP_TOL
                    && (ci.x2 - cj.x2).abs() <= SNAP_TOL);
            if shares_edge {
                uf.union(i, j);
            }
        }
    }

    // Collect groups in a DETERMINISTIC order. `groups()` returns a HashMap
    // whose iteration order is randomized per-process (Rust `RandomState`), so
    // `into_values().collect()` would yield table clusters in a different order
    // each run — leaking non-deterministic reading order on multi-table / figure
    // pages (e.g. matrix-figure pages with several detected regions). Each
    // group's `Vec` is already ascending (built `for i in 0..n`); sort the outer
    // list by each group's first (smallest) cell index so table order is stable. ~keep
    let mut groups: Vec<Vec<usize>> = uf.groups().into_values().collect();
    groups.sort_by_key(|g| g.first().copied().unwrap_or(usize::MAX));
    groups
}

/// Attach a spanning header only to an independently established body grid.
/// A few header boxes alone must not become a newly accepted table: that can
/// suppress the fallback detector for the real body on the same page. ~keep
fn attach_spanning_headers(cells: &[IntersectionCell], groups: Vec<Vec<usize>>, min_cells: usize) -> Vec<Vec<usize>> {
    let mut uf = UnionFind::new(groups.len());
    for (body_index, body) in groups.iter().enumerate() {
        if body.len() < min_cells {
            continue;
        }
        // One ruled row can be only a header above an unruled body. Attaching
        // another heading must not make that fragment claim the whole page. ~keep
        let first_y = cells[body[0]].y1;
        if body.iter().all(|&i| (cells[i].y1 - first_y).abs() <= SNAP_TOL) {
            continue;
        }
        let left = body.iter().map(|&i| cells[i].x1).fold(f32::INFINITY, f32::min);
        let right = body.iter().map(|&i| cells[i].x2).fold(f32::NEG_INFINITY, f32::max);
        let top = body.iter().map(|&i| cells[i].y2).fold(f32::NEG_INFINITY, f32::max);
        // A body that holds a closed-box cell has a top edge that varies by column: a header
        // clears the cells it overlaps in x, not the tallest cell of the body. ~keep
        let boxed = body.iter().any(|&i| cells[i].closed_box);
        for (header_index, header) in groups.iter().enumerate() {
            if body_index == header_index
                || !header.iter().all(|&i| {
                    let c = cells[i];
                    let floor = if boxed {
                        let below_tops = body
                            .iter()
                            .map(|&b| cells[b])
                            .filter(|b| c.x2.min(b.x2) - c.x1.max(b.x1) > SNAP_TOL)
                            .map(|b| b.y2)
                            .fold(f32::NEG_INFINITY, f32::max);
                        if below_tops.is_finite() { below_tops } else { top }
                    } else {
                        top
                    };
                    c.y1 >= floor - SNAP_TOL && c.x1 >= left - SNAP_TOL && c.x2 <= right + SNAP_TOL
                })
            {
                continue;
            }
            let shares_edge = header.iter().any(|&h| {
                body.iter().any(|&b| {
                    let (h, b) = (cells[h], cells[b]);
                    (h.y1 - b.y2).abs() <= SNAP_TOL && h.x2.min(b.x2) - h.x1.max(b.x1) > SNAP_TOL
                })
            });
            if shares_edge {
                uf.union(body_index, header_index);
            }
        }
    }
    let mut joined: Vec<Vec<usize>> = uf
        .groups()
        .into_values()
        .map(|indices| {
            let mut members: Vec<_> = indices.into_iter().flat_map(|i| groups[i].iter().copied()).collect();
            members.sort_unstable();
            members
        })
        .collect();
    joined.sort_by_key(|g| g.first().copied().unwrap_or(usize::MAX));
    joined
}

/// Minimum number of distinct columns a Y-cluster must carry independent text
/// evidence in for a row split to be credible. A cluster below this bar is a
/// single wrapped cell's continuation line, not a second logical row
/// (xberg-io/xberg#1555). ~keep
const MIN_ROW_SPLIT_EVIDENCE_COLUMNS: usize = 2;

/// Minimum number of Y-clusters that must *independently* clear
/// `MIN_ROW_SPLIT_EVIDENCE_COLUMNS` before a producer-drawn row band is treated as more than
/// one row at all. One evidenced cluster is not enough: two unrelated single-column spans can
/// land within `row_tolerance` of each other by pure chance (see the #1555 regression fixture
/// `split_rows_by_text_positions_keeps_drawn_band_as_one_row_when_only_one_cell_wraps`, where a
/// row-number span and an unrelated wrapped cell's middle baseline coincide on one Y value and
/// nowhere else) and that single coincidence must not be enough to accept a split. A second,
/// independently evidenced cluster is what tells a genuinely tabular band apart from one
/// baseline that happened to line up (xberg-io/xberg#1565). ~keep
const MIN_EVIDENCED_CLUSTERS_FOR_SPLIT: usize = 2;

/// Split table rows that contain text spans at multiple distinct Y positions into sub-rows.
/// Also returns each output row's span indices per cell, for the value-gutter split that follows.
///
/// This handles the hybrid case where column boundaries come from vertical lines but there
/// are no horizontal lines between individual rows. In that scenario the intersection-based
/// pipeline produces a single mega-row; this function detects multiple Y-clusters within
/// each row and splits accordingly.
///
/// The only caller (`finalize_intersection_tables`) runs exclusively on grids the drawn
/// geometry already delimited into rows (`detect_tables_from_intersections` via
/// `build_grid_from_lines`), so every row entering here is a producer-drawn row band, and a
/// split is a hypothesis about *sub*-dividing that band, not about discovering rows from
/// scratch. The drawn band boundary is authoritative; text baselines inside it are only
/// advisory.
///
/// The band is treated as more than one row only once at least
/// `MIN_EVIDENCED_CLUSTERS_FOR_SPLIT` of its Y-clusters are *independently* evidenced in
/// `MIN_ROW_SPLIT_EVIDENCE_COLUMNS` columns; see that constant's doc for why one evidenced
/// cluster is not trusted on its own. Once the band clears that bar, each remaining deficient
/// cluster (one that does not clear the evidence bar by itself) is resolved on its own terms
/// instead of vetoing the whole band (xberg-io/xberg#1565: a band mixing multi-column data
/// rows with single-column section headings, lead-ins, or wrapped continuations was previously
/// collapsed back into one mega-row in full, and the headings disappeared into whatever cell
/// absorbed them). A deficient cluster folds into the cluster directly above it in reading
/// order — the adjacent Y-cluster with the *larger* y, since PDF space is y-up and "above" on
/// the page means a larger y — only when the fold cannot manufacture evidence that was not
/// already there: the deficient cluster's populated columns must already be a non-empty subset
/// of the columns the cluster above populates. That is the signature of a wrapped
/// continuation line, which only ever repeats content in a column the cell above was already
/// using. A deficient cluster that fails this test — because it has no cluster above it at
/// all, or because it carries text in a column the cluster above left empty — is kept as a row
/// of its own, one cell wide: that is what a heading or lead-in line inside a ruled band
/// actually is.
///
/// The evidence bar is capped at the band's own column count
/// (`MIN_ROW_SPLIT_EVIDENCE_COLUMNS.min(num_cols)`): a single-column band has no second
/// column to ever produce corroborating evidence from, so requiring 2 there would reject
/// every split unconditionally, including genuinely distinct rows sharing one drawn cell
/// (e.g. a label/value pair). For `num_cols == 1` this restores the pre-#1555 behaviour of
/// accepting any non-empty cluster as evidence; the #1555 guard itself only applies where
/// it can be evaluated, at `num_cols >= 2`.
///
/// The span-index-free form [`split_rows_by_text_positions_with_indices`], kept for the tests that
/// predate the span-index return value.
#[cfg(test)]
fn split_rows_by_text_positions(
    table_rows: Vec<TableRow>,
    row_cell_span_indices: &[Vec<Vec<usize>>],
    spans: &[TextSpan],
    config: &TableDetectionConfig,
) -> Vec<TableRow> {
    split_rows_by_text_positions_with_indices(table_rows, row_cell_span_indices, spans, config).0
}

/// [`split_rows_by_text_positions`], also returning each output row's span indices per cell so a
/// later step can cut its cells at text gutters.
fn split_rows_by_text_positions_with_indices(
    table_rows: Vec<TableRow>,
    row_cell_span_indices: &[Vec<Vec<usize>>],
    spans: &[TextSpan],
    config: &TableDetectionConfig,
) -> (Vec<TableRow>, Vec<Vec<Vec<usize>>>) {
    let mut result: Vec<TableRow> = Vec::new();
    let mut result_indices: Vec<Vec<Vec<usize>>> = Vec::new();

    for (row_idx, row) in table_rows.into_iter().enumerate() {
        // The baselines of turned runs do not stack down the page, so their y says nothing about
        // rows. ~keep
        let holds_turned_run = row_cell_span_indices[row_idx].iter().flatten().any(|&idx| {
            spans
                .get(idx)
                .is_some_and(|span| is_quarter_turned(span.rotation_degrees))
        });
        if row.is_header || holds_turned_run {
            result_indices.push(row_cell_span_indices[row_idx].clone());
            result.push(row);
            continue;
        }
        let cell_indices = &row_cell_span_indices[row_idx];

        let mut all_ys: Vec<f32> = Vec::new();
        for col_spans in cell_indices {
            for &idx in col_spans {
                if let Some(s) = spans.get(idx) {
                    all_ys.push(s.bbox.center().y);
                }
            }
        }

        if all_ys.len() <= 1 {
            result_indices.push(cell_indices.clone());
            result.push(row);
            continue;
        }

        all_ys.sort_by(|a, b| crate::utils::safe_float_cmp(*a, *b));
        let mut y_clusters: Vec<f32> = Vec::new();
        for &y in &all_ys {
            let merged = y_clusters
                .last()
                .is_some_and(|&last| (y - last).abs() < config.row_tolerance);
            if merged {
                let last = y_clusters.last_mut().unwrap();
                *last = (*last + y) / 2.0;
            } else {
                y_clusters.push(y);
            }
        }

        if y_clusters.len() <= 1 {
            result_indices.push(cell_indices.clone());
            result.push(row);
            continue;
        }

        let num_cols = row.cells.len();
        let nearest_cluster_value = |sy: f32| -> f32 {
            *y_clusters
                .iter()
                .min_by_key(|&&cy| ((sy - cy).abs() * 1000.0) as i32)
                .unwrap_or(&sy)
        };

        // Tally, per cluster, which columns have at least one span assigned to it. ~keep
        let mut cluster_columns: Vec<Vec<bool>> = vec![vec![false; num_cols]; y_clusters.len()];
        for (ci, col_spans) in cell_indices.iter().enumerate() {
            for &idx in col_spans {
                if let Some(s) = spans.get(idx) {
                    let nearest = nearest_cluster_value(s.bbox.center().y);
                    if let Some(cluster_idx) = y_clusters.iter().position(|&cy| (cy - nearest).abs() < 0.01) {
                        cluster_columns[cluster_idx][ci] = true;
                    }
                }
            }
        }

        // A single-column band (num_cols == 1) can never carry cross-column
        // evidence at all — there is only one column to begin with, so the
        // wrapped-cell-vs-genuine-row ambiguity #1555 targets is undecidable
        // by this signal there. Requiring the full MIN_ROW_SPLIT_EVIDENCE_COLUMNS
        // in that case would make the gate reject every split on a
        // single-column grid unconditionally, including genuinely distinct
        // rows (e.g. label/value pairs sharing one drawn cell). Scale the
        // requirement down to the band's own column count so a single-column
        // band keeps its pre-#1555 behaviour (any non-empty cluster counts as
        // evidence) while a multi-column band still needs the full bar
        // (xberg-io/xberg#1555). ~keep
        let required_evidence_columns = MIN_ROW_SPLIT_EVIDENCE_COLUMNS.min(num_cols.max(1));
        let is_evidenced: Vec<bool> = cluster_columns
            .iter()
            .map(|cols| cols.iter().filter(|&&present| present).count() >= required_evidence_columns)
            .collect();
        let evidenced_cluster_count = is_evidenced.iter().filter(|&&evidenced| evidenced).count();

        if evidenced_cluster_count < MIN_EVIDENCED_CLUSTERS_FOR_SPLIT {
            result_indices.push(cell_indices.clone());
            result.push(row);
            continue;
        }

        // ~keep Several cells wrapping in one band stagger their lines: each evidenced line then
        // populates columns its evidenced neighbour does not (name+amount on one baseline,
        // certification+work on the next). Genuine rows, and bands of repeated multi-line cells,
        // reuse a column from one evidenced line to the next (#2169).
        let evidenced_columns: Vec<&Vec<bool>> = cluster_columns
            .iter()
            .zip(&is_evidenced)
            .filter_map(|(columns, &evidenced)| evidenced.then_some(columns))
            .collect();
        let staggered_wrapping = evidenced_columns
            .windows(2)
            .all(|pair| !pair[0].iter().zip(pair[1].iter()).any(|(&here, &next)| here && next));
        if staggered_wrapping {
            result_indices.push(cell_indices.clone());
            result.push(row);
            continue;
        }

        // Resolve a fold target for every deficient cluster: it folds into the cluster
        // directly above it (ascending index + 1, i.e. the next-larger y) only when doing so
        // introduces no column the cluster above didn't already have. Evidenced clusters never
        // fold — they are anchors in their own right. Fold targets strictly increase (i can
        // only point to i + 1), so following the chain in `resolve_group` always terminates
        // without needing cycle protection. ~keep
        let mut fold_into: Vec<Option<usize>> = vec![None; y_clusters.len()];
        for i in 0..y_clusters.len().saturating_sub(1) {
            if is_evidenced[i] {
                continue;
            }
            let is_wrapped_continuation = cluster_columns[i]
                .iter()
                .zip(cluster_columns[i + 1].iter())
                .all(|(&here, &above)| !here || above);
            if is_wrapped_continuation {
                fold_into[i] = Some(i + 1);
            }
        }

        let resolve_group = |mut idx: usize| -> usize {
            while let Some(next) = fold_into[idx] {
                idx = next;
            }
            idx
        };

        let mut group_members: Vec<Vec<usize>> = vec![Vec::new(); y_clusters.len()];
        for i in 0..y_clusters.len() {
            group_members[resolve_group(i)].push(i);
        }

        // Emit one output row per non-empty group, topmost (largest y) first. A group's
        // resolved anchor index always carries the largest y in the group, since folding only
        // ever points toward a larger-y neighbor. ~keep
        let mut group_order: Vec<usize> = (0..y_clusters.len())
            .filter(|&g| !group_members[g].is_empty())
            .collect();
        group_order.sort_by(|&a, &b| crate::utils::safe_float_cmp(y_clusters[b], y_clusters[a]));

        for group_idx in group_order {
            let members = &group_members[group_idx];
            let mut new_row = TableRow::new(row.is_header);
            let mut new_indices: Vec<Vec<usize>> = Vec::with_capacity(num_cols);
            for ci in 0..num_cols {
                let matching_indices: Vec<usize> = cell_indices[ci]
                    .iter()
                    .copied()
                    .filter(|&idx| {
                        spans
                            .get(idx)
                            .map(|s| {
                                let nearest = nearest_cluster_value(s.bbox.center().y);
                                members.iter().any(|&m| (y_clusters[m] - nearest).abs() < 0.01)
                            })
                            .unwrap_or(false)
                    })
                    .collect();

                #[cfg(test)]
                header_source_diagnostic::event("intersection_split_membership", || {
                    serde_json::json!({
                        "source_row": row_idx, "output_row": result.len(), "column": ci, "source_span_ids": matching_indices,
                    })
                });
                let cell_text = extract_cell_text(&matching_indices, spans);
                let mcids: Vec<u32> = matching_indices
                    .iter()
                    .filter_map(|&idx| spans.get(idx).and_then(|s| s.mcid))
                    .collect();

                let cell_bbox = if matching_indices.is_empty() {
                    row.cells[ci].bbox
                } else {
                    let mut b = spans[matching_indices[0]].bbox;
                    for &idx in &matching_indices[1..] {
                        b = b.union(&spans[idx].bbox);
                    }
                    Some(b)
                };

                let cell_spans = matching_indices
                    .iter()
                    .filter_map(|&idx| spans.get(idx).cloned())
                    .collect::<Vec<_>>();

                new_row.cells.push(TableCell {
                    text: cell_text,
                    spans: cell_spans,
                    // Splitting vertically must preserve horizontal occupancy, even for empty cells.
                    colspan: row.cells[ci].colspan,
                    rowspan: 1,
                    mcids,
                    bbox: cell_bbox,
                    is_header: row.is_header,
                });
                new_indices.push(matching_indices);
            }
            result_indices.push(new_indices);
            result.push(new_row);
        }
    }

    (result, result_indices)
}

/// Strip form-template numbering and decorative rules from table rows.
///
/// A form template may print a line number in a cell beside its value: `1` and then `$14.60`.
/// Numbering is read from the page, not from the shape of the cell's text: a separate span holding
/// one digit at the cell's left edge, set apart from the content by a visible gap, opening two
/// cells or more and half the filled cells of its row, and rising by one from the numbered row
/// above it at the same x. A cell that only looks like `digit space more` (a note reference fused
/// with a year, `2 50 000`) is data, and so are a row of lone digits and the `-` a statement prints
/// for nil.
///
/// A run of three or more dashes or underscores filling a cell is a rule drawn in text, and is
/// cleared. A row that held only such rules is removed rather than left empty, because an empty row
/// splits the table there. Rows empty on the page are kept as section separators. ~keep
fn strip_form_numbering_artifacts(table_rows: &mut Vec<TableRow>) {
    let candidates: Vec<Option<NumberedRow>> = table_rows.iter().map(numbered_row).collect();
    let listed: Vec<(usize, &NumberedRow)> = candidates
        .iter()
        .enumerate()
        .filter_map(|(index, candidate)| candidate.as_ref().map(|row| (index, row)))
        .collect();
    let mut numbered = vec![false; table_rows.len()];
    for pair in listed.windows(2) {
        let [(first, above), (second, below)] = pair else {
            continue;
        };
        if u32::from(below.digit) == u32::from(above.digit) + 1 && above.shares_a_number_column_with(below) {
            numbered[*first] = true;
            numbered[*second] = true;
        }
    }
    for (row, (candidate, numbered)) in table_rows.iter_mut().zip(candidates.into_iter().zip(numbered)) {
        let Some(candidate) = candidate.filter(|_| numbered) else {
            continue;
        };
        let digit = candidate.digit;
        let mut stripped = vec![false; row.cells.len()];
        for (index, rest, _) in candidate.cells {
            let cell = &mut row.cells[index];
            cell.text = rest;
            // The number's span goes with its text, so the cell's spans and text agree. ~keep
            if let Some(at) = cell
                .spans
                .iter()
                .enumerate()
                .filter(|(_, span)| span.text.trim().chars().eq(std::iter::once(digit)))
                .min_by(|a, b| crate::utils::safe_float_cmp(a.1.bbox.x, b.1.bbox.x))
                .map(|(position, _)| position)
            {
                cell.spans.remove(at);
            }
            stripped[index] = true;
        }
        // A cell holding only the row's own number is numbering too, and its span goes with its
        // text. What a strip left behind is a value, and so is any other digit. ~keep
        for (cell, stripped) in row.cells.iter_mut().zip(stripped) {
            if !stripped && cell.spans.len() <= 1 && cell.text.trim().chars().eq(std::iter::once(digit)) {
                cell.text.clear();
                cell.spans.clear();
            }
        }
    }

    let is_rule = |text: &str| text.chars().count() >= 3 && text.chars().all(|c| c == '-' || c == '_');
    table_rows.retain_mut(|row| {
        let empty_on_page = row.cells.iter().all(|cell| cell.text.trim().is_empty());
        let mut cleared = false;
        for cell in &mut row.cells {
            if is_rule(cell.text.trim()) {
                cell.text.clear();
                cleared = true;
            }
        }
        empty_on_page || !cleared || row.cells.iter().any(|cell| !cell.text.trim().is_empty())
    });
}

/// A row whose cells open with one form line number: the digit, and per numbered cell its index,
/// its text without the number, and the number's x. ~keep
struct NumberedRow {
    digit: char,
    cells: Vec<(usize, String, f32)>,
    em: f32,
}

impl NumberedRow {
    /// Whether some number of each row stands at one x, within half an em.
    fn shares_a_number_column_with(&self, other: &NumberedRow) -> bool {
        let tolerance = 0.5 * self.em.max(other.em);
        self.cells
            .iter()
            .any(|a| other.cells.iter().any(|b| (a.2 - b.2).abs() <= tolerance))
    }
}

/// The row's form line number, when the same digit opens two of its cells or more and half its
/// filled cells.
fn numbered_row(row: &TableRow) -> Option<NumberedRow> {
    let mut digit = None;
    let mut em: f32 = 1.0;
    let mut cells = Vec::new();
    for (index, cell) in row.cells.iter().enumerate() {
        let Some((found, number, rest)) = without_numbering(cell) else {
            continue;
        };
        if digit.is_some_and(|first| first != found) {
            return None;
        }
        digit = Some(found);
        em = em.max(number.font_size.abs());
        cells.push((index, rest, number.bbox.x));
    }
    let filled = row.cells.iter().filter(|cell| !cell.text.trim().is_empty()).count();
    if cells.len() < 2 || 2 * cells.len() < filled {
        return None;
    }
    Some(NumberedRow {
        digit: digit?,
        cells,
        em,
    })
}

/// The cell's form line number (digit, its span, and the cell's text without it), when the cell has
/// one: a separate span of one digit 1-9 at its left edge, followed on the same baseline by content
/// at least half an em to its right. ~keep
fn without_numbering(cell: &TableCell) -> Option<(char, &TextSpan, String)> {
    if cell.spans.len() < 2 {
        return None;
    }
    let mut spans: Vec<&TextSpan> = cell.spans.iter().collect();
    spans.sort_by(|a, b| crate::utils::safe_float_cmp(a.bbox.x, b.bbox.x));
    let number = *spans.first()?;
    let mut characters = number.text.trim().chars();
    let digit = characters.next().filter(|c| ('1'..='9').contains(c))?;
    if characters.next().is_some() {
        return None;
    }
    let em = number.font_size.abs().max(1.0);
    let next = spans
        .iter()
        .skip(1)
        .copied()
        .filter(|span| (span.bbox.y - number.bbox.y).abs() <= 0.5 * em)
        .min_by(|a, b| crate::utils::safe_float_cmp(a.bbox.x, b.bbox.x))?;
    if next.bbox.x - (number.bbox.x + number.bbox.width) < 0.5 * em {
        return None;
    }
    let rest = cell.text.trim().strip_prefix(digit)?;
    Some((digit, number, rest.trim_start().to_string()))
}

/// Detect tables from intersections of horizontal and vertical edges, then assign text.
///
/// This implements the universal pipeline used by Tabula, pdfplumber, and PyMuPDF:
/// `Edges -> Snap/Merge -> Intersections -> Cells -> Table Groups`
///
/// GH#1358: A ruled table that is itself rotated on the page (its border
/// lines rotated along with its text) still forms a geometrically correct
/// grid here — `build_grid_from_lines` and `assign_spans_to_intersection_grid`
/// bucket every span by its *physical* page position, which is right
/// regardless of rotation. What was wrong is the *labelling* of that grid:
/// row/column order comes out top-to-bottom / left-to-right in *page* space,
/// which is only the table's own reading order when the table is upright.
/// Fixed as a post-process (`reorient_table_to_rotated_frame`, applied just
/// before this function returns) rather than inline here, so every physical
/// merge/split step above it — `merge_vertically_adjacent_tables`,
/// section-divider splitting — keeps operating on unmodified page-space
/// tables exactly as before; only the caller-visible row/column labelling of
/// the final tables changes for a confidently-rotated table. ~keep
#[cfg(test)]
fn detect_tables_from_intersections(
    spans: &[TextSpan],
    lines: &[crate::elements::PathContent],
    config: &TableDetectionConfig,
) -> Vec<Table> {
    detect_intersections(
        spans,
        lines,
        config,
        &SharedLineGeometry::default(),
        Some(&mut RecoveredIntersection::default()),
    )
}

#[derive(Default)]
struct RecoveredIntersection {
    bounds: Option<Rect>,
    double_rule: bool,
}

/// Geometry of one `(spans, lines)` pair that no `TableDetectionConfig` field affects, computed
/// on first use and shared by detections of that pair that differ only in configuration.
///
/// A value must never be reused for other spans or lines.
#[derive(Default)]
pub(crate) struct SharedLineGeometry {
    text_centers: std::cell::OnceCell<Vec<(f32, f32)>>,
    edges: std::cell::OnceCell<(Vec<Edge>, Vec<Edge>)>,
    divider_edges: std::cell::OnceCell<(Vec<Edge>, Vec<Edge>)>,
    grid: std::cell::OnceCell<GridCells>,
}

impl SharedLineGeometry {
    fn edges(&self, lines: &[crate::elements::PathContent]) -> &(Vec<Edge>, Vec<Edge>) {
        self.edges.get_or_init(|| extract_edges(lines))
    }

    /// Merged H-edges (to detect full-width lines) and V-edges that are only snapped, NOT
    /// joined — joining would merge separate per-section V-segments into a single long edge,
    /// hiding the section boundary discontinuity. ~keep
    fn divider_edges(&self, lines: &[crate::elements::PathContent]) -> &(Vec<Edge>, Vec<Edge>) {
        self.divider_edges.get_or_init(|| {
            let (mut h_edges, mut v_edges) = self.edges(lines).clone();
            snap_and_merge(&mut h_edges);
            snap_edges(&mut v_edges);
            (h_edges, v_edges)
        })
    }

    fn grid(&self, spans: &[TextSpan], lines: &[crate::elements::PathContent]) -> &GridCells {
        self.grid.get_or_init(|| {
            let (h_edges, v_edges) = self.edges(lines).clone();
            let text_centers = self.text_centers.get_or_init(|| horizontal_text_centers(spans));
            build_grid_cells(h_edges, v_edges, spans, text_centers)
        })
    }
}

/// The cells ruling lines form and their connected groups, before any configured bound applies.
struct GridCells {
    cells: Vec<IntersectionCell>,
    groups: Vec<Vec<usize>>,
    /// The V edges used to build `cells`.
    v_edges: Vec<Edge>,
    cells_are_intersections: bool,
}

fn detect_intersections(
    spans: &[TextSpan],
    lines: &[crate::elements::PathContent],
    config: &TableDetectionConfig,
    shared: &SharedLineGeometry,
    recovery: Option<&mut RecoveredIntersection>,
) -> Vec<Table> {
    let (tables, closed_box_groups) = detect_intersection_tables(spans, lines, config, shared, recovery);
    mark_closed_box_tables(tables, &closed_box_groups)
}

/// The tables the ruling lines form and the box of every group that holds a closed-box cell.
fn detect_intersection_tables(
    spans: &[TextSpan],
    lines: &[crate::elements::PathContent],
    config: &TableDetectionConfig,
    shared: &SharedLineGeometry,
    mut recovery: Option<&mut RecoveredIntersection>,
) -> (Vec<Table>, Vec<[f32; 4]>) {
    let grid = shared.grid(spans, lines);
    let groups = table_groups_from_cells(grid, config);
    let (v_edges, cells_are_intersections) = (grid.v_edges.as_slice(), grid.cells_are_intersections);

    let mut tables = Vec::new();
    let mut closed_box_groups: Vec<[f32; 4]> = Vec::new();
    for (group_cells, xs, ys, num_cols) in &groups {
        #[cfg(test)]
        header_source_diagnostic::grid(group_cells, xs, ys, v_edges, cells_are_intersections);
        let Some((mut table_rows, mut row_cell_span_indices)) =
            assign_spans_to_intersection_grid(group_cells, xs, ys, *num_cols, spans, v_edges, cells_are_intersections)
        else {
            continue;
        };
        if cells_are_intersections {
            header_bands::retain_drawn_header_bands(
                &mut table_rows,
                &mut row_cell_span_indices,
                group_cells,
                spans,
                lines,
                config.row_tolerance,
            );
        }
        if group_cells.iter().any(|cell| cell.closed_box) {
            closed_box_groups.push(group_box(group_cells));
            mark_closed_box_label_rows(&mut table_rows, group_cells);
        }
        #[cfg(test)]
        header_source_diagnostic::event("intersection_assigned", || {
            serde_json::json!({
                "rows": header_source_diagnostic::rows(&table_rows), "source_span_ids": row_cell_span_indices,
            })
        });
        if cells_are_intersections
            && groups.len() == 1
            && let Some(evidence) = recovery.as_deref_mut()
            && let Some(table) =
                filled_cells::preserve_record_bands(&table_rows, &row_cell_span_indices, spans, lines, config)
        {
            evidence.bounds = table.bbox;
            return (vec![table], closed_box_groups);
        }
        let mut sub_tables = finalize_intersection_tables(
            table_rows,
            &row_cell_span_indices,
            spans,
            config,
            *num_cols,
            cells_are_intersections.then_some(lines),
        );
        if cells_are_intersections
            && let Some(evidence) = recovery.as_deref_mut()
            && !sub_tables.iter().any(Table::is_real_grid)
            && let Some(recovered) = painted_double_rule_grid::recover(group_cells, xs, ys, spans, lines, config)
        {
            if groups.len() == 1 {
                evidence.bounds = recovered.bbox;
                evidence.double_rule = true;
            }
            sub_tables = vec![recovered];
        }
        #[cfg(test)]
        header_source_diagnostic::event("intersection_finalized", || {
            header_source_diagnostic::tables(&sub_tables)
        });
        tables.extend(sub_tables);
    }

    #[cfg(test)]
    header_source_diagnostic::event("intersection_before_merge", || {
        header_source_diagnostic::tables(&tables)
    });
    if tables.is_empty() {
        return (tables, closed_box_groups);
    }
    // Post-merge: split tables at section dividers — full-width horizontal
    // lines that indicate separate form sections within a single grid. ~keep
    let (h_edges, v_edges) = shared.divider_edges(lines);
    #[cfg(test)]
    header_source_diagnostic::event("intersection_divider_edges", || {
        serde_json::json!({
            "horizontal": h_edges.iter().map(|edge| [edge.coord, edge.start, edge.end]).collect::<Vec<_>>(),
            "vertical": v_edges.iter().map(|edge| [edge.coord, edge.start, edge.end]).collect::<Vec<_>>(),
        })
    });
    let (stacked_row_cuts, restart_members) = merge_vertically_adjacent_tables(&mut tables, h_edges, v_edges);
    for table in &mut tables {
        source_headers::infer_complete_leading_header(table, lines);
    }
    #[cfg(test)]
    header_source_diagnostic::event("intersection_merged", || header_source_diagnostic::tables(&tables));
    tables = split_tables_at_section_dividers(tables, stacked_row_cuts, &restart_members, h_edges, v_edges, config);
    #[cfg(test)]
    header_source_diagnostic::event("intersection_section_split", || {
        header_source_diagnostic::tables(&tables)
    });

    // GH#1358 fix, gated by `BUCKET_TABLE_GRID_IN_ROTATED_FRAME`: applied last
    // so every physical/page-space step above (grid building, row splitting,
    // vertical merge, section-divider splitting) is byte-for-byte identical
    // to before this fix. Flip the constant to `false` to A/B against the
    // pre-fix behaviour with a one-line change. ~keep
    if BUCKET_TABLE_GRID_IN_ROTATED_FRAME {
        tables = tables.into_iter().map(reorient_table_to_rotated_frame).collect();
    }

    #[cfg(test)]
    header_source_diagnostic::event("intersection_final", || header_source_diagnostic::tables(&tables));
    (tables, closed_box_groups)
}

#[cfg(test)]
fn build_grid_from_lines(
    lines: &[crate::elements::PathContent],
    spans: &[TextSpan],
    text_centers: &[(f32, f32)],
    config: &TableDetectionConfig,
) -> (Vec<(Vec<IntersectionCell>, Vec<f32>, Vec<f32>, usize)>, Vec<Edge>, bool) {
    let (h_edges, v_edges) = extract_edges(lines);
    let grid = build_grid_cells(h_edges, v_edges, spans, text_centers);
    (
        table_groups_from_cells(&grid, config),
        grid.v_edges,
        grid.cells_are_intersections,
    )
}

/// Steps 1-3 and the grouping of step 4: from the extracted edges, find intersections, build
/// cells and connect them into groups. Nothing here reads a `TableDetectionConfig`.
///
/// Records the V edges used to build the cells and whether they came from real crossings
/// (`cells_are_intersections`) — both needed downstream by `band_column_groups`
/// (xberg-io/xberg#1580).
///
/// `spans` close the open outer columns of interior-ruled tables; `text_centers` are the
/// centres of their unrotated horizontal spans (`horizontal_text_centers`), computed once by
/// the caller, and keep an unruled text column inside a ruled table.
fn build_grid_cells(
    mut h_edges: Vec<Edge>,
    mut v_edges: Vec<Edge>,
    spans: &[TextSpan],
    text_centers: &[(f32, f32)],
) -> GridCells {
    let no_cells = |v_edges, cells_are_intersections| GridCells {
        cells: Vec::new(),
        groups: Vec::new(),
        v_edges,
        cells_are_intersections,
    };
    snap_and_merge(&mut h_edges);
    snap_and_merge(&mut v_edges);
    run_inset_rules_on_to_crossed_frame(&mut h_edges, &v_edges);
    let open_column_edges = open_outer_column_edges(&h_edges, &v_edges, spans);
    v_edges.extend(open_column_edges);

    if h_edges.len() < 2 || v_edges.len() < 2 {
        return no_cells(v_edges, false);
    }

    let intersections = find_intersections(&h_edges, &v_edges);

    // Step 2b: When intersections are sparse (< 4), filter out orphan edges
    // that have no plausible counterpart before building the extended grid.
    // This prevents unrelated edges (e.g., decorative lines far from the table)
    // from polluting the grid. ~keep
    if intersections.len() < 4 {
        filter_edges_by_coverage(&mut h_edges, &mut v_edges);
        if h_edges.len() < 2 || v_edges.len() < 2 {
            return no_cells(v_edges, false);
        }
    }

    // `cells_are_intersections` records whether `cells` came from real crossings
    // (`build_cells_from_intersections`) rather than the projected `build_extended_grid_cells`
    // grid. Only real crossings license `band_column_groups` to merge a band's columns
    // (xberg-io/xberg#1580) — an extended grid has no V edge that ever spans any band, so
    // merging there would collapse every row to one cell instead of narrowing a phantom cut.
    let (cells, cells_are_intersections) = if intersections.len() >= 4 {
        let c = build_cells_from_intersections(&intersections, &h_edges, &v_edges, text_centers);
        if c.is_empty() {
            // Lines exist but don't form real intersection cells — try extended grid. ~keep
            (
                build_extended_grid_cells(&h_edges, &projectable_v_edges(&h_edges, &v_edges)),
                false,
            )
        } else {
            (c, true)
        }
    } else {
        // H and V lines don't physically cross (e.g. Census table: H-lines in
        // header area, V tick marks in data area). Build a virtual grid by
        // projecting all V-line X positions across all H-line Y positions. ~keep
        (
            build_extended_grid_cells(&h_edges, &projectable_v_edges(&h_edges, &v_edges)),
            false,
        )
    };
    if cells.is_empty() {
        return no_cells(v_edges, cells_are_intersections);
    }

    let groups = group_cells_into_tables(&cells);
    GridCells {
        cells,
        groups,
        v_edges,
        cells_are_intersections,
    }
}

/// Rest of step 4: the cell groups a configuration accepts, each as a
/// `(group_cells, xs, ys, num_cols)` tuple with its grid boundaries.
fn table_groups_from_cells(
    grid: &GridCells,
    config: &TableDetectionConfig,
) -> Vec<(Vec<IntersectionCell>, Vec<f32>, Vec<f32>, usize)> {
    let cells = &grid.cells;
    if cells.is_empty() {
        return Vec::new();
    }
    let table_groups = attach_spanning_headers(cells, grid.groups.clone(), config.min_table_cells);
    let mut result = Vec::new();
    for group in &table_groups {
        let group_cells: Vec<IntersectionCell> = group.iter().map(|&i| cells[i]).collect();

        let mut xs: Vec<f32> = Vec::new();
        let mut ys: Vec<f32> = Vec::new();
        for c in &group_cells {
            xs.push(c.x1);
            xs.push(c.x2);
            ys.push(c.y1);
            ys.push(c.y2);
        }
        xs.sort_by(|a, b| crate::utils::safe_float_cmp(*a, *b));
        xs.dedup_by(|a, b| (*a - *b).abs() <= SNAP_TOL);
        ys.sort_by(|a, b| crate::utils::safe_float_cmp(*a, *b));
        ys.dedup_by(|a, b| (*a - *b).abs() <= SNAP_TOL);

        let num_cols = if xs.len() >= 2 {
            xs.len() - 1
        } else {
            continue;
        };
        if ys.len() < 2 {
            continue;
        }

        if num_cols < config.min_table_columns || num_cols > config.max_table_columns {
            tracing::debug!(
                check = "table_groups_from_cells",
                reason = "column_count",
                cols = num_cols,
                min_cols = config.min_table_columns,
                max_cols = config.max_table_columns,
                rows = ys.len() - 1,
                x = ?(xs.first(), xs.last()),
                y = ?(ys.first(), ys.last()),
                "table candidate rejected"
            );
            continue;
        }

        result.push((group_cells, xs, ys, num_cols));
    }
    result
}

/// Narrowest strip, in points, between a horizontal rule's end and the outermost vertical rule
/// crossing it that is read as an undrawn outer column. Rules drawn a few points past a fully
/// ruled table's frame stay well under it; the narrowest open column measured on the Federal
/// Register tables (2026-14578's `PBR`) is 32pt. ~keep
const MIN_OPEN_COLUMN_WIDTH: f32 = 20.0;

/// Fewest distinct column rules crossing a run of horizontal rules for their overhang to be read as
/// open outer columns without further evidence. With fewer, the strips beyond the rule are two halves
/// that may each hold unruled value columns (the IRS Publication 15-T percentage tables), and the
/// overhang is read as open columns only when no strip holds several text columns. ~keep
const MIN_COLUMN_RULES_FOR_OPEN_COLUMNS: usize = 2;

/// Smallest horizontal gap, in points, between two runs of text on one line for them to sit in
/// different columns of an unruled strip. A phrase's word gaps stay under it.
const MIN_TEXT_COLUMN_GAP: f32 = 10.0;

/// Fewest gap-separated runs on one line for a strip to hold several text columns.
const MIN_STRIP_TEXT_COLUMNS: usize = 3;

/// A horizontal rule whose end lies beyond the outermost vertical rule crossing it on one side.
struct OpenRuleEnd {
    rule: Edge,
    end: f32,
    outermost: f32,
    columns: Vec<f32>,
}

/// Vertical edges closing the outer columns of a table ruled only between its columns.
///
/// Federal Register tables, booktabs-style arXiv tables and zoning schedules draw horizontal
/// rules across the whole table but vertical rules only between columns, so the grid's
/// columns ran from the first vertical rule to the last: the stub column (`Stock`, `County
/// subarea`) and the last value column fell outside the table and their text became a
/// paragraph (2026-14578 tables 2, 3, 6 and 7; 2026-13845 tables 2 and 3). Where at least two
/// rules joined by column rules run on past their outermost column rule by
/// `MIN_OPEN_COLUMN_WIDTH` to a common end, and text lies wholly in that strip between them,
/// the end is a column edge. A table whose frame is drawn, or whose rules overhang an empty
/// margin, is unchanged, and so is one divided by a single column rule whose halves each hold
/// several text columns. ~keep
fn open_outer_column_edges(h_edges: &[Edge], v_edges: &[Edge], spans: &[TextSpan]) -> Vec<Edge> {
    let mut edges = Vec::new();
    if spans.is_empty() {
        return edges;
    }
    for left_side in [true, false] {
        let mut groups: Vec<Vec<OpenRuleEnd>> = Vec::new();
        for rule in h_edges {
            let crossing_edges: Vec<Edge> = v_edges
                .iter()
                .filter(|v| {
                    v.coord > rule.start + SNAP_TOL
                        && v.coord < rule.end - SNAP_TOL
                        && rule.coord >= v.start - SNAP_TOL
                        && rule.coord <= v.end + SNAP_TOL
                })
                .copied()
                .collect();
            let mut crossing: Vec<f32> = crossing_edges.iter().map(|v| v.coord).collect();
            crossing.sort_by(|a, b| crate::utils::safe_float_cmp(*a, *b));
            crossing.dedup_by(|a, b| (*a - *b).abs() <= SNAP_TOL);
            let outermost = if left_side {
                crossing.iter().copied().fold(f32::INFINITY, f32::min)
            } else {
                crossing.iter().copied().fold(f32::NEG_INFINITY, f32::max)
            };
            let end = if left_side { rule.start } else { rule.end };
            if !outermost.is_finite() || (outermost - end).abs() < MIN_OPEN_COLUMN_WIDTH {
                continue;
            }
            // A frame drawn at the end closes the strip. So does a frame the rule stops short of
            // by less than an open column's width once another rule of the same table crosses it
            // (a rule that also crosses one of this rule's column rules): the frame is then a grid
            // boundary already, and an edge at this rule's end would cut a sliver column off it. A
            // frame no rule of the table reaches, such as a page border, forms no crossing with
            // it, so the rule's end stays the column edge. ~keep
            let end_is_drawn = v_edges.iter().any(|v| {
                let beyond_end = if left_side { end - v.coord } else { v.coord - end };
                let spans_rule = rule.coord >= v.start - SNAP_TOL && rule.coord <= v.end + SNAP_TOL;
                spans_rule
                    && (beyond_end.abs() <= SNAP_TOL
                        || ((0.0..MIN_OPEN_COLUMN_WIDTH).contains(&beyond_end)
                            && frame_is_crossed_by_table(v, h_edges, &crossing_edges)))
            });
            if end_is_drawn {
                continue;
            }
            let open_end = OpenRuleEnd {
                rule: *rule,
                end,
                outermost,
                columns: crossing,
            };
            match groups.iter_mut().find(|group| (group[0].end - end).abs() <= SNAP_TOL) {
                Some(group) => group.push(open_end),
                None => groups.push(vec![open_end]),
            }
        }
        for mut group in groups {
            group.sort_by(|a, b| crate::utils::safe_float_cmp(a.rule.coord, b.rule.coord));
            let mut run_start = 0;
            for index in 1..=group.len() {
                // Consecutive rules belong to one table when a column rule runs between them.
                let linked = index < group.len() && {
                    let (lower, upper) = (&group[index - 1].rule, &group[index].rule);
                    v_edges.iter().any(|v| {
                        v.coord > lower.start.max(upper.start) + SNAP_TOL
                            && v.coord < lower.end.min(upper.end) - SNAP_TOL
                            && v.start <= lower.coord + SNAP_TOL
                            && v.end >= upper.coord - SNAP_TOL
                    })
                };
                if linked {
                    continue;
                }
                let run = &group[run_start..index];
                run_start = index;
                let [first, .., last] = run else {
                    continue;
                };
                // The strip beyond every band's outermost column rule.
                let (low, high) = if left_side {
                    let inner = run.iter().map(|open| open.outermost).fold(f32::INFINITY, f32::min);
                    (first.end, inner)
                } else {
                    let inner = run.iter().map(|open| open.outermost).fold(f32::NEG_INFINITY, f32::max);
                    (inner, first.end)
                };
                let mut columns: Vec<f32> = run.iter().flat_map(|open| open.columns.iter().copied()).collect();
                columns.sort_by(|a, b| crate::utils::safe_float_cmp(*a, *b));
                columns.dedup_by(|a, b| (*a - *b).abs() <= SNAP_TOL);
                let (bottom, top) = (first.rule.coord, last.rule.coord);
                let holds_text = spans.iter().any(|span| {
                    let center_y = span.bbox.center().y;
                    !span.text.trim().is_empty()
                        && span.bbox.left() >= low - SNAP_TOL
                        && span.bbox.right() <= high + SNAP_TOL
                        && center_y > bottom
                        && center_y < top
                });
                let halves_hold_columns = columns.len() < MIN_COLUMN_RULES_FOR_OPEN_COLUMNS
                    && strip_holds_text_columns(spans, low, high, bottom, top);
                if holds_text && !halves_hold_columns {
                    edges.push(Edge {
                        coord: first.end,
                        start: bottom,
                        end: top,
                    });
                }
            }
        }
    }
    edges
}

/// The vertical rule spanning `rule` nearest its left (`left_side`) or right end, among those the
/// end stops at most `MIN_OPEN_COLUMN_WIDTH` short of or runs at most that far past, with the
/// end's inset (positive when the end stops short). A rule that stops short of one frame line can
/// overhang the other.
fn frame_near_rule_end(rule: &Edge, v_edges: &[Edge], left_side: bool) -> Option<(usize, f32)> {
    v_edges
        .iter()
        .enumerate()
        .filter(|(_, v)| rule.coord >= v.start - SNAP_TOL && rule.coord <= v.end + SNAP_TOL)
        .map(|(index, v)| {
            let inset = if left_side {
                rule.start - v.coord
            } else {
                v.coord - rule.end
            };
            (index, inset)
        })
        .filter(|(_, inset)| (-MIN_OPEN_COLUMN_WIDTH..MIN_OPEN_COLUMN_WIDTH).contains(inset))
        .min_by(|a, b| crate::utils::safe_float_cmp(a.1.abs(), b.1.abs()))
}

/// Runs horizontal rules that stop just inside a drawn frame on to it, where a rule of the table
/// crosses the frame.
///
/// A table can draw its frame and one rule across it (often the bottom rule) while its other rules
/// start a few points inside the frame. Those rules form no corner with the frame within
/// `SNAP_TOL`, so the grid kept only the ruled value columns, and the stub and last columns were
/// lost (#3538). The ends are run on only when every rule between the two frame lines reaches
/// both of them within `MIN_OPEN_COLUMN_WIDTH`, so the frame then closes every band. A table
/// some of whose rules end far short of a frame line draws non-touching corners on purpose and
/// keeps its line-cluster reading (the `pdf_mixed_ruled_tiers` header fixtures). ~keep
fn run_inset_rules_on_to_crossed_frame(h_edges: &mut [Edge], v_edges: &[Edge]) {
    let crosses = |rule: &Edge, v: &Edge| {
        v.coord >= rule.start - SNAP_TOL
            && v.coord <= rule.end + SNAP_TOL
            && rule.coord >= v.start - SNAP_TOL
            && rule.coord <= v.end + SNAP_TOL
    };
    // Each frame pair with the inset rules that reach it.
    let mut frames: Vec<((usize, usize), usize)> = h_edges
        .iter()
        .enumerate()
        .filter_map(|(index, rule)| {
            let (left, left_inset) = frame_near_rule_end(rule, v_edges, true)?;
            let (right, right_inset) = frame_near_rule_end(rule, v_edges, false)?;
            (left_inset > SNAP_TOL || right_inset > SNAP_TOL).then_some(((left, right), index))
        })
        .collect();
    frames.sort_unstable_by_key(|&(pair, _)| pair);
    let mut extensions: Vec<(usize, f32, f32)> = Vec::new();
    for inset in frames.chunk_by(|a, b| a.0 == b.0) {
        let (left, right) = inset[0].0;
        let (left_frame, right_frame) = (&v_edges[left], &v_edges[right]);
        // The table's column rules are the segments its inset rules cross, so a segment elsewhere
        // on the page at a column's x is no evidence that a rule of this table crosses the frame.
        let columns: Vec<Edge> = v_edges
            .iter()
            .filter(|v| {
                v.coord > left_frame.coord + SNAP_TOL
                    && v.coord < right_frame.coord - SNAP_TOL
                    && inset.iter().any(|&(_, index)| crosses(&h_edges[index], v))
            })
            .copied()
            .collect();
        let (bottom, top) = (
            left_frame.start.max(right_frame.start),
            left_frame.end.min(right_frame.end),
        );
        let members: Vec<usize> = h_edges
            .iter()
            .enumerate()
            .filter(|(_, rule)| {
                rule.coord >= bottom - SNAP_TOL
                    && rule.coord <= top + SNAP_TOL
                    && rule.end > left_frame.coord + SNAP_TOL
                    && rule.start < right_frame.coord - SNAP_TOL
            })
            .map(|(index, _)| index)
            .collect();
        // A rule reaches a frame line its end is on or past, even beside a nearer segment, or one
        // it stops short of when that line is the vertical nearest its end.
        let reaches = |rule: &Edge, left_side: bool| {
            let (frame, index) = if left_side {
                (left_frame, left)
            } else {
                (right_frame, right)
            };
            let inset = if left_side {
                rule.start - frame.coord
            } else {
                frame.coord - rule.end
            };
            inset <= 0.0 || frame_near_rule_end(rule, v_edges, left_side).is_some_and(|(near, _)| near == index)
        };
        let closes_every_band = members
            .iter()
            .all(|&index| reaches(&h_edges[index], true) && reaches(&h_edges[index], false));
        if !closes_every_band
            || !frame_is_crossed_by_table(left_frame, h_edges, &columns)
            || !frame_is_crossed_by_table(right_frame, h_edges, &columns)
        {
            continue;
        }
        extensions.extend(
            members
                .into_iter()
                .map(|index| (index, left_frame.coord, right_frame.coord)),
        );
    }
    for (index, left, right) in extensions {
        let rule = &mut h_edges[index];
        rule.start = rule.start.min(left);
        rule.end = rule.end.max(right);
    }
}

/// Whether a horizontal rule of the table whose column rules are `columns` reaches the vertical
/// `frame`, giving it a grid crossing: the rule crosses the frame and one of those column rule
/// segments, not merely another segment at a column's x.
fn frame_is_crossed_by_table(frame: &Edge, h_edges: &[Edge], columns: &[Edge]) -> bool {
    let crosses = |h: &Edge, v: &Edge| {
        v.coord >= h.start - SNAP_TOL
            && v.coord <= h.end + SNAP_TOL
            && h.coord >= v.start - SNAP_TOL
            && h.coord <= v.end + SNAP_TOL
    };
    h_edges
        .iter()
        .any(|h| crosses(h, frame) && columns.iter().any(|column| crosses(h, column)))
}

/// Whether the strip `low..high` between `bottom` and `top` holds a line of text in several columns:
/// at least [`MIN_STRIP_TEXT_COLUMNS`] runs on one line, each [`MIN_TEXT_COLUMN_GAP`] apart.
fn strip_holds_text_columns(spans: &[TextSpan], low: f32, high: f32, bottom: f32, top: f32) -> bool {
    let mut inside: Vec<&TextSpan> = spans
        .iter()
        .filter(|span| {
            let center_y = span.bbox.center().y;
            !span.text.trim().is_empty()
                && span.bbox.left() >= low - SNAP_TOL
                && span.bbox.right() <= high + SNAP_TOL
                && center_y > bottom
                && center_y < top
        })
        .collect();
    inside.sort_by(|a, b| {
        crate::utils::safe_float_cmp(b.bbox.center().y, a.bbox.center().y)
            .then(crate::utils::safe_float_cmp(a.bbox.left(), b.bbox.left()))
    });
    let mut line_start = 0;
    while line_start < inside.len() {
        let line_y = inside[line_start].bbox.center().y;
        let line_end = inside[line_start..]
            .iter()
            .position(|span| (span.bbox.center().y - line_y).abs() > SNAP_TOL)
            .map_or(inside.len(), |offset| line_start + offset);
        let line = &inside[line_start..line_end];
        let runs = 1 + line
            .windows(2)
            .filter(|pair| pair[1].bbox.left() - pair[0].bbox.right() >= MIN_TEXT_COLUMN_GAP)
            .count();
        if runs >= MIN_STRIP_TEXT_COLUMNS {
            return true;
        }
        line_start = line_end;
    }
    false
}

/// Tolerance for judging whether a V edge spans a row band's full height.
///
/// This is a CONTAINMENT tolerance ("does this edge actually run through the band?"), which
/// answers a different question than `SNAP_TOL`, an IDENTITY tolerance ("are these two
/// coordinates the same coordinate?"). Reusing `SNAP_TOL` let an edge fall up to 3pt short of
/// the band at *each* end and still count as spanning it, so a band up to 6pt shorter than the
/// rule beside it was cut at a column position the drawn rule does not justify. The regression
/// test below fails at 3.0 and passes at 1.0 on exactly that shape.
///
/// The phantom boundary is what lets a band of prose inside a drawn frame split into two or
/// more cells instead of staying one wide cell, which is how such a region comes to satisfy the
/// downstream minimums for being accepted as a table at all. GH#1588 reports page text going
/// missing as a result; the precise downstream path is not asserted here, because the two
/// analyses of it disagreed and this constant's own behaviour is provable without settling it.
///
/// Keep this constant independent of `SNAP_TOL` even if their values happen to coincide again
/// in the future — they measure different things and must be free to diverge. ~keep
const BAND_RULE_SPAN_TOL: f32 = 1.0;

/// Group a row band's columns into contiguous runs that no V rule actually divides.
///
/// `build_cells_from_intersections` accepts a cell as soon as its four corners are crossing
/// points, but four corners are not four sides (xberg-io/xberg#1580). When a producer stacks
/// ruled bands around an unruled full-width strip (a section heading), the strip's internal
/// column "boundaries" exist only because the neighbouring bands' V rules happen to terminate
/// on the strip's own H rules — no V rule actually runs through the strip itself. This counts
/// a column boundary at `xs[c + 1]` only when some edge in `v_edges` truly spans the band
/// `[y_lo, y_hi]` (within `BAND_RULE_SPAN_TOL`), and returns the resulting `(first_col,
/// last_col)` groups of adjacent columns no rule separates.
///
/// `cells_are_intersections` gates the whole check off for grids built by
/// `build_extended_grid_cells`: that grid exists precisely because H and V lines never cross,
/// so no V edge would ever be judged as spanning any band, and every band would collapse into
/// a single column. Only grids built from real crossings (`build_cells_from_intersections`)
/// may be narrowed this way; `false` returns one group per column, unchanged from before this
/// function existed.
fn band_column_groups(
    xs: &[f32],
    y_lo: f32,
    y_hi: f32,
    num_cols: usize,
    v_edges: &[Edge],
    cells_are_intersections: bool,
) -> Vec<(usize, usize)> {
    let boundary_is_drawn = |x: f32| -> bool {
        v_edges.iter().any(|edge| {
            (edge.coord - x).abs() <= SNAP_TOL
                && edge.start <= y_lo + BAND_RULE_SPAN_TOL
                && edge.end >= y_hi - BAND_RULE_SPAN_TOL
        })
    };

    let mut groups = Vec::new();
    let mut start = 0usize;
    for c in 0..num_cols {
        if c + 1 == num_cols || !cells_are_intersections || boundary_is_drawn(xs[c + 1]) {
            groups.push((start, c));
            start = c + 1;
        }
    }
    groups
}

/// Assign text spans to grid cells and build table rows with per-cell span
/// indices. Returns `None` when the grid is degenerate.
fn assign_spans_to_intersection_grid(
    group_cells: &[IntersectionCell],
    xs: &[f32],
    ys: &[f32],
    num_cols: usize,
    spans: &[TextSpan],
    v_edges: &[Edge],
    cells_are_intersections: bool,
) -> Option<(Vec<TableRow>, Vec<Vec<Vec<usize>>>)> {
    let num_rows = if ys.len() >= 2 {
        ys.len() - 1
    } else {
        return None;
    };

    let boundary_index = |value: f32, boundaries: &[f32]| {
        boundaries
            .iter()
            .position(|&boundary| (boundary - value).abs() <= SNAP_TOL)
    };

    // A detected cell can cover several grid intervals when neighbouring cells
    // introduce intermediate row or column boundaries. Mark its entire area;
    // each span is still assigned to just one interval below. ~keep
    let mut grid_has_cell = vec![vec![false; num_cols]; num_rows];
    for cell in group_cells {
        if let (Some(left), Some(right), Some(bottom), Some(top)) = (
            boundary_index(cell.x1, xs),
            boundary_index(cell.x2, xs),
            boundary_index(cell.y1, ys),
            boundary_index(cell.y2, ys),
        ) {
            // `boundary_index` proves each boundary exists in `xs`/`ys`, not that the
            // pair is ordered: two boundaries within SNAP_TOL of each other can snap to
            // indices in either order. `arr[bottom..top]` panics unconditionally on
            // bottom > top, so require ordering here and skip malformed geometry instead
            // of aborting the whole extraction. ~keep
            if bottom < top && left < right {
                for row in &mut grid_has_cell[bottom..top] {
                    row[left..right].fill(true);
                }
            }
        }
    }

    // Assign text spans to grid cells based on center point. Prefer the exact
    // interval before applying snap tolerance: expanding every interval makes
    // points near an internal boundary match both neighbours, and `find()`
    // would always bias them into the earlier row or column. ~keep
    let mut grid_spans: Vec<Vec<Vec<usize>>> = vec![vec![Vec::new(); num_cols]; num_rows];
    for (idx, span) in spans.iter().enumerate() {
        // The box the glyphs fill: a turned run's own box is laid out along its baseline. ~keep
        let drawn = span.page_bbox();
        let center = drawn.center();
        let col_idx = grid_interval_for_extent(center.x, drawn.x, drawn.x + drawn.width, xs);
        let row_idx = grid_interval_for_extent(center.y, drawn.y, drawn.y + drawn.height, ys);
        if let (Some(ci), Some(ri)) = (col_idx, row_idx)
            && grid_has_cell[ri][ci]
        {
            grid_spans[ri][ci].push(idx);
        }
    }

    // Build rows sorted top-to-bottom for the table.
    // In PDF coordinates, higher y = higher on page, so sort rows descending by y. ~keep
    let mut row_order: Vec<usize> = (0..num_rows).collect();
    row_order.sort_by(|&a, &b| crate::utils::safe_float_cmp(ys[b], ys[a]));

    let mut table_rows = Vec::new();
    // Track span indices per cell alongside table_rows for text-based row splitting. ~keep
    let mut row_cell_span_indices: Vec<Vec<Vec<usize>>> = Vec::new();
    for &ri in &row_order {
        let mut row = TableRow::new(false);
        let mut cell_indices_for_row: Vec<Vec<usize>> = Vec::new();
        let groups = band_column_groups(xs, ys[ri], ys[ri + 1], num_cols, v_edges, cells_are_intersections);
        for (first_col, last_col) in groups {
            let colspan = (last_col - first_col + 1) as u32;
            let group_bbox = crate::geometry::Rect::new(
                xs[first_col],
                ys[ri],
                xs[last_col + 1] - xs[first_col],
                ys[ri + 1] - ys[ri],
            );
            let group_has_cell = (first_col..=last_col).any(|ci| grid_has_cell[ri][ci]);
            if !group_has_cell {
                // Still emit empty cell so the group is accounted for. ~keep
                row.cells.push(TableCell {
                    text: String::new(),
                    spans: Vec::new(),
                    colspan,
                    rowspan: 1,
                    mcids: Vec::new(),
                    bbox: Some(group_bbox),
                    is_header: false,
                });
                cell_indices_for_row.push(Vec::new());
                continue;
            }

            // Concatenate columns left-to-right so spans on one visual line stay in reading
            // order: `extract_cell_text` re-sorts only by line (and by X within a left-to-right
            // line), and each column's own span list is already confined to that column's X range. ~keep
            let group_span_indices: Vec<usize> = (first_col..=last_col)
                .flat_map(|ci| grid_spans[ri][ci].iter().copied())
                .collect();
            let cell_text = extract_cell_text(&group_span_indices, spans);
            let mcids: Vec<u32> = group_span_indices
                .iter()
                .filter_map(|&idx| spans.get(idx).and_then(|s| s.mcid))
                .collect();
            let cell_spans = group_span_indices
                .iter()
                .filter_map(|&idx| spans.get(idx).cloned())
                .collect::<Vec<_>>();

            row.cells.push(TableCell {
                text: cell_text,
                spans: cell_spans,
                colspan,
                rowspan: 1,
                mcids,
                bbox: Some(group_bbox),
                is_header: false,
            });
            cell_indices_for_row.push(group_span_indices);
        }
        table_rows.push(row);
        row_cell_span_indices.push(cell_indices_for_row);
    }

    Some((table_rows, row_cell_span_indices))
}

/// Return the grid interval containing `point`.
///
/// Internal boundaries are half-open and belong to the interval on their
/// right. Snap tolerance is reserved for points just outside the grid, where
/// there is no neighbouring interval to compete for ownership.
fn grid_interval_for_point(point: f32, boundaries: &[f32]) -> Option<usize> {
    let interval_count = boundaries.len().checked_sub(1)?;
    if interval_count == 0 || !point.is_finite() {
        return None;
    }

    if point < boundaries[0] {
        return (boundaries[0] - point <= SNAP_TOL).then_some(0);
    }
    if point > boundaries[interval_count] {
        return (point - boundaries[interval_count] <= SNAP_TOL).then_some(interval_count - 1);
    }

    (0..interval_count).find(|&index| {
        point >= boundaries[index]
            && (point < boundaries[index + 1] || (index + 1 == interval_count && point <= boundaries[index + 1]))
    })
}

/// [`grid_interval_for_point`] for a span's centre, where a centre just outside the grid counts
/// only if a quarter or more of the span's own extent `from..to` lies inside: a caption set under a
/// table, its centre a few points below the last rule, is not a line of its last row, and a span's
/// box is taller than its letters, so a sliver of overlap does not count either. ~keep
fn grid_interval_for_extent(center: f32, from: f32, to: f32, boundaries: &[f32]) -> Option<usize> {
    let interval = grid_interval_for_point(center, boundaries)?;
    let (first, last) = (*boundaries.first()?, *boundaries.last()?);
    let (low, high) = (from.min(to), from.max(to));
    let outside = center < first || center > last;
    (!outside || high.min(last) - low.max(first) >= 0.25 * (high - low)).then_some(interval)
}

/// GH#1358 feature gate: re-orient a fully-built ruled table from the page's
/// upright row/column axes to the table's own rotated frame when its spans
/// confidently agree on a 90/180/270 rotation. Flip to `false` to neutralise
/// the fix for an A/B comparison — with this `false`,
/// `detect_tables_from_intersections` skips `reorient_table_to_rotated_frame`
/// entirely, byte-for-byte identical to before this change. ~keep
const BUCKET_TABLE_GRID_IN_ROTATED_FRAME: bool = true;

/// The dominant rotation quadrant (0/90/180/270) of a table's constituent
/// spans, decided by *strict majority* vote over their own
/// [`TextSpan::rotation_degrees`].
///
/// This mirrors `table_extractor::cell_rotation_degrees`'s treatment of a
/// skewed (non-quadrant) span — it is counted as upright (quadrant 0) rather
/// than snapped to its nearest quadrant, since a skewed span's own frame is
/// ambiguous and upright is the pre-existing, safe default for it. It is
/// intentionally *stricter* than that cell-local helper on the tie-break,
/// though: `cell_rotation_degrees` always picks a plurality winner because a
/// wrong guess there only affects reading order inside one already-placed
/// cell. Getting a whole table's row/column axes wrong is much higher blast
/// radius, so this requires the winning quadrant to hold a strict majority
/// (> 50%) of classified spans. Anything short of that — a genuine tie, a
/// table whose spans disagree on rotation, or a table with no classifiable
/// spans at all (e.g. a purely decorative ruled grid with no text) — returns
/// `0.0`, and the caller leaves the table bucketed upright exactly as before
/// this fix, rather than guessing. ~keep
fn dominant_table_rotation_quadrant(table: &Table) -> f32 {
    let mut counts: [usize; 4] = [0; 4];
    for row in &table.rows {
        for cell in &row.cells {
            for span in &cell.spans {
                let normalized = span.rotation_degrees.rem_euclid(360.0);
                let quadrant = ((normalized / 90.0).round() as usize) % 4;
                if (normalized - (quadrant as f32) * 90.0).abs() < 0.5 {
                    counts[quadrant] += 1;
                } else {
                    counts[0] += 1;
                }
            }
        }
    }
    let total: usize = counts.iter().sum();
    if total == 0 {
        return 0.0;
    }
    let Some((index, &count)) = counts
        .iter()
        .enumerate()
        .max_by_key(|&(index, &count)| (count, std::cmp::Reverse(index)))
    else {
        return 0.0;
    };
    if count * 2 > total { (index as f32) * 90.0 } else { 0.0 }
}

/// Re-orient one finished table from the page's upright row/column axes to
/// the table's own rotated frame, when `dominant_table_rotation_quadrant`
/// finds a confident non-zero rotation.
///
/// The bucketing that already ran (`assign_spans_to_intersection_grid`, plus
/// `finalize_intersection_tables`'s row splitting and this function's own
/// upstream merge/section-divider steps) places every span by its *physical*
/// page position, which is correct regardless of rotation — a point's grid
/// cell doesn't depend on what's drawn there. What is wrong for a genuinely
/// rotated table is the *axis labelling*: `table.rows` is always ordered
/// top-to-bottom by physical Y with each row's cells left-to-right by
/// physical X, which is only the table's own reading order when the table is
/// upright. Applying the fix here, on the finished `Table`, rather than
/// earlier in the pipeline keeps every physical/page-space step upstream
/// (row splitting by text-band Y-clustering, empty-row sub-table splitting,
/// vertical-adjacency merging, section-divider splitting) working in the
/// page's own frame, where those heuristics' assumptions hold; only the
/// caller-visible row/column order of the final table changes.
///
/// `TextSpan::rotation_degrees` is the angle of the composed text-rendering
/// matrix: the baseline advances along `(cos θ, sin θ)` and the next-row
/// direction (perpendicular, "up" reversed) advances along
/// `(sin θ, -cos θ)`. Working through those vectors for each quadrant gives
/// the physical direction of the table's own row-advance and column-advance
/// axes, which is exactly the standard array-rotation transform applied to
/// the `table.rows` grid:
/// - 90°: rotate 90° clockwise — new row = old column (ascending), new
///   column = old row (reversed).
/// - 180°: reverse both row and column order; shape unchanged.
/// - 270°: rotate 90° counter-clockwise — new row = old column (reversed),
///   new column = old row (ascending).
///
/// Cell content (text, spans, bbox, mcids) moves as-is — only its (row, col)
/// slot in the grid changes; a cell's `bbox` remains the true physical
/// location of its content on the page, and `table.bbox` (a physical union
/// over all cells) is untouched. `has_header` is passed through unexamined:
/// this pipeline never sets it (see `assign_spans_to_intersection_grid`),
/// so there is nothing here to re-derive for a header *row* that no longer
/// exists after a transpose.
fn reorient_table_to_rotated_frame(table: Table) -> Table {
    // Only called when `BUCKET_TABLE_GRID_IN_ROTATED_FRAME` is `true` (see
    // `detect_tables_from_intersections`); the gate lives at that call site
    // so the `false` path never allocates or iterates a `Table` here at all. ~keep
    let rotation = dominant_table_rotation_quadrant(&table);
    if rotation == 0.0 {
        return table;
    }
    let Some((rows, col_count)) = rotate_table_rows(&table.rows, rotation) else {
        // Not a rectangular grid (e.g. an upstream merge padded some rows but
        // not others) — reorienting could not be done without guessing at a
        // cell's column, so leave the table bucketed upright rather than
        // risk indexing past a short row. ~keep
        return table;
    };
    Table {
        rows,
        has_header: table.has_header,
        col_count,
        bbox: table.bbox,
        closed_box: table.closed_box,
    }
}

/// Rotate a rectangular table grid by `rotation_degrees` (90/180/270; `0.0`
/// is a defensive no-op). Returns `None` when `rows` isn't rectangular (some
/// row's cell count differs from the first row's), since the rotation index
/// math below assumes every row has exactly `rows[0].cells.len()` cells.
fn rotate_table_rows(rows: &[TableRow], rotation_degrees: f32) -> Option<(Vec<TableRow>, usize)> {
    let num_orig_rows = rows.len();
    let num_orig_cols = rows.first().map_or(0, |row| row.cells.len());
    if rotation_degrees == 0.0 || num_orig_rows == 0 || num_orig_cols == 0 {
        return Some((rows.to_vec(), num_orig_cols));
    }
    if rows.iter().any(|row| row.cells.len() != num_orig_cols) {
        return None;
    }

    // `rotation_degrees` is always an exact multiple of 90.0 produced by
    // `dominant_table_rotation_quadrant` (`(index as f32) * 90.0`), so float
    // equality against the 90.0 / 270.0 literals below is exact, not
    // approximate. ~keep
    let transpose = rotation_degrees == 90.0 || rotation_degrees == 270.0;
    let (new_num_rows, new_num_cols) = if transpose {
        (num_orig_cols, num_orig_rows)
    } else {
        (num_orig_rows, num_orig_cols)
    };

    let mut new_rows = Vec::with_capacity(new_num_rows);
    for r_new in 0..new_num_rows {
        let mut cells = Vec::with_capacity(new_num_cols);
        for c_new in 0..new_num_cols {
            let (r_old, c_old) = if !transpose {
                // 180: both axes reverse, so the grid keeps its shape. ~keep
                (num_orig_rows - 1 - r_new, num_orig_cols - 1 - c_new)
            } else if rotation_degrees == 90.0 {
                (num_orig_rows - 1 - c_new, r_new)
            } else {
                // 270: transposes the opposite way round from 90. ~keep
                (c_new, num_orig_cols - 1 - r_new)
            };
            cells.push(rows[r_old].cells[c_old].clone());
        }
        new_rows.push(TableRow {
            cells,
            is_header: false,
        });
    }

    Some((new_rows, new_num_cols))
}

/// Row splitting, form-artifact stripping, empty-row splitting, and bbox
/// computation. Produces the final `Table` entries for one table group.
fn finalize_intersection_tables(
    mut table_rows: Vec<TableRow>,
    row_cell_span_indices: &[Vec<Vec<usize>>],
    spans: &[TextSpan],
    config: &TableDetectionConfig,
    num_cols: usize,
    source_header_paths: Option<&[crate::elements::PathContent]>,
) -> Vec<Table> {
    if let Some(paths) = source_header_paths {
        source_headers::retain_wrapped_leading_header(&mut table_rows, paths, config.row_tolerance);
    }
    let (table_rows, row_cell_span_indices) =
        split_rows_by_text_positions_with_indices(table_rows, row_cell_span_indices, spans, config);
    #[cfg(test)]
    header_source_diagnostic::event("intersection_rows_split", || {
        header_source_diagnostic::rows(&table_rows)
    });
    let (mut table_rows, num_cols) = value_gutters::split(
        table_rows,
        &row_cell_span_indices,
        spans,
        num_cols,
        config.max_table_columns,
    );
    strip_form_numbering_artifacts(&mut table_rows);
    #[cfg(test)]
    header_source_diagnostic::event("intersection_rows_stripped", || {
        header_source_diagnostic::rows(&table_rows)
    });
    if let Some(paths) = source_header_paths {
        for segment in table_rows.split_mut(|row| row.cells.iter().all(|cell| cell.text.is_empty())) {
            source_headers::retain_grouped_leaf_header(segment, paths, num_cols);
        }
    }

    // Split on completely empty rows (same strategy as cluster-based approach). ~keep
    let mut tables = Vec::new();
    let mut sub_start = 0;
    while sub_start < table_rows.len() {
        let row_is_empty = |r: &TableRow| r.cells.iter().all(|c| c.text.is_empty());
        if row_is_empty(&table_rows[sub_start]) {
            sub_start += 1;
            continue;
        }
        let mut sub_end = sub_start + 1;
        while sub_end < table_rows.len() && !row_is_empty(&table_rows[sub_end]) {
            sub_end += 1;
        }
        let sub_rows: Vec<TableRow> = table_rows[sub_start..sub_end].to_vec();
        let filled: usize = sub_rows
            .iter()
            .flat_map(|r| r.cells.iter())
            .filter(|c| !c.text.is_empty())
            .count();
        if filled >= config.min_table_cells {
            let mut min_x = f32::INFINITY;
            let mut min_y = f32::INFINITY;
            let mut max_x = f32::NEG_INFINITY;
            let mut max_y = f32::NEG_INFINITY;
            for r in &sub_rows {
                for c in &r.cells {
                    if let Some(b) = c.bbox {
                        min_x = min_x.min(b.left());
                        min_y = min_y.min(b.top());
                        max_x = max_x.max(b.right());
                        max_y = max_y.max(b.bottom());
                    }
                }
            }
            let sub_bbox = if min_x.is_finite() {
                Some(crate::geometry::Rect::new(min_x, min_y, max_x - min_x, max_y - min_y))
            } else {
                None
            };
            let has_header = sub_rows.iter().any(|row| row.is_header);
            tables.push(Table {
                rows: sub_rows,
                has_header,
                col_count: num_cols,
                bbox: sub_bbox,
                closed_box: false,
            });
        }
        sub_start = sub_end;
    }
    tables
}

/// Minimum fraction of the table width that an H-edge must span to qualify
/// as a section divider.
const SECTION_DIVIDER_WIDTH_RATIO: f32 = 0.80;

/// Split each table at interior horizontal edges that span nearly the full
/// table width ("section dividers").  Returns a new list of tables where each
/// original table may have been broken into multiple smaller ones.
fn split_tables_at_section_dividers(
    tables: Vec<Table>,
    stacked_row_cuts: Vec<Option<Vec<usize>>>,
    restart_members: &[bool],
    h_edges: &[Edge],
    v_edges: &[Edge],
    config: &TableDetectionConfig,
) -> Vec<Table> {
    let mut result = Vec::new();
    for ((mut table, cuts), &restart_member) in tables.into_iter().zip(stacked_row_cuts).zip(restart_members) {
        // Divider matching needs physically consecutive rows in a restart chain. ~keep
        if restart_member && let Some(cuts) = &cuts {
            order_stacked_fragments(&mut table.rows, cuts);
        }
        let mut parts = split_table_at_section_dividers(table, h_edges, v_edges, config, restart_member);
        if !restart_member && let (Some(cuts), [table]) = (cuts, parts.as_mut_slice()) {
            order_stacked_fragments(&mut table.rows, &cuts);
        }
        result.extend(parts);
    }
    result
}

fn order_stacked_fragments(rows: &mut [TableRow], cuts: &[usize]) {
    if cuts.last().is_none_or(|cut| *cut >= rows.len()) {
        return;
    }
    let mut start = 0;
    for end in cuts.iter().copied().chain(std::iter::once(rows.len())) {
        rows[start..end].reverse();
        start = end;
    }
    rows.reverse();
}

/// Split a single table at section divider lines.
///
/// A section divider is a full-width H-edge at a Y position where few or no
/// V-edges cross through — indicating that the vertical lines stop at that
/// boundary (separate bordered sections stacked vertically).
fn split_table_at_section_dividers(
    table: Table,
    h_edges: &[Edge],
    v_edges: &[Edge],
    config: &TableDetectionConfig,
    descending_rows: bool,
) -> Vec<Table> {
    let Some(bbox) = table.bbox else {
        return vec![table];
    };
    if table.rows.len() < 2 {
        return vec![table];
    }

    let table_width = bbox.right() - bbox.left();
    if table_width <= 0.0 {
        return vec![table];
    }

    // Collect Y-coordinates of H-edges that qualify as section dividers:
    // - span >= SECTION_DIVIDER_WIDTH_RATIO of the table width
    // - fall within the table's vertical range (not at the very top or bottom)
    // - few V-edges cross through that Y (sections have separate vertical grids) ~keep
    let top = bbox.top();
    let bottom = bbox.bottom();
    let margin = 2.0; // pts – ignore edges at the very top/bottom boundary ~keep

    let table_left = bbox.left();
    let table_right = bbox.right();
    let relevant_v_edges: Vec<&Edge> = v_edges
        .iter()
        .filter(|e| e.coord >= table_left - SNAP_TOL && e.coord <= table_right + SNAP_TOL)
        .collect();

    let mut divider_ys: Vec<f32> = Vec::new();
    let mut internal_rule_ys: Vec<f32> = Vec::new();
    for edge in h_edges {
        let overlap_start = edge.start.max(table_left);
        let overlap_end = edge.end.min(table_right);
        let overlap = overlap_end - overlap_start;
        if overlap < table_width * SECTION_DIVIDER_WIDTH_RATIO {
            continue;
        }
        let y = edge.coord;
        if y <= top + margin || y >= bottom - margin {
            continue;
        }
        internal_rule_ys.push(y);
        let cross_margin = SNAP_TOL + 1.0;
        let crossings = relevant_v_edges
            .iter()
            .filter(|v| v.start < y - cross_margin && v.end > y + cross_margin)
            .count();
        // A true section divider has no (or very few) V-edges crossing through.
        // Regular grid row boundaries have many V-edges crossing. ~keep
        if crossings <= 1 {
            divider_ys.push(y);
        }
    }

    if divider_ys.is_empty() {
        return vec![table];
    }

    divider_ys.sort_by(|a, b| crate::utils::safe_float_cmp(*a, *b));
    divider_ys.dedup_by(|a, b| (*a - *b).abs() <= SNAP_TOL);
    internal_rule_ys.sort_by(|a, b| crate::utils::safe_float_cmp(*a, *b));
    internal_rule_ys.dedup_by(|a, b| (*a - *b).abs() <= SNAP_TOL);

    // A V rule stopping at an H rule is section evidence only when the other rules on the
    // table behave differently. Word draws cell borders as one bar per cell with a corner
    // square at each crossing, so every V rule terminates at every H rule and every internal
    // rule qualifies above; splitting there turns a ruled table into one-row fragments that
    // fall under `min_table_cells` and vanish (GH#1656). With a single internal rule there is
    // nothing to compare against, so that case keeps the split. ~keep
    if internal_rule_ys.len() >= 2 && divider_ys.len() == internal_rule_ys.len() {
        return vec![table];
    }

    let row_bounds: Vec<Option<(f32, f32)>> = table
        .rows
        .iter()
        .map(|row| {
            let mut rmin = f32::INFINITY;
            let mut rmax = f32::NEG_INFINITY;
            for c in &row.cells {
                if let Some(b) = c.bbox {
                    rmin = rmin.min(b.top());
                    rmax = rmax.max(b.bottom());
                }
            }
            if rmin.is_finite() { Some((rmin, rmax)) } else { None }
        })
        .collect();

    let mut split_after: Vec<usize> = Vec::new();
    let tol = SNAP_TOL + 2.0; // generous tolerance for matching divider to row boundary ~keep
    for &dy in &divider_ys {
        if descending_rows {
            if let Some(index) = nearest_descending_section_cut(&row_bounds, dy, tol) {
                split_after.push(index);
            }
            continue;
        }
        let mut best_idx: Option<usize> = None;
        let mut best_dist = f32::INFINITY;
        for (i, bounds) in row_bounds.iter().enumerate() {
            if i >= table.rows.len().saturating_sub(1) {
                continue;
            }
            let Some((row_top, row_bot)) = bounds else {
                continue;
            };
            let dist_to_bot = (dy - row_bot).abs();
            let dist_to_top = (dy - row_top).abs();
            let min_dist = dist_to_bot.min(dist_to_top);
            if min_dist <= tol && min_dist < best_dist {
                if dist_to_bot <= dist_to_top {
                    best_idx = Some(i);
                } else if i > 0 {
                    best_idx = Some(i - 1);
                }
                best_dist = min_dist;
            }
        }
        if let Some(idx) = best_idx {
            split_after.push(idx);
        }
    }
    split_after.sort_unstable();
    split_after.dedup();

    if split_after.is_empty() {
        return vec![table];
    }

    let Some(legacy_sections) = build_table_sections(&table, &split_after, config.min_table_cells) else {
        let exact = exact_section_cuts(&row_bounds, &divider_ys, &split_after);
        return split_around_undersized_sections(
            table,
            exact.as_deref().unwrap_or(&split_after),
            config.min_table_cells,
        );
    };
    let Some(exact) = exact_section_cuts(&row_bounds, &divider_ys, &split_after) else {
        return legacy_sections;
    };

    // The new cut can move a row only within an already admitted rectangular split. ~keep
    if !has_complete_section_rows(&table)
        || !passes_section_admission(&table)
        || !legacy_sections.iter().all(passes_section_admission)
    {
        return legacy_sections;
    }
    build_table_sections(&table, &exact, config.min_table_cells)
        .filter(|sections| sections.iter().all(passes_section_admission))
        .unwrap_or(legacy_sections)
}

fn nearest_descending_section_cut(rows: &[Option<(f32, f32)>], divider: f32, tolerance: f32) -> Option<usize> {
    rows.windows(2)
        .enumerate()
        .filter_map(|(index, pair)| {
            let distance = pair[0]
                .map_or(f32::INFINITY, |(low, _)| (divider - low).abs())
                .min(pair[1].map_or(f32::INFINITY, |(_, high)| (divider - high).abs()));
            (distance <= tolerance).then_some((index, distance))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(index, _)| index)
}

fn exact_section_cuts(row_bounds: &[Option<(f32, f32)>], divider_ys: &[f32], legacy: &[usize]) -> Option<Vec<usize>> {
    let mut exact: Vec<_> = divider_ys
        .iter()
        .map(|divider| {
            let mut hits = row_bounds.windows(2).enumerate().filter_map(|(index, pair)| {
                let [Some((lo, hi)), Some((next_lo, next_hi))] = pair else {
                    return None;
                };
                let upper_first = lo.total_cmp(divider).is_eq() && next_hi.total_cmp(divider).is_eq();
                let lower_first = hi.total_cmp(divider).is_eq() && next_lo.total_cmp(divider).is_eq();
                (divider.is_finite() && lo < hi && next_lo < next_hi && (upper_first || lower_first))
                    .then_some((index, upper_first))
            });
            let (index, upper_first) = hits.next()?;
            if hits.next().is_some() {
                return None;
            }
            let (before, after) = row_bounds.split_at(index + 1);
            let (upper, lower) = if upper_first { (before, after) } else { (after, before) };
            let above = upper
                .iter()
                .all(|row| finite_section_row(*row).is_some_and(|(lo, _)| lo >= *divider));
            let below = lower
                .iter()
                .all(|row| finite_section_row(*row).is_some_and(|(_, hi)| hi <= *divider));
            (above && below).then_some(index)
        })
        .collect::<Option<_>>()?;
    exact.sort_unstable();
    exact.dedup();
    (exact.len() == legacy.len() && exact != legacy).then_some(exact)
}

fn finite_section_row(row: Option<(f32, f32)>) -> Option<(f32, f32)> {
    row.filter(|(lo, hi)| lo.is_finite() && hi.is_finite() && lo < hi)
}

fn has_complete_section_rows(table: &Table) -> bool {
    table.rows.iter().all(|row| {
        row.cells.len() == table.col_count
            && row.cells.iter().all(|cell| {
                !cell.text.trim().is_empty()
                    && cell.rowspan == 1
                    && cell.colspan == 1
                    && cell
                        .bbox
                        .is_some_and(|bounds| bounds.top().is_finite() && bounds.bottom().is_finite())
            })
    })
}

fn passes_section_admission(table: &Table) -> bool {
    is_valid_table(table) && table.is_real_grid() && !crate::document::looks_like_prose_table(table)
}

fn split_around_undersized_sections(table: Table, split_after: &[usize], min_cells: usize) -> Vec<Table> {
    // This fallback can partition an admitted grid, but must not admit a previously rejected one. ~keep
    if !has_complete_section_rows(&table) || !passes_section_admission(&table) {
        return vec![table];
    }
    let cuts = coalesced_section_cuts(&table.rows, split_after, min_cells);
    if cuts.is_empty() {
        return vec![table];
    }
    build_table_sections(&table, &cuts, min_cells)
        .filter(|sections| sections.iter().all(passes_section_admission))
        .unwrap_or_else(|| vec![table])
}

fn coalesced_section_cuts(rows: &[TableRow], split_after: &[usize], min_cells: usize) -> Vec<usize> {
    let mut cuts = Vec::new();
    let mut start = 0;
    let mut filled = 0;
    for end in split_after
        .iter()
        .map(|index| index + 1)
        .chain(std::iter::once(rows.len()))
    {
        filled += filled_section_cells(&rows[start..end]);
        start = end;
        if filled >= min_cells {
            cuts.push(end - 1);
            filled = 0;
        }
    }
    // A trailing short range stays with the last admitted range. ~keep
    cuts.pop();
    cuts
}

fn filled_section_cells(rows: &[TableRow]) -> usize {
    rows.iter()
        .flat_map(|row| &row.cells)
        .filter(|cell| !cell.text.is_empty())
        .count()
}

fn build_table_sections(table: &Table, split_after: &[usize], min_cells: usize) -> Option<Vec<Table>> {
    let num_cols = table.col_count;
    let all_rows = &table.rows;
    let mut sub_tables = Vec::new();
    let mut start = 0;
    for &split_idx in split_after {
        let end = split_idx + 1;
        if end > start {
            sub_tables.push(&all_rows[start..end]);
        }
        start = end;
    }
    if start < all_rows.len() {
        sub_tables.push(&all_rows[start..]);
    }

    // Splitting is optional; keep the admitted table if any resulting section would disappear. ~keep
    if sub_tables.iter().any(|rows| filled_section_cells(rows) < min_cells) {
        return None;
    }

    let mut result = Vec::new();
    for sub_rows_slice in sub_tables {
        let sub_rows: Vec<TableRow> = sub_rows_slice.to_vec();
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for r in &sub_rows {
            for c in &r.cells {
                if let Some(b) = c.bbox {
                    min_x = min_x.min(b.left());
                    min_y = min_y.min(b.top());
                    max_x = max_x.max(b.right());
                    max_y = max_y.max(b.bottom());
                }
            }
        }
        let sub_bbox = if min_x.is_finite() {
            Some(crate::geometry::Rect::new(min_x, min_y, max_x - min_x, max_y - min_y))
        } else {
            None
        };
        result.push(Table {
            rows: sub_rows,
            has_header: false,
            col_count: num_cols,
            bbox: sub_bbox,
            closed_box: false,
        });
    }

    (!result.is_empty()).then_some(result)
}

/// Maximum vertical gap (in points) between two table bboxes to consider them
/// adjacent and merge them into a single table.
const ADJACENT_TABLE_MERGE_GAP: f32 = 20.0;

/// Maximum allowed column count difference for merging vertically adjacent tables.
/// Tables whose column counts differ by more than this are not merged.
const MERGE_COL_DIFF_TOLERANCE: usize = 2;

/// Merge tables that are vertically adjacent (small gap between bottom of one
/// and top of another) and have similar column counts (difference <= `MERGE_COL_DIFF_TOLERANCE`).
/// When column counts differ, the narrower table's rows are padded with empty cells.
/// Independently outlined grids with an open seam stay separate unless they stack as one schema.
fn merge_vertically_adjacent_tables(
    tables: &mut Vec<Table>,
    h_edges: &[Edge],
    v_edges: &[Edge],
) -> (Vec<Option<Vec<usize>>>, Vec<bool>) {
    if tables.len() < 2 {
        return (vec![None; tables.len()], vec![false; tables.len()]);
    }

    // Keep the divider pass's input order, lowest PDF Y first. ~keep
    tables.sort_by(|a, b| {
        let ay = a.bbox.map_or(f32::NEG_INFINITY, |bbox| bbox.y);
        let by = b.bbox.map_or(f32::NEG_INFINITY, |bbox| bbox.y);
        crate::utils::safe_float_cmp(ay, by)
    });

    let mut merged: Vec<Table> = Vec::new();
    let mut stacked_row_cuts = Vec::new();
    let mut restart_chain = None;
    let mut fragment_cuts = Vec::new();
    let mut restart_members = Vec::new();
    for table in tables.drain(..) {
        let mut separated_restart = false;
        let should_merge = merged.last().is_some_and(|prev: &Table| {
            let col_diff = (prev.col_count as isize - table.col_count as isize).unsigned_abs();
            if col_diff > MERGE_COL_DIFF_TOLERANCE {
                return false;
            }
            match (prev.bbox, table.bbox) {
                (Some(pb), Some(tb)) => {
                    let gap = (tb.top() - pb.bottom()).abs().min((pb.top() - tb.bottom()).abs());
                    if gap > ADJACENT_TABLE_MERGE_GAP {
                        return false;
                    }
                    if separated_ruled_grids(prev, &table, (pb, tb), h_edges, v_edges) {
                        separated_restart = true;
                        return false;
                    }
                    true
                }
                _ => false,
            }
        });

        if separated_restart {
            restart_chain.get_or_insert(merged.len() - 1);
        } else if !should_merge && let Some(start) = restart_chain.take() {
            finish_restart_chain(
                start,
                &mut merged,
                &mut stacked_row_cuts,
                &mut fragment_cuts,
                &mut restart_members,
            );
        }

        if should_merge {
            let prev = merged.last_mut().unwrap();
            record_stacked_join(stacked_row_cuts.last_mut().unwrap(), prev, &table, h_edges, v_edges);
            fragment_cuts.last_mut().unwrap().push(prev.rows.len());
            let target_cols = prev.col_count.max(table.col_count);

            if prev.col_count < target_cols {
                let pad = target_cols - prev.col_count;
                for row in &mut prev.rows {
                    for _ in 0..pad {
                        row.cells.push(TableCell {
                            text: String::new(),
                            spans: Vec::new(),
                            colspan: 1,
                            rowspan: 1,
                            mcids: Vec::new(),
                            bbox: None,
                            is_header: row.is_header,
                        });
                    }
                }
            }

            let mut incoming_rows = table.rows;
            if table.col_count < target_cols {
                let pad = target_cols - table.col_count;
                for row in &mut incoming_rows {
                    for _ in 0..pad {
                        row.cells.push(TableCell {
                            text: String::new(),
                            spans: Vec::new(),
                            colspan: 1,
                            rowspan: 1,
                            mcids: Vec::new(),
                            bbox: None,
                            is_header: row.is_header,
                        });
                    }
                }
            }

            prev.rows.extend(incoming_rows);
            prev.col_count = target_cols;
            if let (Some(pb), Some(tb)) = (prev.bbox, table.bbox) {
                let min_x = pb.left().min(tb.left());
                let min_y = pb.top().min(tb.top());
                let max_x = pb.right().max(tb.right());
                let max_y = pb.bottom().max(tb.bottom());
                prev.bbox = Some(crate::geometry::Rect::new(min_x, min_y, max_x - min_x, max_y - min_y));
            }
            prev.has_header = prev.has_header || table.has_header;
        } else {
            stacked_row_cuts.push(table_has_ruled_outline(&table, h_edges, v_edges).then(Vec::new));
            merged.push(table);
            fragment_cuts.push(Vec::new());
            restart_members.push(false);
        }
    }

    if let Some(start) = restart_chain {
        finish_restart_chain(
            start,
            &mut merged,
            &mut stacked_row_cuts,
            &mut fragment_cuts,
            &mut restart_members,
        );
    }
    *tables = merged;
    (stacked_row_cuts, restart_members)
}

fn finish_restart_chain(
    start: usize,
    tables: &mut [Table],
    stacked_row_cuts: &mut [Option<Vec<usize>>],
    fragment_cuts: &mut [Vec<usize>],
    restart_members: &mut [bool],
) {
    // Keep the original row order through divider matching. A surviving
    // aggregate in this chain still needs its original fragment boundaries. ~keep
    for (cuts, fragments) in stacked_row_cuts[start..].iter_mut().zip(&mut fragment_cuts[start..]) {
        if cuts.is_none() && !fragments.is_empty() {
            *cuts = Some(std::mem::take(fragments));
        }
    }
    restart_members[start..].fill(true);
    tables[start..].reverse();
    stacked_row_cuts[start..].reverse();
    fragment_cuts[start..].reverse();
}

// Both separations need an open seam, so its scan runs at most once per pair. ~keep
fn separated_ruled_grids(
    lower: &Table,
    upper: &Table,
    (lower_bounds, upper_bounds): (Rect, Rect),
    horizontal: &[Edge],
    vertical: &[Edge],
) -> bool {
    let mut open_seam = None;
    let mut has_open_seam_once =
        || *open_seam.get_or_insert_with(|| has_open_seam(lower_bounds, upper_bounds, vertical));
    (has_closed_restart_rules(lower_bounds, upper_bounds, horizontal)
        && has_open_seam_once()
        && aligned_table_restarts(lower, upper))
        || independent_ruled_tables(lower, upper, horizontal, vertical, has_open_seam_once)
}

// Require a painted closing rule and opening rule; the caller also requires
// that no vertical ruling connects the two grids across the gap. ~keep
fn has_closed_restart_rules(lower: Rect, upper: Rect, horizontal: &[Edge]) -> bool {
    let lower_end = lower.bottom();
    let upper_start = upper.top();
    let tol = BAND_RULE_SPAN_TOL;
    let closed = |y: f32, bounds: Rect| {
        horizontal.iter().any(|edge| {
            (edge.coord - y).abs() <= tol && edge.start <= bounds.left() + tol && edge.end >= bounds.right() - tol
        })
    };
    (lower.left() - upper.left()).abs() <= tol
        && (lower.right() - upper.right()).abs() <= tol
        && closed(lower_end, lower)
        && closed(upper_start, upper)
}

// Each grid's own outline closes it, so the grids need not share outer edges.
// Only a same-schema stack merges, because `record_stacked_join` can then
// restore its fragments to top-down page order. ~keep
fn independent_ruled_tables(
    lower: &Table,
    upper: &Table,
    horizontal: &[Edge],
    vertical: &[Edge],
    mut open_seam: impl FnMut() -> bool,
) -> bool {
    !stacks_as_one_grid(lower, upper)
        && open_seam()
        && table_has_ruled_outline(lower, horizontal, vertical)
        && table_has_ruled_outline(upper, horizontal, vertical)
}

// A blank gap between the grids that no vertical rule crosses. ~keep
fn has_open_seam(lower: Rect, upper: Rect, vertical: &[Edge]) -> bool {
    let tol = BAND_RULE_SPAN_TOL;
    upper.top() - lower.bottom() > 2.0 * tol
        && !has_vertical_seam_connector(
            vertical,
            lower.left().min(upper.left()) - tol,
            lower.right().max(upper.right()) + tol,
            lower.bottom() + tol,
            upper.top() - tol,
        )
}

/// Largest endpoint miss at which two snapped collinear seam segments still connect.
/// Kept far below a deliberate blank gap; `JOIN_TOL` would bridge a narrow seam outright.
const SEAM_CONNECTOR_JOIN_TOL: f32 = 0.1;

fn has_vertical_seam_connector(vertical: &[Edge], left: f32, right: f32, bottom: f32, top: f32) -> bool {
    let mut segments: Vec<_> = vertical
        .iter()
        .copied()
        .filter(|edge| edge.coord >= left && edge.coord <= right && edge.end >= bottom && edge.start <= top)
        .collect();
    segments.sort_unstable_by(|a, b| a.coord.total_cmp(&b.coord).then_with(|| a.start.total_cmp(&b.start)));

    // Coordinates are already snapped. A real gap between two segments must stay open. ~keep
    let mut coverage: Option<Edge> = None;
    for edge in segments {
        let span = match coverage.as_mut() {
            Some(span) if span.coord == edge.coord && edge.start <= span.end + SEAM_CONNECTOR_JOIN_TOL => {
                span.end = span.end.max(edge.end);
                *span
            }
            _ => *coverage.insert(edge),
        };
        if span.start <= bottom && span.end >= top {
            return true;
        }
    }
    false
}

// A separated grid that restarts the same two-band schema after populated
// records owns its own rows, even when its columns align with the preceding grid. ~keep
fn aligned_table_restarts(lower: &Table, upper: &Table) -> bool {
    if lower.col_count != upper.col_count || lower.rows.len() < 4 || upper.rows.len() < 4 {
        return false;
    }
    let populated_record = |row: &TableRow| {
        row.cells
            .first()
            .is_some_and(|cell| cell.text.chars().any(char::is_alphabetic))
            && row
                .cells
                .iter()
                .skip(1)
                .filter(|cell| {
                    let value = cell.text.trim().replace([',', '$'], "");
                    is_numeric_cell(&value)
                })
                .count()
                >= 3
    };
    lower.rows[..2].iter().zip(&upper.rows[..2]).all(|(a, b)| {
        a.cells.len() == b.cells.len()
            && a.cells
                .iter()
                .filter(|cell| cell.text.chars().any(char::is_alphabetic))
                .count()
                >= 3
            && a.cells
                .iter()
                .zip(&b.cells)
                .all(|(a, b)| a.text.trim() == b.text.trim())
    }) && populated_record(&lower.rows[2])
        && populated_record(&upper.rows[2])
        && populated_record(upper.rows.last().unwrap())
}

fn record_stacked_join(
    cuts: &mut Option<Vec<usize>>,
    lower: &Table,
    upper: &Table,
    h_edges: &[Edge],
    v_edges: &[Edge],
) {
    let Some(row_cuts) = cuts else {
        return;
    };
    if stacks_as_one_grid(lower, upper) && table_has_ruled_outline(upper, h_edges, v_edges) {
        row_cuts.push(lower.rows.len());
    } else {
        *cuts = None;
    }
}

fn stacks_as_one_grid(lower: &Table, upper: &Table) -> bool {
    lower.col_count == upper.col_count
        && lower.bbox.zip(upper.bbox).is_some_and(|(lower, upper)| {
            lower.bottom() < upper.top()
                && (lower.left() - upper.left()).abs() <= BAND_RULE_SPAN_TOL
                && (lower.right() - upper.right()).abs() <= BAND_RULE_SPAN_TOL
        })
}

fn table_has_ruled_outline(table: &Table, h_edges: &[Edge], v_edges: &[Edge]) -> bool {
    let Some(bounds) = table.bbox else {
        return false;
    };
    let has_edge = |edges: &[Edge], coordinate: f32, start: f32, end: f32| {
        edges.iter().any(|edge| {
            (edge.coord - coordinate).abs() <= BAND_RULE_SPAN_TOL
                && edge.start <= start + BAND_RULE_SPAN_TOL
                && edge.end >= end - BAND_RULE_SPAN_TOL
        })
    };
    [bounds.top(), bounds.bottom()]
        .into_iter()
        .all(|y| has_edge(h_edges, y, bounds.left(), bounds.right()))
        && [bounds.left(), bounds.right()]
            .into_iter()
            .all(|x| has_edge(v_edges, x, bounds.top(), bounds.bottom()))
}

/// True when the page carries vertical-ruling evidence that should route
/// table detection through the grid pipelines instead of the
/// horizontal-rule-bounded fallback.
///
/// A vertical line counts as RULING evidence only when its drawn bar
/// crosses at least TWO of the horizontal rules: a ruling vertical bounds
/// cells BETWEEN row rules, so it spans from one rule to another (a
/// stroke-width-encoded column bar crosses every row rule of its table).
/// Anything that crosses fewer says nothing about how the page's tables
/// are ruled: an isolated heavy-stroked speck (tick mark, list dash)
/// crosses nothing, and the short dash segments of a decorative dashed
/// BOX border cross at most the one rule their box happens to overlap.
/// Both were disabling the horizontal-rule fallback page-wide, which is
/// precisely what scattered booktabs tables on pages carrying a
/// dash-bordered affiliation box. Rectangles (decomposed into edges) keep
/// their pre-existing veto.
fn has_vertical_ruling_evidence(lines: &[crate::elements::PathContent], h_edges: &[Edge]) -> bool {
    const LINE_AXIS_TOL: f32 = 2.0;
    lines.iter().any(|path| {
        if path.is_horizontal_line(LINE_AXIS_TOL) {
            return false;
        }
        if path.is_vertical_line(LINE_AXIS_TOL) {
            let r = path.rendered_bbox();
            // Count DISTINCT rule levels crossed, not raw edges: one dashed
            // rule is several collinear edges at the same y, and a border
            // "joint" speck sitting on it would otherwise read as crossing
            // two rules while touching only one. ~keep
            let mut crossed_ys: Vec<f32> = h_edges
                .iter()
                .filter(|h| r.y <= h.coord && (r.y + r.height) >= h.coord && (r.x + r.width) >= h.start && r.x <= h.end)
                .map(|h| h.coord)
                .collect();
            crossed_ys.sort_by(|a, b| crate::utils::safe_float_cmp(*a, *b));
            crossed_ys.dedup_by(|a, b| (*a - *b).abs() <= LINE_AXIS_TOL);
            return crossed_ys.len() >= 2;
        }
        path.is_rectangle()
    })
}

/// Group wide H-edges into x-range-coherent FAMILIES, in emission order,
/// so only rules that could bound the same table ever pair up. This fixes
/// two failure shapes in one move: a page of scattered fraction bars never
/// forms a family (no fake table from unrelated equation rules), and a
/// decorative dashed border whose y-position interleaves a real table's
/// rules lands in its own family instead of splitting the table's rules
/// apart in the adjacent-pair walk (which silently dropped the table on
/// real dash-boxed pages).
fn x_coherent_rule_families<'a>(wide: &[&'a Edge]) -> Vec<Vec<&'a Edge>> {
    // A table's boundary rules line up: booktabs top/sub-header/bottom
    // rules share their x-range to within a point (overlap/union ≈ 1.0),
    // while unrelated wide strokes — displayed-equation fraction bars,
    // decorative borders — share at most a common left margin
    // (overlap/union ≲ 0.8 even when x-starts coincide, since widths
    // differ). 0.85 splits the two populations with margin on both sides. ~keep
    const X_COHERENCE: f32 = 0.85;

    let mut uf = UnionFind::new(wide.len());
    for i in 0..wide.len() {
        for j in (i + 1)..wide.len() {
            let (a, b) = (wide[i], wide[j]);
            let overlap = a.end.min(b.end) - a.start.max(b.start);
            let union = a.end.max(b.end) - a.start.min(b.start);
            if union > 0.0 && overlap / union >= X_COHERENCE {
                uf.union(i, j);
            }
        }
    }
    // Keyed by union-find root in a BTreeMap, not a HashMap: HashMap iteration
    // order is randomized per process, and the sort below cannot recover from
    // that on its own. Families are grouped by X-RANGE COHERENCE, so `coord`
    // (the Y of a horizontal rule) is not unique across families — two rule
    // families side by side, or a decorative border sharing a table's top-rule
    // Y, tie on `a[0].coord`. `sort_by` is stable, so a tie leaves the input
    // order intact, and with a HashMap that input order is per-process random:
    // the two families then emit their tables in a different order each run,
    // which reorders the rendered table blocks in the assembled page text.
    // The BTreeMap makes the collected order deterministic; the root tiebreak
    // makes the emitted order a total order over the families, so it depends
    // only on page geometry and edge input order. Each family's `Vec` is pushed
    // in ascending `wide` index order, so `a[0]` is still the family's first
    // rule and non-tied pages sort exactly as before (byte-identical). ~keep
    let mut families: std::collections::BTreeMap<usize, Vec<&'a Edge>> = std::collections::BTreeMap::new();
    for (i, e) in wide.iter().enumerate() {
        families.entry(uf.find(i)).or_default().push(e);
    }
    let mut families: Vec<(usize, Vec<&'a Edge>)> = families.into_iter().collect();
    families.sort_by(|(root_a, a), (root_b, b)| {
        crate::utils::safe_float_cmp(a[0].coord, b[0].coord).then_with(|| root_a.cmp(root_b))
    });
    families.into_iter().map(|(_root, f)| f).collect()
}

/// Spans of one rule-bounded band that pass the containment and
/// letter-spacing guards, or `None` when the band cannot hold a table.
fn rule_band_spans(
    spans: &[TextSpan],
    y_top: f32,
    y_bot: f32,
    x_overlap_start: f32,
    x_overlap_end: f32,
) -> Option<Vec<TextSpan>> {
    let pad = 2.0;
    let mut region_spans: Vec<TextSpan> = Vec::new();
    let mut outside_width = 0.0f32;
    let mut inside_width = 0.0f32;
    for s in spans {
        let cy = s.bbox.center().y;
        if cy > y_top + pad || cy < y_bot - pad {
            continue;
        }
        let cx = s.bbox.center().x;
        if cx >= x_overlap_start - pad && cx <= x_overlap_end + pad {
            inside_width += s.bbox.width.max(0.0);
            region_spans.push(s.clone());
        } else {
            outside_width += s.bbox.width.max(0.0);
        }
    }

    if region_spans.is_empty() {
        return None;
    }

    // A pair of rules bounds a table only if the band's text is
    // horizontally CONTAINED by the rules: a table's boundary
    // rules span the rows they rule, while a fraction bar floats
    // inside surrounding math that continues to its left and
    // right (relation symbols, equation numbers). X-range-coherent
    // vinculums from an aligned multi-step derivation pass the
    // family check above, but the text spilling past the bars
    // gives them away — when a third of the band's text mass lies
    // outside the rules, they don't bound anything. (Division-free
    // so a band of zero-width spans compares 0 > 0 instead of
    // taking a NaN branch.) ~keep
    if outside_width > (outside_width + inside_width) * 0.3 {
        return None;
    }

    // Letter-spaced monospace guard: framed code and console
    // listings (zines, technical reports) draw each glyph on a
    // terminal-font grid, so the band's "words" are mostly single
    // characters whose aligned x positions look exactly like
    // column boundaries — identifiers shatter into single letters
    // (`s e g f a u l t`), addresses into single digits
    // (`0 0 : 1 4`). A real table's cells are words and numbers:
    // one-third single LETTERS or one-half single characters of
    // any kind is spread-out text, not a grid. (The digit
    // threshold is the looser of the two so genuine single-digit
    // table columns, which sit among multi-char label cells, stay
    // under it.) ~keep
    let word_count = region_spans.len();
    let mut single_any = 0usize;
    let mut single_alpha = 0usize;
    for rs in &region_spans {
        let mut chars = rs.text.trim().chars();
        if let (Some(c), None) = (chars.next(), chars.next()) {
            single_any += 1;
            if c.is_alphabetic() {
                single_alpha += 1;
            }
        }
    }
    if word_count > 0 && (single_alpha * 3 >= word_count || single_any * 2 >= word_count) {
        return None;
    }

    Some(region_spans)
}

fn detect_rule_run(spans: &[TextSpan], run: Option<(f32, f32, f32, f32)>, config: &TableDetectionConfig) -> Vec<Table> {
    run.and_then(|(top, bot, x0, x1)| rule_band_spans(spans, top, bot, x0, x1))
        .map(|region| detect_tables_from_spans(&region, config))
        .unwrap_or_default()
}

fn is_single_text_line(spans: &[TextSpan]) -> bool {
    let line_h = spans.iter().map(|s| s.bbox.height).fold(0.0f32, f32::max);
    let (lo, hi) = spans.iter().fold((f32::MAX, f32::MIN), |(lo, hi), s| {
        let cy = s.bbox.center().y;
        (lo.min(cy), hi.max(cy))
    });
    hi - lo <= line_h * 0.5
}

/// Detect tables in regions bounded by horizontal rules (H-lines) when no vertical
/// lines are present.  Groups H-edges by Y-position to find horizontal table
/// boundaries, then runs text-edge detection on the spans within each bounded
/// region.  This is the "H-lines define regions, text defines columns" hybrid.
fn detect_tables_from_horizontal_rules(
    spans: &[TextSpan],
    h_edges: &[Edge],
    config: &TableDetectionConfig,
) -> Vec<Table> {
    const MIN_RULE_WIDTH: f32 = 100.0;
    const Y_SNAP: f32 = 4.0;

    let wide: Vec<&Edge> = h_edges.iter().filter(|e| (e.end - e.start) >= MIN_RULE_WIDTH).collect();
    if wide.len() < 2 {
        return Vec::new();
    }

    let families = x_coherent_rule_families(&wide);

    let mut tables = Vec::new();

    for family in &families {
        let mut y_coords: Vec<f32> = Vec::new();
        for e in family {
            let merged = y_coords.iter_mut().find(|y| (e.coord - **y).abs() <= Y_SNAP);
            if merged.is_none() {
                y_coords.push(e.coord);
            }
        }
        y_coords.sort_by(|a, b| crate::utils::safe_float_cmp(*b, *a));
        // ~keep

        if y_coords.len() < 2 {
            continue;
        }

        let x_range_for_y = |target_y: f32| -> (f32, f32) {
            let mut min_x = f32::MAX;
            let mut max_x = f32::MIN;
            for e in family {
                if (e.coord - target_y).abs() <= Y_SNAP {
                    if e.start < min_x {
                        min_x = e.start;
                    }
                    if e.end > max_x {
                        max_x = e.end;
                    }
                }
            }
            (min_x, max_x)
        };

        // A band holding one text line is too short for a table on its own:
        // a booktabs header above the midrule, or a table ruled under every
        // row. Consecutive one-line bands join the band below them. ~keep
        let mut run: Option<(f32, f32, f32, f32)> = None;
        for pair in y_coords.windows(2) {
            let y_top = pair[0];
            let y_bot = pair[1];
            let (x1_start, x1_end) = x_range_for_y(y_top);
            let (x2_start, x2_end) = x_range_for_y(y_bot);
            let x_start = x1_start.max(x2_start);
            let x_end = x1_end.min(x2_end);
            if x_end - x_start < MIN_RULE_WIDTH {
                tables.append(&mut detect_rule_run(spans, run.take(), config));
                continue;
            }
            let Some(band) = rule_band_spans(spans, y_top, y_bot, x_start, x_end) else {
                tables.append(&mut detect_rule_run(spans, run.take(), config));
                continue;
            };
            let joined = match run.take() {
                Some((top, _, x0, x1)) => (top, y_bot, x0.min(x_start), x1.max(x_end)),
                None => (y_top, y_bot, x_start, x_end),
            };
            if is_single_text_line(&band) {
                run = Some(joined);
                continue;
            }
            let mut detected = detect_rule_run(spans, Some(joined), config);
            if detected.is_empty() && joined.0 != y_top {
                tables.append(&mut detect_rule_run(
                    spans,
                    Some((joined.0, y_top, joined.2, joined.3)),
                    config,
                ));
                detected = detect_tables_from_spans(&band, config);
            }
            tables.append(&mut detected);
        }
        tables.append(&mut detect_rule_run(spans, run, config));
    }

    // Two families can bracket the same text — a dash-bordered decorative
    // box drawn around (or through) a ruled table gives both the box's
    // border family and the table's rule family a region over the same
    // rows, and each detects its own copy. Keep the TIGHTER detection when
    // two overlap: the looser region also swallows neighbouring lines
    // (footnotes, captions) as junk rows. ~keep
    let mut keep: Vec<bool> = vec![true; tables.len()];
    for i in 0..tables.len() {
        for j in (i + 1)..tables.len() {
            if !keep[i] || !keep[j] {
                continue;
            }
            let (Some(a), Some(b)) = (tables[i].bbox, tables[j].bbox) else {
                continue;
            };
            let ov_w = (a.x + a.width).min(b.x + b.width) - a.x.max(b.x);
            let ov_h = (a.y + a.height).min(b.y + b.height) - a.y.max(b.y);
            if ov_w <= 0.0 || ov_h <= 0.0 {
                continue;
            }
            let ov_area = ov_w * ov_h;
            let min_area = (a.width * a.height).min(b.width * b.height);
            if min_area > 0.0 && ov_area / min_area > 0.5 {
                if a.width * a.height >= b.width * b.height {
                    keep[i] = false;
                } else {
                    keep[j] = false;
                }
            }
        }
    }
    let mut it = keep.iter();
    tables.retain(|_| *it.next().unwrap_or(&true));

    tables
}

/// H-rule bounded detection: horizontal lines bound the table regions and
/// text edges define the columns. Pages with vertical ruling are left to the
/// grid detectors.
fn tables_from_horizontal_rules(
    spans: &[TextSpan],
    lines: &[crate::elements::PathContent],
    config: &TableDetectionConfig,
) -> Vec<Table> {
    tables_from_horizontal_edges(spans, lines, extract_edges(lines).0, config)
}

/// `h_edges` are the horizontal edges `extract_edges(lines)` yields.
fn tables_from_horizontal_edges(
    spans: &[TextSpan],
    lines: &[crate::elements::PathContent],
    mut h_edges: Vec<Edge>,
    config: &TableDetectionConfig,
) -> Vec<Table> {
    if h_edges.is_empty() || has_vertical_ruling_evidence(lines, &h_edges) {
        return Vec::new();
    }
    snap_and_merge(&mut h_edges);
    let mut tables = detect_tables_from_horizontal_rules(spans, &h_edges, config);
    // A logical table ruled between row *bands* (a rule under the
    // header, or between groups of rows) is emitted here as one
    // fragment per band. Merge vertically-adjacent same-column
    // fragments BEFORE the min-row filter so a table cut into e.g. a
    // [3, 2] pair rejoins into [5] instead of losing its short band to
    // the guard below. Bands sit ~one inter-row pitch apart (the rule
    // stroke + leading), so scale the vertical tolerance to the
    // fragments' median row height rather than the abutting-fragment
    // default. Safety rests on the unchanged column gating in
    // `can_merge_tables` (equal col_count + matched X-start/width): a
    // lone spurious 2-row prose strip has no same-column neighbour, so
    // it stays short and is still dropped — the guard's intent holds. ~keep
    let row_h = median_fragment_row_height(&tables);
    let y_tol = (row_h * 1.5).max(3.0);
    tables = consolidate_adjacent_table_fragments_with_tol(tables, 2.0, y_tol);
    // H-rule bounded detection lacks vertical-line evidence —
    // columns come from text-edge clustering alone (same shape as
    // the text-only fallback in `detect_tables_with_lines`).  Two-row results are
    // virtually always prose that happens to live between
    // decorative rules (annotation underlines, page borders);
    // require three rows of evidence before promoting. ~keep
    tables.retain(|t| t.rows.len() >= 3);
    tables
}

/// Runs H-rule detection on the rules no found table covers, so a rules-only
/// table survives beside a gridded one on the same page.
fn tables_from_leftover_rules(
    spans: &[TextSpan],
    lines: &[crate::elements::PathContent],
    found: &[Table],
    config: &TableDetectionConfig,
) -> Vec<Table> {
    let claimed: Option<Vec<crate::geometry::Rect>> = found.iter().map(|t| t.bbox).collect();
    let Some(claimed) = claimed.filter(|c| !c.is_empty()) else {
        return Vec::new();
    };
    let free = |r: &crate::geometry::Rect| !claimed.iter().any(|c| c.intersects(r));
    let free_lines: Vec<_> = lines.iter().filter(|p| free(&p.rendered_bbox())).cloned().collect();
    tables_from_horizontal_rules(spans, &free_lines, config)
        .into_iter()
        .filter(|t| is_valid_table(t) && t.bbox.as_ref().is_some_and(free))
        .collect()
}

/// Source evidence from an accepted painted tiling.
#[doc(hidden)]
pub struct PaintedCellOwnership {
    columns: usize,
    words: Vec<Option<Rect>>,
    recovered_bounds: Option<Rect>,
    pub(crate) double_rule: bool,
    pub(crate) replaces_empty_ruled_route: bool,
}

impl PaintedCellOwnership {
    /// Whether this exact table came from the source-conserving painted row recovery.
    pub fn certifies_recovered_rows(&self, bounds: Rect) -> bool {
        self.recovered_bounds == Some(bounds)
    }

    /// Whether the accepted double-rule grid filled an empty legacy ruled route.
    pub fn certifies_new_ruled_table(&self, bounds: Rect) -> bool {
        self.replaces_empty_ruled_route && self.certifies_recovered_rows(bounds)
    }

    /// Check a single-cell word against the original accepted paint ownership.
    pub fn certifies_word(&self, row: usize, column: usize, bounds: Rect) -> bool {
        column < self.columns
            && row
                .checked_mul(self.columns)
                .and_then(|index| index.checked_add(column))
                .and_then(|index| self.words.get(index))
                .is_some_and(|word| *word == Some(bounds))
    }
}

pub(crate) fn certify_source_spanned_wide_table(
    table: &Table,
    spans: &[TextSpan],
    lines: &[crate::elements::PathContent],
) -> Option<PaintedCellOwnership> {
    let bounds = source_spanned_rows::certify(table, spans, lines)?;
    Some(PaintedCellOwnership {
        columns: table.col_count,
        words: Vec::new(),
        recovered_bounds: Some(bounds),
        double_rule: false,
        replaces_empty_ruled_route: false,
    })
}

#[cfg(test)]
pub(crate) use source_spanned_rows::fixture as source_spanned_fixture;
pub(crate) use source_spanned_rows::{
    MAX_SOURCE_SPANNED_COLUMNS, every_cell_closed, is_dark_on_white, source_spanned_rules_present,
    source_spanned_work_fits,
};

/// Detect tables using vector lines and text spans (main entry point for hybrid detection).
pub fn detect_tables_with_lines(
    spans: &[TextSpan],
    lines: &[crate::elements::PathContent],
    config: &TableDetectionConfig,
) -> Vec<Table> {
    detect_tables_with_line_ownership(spans, lines, config, &SharedLineGeometry::default()).0
}

/// `shared` must belong to these `spans` and `lines`.
pub(crate) fn detect_tables_with_line_ownership(
    spans: &[TextSpan],
    lines: &[crate::elements::PathContent],
    config: &TableDetectionConfig,
    shared: &SharedLineGeometry,
) -> (Vec<Table>, Option<PaintedCellOwnership>) {
    detect_with_recovery(spans, lines, config, true, shared)
}

/// `shared` must belong to these `spans` and `lines`.
pub(crate) fn detect_tables_without_painted_recovery(
    spans: &[TextSpan],
    lines: &[crate::elements::PathContent],
    config: &TableDetectionConfig,
    shared: &SharedLineGeometry,
) -> Vec<Table> {
    detect_with_recovery(spans, lines, config, false, shared).0
}

fn detect_with_recovery(
    spans: &[TextSpan],
    lines: &[crate::elements::PathContent],
    config: &TableDetectionConfig,
    recover: bool,
    shared: &SharedLineGeometry,
) -> (Vec<Table>, Option<PaintedCellOwnership>) {
    if !config.enabled || spans.is_empty() {
        return (Vec::new(), None);
    }
    if matches!(
        (config.horizontal_strategy, config.vertical_strategy),
        (TableStrategy::Text, TableStrategy::Text)
    ) {
        return (detect_tables_from_spans_column_aware(spans, config), None);
    }
    if let Some(mut prepared) = filled_cells::prepare(spans, lines, config) {
        let mut evidence = RecoveredIntersection::default();
        // The prepared paths are not `lines`, so they get geometry of their own. ~keep
        let candidate = detect_with_unmodified_paths(
            spans,
            &prepared.paths,
            config,
            recover.then_some(&mut evidence),
            &SharedLineGeometry::default(),
        );
        if prepared.accepts(&candidate) {
            let ownership = prepared.overhang_ownership(&candidate[0]);
            return (candidate, ownership);
        }
    }
    let mut evidence = RecoveredIntersection::default();
    let tables = detect_with_unmodified_paths(spans, lines, config, recover.then_some(&mut evidence), shared);
    let ownership = match tables.as_slice() {
        [table] if evidence.bounds.is_some() && table.bbox == evidence.bounds => Some(PaintedCellOwnership {
            columns: table.col_count,
            words: Vec::new(),
            recovered_bounds: evidence.bounds,
            double_rule: evidence.double_rule,
            replaces_empty_ruled_route: false,
        }),
        _ => None,
    };
    (tables, ownership)
}

fn detect_with_unmodified_paths(
    spans: &[TextSpan],
    lines: &[crate::elements::PathContent],
    config: &TableDetectionConfig,
    recovery: Option<&mut RecoveredIntersection>,
    shared: &SharedLineGeometry,
) -> Vec<Table> {
    let line_only = matches!(
        (config.horizontal_strategy, config.vertical_strategy),
        (TableStrategy::Lines, TableStrategy::Lines)
    );
    // Without a rule there is no intersection grid, no line cluster and no leftover rule. ~keep
    if line_only && lines.is_empty() {
        return Vec::new();
    }
    if line_only {
        let mut tables = detect_intersections(spans, lines, config, shared, recovery);
        // A grid of header rows alone is no table (`is_real_grid`), yet it would shadow the line
        // cluster that reads the body under it: closing the open columns of a ruled header band
        // left 2026-14578 table 7 as a one-row grid. The cluster read replaces it only where it
        // stays within the column rules the band hangs from, so rules of the page's furniture
        // beside a band whose body another reader recovers (the 2028 HCBS measure tables) are not
        // read in with it. ~keep
        if tables.iter().all(|table| table.rows.len() < 2) {
            let mut clustered = Vec::new();
            for cluster in group_lines_into_clusters(lines, config) {
                clustered.append(&mut detect_tables_in_cluster(spans, lines, &cluster, config));
            }
            let body_bounds = header_only_body_bounds(&tables, &shared.edges(lines).1);
            let within_body = |table: &Table| match (table.bbox, body_bounds) {
                (Some(bbox), Some((low, high))) => bbox.y >= low && bbox.y + bbox.height <= high,
                _ => tables.is_empty(),
            };
            if tables.is_empty() || (!clustered.is_empty() && clustered.iter().all(within_body)) {
                tables = clustered;
            }
        }
        tables.retain(is_valid_table);
        let leftover = tables_from_leftover_rules(spans, lines, &tables, config);
        tables.extend(leftover);
        return tables;
    }
    // Both / hybrid strategy: try intersection-based first, then cluster, then H-rule bounded,
    // then text fallback. ~keep
    let mut final_tables = detect_intersections(spans, lines, config, shared, recovery);
    if final_tables.is_empty() {
        let clusters = group_lines_into_clusters(lines, config);
        for cluster in clusters {
            final_tables.append(&mut detect_tables_in_cluster(spans, lines, &cluster, config));
        }
    }
    // When intersection and cluster pipelines found nothing, try H-rule bounded detection:
    // use horizontal lines as table region boundaries with text-edge column detection. ~keep
    if final_tables.is_empty() {
        final_tables = tables_from_horizontal_edges(spans, lines, shared.edges(lines).0.clone(), config);
    }
    // Filter out invalid line-based tables BEFORE overlap checking so that
    // spurious line-based tables don't shadow valid text-based ones. ~keep
    final_tables.retain(is_valid_table);

    // Only allow text-based fallback if BOTH strategies permit it AND the caller
    // explicitly enabled text-only detection (config.text_fallback=true).
    // This prevents extract_text() callers (text_fallback=false) from
    // spuriously running span-column detection alongside ruling-line tables:
    // report-style PDFs with decorative horizontal rules (e.g. swimming results)
    // would otherwise have all their data detected as a text table that renders
    // the page content a second time, causing duplicate extraction.
    // Callers that want text-based table detection (to_markdown, to_html) set
    // config.text_fallback=true explicitly. ~keep
    let allow_text_fallback = config.text_fallback
        && config.horizontal_strategy != TableStrategy::Lines
        && config.vertical_strategy != TableStrategy::Lines;

    if allow_text_fallback {
        let text_candidates = detect_tables_from_spans_column_aware(spans, config);
        for text_table in text_candidates {
            if !passes_spatial_quality_gate(&text_table) {
                continue;
            }
            // Text-only detection (no ruling lines) infers columns from word
            // x-alignment alone — two rows of column-aligned words is the
            // signature of ordinary prose (a title + a wrapped body line),
            // not a table.  Require at least three rows of evidence before
            // promoting a span cluster to a table. ~keep
            if text_table.rows.len() < 3 {
                continue;
            }
            if let Some(text_bbox) = text_table.bbox {
                let overlaps = final_tables.iter().any(|t| {
                    if let Some(line_bbox) = t.bbox {
                        line_bbox.intersects(&text_bbox)
                            || line_bbox.contains_rect(&text_bbox)
                            || text_bbox.contains_rect(&line_bbox)
                    } else {
                        false
                    }
                });
                if !overlaps {
                    final_tables.push(text_table);
                }
            }
        }
    }
    final_tables
}

/// The vertical span, in points, within which a line cluster may replace header-only `tables`:
/// the extent of the column rules under them, widened by `MIN_OPEN_COLUMN_WIDTH` for a body rule
/// drawn just past where the column rules stop. `None` when no column rule runs under a table.
fn header_only_body_bounds(tables: &[Table], v_edges: &[Edge]) -> Option<(f32, f32)> {
    let mut extents: Vec<(f32, f32)> = Vec::new();
    for bbox in tables.iter().filter_map(|table| table.bbox) {
        let (left, right) = (bbox.x - SNAP_TOL, bbox.x + bbox.width + SNAP_TOL);
        let columns: Vec<&Edge> = v_edges.iter().filter(|v| v.coord >= left && v.coord <= right).collect();
        let mut span: Option<(f32, f32)> = None;
        for v in &columns {
            if v.start < bbox.y + bbox.height && v.end > bbox.y {
                let (low, high) = span.unwrap_or((v.start, v.end));
                span = Some((low.min(v.start), high.max(v.end)));
            }
        }
        // A column rule drawn in several segments continues the span where each segment abuts it.
        while let Some((low, high)) = span {
            let grown = columns
                .iter()
                .filter(|v| v.start <= high + SNAP_TOL && v.end >= low - SNAP_TOL)
                .fold((low, high), |(low, high), v| (low.min(v.start), high.max(v.end)));
            if grown == (low, high) {
                break;
            }
            span = Some(grown);
        }
        if let Some((low, high)) = span {
            extents.push((low, high));
        }
    }
    extents
        .into_iter()
        .fold(None, |bounds, (low, high)| match bounds {
            Some((bottom, top)) => Some((f32::min(bottom, low), f32::max(top, high))),
            None => Some((low, high)),
        })
        .map(|(low, high)| (low - MIN_OPEN_COLUMN_WIDTH, high + MIN_OPEN_COLUMN_WIDTH))
}

/// A declared merge owns its anchor and covered slots, never another independent anchor.
/// Keep source indices in footprint order and consume a repeated source identity once. ~keep
fn merged_grid_span_indices<'a>(
    grid: &'a GridStructure,
    merges: &[Vec<CellMergeInfo>],
    row: usize,
    column: usize,
) -> std::borrow::Cow<'a, [usize]> {
    let merge = &merges[row][column];
    // Missing separators cannot let an empty inferred row anchor claim a later source
    // occurrence; that can move a diagram label into an unrelated header (#2520). ~keep
    if merge.rowspan > 1 && grid.cells[row][column].is_empty() {
        return std::borrow::Cow::Borrowed(&grid.cells[row][column]);
    }
    if merge.rowspan <= 1 && merge.colspan <= 1 {
        return std::borrow::Cow::Borrowed(&grid.cells[row][column]);
    }
    let mut seen = std::collections::HashSet::new();
    let mut indices = Vec::new();
    for (r, cells) in grid
        .cells
        .iter()
        .enumerate()
        .skip(row)
        .take(merge.rowspan.max(1) as usize)
    {
        for (c, source) in cells
            .iter()
            .enumerate()
            .skip(column)
            .take(merge.colspan.max(1) as usize)
        {
            if (r, c) != (row, column)
                && !merges
                    .get(r)
                    .and_then(|row| row.get(c))
                    .is_some_and(|cell| cell.covered)
            {
                continue;
            }
            indices.extend(source.iter().copied().filter(|index| seen.insert(*index)));
        }
    }
    std::borrow::Cow::Owned(indices)
}

fn grid_to_table(
    grid: &GridStructure,
    spans: &[TextSpan],
    visual_merge_info: Option<Vec<Vec<CellMergeInfo>>>,
) -> Table {
    let num_rows = grid.cells.len();
    let num_cols = grid.columns.len();
    let merge_info = visual_merge_info.unwrap_or_else(|| detect_merged_cells(grid, spans));
    let header_row_idx = detect_header_row(grid, spans);
    let mut table_rows = Vec::new();
    for (row_idx, row) in grid.cells.iter().enumerate() {
        let is_header = header_row_idx == Some(row_idx);
        let mut table_row = TableRow::new(is_header);
        for (col_idx, _) in row.iter().enumerate() {
            let mi = &merge_info[row_idx][col_idx];
            if mi.covered {
                continue;
            }
            let source = merged_grid_span_indices(grid, &merge_info, row_idx, col_idx);
            let cell_span_indices = source.as_ref();
            let cell_text = extract_cell_text(cell_span_indices, spans);
            let mut cell_bbox = None;
            if !cell_span_indices.is_empty() {
                let mut b = spans[cell_span_indices[0]].bbox;
                for &idx in &cell_span_indices[1..] {
                    b = b.union(&spans[idx].bbox);
                }
                cell_bbox = Some(b);
            }
            let mcids = cell_span_indices
                .iter()
                .filter_map(|&idx| spans.get(idx).and_then(|s| s.mcid))
                .collect::<Vec<_>>();
            let cell_spans = cell_span_indices
                .iter()
                .filter_map(|&idx| spans.get(idx).cloned())
                .collect::<Vec<_>>();

            table_row.cells.push(TableCell {
                text: cell_text,
                spans: cell_spans,
                colspan: mi.colspan.min((num_cols - col_idx) as u32),
                rowspan: mi.rowspan.min((num_rows - row_idx) as u32),
                mcids,
                bbox: cell_bbox,
                is_header,
            });
        }
        table_rows.push(table_row);
    }
    let all_span_indices: Vec<usize> = grid
        .cells
        .iter()
        .flat_map(|row| row.iter().flat_map(|cell| cell.iter().copied()))
        .collect();
    let mut bbox = None;
    if !all_span_indices.is_empty() {
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for &idx in &all_span_indices {
            if let Some(s) = spans.get(idx) {
                min_x = min_x.min(s.bbox.x);
                min_y = min_y.min(s.bbox.y);
                max_x = max_x.max(s.bbox.x + s.bbox.width);
                max_y = max_y.max(s.bbox.y + s.bbox.height);
            }
        }
        bbox = Some(crate::geometry::Rect::new(min_x, min_y, max_x - min_x, max_y - min_y));
    }
    Table {
        rows: table_rows,
        has_header: header_row_idx.is_some(),
        col_count: num_cols,
        bbox,
        closed_box: false,
    }
}

/// A run drawn at 180 degrees reads toward decreasing page x. A page `/Rotate` already folded
/// into the span boxes means the box frame is the displayed one, where such a run reads upright. ~keep
fn line_is_upside_down(line: &[(&TextSpan, String)]) -> bool {
    line.iter()
        .all(|(span, _)| span.page_rotation_applied == 0 && span.rotation_degrees.abs() > 135.0)
}

fn line_is_rtl_dominant(line: &[(&TextSpan, String)]) -> bool {
    let (mut rtl, mut ltr) = (0usize, 0usize);
    for c in line
        .iter()
        .flat_map(|(_, text)| text.chars())
        .filter(|c| c.is_alphabetic())
    {
        if crate::text::is_rtl_text(c as u32) {
            rtl += 1;
        } else {
            ltr += 1;
        }
    }
    rtl > ltr
}

/// Whether text drawn at this angle runs up or down the page.
pub(crate) fn is_quarter_turned(rotation_degrees: f32) -> bool {
    let angle = rotation_degrees.rem_euclid(360.0);
    (angle - 90.0).abs() < 0.5 || (angle - 270.0).abs() < 0.5
}

/// A turned run placed in its own reading frame: `x` along its baseline, `y` up its lines.
fn in_reading_frame(span: &TextSpan) -> TextSpan {
    let (sin, cos) = span.rotation_degrees.to_radians().sin_cos();
    let mut upright = span.clone();
    upright.bbox.x = span.bbox.x * cos + span.bbox.y * sin;
    upright.bbox.y = span.bbox.y * cos - span.bbox.x * sin;
    upright.rotation_degrees = 0.0;
    // Glyph positions are page x values, which the frame no longer uses. ~keep
    upright.char_x_offsets.clear();
    upright
}

fn extract_cell_text(cell_span_indices: &[usize], spans: &[TextSpan]) -> String {
    if cell_span_indices.is_empty() {
        return String::new();
    }
    let cell: Vec<&TextSpan> = cell_span_indices.iter().filter_map(|&idx| spans.get(idx)).collect();
    if let Some(first) = cell.first()
        && is_quarter_turned(first.rotation_degrees)
        && cell
            .iter()
            .all(|span| span.page_rotation_applied == 0 && span.rotation_degrees == first.rotation_degrees)
    {
        let upright: Vec<TextSpan> = cell.iter().map(|span| in_reading_frame(span)).collect();
        let indices: Vec<usize> = (0..upright.len()).collect();
        return extract_cell_text(&indices, &upright);
    }
    // Keep the span reference (not just text) so we can decide spacing based
    // on the geometric gap and CJK/fullwidth-operator boundary state, exactly
    // like the inline-flow path does in pipeline/converters/mod.rs.  Without
    // this, the previous `line.join(" ")` was unconditionally inserting a
    // space between every adjacent span on the same row, splitting compound
    // tokens like `40000≤Q＜55000` into `40000≤Q ＜55000` and dropping word-F1
    // for table-heavy CJK documents. ~keep
    let mut span_entries: Vec<(f32, &TextSpan, String)> = cell_span_indices
        .iter()
        .filter_map(|&idx| spans.get(idx).map(|s| (s.bbox.center().y, s, span_text_for_cell(s))))
        .collect();
    if span_entries.is_empty() {
        return String::new();
    }
    if span_entries.len() == 1 {
        // Trim the same source-space prefix the multi-span path trims (GH#1948):
        // a single-word cell has no preceding word, so any leading space is an
        // edge artifact, not a word separator.
        return span_entries.remove(0).2.trim().to_string();
    }
    span_entries.sort_by(|a, b| crate::utils::safe_float_cmp(b.0, a.0));

    // Group into rows by y proximity, then within a row decide separator per
    // pair of spans using the same gap/CJK rules as inline text assembly. ~keep
    let mut lines: Vec<Vec<(&TextSpan, String)>> = Vec::new();
    let mut current_line: Vec<(&TextSpan, String)> = vec![(span_entries[0].1, span_entries[0].2.clone())];
    let mut current_y = span_entries[0].0;
    for (y, span, text) in &span_entries[1..] {
        if (current_y - y).abs() <= 2.0 {
            current_line.push((span, text.clone()));
        } else {
            lines.push(current_line);
            current_line = vec![(span, text.clone())];
            current_y = *y;
        }
    }
    lines.push(current_line);

    // Lines are grouped on the centre-y above; reading order within one is by x,
    // because a centre moves with font size and a raised marker in a smaller
    // font would otherwise sort ahead of the text it follows. A right-to-left
    // line keeps the span order it arrived in, which is logical, not by x. ~keep
    for line in &mut lines {
        if line_is_rtl_dominant(line) {
            continue;
        }
        if line_is_upside_down(line) {
            line.sort_by(|a, b| crate::utils::safe_float_cmp(b.0.bbox.x, a.0.bbox.x));
        } else {
            line.sort_by(|a, b| crate::utils::safe_float_cmp(a.0.bbox.x, b.0.bbox.x));
        }
    }

    lines
        .iter()
        .map(|line| {
            let mut out = String::new();
            let upside_down = !line_is_rtl_dominant(line) && line_is_upside_down(line);
            for (i, (span, text)) in line.iter().enumerate() {
                if i > 0 {
                    let (prev_span, _) = line[i - 1];
                    let separator = if upside_down {
                        cell_span_separator_for_gap(prev_span, span, prev_span.bbox.x - (span.bbox.x + span.bbox.width))
                    } else {
                        cell_span_separator(prev_span, span)
                    };
                    out.push_str(separator);
                }
                out.push_str(text);
            }
            // A word can carry a leading space from `extract_table_word_spans`,
            // which re-emits the source space between two words whose boxes abut
            // (GH#1948). When such a word opens a cell or a wrapped line, that
            // space is at an edge, not between two words; drop it here. Cell text
            // never has meaningful leading/trailing whitespace. ~keep
            out.trim().to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Decide what (if any) separator to put between two spans within the same
/// table cell row.  Mirrors the inline-flow has_horizontal_gap logic from
/// pipeline/converters/mod.rs: insert a space only when there is a real
/// horizontal gap that exceeds the inter-glyph kerning floor AND the
/// boundary is not a CJK ↔ CJK / CJK ↔ fullwidth-operator pair.
fn cell_span_separator(prev: &TextSpan, current: &TextSpan) -> &'static str {
    if prev.text.ends_with(' ') || current.text.starts_with(' ') {
        return "";
    }

    // Locale-independent numeric punctuation stays attached when the PDF
    // splits a number immediately before its decimal/grouping separator. The
    // digit-only suffix avoids swallowing sentence punctuation. ~keep
    let prev_ends_in_digit = prev.text.trim_end().chars().next_back().is_some_and(|c| c.is_numeric());
    let mut current_chars = current.text.trim_start().chars();
    let starts_numeric_group = matches!(current_chars.next(), Some('.' | ',' | '\u{066B}' | '\u{066C}'))
        && current_chars.clone().next().is_some()
        && current_chars.all(|c| c.is_numeric());
    if prev_ends_in_digit && starts_numeric_group {
        return "";
    }

    let gap = current.bbox.x - (prev.bbox.x + prev.bbox.width);
    cell_span_separator_for_gap(prev, current, gap)
}

fn cell_span_separator_for_gap(prev: &TextSpan, current: &TextSpan, gap: f32) -> &'static str {
    let font_size = prev.font_size.max(current.font_size).max(1.0);

    let space_threshold = font_size * 0.15;
    if gap <= space_threshold {
        return "";
    }
    // No upper bound: a very large gap (≥ 5 em) used to be treated as a
    // column boundary and yield no separator, but the caller concatenates
    // span text when this returns "" — so tokens like `3.80%` and `4.41%`
    // were rendered as `3.80%4.41%` on wide rate tables.  Mirroring the
    // inline-flow rule (`pipeline::converters::has_horizontal_gap`), any
    // gap above the inter-glyph threshold now gets at least a single
    // space. ~keep

    if prev
        .text
        .chars()
        .next_back()
        .zip(current.text.chars().next())
        .is_some_and(|(left, right)| suppress_table_cell_space(left, right))
    {
        return "";
    }

    " "
}

/// Consolidate vertically-adjacent tables that share an identical column
/// structure into a single multi-row table.
///
/// Root cause: when a logical multi-row table is drawn
/// with a horizontal ruling line between every pair of rows (rather than
/// only at the top and bottom), the line-based detector emits one Table
/// per row strip. Each fragment is a 1- or 2-row table that fails
/// `is_real_grid()` (which requires ≥2 rows) and gets dropped, after
/// which the cells fall through to the paragraph flow with column-based
/// reading order — producing orphan `<p>40000≤Q</p>` / `<p>＜55000</p>`
/// pairs instead of `<table><td>40000≤Q＜55000</td></tr></table>`.
///
/// Two fragments are merge-candidates when:
///   * both have a `bbox`
///   * X start matches within `X_TOLERANCE`
///   * width matches within `X_TOLERANCE`
///   * column counts are equal
///   * the lower fragment's top edge (`bbox.y + bbox.height`) is within
///     `Y_TOLERANCE` of the upper fragment's bottom edge (`bbox.y`)
///
/// Sort tables top-down (PDF y-up: largest top-Y first) and merge runs
/// of consecutive fragments that satisfy the criteria. The merged table
/// preserves the union of all rows and a bbox spanning both fragments.
pub fn consolidate_adjacent_table_fragments(tables: Vec<Table>) -> Vec<Table> {
    consolidate_adjacent_table_fragments_with_tol(tables, 2.0, 3.0)
}

/// Median per-row height across table fragments, estimated as each
/// fragment's bbox height divided by its row count. Used to scale the
/// vertical merge tolerance for rule-split bands. Returns 0.0 when no
/// fragment carries usable geometry.
fn median_fragment_row_height(tables: &[Table]) -> f32 {
    let mut heights: Vec<f32> = tables
        .iter()
        .filter_map(|t| {
            let b = t.bbox?;
            let n = t.rows.len();
            if n == 0 || b.height <= 0.0 {
                None
            } else {
                Some(b.height / n as f32)
            }
        })
        .collect();
    if heights.is_empty() {
        return 0.0;
    }
    heights.sort_by(|a, b| crate::utils::safe_float_cmp(*a, *b));
    heights[heights.len() / 2]
}

/// Like [`consolidate_adjacent_table_fragments`] but with a caller-chosen
/// vertical merge tolerance. The default 3.0 pt tolerance assumes fragments
/// abut (a ruling line between every row leaves ~0 gap). The H-rule-bounded
/// detector, however, emits one fragment per rule-delimited band, so two
/// bands of the SAME logical table are separated by a full inter-row pitch
/// (rule stroke + leading) — often ~10-15 pt. A larger `y_tol` lets those
/// bands rejoin. Safety rests on the unchanged column gating in
/// `can_merge_tables` (equal col_count + X-start ≤ x_tol + width ≤ x_tol):
/// two genuinely distinct tables sharing all three within one row-height are
/// vanishingly rare, whereas bands of one ruled table match them exactly.
pub fn consolidate_adjacent_table_fragments_with_tol(
    tables: Vec<Table>,
    x_tolerance: f32,
    y_tolerance: f32,
) -> Vec<Table> {
    if tables.len() < 2 {
        return tables;
    }

    // Sort by top-Y descending (top of page first in PDF y-up coordinates). ~keep
    let mut sorted = tables;
    sorted.sort_by(|a, b| {
        let a_top = a.bbox.map(|b| b.y + b.height).unwrap_or(f32::NEG_INFINITY);
        let b_top = b.bbox.map(|b| b.y + b.height).unwrap_or(f32::NEG_INFINITY);
        crate::utils::safe_float_cmp(b_top, a_top)
    });

    let mut consolidated: Vec<Table> = Vec::with_capacity(sorted.len());
    for table in sorted {
        let merge_into_last = consolidated
            .last()
            .map(|last| can_merge_tables(last, &table, x_tolerance, y_tolerance))
            .unwrap_or(false);
        if merge_into_last {
            // Safety: merge_into_last is only true when consolidated.last()
            // returned Some, so last_mut() must also return Some. ~keep
            if let Some(last) = consolidated.last_mut() {
                merge_table_into(last, table);
            }
        } else {
            consolidated.push(table);
        }
    }
    consolidated
}

fn can_merge_tables(upper: &Table, lower: &Table, x_tol: f32, y_tol: f32) -> bool {
    let (Some(u_bbox), Some(l_bbox)) = (upper.bbox, lower.bbox) else {
        return false;
    };
    if upper.col_count != lower.col_count || upper.col_count == 0 {
        return false;
    }
    if (u_bbox.x - l_bbox.x).abs() > x_tol {
        return false;
    }
    if (u_bbox.width - l_bbox.width).abs() > x_tol {
        return false;
    }
    // upper sits ABOVE lower in PDF y-up: upper.bbox.y is the BOTTOM of
    // upper, lower.bbox.y + lower.bbox.height is the TOP of lower.
    // For them to be vertically adjacent, the upper.bottom must be close
    // to the lower.top.  We allow a small NEGATIVE gap (overlap) up to
    // half the smaller table's height — the line-based detector
    // occasionally produces bboxes that overhang the adjacent table by a
    // few points when ruling-rule strokes have non-zero thickness or
    // include the line's drawn extent above/below the baseline.  Real
    // distinct tables almost always have a meaningful positive gap. ~keep
    let upper_bottom = u_bbox.y;
    let lower_top = l_bbox.y + l_bbox.height;
    let gap = upper_bottom - lower_top;
    if gap > y_tol {
        return false;
    }
    let min_height = u_bbox.height.min(l_bbox.height);
    (-gap).partial_cmp(&(min_height * 0.5)) != Some(std::cmp::Ordering::Greater)
}

fn merge_table_into(upper: &mut Table, lower: Table) {
    if let (Some(ub), Some(lb)) = (upper.bbox, lower.bbox) {
        let new_y = ub.y.min(lb.y);
        let new_top = (ub.y + ub.height).max(lb.y + lb.height);
        let new_x = ub.x.min(lb.x);
        let new_right = (ub.x + ub.width).max(lb.x + lb.width);
        upper.bbox = Some(crate::geometry::Rect {
            x: new_x,
            y: new_y,
            width: new_right - new_x,
            height: new_top - new_y,
        });
    }
    upper.rows.extend(lower.rows);
}

fn detect_merged_cells(grid: &GridStructure, spans: &[TextSpan]) -> Vec<Vec<CellMergeInfo>> {
    let num_rows = grid.cells.len();
    let num_cols = grid.columns.len();
    let mut merge_info: Vec<Vec<CellMergeInfo>> = (0..num_rows)
        .map(|_| {
            (0..num_cols)
                .map(|_| CellMergeInfo {
                    colspan: 1,
                    rowspan: 1,
                    covered: false,
                })
                .collect()
        })
        .collect();
    for row_idx in 0..num_rows {
        for col_idx in 0..num_cols {
            if grid.cells[row_idx][col_idx].is_empty() {
                continue;
            }
            let cell_right = grid.cells[row_idx][col_idx]
                .iter()
                .filter_map(|&idx| spans.get(idx).map(|s| s.bbox.right()))
                .fold(f32::NEG_INFINITY, f32::max);
            if cell_right == f32::NEG_INFINITY {
                continue;
            }
            let mut extra_cols = 0u32;
            for next_col in (col_idx + 1)..num_cols {
                if !grid.cells[row_idx][next_col].is_empty() {
                    break;
                }
                if cell_right > grid.columns[next_col].x_center {
                    extra_cols += 1;
                } else {
                    break;
                }
            }
            if extra_cols > 0 {
                merge_info[row_idx][col_idx].colspan = 1 + extra_cols;
                for c in 1..=(extra_cols as usize) {
                    merge_info[row_idx][col_idx + c].covered = true;
                }
            }
        }
    }
    for col_idx in 0..num_cols {
        for row_idx in 0..num_rows {
            if grid.cells[row_idx][col_idx].is_empty() || merge_info[row_idx][col_idx].covered {
                continue;
            }
            let cell_bottom = grid.cells[row_idx][col_idx]
                .iter()
                .filter_map(|&idx| spans.get(idx).map(|s| s.bbox.bottom()))
                .fold(f32::INFINITY, f32::min);
            if cell_bottom == f32::INFINITY {
                continue;
            }
            let mut extra_rows = 0u32;
            for next_row in (row_idx + 1)..num_rows {
                if !grid.cells[next_row][col_idx].is_empty() {
                    break;
                }
                if cell_bottom < grid.rows[next_row].y_center {
                    extra_rows += 1;
                } else {
                    break;
                }
            }
            if extra_rows > 0 {
                merge_info[row_idx][col_idx].rowspan = 1 + extra_rows;
                for r in 1..=(extra_rows as usize) {
                    merge_info[row_idx + r][col_idx].covered = true;
                }
            }
        }
    }
    merge_info
}

fn detect_header_row(grid: &GridStructure, spans: &[TextSpan]) -> Option<usize> {
    if grid.cells.len() < 2 {
        return None;
    }
    let first_row_spans: Vec<&TextSpan> = grid.cells[0]
        .iter()
        .flat_map(|cell| cell.iter().filter_map(|&idx| spans.get(idx)))
        .collect();
    if first_row_spans.is_empty() {
        return None;
    }
    let data_row_spans: Vec<&TextSpan> = grid.cells[1..]
        .iter()
        .flat_map(|row| {
            row.iter()
                .flat_map(|cell| cell.iter().filter_map(|&idx| spans.get(idx)))
        })
        .collect();
    if data_row_spans.is_empty() {
        return None;
    }
    let first_row_bold_ratio =
        first_row_spans.iter().filter(|s| s.font_weight.is_bold()).count() as f32 / first_row_spans.len() as f32;
    let data_bold_ratio =
        data_row_spans.iter().filter(|s| s.font_weight.is_bold()).count() as f32 / data_row_spans.len() as f32;
    if first_row_bold_ratio > 0.5 && data_bold_ratio < 0.3 {
        return Some(0);
    }
    let first_row_avg_size: f32 =
        first_row_spans.iter().map(|s| s.font_size).sum::<f32>() / first_row_spans.len() as f32;
    let data_avg_size: f32 = data_row_spans.iter().map(|s| s.font_size).sum::<f32>() / data_row_spans.len() as f32;
    if first_row_avg_size > data_avg_size + 1.5 {
        return Some(0);
    }
    None
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "spatial_table_detector/header_source_diagnostic.rs"]
pub(crate) mod header_source_diagnostic;

#[cfg(test)]
#[path = "spatial_table_detector/section_conservation_tests.rs"]
mod section_conservation_tests;

#[cfg(test)]
#[path = "spatial_table_detector/merged_span_source_tests.rs"]
mod merged_span_source_tests;

#[cfg(test)]
#[path = "spatial_table_detector/value_gutters_tests.rs"]
mod value_gutters_tests;

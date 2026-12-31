//! Table reconstruction from PDF segments (no OCR dependency).
//!
//! This module provides table reconstruction utilities that work with any
//! source of word-level text data (PDF native text, OCR output, etc.).
//! It re-exports core types from `table_core` and adds PDF-specific
//! conversion helpers.

pub(crate) use crate::table_core::{HocrWord, reconstruct_table, table_to_markdown};

const DENSE_NUMERIC_MIN_DATA_ROWS: usize = 6;
const DENSE_NUMERIC_MIN_COLUMNS: usize = 6;
const DENSE_NUMERIC_MIN_CELL_PERCENT: usize = 75;
const RECURRING_NUMERIC_MIN_TRACKS: usize = 3;
const RECURRING_NUMERIC_MIN_TRACK_ROWS: usize = 6;
const RECURRING_NUMERIC_MIN_COINCIDENT_PERCENT: usize = 30;
/// Minimum non-empty data cells for the short-numeric-table exemption. Below
/// this there is too little evidence to call a grid a genuine table.
const SHORT_NUMERIC_MIN_DATA_CELLS: usize = 4;
/// Data-cell numeric fraction at or above which a short, wide single-word grid
/// is a genuine numeric table (invoice line items, small metric tables) rather
/// than shredded multi-column prose. Prose columns are alphabetic, so this bar
/// is unreachable for the misparses the ≥5-column guard targets — it recovers
/// the short borderless tables the corrected preprocessing loses (#1316)
/// without reopening the #36 fabrication hole.
const SHORT_NUMERIC_MIN_CELL_PERCENT: usize = 60;
const SHORT_NUMERIC_MIN_ROW_OCCUPANCY_PERCENT: usize = 85;
/// Short, wide grids have too few rows to establish stable column structure,
/// so require slightly denser evidence than the general table validator.
const SHORT_WIDE_MAX_DATA_ROWS: usize = 2;
const SHORT_WIDE_MIN_COLUMNS: usize = 6;
const SHORT_WIDE_MAX_EMPTY_CELL_PERCENT: usize = 35;
const LARGE_TABLE_MIN_COLUMNS: usize = 6;
const DEFAULT_MIN_DATA_ROW_DIGIT_CELLS: usize = 3;
const MAX_MERGED_HEADER_ROWS: usize = 2;
/// Most label rows a record table's header may hold: the Federal Register sets `CMIT ID`,
/// `Measure steward`, `Measure name`, ... over three or four lines.
const MAX_RECORD_TABLE_HEADER_ROWS: usize = 4;
/// Most rows of a multi-line column-header block whose labels stack over several columns, as on a
/// rotated table page (`Site number` / `Latitude (decimal degrees)` span several lines).
const MAX_LABEL_HEADER_ROWS: usize = 5;
const REPEATED_DATA_ROW_COUNT: usize = 3;
const ROW_SHAPE_MIN_OVERLAP_PERCENT: usize = 80;
const DENSE_SCALAR_MIN_DATA_ROWS: usize = 20;
const DENSE_SCALAR_MIN_COLUMNS: usize = 6;
const DENSE_SCALAR_MIN_FILLED_PERCENT: usize = 75;
const DENSE_SCALAR_MIN_COMPACT_PERCENT: usize = 90;
const DENSE_SCALAR_MIN_DIGIT_PERCENT: usize = 25;
const DENSE_SCALAR_MAX_CELL_CHARS: usize = 24;
const SPURIOUS_COLUMN_MIN_DATA_ROWS: usize = 20;
const SPURIOUS_COLUMN_MIN_COLUMNS: usize = 6;
const SPURIOUS_COLUMN_MIN_RETAINED_DENSITY_PERCENT: usize = 75;
const FOOTER_MIN_ALPHA_PERCENT: usize = 70;
/// Minimum percentage of a data column's non-ambiguous cells that must parse as a bare
/// numeric literal (after dash-glyph normalisation) for the column to receive
/// `normalize_data_cell`'s dash/exponent rewriting (xberg-io/xberg#1582).
const NUMERIC_COLUMN_MIN_NUMERIC_PERCENT: usize = 60;

use super::hierarchy::{SegmentData, has_oblique_overlay};
use super::structure::lines::{leading_opener_touches, segments_are_touching, trailing_marker_touches};

/// Confidence given to a word read from the text layer. Native text carries no recognition score.
const NATIVE_WORD_CONFIDENCE: f64 = 95.0;

/// Largest coordinate or extent a word made from a segment takes. It is far beyond any page, and
/// low enough that adding two of them cannot overflow a `u32`. ~keep
const MAX_WORD_COORD: u32 = u32::MAX / 4;

/// Round a page measurement to a word coordinate within `0..=MAX_WORD_COORD`.
pub(super) fn word_coord(value: f32) -> u32 {
    (value.round().max(0.0) as u32).min(MAX_WORD_COORD)
}

/// Convert a PDF `SegmentData` to an `HocrWord` for table reconstruction, adding
/// `advance_offset`/`top_offset` to the segment's upright-frame position before
/// clamping to the unsigned `HocrWord` fields.
///
/// `SegmentData` uses PDF coordinates (y=0 at bottom, increases upward).
/// `HocrWord` uses image coordinates (y=0 at top, increases downward).
///
/// For a segment drawn on a rotated text matrix (GH#1358: a sideways table),
/// `seg.x`/`seg.y` are the run's *page-space* origin, but the run's own row
/// axis and column axis are rotated relative to the page — using raw
/// page-space x/y here would group a rotated table's cells into rows and
/// columns along the wrong axes. [`SegmentData::upright_origin`] rotates the
/// origin back into the segment's own reading frame (identity for the
/// unrotated case, matching the plain x/y this replaced) so the row/column
/// clustering downstream in `native::table::cluster_words_into_vertical_regions_with_rules`
/// operates on the table's actual advance/cross axes instead of the page's.
///
/// Standalone calls (no sibling segments) always pass `(0.0, 0.0)` offsets: a
/// single segment can never be lifted relative to a run it isn't part of.
/// Only [`segments_to_words`] computes a real offset, from the whole page.
///
/// GH#1358: a rotated run's advance/cross can be negative for every word on
/// the page (e.g. `-90` gives `advance == -y`; `180` gives `advance == -x` and
/// `cross == -y`), and a per-word `.max(0.0)` clamp saturates every one of
/// them onto the same `0`, collapsing a table's columns and/or rows and
/// making it single-column/single-row — which downstream clustering then
/// rejects outright. `rotation_lifts_for_page` computes, once per rotation
/// group sharing a page, the amount needed to lift that group's *minimum*
/// advance/top to zero; adding it here before the per-word clamp preserves
/// the run's relative geometry instead of destroying it. Unrotated content
/// and any rotation whose minimum is already non-negative gets `(0.0, 0.0)`
/// here, leaving this identical to the unlifted computation.
fn segment_to_hocr_word_lifted(seg: &SegmentData, page_height: f32, advance_offset: f32, top_offset: f32) -> HocrWord {
    let (advance, cross) = seg.upright_origin();
    let top_image = word_coord(page_height - (cross + seg.height) + top_offset);
    HocrWord {
        text: seg.text.clone(),
        left: word_coord(advance + advance_offset),
        top: top_image,
        width: word_coord(seg.width),
        height: word_coord(seg.height),
        confidence: NATIVE_WORD_CONFIDENCE,
    }
}

/// Split a `SegmentData` into word-level `HocrWord`s for table reconstruction.
///
/// Pdfium segments can contain multiple whitespace-separated words (merged by
/// shared baseline + font). For table cell matching, each word needs its own
/// bounding box so it can be assigned to the correct column/cell.
///
/// Single-word segments use `segment_to_hocr_word_lifted` directly (fast path).
/// Multi-word segments get proportional bbox estimation per word based on
/// byte offset within the segment text.
///
/// See [`segment_to_hocr_word_lifted`] for why a standalone call always lifts by
/// `(0.0, 0.0)`.
pub(crate) fn split_segment_to_words(seg: &SegmentData, page_height: f32) -> Vec<HocrWord> {
    split_segment_to_words_lifted(seg, page_height, 0.0, 0.0)
}

/// Like [`split_segment_to_words`], with the same `advance_offset`/
/// `top_offset` lift documented on [`segment_to_hocr_word_lifted`].
fn split_segment_to_words_lifted(
    seg: &SegmentData,
    page_height: f32,
    advance_offset: f32,
    top_offset: f32,
) -> Vec<HocrWord> {
    let trimmed = seg.text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    if !trimmed.contains(char::is_whitespace) {
        return vec![segment_to_hocr_word_lifted(
            seg,
            page_height,
            advance_offset,
            top_offset,
        )];
    }

    let text = &seg.text;
    let total_bytes = crate::rendering::table_scripts::script_free_byte_len(text) as f32;
    if total_bytes <= 0.0 {
        return Vec::new();
    }

    // See `segment_to_hocr_word_lifted` for why the segment's own upright frame
    // (rather than raw page-space x/y) is used here: `advance` is the
    // position along the run's reading axis, which per-word interpolation
    // below advances along via `frac_start * seg.width` — consistent
    // whether or not the run is rotated.
    let (advance, cross) = seg.upright_origin();
    let top_image = word_coord(page_height - (cross + seg.height) + top_offset);
    let seg_height = word_coord(seg.height);

    let mut search_start = 0;
    let spans: Vec<(&str, usize)> = text
        .split_whitespace()
        .filter_map(|word| {
            let offset = text[search_start..].find(word).map(|pos| search_start + pos)?;
            search_start = offset + word.len();
            Some((word, offset))
        })
        .collect();
    if let Some(fields) = fixed_width_fortran_fields(&seg.text, seg.is_monospace) {
        let (advance, cross) = seg.upright_origin();
        let top_image = word_coord(page_height - (cross + seg.height) + top_offset);
        let seg_height = word_coord(seg.height);
        return fields
            .into_iter()
            .map(|(start, end, text)| {
                let frac_start = start as f32 / total_bytes;
                let frac_width = (end - start) as f32 / total_bytes;
                HocrWord {
                    text,
                    left: word_coord(advance + advance_offset + frac_start * seg.width),
                    top: top_image,
                    width: word_coord((frac_width * seg.width).max(1.0)),
                    height: seg_height,
                    confidence: NATIVE_WORD_CONFIDENCE,
                }
            })
            .collect();
    }

    let mut words = Vec::with_capacity(spans.len());
    for (index, &(word, offset)) in spans.iter().enumerate() {
        let visible_offset = crate::rendering::table_scripts::script_free_byte_len(&text[..offset]);
        let visible_width = crate::rendering::table_scripts::script_free_byte_len(word);
        let frac_start = visible_offset as f32 / total_bytes;
        let frac_width = visible_width as f32 / total_bytes;
        let left = word_coord(advance + advance_offset + frac_start * seg.width);
        let mut width = word_coord((frac_width * seg.width).max(1.0));
        // A turned run's words are placed proportionally by byte count, where the whitespace
        // between them takes an average glyph's width. That overstates the real space so a
        // multi-word cell in a turned table can split into columns. Give each word but the
        // last half the following whitespace run, which stays inside its own segment.
        if !seg.is_unrotated()
            && let Some(&(_, next_offset)) = spans.get(index + 1)
        {
            let gap = next_offset.saturating_sub(offset + word.len()) as f32;
            width = (width + word_coord(gap * 0.5 * seg.width / total_bytes)).min(MAX_WORD_COORD);
        }
        words.push(HocrWord {
            text: word.to_string(),
            left,
            top: top_image,
            width,
            height: seg_height,
            confidence: NATIVE_WORD_CONFIDENCE,
        });
    }

    words
}

/// Split a monospaced fixed-width Fortran record into its 16-character fields, returning each
/// non-blank field's `(byte_start, byte_end, trimmed_text)`.
fn fixed_width_fortran_fields(text: &str, monospace: bool) -> Option<Vec<(usize, usize, String)>> {
    const FIELD_WIDTH: usize = 16;
    if !monospace || text.len() < FIELD_WIDTH || !text.is_ascii() {
        return None;
    }
    let mut fields = Vec::new();
    let mut non_empty = 0usize;
    let mut offset = 0usize;
    for chunk in text.as_bytes().chunks(FIELD_WIDTH) {
        let start = offset;
        let end = offset + chunk.len();
        offset = end;
        let field = std::str::from_utf8(chunk).ok()?.trim();
        if field.is_empty() {
            continue;
        }
        if !looks_like_fortran_number(field) {
            return None;
        }
        non_empty += 1;
        fields.push((start, end, field.to_string()));
    }
    (non_empty >= 2).then_some(fields)
}

/// Whether `text` reads as one Fortran numeric literal (`-3.759114030D+04`, `1.0`, `.5E-2`).
pub(crate) fn looks_like_fortran_number(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    let mut index = usize::from(matches!(bytes[0], b'+' | b'-'));
    let mut digits = 0usize;
    while index < bytes.len() && (bytes[index].is_ascii_digit() || bytes[index] == b'.') {
        digits += usize::from(bytes[index].is_ascii_digit());
        index += 1;
    }
    if index < bytes.len() && matches!(bytes[index], b'D' | b'd' | b'E' | b'e') {
        index += 1;
        if index < bytes.len() && matches!(bytes[index], b'+' | b'-') {
            index += 1;
        }
        let exponent_start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        if index == exponent_start {
            return false;
        }
    }
    digits > 0 && index == bytes.len()
}

/// Per-rotation lift computed once for a page's segments (GH#1358).
///
/// Holds, for one `rotation_degrees` value, how far that group's advance and
/// top must be translated so its minimum lands at `0.0` — the "lift the whole
/// frame" fix: computing the minimum over the *run* first (rather than
/// clamping each word independently) preserves relative spacing between
/// words instead of collapsing every negative value onto the same floor.
struct RotationLift {
    rotation_degrees: f32,
    advance_offset: f32,
    top_offset: f32,
}

/// Computes [`RotationLift`]s for every distinct rotation present in
/// `segments`, restricted to rotated content.
///
/// Unrotated segments are deliberately excluded: their advance/cross already
/// equal ordinary page-space x/y, so lifting them would translate normal,
/// already-correct page content by a constant offset instead of fixing
/// anything. A rotation's lift is `0.0` on an axis whose minimum is already
/// non-negative, so a page whose rotated content never goes negative (the
/// `+90` case is non-negative on both axes for real page content) gets
/// `(0.0, 0.0)` here and this function is a no-op for it — unchanged
/// behavior from before this fix.
fn rotation_lifts_for_page(segments: &[SegmentData], page_height: f32) -> Vec<RotationLift> {
    let mut lifts: Vec<RotationLift> = Vec::new();
    let overlay = has_oblique_overlay(segments);
    for seg in segments {
        if seg.is_unrotated() || (overlay && seg.is_oblique()) {
            continue;
        }
        let (advance, cross) = seg.upright_origin();
        let top = page_height - (cross + seg.height);
        match lifts
            .iter_mut()
            .find(|lift| (lift.rotation_degrees - seg.rotation_degrees).abs() <= f32::EPSILON)
        {
            Some(lift) => {
                lift.advance_offset = lift.advance_offset.min(advance);
                lift.top_offset = lift.top_offset.min(top);
            }
            None => lifts.push(RotationLift {
                rotation_degrees: seg.rotation_degrees,
                advance_offset: advance,
                top_offset: top,
            }),
        }
    }
    for lift in &mut lifts {
        lift.advance_offset = (-lift.advance_offset).max(0.0);
        lift.top_offset = (-lift.top_offset).max(0.0);
    }
    lifts
}

fn lift_for_rotation(lifts: &[RotationLift], rotation_degrees: f32) -> (f32, f32) {
    lifts
        .iter()
        .find(|lift| (lift.rotation_degrees - rotation_degrees).abs() <= f32::EPSILON)
        .map(|lift| (lift.advance_offset, lift.top_offset))
        .unwrap_or((0.0, 0.0))
}

/// Whether any rotated group on this page needed [`rotation_lifts_for_page`]
/// to translate it into non-negative image space.
///
/// `HocrWord` carries no rotation field, so once words are built there is no
/// way to tell, from a table region alone, whether its geometry came from a
/// translated rotated frame. Callers that compute a page-space bounding box
/// from `HocrWord`s (`native::table::region_bounding_box`) must ask this
/// *before* that conversion and, if true, not trust that bounding box as
/// page-space: `region_bounding_box`'s inversion only cancels out to real
/// page coordinates for the unrotated identity mapping, so a lifted frame's
/// `left`/`top` fed through it back-projects to a rectangle in no page
/// coordinate system at all — which would then be compared against real
/// `SegmentData::x`/`y` by `filter_segments_by_table_bboxes` and could delete
/// unrelated prose it spuriously overlaps. See GH#1358.
pub(crate) fn page_has_lifted_rotation_frame(segments: &[SegmentData], page_height: f32) -> bool {
    rotation_lifts_for_page(segments, page_height)
        .iter()
        .any(|lift| lift.advance_offset > 0.0 || lift.top_offset > 0.0)
}

/// The page-space box of a table whose words come from turned text.
///
/// `frame` is the box as computed from the words, which lie in the turned run's lifted upright
/// frame rather than on the page. Returns `None` when unrotated words make up most of what `frame`
/// holds, or no single rotation does: the caller's own box then stands.
pub(crate) fn turned_table_page_box(
    segments: &[SegmentData],
    page_height: f32,
    frame: &crate::types::BoundingBox,
) -> Option<crate::types::BoundingBox> {
    let lifts = rotation_lifts_for_page(segments, page_height);
    let (image_top, image_bottom) = (f64::from(page_height) - frame.y1, f64::from(page_height) - frame.y0);
    let mut rotations = Vec::new();
    for segment in segments {
        // Text well off every quarter turn, a diagonal watermark, is no table's text: it has no
        // say in where the table lies. A skewed text layer stays within ten degrees. ~keep
        if (10.0..=80.0).contains(&segment.rotation_degrees.rem_euclid(90.0)) {
            continue;
        }
        let (advance_offset, top_offset) = lift_for_rotation(&lifts, segment.rotation_degrees);
        for word in split_segment_to_words_lifted(segment, page_height, advance_offset, top_offset) {
            let x = f64::from(word.left) + f64::from(word.width) / 2.0;
            let y = f64::from(word.top) + f64::from(word.height) / 2.0;
            if x >= frame.x0 && x <= frame.x1 && y >= image_top && y <= image_bottom {
                rotations.push(segment.rotation_degrees);
            }
        }
    }
    let degrees = crate::pdf::hierarchy::majority_rotation(rotations)?;
    let (advance_offset, top_offset) = lift_for_rotation(&lifts, degrees);
    let (advance_offset, top_offset) = (f64::from(advance_offset), f64::from(top_offset));
    let lifted = crate::types::BoundingBox {
        x0: frame.x0 - advance_offset,
        y0: frame.y0 + top_offset,
        x1: frame.x1 - advance_offset,
        y1: frame.y1 + top_offset,
    };
    Some(crate::pdf::hierarchy::turn_box(&lifted, degrees))
}

/// Convert a page's segments to word-level `HocrWord`s for table extraction.
///
/// Splits multi-word segments into individual words with proportional bounding
/// boxes, ensuring each word can be independently matched to table cells.
///
/// The oblique segments of a page whose other text outweighs them give no words (see
/// [`has_oblique_overlay`]).
///
/// GH#1358: before per-segment conversion, computes each rotation's page-wide
/// lift (see [`rotation_lifts_for_page`]) so a rotated table's columns/rows
/// survive into `HocrWord`'s unsigned fields instead of collapsing onto a
/// shared clamp floor.
pub(crate) fn segments_to_words(segments: &[SegmentData], page_height: f32) -> Vec<HocrWord> {
    project_segment_words(segments, page_height, None)
}

pub(crate) fn project_segment_words(
    segments: &[SegmentData],
    page_height: f32,
    sources: Option<&mut Vec<Option<usize>>>,
) -> Vec<HocrWord> {
    let lifts = rotation_lifts_for_page(segments, page_height);
    let overlay = has_oblique_overlay(segments);
    let per_segment_words: Vec<Vec<HocrWord>> = segments
        .iter()
        .map(|seg| {
            // An overlaid watermark is never a table cell. Its empty group keeps the
            // segment indices `sources` reports. ~keep
            if overlay && seg.is_oblique() {
                return Vec::new();
            }
            let (advance_offset, top_offset) = lift_for_rotation(&lifts, seg.rotation_degrees);
            split_segment_to_words_lifted(seg, page_height, advance_offset, top_offset)
        })
        .collect();
    merge_touching_segment_boundaries(segments, per_segment_words, sources)
}

/// Merges a touching word split across two adjacent segments (xberg-io/xberg#1566) into a
/// single `HocrWord` before table-cell assignment, so `assign_words_to_cells`'s
/// `cell_words.join(" ")` never re-inserts the space that `split_segment_to_words_lifted`
/// dropped by construction. `HocrWord` is `u32`-rounded and carries no font size or baseline,
/// so a sub-point gap like the reported case (0.069 pt) is not representable once words exist
/// — the check must run here, on `SegmentData`, one segment boundary at a time.
///
/// Only the last word of one segment's group and the first word of the next segment's group
/// can ever be a split-word boundary, since a single segment's own words were already produced
/// by whitespace-splitting its own text.
fn merge_touching_segment_boundaries(
    segments: &[SegmentData],
    mut per_segment_words: Vec<Vec<HocrWord>>,
    sources: Option<&mut Vec<Option<usize>>>,
) -> Vec<HocrWord> {
    const MAX_EXACT_SOURCE_WORDS: usize = 16_384;
    let mut unchanged = sources
        .as_ref()
        .filter(|_| per_segment_words.iter().map(Vec::len).sum::<usize>() <= MAX_EXACT_SOURCE_WORDS)
        .map(|_| vec![true; per_segment_words.len()]);
    for boundary in 0..per_segment_words.len().saturating_sub(1) {
        let is_touching = match (
            per_segment_words[boundary].last(),
            per_segment_words[boundary + 1].first(),
        ) {
            (Some(prev_word), Some(next_word)) => {
                let (prev_seg, next_seg) = (&segments[boundary], &segments[boundary + 1]);
                segments_are_touching(prev_seg, &prev_word.text, next_seg, &next_word.text)
                    || trailing_marker_touches(prev_seg, &prev_word.text, next_seg, &next_word.text)
                    || leading_opener_touches(prev_seg, &prev_word.text, next_seg, &next_word.text)
            }
            _ => false,
        };
        if !is_touching {
            continue;
        }
        let prev_word = per_segment_words[boundary].pop().expect("checked Some above");
        let next_word = per_segment_words[boundary + 1].remove(0);
        per_segment_words[boundary + 1].insert(0, merge_hocr_words(prev_word, next_word));
        if let Some(unchanged) = &mut unchanged {
            unchanged[boundary] = false;
            unchanged[boundary + 1] = false;
        }
    }
    if let (Some(sources), Some(unchanged)) = (sources, unchanged) {
        // The terminal word alone can witness its whole unchanged source span.
        for (index, words) in per_segment_words
            .iter()
            .enumerate()
            .filter(|(_, words)| !words.is_empty())
        {
            sources.extend(std::iter::repeat_n(None, words.len() - 1));
            sources.push(unchanged[index].then_some(index));
        }
    }
    per_segment_words.into_iter().flatten().collect()
}

/// Combines two `HocrWord`s that are one split word into a single word: text concatenated
/// with no separator, bounding box the union of both, confidence the lower of the two.
fn merge_hocr_words(prev: HocrWord, next: HocrWord) -> HocrWord {
    let left = prev.left.min(next.left);
    let top = prev.top.min(next.top);
    let right = prev.right().max(next.right());
    let bottom = prev.bottom().max(next.bottom());

    let mut text = prev.text;
    text.push_str(&next.text);

    HocrWord {
        text,
        left,
        top,
        width: right - left,
        height: bottom - top,
        confidence: prev.confidence.min(next.confidence),
    }
}

/// Column-wise merge of several table rows into a single logical row.
///
/// Each output column's text is the space-joined concatenation of that
/// column's non-empty cells across `rows`, in row order, truncated to
/// `column_count` columns. Used to collapse a fragment's word-wrapped header
/// sub-lines into one header row here, and reused by
/// [`super::structure::pipeline`]'s table-continuation stitching to collapse
/// a whole table fragment (whose rows are word-wrapped sub-lines of a single
/// logical row, once `native::table`'s row-gap clustering has split one
/// physical table into several fragments) into one row when the fragments are
/// stitched back together.
pub(crate) fn merge_rows_columnwise(rows: &[Vec<String>], column_count: usize) -> Vec<String> {
    let mut merged = vec![String::new(); column_count];
    for row in rows {
        for (idx, cell) in row.iter().enumerate().take(column_count) {
            let trimmed = cell.trim();
            if trimmed.is_empty() {
                continue;
            }
            if !merged[idx].is_empty() {
                merged[idx].push(' ');
            }
            merged[idx].push_str(trimmed);
        }
    }
    merged
}

/// Post-process a raw table grid to validate structure and clean up.
///
/// Returns `None` if the table fails structural validation.
///
/// When `layout_guided` is true, the layout model already confirmed this is
/// a table, so validation thresholds are relaxed:
/// - Minimum columns: 3 → 2
/// - Column sparsity: 75% → 95%
/// - Overall density: 40% → 15%
/// - Prose detection: reject if >70% cells >100 chars (vs >50% >60 chars)
/// - Prose detection: reject if avg cell >80 chars (vs >50 chars)
/// - Single-word cell: reject if >85% single-word (vs >70%)
/// - Content asymmetry: reject if one col >92% of text (vs >85%)
/// - Column-text-flow: applied equally (reject if >60% rows flow through)
pub(crate) fn post_process_table(
    table: Vec<Vec<String>>,
    layout_guided: bool,
    allow_single_column: bool,
) -> Option<Vec<Vec<String>>> {
    let min_columns = min_columns_for(layout_guided, allow_single_column);
    post_process_table_inner(table, min_columns, layout_guided, None, false).map(|(cells, _)| cells)
}

/// Like [`post_process_table`], but also keeps `column_positions` — the column
/// x-positions [`crate::table_core::reconstruct_table_with_columns`] returned alongside
/// the grid — in lockstep with any column this cleanup removes.
///
/// `merge_header_only_column` and `prune_spurious_interior_column` both drop a column
/// from the table (a header-only track with no supporting data, or a single stray
/// footer word). Without this, a caller that hands `column_positions` to a
/// column-index-keyed consumer *after* post-processing — e.g.
/// `is_well_formed_borderless_table`'s straddled-boundary check — keeps testing a
/// boundary for a column that no longer exists in the cleaned grid. That boundary
/// reads as clean whitespace (nothing was ever assigned to the column that got
/// dropped), which dilutes the straddle ratio and can let a borderless candidate pass
/// a gate it should have failed (xberg-io/xberg#863).
pub(crate) fn post_process_table_with_columns(
    table: Vec<Vec<String>>,
    layout_guided: bool,
    allow_single_column: bool,
    column_positions: &mut Vec<u32>,
) -> Option<Vec<Vec<String>>> {
    let min_columns = min_columns_for(layout_guided, allow_single_column);
    post_process_table_inner(table, min_columns, layout_guided, Some(column_positions), false).map(|(cells, _)| cells)
}

/// [`post_process_table_with_columns`], also reporting whether the grid opened with a detected
/// header row rather than a promoted data row.
pub(crate) fn post_process_table_with_columns_and_header(
    table: Vec<Vec<String>>,
    layout_guided: bool,
    allow_single_column: bool,
    column_positions: &mut Vec<u32>,
) -> Option<(Vec<Vec<String>>, bool)> {
    let min_columns = min_columns_for(layout_guided, allow_single_column);
    post_process_table_inner(table, min_columns, layout_guided, Some(column_positions), false)
}

/// Like [`post_process_table_with_columns`], but told that the caller has
/// already established a borderless two-column definition grid from the
/// region's geometry (see [`super::native::table`]). A definition grid's right
/// column is a value per row — `x`, `XX`, `=`, `0.3848` — and a lowercase
/// value like `x` reads to the column-text-flow test as a sentence continuing
/// from the label, which rejects the whole grid (xberg-io/xberg#3351). The
/// caller's geometric evidence (stable column tracks, aligned row bands, short
/// labels) is stronger than that textual coincidence, so only this one prose
/// signal is relaxed; every other guard still applies.
pub(crate) fn post_process_table_with_definition_grid(
    table: Vec<Vec<String>>,
    layout_guided: bool,
    allow_single_column: bool,
    column_positions: &mut Vec<u32>,
) -> Option<Vec<Vec<String>>> {
    let min_columns = min_columns_for(layout_guided, allow_single_column);
    post_process_table_inner(table, min_columns, layout_guided, Some(column_positions), true).map(|(cells, _)| cells)
}

/// [`post_process_table_with_definition_grid`], also reporting whether a header row was detected.
pub(crate) fn post_process_table_with_definition_grid_and_header(
    table: Vec<Vec<String>>,
    layout_guided: bool,
    allow_single_column: bool,
    column_positions: &mut Vec<u32>,
) -> Option<(Vec<Vec<String>>, bool)> {
    let min_columns = min_columns_for(layout_guided, allow_single_column);
    post_process_table_inner(table, min_columns, layout_guided, Some(column_positions), true)
}

fn min_columns_for(layout_guided: bool, allow_single_column: bool) -> usize {
    if allow_single_column {
        1
    } else if layout_guided {
        2
    } else {
        3
    }
}

/// Whether `text` is a bare ordered/bulleted list marker: a run of digits or a single
/// lowercase letter followed by `.` or `)` (`"1."`, `"12)"`, `"a."`, `"b)"`), or a lone
/// bullet glyph (`•`, `-`, `–`, `*`). Hand-rolled rather than pulling in `regex` for three
/// fixed shapes this small (xberg-io/xberg#1570).
fn is_list_marker_cell(text: &str) -> bool {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) if first.is_ascii_digit() => {
            let mut rest = chars.as_str();
            while let Some(next_char) = rest.chars().next() {
                if !next_char.is_ascii_digit() {
                    break;
                }
                rest = &rest[next_char.len_utf8()..];
            }
            rest == "." || rest == ")"
        }
        Some(first) if first.is_ascii_lowercase() => {
            let rest = chars.as_str();
            rest == "." || rest == ")"
        }
        // Widened to the shared bullet set for GH#1790: this guard only ever stops a
        // list being reconstructed as a table, so accepting more markers cannot
        // fabricate a table -- it can only avoid one. ~keep
        Some(first) if crate::pdf::structure::is_bullet_glyph(first) => chars.as_str().is_empty(),
        Some('-' | '–' | '*') => chars.as_str().is_empty(),
        _ => false,
    }
}

/// Whether every whitespace-separated token in `text` is a list marker. Column 0 of a
/// reconstructed list region is not always one marker per cell: `merge_rows_columnwise`
/// collapses a multi-row header into a single cell, so the header of a four-item list can
/// read `"1. 2."`. Testing token-wise sees that as marker content while still rejecting a
/// genuine header label like `"Line"` or `"Item #"` (xberg-io/xberg#1570). ~keep
fn is_list_marker_content(text: &str) -> bool {
    let mut tokens = text.split_whitespace().peekable();
    tokens.peek().is_some() && tokens.all(is_list_marker_cell)
}

/// Whether a cell reads as an annotation continuing the title to its left, rather than as a
/// standalone column label. Parentheses mark an annotation directly; otherwise require a
/// multiword phrase introduced by a connective so case alone cannot turn `debit` into one. ~keep
fn reads_as_title_continuation(text: &str) -> bool {
    let trimmed = text.trim();
    if let Some(parenthesized) = trimmed.strip_prefix('(').and_then(|rest| rest.strip_suffix(')')) {
        return parenthesized.chars().any(char::is_alphabetic);
    }

    let mut words = trimmed.split_whitespace();
    let Some(first) = words.next() else {
        return false;
    };
    words.next().is_some()
        && matches!(
            first.to_ascii_lowercase().as_str(),
            "as" | "at" | "by" | "for" | "from" | "in" | "of" | "per" | "to" | "with" | "without"
        )
}

fn post_process_table_inner(
    mut table: Vec<Vec<String>>,
    min_columns: usize,
    layout_guided: bool,
    mut column_positions: Option<&mut Vec<u32>>,
    definition_grid: bool,
) -> Option<(Vec<Vec<String>>, bool)> {
    table.retain(|row| row.iter().any(|cell| !cell.trim().is_empty()));
    if table.is_empty() {
        tracing::debug!(
            target: "xberg::table_reconstruct",
            reason = "empty_after_retain",
            rows = 0,
            cols = 0,
            "post_process_table_inner: rejected table"
        );
        return None;
    }

    reject_prose_cells(&table, min_columns, layout_guided)?;

    let HeaderSplit {
        header_rows,
        data_rows,
        has_header,
        record_key,
    } = split_header_rows(&table, layout_guided)?;
    let (mut processed, split_title_value_columns) = merge_header_rows(header_rows, data_rows)?;
    fold_fragment_columns(
        &mut processed,
        split_title_value_columns,
        layout_guided,
        column_positions.as_deref_mut(),
    )?;

    prune_spurious_interior_column(&mut processed, layout_guided, column_positions.as_deref_mut());

    if layout_guided {
        fold_coincident_fragment_columns_left(&mut processed, column_positions.as_deref_mut());
    }

    // An OCR-split row-label tail (a word-group, or the number in `Item 1`) mints its own
    // near-empty column that would otherwise trip the sparsity/asymmetry gates below and reject
    // the entire table. Fold it into its left neighbour before those gates run (#1797, #1928).
    // Scoped to the OCR path; layout-guided regions have their own stray-column cleanup. ~keep
    if !layout_guided {
        fold_sparse_label_tail_columns_left(&mut processed, column_positions);
    }

    reject_sparse_grid(&processed, layout_guided)?;
    reject_list_or_word_grid(&processed, layout_guided)?;
    reject_text_flow(&processed, layout_guided, definition_grid)?;
    reject_content_asymmetry(&processed, layout_guided, definition_grid)?;
    reject_wrapped_prose(&processed, definition_grid, record_key)?;
    reject_prose_columns(&processed)?;
    normalize_cells(&mut processed);

    tracing::debug!(
        target: "xberg::table_reconstruct",
        rows = processed.len(),
        cols = processed[0].len(),
        "post_process_table_inner: accepted table"
    );

    Some((processed, has_header))
}

/// Reject a grid whose cells are too long to be table values, or that is too narrow.
fn reject_prose_cells(table: &[Vec<String>], min_columns: usize, layout_guided: bool) -> Option<()> {
    let rejection_rows = table.len();
    let rejection_cols = table.first().map_or(0, Vec::len);

    let mut non_empty = 0usize;
    let mut long_cells = 0usize;
    let mut total_chars = 0usize;
    for row in table {
        for cell in row {
            let trimmed = cell.trim();
            if trimmed.is_empty() {
                continue;
            }
            let char_count = trimmed.chars().count();
            non_empty += 1;
            total_chars += char_count;
            if char_count > 60 {
                long_cells += 1;
            }
        }
    }

    if non_empty > 0 {
        if layout_guided {
            if long_cells > 0 {
                let long_cells_100 = table
                    .iter()
                    .flat_map(|row| row.iter())
                    .filter(|cell| {
                        let trimmed = cell.trim();
                        !trimmed.is_empty() && trimmed.chars().count() > 100
                    })
                    .count();
                if long_cells_100 * 10 > non_empty * 7 {
                    tracing::debug!(
                        target: "xberg::table_reconstruct",
                        reason = "prose_long_cells_100_ratio",
                        long_cells_100,
                        non_empty,
                        limit_numerator = 7,
                        limit_denominator = 10,
                        rows = rejection_rows,
                        cols = rejection_cols,
                        "post_process_table_inner: rejected table"
                    );
                    return None;
                }
            }
            if total_chars / non_empty > 80 {
                tracing::debug!(
                    target: "xberg::table_reconstruct",
                    reason = "prose_avg_chars_layout_guided",
                    avg_chars = total_chars / non_empty,
                    limit = 80,
                    rows = rejection_rows,
                    cols = rejection_cols,
                    "post_process_table_inner: rejected table"
                );
                return None;
            }
        } else {
            if long_cells * 2 > non_empty {
                tracing::debug!(
                    target: "xberg::table_reconstruct",
                    reason = "prose_long_cells_ratio",
                    long_cells,
                    non_empty,
                    rows = rejection_rows,
                    cols = rejection_cols,
                    "post_process_table_inner: rejected table"
                );
                return None;
            }
            if total_chars / non_empty > 50 {
                tracing::debug!(
                    target: "xberg::table_reconstruct",
                    reason = "prose_avg_chars",
                    avg_chars = total_chars / non_empty,
                    limit = 50,
                    rows = rejection_rows,
                    cols = rejection_cols,
                    "post_process_table_inner: rejected table"
                );
                return None;
            }
        }
    }

    let col_count = table.first().map_or(0, Vec::len);
    if col_count < min_columns {
        tracing::debug!(
            target: "xberg::table_reconstruct",
            reason = "min_columns",
            col_count,
            min_columns,
            rows = rejection_rows,
            cols = col_count,
            "post_process_table_inner: rejected table"
        );
        return None;
    }

    Some(())
}

/// The rows of a candidate table, divided into its header block and its data.
struct HeaderSplit {
    header_rows: Vec<Vec<String>>,
    data_rows: Vec<Vec<String>>,
    has_header: bool,
    record_key: Option<usize>,
}

fn split_header_rows(table: &[Vec<String>], layout_guided: bool) -> Option<HeaderSplit> {
    let col_count = table.first().map_or(0, Vec::len);
    let record_key = record_key_column(table, table.first().map_or(0, Vec::len));
    let detected_start = find_data_start(table, layout_guided);
    // A record table's header is its leading label block: at least two rows that set two or more
    // cells across the table and hold no record identifier. A single row keeps the established
    // data-start scan. The rows below the block are data even when they fill one column (a
    // measure's cell continuing from the page above).
    let record_header = record_key.map(|column| record_table_header_rows(table, column));
    let data_start = match record_header {
        Some(rows) if (2..=MAX_RECORD_TABLE_HEADER_ROWS).contains(&rows) => rows,
        _ => detected_start,
    };

    let mut header_rows = if data_start > 0 {
        table[..data_start].to_vec()
    } else {
        Vec::new()
    };
    let has_header = !header_rows.is_empty() || first_row_heads_the_values_below(table);
    let mut data_rows = table[data_start..].to_vec();

    if header_rows.len() > MAX_MERGED_HEADER_ROWS {
        let labelled_stack = header_rows.len() <= MAX_LABEL_HEADER_ROWS
            && header_rows.iter().all(|row| row_reads_as_labels(row))
            && header_rows_span_columns(&header_rows, col_count) >= 2;
        let max_header_rows = if record_key.is_some() && header_rows.iter().all(|row| row_reads_as_labels(row)) {
            MAX_RECORD_TABLE_HEADER_ROWS
        } else if labelled_stack {
            MAX_LABEL_HEADER_ROWS
        } else {
            MAX_MERGED_HEADER_ROWS
        };

        if header_rows.len() > max_header_rows {
            // Keep the established two-row header cap, but do not discard an
            // unusually long prefix inferred by `find_data_start`. Earlier rows
            // are still table content; demote them to data in their original
            // order while retaining the two rows closest to the detected data
            // boundary as the header. ~keep
            let surplus_header_rows = header_rows.len() - max_header_rows;
            let mut demoted_rows: Vec<Vec<String>> = header_rows.drain(..surplus_header_rows).collect();
            demoted_rows.append(&mut data_rows);
            data_rows = demoted_rows;
        }
    }

    if header_rows.is_empty() {
        if data_rows.len() < 2 {
            tracing::debug!(
                target: "xberg::table_reconstruct",
                reason = "insufficient_data_rows_no_header",
                data_row_count = data_rows.len(),
                min_required = 2,
                rows = data_rows.len(),
                cols = col_count,
                "post_process_table_inner: rejected table"
            );
            return None;
        }
        header_rows.push(data_rows[0].clone());
        data_rows = data_rows[1..].to_vec();
    }

    Some(HeaderSplit {
        header_rows,
        data_rows,
        has_header,
        record_key,
    })
}

/// Fuse the header block into one row above the data, and flag the columns that hold only
/// the tail of a title.
fn merge_header_rows(
    header_rows: Vec<Vec<String>>,
    data_rows: Vec<Vec<String>>,
) -> Option<(Vec<Vec<String>>, Vec<bool>)> {
    let column_count = header_rows.first().or_else(|| data_rows.first()).map_or(0, Vec::len);

    if column_count == 0 {
        tracing::debug!(
            target: "xberg::table_reconstruct",
            reason = "zero_column_count",
            rows = header_rows.len() + data_rows.len(),
            cols = column_count,
            "post_process_table_inner: rejected table"
        );
        return None;
    }

    // The GH#1832 title continuation and its numeric data share one OCR track, while the
    // following period header occupies the next track on a lower header row. Preserve that
    // pre-merge geometry, but require the first-row text to read as a title annotation rather
    // than a standalone column label. Geometry alone cannot distinguish "In thousands" from
    // "debit", and folding the latter silently moves its values under the next column (#2029).
    // ~keep
    let split_title_value_columns: Vec<bool> = (0..column_count)
        .map(|column| {
            header_rows.len() >= 2
                && column > 0
                && column + 1 < column_count
                && header_rows[0]
                    .get(column - 1)
                    .is_some_and(|cell| !cell.trim().is_empty())
                && header_rows[0].get(column).is_some_and(|cell| !cell.trim().is_empty())
                && header_rows[0]
                    .get(column)
                    .is_some_and(|cell| reads_as_title_continuation(cell))
                && header_rows[0].get(column + 1).is_none_or(|cell| cell.trim().is_empty())
                && header_rows
                    .iter()
                    .skip(1)
                    .all(|row| row.get(column).is_none_or(|cell| cell.trim().is_empty()))
                && header_rows
                    .iter()
                    .skip(1)
                    .any(|row| row.get(column + 1).is_some_and(|cell| !cell.trim().is_empty()))
        })
        .collect();

    let header = merge_rows_columnwise(&header_rows, column_count);

    let mut processed = Vec::new();
    processed.push(header);
    processed.extend(data_rows);

    if processed.len() <= 1 {
        tracing::debug!(
            target: "xberg::table_reconstruct",
            reason = "processed_too_short",
            rows = processed.len(),
            cols = processed.first().map_or(0, Vec::len),
            min_required_rows = 2,
            "post_process_table_inner: rejected table"
        );
        return None;
    }

    Some((processed, split_title_value_columns))
}

/// Fold the empty, header-less and fragment columns into their neighbours.
fn fold_fragment_columns(
    processed: &mut [Vec<String>],
    mut split_title_value_columns: Vec<bool>,
    layout_guided: bool,
    mut column_positions: Option<&mut Vec<u32>>,
) -> Option<()> {
    let mut data_char_counts: Vec<usize> = (0..processed[0].len())
        .map(|column| column_data_char_count(processed, column))
        .collect();
    let mut total_data_chars: usize = data_char_counts.iter().sum();
    let mut col = 0;
    while col < processed[0].len() {
        let header_text = processed[0][col].trim().to_string();
        let data_row_count = processed.len() - 1;
        let empty_count = processed[1..]
            .iter()
            .filter(|row| row.get(col).is_none_or(|cell| cell.trim().is_empty()))
            .count();
        let data_empty = empty_count == data_row_count;
        // ~keep A header-less column this sparse is what the `column_sparsity` gate below
        // rejects the whole table on, so fold it into its neighbour instead of losing the table
        // (see `fold_column_into_neighbour`). Guarded on an empty header for the same reason
        // that gate is: a column with its own label is a legitimately sparse column, not noise.
        // A header-less value column beside a value column that the `content_asymmetry_sparse_column`
        // gate would reject the table on is folded as well when the pair is row-disjoint: that is
        // the shape of an amount column OCR split by digit width (see
        // `column_is_a_sparse_fragment_for_ocr`). The matching value track may be on either side;
        // the GH#1832 schedule places the sparse track between its label and its dense value track.
        // Overlapping value columns are not fragments and keep that gate's rejection.
        let drift_fragment = !layout_guided
            && column_is_a_sparse_fragment_for_ocr(
                data_char_counts[col],
                total_data_chars,
                empty_count,
                data_row_count,
            );
        let drift_split_target = drift_fragment
            .then(|| {
                let left = col.checked_sub(1).filter(|&neighbour| {
                    columns_are_row_disjoint(processed, neighbour, col) && column_reads_as_values(processed, neighbour)
                });
                let right = (col + 1 < processed[0].len()).then_some(col + 1).filter(|&neighbour| {
                    columns_are_row_disjoint(processed, col, neighbour) && column_reads_as_values(processed, neighbour)
                });
                left.or(right)
            })
            .flatten()
            .filter(|_| column_reads_as_values(processed, col));
        // ~keep The title column is the left neighbour, so it exists only when one does. Earlier
        // folds shift a flagged column left, and it can reach column 0 with its flag still set.
        let split_title_column = col
            .checked_sub(1)
            .filter(|_| split_title_value_columns[col] && drift_split_target == Some(col + 1));
        let split_title_value_track = split_title_column.is_some();
        let sparse_and_headerless = !data_empty
            && header_text.is_empty()
            && processed[0].len() > 2
            && if layout_guided {
                empty_count * 20 > data_row_count * 19
            } else {
                column_is_sparse_for_ocr(empty_count, data_row_count) || drift_split_target.is_some()
            };
        let header_fragment = !data_empty
            && column_is_a_header_fragment(&header_text, col, processed[0].len(), empty_count, data_row_count);

        if data_empty {
            merge_header_only_column(processed, col, header_text, column_positions.as_deref_mut());
            total_data_chars -= data_char_counts.remove(col);
            split_title_value_columns.remove(col);
        } else if sparse_and_headerless || header_fragment || split_title_value_track {
            let target_before_fold = drift_split_target.unwrap_or(if col > 0 { col - 1 } else { 1 });
            let previous_target_chars = data_char_counts[target_before_fold];
            let moved_chars = data_char_counts[col];
            fold_column_into_neighbour(
                processed,
                col,
                Some(target_before_fold),
                split_title_column,
                column_positions.as_deref_mut(),
            );
            let target_after_fold = if target_before_fold > col {
                target_before_fold - 1
            } else {
                target_before_fold
            };
            data_char_counts.remove(col);
            split_title_value_columns.remove(col);
            let merged_chars = column_data_char_count(processed, target_after_fold);
            data_char_counts[target_after_fold] = merged_chars;
            total_data_chars = total_data_chars - previous_target_chars - moved_chars + merged_chars;
        } else {
            col += 1;
        }

        if processed.is_empty() || processed[0].is_empty() {
            tracing::debug!(
                target: "xberg::table_reconstruct",
                reason = "processed_emptied_during_merge",
                rows = processed.len(),
                cols = processed.first().map_or(0, Vec::len),
                "post_process_table_inner: rejected table"
            );
            return None;
        }
    }

    if processed[0].len() < 2 || processed.len() <= 1 {
        tracing::debug!(
            target: "xberg::table_reconstruct",
            reason = "insufficient_columns_or_rows_after_merge",
            rows = processed.len(),
            cols = processed[0].len(),
            "post_process_table_inner: rejected table"
        );
        return None;
    }

    Some(())
}

fn reject_sparse_grid(processed: &[Vec<String>], layout_guided: bool) -> Option<()> {
    let data_row_count = processed.len() - 1;
    if data_row_count > 0 {
        for c in 0..processed[0].len() {
            let empty_count = processed[1..]
                .iter()
                .filter(|row| row.get(c).is_none_or(|cell| cell.trim().is_empty()))
                .count();
            let too_sparse = if layout_guided {
                empty_count * 20 > data_row_count * 19
            } else {
                column_is_sparse_for_ocr(empty_count, data_row_count)
            };
            // A column with its own non-empty header label (e.g. a bank statement's "DEPOSIT",
            // populated on only a minority of transaction rows) is a legitimate, intentionally
            // sparse column, not the noise this density gate targets -- mirrors
            // `prune_spurious_interior_column`'s established rule elsewhere in this file
            // (`header[column].trim().is_empty()` gates eligibility there too), rather than
            // introducing a new signal (xberg-io/xberg#1649). ~keep
            let column_has_own_header = processed[0].get(c).is_some_and(|cell| !cell.trim().is_empty());
            if too_sparse && !column_has_own_header {
                tracing::debug!(
                    target: "xberg::table_reconstruct",
                    reason = "column_sparsity",
                    col = c,
                    empty_count,
                    data_row_count,
                    empty_ratio = empty_count as f64 / data_row_count as f64,
                    limit = if layout_guided { 19.0 / 20.0 } else { 3.0 / 4.0 },
                    rows = processed.len(),
                    cols = processed[0].len(),
                    "post_process_table_inner: rejected table"
                );
                return None;
            }
        }
    }

    let total_data_cells = data_row_count * processed[0].len();
    if total_data_cells > 0 {
        let filled = processed[1..]
            .iter()
            .flat_map(|row| row.iter())
            .filter(|cell| !cell.trim().is_empty())
            .count();
        let too_sparse = if layout_guided {
            filled * 20 < total_data_cells * 3
        } else {
            filled * 5 < total_data_cells * 2
        };
        if too_sparse {
            tracing::debug!(
                target: "xberg::table_reconstruct",
                reason = "overall_density",
                filled,
                total_data_cells,
                density = filled as f64 / total_data_cells as f64,
                limit = if layout_guided { 3.0 / 20.0 } else { 2.0 / 5.0 },
                rows = processed.len(),
                cols = processed[0].len(),
                "post_process_table_inner: rejected table"
            );
            return None;
        }
    }

    Some(())
}

fn reject_list_or_word_grid(processed: &[Vec<String>], layout_guided: bool) -> Option<()> {
    // A candidate whose column 0 is bare list markers ("1.", "a)", "•") end to end — the
    // header row included — is an ordered/bulleted list, not a table: the marker is
    // line-numbering supplied by the source layout, not a discrete data value
    // (xberg-io/xberg#1570). Including row 0 is what separates the two lookalikes. A
    // genuine numbered parts or invoice table carries a header label above its numbers
    // ("Line", "#", "Item"), so its column 0 is not markers end to end and this guard
    // leaves it alone; a fabricated list region has a list item in row 0 like every other
    // row. Scoped to `!layout_guided`: a layout-guided region already has ML confirmation
    // it is a real table, and both routes that produced the fabricated-table bug
    // (Tesseract TSV clustering and PaddleOCR word clustering) call this validator with
    // `layout_guided=false`. ~keep
    if !layout_guided {
        let all_col0: Vec<&str> = processed
            .iter()
            .filter_map(|row| row.first().map(|cell| cell.trim()))
            .filter(|cell| !cell.is_empty())
            .collect();
        if !all_col0.is_empty() && all_col0.iter().all(|cell| is_list_marker_content(cell)) {
            tracing::debug!(
                target: "xberg::table_reconstruct",
                reason = "list_marker_first_column",
                marker_rows = all_col0.len(),
                rows = processed.len(),
                cols = processed[0].len(),
                "post_process_table_inner: rejected table"
            );
            return None;
        }
    }

    let dense_numeric_grid = is_dense_numeric_grid(processed);

    if processed[0].len() >= 5 {
        let mut single_word_cells = 0usize;
        let mut non_empty_cells = 0usize;
        for row in processed.iter().skip(1) {
            for cell in row {
                let trimmed = cell.trim();
                if trimmed.is_empty() {
                    continue;
                }
                non_empty_cells += 1;
                let word_count = trimmed.split_whitespace().count();
                if word_count <= 2 {
                    single_word_cells += 1;
                }
            }
        }
        let threshold = if layout_guided { 85 } else { 70 };
        let dense_scalar_grid = layout_guided && is_dense_scalar_grid(processed);
        if !dense_numeric_grid
            && !dense_scalar_grid
            && !is_predominantly_numeric_short_grid(processed)
            && non_empty_cells >= 6
            && single_word_cells * 100 > non_empty_cells * threshold
        {
            tracing::debug!(
                target: "xberg::table_reconstruct",
                reason = "single_word_cell_ratio",
                single_word_cells,
                non_empty_cells,
                ratio = single_word_cells as f64 / non_empty_cells as f64,
                threshold,
                rows = processed.len(),
                cols = processed[0].len(),
                "post_process_table_inner: rejected table"
            );
            return None;
        }
    }

    Some(())
}

fn reject_text_flow(processed: &[Vec<String>], layout_guided: bool, definition_grid: bool) -> Option<()> {
    if processed[0].len() >= 2 {
        // The marker relaxation below applies only when column 0 has no header label of its
        // own. A header cell like "Line" or "#" means the punctuated numbers beneath it are
        // row-number *data* in a real table, not list markers (#1570). ~keep
        let header_col0_is_marker = processed[0]
            .first()
            .map(|cell| cell.trim())
            .is_some_and(is_list_marker_content);
        let mut flow_rows = 0usize;
        let mut eligible_rows = 0usize;
        for row in processed.iter().skip(1) {
            let col0 = row.first().map(|s| s.trim()).unwrap_or("");
            let col1 = row.get(1).map(|s| s.trim()).unwrap_or("");
            if col0.is_empty() || col1.is_empty() {
                continue;
            }
            eligible_rows += 1;
            let col0_is_list_marker = is_list_marker_content(col0);
            // A list marker's own trailing `.`/`)` is punctuation supplied by the marker
            // convention, not a sentence-final period — it must not exempt the row from
            // the flow signal below the way real prose punctuation does (#1570).
            let ends_without_punct = col0_is_list_marker
                || (!col0.ends_with('.') && !col0.ends_with('?') && !col0.ends_with('!') && !col0.ends_with(':'));
            let starts_lowercase = col1.chars().next().is_some_and(|c| c.is_lowercase());
            // A real list item's second field is typically a new capitalized clause, not a
            // lowercase sentence continuation, so `starts_lowercase` is the wrong signal
            // once col0 is known to be a marker — any non-empty col1 already means this
            // marker is not standing alone as a discrete column value. Gated on
            // `header_col0_is_marker` so a headed row-number column keeps the strict
            // signal, and on `!layout_guided` because a layout-guided region is
            // ML-confirmed as a real table (#1570). ~keep
            let flows = if col0_is_list_marker && header_col0_is_marker && !layout_guided {
                ends_without_punct
            } else {
                ends_without_punct && starts_lowercase
            };
            if flows {
                flow_rows += 1;
            }
        }
        if !definition_grid
            && eligible_rows >= 3
            && flow_rows * 10 > eligible_rows * 6
            && !has_compact_categorical_numeric_grid(processed)
        {
            tracing::debug!(
                target: "xberg::table_reconstruct",
                reason = "column_text_flow",
                flow_rows,
                eligible_rows,
                ratio = flow_rows as f64 / eligible_rows as f64,
                limit = 0.6,
                rows = processed.len(),
                cols = processed[0].len(),
                "post_process_table_inner: rejected table"
            );
            return None;
        }
    }

    Some(())
}

/// Short categorical labels can begin with lowercase letters in adjacent columns. Require
/// a headed, rectangular grid with recurring numeric columns before treating that flow
/// signal as a false positive.
fn has_compact_categorical_numeric_grid(grid: &[Vec<String>]) -> bool {
    let Some(header) = grid.first() else {
        return false;
    };
    let width = header.len();
    let data = &grid[1..];
    if width < 4
        || data.len() < 6
        || !has_label_like_header_row(grid)
        || !header.iter().all(|cell| cell.chars().any(char::is_alphabetic))
        || !data.iter().all(|row| row.len() == width)
    {
        return false;
    }

    // At least the last two columns must contain values together in most rows.
    let numeric_suffix = (0..width)
        .rev()
        .take_while(|&column| {
            let values = data
                .iter()
                .filter(|row| crate::table_core::text_is_value(row[column].trim()))
                .count();
            values.saturating_mul(5) >= data.len().saturating_mul(4)
        })
        .count();
    if numeric_suffix < 2 {
        return false;
    }
    let label_columns = width - numeric_suffix;
    label_columns > 0
        && data.iter().all(|row| {
            row[..label_columns].iter().all(|cell| {
                let cell = cell.trim();
                !cell.is_empty()
                    && cell.chars().any(char::is_alphabetic)
                    && cell.split_whitespace().count() <= LABEL_HEADER_MAX_WORDS
                    && cell.chars().count() <= LABEL_HEADER_MAX_CHARS
                    && !cell.ends_with(['.', '?', '!', ':'])
            })
        })
        && data
            .iter()
            .filter(|row| {
                row[label_columns..]
                    .iter()
                    .all(|cell| crate::table_core::text_is_value(cell.trim()))
            })
            .count()
            .saturating_mul(5)
            >= data.len().saturating_mul(4)
}

fn reject_content_asymmetry(processed: &[Vec<String>], layout_guided: bool, definition_grid: bool) -> Option<()> {
    let data_row_count = processed.len() - 1;
    let num_cols = processed[0].len();
    let col_char_counts: Vec<usize> = (0..num_cols)
        .map(|c| {
            processed[1..]
                .iter()
                .map(|row| row.get(c).map_or(0, |cell| cell.trim().len()))
                .sum()
        })
        .collect();
    let total_chars_asym: usize = col_char_counts.iter().sum();

    if total_chars_asym > 0 {
        let (dominant_column, dominant_char_count) = col_char_counts
            .iter()
            .copied()
            .enumerate()
            .max_by_key(|&(_, count)| count)
            .unwrap_or((0, 0));
        let max_col_share = dominant_char_count as f64 / total_chars_asym as f64;
        let dominant_threshold = if layout_guided { 0.92 } else { 0.85 };
        let label_value_table = dominant_column == 0 && is_label_value_table(processed);
        // A definition grid's order column is short labels against single
        // characters (`Credit Tier | x`, `Bad Debt Factor | =`), so it owns
        // almost all the characters by construction; the caller established
        // the label/value shape from geometry as well as text
        // (xberg-io/xberg#3351).
        if max_col_share > dominant_threshold && !label_value_table && !definition_grid {
            tracing::debug!(
                target: "xberg::table_reconstruct",
                reason = "content_asymmetry_dominant_column",
                max_col_share,
                dominant_threshold,
                rows = processed.len(),
                cols = processed[0].len(),
                "post_process_table_inner: rejected table"
            );
            return None;
        }

        if !layout_guided {
            for (c, &col_chars) in col_char_counts.iter().enumerate() {
                let char_share = col_chars as f64 / total_chars_asym as f64;
                let empty_in_col = processed[1..]
                    .iter()
                    .filter(|row| row.get(c).is_none_or(|cell| cell.trim().is_empty()))
                    .count();
                let empty_ratio = empty_in_col as f64 / data_row_count as f64;

                // A column with its own non-empty header label (e.g. a bank statement's
                // "DEPOSIT", populated on only a minority of transaction rows) is a
                // legitimate, intentionally sparse column, not a stray annotation/footnote
                // fragment split from prose -- mirrors `prune_spurious_interior_column`'s
                // established rule elsewhere in this file (`header[column].trim().is_empty()`
                // gates eligibility there too), rather than introducing a new signal
                // (xberg-io/xberg#1649). ~keep
                let column_has_own_header = processed
                    .first()
                    .and_then(|header| header.get(c))
                    .is_some_and(|cell| !cell.trim().is_empty());
                if column_is_a_sparse_fragment_for_ocr(col_chars, total_chars_asym, empty_in_col, data_row_count)
                    && !column_has_own_header
                {
                    tracing::debug!(
                        target: "xberg::table_reconstruct",
                        reason = "content_asymmetry_sparse_column",
                        col = c,
                        char_share,
                        empty_ratio,
                        char_share_limit = 0.15,
                        empty_ratio_limit = 0.5,
                        rows = processed.len(),
                        cols = processed[0].len(),
                        "post_process_table_inner: rejected table"
                    );
                    return None;
                }
            }
        }
    }

    Some(())
}

fn reject_wrapped_prose(processed: &[Vec<String>], definition_grid: bool, record_key: Option<usize>) -> Option<()> {
    if processed.len() > 3 && processed[0].len() >= 2 {
        let last_col = processed[0].len() - 1;
        let mut continuation_count = 0usize;
        let mut eligible_transitions = 0usize;
        for pair in processed[1..].windows(2) {
            let prev_last = pair[0].get(last_col).map(|s| s.trim()).unwrap_or("");
            let next_first = pair[1].first().map(|s| s.trim()).unwrap_or("");
            if prev_last.is_empty() || next_first.is_empty() {
                continue;
            }
            eligible_transitions += 1;
            let ends_without_punct = !prev_last.ends_with('.')
                && !prev_last.ends_with('?')
                && !prev_last.ends_with('!')
                && !prev_last.ends_with(':')
                && !prev_last.ends_with(';');
            let starts_lowercase = next_first.chars().next().is_some_and(|c| c.is_lowercase());
            if ends_without_punct && starts_lowercase {
                continuation_count += 1;
            }
        }
        if eligible_transitions >= 3
            && continuation_count * 10 > eligible_transitions * 4
            && !has_recurring_numeric_tracks(processed)
        {
            tracing::debug!(
                target: "xberg::table_reconstruct",
                reason = "row_continuation_flow",
                continuation_count,
                eligible_transitions,
                ratio = continuation_count as f64 / eligible_transitions as f64,
                limit = 0.4,
                rows = processed.len(),
                cols = processed[0].len(),
                "post_process_table_inner: rejected table"
            );
            return None;
        }
    }

    // Two or more columns that each wrap their own sentences down the rows are side-by-side
    // prose columns, not a table: a wrapped table cell continues in one column while the
    // others hold values (nougat_005 page 1 read its SUMMARY and INDICATORS columns as a
    // 16-row table, row by row). ~keep
    if !definition_grid && !has_recurring_numeric_tracks(processed) {
        // A record table restarts each wrapped cell at a key row and leaves the key column blank
        // on its continuation lines; its wraps are cells wrapping, not columns of running prose.
        // The Federal Register's measure tables restart on the `CMIT ID` column (xberg-io/xberg#3445).
        // The evidence comes from the grid as detected, before column pruning fuses the key with
        // its neighbour.
        let wrapping_columns = if record_key.is_some() {
            0
        } else {
            independent_wrapping_columns(&processed[1..], processed[0].len())
        };
        if wrapping_columns >= 2 {
            tracing::debug!(
                target: "xberg::table_reconstruct",
                reason = "parallel_column_wraps",
                wrapping_columns,
                rows = processed.len(),
                cols = processed[0].len(),
                "post_process_table_inner: rejected table"
            );
            return None;
        }
        if is_short_paragraph(processed) {
            tracing::debug!(
                target: "xberg::table_reconstruct",
                reason = "short_paragraph",
                rows = processed.len(),
                cols = processed[0].len(),
                "post_process_table_inner: rejected table"
            );
            return None;
        }
        if let Some(row) = processed
            .windows(2)
            .position(|pair| line_returns_to_row_start(&pair[0], &pair[1]))
        {
            tracing::debug!(
                target: "xberg::table_reconstruct",
                reason = "prose_line_returns_to_row_start",
                row,
                rows = processed.len(),
                cols = processed[0].len(),
                "post_process_table_inner: rejected table"
            );
            return None;
        }
    }

    Some(())
}

fn reject_prose_columns(processed: &[Vec<String>]) -> Option<()> {
    let num_cols = processed[0].len();
    let num_data_rows = processed.len() - 1;
    if num_data_rows > 20 && num_cols <= 3 {
        let total_data_cells = num_data_rows * num_cols;
        let filled_cells = processed[1..]
            .iter()
            .flat_map(|row| row.iter())
            .filter(|cell| !cell.trim().is_empty())
            .count();
        if total_data_cells > 0 && looks_like_prose_in_columns(&processed[1..], num_cols) {
            tracing::debug!(
                target: "xberg::table_reconstruct",
                reason = "prose_in_columns_high_row_low_column",
                filled_cells,
                total_data_cells,
                fill_ratio = filled_cells as f64 / total_data_cells as f64,
                rows = processed.len(),
                cols = num_cols,
                "post_process_table_inner: rejected table"
            );
            return None;
        }
    }

    let num_cols = processed[0].len();
    let num_data_rows = processed.len() - 1;
    if (3..=5).contains(&num_cols) && num_data_rows >= 5 {
        let col_avg_lengths: Vec<f64> = (0..num_cols)
            .map(|c| {
                let mut total_len = 0usize;
                let mut count = 0usize;
                for row in processed.iter().skip(1) {
                    let cell = row.get(c).map(|s| s.trim()).unwrap_or("");
                    if !cell.is_empty() {
                        total_len += cell.len();
                        count += 1;
                    }
                }
                if count > 0 {
                    total_len as f64 / count as f64
                } else {
                    0.0
                }
            })
            .collect();

        let text_col_avgs: Vec<f64> = col_avg_lengths.iter().copied().filter(|&avg| avg > 15.0).collect();

        if text_col_avgs.len() >= 3 {
            let min_avg = text_col_avgs.iter().copied().fold(f64::INFINITY, f64::min);
            let max_avg = text_col_avgs.iter().copied().fold(0.0_f64, f64::max);

            if min_avg > 0.0 && max_avg <= min_avg * 2.0 {
                let total_data_cells = num_data_rows * num_cols;
                let filled_cells = processed[1..]
                    .iter()
                    .flat_map(|row| row.iter())
                    .filter(|cell| !cell.trim().is_empty())
                    .count();
                let fill_rate = filled_cells as f64 / total_data_cells as f64;
                if fill_rate > 0.75 {
                    tracing::debug!(
                        target: "xberg::table_reconstruct",
                        reason = "uniform_column_prose",
                        min_avg,
                        max_avg,
                        fill_rate,
                        fill_rate_limit = 0.75,
                        rows = processed.len(),
                        cols = num_cols,
                        "post_process_table_inner: rejected table"
                    );
                    return None;
                }
            }
        }
    }

    Some(())
}

fn normalize_cells(processed: &mut [Vec<String>]) {
    for cell in &mut processed[0] {
        let text = cell.trim().replace("  ", " ");
        *cell = text;
    }

    // Gated per column, not applied to every data cell end to end: `normalize_data_cell`'s
    // dash/exponent rewriting is correct for a financial column (an em-dash cell means nil,
    // `1.5E-05` is scientific notation) and corrupts a prose column (`Functionaliteit—12`, a
    // part code `HRE - HReco`). Row 0 already never reaches this loop, kept above (xberg-io/
    // xberg#1582). ~keep
    let numeric_columns: Vec<bool> = (0..processed[0].len())
        .map(|col| column_is_numeric_for_normalization(processed, col))
        .collect();
    let sign_columns: Vec<bool> = (0..processed[0].len())
        .map(|col| next_column_holds_only_signed_numbers(processed, col))
        .collect();

    for row in processed.iter_mut().skip(1) {
        for col in 0..row.len() {
            let signs_next = sign_columns.get(col).copied().unwrap_or(false)
                && is_lone_dash_cell(row[col].trim())
                && row.get(col + 1).is_some_and(|next| !next.trim().is_empty());
            let cell = &mut row[col];
            if signs_next {
                *cell = "-".to_string();
            } else if numeric_columns.get(col).copied().unwrap_or(false) {
                normalize_data_cell(cell);
            } else {
                let trimmed = cell.trim().to_string();
                *cell = trimmed;
            }
        }
    }
}

fn find_data_start(table: &[Vec<String>], layout_guided: bool) -> usize {
    // A first row that is fully populated and holds no digit at all is unambiguously a text
    // header label row (e.g. "DATE | DESCRIPTION | WITHDRAWAL | DEPOSIT | BALANCE") -- trust it
    // outright rather than scanning forward for enough numeric cells to declare data started.
    // Without this, a sparse first DATA row (e.g. a bank statement's opening-balance entry,
    // which has neither a withdrawal nor a deposit, so only 2 of 5 cells are numeric) can fall
    // short of `DEFAULT_MIN_DATA_ROW_DIGIT_CELLS` and get folded into a bogus multi-row header
    // merge with the row after it (xberg-io/xberg#1649).
    //
    // Scoped to `!layout_guided`: a layout-guided (ML-confirmed) table already has the more
    // deliberate `looks_like_multiline_numeric_header`/repeated-row-shape logic below to decide
    // whether a digit-bearing second row is a units-annotation header continuation or real data,
    // and this early return must not preempt that.
    //
    // Also gated on row 1 looking like data (holding at least one digit): a genuine two-row text
    // header (e.g. "Region | Sales Amount | Growth Rate" over "Area Code | Dollars | Percent")
    // also has a fully populated, digit-free first row, and without this guard the shortcut
    // stops one row too early, folding the second header row into the data (xberg-io/xberg#1649
    // review follow-up). ~keep
    if !layout_guided
        && let Some(first_row) = table.first()
        && !first_row.is_empty()
        && first_row.iter().all(|cell| !cell.trim().is_empty())
        && digit_cell_count(first_row) == 0
        && table.get(1).is_some_and(|row| digit_cell_count(row) > 0)
    {
        return 1;
    }
    if let Some(first_row) = table.first()
        && first_row.len() >= 2
        && first_row.iter().all(|cell| {
            let cell = cell.trim();
            !cell.is_empty() && cell.chars().any(char::is_alphabetic) && !cell_has_amount_syntax(cell)
        })
        && first_row
            .iter()
            .filter(|cell| cell.chars().any(|character| character.is_ascii_digit()))
            .count()
            >= 2
        && first_row
            .iter()
            .filter(|cell| {
                cell.chars().any(char::is_alphabetic) && !cell.chars().any(|character| character.is_ascii_digit())
            })
            .count()
            >= 1
        && table.get(1).is_some_and(|row| digit_cell_count(row) > 0)
    {
        return 1;
    }

    let col_count = table.first().map_or(0, Vec::len);
    let required_digit_cells = DEFAULT_MIN_DATA_ROW_DIGIT_CELLS.min(col_count.max(1));
    let first_numeric_row = table
        .iter()
        .position(|row| digit_cell_count(row) >= required_digit_cells)
        .unwrap_or(0);
    if first_numeric_row > MAX_MERGED_HEADER_ROWS && starts_with_complete_label_row(table) {
        return 1;
    }
    if first_numeric_row >= MAX_MERGED_HEADER_ROWS && starts_with_label_row(table) && second_row_is_body_shaped(table) {
        return 1;
    }
    let first_numeric_row = earliest_data_row_before(table, first_numeric_row);
    let first_numeric_row = before_misread_code_rows(table, first_numeric_row);
    if !layout_guided
        && first_numeric_row > 0
        && table.get(first_numeric_row).is_some_and(|row| {
            row_reads_as_year_header(row)
                || table
                    .get(first_numeric_row + 1)
                    .is_some_and(|next| row_reads_as_structural_period_header(row, next))
        })
        && table
            .get(first_numeric_row + 1)
            .is_some_and(|row| digit_cell_count(row) >= DEFAULT_MIN_DATA_ROW_DIGIT_CELLS)
    {
        return first_numeric_row + 1;
    }
    let column_count = table.first().map_or(0, Vec::len);
    if !layout_guided || column_count < LARGE_TABLE_MIN_COLUMNS || table.len() < REPEATED_DATA_ROW_COUNT {
        return first_numeric_row;
    }

    let repeated_start = table.windows(REPEATED_DATA_ROW_COUNT).position(|rows| {
        rows.iter()
            .all(|row| digit_cell_count(row) >= DEFAULT_MIN_DATA_ROW_DIGIT_CELLS)
            && rows.windows(2).all(|pair| row_shapes_match(&pair[0], &pair[1]))
    });
    repeated_start
        .filter(|&start| {
            start == first_numeric_row
                || looks_like_multiline_numeric_header(&table[first_numeric_row], &table[first_numeric_row + 1..start])
        })
        .unwrap_or(first_numeric_row)
}

/// In a table of three columns or fewer, `DEFAULT_MIN_DATA_ROW_DIGIT_CELLS` is met only where the
/// label itself carries a digit (`06/03/24, cost $10,172,087) | 5,237 | 1,557,536`), so the first
/// such row can sit deep in the body. `post_process_table_inner` keeps the two rows above it as
/// the header and demotes the rest below that header, moving later body rows above earlier ones.
/// A row above it with digits in all but one of its digit columns (at least two) is already data,
/// so the data starts at the first such row. A prefix of at most two rows is never demoted and
/// stays as inferred, which keeps year and unit header rows above their data. ~keep
fn earliest_data_row_before(table: &[Vec<String>], first_numeric_row: usize) -> usize {
    if first_numeric_row <= MAX_MERGED_HEADER_ROWS {
        return first_numeric_row;
    }
    let Some(anchor) = table.get(first_numeric_row) else {
        return first_numeric_row;
    };
    let digit_columns: Vec<usize> = anchor
        .iter()
        .enumerate()
        .filter(|(_, cell)| cell_has_digit(cell))
        .map(|(column, _)| column)
        .collect();
    let required = digit_columns.len().saturating_sub(1).max(2);
    table[..first_numeric_row]
        .iter()
        .position(|row| {
            digit_columns
                .iter()
                .filter(|&&column| row.get(column).is_some_and(|cell| cell_has_digit(cell)))
                .count()
                >= required
        })
        .unwrap_or(first_numeric_row)
}

/// Rows that must open with one code shape before a row above them counts as a misread one.
const CODE_ROW_MIN_REPEATS: usize = 3;

/// The shape of a code of ASCII capitals and digits, such as `99H` for `01H`, with each `O` taken
/// as the zero it can be misread from. `None` without a capital that is no `O`, or without a digit.
fn code_shape(cell: &str) -> Option<String> {
    let shape: String = cell
        .trim()
        .chars()
        .map(|c| if c.is_ascii_digit() || c == 'O' { '9' } else { c })
        .collect();
    let is_code = shape.chars().all(|c| c == '9' || c.is_ascii_uppercase())
        && shape.contains('9')
        && shape.contains(|c: char| c.is_ascii_uppercase());
    is_code.then_some(shape)
}

/// OCR reads the code `00H` as `OOH`. Such a row holds no digit, so the digit count takes it as
/// the last line of the header. It is data when its first cell has the shape of the codes that
/// open the rows below. ~keep
fn before_misread_code_rows(table: &[Vec<String>], first_numeric_row: usize) -> usize {
    let shape = |row: usize| table.get(row)?.first().and_then(|cell| code_shape(cell));
    let Some(code) = shape(first_numeric_row) else {
        return first_numeric_row;
    };
    let repeats = |row: usize| shape(row).as_ref() == Some(&code);
    if !(first_numeric_row..first_numeric_row + CODE_ROW_MIN_REPEATS).all(repeats) {
        return first_numeric_row;
    }
    (0..first_numeric_row)
        .rev()
        .take_while(|&row| repeats(row))
        .last()
        .unwrap_or(first_numeric_row)
}

/// Fewest later rows that must share the second row's filled cells for it to read as a body row.
const BODY_SHAPE_MIN_REPEATS: usize = 3;

/// Whether the row under a label header is a body row the digit count misses: it holds a
/// digit, leaves blank a column the header labels, is no parenthesized unit line, and at least
/// [`BODY_SHAPE_MIN_REPEATS`] later rows fill exactly its cells. A ledger opens a page with a date
/// group row (`02 Jan 2026` alone in the first column) or with a transaction whose description has
/// no digit (`CARD PAYMENT | 59,887.81 | | 7,135,500.74`); both fall short of
/// [`DEFAULT_MIN_DATA_ROW_DIGIT_CELLS`] and were merged into the header, though the same shapes
/// recur down the table. A second header line fills every labelled column (`Account | Note | 2025
/// | 2024` under `| | Group | Group`), or labels its columns with years alone (`name | 2025 | |
/// 2026` under `Account | Opening | Movement | Closing`). ~keep
fn second_row_is_body_shaped(table: &[Vec<String>]) -> bool {
    let filled = |row: &[String]| row.iter().map(|cell| !cell.trim().is_empty()).collect::<Vec<bool>>();
    let Some(second) = table.get(1) else {
        return false;
    };
    let shape = filled(second);
    let leaves_a_labelled_cell_blank = table[0]
        .iter()
        .zip(second)
        .any(|(label, cell)| !label.trim().is_empty() && cell.trim().is_empty());
    digit_cell_count(second) > 0
        && leaves_a_labelled_cell_blank
        && !digit_cells_are_bare_years(second)
        && !looks_like_multiline_numeric_header(&table[0], &table[1..2])
        && table
            .iter()
            .skip(2)
            .filter(|row| filled(row) == shape)
            .take(BODY_SHAPE_MIN_REPEATS)
            .count()
            == BODY_SHAPE_MIN_REPEATS
}

/// Whether the cells of `row` with a digit are two or more four-digit years that repeat or run
/// one year apart, as header lines label their columns `2025 | 2026` or `Actual 2025 | Budget 2025`
/// with the years alone. A ledger row of whole amounts (`Rent | 2000 | | 2005`) can look like years
/// one by one, but rarely like a run of adjacent years. ~keep
fn digit_cells_are_bare_years(row: &[String]) -> bool {
    let mut years = Vec::new();
    for cell in row.iter().map(|cell| cell.trim()).filter(|cell| cell_has_digit(cell)) {
        let is_year = cell.len() == 4
            && cell.bytes().all(|byte| byte.is_ascii_digit())
            && (cell.starts_with("19") || cell.starts_with("20"));
        match cell.parse::<u16>() {
            Ok(year) if is_year => years.push(year),
            _ => return false,
        }
    }
    years.sort_unstable();
    years.len() >= 2 && years.windows(2).all(|pair| pair[1] - pair[0] <= 1)
}

/// Whether the first row holds two or more labels and no digit. Unlike
/// [`starts_with_complete_label_row`] it may leave a cell blank: over a description split across
/// columns by a long reference number (`REVERSAL | 7893490581 TRANSACTION | UNSUCCESSFUL`) the
/// header has nothing above the split-off part, and the row under it is still judged by its own
/// shape ([`second_row_is_body_shaped`]). ~keep
fn starts_with_label_row(table: &[Vec<String>]) -> bool {
    table
        .first()
        .is_some_and(|row| row.iter().filter(|cell| !cell.trim().is_empty()).count() >= 2 && digit_cell_count(row) == 0)
}

/// Whether the first row labels every column and holds no digit, as a column header row does.
///
/// When the first row with enough digit cells sits deeper than the header can reach, the rows in
/// between are body rows (section labels, wrapped descriptions), not more header rows: a
/// complete label row above them is the whole header (the `Security | Shares | Value` row of
/// pb_fqr-retail-blackrock-global-allocation-fund-inc_page8). ~keep
fn starts_with_complete_label_row(table: &[Vec<String>]) -> bool {
    table.first().is_some_and(|row| {
        !row.is_empty() && row.iter().all(|cell| !cell.trim().is_empty()) && digit_cell_count(row) == 0
    })
}

fn cell_has_digit(cell: &str) -> bool {
    cell.chars().any(|character| character.is_ascii_digit())
}

fn looks_like_multiline_numeric_header(header: &[String], continuation_rows: &[Vec<String>]) -> bool {
    let filled_header_cells = header.iter().filter(|cell| !cell.trim().is_empty()).count();
    let multiword_labels = header
        .iter()
        .filter(|cell| {
            let text = cell.trim();
            text.split_whitespace().count() >= 2 && text.chars().any(char::is_alphabetic)
        })
        .count();
    let continuation_cells: Vec<&str> = continuation_rows
        .iter()
        .flat_map(|row| row.iter())
        .map(|cell| cell.trim())
        .filter(|cell| !cell.is_empty())
        .collect();
    let has_parenthesized_unit = continuation_cells
        .iter()
        .any(|cell| cell.starts_with('(') && cell.contains(')'));

    !continuation_rows.is_empty()
        && multiword_labels >= 2
        && continuation_cells.len() < filled_header_cells
        && has_parenthesized_unit
}

fn digit_cell_count(row: &[String]) -> usize {
    row.iter()
        .filter(|cell| cell.chars().any(|character| character.is_ascii_digit()))
        .count()
}

/// A numbered year header is digit-bearing but still belongs above the first numeric data row.
/// Recognizing the complete row avoids treating `Year 1` through `Year 6` as data when a title
/// precedes it, while a mixed data row cannot satisfy the all-cells condition. ~keep
fn row_reads_as_year_header(row: &[String]) -> bool {
    let populated: Vec<&str> = row
        .iter()
        .map(|cell| cell.trim())
        .filter(|cell| !cell.is_empty())
        .collect();
    populated.len() >= 2
        && populated.iter().all(|cell| {
            cell.strip_prefix("Year ")
                .is_some_and(|number| !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()))
        })
}

/// Whether the first row holds column labels over values. Period labels that carry digits
/// (`Metric | FY 2021 | FY 2022`) count as numeric cells, so such a row looks like data. ~keep
pub(crate) fn first_row_heads_the_values_below(table: &[Vec<String>]) -> bool {
    let [first, second, ..] = table else {
        return false;
    };
    let (Some((corner, labels)), Some((_, values))) = (first.split_first(), second.split_first()) else {
        return false;
    };
    !corner.chars().any(|character| character.is_ascii_digit()) && row_reads_as_structural_period_header(labels, values)
}

/// A neutral period-header row is identified by its relationship to the first amount row, not by
/// English wording: each short populated label occupies a column whose next cell is numeric,
/// while none of the labels has amount syntax. Word labels cover quarters and localized periods;
/// all-digit labels must either form a consecutive four-digit year sequence or precede explicit
/// amount syntax so an ordinary integer data row cannot masquerade as a header. ~keep
fn row_reads_as_structural_period_header(row: &[String], next: &[String]) -> bool {
    let populated: Vec<(usize, &str)> = row
        .iter()
        .enumerate()
        .map(|(column, cell)| (column, cell.trim()))
        .filter(|(_, cell)| !cell.is_empty())
        .collect();

    let labels_are_words = populated.iter().all(|(_, cell)| cell.chars().any(char::is_alphabetic));
    let labels_are_bare_years = populated
        .iter()
        .all(|(_, cell)| cell.len() == 4 && cell.bytes().all(|byte| byte.is_ascii_digit()));
    let labels_are_consecutive_years = labels_are_bare_years
        && populated.windows(2).all(|pair| {
            let left = pair[0].1.parse::<u16>().ok();
            let right = pair[1].1.parse::<u16>().ok();
            left.zip(right).is_some_and(|(left, right)| right == left + 1)
        });
    let next_cells_are_values = populated
        .iter()
        .all(|(column, _)| next.get(*column).is_some_and(|cell| is_numeric_value_cell(cell.trim())));

    populated.len() >= 2
        && populated.iter().all(|(_, cell)| {
            cell.chars().count() <= 24 && cell.split_whitespace().count() <= 3 && !cell_has_amount_syntax(cell)
        })
        && (labels_are_words || labels_are_bare_years)
        && next_cells_are_values
        && (!labels_are_bare_years
            || labels_are_consecutive_years
            || populated.iter().all(|(column, _)| {
                next.get(*column)
                    .is_some_and(|cell| cell_has_amount_syntax(cell.trim()))
            }))
}

fn cell_has_amount_syntax(cell: &str) -> bool {
    cell.chars().any(|character| character.is_ascii_digit())
        && cell.chars().any(|character| {
            matches!(
                character,
                ',' | '.' | '+' | '-' | '\u{2212}' | '$' | '€' | '£' | '(' | ')'
            )
        })
}

fn row_shapes_match(left: &[String], right: &[String]) -> bool {
    let column_count = left.len().max(right.len());
    let mut occupied_union = 0usize;
    let mut occupied_intersection = 0usize;
    for column in 0..column_count {
        let left_filled = left.get(column).is_some_and(|cell| !cell.trim().is_empty());
        let right_filled = right.get(column).is_some_and(|cell| !cell.trim().is_empty());
        occupied_union += usize::from(left_filled || right_filled);
        occupied_intersection += usize::from(left_filled && right_filled);
    }
    occupied_union > 0
        && occupied_intersection.saturating_mul(100) >= occupied_union.saturating_mul(ROW_SHAPE_MIN_OVERLAP_PERCENT)
}

/// Remove one empty-header interior track that only catches a stray word in a
/// large, otherwise dense layout-guided table. Such tracks arise when a footer
/// word has an x-position that does not occur in the table body.
fn prune_spurious_interior_column(
    table: &mut [Vec<String>],
    layout_guided: bool,
    column_positions: Option<&mut Vec<u32>>,
) -> bool {
    let Some(header) = table.first() else {
        return false;
    };
    let column_count = header.len();
    let data_row_count = table.len().saturating_sub(1);
    if !layout_guided || column_count < SPURIOUS_COLUMN_MIN_COLUMNS || data_row_count < SPURIOUS_COLUMN_MIN_DATA_ROWS {
        return false;
    }

    let candidates: Vec<usize> = (1..column_count - 1)
        .filter(|&column| header[column].trim().is_empty())
        .filter(|&column| {
            let populated_rows: Vec<usize> = table[1..]
                .iter()
                .enumerate()
                .filter_map(|(index, row)| {
                    row.get(column)
                        .is_some_and(|cell| !cell.trim().is_empty())
                        .then_some(index)
                })
                .collect();
            populated_rows.as_slice() == [data_row_count - 1]
                && table.last().is_some_and(|row| looks_like_footer_row(row))
        })
        .collect();
    let [column] = candidates.as_slice() else {
        return false;
    };

    let retained_cells = data_row_count.saturating_mul(column_count - 1);
    let retained_filled = table[1..]
        .iter()
        .flat_map(|row| row.iter().enumerate())
        .filter(|(index, cell)| *index != *column && !cell.trim().is_empty())
        .count();
    if retained_cells == 0
        || retained_filled.saturating_mul(100)
            < retained_cells.saturating_mul(SPURIOUS_COLUMN_MIN_RETAINED_DENSITY_PERCENT)
    {
        return false;
    }

    merge_interior_column(table, *column);
    drop_column_position(column_positions, *column);
    true
}

fn looks_like_footer_row(row: &[String]) -> bool {
    let non_empty: Vec<&str> = row
        .iter()
        .map(|cell| cell.trim())
        .filter(|cell| !cell.is_empty())
        .collect();
    if non_empty.len() < 2 || !non_empty.iter().any(|cell| cell.split_whitespace().count() >= 2) {
        return false;
    }
    let text = non_empty.join(" ");
    let alphanumeric = text.chars().filter(|character| character.is_alphanumeric()).count();
    let alphabetic = text.chars().filter(|character| character.is_alphabetic()).count();
    alphanumeric > 0 && alphabetic.saturating_mul(100) >= alphanumeric.saturating_mul(FOOTER_MIN_ALPHA_PERCENT)
}

fn merge_interior_column(table: &mut [Vec<String>], column: usize) {
    let left_occupancy = table[1..]
        .iter()
        .filter(|row| row.get(column - 1).is_some_and(|cell| !cell.trim().is_empty()))
        .count();
    let right_occupancy = table[1..]
        .iter()
        .filter(|row| row.get(column + 1).is_some_and(|cell| !cell.trim().is_empty()))
        .count();
    let merge_right = right_occupancy >= left_occupancy;

    for row in table {
        let text = row.remove(column).trim().to_string();
        if text.is_empty() {
            continue;
        }
        let target = if merge_right { column } else { column - 1 };
        let existing = row[target].trim();
        row[target] = if existing.is_empty() {
            text
        } else if merge_right {
            format!("{text} {existing}")
        } else {
            format!("{existing} {text}")
        };
    }
}

/// Whether an OCR-path (`!layout_guided`) column counts as "mostly empty", under the exact
/// same ratio the column-sparsity rejection gate applies just after
/// [`fold_sparse_label_tail_columns_left`] runs. Kept as one function so the fold's eligibility bar
/// and the rejection bar can never drift apart (xberg-io/xberg#1797).
fn column_is_sparse_for_ocr(empty_count: usize, data_row_count: usize) -> bool {
    empty_count * 4 > data_row_count * 3
}

/// Count the trimmed data characters in one column, excluding the header row. Keeping these
/// counts beside the fold loop avoids rescanning the complete grid once per column. ~keep
fn column_data_char_count(table: &[Vec<String>], column: usize) -> usize {
    table[1..]
        .iter()
        .map(|row| row.get(column).map_or(0, |cell| cell.trim().len()))
        .sum()
}

/// Whether the populated data cells of `column` are values ([`crate::table_core::is_cell_value_text`])
/// by majority. A column is the kind of cell most of its cells are, as `table_core`'s column
/// fold reads its tracks: a scanned value column carries the odd token OCR read from a rule. ~keep
fn column_reads_as_values(table: &[Vec<String>], column: usize) -> bool {
    let populated: Vec<&str> = table[1..]
        .iter()
        .filter_map(|row| row.get(column))
        .map(|cell| cell.trim())
        .filter(|cell| !cell.is_empty())
        .collect();
    let values = populated
        .iter()
        .filter(|cell| crate::table_core::is_cell_value_text(cell))
        .count();
    values > populated.len() - values
}

/// Whether two data columns never both contain text in the same row. Digit-width drift splits one
/// logical value between tracks; coexisting values prove that the tracks are distinct. ~keep
fn columns_are_row_disjoint(table: &[Vec<String>], left: usize, right: usize) -> bool {
    table[1..].iter().all(|row| {
        let left_empty = row.get(left).is_none_or(|cell| cell.trim().is_empty());
        let right_empty = row.get(right).is_none_or(|cell| cell.trim().is_empty());
        left_empty || right_empty
    })
}

/// Whether an OCR-path (`!layout_guided`) column reads as a stray fragment rather than a column:
/// it holds under 15% of the grid's data characters and is empty in more than half of the data
/// rows (xberg-io/xberg#1649). The `content_asymmetry_sparse_column` gate rejects the whole table
/// over such a column when it has no header. When the column and its left neighbour both hold
/// values without coexisting in one row, the fold loop in `post_process_table_inner` folds it into
/// that neighbour first, as [`column_is_sparse_for_ocr`] pairs that loop with the `column_sparsity`
/// gate: that is an amount column OCR split by digit width, and the fold bar alone sat above this
/// gate's bar, so a correct row merge elsewhere in the grid moved such a column from "nearly empty,
/// folded" to "half empty, rejected" and the whole table fell back to plain text. One function
/// keeps the fold's bar and the gate's bar from drifting apart. ~keep
fn column_is_a_sparse_fragment_for_ocr(
    column_chars: usize,
    total_chars: usize,
    empty_count: usize,
    data_row_count: usize,
) -> bool {
    if total_chars == 0 || data_row_count == 0 {
        return false;
    }
    let char_share = column_chars as f64 / total_chars as f64;
    let empty_ratio = empty_count as f64 / data_row_count as f64;
    char_share < 0.15 && empty_ratio > 0.5
}

/// Whether `cell` reads as label/word content -- as opposed to a numeric/currency amount
/// fragment, which a digit-width drift split ([`crate::table_core::merge_disjoint_numeric_columns`]'s
/// target) would produce. Requiring an alphabetic character is the logical inverse of the
/// crate-private `table_core::looks_like_amount`'s narrow amount charset (any letter already
/// disqualifies a cell from that charset), spelled out directly so an ambiguous cell that is
/// neither clearly a word nor clearly a number (e.g. a lone "-") is excluded from
/// [`fold_sparse_label_tail_columns_left`] rather than assumed eligible.
fn is_word_label_cell(cell: &str) -> bool {
    cell.chars().any(|ch| ch.is_alphabetic())
}

fn is_short_label_number(cell: &str) -> bool {
    let bytes = cell.trim().as_bytes();
    !bytes.is_empty() && bytes.len() <= 3 && bytes.iter().all(u8::is_ascii_digit)
}

fn numbered_label_stem<'a>(left: &'a str, tail: &str) -> Option<&'a str> {
    let left = left.trim();
    let stem = if tail.trim().is_empty() {
        let (stem, number) = left.rsplit_once(' ')?;
        is_short_label_number(number).then_some(stem.trim())?
    } else {
        if !is_short_label_number(tail) || left.chars().any(|character| character.is_ascii_digit()) {
            return None;
        }
        left
    };
    (!stem.is_empty() && stem.chars().any(|character| character.is_alphabetic())).then_some(stem)
}

/// Whether a numeric column is the split-off number in one repeated `word + number` row-label
/// pattern. Requiring every row to resolve to the same stem distinguishes `Item | 1` from a real
/// integer column beside varied labels. ~keep
fn is_numbered_label_tail(table: &[Vec<String>], column: usize) -> bool {
    let data_rows = &table[1..];
    if column == 0 {
        return false;
    }
    let mut expected_stem: Option<&str> = None;
    for row in data_rows {
        let Some(left) = row.get(column - 1) else {
            return false;
        };
        let tail = row.get(column).map_or("", String::as_str);
        let Some(stem) = numbered_label_stem(left, tail) else {
            return false;
        };
        if expected_stem.is_some_and(|expected| !expected.eq_ignore_ascii_case(stem)) {
            return false;
        }
        expected_stem = Some(stem);
    }
    expected_stem.is_some()
}

/// Fold column `column` into column `column - 1` in place, space-joining whichever of the two
/// cells in each row are non-empty (order preserved: left cell's text first). Unlike
/// [`merge_interior_column`]'s either/or merge (built for columns that are known to be
/// mutually exclusive per row), a split-label fold routinely has content on BOTH sides in the
/// one row that split (the label's first word-group in `column - 1`, its second word-group in
/// `column`), so both must be concatenated rather than one replacing the other.
fn fold_column_into_left_neighbor(table: &mut [Vec<String>], column: usize) {
    for row in table.iter_mut() {
        let text = row.remove(column);
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        let left = row[column - 1].trim();
        row[column - 1] = if left.is_empty() {
            trimmed.to_string()
        } else {
            format!("{left} {trimmed}")
        };
    }
}

/// Fold an un-headed, mostly-empty row-label tail into its left neighbour (#1797, #1928).
///
/// A row label that OCR splits across a horizontal gap wider than
/// `CELL_MERGE_GAP_HEIGHT_RATIO * median word height` (e.g. "ENDING FUND BALANCE" splitting
/// into "ENDING" + "FUND BALANCE") mints its own column in
/// `group_words_into_cell_tokens`/`detect_columns` that is empty in every other data row. The
/// column-sparsity gate that runs immediately after this function then rejects the ENTIRE
/// table over that one artifact column, even though every other column is well-formed.
/// Folding it into its left neighbour before that gate runs recovers the table without
/// weakening the gate for a genuinely malformed grid.
///
/// Word tails mirror the column-sparsity gate's own bar exactly
/// ([`column_is_sparse_for_ocr`]). Additional guards keep both paths narrow:
/// - the column has no header label of its own (a legitimately sparse HEADED column, e.g. a
///   bank statement's "DEPOSIT", must not be folded away -- mirrors the same rule the
///   sparsity gate and `prune_spurious_interior_column` both already apply);
/// - every non-empty cell reads as a word, or every row resolves to one repeated numbered-label
///   stem such as `Item | 1`. A numeric or amount column beside varied labels stays separate.
///
/// Column 0 is never eligible (no left neighbour to fold into), which is what keeps
/// xberg-io/xberg#1570's numbered-list column 0 out of this fold's reach. Runs only for
/// `!layout_guided`: the `layout_guided` path already has `prune_spurious_interior_column` for
/// its own narrower stray-column shape.
fn fold_sparse_label_tail_columns_left(table: &mut [Vec<String>], mut column_positions: Option<&mut Vec<u32>>) {
    let Some(header) = table.first() else {
        return;
    };
    let data_row_count = table.len().saturating_sub(1);
    if header.len() < 2 || data_row_count == 0 {
        return;
    }

    let mut column = 1;
    while column < table[0].len() {
        let header_has_label = table[0].get(column).is_some_and(|cell| !cell.trim().is_empty());
        let non_empty_cells: Vec<String> = table[1..]
            .iter()
            .filter_map(|row| row.get(column).map(|cell| cell.trim().to_string()))
            .filter(|cell| !cell.is_empty())
            .collect();
        let empty_count = data_row_count - non_empty_cells.len();
        let word_tail = non_empty_cells.iter().all(|cell| is_word_label_cell(cell));
        let numbered_tail = is_numbered_label_tail(table, column);
        let eligible = !header_has_label
            && !non_empty_cells.is_empty()
            && ((column_is_sparse_for_ocr(empty_count, data_row_count) && word_tail) || numbered_tail);

        if eligible {
            fold_column_into_left_neighbor(table, column);
            drop_column_position(column_positions.as_deref_mut(), column);
        } else {
            column += 1;
        }
    }
}

/// Minimum non-empty cells for [`looks_like_shredded_prose_row`] to consider a
/// row "densely filled" rather than a sparse real table row.
const SHREDDED_PROSE_MIN_FILLED_CELLS: usize = 4;
/// A shredded-prose cell averages this many words or fewer (unlike
/// `PROSE_WORDS_PER_CELL`'s phrase-per-cell prose, single-word cells here are
/// the row-shredding signal).
const SHREDDED_PROSE_MAX_AVG_WORDS_PER_CELL: f64 = 2.5;
/// Minimum concatenated row text length for [`looks_like_shredded_prose_row`]
/// to consider a row substantial enough to be a real clause rather than a
/// handful of short table values.
const SHREDDED_PROSE_MIN_ROW_TEXT_LEN: usize = 30;

/// Decide whether a single data row reads as one clause of a word-shredded,
/// semicolon-delimited prose list rather than genuine table data: most of the
/// row's columns are filled (a real table row from a word-wrapped table
/// fragment leaves many columns empty; a shredded sentence naturally
/// populates almost every column), the cells average few words each (mirrors
/// the one-word-per-cell splitting), the row reads as a substantial run of
/// text, and it ends on clause-terminal punctuation.
fn looks_like_shredded_prose_row(row: &[String], num_cols: usize) -> bool {
    let cells: Vec<&str> = row.iter().map(|c| c.trim()).filter(|c| !c.is_empty()).collect();
    if cells.len() < SHREDDED_PROSE_MIN_FILLED_CELLS {
        return false;
    }
    if num_cols == 0 || (cells.len() as f64) <= num_cols as f64 * 0.5 {
        return false;
    }

    let concatenated_len: usize = cells.iter().map(|c| c.len()).sum();
    if concatenated_len < SHREDDED_PROSE_MIN_ROW_TEXT_LEN {
        return false;
    }

    let total_words: usize = cells.iter().map(|c| c.split_whitespace().count()).sum();
    let avg_words = total_words as f64 / cells.len() as f64;
    if avg_words > SHREDDED_PROSE_MAX_AVG_WORDS_PER_CELL {
        return false;
    }

    cells
        .last()
        .is_some_and(|last| matches!(last.chars().last(), Some(';' | ':' | '.' | ',')))
}

/// Decide whether a many-row narrow grid is prose laid out in columns rather than a real table.
/// The signal is words-per-cell among rows that populate at least two columns: a table cell holds
/// a value (a number, a code, a short label), while columned prose fills each cell with a phrase.
/// Ignoring singleton rows lets this catch alternating newsletter columns without rejecting a
/// sparse scalar table merely because it has many rows (xberg-io/xberg#1223). A column holding a
/// numeric value (`is_numeric_value_cell`: digits at least half of its letters and digits) in more
/// than half of the eligible rows exempts the grid: columned prose does not carry a number down its
/// rows, while a wordy table (descriptions beside an amount) does. ~keep
fn looks_like_prose_in_columns(data_rows: &[Vec<String>], num_cols: usize) -> bool {
    /// A cell averaging this many words or more reads as a phrase, not a value.
    const PROSE_WORDS_PER_CELL: f64 = 4.0;

    if num_cols < 2 {
        return false;
    }
    let mut prose_rows = 0usize;
    let mut eligible_rows = 0usize;
    let mut value_cells_per_column = vec![0usize; num_cols];
    for row in data_rows {
        let cells: Vec<&str> = row.iter().map(|c| c.trim()).filter(|c| !c.is_empty()).collect();
        if cells.len() < 2 {
            continue;
        }
        let total_len: usize = cells.iter().map(|c| c.len()).sum();
        if total_len < 15 {
            continue;
        }
        eligible_rows += 1;
        for (count, cell) in value_cells_per_column.iter_mut().zip(row) {
            if is_numeric_value_cell(cell.trim()) {
                *count += 1;
            }
        }
        let total_words: usize = cells.iter().map(|c| c.split_whitespace().count()).sum();
        let avg_words = total_words as f64 / cells.len() as f64;
        if avg_words >= PROSE_WORDS_PER_CELL {
            prose_rows += 1;
        }
    }
    let has_value_column = value_cells_per_column.iter().any(|&count| count * 2 > eligible_rows);
    eligible_rows >= 3 && !has_value_column && prose_rows * 2 > eligible_rows
}

/// A cell containing at least one alphabetic run but not itself a numeric value.
/// Word cells are the signal of wrapped prose (as opposed to numeric table data)
/// when the grid's cells are too thin to average four words.
fn is_word_cell(cell: &str) -> bool {
    !is_numeric_value_cell(cell) && cell.chars().any(|c| c.is_alphabetic())
}

/// Decide whether a 1–2 data-row grid is really a wrapped-prose passage split
/// across columns rather than a genuine short table. This closes the short-grid
/// hole where the ≥3-row alpha guard, the ≥4-row uniformity/vocabulary guards,
/// and the shredded-prose branch (which demands *every* row end on clause-
/// terminal punctuation) all miss it, so it reaches `return true` and is
/// fabricated as a table (xberg-io/xberg#36).
///
/// Two prose shapes are detected, both applied per row:
/// - **phrase-per-cell** — cells average ≥ `PROSE_WORDS_PER_CELL` words and the
///   row is alphabetic (`alpha_ratio > 0.8`): columns of full phrases (a 2–5
///   column reflow of body text).
/// - **wide-shredded** — a wide row (≥ `MIN_SHREDDED_WORD_CELLS` filled cells)
///   of thin cells (≤ 2.5 words each) that are mostly word cells: a single
///   prose line chopped into one-or-two-word columns (the multi-column academic
///   misparse, e.g. arxiv 0903.1810).
///
/// Genuine short tables survive via a numeric-**fraction** exemption: a real
/// numeric table is mostly value cells, whereas prose that merely contains an
/// equation or a stray number is not. Requiring *every* eligible row to read as
/// prose is deliberately conservative — at 1–2 rows there is no cross-row
/// evidence to average over.
fn looks_like_short_columned_prose(data_rows: &[Vec<String>], num_cols: usize) -> bool {
    /// A cell averaging this many words or more reads as a phrase, not a value.
    /// Mirrors `PROSE_WORDS_PER_CELL` in [`looks_like_prose_in_columns`].
    const SHORT_PROSE_WORDS_PER_CELL: f64 = 4.0;
    /// Above this alphabetic+whitespace fraction a phrase row reads as prose.
    /// Mirrors the alpha-ratio cutoff in [`is_well_formed_table`].
    const SHORT_PROSE_ALPHA_RATIO: f64 = 0.8;
    /// Minimum concatenated row text length to be eligible. Mirrors the 15-char
    /// floor in [`looks_like_prose_in_columns`].
    const SHORT_PROSE_MIN_CONCAT_LEN: usize = 15;
    /// A numeric-value cell fraction at or above this keeps the grid: a genuine
    /// short table is mostly values; prose with an incidental number is not.
    const SHORT_PROSE_NUMERIC_EXEMPT_PERCENT: usize = 30;
    /// A shredded row needs at least this many filled cells — narrow grids are
    /// left to the phrase-per-cell shape so 2-column key/value stays a table.
    const MIN_SHREDDED_WORD_CELLS: usize = 4;
    /// A shredded row's cells average at most this many words (one-or-two-word
    /// fragments). Mirrors `SHREDDED_PROSE_MAX_AVG_WORDS_PER_CELL`.
    const SHREDDED_MAX_AVG_WORDS: f64 = 2.5;
    /// At least this fraction of a shredded row's filled cells must be word
    /// cells (not numbers) for it to read as prose rather than a numeric row.
    const SHREDDED_MIN_WORD_CELL_FRACTION: f64 = 0.6;

    if num_cols < 2 {
        return false;
    }

    let mut filled_cells = 0usize;
    let mut numeric_value_cells = 0usize;
    for row in data_rows {
        for cell in row {
            let trimmed = cell.trim();
            if trimmed.is_empty() {
                continue;
            }
            filled_cells += 1;
            if is_numeric_value_cell(trimmed) {
                numeric_value_cells += 1;
            }
        }
    }
    if filled_cells == 0 {
        return false;
    }
    if numeric_value_cells * 100 >= filled_cells * SHORT_PROSE_NUMERIC_EXEMPT_PERCENT {
        return false;
    }

    let mut eligible_rows = 0usize;
    let mut prose_rows = 0usize;
    for row in data_rows {
        let cells: Vec<&str> = row.iter().map(|c| c.trim()).filter(|c| !c.is_empty()).collect();
        if cells.len() < 2 {
            continue;
        }
        let concatenated = cells.join(" ");
        if concatenated.len() < SHORT_PROSE_MIN_CONCAT_LEN {
            continue;
        }
        eligible_rows += 1;

        let total_words: usize = cells.iter().map(|c| c.split_whitespace().count()).sum();
        let avg_words = total_words as f64 / cells.len() as f64;
        let alpha_ratio = {
            let alpha = concatenated
                .chars()
                .filter(|c| c.is_alphabetic() || c.is_whitespace())
                .count();
            alpha as f64 / concatenated.len() as f64
        };
        let is_phrase_prose = avg_words >= SHORT_PROSE_WORDS_PER_CELL && alpha_ratio > SHORT_PROSE_ALPHA_RATIO;

        let word_cells = cells.iter().filter(|c| is_word_cell(c)).count();
        let is_shredded_prose = cells.len() >= MIN_SHREDDED_WORD_CELLS
            && avg_words <= SHREDDED_MAX_AVG_WORDS
            && word_cells as f64 >= cells.len() as f64 * SHREDDED_MIN_WORD_CELL_FRACTION;

        if is_phrase_prose || is_shredded_prose {
            prose_rows += 1;
        }
    }

    eligible_rows >= 1 && prose_rows * 2 > eligible_rows
}

/// Validate whether a reconstructed table grid represents a well-formed table
/// rather than multi-column prose or a repeated page element.
///
/// Returns `true` if the grid looks like a real table, `false` if it should be
/// rejected and its content emitted as paragraph text instead.
///
/// The checks catch cases the layout model misidentifies as tables:
/// - Multi-column prose split into a grid (detected via row coherence and column uniformity)
/// - Repeated page elements (headers/footers detected as tables on every page)
/// - Low-vocabulary repetitive content (same few words in every row)
pub(crate) fn is_well_formed_table(grid: &[Vec<String>]) -> bool {
    is_well_formed_table_core(grid, false)
}

/// Share of (column boundary, row) pairs whose boundary has a word running
/// across it, above which a rule-less candidate is treated as prose (#1399).
///
/// Deliberately NOT the ~30% the issue proposed. Measured over 147 genuine
/// ruled-table regions from `test_documents/pdf/`, each scored on its own
/// bounding box (the reconstructor only ever sees a pre-segmented region, so
/// scoring whole pages mixes in surrounding prose and inflates the ratio):
/// min 11.9%, median 33.0%, p90 45.6%, max 74.7%. A 30% cut rejects 94 of
/// those 147 real tables; 50% rejects 8; 60% rejects 4. The #1399 prose region
/// scores 65.0%, and every prose page in that document scores 47.8-75.5%, so
/// 60% separates the reported defect from real tables with the least collateral
/// damage this signal can achieve on its own. It is deliberately a weak gate:
/// the ruling-line check below is the load-bearing one. ~keep
const MAX_STRADDLED_BOUNDARY_RATIO: f64 = 0.60;

/// Fewest horizontal rules spanning the candidate's own bbox that count as a
/// producer's table evidence. One rule is what a paragraph above a divider, a
/// boxed note, or a chart axis carries; a table draws a row rule per row.
pub(crate) const MIN_HORIZONTAL_RULES_FOR_ADMISSION: usize = 2;

/// Row-grouping tolerance as a multiple of median word height, matching the
/// value `reconstruct_table` itself uses so both see the same rows.
const STRADDLE_ROW_THRESHOLD_RATIO: f64 = 0.5;

/// Fraction of (column boundary, row) pairs crossed by a word's bounding box.
///
/// A column boundary is the *start* of the next column, not the midpoint
/// between two column positions. [`crate::table_core::reconstruct_table_with_columns`] returns
/// each column's **median left edge**, so a midpoint between two such medians
/// falls inside the left column's own text rather than in the gutter, and any
/// word wider than half the column pitch straddles it — flagging legitimate
/// tables that merely contain one long word.
///
/// Measured per row rather than over the whole region: the issue's definition
/// is that a column boundary is a vertical band of whitespace which holds on
/// every row, so text running across it *on most rows* is what disqualifies it.
/// A single long word on one row is not evidence of prose.
pub(crate) fn straddled_boundary_ratio(region: &[HocrWord], column_positions: &[u32]) -> f64 {
    if column_positions.len() < 2 || region.is_empty() {
        return 0.0;
    }

    let row_positions = crate::table_core::detect_rows(region, STRADDLE_ROW_THRESHOLD_RATIO);
    if row_positions.is_empty() {
        return 0.0;
    }

    let mut rows: Vec<Vec<&HocrWord>> = vec![Vec::new(); row_positions.len()];
    for word in region {
        let y_center = word.y_center() as u32;
        let Some((index, _)) = row_positions
            .iter()
            .enumerate()
            .min_by_key(|&(_, row_y)| row_y.abs_diff(y_center))
        else {
            continue;
        };
        rows[index].push(word);
    }

    let mut total = 0usize;
    let mut straddled = 0usize;
    for &boundary in &column_positions[1..] {
        for row in &rows {
            total += 1;
            if row
                .iter()
                .any(|word| word.left < boundary && word.left.saturating_add(word.width) > boundary)
            {
                straddled += 1;
            }
        }
    }

    if total == 0 {
        return 0.0;
    }
    straddled as f64 / total as f64
}

/// Well-formedness gate for the borderless heuristic path, which is the only
/// caller holding raw word geometry and the page's drawn-rule count.
///
/// Implements the two-signal admission test from xberg-io/xberg#1399, plus the
/// short-region evidence requirement from xberg-io/xberg#1760:
///
/// 1. **Drawn ruling lines (positive).** A region whose own bbox is spanned by
///    at least [`MIN_HORIZONTAL_RULES_FOR_ADMISSION`] horizontal rules had a
///    producer that drew a table, so the candidate is admitted. The reporter's
///    survey found no real table lacking rules, and this is the strong signal —
///    see [`MAX_STRADDLED_BOUNDARY_RATIO`] for why the geometric signal alone
///    cannot carry the decision. The drawn rules also stand in for the
///    uniform-column-length prose test: a rate table's value columns are all the
///    same width, which is exactly the shape that test mistakes for wrapped
///    columnar prose (xberg-io/xberg#3352). A single divider is not evidence: it
///    is the shape a paragraph above a rule has too.
/// 2. **Are the column boundaries actually whitespace (fallback)?** With no
///    rules to go on, test the definition of a column. Continuous prose that
///    merely aligns into column-like x-buckets has words running across those
///    boundaries on most rows; a real borderless table does not, because its
///    cells do not overlap.
/// 3. **Is there anything left to judge it by?** Both of the prose-flow tests in
///    [`post_process_table_inner`] need four or more rows to fire, so a shorter
///    candidate has passed them only because they never ran. See
///    [`short_grid_has_positive_table_evidence`], which is tested before signal 1
///    because signal 1 is region-scoped, not row-scoped.
///
/// This narrows acceptance relative to [`is_well_formed_table`]: a rule-less
/// candidate additionally faces the straddled-boundary test, and the ruled
/// branch replaces the column-length guard with rule evidence.
pub(crate) fn is_well_formed_borderless_table(
    grid: &[Vec<String>],
    region: &[HocrWord],
    column_positions: &[u32],
    horizontal_rules: usize,
) -> bool {
    let ruled = horizontal_rules >= MIN_HORIZONTAL_RULES_FOR_ADMISSION;
    let well_formed = if ruled {
        is_well_formed_table_core(grid, true)
    } else {
        is_well_formed_table(grid)
    };
    if !well_formed {
        return false;
    }
    if !short_grid_has_positive_table_evidence(grid) && !rules_every_row(grid, horizontal_rules) {
        tracing::debug!(
            target: "xberg::table_reconstruct",
            reason = "short_grid_without_table_evidence",
            rows = grid.len(),
            min_rows = MIN_ROWS_FOR_PROSE_FLOW_TESTS,
            horizontal_rules,
            "is_well_formed_table: rejected table"
        );
        return false;
    }
    if looks_like_numbered_reference_list(grid)
        || looks_like_bulleted_list(grid)
        || looks_like_side_by_side_bullet_columns(grid)
    {
        tracing::debug!(
            target: "xberg::table_reconstruct",
            reason = "reference_or_bulleted_list",
            rows = grid.len(),
            "is_well_formed_table: rejected table"
        );
        return false;
    }
    if ruled {
        return true;
    }
    let straddled = straddled_boundary_ratio(region, column_positions);
    if straddled >= MAX_STRADDLED_BOUNDARY_RATIO {
        tracing::debug!(
            target: "xberg::table_reconstruct",
            reason = "straddled_column_boundaries",
            straddled,
            limit = MAX_STRADDLED_BOUNDARY_RATIO,
            horizontal_rules,
            "is_well_formed_table: rejected table"
        );
    }
    straddled < MAX_STRADDLED_BOUNDARY_RATIO
}

/// Fewest rows a candidate must open with a bullet before it reads as a list.
const BULLETED_LIST_MIN_ROWS: usize = 3;

/// A bulleted list whose items wrap or carry a trailing qualifier: every row opens with a
/// bullet or a dash and a word, and no cell holds a figure. 3562713 set a nested list of
/// association types (`– has_many`, `– has_one :through`) with the qualifiers aligned in a
/// second column, and it was admitted as a table. A table that indents its row labels with
/// dashes still reports figures, which keeps it a table. ~keep
fn looks_like_bulleted_list(grid: &[Vec<String>]) -> bool {
    let rows: Vec<&Vec<String>> = grid
        .iter()
        .filter(|row| row.iter().any(|cell| !cell.trim().is_empty()))
        .collect();
    rows.len() >= BULLETED_LIST_MIN_ROWS
        && rows.iter().all(|row| {
            row.iter()
                .map(|cell| cell.trim())
                .find(|cell| !cell.is_empty())
                .is_some_and(opens_bulleted_item)
        })
        && !rows
            .iter()
            .flat_map(|row| row.iter())
            .any(|cell| cell.chars().any(|character| character.is_ascii_digit()))
}

/// Whether a cell opens with a bullet or dash list marker followed by a word. Repeated
/// markers are one nested item: a sub-list sets `– – Sjögren` under its parent bullet. A
/// marker touching a word (`-word`) is prose punctuation, not a list marker. ~keep
pub(crate) fn opens_bulleted_item(cell: &str) -> bool {
    let mut rest = cell.trim_start();
    loop {
        let Some(marker) = rest.chars().next() else {
            return false;
        };
        let is_marker =
            crate::pdf::structure::is_bullet_glyph(marker) || matches!(marker, '-' | '\u{2013}' | '\u{2014}');
        if !is_marker {
            return false;
        }
        let after = &rest[marker.len_utf8()..];
        if after.starts_with(char::is_whitespace) {
            rest = after.trim_start();
            if rest.starts_with(char::is_alphabetic) {
                return true;
            }
            continue;
        }
        if after.chars().next().is_some_and(|character| {
            crate::pdf::structure::is_bullet_glyph(character) || matches!(character, '-' | '\u{2013}' | '\u{2014}')
        }) {
            rest = after;
            continue;
        }
        return false;
    }
}

/// Fewest filled cells a bullet-list column must carry before it counts as a list column.
const BULLET_COLUMN_MIN_LINES: usize = 3;
/// Share of a column's filled cells that must open a bulleted item, in percent.
const BULLET_COLUMN_MIN_BULLET_PERCENT: usize = 50;

/// Three or more columns of independent bullet lists set side by side: the columns of a table
/// shape, but each list runs down its own column and row-wise cells merge unrelated items. A
/// table that indents figures behind bullets is numeric and stays a table. ~keep
fn looks_like_side_by_side_bullet_columns(grid: &[Vec<String>]) -> bool {
    let rows: Vec<&Vec<String>> = grid
        .iter()
        .filter(|row| row.iter().any(|cell| !cell.trim().is_empty()))
        .collect();
    if rows.len() < BULLETED_LIST_MIN_ROWS {
        return false;
    }
    let columns = grid.iter().map(Vec::len).max().unwrap_or(0);
    let bullet_columns = (0..columns)
        .filter(|&column| {
            let cells: Vec<&str> = rows
                .iter()
                .filter_map(|row| row.get(column))
                .map(|cell| cell.trim())
                .filter(|cell| !cell.is_empty())
                .collect();
            let bullets = cells.iter().filter(|cell| opens_bulleted_item(cell)).count();
            cells.len() >= BULLET_COLUMN_MIN_LINES
                && bullets >= BULLET_COLUMN_MIN_LINES
                && bullets * 100 >= cells.len() * BULLET_COLUMN_MIN_BULLET_PERCENT
        })
        .count();
    bullet_columns >= 2
        && !rows
            .iter()
            .flat_map(|row| row.iter())
            .any(|cell| is_numeric_value_cell(cell.trim()))
}

/// Fewest rows, and smallest percentage of rows, that open a numbered bibliography entry
/// before a candidate reads as a reference list. A two-column bibliography's entries wrap
/// and contain years, volumes and pages, which the prose statistics read as table cells;
/// on the benchmark corpus such lists were admitted as tables (1001.1811 p6, 1401.4991 p4)
/// while no genuine table had a cell opening an entry. ~keep
const REFERENCE_LIST_MIN_ENTRY_ROWS: usize = 3;
const REFERENCE_LIST_MIN_ENTRY_ROW_PERCENT: usize = 25;

fn looks_like_numbered_reference_list(grid: &[Vec<String>]) -> bool {
    let entries = grid
        .iter()
        .filter(|row| row.iter().any(|cell| opens_numbered_reference(cell)))
        .count();
    entries >= REFERENCE_LIST_MIN_ENTRY_ROWS
        && entries.saturating_mul(100) >= grid.len().saturating_mul(REFERENCE_LIST_MIN_ENTRY_ROW_PERCENT)
}

/// `[12] A. Author, ...`: a bracketed entry number followed by entry text. A bare `[12]`
/// is a citation in a table's reference column, not an entry, and does not count.
fn opens_numbered_reference(cell: &str) -> bool {
    let Some(rest) = cell.trim_start().strip_prefix('[') else {
        return false;
    };
    let Some((number, text)) = rest.split_once(']') else {
        return false;
    };
    (1..=3).contains(&number.len())
        && number.bytes().all(|byte| byte.is_ascii_digit())
        && text.starts_with(char::is_whitespace)
        && text.trim_start().starts_with(char::is_alphabetic)
        && text.split_whitespace().nth(1).is_some()
}

/// Rows a candidate must have before [`post_process_table_inner`]'s prose tests
/// can say anything about it: `column_text_flow` needs three data rows with both
/// of the first two columns filled, and `row_continuation_flow` needs more than
/// three rows in total. A three-row grid clears neither bar.
const MIN_ROWS_FOR_PROSE_FLOW_TESTS: usize = 4;

/// Longest a header cell may be and still read as a column label rather than a
/// line of prose that happens to have landed in the grid's top row.
const LABEL_HEADER_MAX_WORDS: usize = 3;
const LABEL_HEADER_MAX_CHARS: usize = 30;

/// Third signal of the borderless admission test (xberg-io/xberg#1760).
///
/// A region too short for the prose tests above has been judged by nothing: two
/// text columns of a page, clipped to a few lines by a region cut, reach this
/// point with every statistical guard satisfied and no flow signal able to fire.
/// Below [`MIN_ROWS_FOR_PROSE_FLOW_TESTS`], require something that positively
/// says "table" rather than merely failing to say "prose": numeric value cells
/// ([`is_predominantly_numeric_short_grid`] is the established measure of them,
/// and the only one with no row or column floor of its own) or a row of column
/// labels.
///
/// Tested ahead of the page's drawn-rule count rather than behind it. Signal 1
/// is page-scoped, so on a paper whose real table is ruled it admits every other
/// short region on that page too -- which is how a three-row band of shredded
/// prose on `embedded_images_tables.pdf` reached the output. A rule drawn for a
/// different table says nothing about this region. ~keep
fn short_grid_has_positive_table_evidence(grid: &[Vec<String>]) -> bool {
    grid.len() >= MIN_ROWS_FOR_PROSE_FLOW_TESTS
        || is_predominantly_numeric_short_grid(grid)
        || has_label_like_header_row(grid)
}

/// Whether the candidate's own rules outnumber its rows, so at least one rule falls between
/// every pair of rows as well as above and below them. Region rule counts are credited to the
/// nearest candidate only, so a rule drawn for another table cannot supply them; a box around a
/// short prose block carries two rules whatever its row count and is not enough. pdfa_001's
/// form table (a header band over two rows of boxed fields) has five against three rows.
fn rules_every_row(grid: &[Vec<String>], horizontal_rules: usize) -> bool {
    horizontal_rules > grid.len()
}

/// Whether every column of the grid carries a short header label of its own.
/// A genuine short borderless table names its columns; prose bucketed into a
/// grid has a sentence fragment in its top row instead.
fn has_label_like_header_row(grid: &[Vec<String>]) -> bool {
    let Some(header) = grid.first() else {
        return false;
    };
    !header.is_empty()
        && header.iter().all(|cell| {
            let trimmed = cell.trim();
            !trimmed.is_empty()
                && trimmed.split_whitespace().count() <= LABEL_HEADER_MAX_WORDS
                && trimmed.chars().count() <= LABEL_HEADER_MAX_CHARS
        })
}

/// Core well-formedness check. `skip_columnar_prose_guard` drops only the
/// uniform-column-length prose heuristic, for callers that have already vetted
/// the region's columnar structure geometrically (the #1319 text-heavy geometric
/// fallback). A genuine key-value grid has regular, short column lengths that
/// this heuristic mistakes for wrapped columnar prose; every other structural
/// guard (empty-cell fraction, shredded-row, alpha-ratio, unique-word, and
/// header-duplication checks) still applies.
pub(crate) fn is_well_formed_table_core(grid: &[Vec<String>], skip_columnar_prose_guard: bool) -> bool {
    is_well_formed_table_inner(grid, skip_columnar_prose_guard, false)
}

/// Admission for a borderless definition grid: short labels against a value or
/// word, every row, over repeated column tracks.
///
/// The caller established the shape from both text and geometry
/// (`native::table::definition_grid`), so the two prose statistics calibrated
/// for wide multi-column tables — an alphabetic sentence ratio and a
/// low-vocabulary count — are skipped here. A definition grid's rows are short
/// labels and values by construction, so they read as prose by the first, and
/// a categorical column (`N`/`Y`, a rate code repeated on many rows) is exactly
/// what the second calls repetitive (xberg-io/xberg#3351, xberg-io/xberg#3352).
/// Every structural guard still applies.
pub(crate) fn is_well_formed_definition_grid(
    grid: &[Vec<String>],
    region: &[HocrWord],
    column_positions: &[u32],
    horizontal_rules: usize,
) -> bool {
    if !is_well_formed_table_inner(grid, true, true) {
        return false;
    }
    if !short_grid_has_positive_table_evidence(grid) {
        tracing::debug!(
            target: "xberg::table_reconstruct",
            reason = "short_grid_without_table_evidence",
            rows = grid.len(),
            min_rows = MIN_ROWS_FOR_PROSE_FLOW_TESTS,
            horizontal_rules,
            "is_well_formed_table: rejected table"
        );
        return false;
    }
    if horizontal_rules >= MIN_HORIZONTAL_RULES_FOR_ADMISSION {
        return true;
    }
    let straddled = straddled_boundary_ratio(region, column_positions);
    if straddled >= MAX_STRADDLED_BOUNDARY_RATIO {
        tracing::debug!(
            target: "xberg::table_reconstruct",
            reason = "straddled_column_boundaries",
            straddled,
            limit = MAX_STRADDLED_BOUNDARY_RATIO,
            horizontal_rules,
            "is_well_formed_table: rejected table"
        );
    }
    straddled < MAX_STRADDLED_BOUNDARY_RATIO
}

/// Fewest values each column of an exclusive value pair must hold.
const EXCLUSIVE_VALUE_PAIR_MIN_VALUES: usize = 2;

/// How many data rows fill exactly one column of an exclusive value pair.
///
/// A ledger sets each amount under `Debit` or under `Credit`, never both, so every transaction row
/// leaves one of the two blank; with its date group rows that share alone can pass the empty-cell
/// limit. Two adjacent columns after the first whose cells are all values, each holding at least
/// [`EXCLUSIVE_VALUE_PAIR_MIN_VALUES`], never both filled in one row, and headed by two different
/// labels, are one amount split by its sign: the blank beside each amount is not a missing cell.
/// One amount column split by its values' widths leaves a header cell blank. ~keep
pub(crate) fn exclusive_value_pair_fills(header: &[String], data_rows: &[Vec<String>], columns: usize) -> usize {
    let mut fills = 0;
    let mut column = 1;
    while column + 1 < columns {
        let cells = |index: usize| {
            data_rows
                .iter()
                .map(move |row| row.get(index).map_or("", |cell| cell.trim()))
        };
        let values = |index: usize| cells(index).filter(|cell| !cell.is_empty()).count();
        let exclusive = cells(column)
            .zip(cells(column + 1))
            .all(|(left, right)| left.is_empty() || right.is_empty());
        let all_values = [column, column + 1]
            .iter()
            .all(|&index| cells(index).all(|cell| cell.is_empty() || crate::table_core::text_is_value(cell)));
        let label = |index: usize| header.get(index).map_or("", |cell| cell.trim());
        let labelled_apart =
            !label(column).is_empty() && !label(column + 1).is_empty() && label(column) != label(column + 1);
        if exclusive
            && all_values
            && labelled_apart
            && values(column) >= EXCLUSIVE_VALUE_PAIR_MIN_VALUES
            && values(column + 1) >= EXCLUSIVE_VALUE_PAIR_MIN_VALUES
        {
            fills += values(column) + values(column + 1);
            column += 2;
        } else {
            column += 1;
        }
    }
    fills
}

fn is_well_formed_table_inner(grid: &[Vec<String>], skip_columnar_prose_guard: bool, definition_grid: bool) -> bool {
    if grid.len() < 2 {
        tracing::debug!(
            target: "xberg::table_reconstruct",
            reason = "too_few_rows",
            rows = grid.len(),
            "is_well_formed_table: rejected table"
        );
        return false;
    }
    let num_cols = grid[0].len();
    if num_cols < 2 {
        tracing::debug!(
            target: "xberg::table_reconstruct",
            reason = "too_few_columns",
            cols = num_cols,
            "is_well_formed_table: rejected table"
        );
        return false;
    }
    let dense_numeric_grid = is_dense_numeric_grid(grid);
    let data_rows = &grid[1..];
    // A record table (xberg-io/xberg#3445) is sparse and its rows are mostly words: its key
    // column restarts each record and leaves the continuation lines blank.
    let record_table = record_key_column(data_rows, num_cols).is_some();

    const DEFAULT_MAX_EMPTY_CELL_PERCENT: usize = 40;
    let data_row_count = grid.len().saturating_sub(1);
    let max_empty_cell_percent =
        if data_row_count <= SHORT_WIDE_MAX_DATA_ROWS && num_cols >= SHORT_WIDE_MIN_COLUMNS && !dense_numeric_grid {
            SHORT_WIDE_MAX_EMPTY_CELL_PERCENT
        } else {
            DEFAULT_MAX_EMPTY_CELL_PERCENT
        };
    let max_cols = grid.iter().map(|r| r.len()).max().unwrap_or(0);
    let total_cells = grid.len() * max_cols;
    if total_cells > 0 {
        let paired_fills = exclusive_value_pair_fills(&grid[0], data_rows, max_cols);
        let empty_cells = (grid.len() * max_cols
            - grid
                .iter()
                .flat_map(|row| row.iter())
                .filter(|cell| !cell.trim().is_empty())
                .count())
        .saturating_sub(paired_fills);
        if !record_table && empty_cells * 100 > total_cells * max_empty_cell_percent {
            tracing::debug!(
                target: "xberg::table_reconstruct",
                reason = "empty_cell_share",
                empty_cells,
                paired_fills,
                total_cells,
                limit_percent = max_empty_cell_percent,
                rows = grid.len(),
                cols = max_cols,
                "is_well_formed_table: rejected table"
            );
            return false;
        }
    }

    if (1..3).contains(&data_rows.len()) && num_cols >= LARGE_TABLE_MIN_COLUMNS && !dense_numeric_grid {
        let shredded_rows = data_rows
            .iter()
            .filter(|row| looks_like_shredded_prose_row(row, num_cols))
            .count();
        if shredded_rows == data_rows.len() {
            tracing::debug!(
                target: "xberg::table_reconstruct",
                reason = "shredded_prose_rows",
                shredded_rows,
                cols = num_cols,
                "is_well_formed_table: rejected table"
            );
            return false;
        }
    }

    if !data_rows.is_empty()
        && num_cols >= 2
        && !dense_numeric_grid
        && looks_like_short_columned_prose(data_rows, num_cols)
    {
        tracing::debug!(
            target: "xberg::table_reconstruct",
            reason = "short_columned_prose",
            rows = grid.len(),
            cols = num_cols,
            "is_well_formed_table: rejected table"
        );
        return false;
    }

    if data_rows.len() >= 3 && num_cols >= 2 {
        let mut prose_like_rows = 0usize;
        let mut eligible_rows = 0usize;

        for row in data_rows {
            let concatenated: String = row
                .iter()
                .map(|c| c.trim())
                .filter(|c| !c.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            if concatenated.len() < 15 {
                continue;
            }
            eligible_rows += 1;

            let alpha_ratio = {
                let alpha = concatenated
                    .chars()
                    .filter(|c| c.is_alphabetic() || c.is_whitespace())
                    .count();
                alpha as f64 / concatenated.len() as f64
            };
            if alpha_ratio > 0.8 {
                prose_like_rows += 1;
            }
        }

        if !definition_grid && !record_table && eligible_rows >= 3 && prose_like_rows * 2 > eligible_rows {
            tracing::debug!(
                target: "xberg::table_reconstruct",
                reason = "alphabetic_prose_rows",
                prose_like_rows,
                eligible_rows,
                limit = 0.5,
                "is_well_formed_table: rejected table"
            );
            return false;
        }
    }

    if num_cols >= 3 && data_rows.len() >= 4 {
        let col_stats: Vec<(f64, f64)> = (0..num_cols)
            .map(|c| {
                let lengths: Vec<f64> = data_rows
                    .iter()
                    .filter_map(|row| {
                        let cell = row.get(c).map(|s| s.trim()).unwrap_or("");
                        if cell.is_empty() { None } else { Some(cell.len() as f64) }
                    })
                    .collect();
                if lengths.is_empty() {
                    return (0.0, 0.0);
                }
                let mean = lengths.iter().sum::<f64>() / lengths.len() as f64;
                let variance = lengths.iter().map(|l| (l - mean).powi(2)).sum::<f64>() / lengths.len() as f64;
                let stddev = variance.sqrt();
                (mean, stddev)
            })
            .collect();

        let meaningful: Vec<(f64, f64)> = col_stats.iter().copied().filter(|(m, _)| *m > 3.0).collect();

        if meaningful.len() >= 3 {
            let means: Vec<f64> = meaningful.iter().map(|(m, _)| *m).collect();
            let min_mean = means.iter().copied().fold(f64::INFINITY, f64::min);
            let max_mean = means.iter().copied().fold(0.0_f64, f64::max);

            let columns_uniform = min_mean > 0.0 && max_mean <= min_mean * 2.0;

            let low_variance = meaningful
                .iter()
                .all(|(mean, stddev)| *mean > 0.0 && *stddev / *mean < 0.3);

            if !skip_columnar_prose_guard && !dense_numeric_grid && columns_uniform && low_variance {
                tracing::debug!(
                    target: "xberg::table_reconstruct",
                    reason = "uniform_column_lengths",
                    min_mean,
                    max_mean,
                    rows = grid.len(),
                    cols = num_cols,
                    "is_well_formed_table: rejected table"
                );
                return false;
            }
        }
    }

    if num_cols >= 3 {
        let mut unique_words: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for row in data_rows {
            for cell in row {
                for word in cell.split_whitespace() {
                    unique_words.insert(word);
                }
            }
        }
        let row_count = data_rows.len();
        if !definition_grid && !dense_numeric_grid && row_count >= 3 && unique_words.len() < row_count * 2 {
            tracing::debug!(
                target: "xberg::table_reconstruct",
                reason = "low_vocabulary",
                unique_words = unique_words.len(),
                limit = row_count * 2,
                rows = row_count,
                "is_well_formed_table: rejected table"
            );
            return false;
        }
    }

    if !grid.is_empty() {
        let header = &grid[0];
        let header_matches = data_rows
            .iter()
            .filter(|row| row.len() == header.len() && row.iter().zip(header.iter()).all(|(a, b)| a.trim() == b.trim()))
            .count();
        if header_matches >= 2 {
            tracing::debug!(
                target: "xberg::table_reconstruct",
                reason = "repeated_header_rows",
                header_matches,
                limit = 2,
                "is_well_formed_table: rejected table"
            );
            return false;
        }
    }

    true
}

fn is_dense_numeric_grid(grid: &[Vec<String>]) -> bool {
    let Some(header) = grid.first() else {
        return false;
    };
    if header.len() < DENSE_NUMERIC_MIN_COLUMNS || grid.len() <= DENSE_NUMERIC_MIN_DATA_ROWS {
        return false;
    }

    let mut non_empty_cells = 0usize;
    let mut numeric_cells = 0usize;
    for cell in grid.iter().skip(1).flat_map(|row| row.iter()) {
        let trimmed = cell.trim();
        if trimmed.is_empty() {
            continue;
        }
        non_empty_cells += 1;
        if is_numeric_value_cell(trimmed) {
            numeric_cells += 1;
        }
    }

    non_empty_cells > 0
        && numeric_cells.saturating_mul(100) >= non_empty_cells.saturating_mul(DENSE_NUMERIC_MIN_CELL_PERCENT)
}

/// Wrapped sentences a column must show before it counts as running prose: one wrap is a long
/// label, two is a flow. Sized so the two-column SUMMARY / INDICATORS page (two and three wraps) is
/// prose while a single wrapped description stays a table.
const MIN_COLUMN_WRAPS_FOR_PROSE: usize = 2;
/// Words a cell needs before its unpunctuated end reads as a wrapped line, not a label: the shortest
/// wrapped line on the nougat_005 pages is three words.
const MIN_WRAPPED_LINE_WORDS: usize = 3;
/// Longest bracketed tail, in characters, that reads as a unit or qualifier closing an item. Anchors:
/// `(acre-ft/yr)` (11) and `(thousands of dollars)` (21) are units; `(see Fig. 2)` and `(Smith et al.)`
/// are asides and are told apart by shape below, not by length.
const MAX_UNIT_TAIL_CHARS: usize = 24;
/// Most words in a unit tail: `(US dollars, millions)` is two, `(thousands of dollars)` three.
const MAX_UNIT_TAIL_WORDS: usize = 4;

/// Whether `cell` ends in a short bracketed unit such as `square meter (m 2 )`, `[kPa]` or `(%)`: a
/// finished item, not a line cut mid-sentence. A citation (`[12]`, `(2020)`, `(Smith, 2020)`) or an
/// aside (`(see Fig. 2)`, `(Smith et al.)`) is not: it has no letters, a year, a full stop or a
/// pointer word, and the sentence runs on.
fn ends_with_unit_tail(cell: &str) -> bool {
    let Some(inner) = [(')', '('), (']', '[')].into_iter().find_map(|(close, open)| {
        cell.strip_suffix(close)
            .and_then(|head| head.rsplit_once(open))
            .map(|(_, tail)| tail)
    }) else {
        return false;
    };
    let has_year = inner
        .as_bytes()
        .windows(4)
        .any(|window| window.iter().all(u8::is_ascii_digit));
    let pointer = ["see ", "cf ", "e.g", "i.e"].iter().any(|word| inner.starts_with(word));
    inner.chars().count() <= MAX_UNIT_TAIL_CHARS
        && inner.split_whitespace().count() <= MAX_UNIT_TAIL_WORDS
        && inner.chars().any(|c| c.is_alphabetic() || c == '%')
        && !inner.contains('.')
        && !has_year
        && !pointer
}

/// The row transitions at which `column` continues a sentence from one data row into the next: a
/// cell of at least [`MIN_WRAPPED_LINE_WORDS`] words that ends without sentence or clause
/// punctuation or a unit tail, followed by a cell that starts lowercase.
fn column_wrap_rows(data_rows: &[Vec<String>], column: usize) -> Vec<usize> {
    data_rows
        .windows(2)
        .enumerate()
        .filter(|(_, pair)| {
            let above = pair[0].get(column).map_or("", |cell| cell.trim());
            let below = pair[1].get(column).map_or("", |cell| cell.trim());
            above.split_whitespace().count() >= MIN_WRAPPED_LINE_WORDS
                && !above.ends_with(['.', '?', '!', ':', ';'])
                && !ends_with_unit_tail(above)
                && below.chars().next().is_some_and(char::is_lowercase)
        })
        .map(|(row, _)| row)
        .collect()
}

/// How many columns wrap their own sentences down the rows, independently of one another.
///
/// A wrapped record continues each long cell on the next line and stops there, and the cells of one
/// record do so on the same transition: two or more columns wrap at a transition and none of them
/// wraps again at the next. Prose columns run on across consecutive lines, so their wraps chain, or
/// fall on rows the other columns do not wrap at. A transition shared by columns that all stop after
/// one continuation line counts for none of them. Trade-off: two aligned prose columns whose
/// paragraphs are all exactly two lines long read as a table.
fn independent_wrapping_columns(data_rows: &[Vec<String>], columns: usize) -> usize {
    let all_wraps: Vec<Vec<usize>> = (0..columns).map(|column| column_wrap_rows(data_rows, column)).collect();
    let record_wrap = |row: usize| {
        let sharers: Vec<&Vec<usize>> = all_wraps.iter().filter(|rows| rows.contains(&row)).collect();
        sharers.len() >= 2 && sharers.iter().all(|rows| !rows.contains(&(row + 1)))
    };
    all_wraps
        .iter()
        .filter(|rows| rows.len() >= MIN_COLUMN_WRAPS_FOR_PROSE)
        .filter(|rows| rows.iter().any(|&row| !record_wrap(row)))
        .count()
}

/// Most words a record key may hold: an identifier, its dot leader and a short steward.
const MAX_RECORD_KEY_WORDS: usize = 8;
/// Longest record key, in characters, with its dot leader and steward.
const MAX_RECORD_KEY_CHARS: usize = 96;
/// Fewest digits in a run for a cell to carry a record identifier.
const MIN_RECORD_KEY_DIGITS: usize = 3;
/// Fewest records a sparse key column must start.
const MIN_RECORD_KEY_ROWS: usize = 2;
/// Fewest identifier rows a key column needs: a page can continue a table whose first record is
/// the only one it sets (`01255–01–C–LTSS`) before a `Varies` record.
const MIN_RECORD_KEY_IDENTIFIERS: usize = 1;

/// The column that restarts each record of a wrapped table, if there is one.
///
/// A record table holds one row per physical line, so every long cell wraps down the rows like a
/// prose column. What tells them apart is the key column: it is mostly blank (its values sit only
/// on the lines that begin a record), its entries are short identifiers, and it never wraps. The
/// Federal Register's measure tables restart on `CMIT ID` under `Measure steward`, `Measure name`
/// and `Technical specifications` cells that run for twenty lines (xberg-io/xberg#3445).
fn record_key_column(data_rows: &[Vec<String>], columns: usize) -> Option<usize> {
    if columns == 0 {
        return None;
    }
    // A record's identifier opens its row: only the first column can key the records.
    let column = 0;
    let cells: Vec<&str> = data_rows
        .iter()
        .map(|row| row.get(column).map_or("", |cell| cell.trim()))
        .collect();
    let filled: Vec<&&str> = cells.iter().filter(|cell| !cell.is_empty()).collect();
    if filled.len() < MIN_RECORD_KEY_ROWS || filled.len() * 2 >= cells.len() {
        return None;
    }
    if !column_wrap_rows(data_rows, column).is_empty() {
        return None;
    }
    let identifiers = filled.iter().filter(|cell| carries_identifier(cell)).count();
    let keys = identifiers >= MIN_RECORD_KEY_IDENTIFIERS
        && filled.iter().all(|cell| {
            // A key cell carries words (its record's identifier, its steward); a numeric value
            // track like a `Par` column is sparse too, but never a key.
            cell.chars().any(char::is_alphabetic)
                && cell.split_whitespace().count() <= MAX_RECORD_KEY_WORDS
                && cell.chars().count() <= MAX_RECORD_KEY_CHARS
        });
    keys.then_some(column)
}

/// Whether a cell opens with an identifier: a run of at least [`MIN_RECORD_KEY_DIGITS`] digits in
/// its first token. A year inside a later header word (`to CMS for 2028`) is not an identifier.
fn carries_identifier(cell: &str) -> bool {
    cell.split_whitespace()
        .next()
        .unwrap_or("")
        .split(|character: char| !character.is_ascii_digit())
        .any(|run| run.len() >= MIN_RECORD_KEY_DIGITS)
}

/// The rows a record table's header spans: the leading rows that set at least two cells and hold
/// no record identifier.
fn record_table_header_rows(table: &[Vec<String>], column: usize) -> usize {
    table
        .iter()
        .take_while(|row| {
            let populated = row.iter().filter(|cell| !cell.trim().is_empty()).count();
            let outside_key_label = populated == 1
                && row.iter().enumerate().any(|(index, cell)| {
                    index != column && !cell.trim().is_empty() && cell.split_whitespace().count() <= 2
                })
                && row_reads_as_labels(row);
            (populated >= 2 || outside_key_label)
                && !row.get(column).is_some_and(|cell| carries_identifier(cell.trim()))
        })
        .count()
}

/// Whether a row holds only labels: at least one cell, each carrying letters except at most one
/// bare superscript (`33`). A header may name a year (`for 2028`); a record row opens with an
/// identifier, which the record-key detection already reads as data.
/// How many distinct columns the label rows populate. A title block whose rows fill one column is
/// not a stacked column header; a block that sets labels over at least two columns is.
fn header_rows_span_columns(rows: &[Vec<String>], column_count: usize) -> usize {
    (0..column_count)
        .filter(|&column| {
            rows.iter()
                .any(|row| row.get(column).is_some_and(|cell| !cell.trim().is_empty()))
        })
        .count()
}

fn row_reads_as_labels(row: &[String]) -> bool {
    let mut labels = 0;
    let mut bare = 0;
    for cell in row.iter().map(|cell| cell.trim()).filter(|cell| !cell.is_empty()) {
        if cell.chars().any(char::is_alphabetic) {
            labels += 1;
        } else {
            bare += 1;
        }
    }
    labels > 0 && bare <= 1
}

/// Words the cell a line breaks out of needs before the break reads as running prose.
const MIN_RETURNING_LINE_WORDS: usize = 6;

/// Whether `below` carries on the prose line `above` breaks off, back at the start of the row.
///
/// A wrapped table cell continues under itself. A prose line instead returns to the left margin:
/// `above`'s last cell ends mid-sentence in lowercase, `below` starts lowercase in an earlier
/// column, and nothing in `below` sits under the cell it continues (nougat_005 page 3 split
/// "... data for the purpos" / "es of monitoring ..." into a two-column table). ~keep
fn line_returns_to_row_start(above: &[String], below: &[String]) -> bool {
    let Some(last) = above.iter().rposition(|cell| !cell.trim().is_empty()) else {
        return false;
    };
    let Some(first) = below.iter().position(|cell| !cell.trim().is_empty()) else {
        return false;
    };
    let broken = above[last].trim();
    first < last
        && below.iter().skip(last).all(|cell| cell.trim().is_empty())
        && broken.split_whitespace().count() >= MIN_RETURNING_LINE_WORDS
        && broken.ends_with(char::is_lowercase)
        && below[first].trim().starts_with(char::is_lowercase)
}

/// Fewest words of each full line of a paragraph that was cut into cells.
const MIN_PARAGRAPH_LINE_WORDS: usize = 8;

/// Fewest columns of a paragraph whose last line was cut into cells too.
const MIN_CUT_PARAGRAPH_COLUMNS: usize = 4;

/// Whether every cell of the grid runs on into the next one, from the first word to the full stop.
///
/// Each row fills its cells from the left, and a cell opens with a capital only after the end of a
/// sentence. The cells of a table have labels, blanks between them, or a full stop in more than one cell of
/// the last row. ~keep
fn is_cut_at_word_spaces(grid: &[Vec<String>]) -> bool {
    let is_full = |cell: &&String| !cell.trim().is_empty();
    let is_filled_from_the_left =
        |row: &Vec<String>| row.iter().take_while(is_full).count() == row.iter().filter(is_full).count();
    let ends_a_sentence = |cell: &str| cell.ends_with(['.', '?', '!']);
    let cells: Vec<&str> = grid
        .iter()
        .flatten()
        .map(|cell| cell.trim())
        .filter(|cell| !cell.is_empty())
        .collect();
    let last_row = grid.last().map_or(0, |row| row.iter().filter(is_full).count());
    grid.first().is_some_and(|row| row.len() >= MIN_CUT_PARAGRAPH_COLUMNS)
        && grid.iter().all(is_filled_from_the_left)
        && cells.windows(2).all(|pair| {
            if ends_a_sentence(pair[0]) {
                pair[1].starts_with(char::is_uppercase)
            } else {
                pair[1].starts_with(char::is_lowercase)
            }
        })
        && cells[cells.len() - last_row..]
            .iter()
            .filter(|cell| ends_a_sentence(cell))
            .count()
            == 1
        && cells.last().is_some_and(|cell| cell.ends_with('.'))
}

/// Whether the grid is one paragraph whose lines were cut at wide word spaces.
///
/// `row_continuation_flow` needs more rows than a paragraph of three lines has. Here every line but the
/// last is long, each line runs on into the next, and the last line is the end of a sentence that stands
/// alone at the left. A last line in more than one cell counts only where [`is_cut_at_word_spaces`]. A
/// digit anywhere keeps the grid. ~keep
fn is_short_paragraph(grid: &[Vec<String>]) -> bool {
    let Some((last, lines)) = grid.split_last() else {
        return false;
    };
    let text = |row: &[String]| {
        row.iter()
            .map(|cell| cell.trim())
            .filter(|cell| !cell.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let runs_on = |pair: &[Vec<String>]| {
        let (above, below) = (text(&pair[0]), text(&pair[1]));
        if above.ends_with(['.', '?', '!']) {
            below.starts_with(char::is_uppercase)
        } else {
            below.starts_with(char::is_lowercase)
        }
    };
    let ends_the_paragraph = last.split_first().is_some_and(|(first, rest)| {
        let first = first.trim();
        first.starts_with(char::is_lowercase) && first.ends_with('.') && rest.iter().all(|cell| cell.trim().is_empty())
    });
    lines.len() >= 2
        && (ends_the_paragraph || is_cut_at_word_spaces(grid))
        && grid.windows(2).all(runs_on)
        && lines
            .iter()
            .all(|row| text(row).split_whitespace().count() >= MIN_PARAGRAPH_LINE_WORDS)
        && !grid.iter().flatten().any(|cell| cell.contains(char::is_numeric))
}

/// Recurring numeric tracks are positive table evidence strong enough to
/// distinguish wrapped row labels from prose flowing across inferred cells. ~keep
fn has_recurring_numeric_tracks(grid: &[Vec<String>]) -> bool {
    let Some(width) = grid.first().map(Vec::len) else {
        return false;
    };
    let data_rows = grid.len().saturating_sub(1);
    if data_rows < RECURRING_NUMERIC_MIN_TRACK_ROWS {
        return false;
    }
    let minimum_support = data_rows
        .saturating_mul(RECURRING_NUMERIC_MIN_COINCIDENT_PERCENT)
        .div_ceil(100)
        .max(RECURRING_NUMERIC_MIN_TRACK_ROWS);

    let supports: Vec<usize> = (0..width)
        .map(|column| {
            grid.iter()
                .skip(1)
                .filter(|row| row.get(column).is_some_and(|cell| is_numeric_value_cell(cell.trim())))
                .count()
        })
        .collect();
    let recurring_columns: Vec<usize> = (0..width)
        .filter(|&column| supports.get(column).copied().unwrap_or_default() >= minimum_support)
        .collect();
    if recurring_columns.len() < RECURRING_NUMERIC_MIN_TRACKS {
        return false;
    }

    grid.iter()
        .skip(1)
        .filter(|row| {
            recurring_columns
                .iter()
                .filter(|&&column| row.get(column).is_some_and(|cell| is_numeric_value_cell(cell.trim())))
                .take(RECURRING_NUMERIC_MIN_TRACKS)
                .count()
                >= RECURRING_NUMERIC_MIN_TRACKS
        })
        .count()
        >= minimum_support
}

/// Whether the grid's data cells are overwhelmingly numeric values, with no
/// row/column-count floor (unlike [`is_dense_numeric_grid`], which is calibrated
/// for large 6×6+ tables). A short, wide grid of one-or-two-word cells that is
/// this numeric is genuine tabular data — a borderless invoice/line-item table —
/// not shredded prose, which is alphabetic. Used only to exempt such grids from
/// the ≥5-column single-word prose guard (xberg-io/xberg#1316).
fn is_predominantly_numeric_short_grid(grid: &[Vec<String>]) -> bool {
    // Measure the numeric fraction two ways and accept if either clears the bar:
    // over every data cell, and over the substantially-populated data rows only. A
    // borderless line-item table can carry a sparse continuation row — a wrapped
    // description with the remaining columns blank (xberg-io/xberg#1333). That row
    // is all-text and, pooled with the populated rows, drags the numeric fraction
    // below the bar. Requiring substantial rather than total occupancy also
    // tolerates a small number of inferred empty columns (xberg-io/xberg#1342).
    // This selective pass only grants the exemption, so it cannot demote a grid
    // the pooled pass already accepts.
    let width = grid.first().map_or(0, Vec::len);
    short_grid_numeric_ratio_meets_bar(grid, false) || (width > 0 && short_grid_numeric_ratio_meets_bar(grid, true))
}

/// Whether the numeric fraction of a short grid's data cells clears the
/// [`SHORT_NUMERIC_MIN_CELL_PERCENT`] bar with at least
/// [`SHORT_NUMERIC_MIN_DATA_CELLS`] cells of evidence. When
/// `substantially_populated_rows_only` is set, only rows meeting
/// [`SHORT_NUMERIC_MIN_ROW_OCCUPANCY_PERCENT`] contribute, so sparse continuation
/// rows and a few inferred empty columns do not distort the measurement (see
/// [`is_predominantly_numeric_short_grid`]).
fn short_grid_numeric_ratio_meets_bar(grid: &[Vec<String>], substantially_populated_rows_only: bool) -> bool {
    let width = grid.first().map_or(0, Vec::len);
    let mut non_empty_cells = 0usize;
    let mut numeric_cells = 0usize;
    for row in grid.iter().skip(1) {
        if substantially_populated_rows_only && !is_substantially_populated_data_row(row, width) {
            continue;
        }
        for cell in row {
            let trimmed = cell.trim();
            if trimmed.is_empty() {
                continue;
            }
            non_empty_cells += 1;
            if is_numeric_value_cell(trimmed) {
                numeric_cells += 1;
            }
        }
    }
    non_empty_cells >= SHORT_NUMERIC_MIN_DATA_CELLS
        && numeric_cells.saturating_mul(100) >= non_empty_cells.saturating_mul(SHORT_NUMERIC_MIN_CELL_PERCENT)
}

/// Whether the row fills enough of the inferred grid to be self-contained.
fn is_substantially_populated_data_row(row: &[String], width: usize) -> bool {
    if width == 0 {
        return false;
    }
    let populated = row.iter().take(width).filter(|cell| !cell.trim().is_empty()).count();
    populated.saturating_mul(100) >= width.saturating_mul(SHORT_NUMERIC_MIN_ROW_OCCUPANCY_PERCENT)
}

fn is_dense_scalar_grid(grid: &[Vec<String>]) -> bool {
    let Some(header) = grid.first() else {
        return false;
    };
    let data_rows = grid.len().saturating_sub(1);
    if header.len() < DENSE_SCALAR_MIN_COLUMNS || data_rows < DENSE_SCALAR_MIN_DATA_ROWS {
        return false;
    }

    let total_cells = data_rows.saturating_mul(header.len());
    let mut filled_cells = 0usize;
    let mut compact_cells = 0usize;
    let mut digit_cells = 0usize;
    for cell in grid.iter().skip(1).flat_map(|row| row.iter()) {
        let trimmed = cell.trim();
        if trimmed.is_empty() {
            continue;
        }
        filled_cells += 1;
        if trimmed.chars().count() <= DENSE_SCALAR_MAX_CELL_CHARS && trimmed.split_whitespace().count() <= 2 {
            compact_cells += 1;
        }
        if trimmed.chars().any(|c| c.is_ascii_digit()) {
            digit_cells += 1;
        }
    }

    total_cells > 0
        && filled_cells.saturating_mul(100) >= total_cells.saturating_mul(DENSE_SCALAR_MIN_FILLED_PERCENT)
        && compact_cells.saturating_mul(100) >= filled_cells.saturating_mul(DENSE_SCALAR_MIN_COMPACT_PERCENT)
        && digit_cells.saturating_mul(100) >= filled_cells.saturating_mul(DENSE_SCALAR_MIN_DIGIT_PERCENT)
}

fn is_numeric_value_cell(cell: &str) -> bool {
    let digit_count = cell.chars().filter(char::is_ascii_digit).count();
    if digit_count == 0 {
        return false;
    }
    let alphanumeric_count = cell.chars().filter(|c| c.is_alphanumeric()).count();
    digit_count.saturating_mul(2) >= alphanumeric_count
}

fn is_label_value_table(grid: &[Vec<String>]) -> bool {
    if grid.first().map(Vec::len) != Some(2) || grid.len() < 4 {
        return false;
    }

    let mut paired_rows = 0usize;
    let mut numeric_values = 0usize;
    for row in grid.iter().skip(1) {
        let Some(label) = row.first().map(|cell| cell.trim()).filter(|cell| !cell.is_empty()) else {
            continue;
        };
        let Some(value) = row.get(1).map(|cell| cell.trim()).filter(|cell| !cell.is_empty()) else {
            continue;
        };
        if !label.chars().any(char::is_alphabetic) {
            continue;
        }
        paired_rows += 1;
        if is_numeric_value_cell(value) {
            numeric_values += 1;
        }
    }

    paired_rows >= 3 && numeric_values.saturating_mul(100) >= paired_rows.saturating_mul(60)
}

/// Minimum fraction of non-empty table cells that must contain curly braces
/// (`{` or `}`) for the region to be classified as a code listing rather than
/// a table. At 0.20, one brace-containing cell per five non-empty cells is
/// enough to trigger the guard.
///
/// A separate hard-reject fires when any non-empty cell is *exactly* `{` or `}`:
/// isolated braces appear only in code block delimiters, never in real table data.
const CODE_BRACE_CELL_FRACTION: f64 = 0.20;

/// Returns `true` if the reconstructed table grid looks like a code listing
/// rather than genuine tabular data.
///
/// The layout model and text-edge heuristic occasionally misclassify code blocks
/// (especially C-family language listings with curly-brace syntax) as table
/// regions, because monospace character spacing creates apparent column positions.
///
/// Three signals are checked:
/// 1. **Hard reject**: any non-empty cell whose entire trimmed text is `{` or
///    `}` (an isolated brace cannot appear in real table content).
/// 2. **Fraction check**: if ≥ [`CODE_BRACE_CELL_FRACTION`] of non-empty cells
///    contain `{` or `}`, the region is likely code with inline block syntax.
/// 3. **Declaration grid**: a lone, unterminated C-family function declaration
///    head followed by pointer-bearing, comma-delimited parameter rows. A
///    terminal `);` or comma termination on every parameter row is required to
///    avoid rejecting API-reference tables with incidental code punctuation.
///
/// Python, Ruby, and other brace-free languages are not caught by this check;
/// those rarely produce false-positive tables at the heuristic tier.
pub(crate) fn looks_like_code_listing(table_cells: &[Vec<String>]) -> bool {
    let non_empty: Vec<&str> = table_cells
        .iter()
        .flat_map(|row| row.iter())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();

    if non_empty.is_empty() {
        return false;
    }

    if non_empty.iter().any(|&cell| cell == "{" || cell == "}") {
        return true;
    }

    let brace_count = non_empty
        .iter()
        .filter(|&&cell| cell.contains('{') || cell.contains('}'))
        .count();
    (brace_count as f64) / (non_empty.len() as f64) >= CODE_BRACE_CELL_FRACTION
        || looks_like_declaration_grid(table_cells)
        || looks_like_line_numbered_listing(table_cells)
}

/// Fewest rows a line-numbered listing must open with consecutive line numbers.
const LINE_NUMBERED_LISTING_MIN_ROWS: usize = 3;

/// A code listing printed with line numbers: its gutter reads as a first column of
/// consecutive integers, and its indentation as further columns, so 3562713 (a Ruby gem's
/// README) emitted three listings as tables. A genuine table may number its rows too, so
/// the rows must also read as code: at least half carry a code token, and one a token no
/// prose or figure carries (`::`, `=>`, a `:symbol`, a `snake_case` name, `def`, a comment).
fn looks_like_line_numbered_listing(table_cells: &[Vec<String>]) -> bool {
    let printed_rows: Vec<&Vec<String>> = table_cells
        .iter()
        .filter(|row| row.iter().any(|cell| !cell.trim().is_empty()))
        .collect();
    let Some(gutter) = printed_rows
        .first()
        .and_then(|row| row.iter().position(|cell| !cell.trim().is_empty()))
    else {
        return false;
    };
    // A wrapped line has no number: its gutter cell is empty, though its code can be digits. It is
    // one run of text; a row that fills several cells without a number is a table's. ~keep
    let numbered = |row: &&&Vec<String>| row.get(gutter).is_some_and(|cell| !cell.trim().is_empty());
    let wrapped_rows = printed_rows
        .iter()
        .filter(|row| !numbered(row) && row.iter().filter(|cell| !cell.trim().is_empty()).count() == 1)
        .count();
    let rows: Vec<(u32, String)> = printed_rows
        .iter()
        .filter(numbered)
        .filter_map(|row| {
            let text = row
                .iter()
                .map(|cell| cell.trim())
                .filter(|cell| !cell.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            let (number, rest) = text.split_once(' ').unwrap_or((text.as_str(), ""));
            let number = number.parse::<u32>().ok()?;
            Some((number, rest.to_string()))
        })
        .collect();
    if rows.len() < LINE_NUMBERED_LISTING_MIN_ROWS
        || rows.len() + wrapped_rows != printed_rows.len()
        || rows.windows(2).any(|pair| pair[0].0.checked_add(1) != Some(pair[1].0))
    {
        return false;
    }
    let code_rows = rows.iter().filter(|(_, code)| has_code_token(code, false)).count();
    code_rows * 2 >= rows.len() && rows.iter().any(|(_, code)| has_code_token(code, true))
}

/// Whether `text` carries a programming-language token. `strong_only` keeps to tokens that
/// do not occur in prose, in a figure or in a parameter or link table: path and pair
/// operators (a `//` comment, not a URL's `://`), a `:symbol`, `def`, and a `snake_case`
/// identifier used as code: beside a keyword, or carrying a call, assignment or member
/// access. A bare `snake_case` key heads a parameter table's rows, and a `#` is a numero
/// sign as often as a comment, so neither is strong on its own.
pub(crate) fn has_code_token(text: &str, strong_only: bool) -> bool {
    const STRONG_OPERATORS: [&str; 3] = ["::", "=>", "->"];
    const WEAK_KEYWORDS: [&str; 7] = ["end", "do", "class", "return", "import", "self", "nil"];
    let words: Vec<&str> = text.split_whitespace().collect();
    let has_keyword = words.iter().any(|word| WEAK_KEYWORDS.contains(word));
    let strong = STRONG_OPERATORS.iter().any(|operator| text.contains(operator))
        || has_line_comment_slashes(text)
        || words.iter().enumerate().any(|(index, word)| {
            *word == "def"
                || word
                    .strip_prefix(':')
                    .and_then(|rest| rest.chars().next())
                    .is_some_and(char::is_alphabetic)
                || (is_snake_case_word(word)
                    && (has_keyword
                        || word.contains(['(', '=', ';'])
                        || is_member_access(word)
                        || words.get(index + 1).is_some_and(|next| next.starts_with('='))))
        });
    strong
        || (!strong_only
            && (has_keyword
                || text.contains(['=', '<', '>', '(', ';'])
                || words.iter().any(|word| word.starts_with('#') || is_member_access(word))))
}

/// A `//` that is not the `://` of a URL scheme.
fn has_line_comment_slashes(text: &str) -> bool {
    text.match_indices("//").any(|(index, _)| !text[..index].ends_with(':'))
}

/// A word of two or more `_`-joined alphabetic-led parts, outside a path or URL.
fn is_snake_case_word(word: &str) -> bool {
    !word.contains('/')
        && word
            .split('_')
            .filter(|part| part.chars().next().is_some_and(char::is_alphabetic))
            .count()
            >= 2
}

/// `receiver.member`: dot-joined identifiers, none empty, outside a path or URL. An
/// abbreviation such as `e.g.` ends in an empty part and does not count.
fn is_member_access(word: &str) -> bool {
    let word = word.trim_end_matches([',', ';']);
    !word.contains('/')
        && word.contains('.')
        && word.split('.').all(|part| {
            part.chars().next().is_some_and(char::is_alphabetic)
                && part
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '(' | ')'))
        })
}

fn looks_like_declaration_grid(table_cells: &[Vec<String>]) -> bool {
    let Some(first_row) = table_cells.first() else {
        return false;
    };
    let mut first_cells = first_row.iter().map(|cell| cell.trim()).filter(|cell| !cell.is_empty());
    let Some(head) = first_cells.next() else {
        return false;
    };
    if first_cells.next().is_some() || !looks_like_declaration_head(head) {
        return false;
    }

    let continuation_rows: Vec<&[String]> = table_cells
        .iter()
        .skip(1)
        .filter(|row| row.iter().any(|cell| !cell.trim().is_empty()))
        .map(Vec::as_slice)
        .collect();
    let evidence: Vec<ParameterRowEvidence> = continuation_rows
        .iter()
        .filter_map(|row| parameter_row_evidence(row))
        .collect();
    if evidence.len() < 2 || evidence.len() != continuation_rows.len() {
        return false;
    }

    let has_pointer = evidence.iter().any(|row| row.has_pointer);
    let has_closing_declaration = evidence.iter().any(|row| row.closes_declaration);
    let all_truncated_parameters = evidence.iter().all(|row| row.ends_with_comma);
    has_pointer && (has_closing_declaration || all_truncated_parameters)
}

#[derive(Clone, Copy)]
struct ParameterRowEvidence {
    ends_with_comma: bool,
    closes_declaration: bool,
    has_pointer: bool,
}

fn parameter_row_evidence(row: &[String]) -> Option<ParameterRowEvidence> {
    let cells: Vec<&str> = row
        .iter()
        .map(|cell| cell.trim())
        .filter(|cell| !cell.is_empty())
        .collect();
    if cells.len() < 2 {
        return None;
    }
    let last = cells.last()?;
    let (parameter_name, ends_with_comma, closes_declaration) = if let Some(name) = last.strip_suffix(',') {
        (name, true, false)
    } else {
        let name = last.strip_suffix(");")?;
        (name, false, true)
    };
    if !looks_like_parameter_name(parameter_name) {
        return None;
    }

    Some(ParameterRowEvidence {
        ends_with_comma,
        closes_declaration,
        has_pointer: cells.iter().any(|cell| cell.contains('*')),
    })
}

fn looks_like_parameter_name(name: &str) -> bool {
    let name = name.trim().trim_start_matches('*');
    !name.is_empty()
        && name.chars().any(|character| character.is_alphabetic())
        && name
            .chars()
            .all(|character| character.is_alphanumeric() || matches!(character, '_' | '[' | ']'))
}

fn looks_like_declaration_head(head: &str) -> bool {
    let Some(prefix) = head.strip_suffix('(') else {
        return false;
    };
    let identifiers = prefix
        .split_whitespace()
        .filter(|token| token.chars().any(|character| character.is_alphabetic()))
        .count();
    identifiers >= 2
}

/// One in ten data rows: the largest share of a column's rows that may carry text before the
/// column is read as a real, if sparse, column rather than a split header. GH#1649's
/// legitimately sparse DEPOSIT column carries two of nine rows (22%) and must stay a column of
/// its own, so the bar sits well below that rather than next to it. ~keep
const MAX_HEADER_FRAGMENT_SUPPORT_DENOMINATOR: usize = 10;

/// Below this many data rows a one-in-ten share is a single cell, which is too weak a signal to
/// restructure a small table on. ~keep
const MIN_HEADER_FRAGMENT_DATA_ROWS: usize = 8;

/// Whether a column's header is the tail of its neighbour's rather than a label of its own.
///
/// OCR splits a two-word column header ("Year 1") across two x-tracks when the intra-header gap
/// reaches the cell-merge threshold, and each track mints a column. The right-hand one holds a
/// header fragment and no data, which [`merge_header_only_column`] folds away -- but only while
/// its data cells are *entirely* empty. A single stray glyph from a shaded row is enough to defeat
/// that, and then the fragment column survives and shifts every value in the table one place
/// (xberg-io/xberg#1832: measured 20 of 138 values in the right cell on
/// `shaded_table_scan.pdf` with three such columns present, where the OCR itself read almost every
/// value correctly).
///
/// Unlike its header-less sibling this is a real behaviour change for a table that passes today,
/// since the `column_sparsity` gate deliberately exempts a column with its own label. The
/// separation from a legitimately sparse labelled column is therefore by degree, and kept wide:
/// see [`MAX_HEADER_FRAGMENT_SUPPORT_DENOMINATOR`]. Column 0 is never a fragment -- it is the row
/// label. ~keep
fn column_is_a_header_fragment(
    header_text: &str,
    col: usize,
    column_count: usize,
    empty_count: usize,
    data_row_count: usize,
) -> bool {
    !header_text.is_empty()
        && col > 0
        && column_count > 2
        && data_row_count >= MIN_HEADER_FRAGMENT_DATA_ROWS
        && (data_row_count - empty_count) * MAX_HEADER_FRAGMENT_SUPPORT_DENOMINATOR <= data_row_count
}

/// Fold an overwhelmingly-empty column into its neighbour, carrying every cell's text -- header
/// included -- rather than dropping it.
///
/// The sibling [`merge_header_only_column`] already removes a column whose data cells are
/// *entirely* empty. A column that is merely almost empty had no such path. Two different
/// callers need one, and both arise from the same thing: on a scanned page a misread shaded row
/// contributes two or three stray glyphs (`_`, `a`, `(DEFICIT)`) at x-positions that mint a
/// phantom column (xberg-io/xberg#1797, xberg-io/xberg#1832).
///
/// Folding left (right, at column 0) preserves the text -- which is also usually where it
/// belongs, since a phantom column is carved out of its neighbour's content in the first
/// place. ~keep
fn fold_column_into_neighbour(
    table: &mut [Vec<String>],
    col: usize,
    target: Option<usize>,
    header_target: Option<usize>,
    column_positions: Option<&mut Vec<u32>>,
) {
    if table.is_empty() || table[0].len() < 2 {
        return;
    }
    let target = target.unwrap_or(if col > 0 { col - 1 } else { 1 });
    if target == col || target >= table[0].len() {
        return;
    }
    for (row_index, row) in table.iter_mut().enumerate() {
        let target = if row_index == 0 {
            header_target.unwrap_or(target)
        } else {
            target
        };
        let Some(moved) = row.get(col).map(|cell| cell.trim().to_string()) else {
            continue;
        };
        if !moved.is_empty()
            && let Some(destination) = row.get_mut(target)
        {
            if !destination.trim().is_empty() {
                destination.push(' ');
            }
            destination.push_str(&moved);
        }
        if col < row.len() {
            row.remove(col);
        }
    }
    drop_column_position(column_positions, col);
}

/// Fold an unheaded track that is geometrically tucked against the label column, or whose
/// populated cells are predominantly detached numeric suffixes (`%`, `)`, `]`, `}`). Both shapes
/// are fragments of their left neighbour rather than independent columns (xberg-io/xberg#1769).
/// ~keep
fn fold_coincident_fragment_columns_left(table: &mut [Vec<String>], mut column_positions: Option<&mut Vec<u32>>) {
    if table.len() < 2 || table[0].len() < 3 {
        return;
    }

    let data_row_count = table.len() - 1;
    let mut column = 1;
    while column + 1 < table[0].len() {
        let header_empty = table[0][column].trim().is_empty();
        let populated: Vec<&str> = table[1..]
            .iter()
            .map(|row| row[column].trim())
            .filter(|cell| !cell.is_empty())
            .collect();
        let sparse = !populated.is_empty() && populated.len() * 10 <= data_row_count;
        let tucked_left = column_positions.as_deref().is_some_and(|positions| {
            positions
                .get(column - 1)
                .zip(positions.get(column))
                .zip(positions.get(column + 1))
                .is_some_and(|((&left, &current), &right)| {
                    u64::from(current.abs_diff(left)) * 4 < u64::from(right.abs_diff(current)) * 3
                })
        });
        let closing_fragments = table[1..]
            .iter()
            .filter(|row| {
                let cell = row[column].trim();
                let left = row[column - 1].trim();
                !cell.is_empty()
                    && left.chars().any(|character| character.is_ascii_digit())
                    && cell.chars().all(|character| matches!(character, '%' | ')' | ']' | '}'))
            })
            .count();
        let predominantly_closing = !populated.is_empty() && closing_fragments * 4 >= populated.len() * 3;

        if header_empty && ((sparse && tucked_left) || predominantly_closing) {
            fold_column_into_neighbour(table, column, None, None, column_positions.as_deref_mut());
        } else {
            column += 1;
        }
    }
}

fn merge_header_only_column(
    table: &mut [Vec<String>],
    col: usize,
    header_text: String,
    column_positions: Option<&mut Vec<u32>>,
) {
    if table.is_empty() || table[0].is_empty() {
        return;
    }

    let trimmed = header_text.trim();
    if trimmed.is_empty() && table.len() > 1 {
        for row in table.iter_mut() {
            row.remove(col);
        }
        drop_column_position(column_positions, col);
        return;
    }

    if !trimmed.is_empty() {
        if col > 0 {
            let immediate = col - 1;
            let immediate_has_data = table[1..]
                .iter()
                .any(|row| row.get(immediate).is_some_and(|cell| !cell.trim().is_empty()));
            if table[0][immediate].trim().is_empty() && immediate_has_data {
                table[0][immediate] = trimmed.to_string();
                for row in table.iter_mut() {
                    row.remove(col);
                }
                drop_column_position(column_positions, col);
                return;
            }
            let mut target = col - 1;
            while target > 0 && table[0][target].trim().is_empty() {
                target -= 1;
            }
            if !table[0][target].trim().is_empty() || target == 0 {
                if !table[0][target].is_empty() {
                    table[0][target].push(' ');
                }
                table[0][target].push_str(trimmed);
                for row in table.iter_mut() {
                    row.remove(col);
                }
                drop_column_position(column_positions, col);
                return;
            }
        }

        if col + 1 < table[0].len() {
            if table[0][col + 1].trim().is_empty() {
                table[0][col + 1] = trimmed.to_string();
            } else {
                let mut updated = trimmed.to_string();
                updated.push(' ');
                updated.push_str(table[0][col + 1].trim());
                table[0][col + 1] = updated;
            }
            for row in table.iter_mut() {
                row.remove(col);
            }
            drop_column_position(column_positions, col);
            return;
        }
    }

    for row in table.iter_mut() {
        row.remove(col);
    }
    drop_column_position(column_positions, col);
}

/// Remove the column-position entry for a column that just got dropped from the table
/// grid, keeping the two in lockstep for callers that index `column_positions` by
/// column after post-processing (xberg-io/xberg#863). A no-op when the caller isn't
/// tracking positions, or `col` is already out of bounds.
fn drop_column_position(column_positions: Option<&mut Vec<u32>>, col: usize) {
    if let Some(positions) = column_positions
        && col < positions.len()
    {
        positions.remove(col);
    }
}

fn normalize_data_cell(cell: &mut String) {
    let trimmed = cell.trim();
    if trimmed.is_empty() {
        cell.clear();
        return;
    }

    let text = normalize_dash_glyphs_and_spacing(trimmed);
    if !looks_like_numeric_literal(&text) {
        *cell = trimmed.to_string();
        return;
    }

    *cell = text.replace("E-", "e-").replace("E+", "e+");
}

/// Rewrites em-dash, en-dash and minus-sign glyphs to an ASCII hyphen and collapses the
/// whitespace `normalize_data_cell` expects around a leading or embedded hyphen (`"- 3"` ->
/// `"-3"`), without the exponent lowercasing or lone-dash clearing that follow it. Shared
/// with [`column_is_numeric_for_normalization`], which needs the same dash-normalised
/// preview to decide whether a cell is numeric *before* `normalize_data_cell` runs on it —
/// testing the raw, unnormalised text would miss `"- 3"`, which only reads as a number once
/// this rewrite has run (xberg-io/xberg#1582). ~keep
fn normalize_dash_glyphs_and_spacing(text: &str) -> String {
    let mut text = text.to_string();
    for ch in ['\u{2014}', '\u{2013}', '\u{2212}'] {
        text = text.replace(ch, "-");
    }

    if text.starts_with("- ") {
        text = format!("-{}", text[2..].trim_start());
    }

    text = text.replace("- ", "-");
    text = text.replace(" -", "-");
    text
}

/// Whether column `col`'s data rows (everything but the header) are predominantly bare
/// numeric literals once dash glyphs are normalised — the gate that keeps
/// `normalize_data_cell` off a prose column. A cell that is nothing but a dash is
/// nil-or-N/A and cannot decide the question on its own, so it is excluded from the vote
/// and left to the column's other cells (xberg-io/xberg#1582).
fn column_is_numeric_for_normalization(table: &[Vec<String>], col: usize) -> bool {
    let mut evidence = 0usize;
    let mut numeric = 0usize;
    for row in table.iter().skip(1) {
        let Some(cell) = row.get(col) else { continue };
        let trimmed = cell.trim();
        if trimmed.is_empty() || is_lone_dash_cell(trimmed) {
            continue;
        }
        evidence += 1;
        if looks_like_numeric_literal(&normalize_dash_glyphs_and_spacing(trimmed)) {
            numeric += 1;
        }
    }
    evidence > 0 && numeric.saturating_mul(100) >= evidence.saturating_mul(NUMERIC_COLUMN_MIN_NUMERIC_PERCENT)
}

/// Whether `text` is nothing but one dash glyph (em, en, minus sign or ASCII hyphen) —
/// ambiguous nil-or-N/A content that carries no evidence either way for
/// [`column_is_numeric_for_normalization`].
fn is_lone_dash_cell(text: &str) -> bool {
    matches!(text, "-" | "\u{2014}" | "\u{2013}" | "\u{2212}")
}

/// Whether the column after `col` holds numbers only in data rows where `col` holds no value
/// of its own, and at least one of those rows holds a lone dash. Such a dash is the minus sign of
/// the number beside it, printed in a column of its own, and not a nil value: a column of amounts
/// is also filled in rows where the one before it holds a number. A row with an empty cell before
/// its number does not decide, so one dash that OCR missed does not erase the others.
fn next_column_holds_only_signed_numbers(table: &[Vec<String>], col: usize) -> bool {
    let mut signed = false;
    for row in table.iter().skip(1) {
        let Some(next) = row.get(col + 1).map(|cell| cell.trim()).filter(|cell| !cell.is_empty()) else {
            continue;
        };
        let sign = row[col].trim();
        if !next.starts_with(|c: char| c.is_ascii_digit()) || !(sign.is_empty() || is_lone_dash_cell(sign)) {
            return false;
        }
        signed |= !sign.is_empty();
    }
    signed
}

/// Whether `text` — already run through [`normalize_dash_glyphs_and_spacing`] — is a bare
/// numeric literal: an optional leading `-`, a mantissa as [`is_numeric_mantissa`] reads it, and
/// an optional exponent (`e`/`E`, optional sign, one or more digits). Anything containing a
/// letter outside that exponent marker, or no digits at all, is not a number (xberg-io/
/// xberg#1582).
fn looks_like_numeric_literal(text: &str) -> bool {
    let text = text.strip_prefix('-').unwrap_or(text);
    let (mantissa, exponent) = match text.find(['e', 'E']) {
        Some(index) => (&text[..index], Some(&text[index + 1..])),
        None => (text, None),
    };
    if !is_numeric_mantissa(mantissa) {
        return false;
    }
    exponent.is_none_or(|exp| {
        let digits = exp.strip_prefix(['-', '+']).unwrap_or(exp);
        !digits.is_empty() && digits.chars().all(|character| character.is_ascii_digit())
    })
}

/// Whether `text` is an integer part and an optional `.` with fraction digits, with at
/// least one digit on either side of the `.`. The integer part is plain digits or
/// thousands-grouped digits (`1,234,567`), so an amount column reads as numeric however
/// it groups its thousands (xberg-io/xberg#1914).
fn is_numeric_mantissa(text: &str) -> bool {
    let (integer, fraction) = text.split_once('.').unwrap_or((text, ""));
    if !is_ascii_digits(fraction) {
        return false;
    }
    if integer.is_empty() {
        return !fraction.is_empty();
    }
    let mut groups = integer.split(',');
    let first = groups.next().unwrap_or_default();
    if first.is_empty() || !is_ascii_digits(first) {
        return false;
    }
    !integer.contains(',') || (first.len() <= 3 && groups.all(|group| group.len() == 3 && is_ascii_digits(group)))
}

/// Whether every character of `text` is an ASCII digit (true for an empty `text`).
fn is_ascii_digits(text: &str) -> bool {
    text.bytes().all(|byte| byte.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn string_grid(rows: &[&[&str]]) -> Vec<Vec<String>> {
        rows.iter()
            .map(|row| row.iter().map(|cell| (*cell).to_string()).collect())
            .collect()
    }

    fn make_seg(text: &str, x: f32, y: f32, width: f32, height: f32) -> SegmentData {
        SegmentData {
            vertical_writing: false,
            text: text.to_string(),
            x,
            y,
            width,
            height,
            font_size: height,
            is_bold: false,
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

    #[test]
    fn word_geometry_from_a_segment_is_capped_at_the_coordinate_limit() {
        let seg = make_seg("Hello", 1.0e12, -1.0e12, 1.0e12, 1.0e12);
        let word = &split_segment_to_words(&seg, 800.0)[0];
        assert_eq!(
            (word.left, word.top, word.width, word.height),
            (MAX_WORD_COORD, 800, MAX_WORD_COORD, MAX_WORD_COORD)
        );

        let seg = make_seg("Col A", 1.0e12, 500.0, 1.0e12, 12.0);
        let words = split_segment_to_words(&seg, 800.0);
        assert_eq!(
            words.iter().map(|word| word.left).collect::<Vec<_>>(),
            vec![MAX_WORD_COORD; 2]
        );
    }

    #[test]
    fn test_split_single_word() {
        let seg = make_seg("Hello", 100.0, 500.0, 50.0, 12.0);
        let words = split_segment_to_words(&seg, 800.0);
        assert_eq!(words.len(), 1);
        assert_eq!(words[0].text, "Hello");
        assert_eq!(words[0].left, 100);
    }

    #[test]
    fn test_split_two_words() {
        let seg = make_seg("Col A", 100.0, 500.0, 100.0, 12.0);
        let words = split_segment_to_words(&seg, 800.0);
        assert_eq!(words.len(), 2);
        assert_eq!(words[0].text, "Col");
        assert_eq!(words[1].text, "A");
        assert_eq!(words[1].left, 180);
    }

    #[test]
    fn test_split_empty_segment() {
        let seg = make_seg("   ", 100.0, 500.0, 50.0, 12.0);
        let words = split_segment_to_words(&seg, 800.0);
        assert!(words.is_empty());
    }

    #[test]
    fn test_split_many_words() {
        let seg = make_seg("a b c d", 0.0, 0.0, 700.0, 12.0);
        let words = split_segment_to_words(&seg, 800.0);
        assert_eq!(words.len(), 4);
        assert_eq!(words[0].text, "a");
        assert_eq!(words[1].text, "b");
        assert_eq!(words[2].text, "c");
        assert_eq!(words[3].text, "d");
        assert!(words[1].left > words[0].left);
        assert!(words[2].left > words[1].left);
        assert!(words[3].left > words[2].left);
    }

    #[test]
    fn test_split_y_coordinate_conversion() {
        let seg = make_seg("word", 100.0, 500.0, 50.0, 12.0);
        let words = split_segment_to_words(&seg, 800.0);
        assert_eq!(words[0].top, 288);
        assert_eq!(words[0].height, 12);
    }

    /// The geometric and layout table paths read their words through `segments_to_words`.
    #[test]
    fn a_diagonal_watermark_gives_no_table_words_and_lifts_no_frame() {
        let body = make_seg("Upright ledger body text", 100.0, 700.0, 140.0, 10.0);
        let mut watermark = make_seg("SPECIMEN", 300.0, 400.0, 200.0, 30.0);
        watermark.rotation_degrees = 135.0;
        let segments = [body.clone(), watermark.clone()];

        let words = segments_to_words(&segments, 800.0);

        let texts: Vec<&str> = words.iter().map(|word| word.text.as_str()).collect();
        assert_eq!(texts, ["Upright", "ledger", "body", "text"]);
        assert!(!page_has_lifted_rotation_frame(&segments, 800.0));
        assert_eq!(segments_to_words(&[watermark], 800.0).len(), 1);
    }

    /// A watermark whose upright origin is negative would lift the page's frame; the overlay must not.
    #[test]
    fn a_watermark_with_a_negative_origin_lifts_no_frame_only_while_the_body_outweighs_it() {
        let body = make_seg("Upright ledger body text", 100.0, 700.0, 140.0, 10.0);
        let mut watermark = make_seg("SPECIMEN", 500.0, 100.0, 200.0, 30.0);
        watermark.rotation_degrees = 135.0;

        assert!(
            rotation_lifts_for_page(std::slice::from_ref(&watermark), 800.0)
                .iter()
                .any(|lift| lift.advance_offset > 0.0),
            "the fixture must lift when it stands alone"
        );
        assert!(page_has_lifted_rotation_frame(std::slice::from_ref(&watermark), 800.0));
        assert!(!page_has_lifted_rotation_frame(
            &[body.clone(), watermark.clone()],
            800.0
        ));

        let mut heavy = watermark.clone();
        heavy.text = "SPECIMEN COPY DO NOT USE OR COPY".to_string();
        assert!(page_has_lifted_rotation_frame(&[body, heavy], 800.0));
    }

    #[test]
    fn a_diagonal_watermark_does_not_move_the_box_of_a_turned_table() {
        let mut cell = make_seg("alpha beta", 100.0, 300.0, 60.0, 10.0);
        cell.rotation_degrees = 90.0;
        let words = segments_to_words(std::slice::from_ref(&cell), 800.0);
        let frame = crate::types::BoundingBox {
            x0: words.iter().map(|word| word.left).min().map_or(0.0, f64::from) - 1.0,
            y0: 800.0 - f64::from(words[0].top + words[0].height) - 1.0,
            x1: words
                .iter()
                .map(|word| word.left + word.width)
                .max()
                .map_or(0.0, f64::from)
                + 1.0,
            y1: 800.0 - f64::from(words[0].top) + 1.0,
        };
        let alone = turned_table_page_box(std::slice::from_ref(&cell), 800.0, &frame).expect("a turned box");

        // Three 45-degree words whose upright positions are those of the cell's. ~keep
        let (advance, cross) = cell.upright_origin();
        let (sin, cos) = 45.0_f32.to_radians().sin_cos();
        let mut segments = vec![cell];
        segments.extend((0..3).map(|_| {
            let mut mark = make_seg(
                "MARK",
                advance * cos - cross * sin,
                advance * sin + cross * cos,
                40.0,
                10.0,
            );
            mark.rotation_degrees = 45.0;
            mark
        }));

        assert_eq!(turned_table_page_box(&segments, 800.0, &frame), Some(alone));
    }

    #[test]
    fn test_segments_to_words_multiple() {
        let segs = vec![
            make_seg("Hello", 10.0, 700.0, 40.0, 12.0),
            make_seg("World", 55.0, 700.0, 40.0, 12.0),
        ];
        let words = segments_to_words(&segs, 800.0);
        assert_eq!(words.len(), 2);
        assert_eq!(words[0].text, "Hello");
        assert_eq!(words[1].text, "World");
    }

    #[test]
    fn issue_1566_touching_table_segments_merge_into_one_word() {
        let seg_a = make_seg("2 per ketel, pri", 287.864, 331.641, 46.631, 8.999996);
        let mut seg_b = make_seg("js per meter", 334.564, 331.641, 41.161, 8.999996);
        seg_b.is_bold = true;

        let words = segments_to_words(&[seg_a, seg_b], 800.0);
        let texts: Vec<&str> = words.iter().map(|word| word.text.as_str()).collect();
        assert_eq!(texts, vec!["2", "per", "ketel,", "prijs", "per", "meter"]);
    }

    /// FINDING 1 (adversarial review): determines the exact gutter, in points at a 9pt
    /// font, at which `segments_are_touching` starts fusing two *different table columns*
    /// (a "100" cell followed by a "5" cell) rather than a genuine split word. The
    /// analytic threshold is `font_size * TOUCHING_SPAN_GAP_EM_RATIO` = `9.0 * 0.025` =
    /// 0.225pt (confirmed in f32 arithmetic separately). This test pins that boundary
    /// empirically through the real `segments_to_words` path, not just the predicate.
    #[test]
    fn digit_column_fusion_boundary_for_9pt_font() {
        let font_size = 9.0_f32;
        let build = |gap: f32| {
            let seg_a = make_seg("100", 100.0, 500.0, 15.0, font_size);
            let seg_b = make_seg("5", 100.0 + 15.0 + gap, 500.0, 5.0, font_size);
            segments_to_words(&[seg_a, seg_b], 800.0)
        };

        // Just under the 0.225pt threshold: the guard still treats this as one
        // split word and fuses "100" + "5" into "1005".
        let texts: Vec<String> = build(0.20).into_iter().map(|w| w.text).collect();
        assert_eq!(
            texts,
            vec!["1005".to_string()],
            "expected fusion just below the 0.225pt threshold"
        );

        // At/just over the 0.225pt threshold: the two columns stay separate words.
        let texts: Vec<String> = build(0.25).into_iter().map(|w| w.text).collect();
        assert_eq!(
            texts,
            vec!["100".to_string(), "5".to_string()],
            "expected no fusion at/above the 0.225pt threshold"
        );
    }

    /// FINDING 1 (adversarial review), continued: is a sub-quarter-point gutter
    /// physically achievable in a real ruled table? A hairline rule stroke is
    /// commonly ~0.5pt and cell text needs a non-zero clearance from that rule on
    /// each side to avoid visually touching it (a documents-in-the-wild minimum is
    /// on the order of 0.5-1pt per side). This test uses a deliberately tight but
    /// still physically real gutter (1.5pt: a 0.5pt rule plus 0.5pt padding on each
    /// side) between two adjacent numeric-column segments and asserts they do NOT
    /// fuse — guarding the currently-unmodified behavior rather than a hypothetical.
    #[test]
    fn ruled_table_realistic_gutter_does_not_fuse_adjacent_numeric_columns() {
        let seg_a = make_seg("100", 287.864, 331.641, 15.0, 9.0);
        let seg_b = make_seg("5", 287.864 + 15.0 + 1.5, 331.641, 5.0, 9.0);
        let words = segments_to_words(&[seg_a, seg_b], 800.0);
        let texts: Vec<&str> = words.iter().map(|word| word.text.as_str()).collect();
        assert_eq!(texts, vec!["100", "5"]);
    }

    /// A BlackRock schedule of investments prints `01/15/38(c)` with the footnote marker in a
    /// 4.66pt run raised over the 8pt date, and `SE,` with the comma as its own run. Both reached
    /// the cell as two words and rendered `01/15/38 (c)` and `SE ,`.
    #[test]
    fn a_touching_trailing_marker_joins_the_word_before_it() {
        let date = make_seg("5.53%, 01/15/38", 340.0, 500.0, 72.65, 8.0);
        let marker = make_seg("(c)", 412.65, 501.9, 4.46, 4.664);
        let words = segments_to_words(&[date, marker], 800.0);
        let texts: Vec<&str> = words.iter().map(|word| word.text.as_str()).collect();
        assert_eq!(texts, vec!["5.53%,", "01/15/38(c)"]);

        let name = make_seg("Argenx SE", 309.0, 500.0, 31.36, 8.0);
        let comma = make_seg(",", 340.36, 500.0, 1.82, 8.0);
        let words = segments_to_words(&[name, comma], 800.0);
        let texts: Vec<&str> = words.iter().map(|word| word.text.as_str()).collect();
        assert_eq!(texts, vec!["Argenx", "SE,"]);
    }

    /// The marker join must not reach digits: a touching `(1,234)` or a word-spaced `(c)` stays
    /// its own word.
    #[test]
    fn a_digit_run_or_a_spaced_marker_is_not_joined_as_a_trailing_marker() {
        let label = make_seg("Total", 100.0, 500.0, 20.0, 8.0);
        let amount = make_seg("(1,234)", 120.0, 500.0, 25.0, 8.0);
        let words = segments_to_words(&[label, amount], 800.0);
        let texts: Vec<&str> = words.iter().map(|word| word.text.as_str()).collect();
        assert_eq!(texts, vec!["Total", "(1,234)"]);

        let date = make_seg("01/15/38", 100.0, 500.0, 30.0, 8.0);
        let marker = make_seg("(c)", 132.0, 500.0, 4.5, 4.664);
        let words = segments_to_words(&[date, marker], 800.0);
        let texts: Vec<&str> = words.iter().map(|word| word.text.as_str()).collect();
        assert_eq!(texts, vec!["01/15/38", "(c)"]);
    }

    /// embedded_images_tables.pdf prints the header `resistance (Ω)` with `Ω` from a symbol
    /// font: `(` ends 0.026pt before `Ω` starts and `)` starts 0.006pt after it ends. Both
    /// brackets touch the symbol, so the cell is `(Ω)`; a spaced `(` stays apart.
    #[test]
    fn brackets_touching_a_symbol_from_another_font_join_it() {
        let label = make_seg("resistance (", 309.43, 500.0, 36.43, 6.5);
        let ohm = make_seg("\u{3a9}", 345.88, 500.0, 5.04, 6.5);
        let close = make_seg(")", 350.93, 500.0, 2.41, 6.5);
        let words = segments_to_words(&[label, ohm, close], 800.0);
        let texts: Vec<&str> = words.iter().map(|word| word.text.as_str()).collect();
        assert_eq!(texts, vec!["resistance", "(\u{3a9})"]);

        let label = make_seg("resistance (", 309.43, 500.0, 36.43, 6.5);
        let ohm = make_seg("\u{3a9}", 348.0, 500.0, 5.04, 6.5);
        let words = segments_to_words(&[label, ohm], 800.0);
        let texts: Vec<&str> = words.iter().map(|word| word.text.as_str()).collect();
        assert_eq!(texts, vec!["resistance", "(", "\u{3a9}"]);
    }

    #[test]
    fn test_post_process_rejects_prose_as_table() {
        let table = vec![
            vec![
                "Foreword".into(),
                "".into(),
                "".into(),
                "".into(),
                "".into(),
                "ISO 21111-10:2021(E)".into(),
                "".into(),
                "".into(),
            ],
            vec![
                "ISO".into(),
                "(the".into(),
                "International".into(),
                "Organization".into(),
                "for".into(),
                "Standardization)is".into(),
                "a".into(),
                "worldwide".into(),
            ],
            vec![
                "bodies".into(),
                "(ISO".into(),
                "member".into(),
                "bodies).The".into(),
                "work".into(),
                "of".into(),
                "preparing".into(),
                "International".into(),
            ],
            vec![
                "through".into(),
                "ISO".into(),
                "technical".into(),
                "committees.Each".into(),
                "member".into(),
                "body".into(),
                "interested".into(),
                "in".into(),
            ],
        ];
        let result = post_process_table(table, false, false);
        assert!(result.is_none(), "Prose-like table should be rejected");
    }

    #[test]
    fn test_post_process_accepts_real_table() {
        let table = vec![
            vec!["Name".into(), "Department".into(), "Annual Salary".into()],
            vec!["John Smith".into(), "Engineering Dept".into(), "$95,000".into()],
            vec!["Jane Doe".into(), "Marketing Team".into(), "$88,500".into()],
            vec!["Bob Johnson".into(), "Sales Division".into(), "$92,000".into()],
            vec!["Alice Williams".into(), "Human Resources".into(), "$85,000".into()],
        ];
        let result = post_process_table(table, false, false);
        assert!(result.is_some(), "Real table should be accepted");
    }

    #[test]
    fn dense_numeric_matrix_survives_anti_prose_guards() {
        let mut table = vec![
            (0..DENSE_NUMERIC_MIN_COLUMNS)
                .map(|col| format!("Column {col}"))
                .collect(),
        ];
        for row in 0..DENSE_NUMERIC_MIN_DATA_ROWS {
            table.push(
                (0..DENSE_NUMERIC_MIN_COLUMNS)
                    .map(|col| {
                        if col == 0 {
                            format!("{:03}", row)
                        } else {
                            "1.000".to_string()
                        }
                    })
                    .collect(),
            );
        }

        let processed = post_process_table(table, true, false).expect("dense numeric matrix should be retained");
        assert!(is_well_formed_table(&processed));
    }

    #[test]
    fn compact_numeric_boundary_does_not_bypass_anti_prose_guards() {
        for columns in [3, 5] {
            let mut table = vec![(0..columns).map(|col| format!("Column {col}")).collect()];
            table.extend((0..5).map(|_| vec!["1.000".to_string(); columns]));

            let accepted =
                post_process_table(table, true, false).is_some_and(|processed| is_well_formed_table(&processed));
            assert!(!accepted, "repetitive {columns}-column compact grid must be rejected");
        }
    }

    fn dense_grid_with_columns(columns: usize, rows: usize) -> Vec<Vec<String>> {
        let mut table = vec![(0..columns).map(|column| format!("Column {column}")).collect()];
        table.extend((0..rows).map(|row| (0..columns).map(|column| format!("{}.{column}", row + 1)).collect()));
        table
    }

    #[test]
    fn prunes_one_empty_header_interior_track_and_preserves_lone_text() {
        let mut table = dense_grid_with_columns(7, SPURIOUS_COLUMN_MIN_DATA_ROWS);
        table[0][3].clear();
        for row in table.iter_mut().skip(1) {
            row[3].clear();
        }
        *table.last_mut().expect("data row") = vec![
            "footer note".into(),
            "continues here".into(),
            "with text".into(),
            "sustained".into(),
            "near table".into(),
            "boundary words".into(),
            "end".into(),
        ];

        assert!(prune_spurious_interior_column(&mut table, true, None));
        assert_eq!(table[0].len(), 6);
        assert!(
            table
                .last()
                .expect("data row")
                .iter()
                .any(|cell| cell.contains("sustained"))
        );
    }

    #[test]
    fn preserves_legitimate_named_sparse_column() {
        let mut table = dense_grid_with_columns(7, SPURIOUS_COLUMN_MIN_DATA_ROWS);
        table[0][3] = "Optional flag".into();
        for row in table.iter_mut().skip(1) {
            row[3].clear();
        }
        table.last_mut().expect("data row")[3] = "Y".into();

        assert!(!prune_spurious_interior_column(&mut table, true, None));
        assert_eq!(table[0].len(), 7);
        assert_eq!(table[0][3], "Optional flag");
    }

    #[test]
    fn preserves_unnamed_sparse_column_populated_in_table_body() {
        let mut table = dense_grid_with_columns(7, SPURIOUS_COLUMN_MIN_DATA_ROWS);
        table[0][3].clear();
        for row in table.iter_mut().skip(1) {
            row[3].clear();
        }
        let middle = table.len() / 2;
        table[middle] = vec![
            "boundary note".into(),
            "continues here".into(),
            "with text".into(),
            "sustained".into(),
            "inside table".into(),
            "body words".into(),
            "end".into(),
        ];

        assert!(!prune_spurious_interior_column(&mut table, true, None));
        assert_eq!(table[0].len(), 7);
        assert_eq!(table[middle][3], "sustained");
    }

    #[test]
    fn preserves_multiple_sparse_interior_columns() {
        let mut table = dense_grid_with_columns(8, SPURIOUS_COLUMN_MIN_DATA_ROWS);
        for column in [2, 5] {
            table[0][column].clear();
            for row in table.iter_mut().skip(1) {
                row[column].clear();
            }
        }

        assert!(!prune_spurious_interior_column(&mut table, true, None));
        assert_eq!(table[0].len(), 8);
    }

    #[test]
    fn sparse_track_does_not_turn_prose_into_table() {
        let mut table = vec![vec![String::new(); 7]];
        table.extend((0..SPURIOUS_COLUMN_MIN_DATA_ROWS).map(|row| {
            vec![
                format!("section {row}"),
                format!("page {row}"),
                "quick".into(),
                String::new(),
                "brown".into(),
                "fox".into(),
                "continues".into(),
            ]
        }));

        let accepted = post_process_table(table, true, false).is_some_and(|processed| is_well_formed_table(&processed));
        assert!(!accepted);
    }

    #[test]
    fn repeated_row_shape_finds_three_numeric_fields_after_two_row_header() {
        let table = vec![
            vec![
                "Report 2024".into(),
                "Patient status".into(),
                "Metric 70".into(),
                "Treatment group".into(),
                "Metric 91".into(),
                "Final outcome".into(),
            ],
            vec![
                "".into(),
                "".into(),
                "(score)".into(),
                "".into(),
                "(years)".into(),
                "".into(),
            ],
            vec![
                "R1".into(),
                "active".into(),
                "4.36".into(),
                "A".into(),
                "52".into(),
                "SVR".into(),
            ],
            vec![
                "R2".into(),
                "active".into(),
                "6.37".into(),
                "B".into(),
                "35".into(),
                "SVR".into(),
            ],
            vec![
                "R3".into(),
                "active".into(),
                "7.84".into(),
                "A".into(),
                "46".into(),
                "SVR".into(),
            ],
        ];

        assert_eq!(find_data_start(&table, true), 2);
        assert_eq!(find_data_start(&table, false), 0);
    }

    #[test]
    fn issue_1558_parts_rows_keep_source_order_when_a_later_row_has_more_digits() {
        let table: Vec<Vec<String>> = (1..=18)
            .map(|row| {
                vec![
                    format!("{row} 8000{row:02}"),
                    "Fastening screw".into(),
                    format!("{row},10"),
                    if row == 7 {
                        "package of 30".into()
                    } else {
                        "available".into()
                    },
                ]
            })
            .collect();

        // Rows 1-6 already carry digits in two of row 7's three digit columns, so they are
        // data, not a six-row header to be merged and demoted out of order.
        assert_eq!(find_data_start(&table, true), 0);
        let processed = post_process_table(table, true, false).expect("dense parts table should remain valid");

        assert_eq!(processed.len(), 18);
        for (index, row) in processed.iter().enumerate() {
            let article = format!("8000{:02}", index + 1);
            assert!(
                row.iter().any(|cell| cell.contains(&article)),
                "row {index} must hold {article}: {row:?}"
            );
        }
    }

    #[test]
    fn issue_1558_surplus_text_header_rows_are_demoted_not_dropped() {
        let mut table: Vec<Vec<String>> = ["Catalogue", "Fasteners", "Screws and bolts", "Stainless steel"]
            .iter()
            .map(|title| vec![(*title).to_string(), String::new(), String::new(), String::new()])
            .collect();
        table.extend((1..=12).map(|row| {
            vec![
                format!("{row} 8000{row:02}"),
                "Fastening screw".into(),
                format!("{row},10"),
                format!("package of {}", row * 10),
            ]
        }));

        assert_eq!(find_data_start(&table, true), 4);
        let processed = post_process_table(table, true, false).expect("dense parts table should remain valid");

        // Four text header rows become one merged header plus two demoted data rows.
        assert_eq!(processed.len(), 15);
        assert!(processed[0][0].contains("Screws and bolts") && processed[0][0].contains("Stainless steel"));
        assert_eq!(processed[1][0], "Catalogue");
        assert_eq!(processed[2][0], "Fasteners");
        assert!(processed[3][0].contains("800001"));
    }

    #[test]
    fn narrow_holdings_table_starts_data_before_a_label_with_digits() {
        let table: Vec<Vec<String>> = [
            ["Kazakhstan - 0.0%(c)", "", ""],
            ["Halyk Savings Bank of Kazakhstan", "", ""],
            ["JSC, GDR", "28,078", "$ 697,332"],
            ["Kaspi.KZ JSC, ADR", "13,193", "1,040,928"],
            ["", "", "1,738,260"],
            ["NXP Semiconductors NV", "107,259", "22,928,757"],
            ["Teya Services Ltd., Series C, (Acquired", "", ""],
            ["06/03/24, cost $10,172,087)(d)(f)(j)", "5,237", "1,557,536"],
            ["Wolters Kluwer NV", "38,856", "6,052,172"],
        ]
        .iter()
        .map(|row| row.iter().map(|cell| (*cell).to_string()).collect())
        .collect();

        assert_eq!(find_data_start(&table, true), 2);
        assert_eq!(find_data_start(&table, false), 2);
    }

    #[test]
    fn ledger_group_row_under_the_header_is_body() {
        let table = string_grid(&[
            &["Narration", "Debit", "Credit", "Balance"],
            &["02 Jan 2026", "", "", ""],
            &["NIP CR/KEMI AJALA/PAYMENT/1082988018", "", "191,199.00", "574,232.00"],
            &["03 Jan 2026", "", "", ""],
            &["NIP CR/KEMI MBA/PAYMENT/2040572773", "", "61,008.00", "635,240.00"],
            &["04 Jan 2026", "", "", ""],
            &["ATM WDL 62144121", "35,789.00", "", "599,451.00"],
            &["05 Jan 2026", "", "", ""],
        ]);
        assert_eq!(find_data_start(&table, true), 1);
    }

    #[test]
    fn ledger_transaction_without_digits_in_its_description_is_body() {
        let table = string_grid(&[
            &["Narration", "Debit", "Credit", "Balance"],
            &["CARD PAYMENT PALM MART LAGOS NG", "59,887.81", "", "7,135,500.74"],
            &["WEB PURCHASE BAOBAB FUELS 0260702369", "14,465.71", "", "7,121,035.03"],
            &["CARD PAYMENT SUNRISE PHARMACY", "52,753.00", "", "7,068,282.03"],
            &["INWARD TRANSFER", "", "65,797.91", "7,134,079.94"],
            &["POS PURCHASE GINGER KITCHEN", "20,000.00", "", "7,114,079.94"],
        ]);
        assert_eq!(find_data_start(&table, true), 1);
    }

    #[test]
    fn second_header_line_of_bare_years_joins_the_header() {
        let table = string_grid(&[
            &["Account", "Opening", "Movement", "Closing"],
            &["name", "2025", "", "2026"],
            &["Cash 1001", "1200", "", "1500"],
            &["Receivables 1100", "4000", "", "3750"],
            &["Inventory 1200", "2100", "", "2200"],
        ]);
        assert_eq!(find_data_start(&table, true), 2);
    }

    #[test]
    fn ledger_row_of_whole_amounts_is_not_a_year_header() {
        for balance in ["2050", "2005"] {
            let table = string_grid(&[
                &["Narration", "Debit", "Credit", "Balance"],
                &["Rent", "2000", "", balance],
                &["Invoice 123", "100", "", "1950"],
                &["Power", "150", "", "1800"],
                &["Water", "100", "", "1700"],
                &["Refund", "", "300", "2000"],
            ]);
            assert_eq!(find_data_start(&table, true), 1, "{balance}");
        }
    }

    #[test]
    fn a_code_misread_without_digits_opens_the_data() {
        let table = |codes: [&str; 4]| -> Vec<Vec<String>> {
            [
                ["", "", "Table 3-12.", "Encoding of Descriptors"],
                ["Value", "Type", "", "Description"],
                [codes[0], "General", "", "Null descriptor"],
                [codes[1], "TLB: 4", "", "KByte pages, 4-way"],
                [codes[2], "TLB: 4", "", "MByte pages, fully associative"],
                [codes[3], "TLB: 4", "", "KByte pages, 64 entries"],
            ]
            .iter()
            .map(|row| row.iter().map(|cell| (*cell).to_string()).collect())
            .collect()
        };

        for layout_guided in [false, true] {
            let start = |codes| find_data_start(&table(codes), layout_guided);
            assert_eq!(start(["OOH", "01H", "02H", "03H"]), 2);
            assert_eq!(start(["Code", "01H", "02H", "03H"]), 3, "a label stays in the header");
            assert_eq!(start(["ISO", "100", "200", "400"]), 3, "plain numbers are no codes");
            assert_eq!(start(["OOH", "01H", "02K", "03H"]), 3, "the shape must repeat");
        }
    }

    #[test]
    fn complete_label_row_is_the_whole_header_above_section_rows() {
        let table: Vec<Vec<String>> = [
            ["Security", "Shares", "Value"],
            ["Kazakhstan - 0.0%(c)", "", ""],
            ["Halyk Savings Bank of Kazakhstan", "", ""],
            ["JSC, GDR", "28,078", "$ 697,332"],
            ["Teya Services Ltd., Series C, (Acquired", "", ""],
            ["06/03/24, cost $10,172,087)(d)(f)(j)", "5,237", "1,557,536"],
        ]
        .iter()
        .map(|row| row.iter().map(|cell| (*cell).to_string()).collect())
        .collect();

        assert_eq!(find_data_start(&table, true), 1);
        assert_eq!(find_data_start(&table, false), 1);
    }

    #[test]
    fn label_digit_row_without_earlier_data_rows_keeps_its_header_prefix() {
        let table: Vec<Vec<String>> = [
            ["Schedule of rates", "", ""],
            ["Effective 2025", "", ""],
            ["Class", "Rate", "Limit"],
            ["Plan 1", "1.25", "100"],
            ["Plan 2", "1.50", "200"],
        ]
        .iter()
        .map(|row| row.iter().map(|cell| (*cell).to_string()).collect())
        .collect();

        assert_eq!(find_data_start(&table, true), 3);
    }

    #[test]
    fn categorical_subtotal_does_not_hide_leading_numeric_data_row() {
        let table = vec![
            vec![
                "R1".into(),
                "New York".into(),
                "4.36".into(),
                "needs review".into(),
                "52".into(),
                "SVR".into(),
            ],
            vec![
                "Subtotal for region".into(),
                "".into(),
                "".into(),
                "".into(),
                "".into(),
                "".into(),
            ],
            vec![
                "R2".into(),
                "active".into(),
                "6.37".into(),
                "B".into(),
                "35".into(),
                "SVR".into(),
            ],
            vec![
                "R3".into(),
                "active".into(),
                "7.84".into(),
                "A".into(),
                "46".into(),
                "SVR".into(),
            ],
            vec![
                "R4".into(),
                "active".into(),
                "5.12".into(),
                "B".into(),
                "41".into(),
                "SVR".into(),
            ],
        ];

        assert_eq!(find_data_start(&table, true), 0);
    }

    #[test]
    fn repeated_shape_does_not_skip_numeric_rows_without_header_gap() {
        let table = vec![
            vec!["1".into(), "2".into(), "3".into(), "".into(), "5".into(), "".into()],
            vec!["1".into(), "2".into(), "".into(), "4".into(), "5".into(), "".into()],
            vec!["1".into(), "2".into(), "3".into(), "4".into(), "".into(), "".into()],
            vec!["1".into(), "2".into(), "3".into(), "4".into(), "".into(), "".into()],
            vec!["1".into(), "2".into(), "3".into(), "4".into(), "".into(), "".into()],
        ];

        assert_eq!(find_data_start(&table, true), 0);
    }

    #[test]
    fn retains_large_scalar_table_with_numeric_multiline_header() {
        let mut table = vec![
            vec![
                "".into(),
                "".into(),
                "".into(),
                "".into(),
                "".into(),
                "".into(),
                "Core amino".into(),
                "acid".into(),
                "".into(),
                "".into(),
                "".into(),
            ],
            vec![
                "Patient".into(),
                "Genotype".into(),
                "Viral load".into(),
                "".into(),
                "Sex".into(),
                "Age".into(),
                "70".into(),
                "91".into(),
                "rs12979860".into(),
                "End of treatment".into(),
                "".into(),
            ],
            vec![
                "no".into(),
                "".into(),
                "(10 IU/ml) 6".into(),
                "".into(),
                "".into(),
                "(years)".into(),
                "".into(),
                "".into(),
                "".into(),
                "response".into(),
                "a".into(),
            ],
        ];
        for row in 1..=SPURIOUS_COLUMN_MIN_DATA_ROWS {
            table.push(vec![
                format!("R{row}"),
                "1a".into(),
                format!("{}.36", row + 3),
                String::new(),
                if row % 2 == 0 { "F".into() } else { "M".into() },
                format!("{}.6", row + 30),
                "R".into(),
                "C".into(),
                if row % 2 == 0 { "CT".into() } else { "CC".into() },
                "SVR".into(),
                String::new(),
            ]);
        }
        table.push(vec![
            "a SVR, sustained".into(),
            "virologic response;".into(),
            "non-SVR, no".into(),
            "sustained".into(),
            "virologic".into(),
            "response".into(),
            "".into(),
            "".into(),
            "".into(),
            "".into(),
            "".into(),
        ]);

        let processed = post_process_table(table, true, false).expect("large scalar table should be retained");
        assert_eq!(processed[0].len(), 9);
        assert!(processed[0][0].contains("Patient"));
        assert!(is_well_formed_table(&processed));
    }

    #[test]
    fn test_column_text_flow_rejects_multicolumn_prose() {
        let table = vec![
            vec!["Header Left".into(), "Header Right".into()],
            vec![
                "The results of this experiment show that the proposed method".into(),
                "significantly outperforms the baseline in all metrics tested".into(),
            ],
            vec![
                "across multiple datasets including the standard benchmark".into(),
                "suite commonly used in the literature for evaluation of".into(),
            ],
            vec![
                "natural language processing tasks and related problems".into(),
                "involving text classification and information extraction".into(),
            ],
            vec![
                "methods that rely on deep learning architectures with".into(),
                "attention mechanisms and transformer-based embeddings".into(),
            ],
        ];
        let result_unsupervised = post_process_table(table.clone(), false, false);
        assert!(
            result_unsupervised.is_none(),
            "Multi-column prose should be rejected in unsupervised mode"
        );
        let result_guided = post_process_table(table, true, false);
        assert!(
            result_guided.is_none(),
            "Multi-column prose should be rejected in layout-guided mode"
        );
    }

    #[test]
    fn test_column_text_flow_accepts_real_two_column_table() {
        let table = vec![
            vec!["Feature".into(), "Description".into()],
            vec!["Authentication.".into(), "OAuth 2.0 with JWT tokens.".into()],
            vec!["Rate Limiting.".into(), "100 requests per minute.".into()],
            vec!["Caching.".into(), "Redis-backed with TTL.".into()],
            vec!["Monitoring.".into(), "Prometheus metrics endpoint.".into()],
        ];
        let result = post_process_table(table, true, false);
        assert!(
            result.is_some(),
            "Real 2-column table with proper sentence endings should be accepted"
        );
    }

    #[test]
    fn categorical_columns_before_numeric_values_are_not_prose_flow() {
        let small: Vec<Vec<String>> =
            std::iter::once(["Vessel", "Cargo", "Berth", "Tonnes"].map(str::to_owned).to_vec())
                .chain(
                    ["Marigold", "Sandpiper", "Thornbury", "Wexford", "Kittiwake", "Halcyon"]
                        .into_iter()
                        .zip(["timber", "barley", "copper", "gravel", "linen", "salt"])
                        .enumerate()
                        .map(|(i, (vessel, cargo))| {
                            vec![
                                vessel.into(),
                                cargo.into(),
                                (31 + i).to_string(),
                                (407 + 13 * i).to_string(),
                            ]
                        }),
                )
                .collect();
        let second: Vec<Vec<String>> = std::iter::once(
            ["Pier", "Goods", "Arrive", "Depart", "Weight"]
                .map(str::to_owned)
                .to_vec(),
        )
        .chain(
            [
                "timber", "barley", "copper", "gravel", "linen", "salt", "slate", "wool", "hops", "oats",
            ]
            .into_iter()
            .enumerate()
            .map(|(i, cargo)| {
                vec![
                    format!("Pier {}", char::from(b'A' + u8::try_from(i).unwrap())),
                    cargo.into(),
                    format!("{}:3{i}", 5 + i),
                    format!("{}:4{i}", 13 + i),
                    format!("{}.{i}", 41 + i),
                ]
            }),
        )
        .collect();
        for grid in [small, second] {
            assert!(has_compact_categorical_numeric_grid(&grid));
            assert_eq!(post_process_table(grid.clone(), false, false), Some(grid));
        }

        let prose: Vec<Vec<String>> =
            std::iter::once(["First", "Second", "Third", "Fourth"].map(str::to_owned).to_vec())
                .chain((0..6).map(|_| {
                    [
                        "The result of this experiment",
                        "continues in the next column",
                        "and follows the same",
                        "sentence here",
                    ]
                    .map(str::to_owned)
                    .to_vec()
                }))
                .collect();
        assert!(!has_compact_categorical_numeric_grid(&prose));
        assert!(reject_text_flow(&prose, false, false).is_none());
    }

    #[test]
    fn test_column_text_flow_not_triggered_with_few_rows() {
        let table = vec![
            vec!["Left".into(), "Right".into()],
            vec![
                "some text without ending punct".into(),
                "continues here in lowercase".into(),
            ],
            vec!["another partial sentence".into(), "flowing into next column".into()],
        ];
        let _ = post_process_table(table, true, false);
    }

    #[test]
    fn test_layout_guided_rejects_prose_with_long_cells() {
        let long_cell = "a".repeat(120);
        let table = vec![
            vec!["Header A".into(), "Header B".into()],
            vec![long_cell.clone(), long_cell.clone()],
            vec![long_cell.clone(), long_cell.clone()],
            vec![long_cell.clone(), long_cell.clone()],
            vec![long_cell.clone(), long_cell.clone()],
        ];
        let result = post_process_table(table, true, false);
        assert!(
            result.is_none(),
            "Layout-guided should reject tables with overwhelmingly long cells"
        );
    }

    #[test]
    fn test_layout_guided_accepts_table_with_some_long_cells() {
        let table = vec![
            vec!["Feature Name".into(), "Description".into()],
            vec![
                "User Authentication Module".into(),
                "Handles login, logout, and session management for users.".into(),
            ],
            vec![
                "Rate Limiting Service".into(),
                "Controls API request rates per client and endpoint.".into(),
            ],
            vec!["Cache Layer".into(), "Short desc.".into()],
            vec![
                "Monitoring Dashboard".into(),
                "Displays real-time metrics and alerting configuration.".into(),
            ],
        ];
        let result = post_process_table(table, true, false);
        assert!(
            result.is_some(),
            "Layout-guided table with some long cells should be accepted"
        );
    }

    #[test]
    fn test_layout_guided_rejects_dominant_column() {
        let table = vec![
            vec!["Tag".into(), "Content".into()],
            vec!["x".into(), "This is a very long paragraph of text that contains almost all content in the table and dwarfs the tag column.".into()],
            vec!["y".into(), "Another massive block of text that makes the first column insignificant by comparison in terms of character count.".into()],
            vec!["z".into(), "Yet more extensive content that further skews the distribution of characters heavily toward this second column here.".into()],
        ];
        let result = post_process_table(table, true, false);
        assert!(
            result.is_none(),
            "Layout-guided should reject tables with >92% text in one column"
        );
    }

    #[test]
    fn issue_1970_accepts_label_value_table_with_dominant_label_column() {
        let table = vec![
            vec!["Nutrient".into(), "Value".into(), String::new()],
            vec!["Calories from saturated fat".into(), "186".into(), "6/44".into()],
            vec!["Total carbohydrate per serving".into(), "31g".into(), String::new()],
            vec!["Dietary fibre per serving".into(), "2g".into(), String::new()],
            vec!["Total sugars per serving".into(), "8g".into(), String::new()],
            vec!["Includes added sugars".into(), "4g".into(), String::new()],
            vec!["Protein per serving".into(), "6g".into(), String::new()],
            vec!["Vitamin D per serving".into(), "2mcg".into(), String::new()],
            vec!["Calcium per serving".into(), "260mg".into(), String::new()],
            vec!["Iron per serving".into(), "8mg".into(), String::new()],
        ];

        let processed = post_process_table(table, false, false).expect("label/value table must be retained");

        assert_eq!(processed.len(), 10);
        assert_eq!(processed[0].len(), 2);
        assert!(processed[1][1].contains("186"));
        assert!(processed[1][1].contains("6/44"));
    }

    #[test]
    fn issue_1970_rejects_dominant_first_column_without_numeric_values() {
        let table = vec![
            vec!["Label".into(), "Value".into()],
            vec![
                "Extended shipping and handling description field".into(),
                "pending".into(),
            ],
            vec!["Extended customer service description field".into(), "unknown".into()],
            vec!["Extended fulfillment status description field".into(), "missing".into()],
        ];

        assert!(post_process_table(table, true, false).is_none());
    }

    #[test]
    fn issue_1970_rejects_label_value_shape_dominated_by_value_column() {
        let table = vec![
            vec!["Label".into(), "Value".into()],
            vec!["A".into(), "1234567890123456789012345678901234567890".into()],
            vec!["B".into(), "2345678901234567890123456789012345678901".into()],
            vec!["C".into(), "3456789012345678901234567890123456789012".into()],
        ];

        assert!(post_process_table(table, true, false).is_none());
    }

    #[test]
    fn test_layout_guided_single_word_prose_rejected() {
        let table = vec![
            vec!["A".into(), "B".into(), "C".into(), "D".into(), "E".into(), "F".into()],
            vec![
                "The".into(),
                "quick".into(),
                "brown".into(),
                "fox".into(),
                "jumps".into(),
                "over".into(),
            ],
            vec![
                "the".into(),
                "lazy".into(),
                "dog".into(),
                "and".into(),
                "runs".into(),
                "away".into(),
            ],
            vec![
                "from".into(),
                "the".into(),
                "big".into(),
                "bad".into(),
                "wolf".into(),
                "today".into(),
            ],
            vec![
                "who".into(),
                "was".into(),
                "very".into(),
                "mean".into(),
                "and".into(),
                "scary".into(),
            ],
            vec![
                "but".into(),
                "the".into(),
                "fox".into(),
                "was".into(),
                "too".into(),
                "fast".into(),
            ],
            vec![
                "for".into(),
                "the".into(),
                "wolf".into(),
                "to".into(),
                "ever".into(),
                "catch".into(),
            ],
        ];
        let result = post_process_table(table, true, false);
        assert!(
            result.is_none(),
            "Layout-guided should reject tables with >85% single-word cells"
        );
    }

    #[test]
    fn test_row_continuation_rejects_prose_flowing_across_rows() {
        let mut table = vec![vec!["Left Column".into(), "Right Column".into()]];
        let prose_pairs = vec![
            ("The experiment was conducted", "over several weeks and the"),
            ("results clearly demonstrate", "that the proposed method is"),
            ("superior to existing approaches", "because it leverages novel"),
            ("techniques developed in our", "laboratory during the past"),
            ("decade of intensive research", "on machine learning systems"),
        ];
        for (left, right) in prose_pairs {
            table.push(vec![left.into(), right.into()]);
        }
        let result = post_process_table(table.clone(), false, false);
        assert!(
            result.is_none(),
            "Row-continuation prose should be rejected in unsupervised mode"
        );
        let result_guided = post_process_table(table, true, false);
        assert!(
            result_guided.is_none(),
            "Row-continuation prose should be rejected in layout-guided mode"
        );
    }

    fn row(cells: &[&str]) -> Vec<String> {
        cells.iter().map(|cell| (*cell).to_string()).collect()
    }

    /// nougat_005 pages 3 and 5: a commitment paragraph's line broke mid-word and its next line
    /// returned to an earlier column, leaving the broken cell's column empty.
    #[test]
    fn a_prose_line_returning_to_an_earlier_column_reads_as_prose() {
        let broken = row(&[
            "Your organisation is committed to:",
            "Ensuring that rigorous processes are implemented to collect data for the purpos",
        ]);
        let returned = row(&["es of monitoring the performance of the closed loop collaboration.", ""]);
        assert!(line_returns_to_row_start(&broken, &returned));

        let broken = row(&[
            "",
            "Your organisation",
            "is committed to: Investigating opportunities to divert more than 50% of solid waste generated at f",
        ]);
        let returned = row(&[
            "",
            "acilities (factories, warehouses, offices, retail stores etc.) from landfill.",
            "",
        ]);
        assert!(line_returns_to_row_start(&broken, &returned));
    }

    #[test]
    fn a_paragraph_of_three_lines_cut_into_cells_is_not_a_table() {
        let paragraphs = [
            vec![
                row(&[
                    "Beyond the courtyard,",
                    "a narrow pathway",
                    "led toward the lighthouse. During",
                ]),
                row(&[
                    "at midday,",
                    "the keeper inspected a brass compass and",
                    "repaired a cracked",
                ]),
                row(&["window before supper.", "", ""]),
            ],
            vec![
                row(&["Across the quiet harbor, fishing boats arrived", "with silver baskets."]),
                row(&[
                    "Neighbors delivered warm bread to the dock and counted",
                    "lamps while the",
                ]),
                row(&["evening tide rose gently.", ""]),
            ],
            vec![
                row(&[
                    "The coastal",
                    "archive",
                    "opened",
                    "its wooden shutters before sunrise. Volunteers",
                    "",
                    "",
                ]),
                row(&[
                    "carried",
                    "maps into the",
                    "reading",
                    "room",
                    "and carefully recorded",
                    "each original",
                ]),
                row(&["label", "beside the central", "register.", "", "", ""]),
            ],
        ];
        for paragraph in paragraphs {
            assert!(is_short_paragraph(&paragraph), "{paragraph:?}");
            assert_eq!(post_process_table(paragraph, false, false), None);
        }
    }

    #[test]
    fn a_small_table_of_words_is_not_a_paragraph() {
        let table = |last: [&str; 2], value: &str| {
            vec![
                row(&["Name of the option in the file", "What the option does there"]),
                row(&["maximum number of open network", value]),
                row(&last),
            ]
        };
        let value = "how many clients may wait";
        assert!(is_short_paragraph(&table(["connections.", ""], value)));
        assert!(!is_short_paragraph(&table(["connections.", "in the queue"], value)));
        assert!(!is_short_paragraph(&table(["connections", ""], value)));
        assert!(!is_short_paragraph(&table(["Connections.", ""], value)));
        assert!(!is_short_paragraph(&table(
            ["connections.", ""],
            "up to 100 clients may wait"
        )));
        assert!(!is_short_paragraph(&table(["connections.", ""], "limit")));
    }

    #[test]
    fn a_table_of_wrapped_cells_is_not_a_paragraph_cut_at_word_spaces() {
        let table = |first: [&str; 4], last: [&str; 4]| {
            vec![
                row(&first),
                row(&["name of the", "folder that holds", "the maps", "of the coast"]),
                row(&last),
            ]
        };
        let first = ["the option and", "what it does", "in the", "reading room"];
        let last = ["harbor", "and the", "river.", ""];
        assert!(is_short_paragraph(&table(first, last)));
        // A label in the first row, a blank before a cell, and two cells that each end a sentence.
        assert!(!is_short_paragraph(&table(
            ["the option and", "What it does", "in the", "reading room"],
            last
        )));
        assert!(!is_short_paragraph(&table(first, ["harbor", "", "river.", ""])));
        assert!(!is_short_paragraph(&table(first, ["harbor.", "And the", "river.", ""])));
    }

    #[test]
    fn a_table_row_after_a_long_unpunctuated_cell_is_not_a_returning_line() {
        let described = row(&["timeout", "maximum number of seconds the client waits for a reply"]);
        assert!(!line_returns_to_row_start(
            &described,
            &row(&["retries", "how often a failed request is sent again"])
        ));
        assert!(!line_returns_to_row_start(
            &described,
            &row(&["", "before the request is abandoned"])
        ));
        assert!(!line_returns_to_row_start(
            &row(&["Operating expenses for the year ended", "1,234"]),
            &row(&["excluding depreciation", ""])
        ));
        assert!(!line_returns_to_row_start(
            &row(&["Note", "short wrapped label"]),
            &row(&["continued", ""])
        ));
    }

    #[test]
    fn test_row_continuation_accepts_table_with_sentence_endings() {
        let table = vec![
            vec!["Parameter".into(), "Value".into()],
            vec!["Max connections.".into(), "100 per host.".into()],
            vec!["Timeout.".into(), "30 seconds.".into()],
            vec!["Retry policy.".into(), "Exponential backoff.".into()],
            vec!["Cache TTL.".into(), "3600 seconds.".into()],
            vec!["Rate limit.".into(), "1000 req/min.".into()],
        ];
        let result = post_process_table(table, true, false);
        assert!(
            result.is_some(),
            "Table with proper sentence endings should not be rejected by row-continuation check"
        );
    }

    #[test]
    fn test_row_continuation_accepts_wrapped_labels_with_recurring_numeric_tracks() {
        let mut table = vec![vec![
            "Characteristic".into(),
            "Group A".into(),
            "Group B".into(),
            "Group C".into(),
            "P A/B".into(),
            "P A/C".into(),
        ]];
        for row in 0..8 {
            table.push(vec![
                format!("wrapped label {row}"),
                format!("{}", 100 + row),
                format!("{}", 200 + row),
                format!("{}", 300 + row),
                format!("0.0{row}"),
                format!("0.1{row}"),
            ]);
        }

        let result = post_process_table(table, true, false);
        assert!(
            result.is_some(),
            "three or more recurring numeric tracks must override sentence-flow evidence from wrapped labels"
        );
    }

    #[test]
    fn test_row_continuation_rejects_prose_with_incidental_numeric_tracks() {
        let mut table = vec![vec![
            "Narrative".into(),
            "Measure A".into(),
            "Measure B".into(),
            "Measure C".into(),
        ]];
        for row in 0..8 {
            let incidental = row < 5;
            table.push(vec![
                format!("continuing prose row {row}"),
                if incidental {
                    format!("{}", 100 + row)
                } else {
                    "across".into()
                },
                if incidental {
                    format!("{}", 200 + row)
                } else {
                    "several".into()
                },
                if incidental {
                    format!("{}", 300 + row)
                } else {
                    "columns".into()
                },
            ]);
        }

        assert!(
            post_process_table(table, true, false).is_none(),
            "three incidental numeric tracks in five of eight prose rows must not bypass prose-flow rejection"
        );
    }

    #[test]
    fn side_by_side_prose_columns_that_each_wrap_are_not_a_table() {
        let rows: [[&str; 2]; 10] = [
            ["SUMMARY", "INDICATORS"],
            [
                "For the 2021 APCO Annual Report, Myer Holdings Limited",
                "This Annual Report shows the organisation's performance",
            ],
            [
                "has achieved Level 3 (Advanced) for the core criteria. All se",
                "against the APCO Packaging Sustainability Framework.",
            ],
            ["ven core criteria were answered and six out of six recommended", ""],
            ["criteria were answered.", "CORE: All core criteria."],
            ["", "TOTAL: Sum of all core and answered recommended"],
            ["", "criteria."],
            ["", "LEADERSHIP: All criteria that defines leadership on"],
            ["", "packaging sustainability."],
            ["", "OPERATIONS: All criteria related to business operations."],
        ];
        let table: Vec<Vec<String>> = rows
            .iter()
            .map(|row| row.iter().map(|cell| (*cell).to_string()).collect())
            .collect();
        // Two columns, as the OCR grid of that page is after its empty tracks merge away.
        assert!(post_process_table_inner(table, 2, false, None, false).is_none());
    }

    /// A wrapped record continues its long cells on the same row, so two wrapping columns that wrap
    /// in lock step stay a table (a civil-penalty schedule: citation, description, amount).
    #[test]
    fn wrapped_cells_that_continue_on_the_same_rows_stay_a_table() {
        let rows: [[&str; 3]; 8] = [
            ["Citation", "Description", "Amount"],
            [
                "(4) 12 U.S.C. 1782",
                "Tier 1 CMP for inadvertent failure to submit",
                "$4,596.",
            ],
            ["", "shares and charges due to the insurance fund", ""],
            [
                "(5) 12 U.S.C. 1783",
                "Tier 2 CMP for non-inadvertent failure to submit",
                "$2,297,385 or 1% of the total assets",
            ],
            [
                "",
                "mission of false or misleading statement",
                "union, whichever is less.",
            ],
            [
                "(6) 12 U.S.C. 1784",
                "Tier 3 CMP for failure to submit a certified statement",
                "$62,829 or 1% of the total assets",
            ],
            [
                "",
                "false or misleading statement done knowingly",
                "union, whichever is less.",
            ],
            [
                "(7) 12 U.S.C. 1785",
                "Non-compliance with insurance logo requirements.",
                "$157.",
            ],
        ];
        let table: Vec<Vec<String>> = rows
            .iter()
            .map(|row| row.iter().map(|cell| (*cell).to_string()).collect())
            .collect();
        assert!(post_process_table_inner(table, 3, false, None, false).is_some());
    }

    /// A unit conversion table lists lowercase names that end in a closing bracket: each row is a
    /// complete item, not a wrapped line.
    #[test]
    fn lowercase_unit_names_ending_in_a_bracket_are_not_wrapped_lines() {
        let rows: [[&str; 3]; 10] = [
            ["Multiply", "By", "To obtain"],
            ["acre", "4,047", "square meter (m 2 )"],
            ["acre", "0.4047", "hectare (ha)"],
            ["acre", "0.4047", "square hectometer (hm 2 )"],
            ["acre", "0.004047", "square kilometer (km 2 )"],
            ["square mile (mi 2 )", "259.0", "hectare (ha)"],
            ["square mile (mi 2 )", "2.590", "square kilometer (km 2 )"],
            [
                "acre-foot per year (acre-ft/yr)",
                "1,233",
                "cubic meter per year (m 3 /yr)",
            ],
            [
                "acre-foot per year (acre-ft/yr)",
                "0.001233",
                "cubic hectometer per year (hm 3 /yr)",
            ],
            ["inch per year (in/yr)", "25.4", "millimeter per year (mm/yr)"],
        ];
        let table: Vec<Vec<String>> = rows
            .iter()
            .map(|row| row.iter().map(|cell| (*cell).to_string()).collect())
            .collect();
        assert_eq!(independent_wrapping_columns(&table[1..], 3), 0);
    }

    /// Aligned two-column prose wraps on the same lines in both columns with text in every cell, so
    /// neither column continues a record: both are prose flows.
    #[test]
    fn aligned_prose_columns_that_wrap_on_the_same_rows_are_independent_flows() {
        let rows: [[&str; 2]; 6] = [
            [
                "Earned wage products give workers early access to",
                "Employers that partner with providers can offer",
            ],
            [
                "wages they have already earned before the usual",
                "the service through payroll deduction at no cost to",
            ],
            [
                "pay date arrives and some providers charge a",
                "the worker while direct to consumer products are",
            ],
            [
                "fee for faster delivery of the advance to the",
                "paid for by the worker through a fee or tip on",
            ],
            [
                "worker bank account which can add up quickly",
                "every advance and sometimes by both parties at once",
            ],
            [
                "over a pay period with frequent small advances",
                "so the full cost is hard to see for a worker",
            ],
        ];
        let table: Vec<Vec<String>> = rows
            .iter()
            .map(|row| row.iter().map(|cell| (*cell).to_string()).collect())
            .collect();
        assert_eq!(independent_wrapping_columns(&table, 2), 2);
    }

    /// A citation closing a line is not a finished item: the sentence runs on.
    #[test]
    fn a_citation_ending_a_line_is_still_a_wrapped_line() {
        let rows: [[&str; 2]; 5] = [
            [
                "Early access to wages was studied as shown in [12]",
                "Providers charge fees as reported by regulators (2020)",
            ],
            [
                "and the findings were broadly consistent",
                "and the amounts varied widely between products",
            ],
            [
                "Further work on the same question appeared in [13]",
                "Costs to workers were also measured in (2021)",
            ],
            [
                "with larger samples across more employers",
                "across several states over two full years",
            ],
            ["Closing remarks.", "Closing remarks."],
        ];
        let table: Vec<Vec<String>> = rows
            .iter()
            .map(|row| row.iter().map(|cell| (*cell).to_string()).collect())
            .collect();
        assert_eq!(column_wrap_rows(&table, 0), vec![0, 2]);
        assert_eq!(column_wrap_rows(&table, 1), vec![0, 2]);
    }

    #[test]
    fn unit_tails_are_told_from_citations_and_asides() {
        for unit in [
            "square meter (m 2 )",
            "pressure [kPa]",
            "flow [m3/s]",
            "income (thousands of dollars)",
            "income (US dollars, millions)",
            "share (%)",
        ] {
            assert!(ends_with_unit_tail(unit), "{unit}");
        }
        for aside in [
            "as shown in [12]",
            "measured in (2020)",
            "as reported (Smith, 2020)",
            "discussed above (see Fig. 2)",
            "reported earlier (Smith et al.)",
            "ends without a bracket",
        ] {
            assert!(!ends_with_unit_tail(aside), "{aside}");
        }
    }

    /// An all-text record table: every cell of a record wraps onto one more line, in lock step.
    #[test]
    fn an_all_text_record_table_with_every_cell_wrapping_stays_a_table() {
        let rows: [[&str; 3]; 7] = [
            ["Term", "Definition", "Remarks"],
            [
                "Freight",
                "Carriage of the goods from the port",
                "Charged per container unless the",
            ],
            ["", "to the warehouse in two loads", "carrier agrees a flat rate"],
            [
                "Storage",
                "Bonded storage for the first month",
                "Billed daily after the first week",
            ],
            ["", "at the agreed rate", "at a reduced weekend rate"],
            ["Insurance", "Cover for the declared value.", "Optional."],
            ["Handling", "Loading and unloading.", "Included."],
        ];
        let table: Vec<Vec<String>> = rows
            .iter()
            .map(|row| row.iter().map(|cell| (*cell).to_string()).collect())
            .collect();
        assert_eq!(independent_wrapping_columns(&table[1..], 3), 0);
    }

    #[test]
    fn a_wrapped_description_beside_a_value_column_stays_a_table() {
        let rows: [[&str; 3]; 7] = [
            ["Item", "Description", "Amount"],
            ["Freight", "Carriage of the goods from the port", "1,200"],
            ["", "to the warehouse in two loads", ""],
            ["Storage", "Bonded storage for the first month", "640"],
            ["", "at the agreed daily rate", ""],
            ["Insurance", "Cover for the declared value.", "310"],
            ["Handling", "Loading and unloading.", "95"],
        ];
        let table: Vec<Vec<String>> = rows
            .iter()
            .map(|row| row.iter().map(|cell| (*cell).to_string()).collect())
            .collect();
        assert!(post_process_table_inner(table, 2, false, None, false).is_some());
    }

    #[test]
    fn test_high_row_low_column_rejects_prose() {
        let mut table = vec![vec!["Column A".into(), "Column B".into()]];
        for i in 0..25 {
            table.push(vec![
                format!("Content block {} left side text", i),
                format!("Content block {} right side text", i),
            ]);
        }
        let result = post_process_table(table.clone(), false, false);
        assert!(
            result.is_none(),
            "High-row low-column fully-filled table should be rejected (unsupervised)"
        );
        let result_guided = post_process_table(table, true, false);
        assert!(
            result_guided.is_none(),
            "High-row low-column fully-filled table should be rejected (layout-guided)"
        );
    }

    #[test]
    fn issue_1769_folds_short_label_and_value_suffix_tracks() {
        let mut table = vec![vec![
            "Metric".into(),
            "".into(),
            "DP".into(),
            "SP-C".into(),
            "".into(),
            "SP-D".into(),
            "p 1".into(),
            "p 2".into(),
        ]];
        for row in 0..40 {
            table.push(vec![
                format!("Measure {row}"),
                match row {
                    0 => "GC".into(),
                    1 => "60".into(),
                    2 => "x".into(),
                    _ => "".into(),
                },
                format!("{}", 100 + row),
                format!("({}.6", 40 + row),
                "%".into(),
                format!("{}", 30 + row),
                format!("0.{row}"),
                format!("0.{}", row + 1),
            ]);
        }
        let mut positions = vec![44, 66, 106, 145, 164, 184, 224, 259];

        let processed = post_process_table_with_columns(table, true, false, &mut positions)
            .expect("the table must remain accepted");

        assert_eq!(processed[0].len(), 6);
        assert_eq!(positions, [44, 106, 145, 184, 224, 259]);
        assert_eq!(processed[1][0], "Measure 0 GC");
        assert_eq!(processed[1][2], "(40.6 %");
    }

    #[test]
    fn issue_1769_preserves_unheaded_dash_status_column() {
        let mut table = vec![vec!["Metric".into(), "".into(), "Value".into()]];
        for row in 0..10 {
            table.push(vec![format!("Measure {row}"), "—".into(), format!("{}", row + 1)]);
        }
        let mut positions = vec![44, 106, 184];

        fold_coincident_fragment_columns_left(&mut table, Some(&mut positions));

        assert_eq!(table[0].len(), 3);
        assert_eq!(positions, [44, 106, 184]);
        assert_eq!(table[1][1], "—");
    }

    #[test]
    fn issue_1769_handles_weighted_coordinate_gaps_above_u32() {
        let mut table = vec![vec!["Metric".into(), "".into(), "Value".into()]];
        for row in 0..10 {
            table.push(vec![
                format!("Measure {row}"),
                if row == 0 { "tail".into() } else { "".into() },
                format!("{}", row + 1),
            ]);
        }
        let mut positions = vec![0, 1_100_000_000, 3_000_000_000];

        fold_coincident_fragment_columns_left(&mut table, Some(&mut positions));

        assert_eq!(table[0].len(), 2);
        assert_eq!(positions, [0, 3_000_000_000]);
        assert_eq!(table[1][0], "Measure 0 tail");
    }

    #[test]
    fn test_high_row_low_column_accepts_sparse_table() {
        let mut table = vec![vec!["Date".into(), "Event".into()]];
        for i in 0..25 {
            if i % 3 == 0 {
                table.push(vec![format!("2024-01-{:02}", i + 1), "Holiday.".into()]);
            } else {
                table.push(vec![format!("2024-01-{:02}", i + 1), String::new()]);
            }
        }
        let result = post_process_table(table, true, false);
        assert!(
            result.is_some(),
            "a tall sparse table of scalar values must not be mistaken for columned prose"
        );
    }

    #[test]
    fn high_row_low_column_rejects_sparse_columned_prose() {
        let mut table = vec![vec!["Sidebar".into(), "Details".into(), "Article".into()]];
        for row in 0..30 {
            table.push(match row % 3 {
                0 => vec![
                    "Association officer contact information".into(),
                    "Committee and member service details".into(),
                    "Retirees face increasing pension threats".into(),
                ],
                1 => vec![
                    "Mailing address and telephone number".into(),
                    String::new(),
                    String::new(),
                ],
                _ => vec![
                    String::new(),
                    String::new(),
                    "Additional contributions are always welcome".into(),
                ],
            });
        }

        assert!(
            post_process_table(table, false, false).is_none(),
            "alternating newsletter columns must remain prose rather than one page-sized table"
        );
    }

    /// A Federal Register civil-penalty table: wordy descriptions beside an amount column. The
    /// all-words variant proves the descriptions alone reach the prose verdict.
    #[test]
    fn prose_in_columns_exempts_wordy_table_with_value_column() {
        fn rows(citation: impl Fn(usize) -> String, amount: impl Fn(usize) -> String) -> Vec<Vec<String>> {
            (0..22)
                .map(|i| {
                    vec![
                        citation(i),
                        format!("Civil money penalty for each day a violation of section {i} continues"),
                        amount(i),
                    ]
                })
                .collect()
        }
        let table = rows(
            |i| format!("12 U.S.C. {}(a)", 1800 + i),
            |i| match i {
                5 => String::from("$2,297,385 or 1% of the total assets of the credit union"),
                _ => format!("${},{:03}.", 4 + i, 596),
            },
        );
        assert!(
            !looks_like_prose_in_columns(&table, 3),
            "a value column carried down the rows marks a real table"
        );

        let all_words = rows(
            |_| String::from("Federal Credit Union Act"),
            |_| String::from("Adjusted for inflation annually"),
        );
        assert!(looks_like_prose_in_columns(&all_words, 3));
    }

    #[test]
    fn prose_in_columns_ignores_incidental_numbers() {
        let rows: Vec<Vec<String>> = (0..12)
            .map(|i| {
                vec![
                    "Association officer contact information follows here".into(),
                    if i % 2 == 0 && i < 10 {
                        format!("{}", i + 1)
                    } else {
                        "Committee and member service details".into()
                    },
                    "Retirees face increasing pension threats today".into(),
                ]
            })
            .collect();
        assert!(
            looks_like_prose_in_columns(&rows, 3),
            "a number in 5 of 12 rows is not a value column"
        );
    }

    /// Line-numbered prose: a bare counter beside each wordy line. The counter is a value column,
    /// so the columned-prose gate exempts it; the content-asymmetry gate rejects it first, since a
    /// text cell long enough to lift the row's average to four words dwarfs a one- or two-digit
    /// counter. ~keep
    #[test]
    fn line_numbered_prose_is_not_a_table() {
        const LINES: [&str; 6] = [
            "the witness stated that he had not seen the",
            "Defendant leave the premises on the night in",
            "question, and that he could not say whether",
            "Counsel then asked whether the door had been",
            "locked at any point during the evening and",
            "The witness answered that he did not recall",
        ];
        let table: Vec<Vec<String>> = (0..26)
            .map(|i| vec![format!("{}", i + 1), LINES[i % LINES.len()].to_string()])
            .collect();

        assert!(
            post_process_table(table, true, false).is_none(),
            "a line counter beside prose lines must not be read as a table"
        );
    }

    #[test]
    fn test_high_row_low_column_allows_four_plus_columns() {
        let mut table = vec![vec!["ID".into(), "Name".into(), "Dept".into(), "Salary".into()]];
        for i in 0..25 {
            table.push(vec![
                format!("{}", i + 1),
                format!("Employee {}", i),
                "Engineering".into(),
                format!("${},000", 80 + i),
            ]);
        }
        let result = post_process_table(table, false, false);
        assert!(
            result.is_some(),
            "4-column table with many rows should not be rejected by high-row-low-column check"
        );
    }

    #[test]
    fn test_uniform_column_width_rejects_prose() {
        let mut table = vec![vec!["Col A".into(), "Col B".into(), "Col C".into()]];
        for _ in 0..8 {
            table.push(vec![
                "The quick brown fox jumps over".into(),
                "the lazy dog and runs through".into(),
                "the forest at remarkable speed".into(),
            ]);
        }
        let result = post_process_table(table.clone(), false, false);
        assert!(
            result.is_none(),
            "Uniform column width prose should be rejected (unsupervised)"
        );
        let result_guided = post_process_table(table, true, false);
        assert!(
            result_guided.is_none(),
            "Uniform column width prose should be rejected (layout-guided)"
        );
    }

    #[test]
    fn test_uniform_column_width_accepts_varied_columns() {
        let table = vec![
            vec!["ID".into(), "Product Name".into(), "Short Note".into()],
            vec![
                "1001".into(),
                "Industrial Premium Widget Alpha Series".into(),
                "High durability rating.".into(),
            ],
            vec![
                "1002".into(),
                "Advanced Sensor Gadget Beta Model".into(),
                "Wireless connectivity.".into(),
            ],
            vec![
                "1003".into(),
                "Professional Ergonomic Tool Gamma".into(),
                "Titanium blade.".into(),
            ],
            vec![
                "1004".into(),
                "Main Assembly Replacement Part Delta".into(),
                "Production line seven.".into(),
            ],
            vec![
                "1005".into(),
                "Standard Inventory Item Epsilon Unit".into(),
                "Daily operations use.".into(),
            ],
        ];
        let result = post_process_table(table, false, false);
        assert!(result.is_some(), "Table with varied column widths should be accepted");
    }

    #[test]
    fn test_well_formed_rejects_single_row() {
        let grid = vec![vec!["Header".into(), "Value".into()]];
        assert!(!is_well_formed_table(&grid), "Single-row grid should be rejected");
    }

    #[test]
    fn test_well_formed_rejects_single_column() {
        let grid = vec![vec!["Header".into()], vec!["Row 1".into()], vec!["Row 2".into()]];
        assert!(!is_well_formed_table(&grid), "Single-column grid should be rejected");
    }

    #[test]
    fn debit_credit_pair_fills_count_the_amount_beside_each_blank() {
        let data = string_grid(&[
            &["02 Jan 2026", "", "", ""],
            &["NIP CR/KEMI AJALA", "", "191,199.00", "574,232.00"],
            &["POS/ORBIT ELECTRONICS", "41,934.65", "", "532,297.35"],
            &["ATM WDL 62144121", "35,789.00", "", "496,508.35"],
            &["03 Jan 2026", "", "", ""],
            &["TRANSFER FROM BOLA LAWAL", "", "105,329.82", "601,838.17"],
        ]);
        let header = string_grid(&[&["Narration", "Debit", "Credit", "Balance"]]).remove(0);
        assert_eq!(exclusive_value_pair_fills(&header, &data, 4), 4);
    }

    /// One amount column split in two by the widths of its values leaves the second half without a
    /// header, so its blanks still count against the grid.
    #[test]
    fn amount_column_split_under_one_label_is_not_a_value_pair() {
        let data = string_grid(&[
            &["Postage", "", "35.00", ""],
            &["Rent", "191,199.00", "", ""],
            &["Stationery", "", "12.40", ""],
            &["Equipment", "41,934.65", "", ""],
        ]);
        let header = string_grid(&[&["Item", "Amount", "", "Note"]]).remove(0);
        assert_eq!(exclusive_value_pair_fills(&header, &data, 4), 0);
    }

    #[test]
    fn value_pair_filled_together_or_holding_words_is_not_exclusive() {
        let both = string_grid(&[
            &["Widget", "4", "2.50", "10.00"],
            &["Gadget", "", "3.00", "3.00"],
            &["Sprocket", "2", "", "8.00"],
            &["Bolt", "6", "", "1.20"],
        ]);
        let header = string_grid(&[&["Item", "Qty", "Price", "Total"]]).remove(0);
        assert_eq!(exclusive_value_pair_fills(&header, &both, 4), 0);
        let words = string_grid(&[
            &["Alpha", "12", "", "x"],
            &["Beta", "", "see note", "y"],
            &["Gamma", "7", "", "z"],
            &["Delta", "", "14", "w"],
        ]);
        assert_eq!(exclusive_value_pair_fills(&header, &words, 4), 0);
    }

    #[test]
    fn test_well_formed_accepts_real_table() {
        let grid = vec![
            vec!["Name".into(), "Department".into(), "Salary".into()],
            vec!["John Smith".into(), "Engineering".into(), "$95,000".into()],
            vec!["Jane Doe".into(), "Marketing".into(), "$88,500".into()],
            vec!["Bob Johnson".into(), "Sales".into(), "$92,000".into()],
            vec!["Alice Williams".into(), "HR".into(), "$85,000".into()],
        ];
        assert!(
            is_well_formed_table(&grid),
            "Real table with varied columns should be accepted"
        );
    }

    /// A genuine text-heavy key-value grid (#1319 invoice header) has regular,
    /// short column lengths, so the global uniform-column prose heuristic rejects
    /// it — but a geometrically pre-vetted caller passing
    /// `skip_columnar_prose_guard = true` must accept it while every other
    /// structural guard still applies.
    #[test]
    fn test_key_value_grid_gated_by_columnar_prose_guard_only() {
        let grid: Vec<Vec<String>> = vec![
            vec![
                "EXAMPLE COMPANY".into(),
                "Customer number".into(),
                "CUST-86241057".into(),
            ],
            vec![
                "Attn. SYNTH RECIPIENT".into(),
                "Invoice number".into(),
                "INV-709381624".into(),
            ],
            vec!["SAMPLE ROAD 14".into(), "Invoice date".into(), "15 January 2030".into()],
            vec!["45123 DEMO CITY".into(), "Order number".into(), "ORDER-58260419".into()],
            vec!["SYNTH COUNTRY".into(), "Order date".into(), "15 January 2030".into()],
            vec![
                "Tax ID SYNTH-TAX-918274635".into(),
                "Delivery date".into(),
                "15 January 2030".into(),
            ],
        ];
        assert!(
            !is_well_formed_table_core(&grid, false),
            "uniform-column prose heuristic rejects the key-value grid without the skip"
        );
        assert!(
            is_well_formed_table_core(&grid, true),
            "pre-vetted key-value grid must pass every other structural guard"
        );
    }

    #[test]
    fn test_well_formed_rejects_sparse_form_grid() {
        let grid: Vec<Vec<String>> = vec![
            vec!["".into(), "Tender".into(), "No.".into(), "".into()],
            vec!["41(01)/2019/PROM".into(), "".into(), "".into(), "".into()],
            vec!["Dated:".into(), "".into(), "11/09/2020".into(), "".into()],
            vec!["CPP".into(), "Portal".into(), "Tender".into(), "ID:".into()],
            vec!["2020_TBI_582964_1".into(), "".into(), "".into(), "".into()],
        ];
        assert!(
            !is_well_formed_table(&grid),
            "Sparse form-like grid (>40% empty cells) should be rejected"
        );
    }

    #[test]
    fn test_well_formed_rejects_repetitive_content() {
        let grid = vec![
            vec!["Bookmark".into(), "File PDF".into(), "Year 4".into()],
            vec!["Bookmark".into(), "File PDF".into(), "Year 4".into()],
            vec!["Bookmark".into(), "File PDF".into(), "Year 4".into()],
            vec!["Bookmark".into(), "File PDF".into(), "Year 4".into()],
            vec!["Bookmark".into(), "File PDF".into(), "Year 4".into()],
        ];
        assert!(
            !is_well_formed_table(&grid),
            "Repetitive content (same words every row) should be rejected"
        );
    }

    #[test]
    fn test_well_formed_rejects_repeated_header_in_data() {
        let grid = vec![
            vec!["Title".into(), "Author".into(), "Page".into()],
            vec!["Chapter 1".into(), "Smith".into(), "10".into()],
            vec!["Title".into(), "Author".into(), "Page".into()],
            vec!["Chapter 2".into(), "Doe".into(), "25".into()],
            vec!["Title".into(), "Author".into(), "Page".into()],
        ];
        assert!(
            !is_well_formed_table(&grid),
            "Table with header repeated in data rows should be rejected"
        );
    }

    #[test]
    fn test_well_formed_rejects_prose_rows() {
        let grid = vec![
            vec!["Column A".into(), "Column B".into(), "Column C".into()],
            vec![
                "The experiment was conducted over".into(),
                "several weeks and the results clearly".into(),
                "demonstrate that the proposed method is".into(),
            ],
            vec![
                "superior to existing approaches because".into(),
                "it leverages novel techniques developed".into(),
                "in our laboratory during the past decade".into(),
            ],
            vec![
                "of intensive research on machine learning".into(),
                "systems and their applications to natural".into(),
                "language processing and text extraction".into(),
            ],
            vec![
                "from documents in various formats including".into(),
                "portable document format and hypertext markup".into(),
                "language as well as office document formats".into(),
            ],
        ];
        assert!(
            !is_well_formed_table(&grid),
            "Multi-column prose should be rejected by row coherence check"
        );
    }

    #[test]
    fn test_well_formed_rejects_uniform_columns() {
        let grid = vec![
            vec!["Col A".into(), "Col B".into(), "Col C".into()],
            vec!["twelve chars".into(), "twelve char2".into(), "twelve char3".into()],
            vec!["twelve char4".into(), "twelve char5".into(), "twelve char6".into()],
            vec!["twelve char7".into(), "twelve char8".into(), "twelve char9".into()],
            vec!["twelve charA".into(), "twelve charB".into(), "twelve charC".into()],
        ];
        assert!(
            !is_well_formed_table(&grid),
            "Table with uniform column widths and low variance should be rejected"
        );
    }

    #[test]
    fn test_well_formed_accepts_varied_columns() {
        let grid = vec![
            vec!["ID".into(), "Product Name".into(), "Price".into()],
            vec!["1".into(), "Widget Alpha Premium".into(), "$29.99".into()],
            vec!["2".into(), "Gadget Beta Standard".into(), "$149.50".into()],
            vec!["3".into(), "Tool Gamma Deluxe Ed".into(), "$7.25".into()],
            vec!["4".into(), "Part Delta Industrial".into(), "$1,299.00".into()],
        ];
        assert!(
            is_well_formed_table(&grid),
            "Table with varied column types should be accepted"
        );
    }

    #[test]
    fn test_well_formed_rejects_multicolumn_prose_short_cells() {
        let grid = vec![
            vec!["Bookmark".into(), "File PDF".into(), "Year 4".into()],
            vec!["Numeracy".into(), "Essment".into(), "Test".into()],
            vec![
                "Papers is universally".into(),
                "And Answers compatible".into(),
                "with any".into(),
            ],
            vec!["devices".into(), "to read".into(), "".into()],
            vec!["Year 4 Maths".into(), "Lesson".into(), "Uk The".into()],
            vec!["Maths Guy".into(), "ninety fail".into(), "Can you".into()],
            vec!["pass a GRADE".into(), "four Math".into(), "Test here".into()],
            vec!["Quick Learnerz".into(), "Year".into(), "four Termly".into()],
            vec!["Maths Assessment".into(), "Can".into(), "You Pass".into()],
            vec!["".into(), "Page five".into(), "".into()],
        ];
        assert!(
            !is_well_formed_table(&grid),
            "3-column prose with short cells (nougat_008 pattern) should be rejected"
        );
    }

    #[test]
    fn test_well_formed_rejects_two_row_columned_prose() {
        let grid = vec![
            vec!["Column A".into(), "Column B".into(), "Column C".into()],
            vec![
                "The experiment was conducted over".into(),
                "several weeks and the results clearly".into(),
                "demonstrate that the proposed method is".into(),
            ],
            vec![
                "superior to existing approaches because".into(),
                "it leverages novel techniques developed".into(),
                "in our laboratory during the past decade".into(),
            ],
        ];
        assert!(
            !is_well_formed_table(&grid),
            "Two-row column-aligned prose should be demoted (issue #36)"
        );
    }

    #[test]
    fn test_well_formed_rejects_two_col_two_row_prose() {
        let grid = vec![
            vec!["Column A".into(), "Column B".into()],
            vec![
                "The experiment was conducted over".into(),
                "several weeks and the results clearly".into(),
            ],
            vec![
                "demonstrate that the proposed method".into(),
                "is superior to existing approaches here".into(),
            ],
        ];
        assert!(
            !is_well_formed_table(&grid),
            "Two-column, two-row prose should be demoted (issue #36)"
        );
    }

    #[test]
    fn test_well_formed_rejects_single_data_row_prose() {
        let grid = vec![
            vec!["Column A".into(), "Column B".into(), "Column C".into()],
            vec![
                "The experiment was conducted over".into(),
                "several weeks and the results clearly".into(),
                "demonstrate that the proposed method is".into(),
            ],
        ];
        assert!(
            !is_well_formed_table(&grid),
            "Single-data-row column-aligned prose should be demoted (issue #36)"
        );
    }

    #[test]
    fn test_well_formed_rejects_five_col_short_prose() {
        let grid = vec![
            vec!["A".into(), "B".into(), "C".into(), "D".into(), "E".into()],
            vec![
                "conducted over several weeks".into(),
                "and the results clearly show".into(),
                "that the proposed method here".into(),
                "is superior to existing work".into(),
                "because of novel techniques used".into(),
            ],
            vec![
                "developed in our laboratory over".into(),
                "the past decade of intensive".into(),
                "research on machine learning here".into(),
                "and its applications to natural".into(),
                "language processing of documents".into(),
            ],
        ];
        assert!(
            !is_well_formed_table(&grid),
            "Five-column short prose (upper boundary) should be demoted (issue #36)"
        );
    }

    #[test]
    fn test_sparse_continuation_row_keeps_numeric_line_item_table() {
        // A five-column borderless line-item table whose second row is a wrapped
        // description continuation (trailing columns blank). Pooled over all
        // cells the numeric fraction is 4/8 = 50%, below the 60% bar, but the
        // complete item row alone is 4/5 = 80% numeric. The continuation row
        // must not erase the table (issue #1333).
        let table = vec![
            vec![
                "Item".into(),
                "Qty".into(),
                "Price".into(),
                "VAT".into(),
                "Total".into(),
            ],
            vec![
                "SYNTH PRODUCT".into(),
                "1".into(),
                "120.40".into(),
                "19%".into(),
                "120.40".into(),
            ],
            vec![
                "WITH FEE".into(),
                "each".into(),
                "$".into(),
                String::new(),
                String::new(),
            ],
        ];
        let result = post_process_table(table.clone(), true, false);
        assert!(
            result.is_some(),
            "Numeric line-item table with a sparse continuation row must survive (layout-guided)"
        );
        let result_unsupervised = post_process_table(table, false, false);
        assert!(
            result_unsupervised.is_some(),
            "Numeric line-item table with a sparse continuation row must survive (unsupervised)"
        );
    }

    #[test]
    fn test_inferred_columns_keep_sparse_numeric_line_item_table() {
        // The visible table has five columns, but reconstruction can infer two
        // extra tracks. The principal row still supplies 6/7 occupied cells and
        // four numeric values; the sparse fee row must not dilute that evidence.
        let table = vec![
            vec![
                "Item".into(),
                "Quantity".into(),
                "Price".into(),
                "VAT".into(),
                "Total".into(),
                String::new(),
                String::new(),
            ],
            vec![
                "SYNTH PRODUCT".into(),
                "1".into(),
                "120.40".into(),
                "19%".into(),
                "120.40".into(),
                "split".into(),
                String::new(),
            ],
            vec![
                "INCLUDING SYNTHETIC DEVICE FEE".into(),
                "1".into(),
                "3.40".into(),
                String::new(),
                String::new(),
                "split".into(),
                "tail".into(),
            ],
        ];

        assert!(
            post_process_table(table.clone(), true, false).is_some(),
            "numeric line-item table must survive a small inferred-column overrun"
        );
        assert!(
            post_process_table(table, false, false).is_some(),
            "the inferred-column recovery must not depend on layout guidance"
        );
    }

    #[test]
    fn test_sparse_numeric_prose_does_not_bypass_short_grid_guard() {
        let table = vec![
            vec![
                "A".into(),
                "B".into(),
                "C".into(),
                "D".into(),
                "E".into(),
                "F".into(),
                "G".into(),
            ],
            vec![
                "alpha".into(),
                "1".into(),
                "2".into(),
                "3".into(),
                String::new(),
                String::new(),
                String::new(),
            ],
            vec![
                "beta".into(),
                String::new(),
                String::new(),
                String::new(),
                "x".into(),
                "4".into(),
                "tail".into(),
            ],
        ];

        assert!(
            post_process_table(table.clone(), true, false).is_none(),
            "sparse numeric prose must remain rejected when no row fills 85% of the inferred grid"
        );
        assert!(
            post_process_table(table, false, false).is_none(),
            "the issue #36 guard must remain active without layout guidance"
        );
    }

    #[test]
    fn test_well_formed_rejects_short_wide_sparse_contact_block() {
        let grid = vec![
            vec![
                String::new(),
                "30B5".into(),
                "Stevenson".into(),
                "Drive·".into(),
                "Suite".into(),
                "301. Springfield,".into(),
                String::new(),
                "IL 62703".into(),
            ],
            vec![
                "Telephone".into(),
                String::new(),
                "(217)".into(),
                "585-2370'".into(),
                "(888)".into(),
                "547-8473·".into(),
                "Fax (217)".into(),
                "585-2372".into(),
            ],
            vec![
                String::new(),
                "a-mail:".into(),
                String::new(),
                "suaa@suaa.org·website:WWN.su88.oro".into(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
            ],
        ];

        assert!(
            !is_well_formed_table(&grid),
            "a sparse three-line contact block must not be promoted to a table"
        );
    }

    #[test]
    fn test_well_formed_keeps_two_row_numeric_table() {
        let grid = vec![
            vec!["Q1".into(), "Q2".into(), "Q3".into()],
            vec!["12".into(), "8".into(), "20".into()],
            vec!["15".into(), "9".into(), "24".into()],
        ];
        assert!(
            is_well_formed_table(&grid),
            "Two-row numeric table must survive the short-prose guard"
        );
    }

    #[test]
    fn test_well_formed_keeps_key_value_numeric() {
        let grid = vec![
            vec!["Metric".into(), "Value".into()],
            vec!["Total".into(), "$1,299.00".into()],
        ];
        assert!(
            is_well_formed_table(&grid),
            "Key/value pair with a numeric value must survive the short-prose guard"
        );
    }

    #[test]
    fn test_well_formed_keeps_unit_rows() {
        let grid = vec![
            vec!["Property".into(), "Measurement".into()],
            vec!["Length".into(), "45 mm".into()],
            vec!["Voltage".into(), "3.3 V".into()],
        ];
        assert!(
            is_well_formed_table(&grid),
            "Unit-bearing rows must survive the short-prose guard (digit-bearing exemption)"
        );
    }

    #[test]
    fn test_well_formed_keeps_short_label_key_value() {
        let grid = vec![
            vec!["Field".into(), "Entry".into()],
            vec!["Status".into(), "Active".into()],
            vec!["Country".into(), "France".into()],
        ];
        assert!(
            is_well_formed_table(&grid),
            "Short-label key/value (< 4 words/cell) must survive the short-prose guard"
        );
    }

    #[test]
    fn test_well_formed_rejects_wide_two_row_shredded_prose() {
        let grid = vec![
            vec!["A".into(), "B".into(), "C".into(), "D".into(), "E".into(), "F".into()],
            vec![
                "the above equation by".into(),
                "the factor applied to".into(),
                "the initial density field".into(),
                "yields a cloud radius".into(),
                "of roughly ten to the".into(),
                "seventeen centimeters here".into(),
            ],
            vec![
                "which is approximately equal".into(),
                "to point zero three parsec".into(),
                "measured for all of the".into(),
                "models considered throughout".into(),
                "the present numerical study".into(),
                "of collapsing molecular clouds".into(),
            ],
        ];
        assert!(
            !is_well_formed_table(&grid),
            "Wide two-row phrase-per-cell prose should be demoted (issue #36, wide variant)"
        );
    }

    #[test]
    fn test_well_formed_rejects_wide_shredded_prose_with_incidental_numbers() {
        let grid = vec![
            vec![
                "oblate range".into(),
                "clouds".into(),
                "have are used".into(),
                "ra = to add".into(),
                "rb = noise".into(),
                "R and to".into(),
                "rc = initial".into(),
                "density".into(),
                "R . Random".into(),
                "distributions".into(),
                "numbers".into(),
                "by multiplying".into(),
                "( x, y,".into(),
                "z )) in".into(),
                "the from".into(),
            ],
            vec![
                "the".into(),
                "above".into(),
                "equation".into(),
                "by".into(),
                "the factor".into(),
                "0 . 1 ran".into(),
                "( x, y,".into(),
                "z )].".into(),
                "The".into(),
                "cloud radius".into(),
                "is".into(),
                "R =".into(),
                "1 . 0".into(),
                "10 17".into(),
                "cm".into(),
            ],
        ];
        assert!(
            !is_well_formed_table(&grid),
            "Wide shredded prose with incidental numbers should be demoted (issue #36)"
        );
    }

    #[test]
    fn test_well_formed_keeps_wide_short_value_grid() {
        let grid = vec![
            vec![
                "Q1".into(),
                "Q2".into(),
                "Q3".into(),
                "Q4".into(),
                "FY".into(),
                "YoY".into(),
            ],
            vec![
                "12".into(),
                "8".into(),
                "20".into(),
                "15".into(),
                "55".into(),
                "+4%".into(),
            ],
            vec![
                "14".into(),
                "9".into(),
                "22".into(),
                "17".into(),
                "62".into(),
                "+7%".into(),
            ],
        ];
        assert!(
            is_well_formed_table(&grid),
            "Wide numeric short-value grid must survive the widened short-prose guard"
        );
    }

    #[test]
    fn test_looks_like_short_columned_prose_signal() {
        let prose = vec![
            vec![
                "The experiment was conducted over".into(),
                "several weeks and the results clearly".into(),
                "demonstrate that the proposed method is".into(),
            ],
            vec![
                "superior to existing approaches because".into(),
                "it leverages novel techniques developed".into(),
                "in our laboratory during the past decade".into(),
            ],
        ];
        assert!(
            looks_like_short_columned_prose(&prose, 3),
            "phrase-per-cell prose rows read as prose"
        );

        let numeric = vec![vec!["12".into(), "8".into(), "20".into()]];
        assert!(!looks_like_short_columned_prose(&numeric, 3), "numeric rows are exempt");

        let short_labels = vec![vec!["Status".into(), "Active".into()]];
        assert!(
            !looks_like_short_columned_prose(&short_labels, 2),
            "short-label rows (< 4 words/cell) are not prose"
        );
    }

    #[test]
    fn declaration_shaped_code_grids_are_rejected() {
        let fill_string = vec![
            vec!["void FillString(".into(), "".into()],
            vec!["TCHAR*".into(), "buf,".into()],
            vec!["size_t".into(), "cchBuf,".into()],
        ];
        let get_file_version = vec![
            vec!["BOOL GetFileVersion(".into(), "".into(), "".into()],
            vec!["LPCWSTR".into(), "lpsFile,".into(), "".into()],
            vec!["__out".into(), "FILE_VERSION".into(), "*pVersion);".into()],
        ];
        let encode_stream = vec![
            vec!["size_t EncodeStream(".into(), "".into(), "".into()],
            vec!["__in".into(), "HANDLE".into(), "hStream,".into()],
            vec!["__inout".into(), "STREAM".into(), "*pStream);".into()],
        ];

        for grid in [&fill_string, &get_file_version, &encode_stream] {
            assert!(looks_like_code_listing(grid));
        }
    }

    #[test]
    fn api_reference_grid_with_code_punctuation_is_not_rejected() {
        let grid = vec![
            vec!["Function".into(), "Signature".into(), "Description".into()],
            vec![
                "allocate()".into(),
                "void* allocate(size_t);".into(),
                "Allocates a buffer, or returns null".into(),
            ],
            vec![
                "release(ptr)".into(),
                "void release(void*);".into(),
                "Releases the supplied buffer".into(),
            ],
        ];

        assert!(!looks_like_code_listing(&grid));
    }

    #[test]
    fn merged_api_title_and_parameter_descriptions_are_not_rejected() {
        let grid = vec![
            vec!["Function Parameters (".into(), "".into(), "".into()],
            vec!["Type".into(), "Name".into(), "Description".into()],
            vec![
                "char *".into(),
                "buffer".into(),
                "Destination pointer, must be writable".into(),
            ],
            vec!["size_t".into(), "length".into(), "Bytes, excluding terminator;".into()],
        ];

        assert!(!looks_like_code_listing(&grid));
    }

    #[test]
    fn required_field_pointer_footnote_is_not_rejected() {
        let grid = vec![
            vec!["Required Fields (".into(), "".into()],
            vec!["Name*".into(), "Primary contact,".into()],
            vec!["Owner".into(), "Responsible team,".into()],
            vec!["".into(), "* Required field".into()],
        ];

        assert!(!looks_like_code_listing(&grid));
    }

    #[test]
    fn post_processed_declaration_grid_is_rejected_as_code() {
        let grid = vec![
            vec!["BOOL GetFileVersion(".into(), "".into(), "".into()],
            vec!["LPCWSTR".into(), "lpsFile,".into(), "".into()],
            vec!["__out".into(), "FILE_VERSION".into(), "*pVersion);".into()],
        ];
        let cleaned = post_process_table(grid, true, false).expect("declaration grid should survive table cleanup");

        assert!(looks_like_code_listing(&cleaned));
    }

    /// 3562713: Ruby listings printed with a line-number gutter were emitted as tables.
    #[test]
    fn line_numbered_listing_is_rejected_as_code() {
        let ruby = grid_of(&[
            &["1", "class Post < ActiveRecord::Base", ""],
            &["2", "", "amoeba do"],
            &["3", "", "set :state_tracker => \"open_for_editing\""],
            &["4", "", "end"],
            &["5", "end", ""],
        ]);
        assert!(looks_like_code_listing(&ruby));
        let fused = grid_of(&[
            &["19", "author.amoeba_dup"],
            &["20", ""],
            &["21", "author.save # this will pass validation"],
        ]);
        assert!(looks_like_code_listing(&fused));
        let wrapped = grid_of(&[
            &["23", "# you can pass options to the library via `opts`", ""],
            &["", "", "parameter"],
            &["24", "def get_token!(params) do", ""],
            &["25", "OAuth2.Client.get_token!(client(), params)", ""],
        ]);
        assert!(looks_like_code_listing(&wrapped), "a wrapped line carries no number");
        let digits = grid_of(&[
            &["1", "def options, do: [port:", ""],
            &["", "", "8080"],
            &["2", "]", ""],
            &["3", "end", ""],
        ]);
        let blank_id = grid_of(&[
            &["1", "a -> b", "north"],
            &["", "c -> d", "south"],
            &["2", "e -> f", "east"],
            &["3", "g -> h", "west"],
        ]);
        assert!(
            !looks_like_code_listing(&blank_id),
            "a table row with a blank id fills its other cells"
        );
        assert!(
            looks_like_code_listing(&digits),
            "a wrapped line of digits is not a line number"
        );
    }

    #[test]
    fn numbered_rows_of_a_genuine_table_are_not_code() {
        let ranked = grid_of(&[
            &["1", "Water (fresh)", "0", "32"],
            &["2", "Water (salt)", "-2", "28"],
            &["3", "Body temperature", "37", "98.6"],
        ]);
        assert!(
            !looks_like_code_listing(&ranked),
            "a rank column with figures is a table"
        );
        let gapped = grid_of(&[&["1", "def first", ""], &["3", "def third", ""], &["4", "end", ""]]);
        assert!(!looks_like_code_listing(&gapped), "line numbers count up one at a time");
    }

    #[test]
    fn numbered_link_table_is_not_code() {
        let links = grid_of(&[
            &["1", "https://example.com/docs?page_size=10"],
            &["2", "https://api.example.org/v2/items?page_size=20"],
            &["3", "http://cdn.example.net/assets?page_size=50"],
        ]);
        assert!(
            !looks_like_code_listing(&links),
            "a URL's :// is not a // comment, nor a query key a code identifier"
        );
    }

    #[test]
    fn numbered_parameter_table_is_not_code() {
        let parameters = grid_of(&[
            &["1", "max_retries", "3"],
            &["2", "connect_timeout", "30 (seconds)"],
            &["3", "log_level", "info"],
        ]);
        assert!(
            !looks_like_code_listing(&parameters),
            "a bare snake_case key is a parameter name, not code"
        );
    }

    #[test]
    fn row_number_at_u32_max_does_not_overflow() {
        let wrapped = grid_of(&[
            &["4294967295", "author.amoeba_dup"],
            &["0", "author.save # done"],
            &["1", "end"],
        ]);
        assert!(!looks_like_code_listing(&wrapped), "u32::MAX is not followed by 0");
    }

    #[test]
    fn numeric_grid_is_not_rejected_as_code() {
        let grid = vec![
            vec!["Year".into(), "Revenue".into(), "Margin".into()],
            vec!["2024".into(), "1,250".into(), "18.5%".into()],
            vec!["2025".into(), "1,420".into(), "20.1%".into()],
        ];

        assert!(!looks_like_code_listing(&grid));
    }

    /// Regression test for xberg-io/xberg#1301 (mode b): a colon-introduced,
    /// semicolon-delimited 2-item list whose clauses were word-per-cell
    /// reconstructed into a 10-column, 2-data-row grid. The existing
    /// row-coherence guards all require >= 3 or >= 4 data rows and never fire
    /// on this shape; `looks_like_shredded_prose_row` must reject it directly.
    #[test]
    fn short_word_shredded_prose_grid_is_rejected() {
        let grid = vec![
            vec![
                "to exclude".into(),
                "fractional".into(),
                "amounts".into(),
                "from the".into(),
                "shareholders'".into(),
                "".into(),
                "subscription".into(),
                "right;".into(),
                "".into(),
                "".into(),
            ],
            vec![
                "where".into(),
                "the new shares".into(),
                "are issued".into(),
                "against".into(),
                "cash".into(),
                "contributions".into(),
                "".into(),
                "at market price;".into(),
                "".into(),
                "".into(),
            ],
            vec![
                "where".into(),
                "the capital".into(),
                "is increased".into(),
                "against".into(),
                "contributions".into(),
                "".into(),
                "in kind".into(),
                "for the purpose".into(),
                "of merging".into(),
                "companies;".into(),
            ],
        ];

        assert!(
            !is_well_formed_table(&grid),
            "short word-shredded prose run must be rejected as a table"
        );
    }

    /// A single short-row prose fragment (1 data row) must also be caught —
    /// the guard must not require >= 2 data rows either.
    #[test]
    fn single_row_word_shredded_prose_grid_is_rejected() {
        let grid = vec![
            vec![
                "to exclude".into(),
                "fractional".into(),
                "amounts".into(),
                "from the".into(),
                "shareholders'".into(),
                "".into(),
                "subscription".into(),
                "right;".into(),
                "".into(),
                "".into(),
            ],
            vec![
                "where".into(),
                "the new shares".into(),
                "are issued".into(),
                "against".into(),
                "cash".into(),
                "contributions".into(),
                "".into(),
                "at market price;".into(),
                "".into(),
                "".into(),
            ],
        ];

        assert!(!is_well_formed_table(&grid));
    }

    /// A short, wide, but genuinely tabular grid (sparse per-row fill, no
    /// clause-terminal punctuation) must survive: the guard is scoped to
    /// dense, sentence-shaped rows, not merely "few rows and many columns".
    #[test]
    fn short_wide_sparse_numeric_grid_is_not_rejected_as_shredded_prose() {
        let grid = vec![
            vec![
                "NAME".into(),
                "ADDRESS".into(),
                "PCT".into(),
                "CLASS".into(),
                "COMMIT".into(),
                "TOTAL".into(),
            ],
            vec![
                "Northern Pension Trust".into(),
                "1 Lake Road, Zurich".into(),
                "15.20%".into(),
                "Limited Partner".into(),
                "45,040,000.00".into(),
                "45,233,052.00".into(),
            ],
        ];

        assert!(
            is_well_formed_table(&grid),
            "a real numeric/name table row must not be mistaken for shredded prose"
        );
        assert!(!looks_like_shredded_prose_row(&grid[1], grid[0].len()));
    }

    /// Single-word `HocrWord` at a given position, for the #1399 geometry tests.
    fn geometry_word(text: &str, left: u32, top: u32, width: u32) -> HocrWord {
        HocrWord {
            text: text.to_string(),
            left,
            top,
            width,
            height: 20,
            confidence: 95.0,
        }
    }

    /// GH#1399: prose whose lines run across the inferred column boundaries on
    /// every row must score as almost entirely straddled. Three rows of words
    /// each spanning both boundaries — the shape the reported page has.
    #[test]
    fn straddled_ratio_is_near_total_for_prose_running_across_every_boundary() {
        let mut region = Vec::new();
        for (row, top) in [0u32, 40, 80].iter().enumerate() {
            // Each word starts inside one column and ends inside the next.
            region.push(geometry_word(&format!("a{row}"), 0, *top, 130));
            region.push(geometry_word(&format!("b{row}"), 140, *top, 130));
        }
        let columns = vec![0u32, 100, 200];

        let ratio = straddled_boundary_ratio(&region, &columns);
        assert_eq!(
            ratio, 1.0,
            "every boundary is crossed on every row, so the ratio must be exactly 1.0; got {ratio}"
        );
        assert!(
            !is_well_formed_borderless_table(
                &[
                    vec!["a0".to_string(), "b0".to_string(), String::new()],
                    vec!["a1".to_string(), "b1".to_string(), String::new()],
                ],
                &region,
                &columns,
                0,
            ),
            "a rule-less region straddled on every row must be rejected as prose"
        );
    }

    /// The false-positive guard. A legitimate table whose first column holds
    /// one long word must NOT be rejected. An earlier attempt at this gate put
    /// the boundary at the midpoint between two column *medians* and used
    /// `any()` rather than a per-row proportion, so this exact shape — one wide
    /// word, every other cell clean — was misread as bridging.
    #[test]
    fn long_word_in_a_wide_column_does_not_read_as_a_straddled_boundary() {
        let region = vec![
            geometry_word("Department", 0, 0, 80),
            geometry_word("Head", 200, 0, 30),
            geometry_word("Telecommunications", 0, 40, 150),
            geometry_word("Alice", 200, 40, 40),
            geometry_word("Finance", 0, 80, 60),
            geometry_word("Bob", 200, 80, 30),
        ];
        let columns = vec![0u32, 200];

        let ratio = straddled_boundary_ratio(&region, &columns);
        assert_eq!(
            ratio, 0.0,
            "no word reaches column 1's start at x=200, so nothing straddles; got {ratio}"
        );
    }

    /// Signal 1 outranks Signal 2: a producer that drew ruling lines gets the
    /// benefit of the doubt even when the geometry looks prose-like, because
    /// the geometric signal alone is too weak to overrule drawn structure.
    #[test]
    fn drawn_ruling_lines_admit_a_region_the_geometric_gate_would_reject() {
        let mut region = Vec::new();
        for (row, top) in [0u32, 40, 80].iter().enumerate() {
            region.push(geometry_word(&format!("a{row}"), 0, *top, 130));
            region.push(geometry_word(&format!("b{row}"), 140, *top, 130));
        }
        let columns = vec![0u32, 100, 200];
        let grid = vec![
            vec!["Name".to_string(), "Role".to_string()],
            vec!["Alice".to_string(), "Engineer".to_string()],
            vec!["Bob".to_string(), "Designer".to_string()],
        ];

        assert_eq!(
            straddled_boundary_ratio(&region, &columns),
            1.0,
            "precondition: this geometry is fully straddled"
        );
        assert!(
            is_well_formed_borderless_table(&grid, &region, &columns, 3),
            "3 horizontal rules must admit the candidate despite the straddled geometry"
        );
        assert!(
            !is_well_formed_borderless_table(&grid, &region, &columns, 0),
            "the same candidate with no rules must fall through to the geometric gate and be rejected"
        );
    }

    /// Fewer than two detected columns means there is no boundary to straddle.
    #[test]
    fn straddled_ratio_is_zero_when_there_is_no_column_boundary() {
        let region = vec![geometry_word("only", 0, 0, 50)];
        assert_eq!(straddled_boundary_ratio(&region, &[0]), 0.0);
        assert_eq!(straddled_boundary_ratio(&region, &[]), 0.0);
        assert_eq!(straddled_boundary_ratio(&[], &[0, 100]), 0.0);
    }

    #[test]
    fn test_is_list_marker_cell_matches_the_three_shapes() {
        assert!(is_list_marker_cell("1."));
        assert!(is_list_marker_cell("12)"));
        assert!(is_list_marker_cell("a."));
        assert!(is_list_marker_cell("b)"));
        assert!(is_list_marker_cell("•"));
        assert!(is_list_marker_cell("-"));
        assert!(is_list_marker_cell("–"));
        assert!(is_list_marker_cell("*"));
    }

    #[test]
    fn test_is_list_marker_cell_rejects_non_marker_shapes() {
        assert!(
            !is_list_marker_cell("1"),
            "a bare digit run with no trailing punctuation is not a marker"
        );
        assert!(
            !is_list_marker_cell("ab."),
            "multi-letter prefix is not a single-letter ordinal"
        );
        assert!(
            !is_list_marker_cell("A."),
            "spec covers lowercase ordinals only, not uppercase"
        );
        assert!(!is_list_marker_cell("Feature"));
        assert!(!is_list_marker_cell(""));
        assert!(!is_list_marker_cell("10"));
        assert!(
            !is_list_marker_cell("$4.25"),
            "currency is not a marker even though it contains digits and a dot"
        );
    }

    /// Word-geometry fixture for a one-page scanned PDF: a title, a heading, and a
    /// four-item numbered list, laid out the way the reported #1570 page actually OCRs —
    /// each list line's words fall into three x-clusters (marker / early phrase / late
    /// phrase) separated by gaps well above `CELL_MERGE_GAP_HEIGHT_RATIO * median height`,
    /// so `merge_words_into_cell_tokens` collapses each line into ~3 dense tokens and
    /// `detect_columns` mints exactly 3 columns from them — reproducing the "spurious
    /// 3-column table" the issue describes. Built directly with `HocrWord`/geometry and
    /// run through the real `cluster_words_into_table_regions` / `reconstruct_table` /
    /// `post_process_table` pipeline, matching the Tesseract route's own call shape
    /// (`ocr::processor::execution`, `table_column_threshold: 50`,
    /// `table_row_threshold_ratio: 0.5`, `post_process_table(table, false, false)`). ~keep
    #[cfg(feature = "ocr")]
    fn numbered_list_page_words() -> Vec<HocrWord> {
        fn hocr_word(text: &str, left: u32, top: u32, width: u32, height: u32) -> HocrWord {
            HocrWord {
                text: text.to_string(),
                left,
                top,
                width,
                height,
                confidence: 95.0,
            }
        }

        vec![
            // Title line (isolated by a large vertical gap from everything below it).
            hocr_word("Engine", 100, 88, 60, 24),
            hocr_word("Oil", 165, 88, 30, 24),
            hocr_word("Change", 200, 88, 65, 24),
            hocr_word("Procedure", 270, 88, 85, 24),
            // Heading line (isolated the same way).
            hocr_word("Required", 100, 288, 75, 24),
            hocr_word("Steps", 180, 288, 45, 24),
            // "1. Drain old oil from engine"
            hocr_word("1.", 100, 488, 20, 24),
            hocr_word("Drain", 180, 488, 50, 24),
            hocr_word("old", 234, 488, 30, 24),
            hocr_word("oil", 400, 488, 25, 24),
            hocr_word("from", 429, 488, 35, 24),
            hocr_word("engine", 468, 488, 55, 24),
            // "2. Replace oil filter"
            hocr_word("2.", 100, 528, 20, 24),
            hocr_word("Replace", 180, 528, 65, 24),
            hocr_word("oil", 400, 528, 25, 24),
            hocr_word("filter", 429, 528, 45, 24),
            // "3. Add 5.5 quarts of synthetic 5W-30 oil"
            hocr_word("3.", 100, 568, 20, 24),
            hocr_word("Add", 180, 568, 35, 24),
            hocr_word("5.5", 219, 568, 30, 24),
            hocr_word("quarts", 400, 568, 55, 24),
            hocr_word("of", 459, 568, 20, 24),
            hocr_word("synthetic", 483, 568, 80, 24),
            hocr_word("5W-30", 567, 568, 50, 24),
            hocr_word("oil", 621, 568, 25, 24),
            // "4. Check oil level with dipstick"
            hocr_word("4.", 100, 608, 20, 24),
            hocr_word("Check", 180, 608, 50, 24),
            hocr_word("oil", 234, 608, 25, 24),
            hocr_word("level", 400, 608, 40, 24),
            hocr_word("with", 444, 608, 35, 24),
            hocr_word("dipstick", 483, 608, 65, 24),
        ]
    }

    /// #1570: reconstructing the numbered-list region through the real pipeline must no
    /// longer produce an accepted table. Asserts the FIXED behavior (`None`) — this is the
    /// TDD-red assertion: it fails against the pre-fix validator (which returns
    /// `Some(3-column grid)`, fabricating a table out of prose and, worse, deleting that
    /// prose from the surrounding page per #1571's centre-in-bbox rule) and passes once
    /// the list-marker guards land.
    #[cfg(feature = "ocr")]
    #[test]
    fn test_numbered_list_region_is_not_reconstructed_as_a_table() {
        let words = numbered_list_page_words();
        let regions = crate::table_core::cluster_words_into_table_regions(&words);

        let list_region = regions
            .into_iter()
            .find(|region| region.first().is_some_and(|word| word.text == "1."))
            .expect("the numbered list must cluster into its own table-candidate region");
        assert_eq!(
            list_region.len(),
            24,
            "the list region must isolate all 24 list words from the title/heading"
        );

        let table = reconstruct_table(&list_region, 50, 0.5);
        assert!(
            !table.is_empty(),
            "precondition: the list must reconstruct into a non-empty grid"
        );
        assert_eq!(
            table[0].len(),
            3,
            "precondition: the list reconstructs into 3 columns, matching the bug report"
        );

        let result = post_process_table(table, false, false);
        assert!(
            result.is_none(),
            "a numbered list rendered as a 3-column grid must be rejected, not accepted as a fabricated table"
        );
    }

    /// Precision regression: a genuine layout-guided table (ML-confirmed region) whose
    /// first column happens to be numeric-and-punctuated ("1.", "2.", ...) must still be
    /// accepted. The new list-marker guard is scoped to `!layout_guided`, so this path
    /// never reaches it at all.
    #[test]
    fn test_layout_guided_numeric_first_column_table_is_still_accepted() {
        let table = vec![
            vec![
                "Line".to_string(),
                "Part Description".to_string(),
                "Unit Price".to_string(),
            ],
            vec![
                "1.".to_string(),
                "Stainless Steel Bolt M8x40".to_string(),
                "$4.25".to_string(),
            ],
            vec![
                "2.".to_string(),
                "Anodized Aluminum Bracket".to_string(),
                "$12.90".to_string(),
            ],
            vec![
                "3.".to_string(),
                "Rubber Grommet Assembly".to_string(),
                "$1.15".to_string(),
            ],
            vec![
                "4.".to_string(),
                "Tempered Glass Panel".to_string(),
                "$38.00".to_string(),
            ],
        ];
        let result = post_process_table(table, true, false);
        assert!(
            result.is_some(),
            "a layout-guided table with a punctuated numeric first column must not be eaten by the #1570 fix"
        );
    }

    /// Precision regression, non-layout-guided: the SAME genuine numeric-first-column
    /// table, reconstructed WITHOUT ML layout confirmation, must still be accepted. Its
    /// "Line" header is the signal that separates it from a numbered list — a list has a
    /// marker in every column-0 cell including the first, this table does not (#1570).
    #[test]
    fn test_headed_numeric_first_column_table_survives_the_list_marker_guard() {
        let table = vec![
            vec![
                "Line".to_string(),
                "Part Description".to_string(),
                "Unit Price".to_string(),
            ],
            vec![
                "1.".to_string(),
                "Stainless Steel Bolt M8x40".to_string(),
                "$4.25".to_string(),
            ],
            vec![
                "2.".to_string(),
                "Anodized Aluminum Bracket".to_string(),
                "$12.90".to_string(),
            ],
            vec![
                "3.".to_string(),
                "Rubber Grommet Assembly".to_string(),
                "$1.15".to_string(),
            ],
            vec![
                "4.".to_string(),
                "Tempered Glass Panel".to_string(),
                "$38.00".to_string(),
            ],
        ];
        let result = post_process_table(table, false, false);
        assert!(
            result.is_some(),
            "a headed numeric-first-column table must survive the #1570 list-marker guard without ML confirmation"
        );
    }

    /// A list whose markers did not all survive OCR ("Note" where "3." should be) no
    /// longer satisfies the end-to-end guard, so rejection has to come from the relaxed
    /// `column_text_flow` signal instead. Proves that relaxation is live, not dead code
    /// shadowed by the guard above it (#1570).
    #[test]
    fn test_partially_ocred_list_markers_are_still_rejected_by_text_flow() {
        let table = vec![
            vec!["1.".to_string(), "Drain old".to_string(), "oil from engine".to_string()],
            vec![
                "2.".to_string(),
                "Replace oil".to_string(),
                "filter and gasket".to_string(),
            ],
            vec![
                "Note".to_string(),
                "Add 5.5".to_string(),
                "quarts of synthetic".to_string(),
            ],
            vec![
                "4.".to_string(),
                "Check oil".to_string(),
                "level with dipstick".to_string(),
            ],
            vec![
                "5.".to_string(),
                "Reset the".to_string(),
                "service indicator".to_string(),
            ],
        ];
        let result = post_process_table(table, false, false);
        assert!(
            result.is_none(),
            "a list with one mis-OCRed marker must still be rejected as prose flow"
        );
    }

    /// A prose column's em-dash must survive table normalisation: `normalize_data_cell`'s
    /// dash rewriting is correct for a financial column but not for a title welded to an
    /// em-dash leader (xberg-io/xberg#1582).
    #[test]
    fn test_prose_column_em_dash_survives_table_normalization() {
        let table = vec![
            vec![
                "Line".to_string(),
                "Part Description".to_string(),
                "Unit Price".to_string(),
            ],
            vec![
                "1.".to_string(),
                "Functionaliteit\u{2014}12".to_string(),
                "$4.25".to_string(),
            ],
            vec![
                "2.".to_string(),
                "Anodized Aluminum Bracket".to_string(),
                "$12.90".to_string(),
            ],
            vec![
                "3.".to_string(),
                "Rubber Grommet Assembly".to_string(),
                "$1.15".to_string(),
            ],
            vec![
                "4.".to_string(),
                "Tempered Glass Panel".to_string(),
                "$38.00".to_string(),
            ],
        ];
        let processed = post_process_table(table, true, false).expect("headed prose+price table must be accepted");
        assert_eq!(
            processed[1][1], "Functionaliteit\u{2014}12",
            "a prose cell's em-dash must not be rewritten to an ASCII hyphen"
        );
    }

    /// A part code split by a spaced hyphen (`"HRE - HReco"`) must not be corrupted by the
    /// numeric normaliser's `E-` -> `e-` rewrite, which is only correct inside a scientific
    /// notation exponent (xberg-io/xberg#1582).
    #[test]
    fn test_prose_column_part_code_survives_table_normalization() {
        let table = vec![
            vec![
                "Line".to_string(),
                "Part Description".to_string(),
                "Unit Price".to_string(),
            ],
            vec![
                "1.".to_string(),
                "Montagebeugel HRE - HReco".to_string(),
                "$4.25".to_string(),
            ],
            vec![
                "2.".to_string(),
                "Anodized Aluminum Bracket".to_string(),
                "$12.90".to_string(),
            ],
            vec![
                "3.".to_string(),
                "Rubber Grommet Assembly".to_string(),
                "$1.15".to_string(),
            ],
            vec![
                "4.".to_string(),
                "Tempered Glass Panel".to_string(),
                "$38.00".to_string(),
            ],
        ];
        let processed = post_process_table(table, true, false).expect("headed prose+price table must be accepted");
        assert_eq!(
            processed[1][1], "Montagebeugel HRE - HReco",
            "a part code must not be lowercased or have its hyphen spacing collapsed"
        );
    }

    /// A prose cell whose entire content is a single em-dash means something in a document
    /// (an unfilled field, "not applicable") and must not be silently emptied the way a nil
    /// marker in a numeric column is (xberg-io/xberg#1582).
    #[test]
    fn test_prose_column_lone_em_dash_cell_is_not_emptied() {
        let table = vec![
            vec![
                "Line".to_string(),
                "Part Description".to_string(),
                "Unit Price".to_string(),
            ],
            vec!["1.".to_string(), "\u{2014}".to_string(), "$4.25".to_string()],
            vec![
                "2.".to_string(),
                "Anodized Aluminum Bracket".to_string(),
                "$12.90".to_string(),
            ],
            vec![
                "3.".to_string(),
                "Rubber Grommet Assembly".to_string(),
                "$1.15".to_string(),
            ],
            vec![
                "4.".to_string(),
                "Tempered Glass Panel".to_string(),
                "$38.00".to_string(),
            ],
        ];
        let processed = post_process_table(table, true, false).expect("headed prose+price table must be accepted");
        assert_eq!(
            processed[1][1], "\u{2014}",
            "a lone em-dash in a prose column must not be cleared to an empty cell"
        );
    }

    /// A genuine numeric/financial table still normalises its numeric literals — `"- 3"`
    /// joined to `"-3"` and a scientific-notation exponent lowercased — while a nil dash cell
    /// keeps the dash the document printed.
    #[test]
    fn test_numeric_column_normalization_keeps_nil_dashes_and_normalizes_numbers() {
        let table = vec![
            vec!["Item".to_string(), "2024".to_string(), "2023".to_string()],
            vec!["Omzet".to_string(), "1234".to_string(), "1100".to_string()],
            vec![
                "Bijzondere baten".to_string(),
                "\u{2014}".to_string(),
                "- 3".to_string(),
            ],
            vec!["Meetfout".to_string(), "1.5E-05".to_string(), "2.0E-06".to_string()],
            vec!["Afschrijving".to_string(), "-12".to_string(), "-9".to_string()],
        ];
        let processed = post_process_table(table, true, false).expect("financial table must be accepted");
        assert_eq!(
            processed[2],
            vec!["Bijzondere baten".to_string(), "\u{2014}".to_string(), "-3".to_string()]
        );
        assert_eq!(
            processed[3],
            vec!["Meetfout".to_string(), "1.5e-05".to_string(), "2.0e-06".to_string()]
        );
        assert_eq!(
            processed[4],
            vec!["Afschrijving".to_string(), "-12".to_string(), "-9".to_string()]
        );
    }

    /// A column of thousands-separated amounts gets the same normalisation as a column of
    /// plain digits: `"- 5,000"` is joined to `"-5,000"` while nil dashes stay as printed
    /// (xberg-io/xberg#1914).
    #[test]
    fn comma_grouped_amount_column_is_normalized_like_plain_digits() {
        let table = vec![
            vec!["Item".to_string(), "Year 1".to_string(), "Year 2".to_string()],
            vec!["Alpha".to_string(), "12,480".to_string(), "3,905".to_string()],
            vec!["Bravo".to_string(), "-".to_string(), "- 5,000".to_string()],
            vec!["Charlie".to_string(), "1,204,337".to_string(), "88,120".to_string()],
            vec!["Delta".to_string(), "7,450".to_string(), "\u{2014}".to_string()],
        ];
        let processed = post_process_table(table, true, false).expect("amount table must be accepted");
        assert_eq!(
            processed[2],
            vec!["Bravo".to_string(), "-".to_string(), "-5,000".to_string()]
        );
        assert_eq!(
            processed[4],
            vec!["Delta".to_string(), "7,450".to_string(), "\u{2014}".to_string()]
        );
    }

    /// A text cell that lands in a numeric column keeps its own em dash rather than becoming a
    /// hyphen, and a dash-only marker keeps every glyph it was read with.
    #[test]
    fn a_text_or_dash_marker_in_a_numeric_column_keeps_its_signs() {
        let table = vec![
            vec!["Item".to_string(), "Amount".to_string(), "Marker".to_string()],
            vec!["Alpha".to_string(), "1,200".to_string(), "\u{2014}".to_string()],
            vec![
                "Bravo".to_string(),
                "Your credit is\u{2014}".to_string(),
                "\u{2014}_\u{2014}".to_string(),
            ],
            vec!["Charlie".to_string(), "1,300".to_string(), "\u{2014}".to_string()],
        ];
        let processed = post_process_table(table, true, false).expect("numeric table must be accepted");
        assert_eq!(processed[2][1], "Your credit is\u{2014}");
        assert_eq!(processed[2][2], "\u{2014}_\u{2014}");
        assert_eq!(processed[1][2], "\u{2014}");
    }

    #[test]
    fn a_minus_sign_in_a_column_of_its_own_is_kept() {
        let row = |cells: [&str; 5]| cells.map(str::to_string).to_vec();
        let table = vec![
            row(["Item", "Amount", "Level", "Mark", ""]),
            row(["Harbour", "2.29", "2.16", "\u{2212}", "2.45"]),
            row(["Meadow", "3.42", "8.29", "9.58", ""]),
            row(["Quarry", "5.55", "5.42", "-", "8.71"]),
            row(["Orchard", "6.68", "2.55", "6.84", ""]),
            row(["Lighthouse", "8.81", "8.68", "-", ""]),
            row(["Windmill", "1.04", "4.10", "", "5.97"]),
        ];
        let processed = post_process_table(table, false, false).expect("amount table must be accepted");
        assert_eq!(processed[1], row(["Harbour", "2.29", "2.16", "-", "2.45"]));
        assert_eq!(processed[3], row(["Quarry", "5.55", "5.42", "-", "8.71"]));
        assert_eq!(processed[5], row(["Lighthouse", "8.81", "8.68", "-", ""]));
        assert_eq!(processed[6], row(["Windmill", "1.04", "4.10", "", "5.97"]));
    }

    /// Commas count as thousands separators only in groups of three digits after a first
    /// group of one to three digits (xberg-io/xberg#1914).
    #[test]
    fn numeric_literal_accepts_only_well_formed_thousands_groups() {
        for text in [
            "7",
            "1,234",
            "12,345,678",
            "-5,000",
            "1,234.50",
            "1,234.",
            ".5",
            "5.",
            "0.25",
            "1.5e-05",
        ] {
            assert!(looks_like_numeric_literal(text), "{text:?} must read as a number");
        }
        for text in [
            "1,2", "12,34", "1,2345", "1234,567", "1,234,56", ",123", "1,,234", "1,234,", ".", "1.2.3", "1.234,56",
            "a,123", "",
        ] {
            assert!(!looks_like_numeric_literal(text), "{text:?} must not read as a number");
        }
    }

    /// Build the reported fixture's transaction table content directly (xberg-io/xberg#1649):
    /// a header row followed by nine rows where WITHDRAWAL/DEPOSIT are mutually exclusive, so
    /// each is empty on a majority of rows and DEPOSIT in particular carries little text overall.
    fn bank_statement_transaction_table() -> Vec<Vec<String>> {
        [
            ["DATE", "DESCRIPTION", "WITHDRAWAL", "DEPOSIT", "BALANCE"],
            ["2026-01-02", "Opening Balance", "", "", "$10,500.00"],
            [
                "2026-01-05",
                "ACH Deposit - EMPLOYER INC",
                "",
                "$2,500.00",
                "$13,000.00",
            ],
            ["2026-01-08", "Check #1042", "$1,250.00", "", "$11,750.00"],
            [
                "2026-01-12",
                "Debit Card Purchase - GROCERY",
                "$87.32",
                "",
                "$11,662.68",
            ],
            ["2026-01-15", "Wire Transfer (Outgoing)", "$3,000.00", "", "$8,662.68"],
            ["2026-01-18", "ATM Withdrawal", "$500.00", "", "$8,162.68"],
            ["2026-01-22", "ACH Deposit - CONSULTING", "", "$5,000.00", "$13,162.68"],
            ["2026-01-25", "Monthly Service Fee", "$15.00", "", "$13,147.68"],
            [
                "2026-01-28",
                "Debit Card Purchase - UTILITIES",
                "$300.00",
                "",
                "$12,847.68",
            ],
        ]
        .into_iter()
        .map(|row| row.into_iter().map(str::to_string).collect())
        .collect()
    }

    /// xberg-io/xberg#1649: a real transaction table's sparse but independently-headed DEPOSIT
    /// column, and its sparse first data row (an opening-balance entry with neither a withdrawal
    /// nor a deposit), must both survive `post_process_table` intact.
    #[test]
    fn issue_1649_sparse_named_deposit_column_and_sparse_first_row_survive_post_process() {
        let table = bank_statement_transaction_table();

        let processed = post_process_table(table, false, false)
            .expect("a real financial table with a sparse, independently-headed column must be accepted");

        assert_eq!(
            processed.len(),
            10,
            "the header plus all nine transaction rows must survive"
        );
        assert_eq!(
            processed[0],
            vec!["DATE", "DESCRIPTION", "WITHDRAWAL", "DEPOSIT", "BALANCE"]
        );
        assert_eq!(
            processed[1],
            vec!["2026-01-02", "Opening Balance", "", "", "$10,500.00"],
            "the sparse first data row must not be folded into a bogus multi-row header merge"
        );
        assert_eq!(
            processed[2],
            vec![
                "2026-01-05",
                "ACH Deposit - EMPLOYER INC",
                "",
                "$2,500.00",
                "$13,000.00"
            ]
        );
    }

    /// xberg-io/xberg#1649 read an unnamed, mostly-empty column as the noise the
    /// `content_asymmetry_sparse_column` gate exists to catch, and rejected the whole table over
    /// it. Since xberg-io/xberg#1797 a column that gate would reject the table on is folded into
    /// its neighbour instead, so the table survives and no amount is lost: the unnamed deposit
    /// column joins the withdrawal column, and every deposit stays on the row of its transaction.
    /// ~keep
    #[test]
    fn issue_1649_unnamed_sparse_column_is_folded_into_its_neighbour() {
        let mut table = bank_statement_transaction_table();
        table[0][3] = String::new();

        let processed = post_process_table(table, false, false)
            .expect("an unnamed, mostly-empty column folds into its neighbour instead of rejecting the table");

        assert_eq!(
            processed[0].len(),
            4,
            "the unnamed column is folded away: {processed:?}"
        );
        for (description, deposit) in [
            ("ACH Deposit - EMPLOYER INC", "$2,500.00"),
            ("ACH Deposit - CONSULTING", "$5,000.00"),
        ] {
            let row = processed
                .iter()
                .find(|row| row.iter().any(|cell| cell == description))
                .unwrap_or_else(|| panic!("the row of {description} survives: {processed:?}"));
            assert!(
                row.iter().any(|cell| cell == deposit),
                "the deposit {deposit} stays on the row of {description}: {row:?}"
            );
        }
    }

    /// A six-column grid whose third value column OCR split by digit width: the short amounts sit
    /// in a headerless column of their own, empty in two thirds of the rows, and the wide amounts
    /// stay in the headed column, which is empty in those rows. Every other cell is filled. ~keep
    fn value_table_with_a_drift_split_column() -> Vec<Vec<String>> {
        let header = ["Item", "Year 1", "Year 2", "Year 3", "", "Year 4", "Year 5"];
        let mut table = vec![header.iter().map(|cell| cell.to_string()).collect::<Vec<String>>()];
        for row in 0..12u32 {
            let wide = |base: u32| format!("{},{:03}", base + row, 10 * row + 6);
            let (year_3, short) = if row % 3 == 2 {
                (String::new(), (300 + 7 * row).to_string())
            } else {
                (wide(80), String::new())
            };
            table.push(vec![
                format!("Item {}", row + 1),
                wide(40),
                wide(60),
                year_3,
                short,
                wide(20),
                wide(30),
            ]);
        }
        table
    }

    /// A headerless value column beside a value column that is half empty and holds few
    /// characters used to reject the whole table (`content_asymmetry_sparse_column`), while the
    /// same column a little emptier was folded into its neighbour and the table kept. The fold
    /// now covers both, so the short amounts return to the column they were split from. ~keep
    #[test]
    fn a_half_empty_unnamed_drift_column_is_folded_instead_of_rejecting_the_table() {
        let table = value_table_with_a_drift_split_column();

        let processed = post_process_table(table, false, false)
            .expect("a drift-split amount column must not reject the whole table");

        let expected = [
            ["Item", "Year 1", "Year 2", "Year 3", "Year 4", "Year 5"],
            ["Item 1", "40,006", "60,006", "80,006", "20,006", "30,006"],
            ["Item 2", "41,016", "61,016", "81,016", "21,016", "31,016"],
            ["Item 3", "42,026", "62,026", "314", "22,026", "32,026"],
            ["Item 4", "43,036", "63,036", "83,036", "23,036", "33,036"],
            ["Item 5", "44,046", "64,046", "84,046", "24,046", "34,046"],
            ["Item 6", "45,056", "65,056", "335", "25,056", "35,056"],
            ["Item 7", "46,066", "66,066", "86,066", "26,066", "36,066"],
            ["Item 8", "47,076", "67,076", "87,076", "27,076", "37,076"],
            ["Item 9", "48,086", "68,086", "356", "28,086", "38,086"],
            ["Item 10", "49,096", "69,096", "89,096", "29,096", "39,096"],
            ["Item 11", "50,106", "70,106", "90,106", "30,106", "40,106"],
            ["Item 12", "51,116", "71,116", "377", "31,116", "41,116"],
        ]
        .map(|row| row.map(str::to_string).to_vec())
        .to_vec();
        assert_eq!(processed, expected);
    }

    /// A digit-width split can put the sparse track immediately before the headed amount track.
    /// The label column on its left is not a valid destination; the row-disjoint value column on
    /// its right is. This is the column order in the shaded schedule from GH#1832. ~keep
    #[test]
    fn a_sparse_drift_column_is_folded_into_its_right_value_neighbour() {
        let mut table = value_table_with_a_drift_split_column();
        for row in &mut table {
            row.swap(3, 4);
        }

        let processed = post_process_table(table, false, false)
            .expect("a left-hand drift track must fold into the headed value column on its right");

        assert_eq!(processed[0], ["Item", "Year 1", "Year 2", "Year 3", "Year 4", "Year 5"]);
        assert_eq!(processed[3][3], "314");
        assert_eq!(processed[6][3], "335");
        assert_eq!(processed[9][3], "356");
        assert_eq!(processed[12][3], "377");
    }

    /// A header-less, nearly empty first column folds into the column on its right. Nothing is
    /// left of column 0, so the fold must not look for a title column there. ~keep
    #[test]
    fn a_sparse_headerless_first_column_folds_right() {
        let mut table = vec![vec![String::new(), "Name".into(), "Price".into(), "Cost".into()]];
        for row in 0..12u32 {
            table.push(vec![
                if row == 5 { "a".into() } else { String::new() },
                format!("Item {}", row + 1),
                format!("{}.50", 10 + row),
                format!("{}.25", 20 + row),
            ]);
        }

        let processed = post_process_table(table, false, false).expect("the stray first column folds away");

        assert_eq!(processed[0], ["Name", "Price", "Cost"]);
        assert_eq!(processed[6][0], "Item 6 a");
    }

    /// A title cell with no data under it merges into the next column. That moves the split
    /// title/value track to column 0, where no title column is left of it. The track then keeps
    /// its header and its values in place. ~keep
    #[test]
    fn a_split_title_value_track_moved_to_the_first_column_keeps_its_header() {
        let mut table = vec![
            vec![
                "Summary".into(),
                "in thousands".into(),
                String::new(),
                String::new(),
                String::new(),
            ],
            vec![
                String::new(),
                String::new(),
                "Year 1".into(),
                "Year 2".into(),
                "Year 3".into(),
            ],
        ];
        for row in 0..12u32 {
            let (short, year_1) = if row % 3 == 2 {
                ((300 + row).to_string(), String::new())
            } else {
                (String::new(), format!("{},000", 40 + row))
            };
            table.push(vec![
                String::new(),
                short,
                year_1,
                format!("{},000", 60 + row),
                format!("{},000", 80 + row),
            ]);
        }

        let processed = post_process_table(table, false, false).expect("the table survives the fold");

        assert_eq!(processed[0], ["Summary in thousands", "Year 1", "Year 2", "Year 3"]);
        assert_eq!(processed[3], ["302", "", "62,000", "82,000"]);
    }

    /// A title continuation can occupy the sparse value track before a numbered-period header.
    /// Its header text belongs left with the title, while its row-disjoint amounts belong right
    /// under the first period. This is the complete header shape from GH#1832. ~keep
    #[test]
    fn a_title_fragment_and_its_sparse_values_fold_in_opposite_directions() {
        let mut table = vec![
            vec!["Summary".into(), "in thousands".into(), String::new(), String::new()],
            vec![String::new(), String::new(), "Year 1".into(), "Year 2".into()],
        ];
        for row in 0..12u32 {
            let (short, year_1) = if row % 3 == 2 {
                ((300 + row).to_string(), String::new())
            } else {
                (String::new(), format!("{},000", 40 + row))
            };
            table.push(vec![
                format!("Item {}", row + 1),
                short,
                year_1,
                format!("{},000", 60 + row),
            ]);
        }

        let processed =
            post_process_table(table, false, false).expect("the split title/value track must not reject the table");

        assert_eq!(processed[0], ["Summary in thousands", "Year 1", "Year 2"]);
        assert_eq!(processed[3], ["Item 3", "302", "62,000"]);
    }

    #[test]
    fn a_title_continuation_folds_regardless_of_case_or_parentheses() {
        for continuation in ["In thousands", "(in thousands)"] {
            let mut table = vec![
                vec!["Summary".into(), continuation.into(), String::new(), String::new()],
                vec![String::new(), String::new(), "Year 1".into(), "Year 2".into()],
            ];
            for row in 0..12u32 {
                let (short, year_1) = if row % 3 == 2 {
                    ((300 + row).to_string(), String::new())
                } else {
                    (String::new(), format!("{},000", 40 + row))
                };
                table.push(vec![
                    format!("Item {}", row + 1),
                    short,
                    year_1,
                    format!("{},000", 60 + row),
                ]);
            }

            let processed =
                post_process_table(table, false, false).expect("the split title/value track must not reject the table");

            assert_eq!(
                processed[0],
                [format!("Summary {continuation}"), "Year 1".into(), "Year 2".into()]
            );
            assert_eq!(processed[3], ["Item 3", "302", "62,000"]);
        }
    }

    #[test]
    fn issue_2028_structural_period_headers_remain_above_table_data() {
        let period_headers = [
            ["2031", "2032", "2033"],
            ["Q1", "Q2", "Q3"],
            ["Period 1", "Period 2", "Period 3"],
        ];

        for periods in period_headers {
            let mut table = vec![
                vec![
                    "Summary".into(),
                    "in thousands".into(),
                    String::new(),
                    String::new(),
                    String::new(),
                ],
                vec![
                    String::new(),
                    String::new(),
                    periods[0].into(),
                    periods[1].into(),
                    periods[2].into(),
                ],
            ];
            for row in 0..12u32 {
                let amount = |base: u32| {
                    if periods[0] == "Q1" {
                        (base + row).to_string()
                    } else {
                        format!("{},000", base + row)
                    }
                };
                table.push(vec![
                    format!("Item {}", row + 1),
                    String::new(),
                    amount(40),
                    amount(60),
                    amount(80),
                ]);
            }

            assert_eq!(
                find_data_start(&table, false),
                2,
                "period labels {periods:?} must remain part of the header"
            );

            let processed = post_process_table(table, false, false).expect("the titled period table must survive");
            assert_eq!(
                processed[0],
                ["Summary in thousands", periods[0], periods[1], periods[2]]
            );
            let expected = if periods[0] == "Q1" {
                ["Item 1", "40", "60", "80"]
            } else {
                ["Item 1", "40,000", "60,000", "80,000"]
            };
            assert_eq!(processed[1], expected);
        }
    }

    #[test]
    fn subscripted_column_labels_are_a_header_row() {
        let table = vec![
            vec!["Obs.".into(), "X1".into(), "X2".into(), "X3".into(), "Y".into()],
            vec!["1".into(), "0".into(), "3".into(), "0".into(), "Red".into()],
            vec!["2".into(), "2".into(), "0".into(), "0".into(), "Red".into()],
        ];
        assert_eq!(find_data_start(&table, false), 1);
        let split = split_header_rows(&table, false).expect("header split");
        assert!(split.has_header);
        assert_eq!(split.header_rows, vec![table[0].clone()]);
    }

    #[test]
    fn a_first_row_of_labels_with_digits_is_the_header_and_a_data_row_is_not() {
        let row = |cells: [&str; 4]| cells.map(String::from).to_vec();
        let body = [
            row(["Cash", "1,204", "1,263", "1,322"]),
            row(["Inventory", "1,521", "1,580", "1,639"]),
        ];
        for header in [
            ["Metric", "FY 2021", "FY 2022", "FY 2023"],
            ["", "Q1", "Q2", "Q3"],
            ["Metric", "2021", "2022", "2023"],
        ] {
            let table = [&[row(header)], &body[..]].concat();
            assert!(first_row_heads_the_values_below(&table), "{header:?}");
        }
        assert!(!first_row_heads_the_values_below(&body));
        let dated = [
            row(["2020", "FY 2021", "FY 2022", "FY 2023"]),
            row(["2021", "1", "2", "3"]),
        ];
        assert!(
            !first_row_heads_the_values_below(&dated),
            "the first column holds a value"
        );
    }

    #[test]
    fn issue_2028_bare_year_headers_precede_plain_integer_values() {
        let mut table = vec![
            vec![
                "Summary".into(),
                "in thousands".into(),
                String::new(),
                String::new(),
                String::new(),
            ],
            vec![
                String::new(),
                String::new(),
                "2031".into(),
                "2032".into(),
                "2033".into(),
            ],
        ];
        for row in 0..12u32 {
            table.push(vec![
                format!("Item {}", row + 1),
                String::new(),
                (40 + row).to_string(),
                (60 + row).to_string(),
                (80 + row).to_string(),
            ]);
        }

        assert_eq!(find_data_start(&table, false), 2);

        let processed = post_process_table(table, false, false).expect("the titled year table must survive");
        assert_eq!(processed[0], ["Summary in thousands", "2031", "2032", "2033"]);
        assert_eq!(processed[1], ["Item 1", "40", "60", "80"]);
    }

    #[test]
    fn issue_2029_staggered_ledger_headers_keep_both_value_columns() {
        let mut table = vec![
            vec!["Date".into(), "Description".into(), "Debit".into(), String::new()],
            vec![String::new(), String::new(), String::new(), "Credit".into()],
        ];
        for row in 0..12u32 {
            let (debit, credit) = if row % 4 == 0 {
                (format!("{}.25", 10 + row), String::new())
            } else {
                (String::new(), format!("{}.50", 20 + row))
            };
            table.push(vec![
                format!("2031-01-{:02}", row + 1),
                format!("Entry {}", row + 1),
                debit,
                credit,
            ]);
        }

        let processed = post_process_table(table, false, false).expect("the staggered ledger must survive");

        assert_eq!(processed[0], ["Date", "Description", "Debit", "Credit"]);
        assert_eq!(processed[1], ["2031-01-01", "Entry 1", "10.25", ""]);
        assert_eq!(processed[2], ["2031-01-02", "Entry 2", "", "21.50"]);
    }

    #[test]
    fn issue_2029_lowercase_standalone_header_keeps_its_value_column() {
        let mut table = vec![
            vec!["Date".into(), "Description".into(), "debit".into(), String::new()],
            vec![String::new(), String::new(), String::new(), "Credit".into()],
        ];
        for row in 0..12u32 {
            let (debit, credit) = if row % 4 == 0 {
                (format!("{}.25", 10 + row), String::new())
            } else {
                (String::new(), format!("{}.50", 20 + row))
            };
            table.push(vec![
                format!("2031-01-{:02}", row + 1),
                format!("Entry {}", row + 1),
                debit,
                credit,
            ]);
        }

        let processed = post_process_table(table, false, false).expect("the staggered ledger must survive");

        assert_eq!(processed[0], ["Date", "Description", "debit", "Credit"]);
        assert_eq!(processed[1], ["2031-01-01", "Entry 1", "10.25", ""]);
        assert_eq!(processed[2], ["2031-01-02", "Entry 2", "", "21.50"]);
    }

    /// A real sparse headed value column can be mutually exclusive with the value column beside
    /// it. A single header row is not evidence of the crossed multi-row title/header shape, so
    /// both columns must survive even though their data is row-disjoint. ~keep
    #[test]
    fn a_sparse_headed_value_column_is_not_folded_into_another_value_column() {
        let mut table = vec![vec![
            "Item".into(),
            "Adjustments".into(),
            "Revenue".into(),
            "Cost".into(),
        ]];
        for row in 0..12u32 {
            let (adjustment, revenue) = if row % 4 == 3 {
                ((300 + row).to_string(), String::new())
            } else {
                (String::new(), format!("{},000", 40 + row))
            };
            table.push(vec![
                format!("Item {}", row + 1),
                adjustment,
                revenue,
                format!("{},000", 60 + row),
            ]);
        }

        let processed =
            post_process_table(table, false, false).expect("a sparse column with its own header remains a real column");

        assert_eq!(processed[0], ["Item", "Adjustments", "Revenue", "Cost"]);
        assert_eq!(processed[4], ["Item 4", "303", "", "63,000"]);
    }

    /// A sparse unnamed value column is not a digit-width split when its values coexist with the
    /// values to its left. Folding it would silently join two distinct cells on those rows. ~keep
    #[test]
    fn an_overlapping_sparse_value_column_is_not_folded_into_its_left_neighbour() {
        let mut table = value_table_with_a_drift_split_column();
        for row in table.iter_mut().skip(1).filter(|row| !row[4].is_empty()) {
            row[3] = "900,000".to_string();
        }

        assert!(
            post_process_table(table, false, false).is_none(),
            "a sparse value column that overlaps its neighbour must remain eligible for rejection"
        );
    }

    /// Folding the unnamed column of a two-column grid would collapse it to one column, so a value
    /// column that is empty in more than half of its rows still reads as noise and is rejected. ~keep
    #[test]
    fn a_two_column_grid_with_a_more_than_half_empty_unnamed_column_is_still_rejected() {
        let mut table = vec![vec!["Description".to_string(), String::new()]];
        for row in 0..10u32 {
            let value = if row < 4 { (row + 3).to_string() } else { String::new() };
            table.push(vec![format!("Line item number {}", row + 1), value]);
        }

        let value_chars = column_data_char_count(&table, 1);
        let total_chars = value_chars + column_data_char_count(&table, 0);
        assert!(column_is_a_sparse_fragment_for_ocr(value_chars, total_chars, 6, 10));

        assert!(
            post_process_table(table, false, false).is_none(),
            "an unnamed column that is empty in more than half its rows is still noise"
        );
    }

    fn numbered_item_table_with_split_label_tail() -> Vec<Vec<String>> {
        let mut table = vec![vec![
            "Item".into(),
            String::new(),
            "Year 1".into(),
            "Year 2".into(),
            "Year 3".into(),
            "Year 4".into(),
            "Year 5".into(),
        ]];
        for item in 1..=14 {
            table.push(vec![
                "Item".into(),
                item.to_string(),
                format!("{},100", item),
                format!("{},200", item),
                format!("{},300", item),
                format!("{},400", item),
                format!("{},500", item),
            ]);
        }
        table
    }

    /// GH#1928: a short numeric tail split from a repeated word label belongs to that label,
    /// rather than forming a sparse column that rejects the whole OCR table. ~keep
    #[test]
    fn issue_1928_numbered_label_tail_is_folded_into_the_label_column() {
        let table = numbered_item_table_with_split_label_tail();
        assert_eq!(
            find_data_start(&table, false),
            0,
            "the first reconstructed row must become the header through the established fallback"
        );

        let processed = post_process_table(table, false, false)
            .expect("a numbered-item table must survive its OCR-split label tail");

        assert_eq!(processed.len(), 15);
        assert_eq!(
            processed[0],
            vec!["Item", "Year 1", "Year 2", "Year 3", "Year 4", "Year 5"]
        );
        for (item, row) in processed.iter().skip(1).enumerate() {
            assert_eq!(row[0], format!("Item {}", item + 1));
            assert_eq!(row.len(), 6, "the label tail must not remain as a column");
        }
    }

    fn table_with_real_sparse_numeric_column(values: [&str; 6]) -> Vec<Vec<String>> {
        let labels = ["Alpha", "Bravo", "Charlie", "Delta", "Echo", "Foxtrot"];
        let mut table = vec![vec![
            "Item".into(),
            String::new(),
            "Year 1".into(),
            "Year 2".into(),
            "Year 3".into(),
        ]];
        table.extend(
            labels
                .into_iter()
                .zip(values)
                .enumerate()
                .map(|(row, (label, sparse))| {
                    vec![
                        label.into(),
                        sparse.into(),
                        format!("{},100", row + 1),
                        format!("{},200", row + 1),
                        format!("{},300", row + 1),
                    ]
                }),
        );
        table
    }

    /// GH#1928 negative control: a real sparse integer column beside varied row labels is not a
    /// continuation of those labels and must retain the existing rejection. ~keep
    #[test]
    fn issue_1928_real_sparse_integer_column_is_not_folded_into_labels() {
        let table = table_with_real_sparse_numeric_column(["7", "", "", "12", "", ""]);

        assert!(post_process_table(table, false, false).is_none());
    }

    /// GH#1928 negative control: amount syntax cannot be a short numbered-label tail. ~keep
    #[test]
    fn issue_1928_real_sparse_amount_column_is_not_folded_into_labels() {
        let table = table_with_real_sparse_numeric_column(["$5,000", "", "", "$750", "", ""]);

        assert!(post_process_table(table, false, false).is_none());
    }

    /// GH#1928 negative control: a populated integer column beside varied labels is real table
    /// data, even when OCR omitted its header, and must remain a separate column. ~keep
    #[test]
    fn issue_1928_populated_integer_column_beside_varied_labels_is_not_folded() {
        let table = table_with_real_sparse_numeric_column(["7", "8", "9", "10", "11", "12"]);
        let processed = post_process_table(table, false, false).expect("the populated numeric table must survive");

        assert_eq!(processed[0].len(), 5);
        assert_eq!(processed[1][0], "Alpha");
        assert_eq!(processed[1][1], "7");
        assert_eq!(processed[6][0], "Foxtrot");
        assert_eq!(processed[6][1], "12");
    }

    /// Negative control for xberg-io/xberg#1649's `find_data_start` fix: when the first row is
    /// NOT fully populated, the original numeric-density scan must still run unmodified.
    #[test]
    fn issue_1649_find_data_start_leaves_a_genuinely_incomplete_first_row_alone() {
        let mut table = bank_statement_transaction_table();
        table[0][4].clear();

        assert_eq!(
            find_data_start(&table, false),
            2,
            "a first row with an empty cell must not trigger the fully-populated-header shortcut"
        );
    }

    /// Regression for the fully-populated-header shortcut over-firing on a genuine two-row text
    /// header (`!layout_guided`, e.g. Tesseract/PaddleOCR): row 0 is fully populated and
    /// digit-free, but row 1 is a non-numeric header continuation (units/labels), not data. The
    /// shortcut must not stop at row 1 in that case -- it must fall through to the digit-density
    /// scan and land on the first genuinely numeric row.
    #[test]
    fn issue_1649_two_row_text_header_is_not_truncated_by_the_header_shortcut() {
        let table: Vec<Vec<String>> = vec![
            vec!["Region".into(), "Sales Amount".into(), "Growth Rate".into()],
            vec!["Area Code".into(), "Dollars".into(), "Percent".into()],
            vec!["R1".into(), "120".into(), "5".into()],
            vec!["R2".into(), "98".into(), "3".into()],
        ];

        assert_eq!(
            find_data_start(&table, false),
            2,
            "a non-numeric second header row must not be mistaken for data"
        );
    }

    /// A clean two-column region: nothing straddles the boundary at x=200, so
    /// #1399's geometric gate admits it and only the row count is in question.
    fn gh1760_clean_two_column_region(rows: usize) -> Vec<HocrWord> {
        let mut region = Vec::new();
        for row in 0..rows {
            let top = row as u32 * 40;
            region.push(geometry_word(&format!("left{row}"), 0, top, 80));
            region.push(geometry_word(&format!("right{row}"), 200, top, 80));
        }
        region
    }

    /// A clean three-column region for the side-by-side bullet columns of #4260.
    fn gh4260_clean_three_column_region(rows: usize) -> Vec<HocrWord> {
        let mut region = Vec::new();
        for row in 0..rows {
            let top = row as u32 * 40;
            for (column, left) in [0u32, 120, 240].into_iter().enumerate() {
                region.push(geometry_word(&format!("c{column}{row}"), left, top, 80));
            }
        }
        region
    }

    #[test]
    fn short_unruled_grid_without_numeric_cells_is_not_well_formed_gh1760() {
        let region = gh1760_clean_two_column_region(3);
        let columns = vec![0u32, 200];
        let grid = vec![
            vec![
                "more potent vaccines and/or careful attention to revaccination".to_string(),
                "org/10.1016/j.vaccine.2024.126325.".to_string(),
            ],
            vec!["schedules.".to_string(), String::new()],
            vec![String::new(), "References".to_string()],
        ];

        assert_eq!(
            straddled_boundary_ratio(&region, &columns),
            0.0,
            "precondition: the geometric gate has no objection to this region"
        );
        assert!(
            !is_well_formed_borderless_table(&grid, &region, &columns, 0),
            "a three-row unruled candidate is below the row count at which the prose-flow \
             tests can fire, so it must show positive evidence of being a table"
        );
    }

    #[test]
    fn four_row_unruled_grid_is_judged_by_the_prose_tests_as_before_gh1760() {
        let region = gh1760_clean_two_column_region(4);
        let columns = vec![0u32, 200];
        let grid = vec![
            vec!["Department".to_string(), "Head".to_string()],
            vec!["Telecommunications".to_string(), "Alice".to_string()],
            vec!["Finance".to_string(), "Bob".to_string()],
            vec!["Logistics".to_string(), "Carol".to_string()],
        ];

        assert!(
            is_well_formed_borderless_table(&grid, &region, &columns, 0),
            "at four rows the prose-flow tests can fire, so the evidence requirement must not \
             apply and this candidate must still be admitted"
        );
    }

    #[test]
    fn short_unruled_numeric_grid_is_still_well_formed_gh1760() {
        let region = gh1760_clean_two_column_region(3);
        let columns = vec![0u32, 200];
        let grid = vec![
            vec!["Region".to_string(), "Doses".to_string()],
            vec!["1,240".to_string(), "8,415".to_string()],
            vec!["2,310".to_string(), "9,702".to_string()],
        ];

        assert!(
            is_well_formed_borderless_table(&grid, &region, &columns, 0),
            "numeric value cells are the positive evidence the short-region gate asks for"
        );
    }

    fn grid_of(rows: &[&[&str]]) -> Vec<Vec<String>> {
        rows.iter()
            .map(|row| row.iter().map(|cell| (*cell).to_string()).collect())
            .collect()
    }

    #[test]
    fn numbered_reference_list_is_not_well_formed_even_when_ruled() {
        let entries: [[&str; 2]; 6] = [
            [
                "[1] Bartelmann M., Doran M., 2006, A&A, 454, 27",
                "[4] Eke V., Cole S., 1996, MNRAS, 282, 263",
            ],
            ["Wetterich C., 2005, A&A, 454, 27", "Frenk C. S., 1996, MNRAS, 282, 263"],
            [
                "[2] Basilakos S., 2003, ApJ, 590, 636",
                "[5] Kirkman D., 2003, ApJS, 149, 1",
            ],
            ["Polarski D., 2008, PRD, 77, 1", "Tytler D., 2003, ApJS, 149, 1"],
            [
                "[3] Carroll S. M., 2001, LRR, 4, 1",
                "[6] Linder E. V., 2005, PRD, 72, 4",
            ],
            [
                "Press W. H., 1992, ARA&A, 30, 499",
                "Turner E. L., 1992, ARA&A, 30, 499",
            ],
        ];
        let region = gh1760_clean_two_column_region(entries.len());
        let columns = vec![0u32, 200];
        let with_markers: Vec<&[&str]> = entries.iter().map(|row| &row[..]).collect();
        let without_markers: Vec<Vec<String>> = entries
            .iter()
            .map(|row| {
                row.iter()
                    .map(|cell| cell.split_once("] ").map_or(*cell, |(_, text)| text).to_string())
                    .collect()
            })
            .collect();

        assert!(
            is_well_formed_borderless_table(&without_markers, &region, &columns, 0),
            "precondition: the same cells without entry numbers pass every other test"
        );
        for rules in [0, MIN_HORIZONTAL_RULES_FOR_ADMISSION] {
            assert!(
                !is_well_formed_borderless_table(&grid_of(&with_markers), &region, &columns, rules),
                "rows opening `[n] Author` entries are a bibliography, not a table (rules={rules})"
            );
        }
    }

    /// 3562713: a nested list of association types with its qualifiers aligned in a
    /// second column was admitted as a table.
    #[test]
    fn bulleted_list_with_aligned_qualifiers_is_not_a_table() {
        let list = grid_of(&[
            &["\u{2013} has_many", ""],
            &["\u{2013} has_one", ":through"],
            &["\u{2013} has_many", ":through"],
            &["\u{2013} has_and_belongs_to_many", ""],
        ]);
        assert!(looks_like_bulleted_list(&list));
        let region = gh1760_clean_two_column_region(list.len());
        assert!(!is_well_formed_borderless_table(&list, &region, &[0, 200], 0));

        let indented_ledger = grid_of(&[
            &["\u{2013} Interest income", "1,250"],
            &["\u{2013} Fee income", "420"],
            &["\u{2013} Other income", "35"],
        ]);
        assert!(
            !looks_like_bulleted_list(&indented_ledger),
            "dash-indented row labels with figures are a table"
        );
    }

    /// xberg-io/xberg#4260: page 7 of issue-71-duplicate-chars-2 sets three independent bullet
    /// columns side by side. Row-wise cells are not a table; each column is a list.
    #[test]
    fn side_by_side_bullet_columns_are_not_a_table() {
        let grid = grid_of(&[
            &["• Myélome", "• Défaut sécrétion :", "• Uropathie obstructive"],
            &["• Cystinose", "– – Sjögren, Lupus", "• Hyporéninisme et"],
            &["• Acétazolamide", "– – Certaines", "hypoaldostéronisme (diabète)"],
            &["• Ifosfamide", "hypercalciuries", "• IEC/ARA2, AINS"],
            &["• Ténofovir", "– – Drépanocytose", "• Spironolactone, Amiloride"],
            &["", "– – Formes héréditaires", "• Insuffisance surrénale"],
            &["", "", "• Héparines"],
            &["", "Déficit gradient :", "• Anticalcineurines"],
            &["", "•", ""],
            &["", "– – Amphotéricine B", "• Triméthoprime"],
            &["", "", "• Pentamidine"],
        ]);
        assert!(
            looks_like_side_by_side_bullet_columns(&grid),
            "three columns of independent bullet items are lists, not a table"
        );
        let region = gh4260_clean_three_column_region(grid.len());
        assert!(
            !is_well_formed_borderless_table(&grid, &region, &[0, 120, 240], 0),
            "the borderless gate must reject side-by-side bullet columns as a table"
        );

        let bulleted_values = grid_of(&[
            &["• Alpha", "• Beta", "100"],
            &["• Delta", "• Epsilon", "200"],
            &["• Eta", "• Theta", "300"],
            &["• Iota", "• Kappa", "400"],
        ]);
        assert!(
            !looks_like_side_by_side_bullet_columns(&bulleted_values),
            "a grid carrying numeric values stays a table"
        );
    }

    #[test]
    fn bare_citation_column_does_not_read_as_a_reference_list() {
        let region = gh1760_clean_two_column_region(4);
        let columns = vec![0u32, 200];
        let grid = grid_of(&[
            &["Method", "Ref.", "Accuracy"],
            &["ResNet", "[12]", "76.1"],
            &["ViT", "[7]", "81.8"],
            &["Swin", "[21]", "83.3"],
        ]);

        assert!(is_well_formed_borderless_table(&grid, &region, &columns, 0));
    }

    #[test]
    fn short_grid_with_column_labels_is_well_formed_gh1760() {
        let region = gh1760_clean_two_column_region(3);
        let columns = vec![0u32, 200];
        let grid = vec![
            vec!["Name".to_string(), "Role".to_string()],
            vec!["Alice".to_string(), "Engineer".to_string()],
            vec!["Bob".to_string(), "Designer".to_string()],
        ];

        assert!(
            is_well_formed_borderless_table(&grid, &region, &columns, 0),
            "a row of short column labels is the other positive evidence a short text table \
             can offer, and must keep such a table admissible with no rules drawn"
        );
    }

    #[test]
    fn page_rules_do_not_admit_a_short_prose_grid_gh1760() {
        // The page-scoped rule count is signal 1 of #1399, but a rule drawn for a real
        // table elsewhere on the page says nothing about a three-row band of shredded
        // prose. Measured on `embedded_images_tables.pdf`, whose ruled numeric table
        // let exactly such a band through. ~keep
        let region = gh1760_clean_two_column_region(3);
        let columns = vec![0u32, 200];
        let grid = vec![
            vec![
                "surface in 0.5 M H 2 SO4 follow Langmuir".to_string(),
                "show the SEM/EDX".to_string(),
            ],
            vec![
                "surface morphology analysis of stainless steel. Figs. 7 and 8 are".to_string(),
                "the SEM/EDX images of the stainless".to_string(),
            ],
            vec![
                "steel specimens".to_string(),
                "without and with inhibitor after weight loss".to_string(),
            ],
        ];

        assert!(
            !is_well_formed_borderless_table(&grid, &region, &columns, 6),
            "six drawn rules elsewhere on the page must not stand in for evidence that this \
             three-row region is a table"
        );
    }

    /// Word-geometry fixture for a scanned government schedule table (GH#1797): a header row
    /// plus six data rows, one numeric column per fiscal amount, and a row label ("ENDING FUND
    /// BALANCE") that OCR splits into two word-groups separated by a gap well above
    /// `CELL_MERGE_GAP_HEIGHT_RATIO * median height` -- exactly the shape the issue describes:
    /// "ENDING" and "FUND BALANCE" land far enough apart that `group_words_into_cell_tokens`
    /// mints a genuinely separate column for the second word-group, empty in every other data
    /// row. Built directly with `HocrWord`/geometry and run through the real
    /// `cluster_words_into_table_regions` / `reconstruct_table` / `post_process_table` pipeline,
    /// matching the Tesseract route's own call shape (`post_process_table(table, false, false)`),
    /// following the #1570 fixture's convention.
    #[cfg(feature = "ocr")]
    fn schedule_table_with_split_label_words() -> Vec<HocrWord> {
        fn hocr_word(text: &str, left: u32, top: u32, width: u32, height: u32) -> HocrWord {
            HocrWord {
                text: text.to_string(),
                left,
                top,
                width,
                height,
                confidence: 95.0,
            }
        }

        vec![
            // Header row.
            hocr_word("DESCRIPTION", 100, 40, 110, 24),
            hocr_word("PRIOR", 600, 40, 70, 24),
            hocr_word("CURRENT", 750, 40, 90, 24),
            hocr_word("NEXT", 900, 40, 60, 24),
            // "Revenues"
            hocr_word("Revenues", 100, 100, 90, 24),
            hocr_word("$50,000", 600, 100, 70, 24),
            hocr_word("$55,000", 750, 100, 70, 24),
            hocr_word("$60,000", 900, 100, 70, 24),
            // "Expenditures"
            hocr_word("Expenditures", 100, 140, 120, 24),
            hocr_word("$40,000", 600, 140, 70, 24),
            hocr_word("$45,000", 750, 140, 70, 24),
            hocr_word("$48,000", 900, 140, 70, 24),
            // "Transfers In" -- merges into one cell token (8px internal gap); not the row
            // under test, present so the fixture is not artificially all-single-word labels.
            hocr_word("Transfers", 100, 180, 90, 24),
            hocr_word("In", 198, 180, 25, 24),
            hocr_word("$5,000", 600, 180, 60, 24),
            hocr_word("$6,000", 750, 180, 60, 24),
            hocr_word("$7,000", 900, 180, 60, 24),
            // "Interest"
            hocr_word("Interest", 100, 220, 80, 24),
            hocr_word("$1,000", 600, 220, 60, 24),
            hocr_word("$1,200", 750, 220, 60, 24),
            hocr_word("$1,500", 900, 220, 60, 24),
            // "Refunds"
            hocr_word("Refunds", 100, 260, 80, 24),
            hocr_word("$2,000", 600, 260, 60, 24),
            hocr_word("$2,500", 750, 260, 60, 24),
            hocr_word("$3,000", 900, 260, 60, 24),
            // "ENDING FUND BALANCE" -- split by a 130px gap (>> 0.6 * 24 = 14.4px) into
            // "ENDING" and "FUND BALANCE" ("FUND"/"BALANCE" themselves merge, gap 8px).
            hocr_word("ENDING", 100, 300, 70, 24),
            hocr_word("FUND", 300, 300, 50, 24),
            hocr_word("BALANCE", 358, 300, 90, 24),
            hocr_word("$113,000", 600, 300, 80, 24),
            hocr_word("$123,700", 750, 300, 80, 24),
            hocr_word("$136,700", 900, 300, 80, 24),
        ]
    }

    /// GH#1797: a schedule table whose only flaw is one row's row-label being OCR-split across
    /// a wide horizontal gap must not be rejected wholesale -- the split-off word group ("FUND
    /// BALANCE") should be folded back into the label column, not treated as its own doomed
    /// near-empty column.
    #[cfg(feature = "ocr")]
    #[test]
    fn gh1797_schedule_table_with_split_ending_balance_label_is_rescued() {
        let words = schedule_table_with_split_label_words();
        let regions = crate::table_core::cluster_words_into_table_regions(&words);
        let region = regions
            .into_iter()
            .find(|region| region.len() >= crate::table_core::MIN_TABLE_CANDIDATE_WORDS)
            .expect("the schedule table must cluster into its own table-candidate region");
        assert_eq!(
            region.len(),
            31,
            "all 31 words of the header + 6 data rows must cluster together"
        );

        let table = reconstruct_table(&region, 50, 0.5);
        assert!(
            !table.is_empty(),
            "precondition: the schedule must reconstruct into a non-empty grid"
        );
        assert_eq!(
            table.len(),
            7,
            "precondition: header + 6 data rows must survive reconstruction"
        );
        assert_eq!(
            table[0].len(),
            5,
            "precondition: the ENDING/FUND BALANCE gap mints a 5th, near-empty column \
             (matches the bug report's mechanism)"
        );
        assert_eq!(
            table[6][0], "ENDING",
            "precondition: the first word-group of the split label lands in column 0"
        );
        assert_eq!(
            table[6][1], "FUND BALANCE",
            "precondition: the second word-group mints its own column, empty in every other row"
        );

        let result = post_process_table(table, false, false);
        let processed =
            result.expect("GH#1797: a schedule table must not be rejected wholesale over one OCR-split label column");

        assert_eq!(
            processed.len(),
            7,
            "header + all 6 data rows must survive post-processing"
        );
        assert_eq!(
            processed[0],
            vec!["DESCRIPTION", "PRIOR", "CURRENT", "NEXT"],
            "the split-off column must be folded away, leaving exactly 4 columns"
        );
        assert_eq!(processed[1], vec!["Revenues", "$50,000", "$55,000", "$60,000"]);
        assert_eq!(processed[2], vec!["Expenditures", "$40,000", "$45,000", "$48,000"]);
        assert_eq!(processed[3], vec!["Transfers In", "$5,000", "$6,000", "$7,000"]);
        assert_eq!(processed[4], vec!["Interest", "$1,000", "$1,200", "$1,500"]);
        assert_eq!(processed[5], vec!["Refunds", "$2,000", "$2,500", "$3,000"]);
        assert_eq!(
            processed[6],
            vec!["ENDING FUND BALANCE", "$113,000", "$123,700", "$136,700"],
            "the split label must be rejoined into one cell and every numeric column left \
             undisturbed"
        );
    }

    /// Generalization fixture for GH#1797: the same split-label mechanism, but the split
    /// row sits in the MIDDLE of the table (not the last row) and splits a different label
    /// ("TOTAL EXPENDITURES") at a different column position, checking the fold does not
    /// depend on the split column being adjacent to the last row.
    #[cfg(feature = "ocr")]
    fn schedule_table_with_middle_row_split_label_words() -> Vec<HocrWord> {
        fn hocr_word(text: &str, left: u32, top: u32, width: u32, height: u32) -> HocrWord {
            HocrWord {
                text: text.to_string(),
                left,
                top,
                width,
                height,
                confidence: 95.0,
            }
        }

        vec![
            // Header row.
            hocr_word("DESCRIPTION", 100, 40, 110, 24),
            hocr_word("PRIOR", 600, 40, 70, 24),
            hocr_word("CURRENT", 750, 40, 90, 24),
            hocr_word("NEXT", 900, 40, 60, 24),
            // "Revenues"
            hocr_word("Revenues", 100, 100, 90, 24),
            hocr_word("$70,000", 600, 100, 70, 24),
            hocr_word("$72,000", 750, 100, 70, 24),
            hocr_word("$75,000", 900, 100, 70, 24),
            // "TOTAL EXPENDITURES" -- split by a 130px gap into "TOTAL" and "EXPENDITURES",
            // the middle data row rather than the last.
            hocr_word("TOTAL", 100, 140, 60, 24),
            hocr_word("EXPENDITURES", 290, 140, 140, 24),
            hocr_word("$65,000", 600, 140, 70, 24),
            hocr_word("$66,500", 750, 140, 70, 24),
            hocr_word("$68,000", 900, 140, 70, 24),
            // "Transfers In"
            hocr_word("Transfers", 100, 180, 90, 24),
            hocr_word("In", 198, 180, 25, 24),
            hocr_word("$3,000", 600, 180, 60, 24),
            hocr_word("$3,200", 750, 180, 60, 24),
            hocr_word("$3,400", 900, 180, 60, 24),
            // "Interest"
            hocr_word("Interest", 100, 220, 80, 24),
            hocr_word("$800", 600, 220, 50, 24),
            hocr_word("$900", 750, 220, 50, 24),
            hocr_word("$950", 900, 220, 50, 24),
            // "Refunds"
            hocr_word("Refunds", 100, 260, 80, 24),
            hocr_word("$1,200", 600, 260, 60, 24),
            hocr_word("$1,300", 750, 260, 60, 24),
            hocr_word("$1,400", 900, 260, 60, 24),
        ]
    }

    /// GH#1797 generalization check: the fold must also rescue a split label sitting in a
    /// middle data row (not just the last row), splitting different text at a different
    /// x-position -- proving the fold is not tuned to the one shape of the primary fixture.
    #[cfg(feature = "ocr")]
    #[test]
    fn gh1797_schedule_table_with_middle_row_split_label_is_rescued() {
        let words = schedule_table_with_middle_row_split_label_words();
        let regions = crate::table_core::cluster_words_into_table_regions(&words);
        let region = regions
            .into_iter()
            .find(|region| region.len() >= crate::table_core::MIN_TABLE_CANDIDATE_WORDS)
            .expect("the schedule table must cluster into its own table-candidate region");
        assert_eq!(
            region.len(),
            26,
            "all 26 words of the header + 5 data rows must cluster together"
        );

        let table = reconstruct_table(&region, 50, 0.5);
        assert_eq!(
            table.len(),
            6,
            "precondition: header + 5 data rows must survive reconstruction"
        );
        assert_eq!(
            table[0].len(),
            5,
            "precondition: the TOTAL/EXPENDITURES gap mints a 5th, near-empty column"
        );
        assert_eq!(
            table[2][1], "EXPENDITURES",
            "precondition: the split-off word group lands in its own column, in the middle row"
        );

        let processed = post_process_table(table, false, false)
            .expect("GH#1797: a middle-row split label must also be rescued, not just a last-row one");

        assert_eq!(
            processed.len(),
            6,
            "header + all 5 data rows must survive post-processing"
        );
        assert_eq!(processed[0], vec!["DESCRIPTION", "PRIOR", "CURRENT", "NEXT"]);
        assert_eq!(processed[1], vec!["Revenues", "$70,000", "$72,000", "$75,000"]);
        assert_eq!(
            processed[2],
            vec!["TOTAL EXPENDITURES", "$65,000", "$66,500", "$68,000"],
            "the middle row's split label must be rejoined into one cell"
        );
        assert_eq!(processed[3], vec!["Transfers In", "$3,000", "$3,200", "$3,400"]);
        assert_eq!(processed[4], vec!["Interest", "$800", "$900", "$950"]);
        assert_eq!(processed[5], vec!["Refunds", "$1,200", "$1,300", "$1,400"]);
    }

    /// Three uniform short-word columns are the columnar-prose signature that
    /// [`is_well_formed_table_core`] rejects. One page-wide divider is not table
    /// evidence, so the ruled branch must not lift the grid out of that guard;
    /// two row rules are.
    #[test]
    fn a_single_divider_does_not_lift_uniform_columns_out_of_the_prose_guard() {
        let grid: Vec<Vec<String>> = vec![
            vec!["one".into(), "two".into(), "three".into()],
            vec!["four".into(), "five".into(), "seven".into()],
            vec!["ace".into(), "bee".into(), "seas".into()],
            vec!["red".into(), "sky".into(), "sunny".into()],
            vec!["tin".into(), "pot".into(), "jugs".into()],
        ];
        let region: Vec<HocrWord> = grid
            .iter()
            .enumerate()
            .flat_map(|(row, cells)| {
                cells.iter().enumerate().map(move |(column, text)| HocrWord {
                    text: text.clone(),
                    left: 60 + column as u32 * 140,
                    top: 200 + row as u32 * 12,
                    width: text.len() as u32 * 6,
                    height: 9,
                    confidence: 95.0,
                })
            })
            .collect();
        let columns = vec![60, 200, 340];

        assert!(
            !is_well_formed_borderless_table(&grid, &region, &columns, 1),
            "a single divider must leave the columnar-prose guard in force"
        );
        assert!(
            is_well_formed_borderless_table(&grid, &region, &columns, 2),
            "two spanning row rules are the table evidence that replaces that guard"
        );
    }

    #[test]
    fn a_sparse_identifier_column_keys_a_record_table() {
        let records = [
            ("00961–01–C–LTSS CMS .....................", "LTSS–2: Long-Term Serv-"),
            ("", "ices and Supports Com-"),
            ("00961–02–C–", "prehensive Person-Cen-"),
            ("", "tered Plan and Up-"),
            ("", "date 36 37 ."),
            ("00020–03–C–LTSS (FFS LTSS–6)", "LTSS–6: Long-Term Services"),
            ("", "Community."),
        ];
        let grid: Vec<Vec<String>> = records
            .iter()
            .map(|(key, name)| vec![(*key).to_string(), (*name).to_string()])
            .collect();

        assert_eq!(record_key_column(&grid, 2), Some(0), "CMIT ID restarts each record");

        let prose: Vec<Vec<String>> = (0..8)
            .map(|row| {
                vec![
                    format!("the summary of findings continues on line {row}"),
                    format!("and the indicators run on line {row} as well"),
                ]
            })
            .collect();
        assert_eq!(record_key_column(&prose, 2), None, "a prose column is no record key");
    }

    #[test]
    fn a_record_header_is_the_leading_label_block() {
        let grid: Vec<Vec<String>> = [
            ["Type of data", "Method of", "Mandatory"],
            ["CMIT ID", "Measure steward", "source"],
            ["", "", "Denominator: A statistically valid"],
            ["00961–01–C–LTSS", "CMS .....................", "Assessment/"],
            ["(MLTSS–2) and", "", "Case Man-"],
        ]
        .iter()
        .map(|row| row.iter().map(|cell| (*cell).to_string()).collect())
        .collect();

        assert_eq!(
            record_table_header_rows(&grid, 0),
            2,
            "the label rows above the first record"
        );
    }
}

#[cfg(test)]
mod fixed_width_fortran_tests {
    use super::*;

    fn segment(text: &str, monospace: bool) -> SegmentData {
        SegmentData {
            vertical_writing: false,
            text: text.to_string(),
            x: 100.0,
            y: 700.0,
            width: 400.0,
            height: 8.0,
            font_size: 8.0,
            is_bold: false,
            is_italic: false,
            is_monospace: monospace,
            baseline_y: 700.0,
            rotation_degrees: 0.0,
            assigned_role: None,
            inferred_space_offsets: Vec::new(),
            ocr_heading_spans: None,
            heading_text: None,
            ink_extent: None,
            text_style: None,
        }
    }

    #[test]
    fn packed_sixteen_character_fortran_fields_split_at_their_boundaries() {
        let line = "-3.759114030D+04 5.089002230D+02 1.128086896D+00 3.988660910D-03-2.150790303D-07";
        let fields = fixed_width_fortran_fields(line, true).expect("fixed fields");
        let texts: Vec<&str> = fields.iter().map(|(_, _, text)| text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "-3.759114030D+04",
                "5.089002230D+02",
                "1.128086896D+00",
                "3.988660910D-03",
                "-2.150790303D-07",
            ]
        );
        let words = split_segment_to_words_lifted(&segment(line, true), 792.0, 0.0, 0.0);
        assert_eq!(words.len(), 5);
        assert!(words.iter().all(|word| word.width == 80));
        assert_eq!(words[0].left, 100);
        assert_eq!(words[4].left, 420);
    }

    #[test]
    fn blank_fixed_field_stays_blank_and_prose_is_not_split_as_fields() {
        let line = "-2.176790819D-09 1.020805902D-12                 2.644431827D+04 1.650021856D+01";
        let fields = fixed_width_fortran_fields(line, true).expect("fixed fields");
        assert_eq!(fields.len(), 4);
        assert_eq!(fields[2].2, "2.644431827D+04");
        assert!(fixed_width_fortran_fields("ALH   Gurvich,1996a pt1 p139 pt2 p106.", true).is_none());
        assert!(fixed_width_fortran_fields(line, false).is_none());
    }
}

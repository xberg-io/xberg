//! Convert an accepted spatial grid into table rows and cells.

use super::{CellMergeInfo, GridStructure, is_quarter_turned};
use crate::layout::text_block::TextSpan;
use crate::structure::table_extractor::{Table, TableCell, TableRow, span_text_for_cell};
use crate::text::cjk_ranges::suppress_table_cell_space;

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

pub(super) fn grid_to_table(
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

pub(super) fn extract_cell_text(cell_span_indices: &[usize], spans: &[TextSpan]) -> String {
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
pub(super) fn cell_span_separator(prev: &TextSpan, current: &TextSpan) -> &'static str {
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

pub(super) fn detect_header_row(grid: &GridStructure, spans: &[TextSpan]) -> Option<usize> {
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

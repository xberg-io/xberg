use super::*;

/// Maximum vertical gap (PDF points) between one fragment's bottom edge and the
/// next fragment's top edge for the two to be considered the same physical
/// table split by `native::table`'s row-gap clustering.
pub(super) const TABLE_STITCH_Y_GAP_TOLERANCE_PTS: f64 = 4.0;
/// Maximum difference in a chain's shared left/right edge for two fragments to
/// be considered the same table (rather than two unrelated tables that happen
/// to sit close together vertically).
pub(super) const TABLE_STITCH_X_TOLERANCE_PTS: f64 = 6.0;
/// Bound on fragments merged into one stitched chain. Real continuation splits
/// rarely exceed a handful of fragments; this caps the (already page-scoped,
/// already `native::table::MAX_REGIONS_PER_PAGE`-bounded) chain walk.
pub(super) const TABLE_STITCH_MAX_CHAIN_FRAGMENTS: usize = 12;
/// Bound on additional data rows the trailing-continuation recovery pass will
/// attempt to pull from raw page segments below a stitched chain's last known
/// fragment. Keeps the scan from reading arbitrarily far down the page.
pub(super) const TABLE_STITCH_TRAILING_RECOVERY_MAX_ROWS: usize = 6;
/// Row-gap multiplier used to split recovered trailing words into per-entity
/// bands. Mirrors `native::table::cluster_words_into_vertical_regions`'s
/// `row_gap_split`; reimplemented here because that clustering helper is
/// private to the `native::table` module, which this pass cannot depend on.
pub(super) const TABLE_STITCH_TRAILING_ROW_GAP_MULTIPLIER: f32 = 1.8;
/// Most rows a fragment can hold and still be read as the wrapped lines of one logical row. A
/// longer grid is a table with rows of its own.
pub(super) const TABLE_STITCH_MAX_WRAPPED_LINES: usize = 3;

/// Stitch table fragments that `native::table`'s row-gap region clustering split
/// out of one physical table back into a single table.
///
/// `native::table::cluster_words_into_vertical_regions` splits a page's words
/// into regions at any row-gap exceeding `median_height * 1.8`. A table whose
/// header wraps onto several lines, or whose rows are visually separated by
/// generous line spacing, can land in several such regions — each one then
/// independently goes through header/data-row post-processing, which corrupts
/// a real multi-line header (see `post_process_table_inner`'s header cap) and
/// mis-promotes a lone data row to a fake header. This pass reassembles those
/// fragments after the fact: when no fragment holds more than
/// [`TABLE_STITCH_MAX_WRAPPED_LINES`] rows, each fragment's rows are read as
/// word-wrapped sub-lines of a single logical row (there is no reliable way to
/// tell, post hoc, which fragment "really" had a header split correctly), so
/// stitching column-merges every fragment's rows into exactly one row — the
/// topmost fragment in a chain becomes the header, the rest become data rows.
/// A chain with a longer fragment keeps every row. The pass then attempts to recover any trailing data rows that fell below the
/// last known fragment without ever becoming a table fragment at all (e.g.
/// because the row-gap clustering merged them into an unrelated, rejected
/// region).
///
/// Bounded to avoid quadratic blowup: fragments are grouped by page first (an
/// `O(n)` pass), and each page's fragment list is walked once after an
/// `O(m log m)` sort, with the inner chain-adjacency check bounded by
/// `TABLE_STITCH_MAX_CHAIN_FRAGMENTS`. `native::table::MAX_REGIONS_PER_PAGE`
/// already caps how many fragments a single page can contribute.
pub(super) fn stitch_fragmented_tables(
    tables: &[crate::types::Table],
    all_page_segments: &[Vec<SegmentData>],
    // Extraction appends heuristic fragments after the ruled tables. ~keep
    ruled_table_count: usize,
    complete_tables: &[bool],
) -> Vec<crate::types::Table> {
    let mut by_page: ahash::AHashMap<u32, Vec<(&crate::types::Table, bool, bool)>> = ahash::AHashMap::new();
    let mut unbboxed = Vec::new();
    for (index, table) in tables.iter().enumerate() {
        if table.bounding_box.is_some() {
            let complete = complete_tables.get(index).copied().unwrap_or(false);
            by_page
                .entry(table.page_number)
                .or_default()
                .push((table, index < ruled_table_count, complete));
        } else {
            unbboxed.push(table.clone());
        }
    }

    let mut result = unbboxed;
    let mut page_numbers: Vec<u32> = by_page.keys().copied().collect();
    page_numbers.sort_unstable();
    for page_number in page_numbers {
        if let Some(page_tables) = by_page.remove(&page_number) {
            result.extend(stitch_by_reading_frame(page_tables, all_page_segments));
        }
    }
    result
}

/// Fragments whose boxes were moved into a reading frame: the table, ruled, complete.
type OwnedFragments = Vec<(crate::types::Table, bool, bool)>;

/// Stitch one page's fragments, comparing those of turned text in that text's upright frame: page
/// `y` does not order them. Trailing-row recovery scans down the page, so it is left to upright ones.
fn stitch_by_reading_frame(
    fragments: Vec<(&crate::types::Table, bool, bool)>,
    all_page_segments: &[Vec<SegmentData>],
) -> Vec<crate::types::Table> {
    let mut upright = Vec::with_capacity(fragments.len());
    let mut turned: Vec<(f32, OwnedFragments)> = Vec::new();
    for (table, ruled, complete) in fragments {
        let Some((degrees, bbox)) = turned_fragment(table, all_page_segments) else {
            upright.push((table, ruled, complete));
            continue;
        };
        let mut framed = table.clone();
        framed.bounding_box = Some(crate::pdf::hierarchy::turn_box(&bbox, -degrees));
        match turned.iter_mut().find(|(rotation, _)| *rotation == degrees) {
            Some((_, group)) => group.push((framed, ruled, complete)),
            None => turned.push((degrees, vec![(framed, ruled, complete)])),
        }
    }

    let mut output = stitch_page_tables(upright, all_page_segments);
    for (degrees, group) in turned {
        let group = group
            .iter()
            .map(|(table, ruled, complete)| (table, *ruled, *complete))
            .collect();
        output.extend(stitch_page_tables(group, &[]).into_iter().map(|mut table| {
            table.bounding_box = table
                .bounding_box
                .map(|bbox| crate::pdf::hierarchy::turn_box(&bbox, degrees));
            table
        }));
    }
    output
}

/// The rotation of the text a fragment holds, with its page box, when that text is mostly turned
/// by quarter turns. At any other angle each turn takes the box of the rotated corners, so the
/// round trip would leave the table a larger box than it has. ~keep
fn turned_fragment(
    table: &crate::types::Table,
    all_page_segments: &[Vec<SegmentData>],
) -> Option<(f32, crate::types::BoundingBox)> {
    let bbox = table.bounding_box?;
    let segments = all_page_segments.get(table.page_number.checked_sub(1)? as usize)?;
    if segments.iter().all(SegmentData::is_unrotated) {
        return None;
    }
    let degrees = crate::pdf::hierarchy::majority_rotation(
        segments
            .iter()
            .filter(|segment| covered_fraction(segment, &bbox) >= 0.5)
            .map(|segment| segment.rotation_degrees),
    )?;
    (degrees % 90.0 == 0.0).then_some((degrees, bbox))
}

/// Assign a stable, deterministic `table_id` to every table in `tables`, in the given order.
///
/// Ids are sequential (`"table-1"`, `"table-2"`, ...) rather than derived from
/// randomness or wall-clock time, so the same input document always produces
/// the same ids. Must run over the final, post-dedup set of tables a document
/// will actually emit (see [`prepare_emitted_tables`]) — running it any
/// earlier, e.g. over native tables alone, would leave layout-detected tables
/// that survive dedup without an id.
///
/// Fragments of one physical table that [`stitch_page_tables`] merged into a
/// single [`crate::types::Table`] naturally share one id, since by this point
/// they are already one entry; distinct tables receive distinct ids because
/// they remain distinct entries. [`fragments_are_stitchable`] only merges
/// fragments on the same page, so a table split across a page boundary stays
/// one entry per page. The PDF extractor later gives those entries one id, once
/// it has the finished page flow (`extractors::pdf::reconcile`).
pub(super) fn assign_deterministic_table_ids(tables: &mut [crate::types::Table]) {
    for (index, table) in tables.iter_mut().enumerate() {
        table.table_id = Some(format!("table-{}", index + 1));
    }
}

/// Stitch one page's table fragments. See [`stitch_fragmented_tables`].
pub(super) fn stitch_page_tables(
    mut fragments: Vec<(&crate::types::Table, bool, bool)>,
    all_page_segments: &[Vec<SegmentData>],
) -> Vec<crate::types::Table> {
    fragments.sort_by(|a, b| {
        let a_top = a.0.bounding_box.map_or(f64::MIN, |bbox| bbox.y1);
        let b_top = b.0.bounding_box.map_or(f64::MIN, |bbox| bbox.y1);
        b_top.total_cmp(&a_top)
    });

    let completed_bboxes: Vec<crate::types::BoundingBox> = fragments
        .iter()
        .filter(|(_, _, complete)| *complete)
        .filter_map(|(table, _, _)| table.bounding_box)
        .collect();
    let mut output = Vec::with_capacity(fragments.len());
    let mut index = 0;
    while index < fragments.len() {
        let mut chain_end = index + 1;
        while chain_end < fragments.len()
            && chain_end - index < TABLE_STITCH_MAX_CHAIN_FRAGMENTS
            && fragments_are_stitchable(&fragments[chain_end - 1], &fragments[chain_end])
        {
            chain_end += 1;
        }

        if chain_end - index >= 2 {
            let chain: Vec<&crate::types::Table> =
                fragments[index..chain_end].iter().map(|(table, _, _)| *table).collect();
            output.push(merge_table_chain(&chain, all_page_segments, &completed_bboxes));
        } else {
            output.push(fragments[index].0.clone());
        }
        index = chain_end;
    }
    output
}

/// Whether `next` is the vertically-adjacent continuation of `prev` within one
/// stitch chain: same page, same column count, near-zero row gap, and matching
/// left/right edges.
pub(super) fn fragments_are_stitchable(
    (prev, prev_ruled, prev_complete): &(&crate::types::Table, bool, bool),
    (next, next_ruled, next_complete): &(&crate::types::Table, bool, bool),
) -> bool {
    if prev.page_number != next.page_number {
        return false;
    }
    // A completed rejoined table already holds its logical rows; stitching
    // would collapse it back into a single row. ~keep
    if *prev_complete || *next_complete {
        return false;
    }
    let (Some(a), Some(b)) = (prev.bounding_box, next.bounding_box) else {
        return false;
    };

    // Touching ruled regions have a shared boundary. Wrapping them collapses their physical rows. ~keep
    if *prev_ruled && *next_ruled && a.y0.total_cmp(&b.y1).is_eq() {
        return false;
    }

    let prev_cols = prev.cells.first().map_or(0, Vec::len);
    let next_cols = next.cells.first().map_or(0, Vec::len);
    if prev_cols == 0 || prev_cols != next_cols {
        return false;
    }

    (a.y0 - b.y1).abs() <= TABLE_STITCH_Y_GAP_TOLERANCE_PTS
        && (a.x0 - b.x0).abs() <= TABLE_STITCH_X_TOLERANCE_PTS
        && (a.x1 - b.x1).abs() <= TABLE_STITCH_X_TOLERANCE_PTS
}

/// Merge a chain of >= 2 stitchable fragments into one table.
///
/// Short fragments collapse into one row apiece; see
/// [`stitch_fragmented_tables`] for why a whole-fragment column merge is used
/// instead of trying to re-derive a header/data split. When any fragment is
/// longer, the fragments' rows are concatenated as they are.
pub(super) fn merge_table_chain(
    chain: &[&crate::types::Table],
    all_page_segments: &[Vec<SegmentData>],
    completed_bboxes: &[crate::types::BoundingBox],
) -> crate::types::Table {
    let column_count = chain
        .iter()
        .filter_map(|table| table.cells.first())
        .map(Vec::len)
        .max()
        .unwrap_or(0);

    let page_number = chain[0].page_number;
    let mut bbox = chain
        .iter()
        .find_map(|table| table.bounding_box)
        .unwrap_or(crate::types::BoundingBox {
            x0: 0.0,
            y0: 0.0,
            x1: 0.0,
            y1: 0.0,
        });
    for table in chain.iter() {
        if let Some(b) = table.bounding_box {
            bbox.x0 = bbox.x0.min(b.x0);
            bbox.x1 = bbox.x1.max(b.x1);
            bbox.y0 = bbox.y0.min(b.y0);
            bbox.y1 = bbox.y1.max(b.y1);
        }
    }

    let collapse = chain
        .iter()
        .all(|table| table.cells.len() <= TABLE_STITCH_MAX_WRAPPED_LINES);
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut cell_styles = Vec::new();
    let mut cell_annotations = Vec::new();
    for table in chain {
        let first_row = rows.len() as u32;
        if collapse {
            rows.push(crate::pdf::table_reconstruct::merge_rows_columnwise(
                &table.cells,
                column_count,
            ));
        } else {
            rows.extend(table.cells.iter().cloned());
        }
        for style in &table.cell_styles {
            let mut style = style.clone();
            style.row = first_row + if collapse { 0 } else { style.row };
            cell_styles.push(style);
        }
        for annotation in &table.cell_annotations {
            let mut moved = annotation.clone();
            if collapse && !move_into_merged_cell(&mut moved, &table.cells) {
                continue;
            }
            moved.row = first_row + if collapse { 0 } else { annotation.row };
            cell_annotations.push(moved);
        }
    }
    cell_annotations.sort_by_key(|annotation| (annotation.row, annotation.col));
    let line_count: usize = chain.iter().map(|table| table.cells.len()).sum();
    let row_pitch = (bbox.y1 - bbox.y0) as f32 / line_count.max(1) as f32;

    if let Some(page_segments) = all_page_segments.get((page_number.saturating_sub(1)) as usize) {
        recover_trailing_continuation_rows(
            &mut rows,
            &mut bbox,
            column_count,
            row_pitch,
            page_segments,
            completed_bboxes,
        );
    }

    let columns = if chain[0].has_header_row() {
        rows.first().cloned()
    } else {
        chain.iter().find_map(|table| table.columns.clone())
    };
    crate::types::Table {
        cells: rows,
        page_number,
        bounding_box: Some(bbox),
        columns,
        has_header: chain[0].has_header,
        cell_styles,
        cell_annotations,
        ..Default::default()
    }
}

/// Re-base the byte range of an annotation from its own cell to the column-wise merge of its
/// fragment. `false` when the annotated cell or range is not part of the merged text.
fn move_into_merged_cell(annotation: &mut crate::types::TableCellAnnotation, cells: &[Vec<String>]) -> bool {
    let (row, col) = (annotation.row as usize, annotation.col as usize);
    let Some(cell) = cells.get(row).and_then(|cells| cells.get(col)) else {
        return false;
    };
    let offset: usize = cells[..row]
        .iter()
        .filter_map(|cells| cells.get(col))
        .map(|earlier| earlier.trim())
        .filter(|earlier| !earlier.is_empty())
        .map(|earlier| earlier.len() + 1)
        .sum();
    let leading = cell.len() - cell.trim_start().len();
    let length = cell.trim().len();
    let range = &mut annotation.annotation;
    let start = (range.start as usize).saturating_sub(leading).min(length);
    let end = (range.end as usize).saturating_sub(leading).min(length);
    range.start = (offset + start) as u32;
    range.end = (offset + end) as u32;
    start < end
}

/// Recover trailing data rows that never became their own table fragment.
///
/// `native::table`'s region clustering sometimes merges the last entities of a
/// fragmented table into a region with unrelated following content (or drops
/// them entirely when the merged region fails `post_process_table`
/// validation), so those rows leak into the document as plain paragraph text
/// instead of table data. This scans the raw page segments strictly below the
/// stitched chain's known bottom edge, within its column span, and — bounded
/// by [`TABLE_STITCH_TRAILING_RECOVERY_MAX_ROWS`] iterations — pulls one
/// row-gap-bounded entity band at a time. A band is only accepted if it starts within a row gap
/// of the rows above it (measured with the larger of the band's text height and `row_pitch`) and
/// reconstructing it independently yields the same column count as the
/// stitched table; any mismatch (e.g. the band actually contains an unrelated
/// heading below the table) stops recovery immediately rather than skipping
/// past it, since skipping risks pulling in arbitrary downstream content.
pub(super) fn recover_trailing_continuation_rows(
    rows: &mut Vec<Vec<String>>,
    bbox: &mut crate::types::BoundingBox,
    column_count: usize,
    row_pitch: f32,
    page_segments: &[SegmentData],
    completed_bboxes: &[crate::types::BoundingBox],
) {
    if column_count == 0 || page_segments.is_empty() {
        return;
    }

    let page_height = page_segments
        .iter()
        .map(|s| s.y + s.height)
        .fold(0.0_f32, f32::max)
        .max(792.0);
    let x_lo = (bbox.x0 - TABLE_STITCH_X_TOLERANCE_PTS) as f32;
    let x_hi = (bbox.x1 + TABLE_STITCH_X_TOLERANCE_PTS) as f32;
    let mut search_floor = bbox.y0 as f32;
    let overlay = crate::pdf::hierarchy::has_oblique_overlay(page_segments);

    for _ in 0..TABLE_STITCH_TRAILING_RECOVERY_MAX_ROWS {
        let band_words: Vec<crate::pdf::table_reconstruct::HocrWord> = page_segments
            .iter()
            .filter(|seg| {
                !seg.text.trim().is_empty()
                    && !(overlay && seg.is_oblique())
                    && seg.y + seg.height <= search_floor + TABLE_STITCH_Y_GAP_TOLERANCE_PTS as f32
                    && seg.x + seg.width >= x_lo
                    && seg.x <= x_hi
            })
            .flat_map(|seg| crate::pdf::table_reconstruct::split_segment_to_words(seg, page_height))
            .collect();
        if band_words.is_empty() {
            break;
        }

        let Some((entity_words, _)) = take_next_entity_band(&band_words) else {
            break;
        };
        if !band_follows_within_row_gap(&entity_words, page_height, search_floor, row_pitch) {
            break;
        }
        // A completed rejoined table below already owns its content. If the
        // band spans its top edge, keep only the rows above that edge and
        // recover them as a separate row; rows inside or below the table are
        // not resumed here. This keeps a recovered row from mixing words from
        // both sides of the table. ~keep
        let completed_top = completed_table_top_in_band(&entity_words, page_height, x_lo, x_hi, completed_bboxes);
        let entity_words: Vec<_> = match completed_top {
            Some(top) => entity_words
                .into_iter()
                .filter(|word| word_pdf_bottom(word, page_height) > top + TABLE_STITCH_Y_GAP_TOLERANCE_PTS as f32)
                .collect(),
            None => entity_words,
        };
        let Some(entity_bottom_image_y) = entity_words.iter().map(|word| word.bottom()).max() else {
            break;
        };

        let col_gap = super::super::regions::tables::compute_adaptive_column_gap(&entity_words, (x_hi - x_lo).max(1.0));
        let grid = crate::pdf::table_reconstruct::reconstruct_table(&entity_words, col_gap, 0.5);
        if grid.is_empty() || grid[0].len() != column_count {
            break;
        }

        if grid.iter().flatten().all(|cell| cell.trim().is_empty()) {
            break;
        }

        let entity_bottom_pdf_y = page_height - entity_bottom_image_y as f32;
        if grid.len() <= TABLE_STITCH_MAX_WRAPPED_LINES {
            rows.push(crate::pdf::table_reconstruct::merge_rows_columnwise(
                &grid,
                column_count,
            ));
        } else {
            rows.extend(grid);
        }
        bbox.y0 = bbox.y0.min(entity_bottom_pdf_y as f64);
        search_floor = entity_bottom_pdf_y;
        if completed_top.is_some() {
            break;
        }
    }
}

/// Whether the top of a band lies close enough below `floor` (PDF y) to continue the rows above.
fn band_follows_within_row_gap(
    words: &[crate::pdf::table_reconstruct::HocrWord],
    page_height: f32,
    floor: f32,
    row_pitch: f32,
) -> bool {
    let mut heights: Vec<u32> = words.iter().map(|word| word.height).collect();
    heights.sort_unstable();
    let median_height = heights.get(heights.len() / 2).copied().unwrap_or(0).max(1) as f32;
    words
        .iter()
        .map(|word| page_height - word.top as f32)
        .reduce(f32::max)
        .is_some_and(|top| floor - top <= median_height.max(row_pitch) * TABLE_STITCH_TRAILING_ROW_GAP_MULTIPLIER)
}

pub(super) fn word_pdf_bottom(word: &crate::pdf::table_reconstruct::HocrWord, page_height: f32) -> f32 {
    page_height - word.bottom() as f32
}

/// Top edge of the topmost completed table that this band crosses, if any.
///
/// PDF y grows upward, so this is the highest `y1` among the completed tables
/// whose vertical span intersects the band and whose x-span overlaps the
/// chain. Words above this edge belong to the ordinary chain; everything at or
/// below it belongs to the completed table and is not recovered. ~keep
pub(super) fn completed_table_top_in_band(
    words: &[crate::pdf::table_reconstruct::HocrWord],
    page_height: f32,
    x_lo: f32,
    x_hi: f32,
    completed_bboxes: &[crate::types::BoundingBox],
) -> Option<f32> {
    let band_top = words
        .iter()
        .map(|word| page_height - word.top as f32)
        .fold(f32::NEG_INFINITY, f32::max);
    let band_bottom = words
        .iter()
        .map(|word| word_pdf_bottom(word, page_height))
        .fold(f32::INFINITY, f32::min);
    let tolerance = TABLE_STITCH_Y_GAP_TOLERANCE_PTS;
    completed_bboxes
        .iter()
        .filter(|bounds| {
            bounds.x1 + tolerance >= x_lo as f64
                && bounds.x0 - tolerance <= x_hi as f64
                && band_bottom as f64 <= bounds.y1 + tolerance
                && band_top as f64 >= bounds.y0 - tolerance
        })
        .map(|bounds| bounds.y1 as f32)
        .reduce(f32::max)
}

/// Take the topmost row-gap-bounded contiguous band of words from `words`
/// (which may span more than one logical entity), stopping at the first gap
/// larger than `median_height * TABLE_STITCH_TRAILING_ROW_GAP_MULTIPLIER`.
///
/// Returns the band's words and the image-coordinate bottom edge (`top +
/// height`, max across the band) of the last line included.
pub(super) fn take_next_entity_band(
    words: &[crate::pdf::table_reconstruct::HocrWord],
) -> Option<(Vec<crate::pdf::table_reconstruct::HocrWord>, u32)> {
    if words.is_empty() {
        return None;
    }

    let mut heights: Vec<u32> = words.iter().map(|w| w.height).collect();
    heights.sort_unstable();
    let median_height = heights[heights.len() / 2].max(1);
    let row_gap_split = (median_height as f32 * TABLE_STITCH_TRAILING_ROW_GAP_MULTIPLIER) as u32;
    let row_tolerance = (median_height / 2).max(3);

    let mut sorted: Vec<&crate::pdf::table_reconstruct::HocrWord> = words.iter().collect();
    sorted.sort_by_key(|w| w.top);

    let mut band: Vec<crate::pdf::table_reconstruct::HocrWord> = Vec::new();
    let mut band_bottom = 0u32;
    let mut last_row_yc: Option<u32> = None;
    let mut idx = 0;
    while idx < sorted.len() {
        let row_yc = sorted[idx].mid_y();
        let mut end = idx + 1;
        while end < sorted.len() {
            let yc = sorted[end].mid_y();
            if yc.abs_diff(row_yc) <= row_tolerance {
                end += 1;
            } else {
                break;
            }
        }

        if let Some(prev_yc) = last_row_yc
            && row_yc > prev_yc
            && row_yc - prev_yc > row_gap_split
            && !band.is_empty()
        {
            break;
        }

        for word in &sorted[idx..end] {
            band_bottom = band_bottom.max(word.bottom());
            band.push((*word).clone());
        }
        last_row_yc = Some(row_yc);
        idx = end;
    }

    if band.is_empty() {
        None
    } else {
        Some((band, band_bottom))
    }
}

/// Select the exact tables that final assembly will emit.
///
/// Suppression must consume this same set so a duplicate or empty table cannot
/// remove source text without contributing a corresponding table element.
#[cfg(test)]
pub(super) fn prepare_emitted_tables(
    native_tables: &[crate::types::Table],
    layout_tables: Vec<crate::types::Table>,
    overlap_preference: crate::core::config::layout::TableOverlapPreference,
    page_segments: &[Vec<SegmentData>],
) -> Vec<crate::types::Table> {
    emit_tables(native_tables.to_vec(), layout_tables, overlap_preference, page_segments)
}

/// [`prepare_emitted_tables`] over native tables the caller no longer needs, which are moved rather than copied.
pub(super) fn emit_tables(
    native_tables: Vec<crate::types::Table>,
    layout_tables: Vec<crate::types::Table>,
    overlap_preference: crate::core::config::layout::TableOverlapPreference,
    page_segments: &[Vec<SegmentData>],
) -> Vec<crate::types::Table> {
    let native_count = native_tables
        .iter()
        .filter(|table| !crate::table_to_markdown(table).trim().is_empty())
        .count();
    let mut emitted_tables: Vec<crate::types::Table> = native_tables.into_iter().chain(layout_tables).collect();
    emitted_tables.retain(|table| !crate::table_to_markdown(table).trim().is_empty());
    for table in &mut emitted_tables {
        table.bounding_box = table
            .bounding_box
            .filter(|&bounds| crate::pdf::native::table::finite_table_bounds(bounds));
    }
    let protected =
        deduplicate_overlapping_tables(&mut emitted_tables, native_count, overlap_preference, page_segments);
    normalize_sparse_currency_affix_columns(&mut emitted_tables);
    normalize_wrapped_financial_rows(&mut emitted_tables);
    deduplicate_identical_tables(&mut emitted_tables, &protected);
    assign_deterministic_table_ids(&mut emitted_tables);
    emitted_tables
}

pub(super) const MAX_CURRENCY_AFFIX_CELLS: usize = 3;
pub(super) const MAX_CURRENCY_AFFIX_OCCUPANCY: f64 = 0.1;
pub(super) const MIN_FINANCIAL_TARGET_CELLS: usize = 5;
pub(super) const MIN_FINANCIAL_TARGET_RATIO: f64 = 0.9;
pub(super) const MIN_WRAPPED_FINANCIAL_VALUE_ROWS: usize = 8;
pub(super) const FINANCIAL_COLUMN_HEADERS: &[&str] = &[
    "shares",
    "par",
    "principal",
    "quantity",
    "value",
    "market value",
    "cost",
];
pub(super) const ISO_CURRENCY_CODES: &[&str] = &[
    "AUD", "BRL", "CAD", "CHF", "CNY", "DKK", "EUR", "GBP", "HKD", "INR", "JPY", "KRW", "MXN", "NOK", "NZD", "SEK",
    "SGD", "USD", "ZAR",
];

pub(super) fn normalize_sparse_currency_affix_columns(tables: &mut [crate::types::Table]) {
    for table in tables {
        normalize_sparse_currency_affix_columns_in_table(table);
    }
}

pub(super) fn normalize_wrapped_financial_rows(tables: &mut [crate::types::Table]) {
    for table in tables {
        if !is_wrapped_financial_table(&table.cells) {
            continue;
        }
        fold_wrapped_financial_rows(&mut table.cells);
        table.columns = table.cells.first().cloned();
    }
}

pub(super) fn is_wrapped_financial_table(rows: &[Vec<String>]) -> bool {
    let Some(header) = rows.first() else {
        return false;
    };
    if header.len() < 3
        || rows.len() <= 1
        || !header.iter().skip(1).all(|cell| is_financial_column_header(cell))
        || rows.iter().any(|row| row.len() != header.len())
    {
        return false;
    }

    let body = &rows[1..];
    let value_rows = body.iter().filter(|row| is_value_bearing_financial_row(row)).count();
    let descriptor_rows = body
        .iter()
        .filter(|row| is_descriptor_only_financial_row(row) && !is_financial_section_label(row))
        .count();
    value_rows >= MIN_WRAPPED_FINANCIAL_VALUE_ROWS
        && descriptor_rows > value_rows
        && body
            .iter()
            .all(|row| is_descriptor_only_financial_row(row) || is_value_bearing_financial_row(row))
}

pub(super) fn is_descriptor_only_financial_row(row: &[String]) -> bool {
    row.first().is_some_and(|cell| !cell.trim().is_empty()) && row.iter().skip(1).all(|cell| cell.trim().is_empty())
}

pub(super) fn is_value_bearing_financial_row(row: &[String]) -> bool {
    row.first().is_some_and(|cell| !cell.trim().is_empty()) && row.iter().skip(1).all(|cell| is_financial_value(cell))
}

pub(super) fn is_financial_section_label(row: &[String]) -> bool {
    if !is_descriptor_only_financial_row(row) {
        return false;
    }
    let text = row[0].trim().to_ascii_lowercase();
    text.contains("(continued)") || has_allocation_percentage_suffix(&text)
}

pub(super) fn has_allocation_percentage_suffix(text: &str) -> bool {
    const MAX_FOOTNOTE_MARKER_CHARS: usize = 4;

    let Some((dash_index, dash)) = text
        .char_indices()
        .rev()
        .find(|(_, character)| matches!(character, '–' | '—'))
    else {
        return false;
    };
    if text[..dash_index].trim().is_empty() {
        return false;
    }
    let suffix = text[dash_index + dash.len_utf8()..].trim();
    let Some((allocation, remainder)) = suffix.split_once('%') else {
        return false;
    };
    let Ok(allocation) = allocation.trim().parse::<f64>() else {
        return false;
    };
    if !allocation.is_finite() || !(0.0..=100.0).contains(&allocation) {
        return false;
    }

    let remainder = remainder.trim();
    if remainder.is_empty() {
        return true;
    }
    let Some(marker) = remainder.strip_prefix('(').and_then(|value| value.strip_suffix(')')) else {
        return false;
    };
    !marker.is_empty()
        && marker.chars().count() <= MAX_FOOTNOTE_MARKER_CHARS
        && marker.chars().all(char::is_alphanumeric)
}

pub(super) fn is_financial_value(cell: &str) -> bool {
    let trimmed = cell.trim();
    if is_financial_number(trimmed) {
        return true;
    }
    trimmed
        .split_once(' ')
        .is_some_and(|(marker, value)| is_currency_marker(marker) && is_financial_number(value.trim()))
}

pub(super) fn fold_wrapped_financial_rows(rows: &mut Vec<Vec<String>>) {
    let mut folded = Vec::with_capacity(rows.len());
    folded.extend(rows.first().cloned());
    let mut pending = Vec::new();
    for mut row in rows.iter().skip(1).cloned() {
        if is_financial_section_label(&row) {
            folded.append(&mut pending);
            folded.push(row);
            continue;
        }
        if is_descriptor_only_financial_row(&row) {
            pending.push(row);
            continue;
        }
        if !pending.is_empty() {
            let prefix = pending
                .drain(..)
                .filter_map(|pending_row| pending_row.into_iter().next())
                .collect::<Vec<_>>()
                .join(" ");
            row[0] = format!("{prefix} {}", row[0]);
        }
        folded.push(row);
    }
    folded.extend(pending);
    *rows = folded;
}

pub(super) fn normalize_sparse_currency_affix_columns_in_table(table: &mut crate::types::Table) {
    let Some(header) = table.cells.first() else {
        return;
    };
    if table.cells.len() <= 1 || header.len() < 2 {
        return;
    }

    let mut source_columns = (0..header.len() - 1)
        .filter(|&source| {
            header[source].trim().is_empty()
                && header
                    .get(source + 1)
                    .is_some_and(|target| is_financial_column_header(target))
                && is_sparse_currency_affix_column(&table.cells[1..], source, source + 1)
        })
        .collect::<Vec<_>>();
    source_columns.sort_unstable_by(|left, right| right.cmp(left));
    let normalized = !source_columns.is_empty();

    for source in source_columns {
        merge_currency_affix_column(&mut table.cells, source);
    }
    if normalized {
        table.columns = table.cells.first().cloned();
    }
}

pub(super) fn is_financial_column_header(header: &str) -> bool {
    let normalized = header.trim().to_ascii_lowercase();
    FINANCIAL_COLUMN_HEADERS
        .iter()
        .any(|candidate| normalized == *candidate || normalized.starts_with(&format!("{candidate} ")))
}

pub(super) fn is_sparse_currency_affix_column(rows: &[Vec<String>], source: usize, target: usize) -> bool {
    let source_cells = rows
        .iter()
        .filter_map(|row| row.get(source))
        .map(|cell| cell.trim())
        .filter(|cell| !cell.is_empty())
        .collect::<Vec<_>>();
    let occupied_limit =
        MAX_CURRENCY_AFFIX_CELLS.min(((rows.len() as f64) * MAX_CURRENCY_AFFIX_OCCUPANCY).ceil() as usize);
    if source_cells.is_empty()
        || source_cells.len() > occupied_limit
        || !source_cells.iter().all(|cell| is_currency_marker(cell))
        || rows.iter().any(|row| {
            row.get(source).is_some_and(|cell| !cell.trim().is_empty())
                && row.get(target).is_none_or(|cell| cell.trim().is_empty())
        })
    {
        return false;
    }

    let target_cells = rows
        .iter()
        .filter_map(|row| row.get(target))
        .map(|cell| cell.trim())
        .filter(|cell| !cell.is_empty())
        .collect::<Vec<_>>();
    target_cells.len() >= MIN_FINANCIAL_TARGET_CELLS
        && target_cells.iter().filter(|cell| is_financial_number(cell)).count() as f64 / target_cells.len() as f64
            >= MIN_FINANCIAL_TARGET_RATIO
}

pub(super) fn is_currency_marker(cell: &str) -> bool {
    const CURRENCY_SYMBOLS: &[&str] = &["$", "€", "£", "¥", "₹", "₩", "₽", "₺", "₪", "₫", "₦", "₱", "฿"];
    CURRENCY_SYMBOLS.contains(&cell) || ISO_CURRENCY_CODES.contains(&cell.to_ascii_uppercase().as_str())
}

pub(super) fn is_financial_number(cell: &str) -> bool {
    let mut has_digit = false;
    cell.chars().all(|character| {
        if character.is_ascii_digit() {
            has_digit = true;
            true
        } else {
            character.is_ascii_whitespace() || matches!(character, ',' | '.' | '-' | '+' | '(' | ')' | '%')
        }
    }) && has_digit
}

pub(super) fn merge_currency_affix_column(rows: &mut [Vec<String>], source: usize) {
    for row in rows {
        if row.len() <= source {
            continue;
        }
        if let Some(marker) = row.get(source).map(|cell| cell.trim()).filter(|cell| !cell.is_empty())
            && let Some(value) = row
                .get(source + 1)
                .map(|cell| cell.trim())
                .filter(|cell| !cell.is_empty())
        {
            row[source + 1] = format!("{marker} {value}");
        }
        row.remove(source);
    }
}

/// Collapse same-page identical Markdown for coincident or unpositioned copies.
/// The overlap pass already decided whether other positioned copies carry independent text.
pub(super) fn deduplicate_identical_tables(tables: &mut Vec<crate::types::Table>, protected: &[bool]) {
    use crate::pdf::native::table::finite_table_bounds;

    if tables.len() < 2 {
        return;
    }

    let mut seen: ahash::AHashMap<_, Vec<_>> = ahash::AHashMap::new();
    let mut keep = vec![false; tables.len()];
    // Process positioned tables first so an unpositioned copy cannot hide independent grids. ~keep
    let positioned = tables.iter().enumerate().filter_map(|(index, table)| {
        let bounds = table.bounding_box.filter(|&bounds| finite_table_bounds(bounds))?;
        Some((index, table, bounds))
    });
    for (index, table, bounds) in positioned {
        let retained = seen
            .entry((table.page_number, crate::table_to_markdown(table)))
            .or_default();
        let is_protected = protected.get(index).copied().unwrap_or(false);
        let duplicate = retained.iter().any(|(other, other_protected)| {
            if is_protected && *other_protected {
                protected_layout_boxes_duplicate(&bounds, other)
            } else {
                boxes_near_coincident(&bounds, other)
            }
        });
        if !duplicate {
            retained.push((bounds, is_protected));
            keep[index] = true;
        }
    }
    for (index, table) in tables.iter().enumerate() {
        if let std::collections::hash_map::Entry::Vacant(entry) =
            seen.entry((table.page_number, crate::table_to_markdown(table)))
        {
            entry.insert(Vec::new());
            keep[index] = true;
        }
    }

    let mut index = 0;
    tables.retain(|_| {
        let keep_this = keep[index];
        index += 1;
        keep_this
    });
}

/// A table's footprint on a page together with the text its grid actually carries.
///
/// The two are recorded side by side because suppression needs both: geometry alone
/// cannot tell whether the grid REPRESENTS a run it happens to cover. See
/// [`filter_segments_by_table_bboxes`]. ~keep
#[derive(Clone)]
pub(super) struct TableCoverage {
    pub(super) bbox: crate::types::BoundingBox,
    /// One entry per table row: that row's cells' glyphs, concatenated.
    pub(super) rows: Vec<String>,
    /// One entry per table row: every whitespace-separated word of that row's cells, normalized.
    /// Lets a long segment still match a row that holds its words in another order or among
    /// extra words, where the run test fails.
    pub(super) row_words: Vec<ahash::AHashSet<String>>,
    /// One entry per table row: each cell's normalized words. A long segment that matches only
    /// part of a cell is not that cell's copy, even when its words also occur in that row. ~keep
    pub(super) row_cell_words: Vec<Vec<ahash::AHashSet<String>>>,
    /// One entry per table row: each cell's words in order, so a line spanning several cells is
    /// still that row's copy. ~keep
    pub(super) row_cell_tokens: Vec<Vec<Vec<String>>>,
    /// Every whitespace-separated word of every cell, normalized.
    pub(super) words: ahash::AHashSet<String>,
    /// How many times the cells print each normalized word, so the copies a page prints can be set
    /// against the cells that hold the word.
    pub(super) word_counts: ahash::AHashMap<String, usize>,
    /// Each cell's alphanumeric runs, kept apart per cell, so a piece is tested against one cell
    /// and never across the seam of two.
    pub(super) cell_runs: Vec<Vec<TextRun>>,
    /// One entry per table row: the range of `cell_runs` that holds that row's cells.
    pub(super) row_cells: Vec<std::ops::Range<usize>>,
    /// For each normalized word, the rows whose cells hold it, so a segment's words meet in one row
    /// by walking the shortest list instead of every row.
    pub(super) word_rows: ahash::AHashMap<String, Vec<u32>>,
    /// [`Self::word_rows`] by each word's glyphs alone, for a formula: its TeX does not spell the
    /// marks a cell prints.
    pub(super) glyph_rows: ahash::AHashMap<String, Vec<u32>>,
    /// For each run, every place a cell has it: the cell in `cell_runs` and the position in it, so a
    /// piece is tested only where its first run occurs instead of in every cell.
    pub(super) run_index: ahash::AHashMap<String, Vec<(u32, u32)>>,
    /// Each cell's ASCII glyph runs at its row and column, for a formula stacked over several
    /// rows: [`TableCoverage::holds_more_than`].
    pub(super) grid: Vec<Vec<Vec<String>>>,
}

/// Normalized length, in characters, at which [`TableCoverage::carries_with`] stops matching a segment against the
/// whole table and matches it against one row. A shorter run (an item number, a price) is only
/// ever carried by whole cell words: its digits also occur, by accident, across the seam of two
/// neighbouring numeric cells (#2171). A longer one is only ever carried by one row: every word of
/// a sentence can occur somewhere in a table that does not hold the sentence (IRS Form 8829,
/// lines 43 and 44). ~keep
pub(super) const MIN_CROSS_CELL_RUN_GLYPHS: usize = 8;

/// What a printed run is to a table: words that a row holds, with how many words of the run's line that
/// row holds; a piece of a longer word; or neither.
enum Print {
    Words(usize),
    Piece,
    Unplaced,
}

type RowCells<'a> = (&'a [Vec<ahash::AHashSet<String>>], &'a [Vec<Vec<String>>]);

impl TableCoverage {
    pub(super) fn from_rows<'a>(bbox: crate::types::BoundingBox, rows: impl IntoIterator<Item = Vec<&'a str>>) -> Self {
        let mut row_texts = Vec::new();
        let mut row_words = Vec::new();
        let mut row_cell_words = Vec::new();
        let mut row_cell_tokens = Vec::new();
        let mut words = ahash::AHashSet::new();
        let mut word_counts: ahash::AHashMap<String, usize> = ahash::AHashMap::new();
        let mut cell_runs = Vec::new();
        let mut row_cells = Vec::new();
        let mut grid = Vec::new();
        for row in rows {
            grid.push(row.iter().map(|cell| ascii_runs(&alphanumeric_runs(cell))).collect());
            let first_cell = cell_runs.len();
            cell_runs.extend(
                row.iter()
                    .map(|cell| alphanumeric_runs(cell))
                    .filter(|runs| !runs.is_empty()),
            );
            row_cells.push(first_cell..cell_runs.len());
            row_texts.push(
                row.iter()
                    .map(|cell| normalize_for_table_coverage(cell))
                    .collect::<String>(),
            );
            for word in cell_words(&row) {
                *word_counts.entry(word).or_default() += 1;
            }
            let this_row_words: ahash::AHashSet<String> = cell_words(&row).collect();
            words.extend(this_row_words.iter().cloned());
            row_words.push(this_row_words);
            row_cell_words.push(
                row.iter()
                    .map(|cell| {
                        cell.split_whitespace()
                            .map(table_coverage_word)
                            .filter(|word| !word.is_empty())
                            .collect()
                    })
                    .collect(),
            );
            row_cell_tokens.push(
                row.iter()
                    .map(|cell| {
                        cell.split_whitespace()
                            .map(table_coverage_word)
                            .filter(|word| !word.is_empty())
                            .collect()
                    })
                    .collect(),
            );
        }
        let mut word_rows: ahash::AHashMap<String, Vec<u32>> = ahash::AHashMap::new();
        let mut glyph_rows: ahash::AHashMap<String, Vec<u32>> = ahash::AHashMap::new();
        for (row, row_words) in row_words.iter().enumerate() {
            for word in row_words {
                word_rows.entry(word.clone()).or_default().push(row as u32);
                let rows = glyph_rows.entry(normalize_for_table_coverage(word)).or_default();
                if rows.last() != Some(&(row as u32)) {
                    rows.push(row as u32);
                }
            }
        }
        let mut run_index: ahash::AHashMap<String, Vec<(u32, u32)>> = ahash::AHashMap::new();
        for (cell, runs) in cell_runs.iter().enumerate() {
            for (position, run) in runs.iter().enumerate() {
                run_index
                    .entry(run.run.clone())
                    .or_default()
                    .push((cell as u32, position as u32));
            }
        }
        Self {
            bbox,
            rows: row_texts,
            row_words,
            row_cell_words,
            row_cell_tokens,
            words,
            word_counts,
            cell_runs,
            row_cells,
            word_rows,
            glyph_rows,
            run_index,
            grid,
        }
    }

    /// Record the printed script ranges of `cells` as cell words: a sub/superscript is its own
    /// page segment on the preserved layer, and a segment is carried only when the grid holds its
    /// text. Without this, a cell's `IT` or `2` script survives as stray prose below the table.
    pub(super) fn add_cell_script_words(&mut self, table: &crate::types::Table) {
        for record in &table.cell_annotations {
            let Some(cell) = table
                .cells
                .get(record.row as usize)
                .and_then(|row| row.get(record.col as usize))
            else {
                continue;
            };
            let Some(text) = cell.get(record.annotation.start as usize..record.annotation.end as usize) else {
                continue;
            };
            let row_index = record.row as usize;
            for word in text.split_whitespace() {
                let word = table_coverage_word(word);
                if word.is_empty() {
                    continue;
                }
                self.words.insert(word.clone());
                *self.word_counts.entry(word.clone()).or_default() += 1;
                if let Some(row_words) = self.row_words.get_mut(row_index) {
                    row_words.insert(word.clone());
                }
                if let Some(cell) = self
                    .row_cell_words
                    .get_mut(row_index)
                    .and_then(|cells| cells.get_mut(record.col as usize))
                {
                    cell.insert(word.clone());
                }
                if let Some(tokens) = self
                    .row_cell_tokens
                    .get_mut(row_index)
                    .and_then(|cells| cells.get_mut(record.col as usize))
                {
                    tokens.push(word.clone());
                }
                let rows = self.word_rows.entry(word.clone()).or_default();
                if rows.last() != Some(&record.row) {
                    rows.push(record.row);
                }
                let glyphs = normalize_for_table_coverage(&word);
                let glyph_rows = self.glyph_rows.entry(glyphs).or_default();
                if glyph_rows.last() != Some(&record.row) {
                    glyph_rows.push(record.row);
                }
            }
        }
    }

    /// Whether the smallest block of cells that holds every glyph run of a formula also holds
    /// runs the formula lacks: the formula rebuilt from part of what the grid prints. Gutenberg
    /// 38769 p. 458's Ex. 34 integral lost its integral sign (`Z`) and 33283 p. 265's lines their
    /// `1` numerators; a fraction the grid holds whole (36670 p. 177's `(x+2)/y = 1/2`) is
    /// complete and is not this grid's copy to drop. `None` when no block holds the formula.
    pub(super) fn holds_more_than(&self, formula: &[String]) -> Option<bool> {
        let mut wanted: ahash::AHashMap<&str, usize> = ahash::AHashMap::new();
        for run in formula {
            *wanted.entry(run.as_str()).or_default() += 1;
        }
        // A grid that does not hold enough copies of a run anywhere cannot hold them in one
        // rectangle, so it needs no scan.
        let mut totals: ahash::AHashMap<&str, usize> = ahash::AHashMap::new();
        for run in self.grid.iter().flatten().flatten() {
            *totals.entry(run.as_str()).or_default() += 1;
        }
        if wanted
            .iter()
            .any(|(run, count)| totals.get(run).copied().unwrap_or(0) < *count)
        {
            return None;
        }
        let columns = self.grid.iter().map(Vec::len).max().unwrap_or(0);
        let mut best: Option<(usize, bool)> = None;
        for top in 0..self.grid.len() {
            for left in 0..columns {
                for right in left..columns {
                    let mut held: ahash::AHashMap<&str, usize> = ahash::AHashMap::new();
                    let mut bottom = None;
                    for (row_offset, row) in self.grid[top..].iter().enumerate() {
                        let area = (row_offset + 1) * (right - left + 1);
                        if best.is_some_and(|(best_area, _)| area > best_area) {
                            break;
                        }
                        for cell in row.iter().take(right + 1).skip(left) {
                            for run in cell {
                                *held.entry(run.as_str()).or_default() += 1;
                            }
                        }
                        if wanted
                            .iter()
                            .all(|(run, count)| held.get(run).is_some_and(|held| held >= count))
                        {
                            bottom = Some(top + row_offset);
                            break;
                        }
                    }
                    let Some(bottom) = bottom else {
                        continue;
                    };
                    // A cell the formula does not use is not evidence of a copy. A cell with no
                    // run of the formula still belongs when it is bracketed by cells that have
                    // one: a tall operator the formula lost sits in its own row of the same
                    // column, and a wide one in its own column of the same row.
                    let owned = |row: usize, col: usize| {
                        self.grid
                            .get(row)
                            .and_then(|cells| cells.get(col))
                            .is_some_and(|cell| cell.iter().any(|run| wanted.contains_key(run.as_str())))
                    };
                    let contributes = |row: usize, col: usize| {
                        if owned(row, col) {
                            return true;
                        }
                        let vertically_bracketed = (top..row).any(|above| owned(above, col))
                            && ((row + 1)..=bottom).any(|below| owned(below, col));
                        let horizontally_bracketed = (left..col).any(|before| owned(row, before))
                            && ((col + 1)..=right).any(|after| owned(row, after));
                        vertically_bracketed || horizontally_bracketed
                    };
                    let total = (top..=bottom)
                        .flat_map(|row| (left..=right).map(move |col| (row, col)))
                        .filter(|&(row, col)| contributes(row, col))
                        .map(|(row, col)| self.grid.get(row).and_then(|cells| cells.get(col)).map_or(0, Vec::len))
                        .sum::<usize>();
                    let area = (bottom - top + 1) * (right - left + 1);
                    let more = total > formula.len();
                    match best {
                        // An equal-area block without extra runs is the cell's own
                        // formula; keep it over a block that holds more than it prints.
                        Some((best_area, best_more))
                            if area < best_area || (area == best_area && best_more && !more) =>
                        {
                            best = Some((area, more));
                        }
                        None => best = Some((area, more)),
                        Some(_) => {}
                    }
                }
            }
        }
        best.map(|(_, more)| more)
    }

    /// Whether the grid represents `text`. A run shorter than [`MIN_CROSS_CELL_RUN_GLYPHS`] is
    /// carried when every word is a whole cell word anywhere in the table or one cell holds it; a
    /// longer one when one row holds it, either as a run inside that row's cells or as every word a whole cell word of
    /// that row. A run is not matched against the whole table's concatenated glyphs, which lets
    /// digits straddling unrelated cells stand in for it.
    ///
    /// `row_holds` says whether one row holds the normalized text as a substring, so a caller that
    /// has read the rows once can answer it without reading them again.
    pub(super) fn carries_with(&self, text: &str, row_holds: impl FnOnce(&str) -> bool) -> bool {
        self.carries_words(
            text,
            table_coverage_word,
            &self.word_rows,
            row_holds,
            Some((&self.row_cell_words, &self.row_cell_tokens)),
        )
    }

    /// [`Self::carries_with`] for the words a formula's TeX spells.
    pub(super) fn carries_spelled_formula(&self, spelled: &str) -> bool {
        self.carries_words(
            spelled,
            normalize_for_table_coverage,
            &self.glyph_rows,
            |normalized| self.rows.iter().any(|row| row.contains(normalized)),
            None,
        )
    }

    /// `word_rows` lists, in order, the rows that hold each word as `as_word` writes it.
    fn carries_words(
        &self,
        text: &str,
        as_word: fn(&str) -> String,
        word_rows: &ahash::AHashMap<String, Vec<u32>>,
        row_holds: impl FnOnce(&str) -> bool,
        row_cells: Option<RowCells<'_>>,
    ) -> bool {
        let normalized = normalize_for_table_coverage(text);
        if normalized.is_empty() {
            return true;
        }
        let text_words: Vec<String> = text
            .split_whitespace()
            .map(as_word)
            .filter(|word| !word.is_empty())
            .collect();
        if normalized.chars().count() < MIN_CROSS_CELL_RUN_GLYPHS {
            // A marker or a sign splits one printed cell into several segments while the grid holds
            // it whole, so a piece made of whole runs of one cell is that cell's text. ~keep
            return text_words.iter().all(|word| word_rows.contains_key(word))
                || self.cell_spells(&alphanumeric_runs(text));
        }
        row_holds(&normalized)
            || match row_cells {
                Some((cell_words, cell_tokens)) => {
                    one_row_holds_every_word_in_whole_cells(word_rows, cell_words, cell_tokens, &text_words)
                }
                None => one_row_holds_every_word(word_rows, &text_words),
            }
    }

    /// Whether one cell's runs contain `piece` as consecutive whole runs, as a cell's own runs
    /// would, read through the places the piece's first run occurs.
    pub(super) fn cell_spells(&self, piece: &[TextRun]) -> bool {
        let Some(first) = piece.first() else {
            return false;
        };
        self.run_index.get(&first.run).is_some_and(|places| {
            places.iter().any(|&(cell, position)| {
                let cell = &self.cell_runs[cell as usize][position as usize..];
                cell.len() >= piece.len() && runs_match(cell, piece)
            })
        })
    }

    /// [`Self::cell_spells`] with the spaces of each separator ignored and the separator before
    /// the first run compared too: TeX sets no space around a relation (`x2=5.`) where the cell
    /// prints one (`x2 = 5 .`), and a leading sign (`-x2`) must be the cell's.
    pub(super) fn cell_spells_spaced_apart(&self, piece: &[TextRun]) -> bool {
        let Some(first) = piece.first() else {
            return false;
        };
        // A cell prints a minus as `−` where TeX source has `-`.
        let bare = |separator: &str| {
            separator
                .chars()
                .filter(|c| !c.is_whitespace())
                .map(|c| if c == '−' { '-' } else { c })
                .collect::<String>()
        };
        self.run_index.get(&first.run).is_some_and(|places| {
            places.iter().any(|&(cell, position)| {
                let cell = &self.cell_runs[cell as usize][position as usize..];
                cell.len() >= piece.len()
                    && cell.iter().zip(piece).all(|(cell_run, piece_run)| {
                        cell_run.run == piece_run.run && bare(&cell_run.separator) == bare(&piece_run.separator)
                    })
            })
        })
    }

    /// What a run of these `words` is a print of, on a line that prints the words `printed`; `shown`
    /// counts for each row how many of those it holds.
    fn print_of(
        &self,
        words: &[String],
        printed: &ahash::AHashSet<String>,
        shown: &ahash::AHashMap<u32, usize>,
    ) -> Print {
        let holding = words
            .iter()
            .filter_map(|word| self.word_rows.get(word))
            .min_by_key(|rows| rows.len());
        let agreement = holding
            .into_iter()
            .flatten()
            .filter(|&&row| words.iter().all(|word| self.row_words[row as usize].contains(word)))
            .filter_map(|row| shown.get(row).copied())
            .max();
        // Whether a row prints the word only inside a longer one, which the line does not print whole. A
        // number is a piece of a word with letters, as the `1` of `π1`, or of a product `854×480`, and
        // never of another number.
        let is_piece_in = |word: &String, row: usize| {
            let is_number = word.contains(char::is_numeric);
            self.row_words[row].iter().any(|whole| {
                whole != word
                    && whole.contains(word.as_str())
                    && (!is_number || whole.contains(|c: char| c.is_alphabetic() || c == '\u{d7}'))
                    && !printed.contains(whole)
                    && alphanumeric_runs(whole).iter().any(|part| part.run == *word)
            })
        };
        let prints_the_line = |row: usize| {
            printed
                .iter()
                .all(|word| self.row_words[row].contains(word) || is_piece_in(word, row))
        };
        let rows_with = |word: &String| {
            let places = self.run_index.get(word).into_iter().flatten();
            places.map(|&(cell, _)| self.row_cells.partition_point(|cells| cells.end <= cell as usize))
        };
        match agreement {
            None if words.is_empty() => Print::Piece,
            None if words.iter().take(1).flat_map(rows_with).any(prints_the_line) => Print::Piece,
            _ if shown.iter().any(|(&row, &count)| {
                count > agreement.unwrap_or(0) && words.iter().all(|word| is_piece_in(word, row as usize))
            }) =>
            {
                Print::Piece
            }
            Some(agreement) => Print::Words(agreement),
            None => Print::Unplaced,
        }
    }

    /// The words of one row's cells that a long run prints one after the other with other spaces, as a line of
    /// figures set without any. Each number is a whole one with its sign; a word without digits may be parted at
    /// either end, where the page hyphenates it. A script stands after the other words of its cell. ~keep
    fn cells_joined(&self, words: &[String], glyphs: &str) -> Option<Vec<String>> {
        const MAX_SCRIPT_GLYPHS: usize = 2;
        let is_one_number = |word: &String| word.char_indices().all(|(index, c)| index == 0 || c != '-');
        if glyphs.chars().count() < MIN_CROSS_CELL_RUN_GLYPHS || words.len() == 1 && is_one_number(&words[0]) {
            return None;
        }
        let key = |word: &String| -> String {
            let word = word.replace(['\u{2212}', '\u{2013}'], "-");
            word.chars()
                .filter(|c| c.is_alphanumeric() || matches!(c, '-' | '.'))
                .collect()
        };
        let printed: String = words.iter().map(key).collect();
        let first = words.first().map(key).filter(|word| !word.is_empty())?;
        let has_digit = |text: &str| text.contains(char::is_numeric);
        let rows = self.rows.iter().zip(&self.row_cell_tokens);
        rows.filter(|(row, _)| row.contains(glyphs)).find_map(|(_, cells)| {
            let tokens: Vec<(&String, String)> = cells.iter().flatten().map(|word| (word, key(word))).collect();
            (0..tokens.len()).find_map(|start| {
                let mut rest = printed.as_str();
                let mut held = Vec::new();
                for (word, token) in &tokens[start..] {
                    let is_first = rest.len() == printed.len();
                    if let Some(after) = rest.strip_prefix(token.as_str()) {
                        rest = after;
                        held.push((*word).clone());
                    } else if is_first && !has_digit(token) && token.ends_with(first.as_str()) {
                        rest = &rest[first.len()..];
                    } else if !has_digit(rest) && token.starts_with(rest) {
                        rest = "";
                    } else if is_first || token.chars().count() > MAX_SCRIPT_GLYPHS {
                        return None;
                    }
                    if rest.is_empty() {
                        return Some(held);
                    }
                }
                None
            })
        })
    }

    /// How many copies of `word` the cells print; of glyphs that are no word, the rows that hold them. A
    /// number counts only where a cell prints it whole.
    fn copies_of(&self, word: &str) -> usize {
        match self.word_counts.get(word) {
            Some(count) => *count,
            None if word.contains(char::is_numeric) => 0,
            None => self.rows.iter().filter(|row| row.contains(word)).count(),
        }
    }
}

/// Whether one row holds every word, read through the shortest list of rows that hold one.
fn one_row_holds_every_word(word_rows: &ahash::AHashMap<String, Vec<u32>>, words: &[String]) -> bool {
    let Some(lists) = words
        .iter()
        .map(|word| word_rows.get(word))
        .collect::<Option<Vec<&Vec<u32>>>>()
    else {
        return false;
    };
    lists.iter().min_by_key(|rows| rows.len()).is_some_and(|shortest| {
        shortest
            .iter()
            .any(|row| lists.iter().all(|rows| rows.binary_search(row).is_ok()))
    })
}

/// Whether one row holds every word, and every cell it takes a word from is taken whole.
///
/// A line such as `TOTAL GooDS` is not a copy of a row whose cell reads `TOTAL NON GOODS` merely
/// because both words occur in that cell; a row's omitted cell (`27` beside the instruction of a
/// form line) is still allowed. ~keep
fn one_row_holds_every_word_in_whole_cells(
    word_rows: &ahash::AHashMap<String, Vec<u32>>,
    row_cell_words: &[Vec<ahash::AHashSet<String>>],
    row_cell_tokens: &[Vec<Vec<String>>],
    words: &[String],
) -> bool {
    let Some(lists) = words
        .iter()
        .map(|word| word_rows.get(word))
        .collect::<Option<Vec<&Vec<u32>>>>()
    else {
        return false;
    };
    let wanted: ahash::AHashSet<&str> = words.iter().map(String::as_str).collect();
    lists.iter().min_by_key(|rows| rows.len()).is_some_and(|shortest| {
        shortest.iter().any(|row| {
            lists.iter().all(|rows| rows.binary_search(row).is_ok())
                && row_cell_words.get(*row as usize).is_some_and(|cells| {
                    cells.iter().all(|cell| {
                        let matched = cell.iter().filter(|word| wanted.contains(word.as_str())).count();
                        matched == 0 || matched == cell.len()
                    }) || row_cell_tokens.get(*row as usize).is_some_and(|tokens| {
                        tokens.iter().any(|cell| cell_matches_line_exactly(cell, words))
                            || line_spans_cells(words, tokens)
                    })
                })
        })
    })
}

/// Whether `cell` holds exactly the words of `line`, as often as it does.
pub(super) fn cell_matches_line_exactly(cell: &[String], line: &[String]) -> bool {
    if cell.len() != line.len() {
        return false;
    }
    let mut used = vec![false; cell.len()];
    line.iter().all(|word| {
        let Some(index) = cell.iter().enumerate().position(|(at, own)| !used[at] && own == word) else {
            return false;
        };
        used[index] = true;
        true
    })
}

/// Whether `line` runs in order through contiguous word slices of at least two cells of one row.
/// A cell may carry extra words around its slice; a line wholly inside one cell that does not
/// match it, or one that skips words inside a cell, is not carried.
pub(super) fn line_spans_cells(line: &[String], cells: &[Vec<String>]) -> bool {
    if line.is_empty() {
        return false;
    }
    let mut states = vec![(0usize, false, 0usize)];
    for cell in cells {
        let mut next = states.clone();
        for &(position, previous_partial, consumed) in &states {
            if position == line.len() || cell.is_empty() {
                continue;
            }
            let remaining = line.len() - position;
            for start in 0..cell.len() {
                let leading = start > 0;
                if leading && consumed > 0 && !previous_partial {
                    continue;
                }
                for length in 1..=remaining.min(cell.len() - start) {
                    if cell[start..start + length] != line[position..position + length] {
                        break;
                    }
                    let trailing = start + length < cell.len();
                    let whole = !leading && !trailing;
                    next.push((position + length, !whole, consumed + 1));
                }
            }
        }
        states = next;
    }
    states
        .iter()
        .any(|&(position, _, consumed)| position == line.len() && consumed >= 2)
}

/// A maximal run of letters or of digits with the separator that precedes it.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct TextRun {
    /// Non-alphanumeric text between the previous run and this one, whitespace collapsed to one
    /// space; empty where letters meet digits directly. Meaningless on a text's first run.
    pub(super) separator: String,
    pub(super) run: String,
}

/// A text's maximal runs of letters or of digits, lowercased, with their separators: the places
/// a marker or a sign can split a printed cell without cutting through a word or a number.
pub(super) fn alphanumeric_runs(text: &str) -> Vec<TextRun> {
    let mut runs: Vec<TextRun> = Vec::new();
    let mut separator = String::new();
    let mut previous_is_digit = None;
    for character in text.chars() {
        if !character.is_alphanumeric() {
            if !(character.is_whitespace() && separator.ends_with(' ')) {
                separator.push(if character.is_whitespace() { ' ' } else { character });
            }
            previous_is_digit = None;
            continue;
        }
        let is_digit = character.is_numeric();
        // A decimal point or a thousands mark joins the digits around it into one number. ~keep
        let continues_number = is_digit
            && matches!(separator.as_str(), "." | ",")
            && runs.last().is_some_and(|last| last.run.ends_with(char::is_numeric));
        match runs.last_mut() {
            Some(last) if continues_number => {
                last.run.push_str(&separator);
                last.run.push(character);
            }
            Some(last) if previous_is_digit == Some(is_digit) => last.run.extend(character.to_lowercase()),
            _ => runs.push(TextRun {
                separator: std::mem::take(&mut separator),
                run: character.to_lowercase().collect(),
            }),
        }
        separator.clear();
        previous_is_digit = Some(is_digit);
    }
    runs
}

/// Whether consecutive whole runs of one cell, joined by the same separators, are exactly
/// `piece`. A piece the cell never broke at that sign, such as `COVID-19` against `COVID 19`,
/// is not the cell's text.
#[cfg(test)]
pub(super) fn runs_spell(cell: &[TextRun], piece: &[TextRun]) -> bool {
    !piece.is_empty() && cell.windows(piece.len()).any(|window| runs_match(window, piece))
}

/// Whether `window` starts with `piece`'s runs, joined by the same separators.
pub(super) fn runs_match(window: &[TextRun], piece: &[TextRun]) -> bool {
    window
        .iter()
        .zip(piece)
        .enumerate()
        .all(|(index, (cell_run, piece_run))| {
            cell_run.run == piece_run.run && (index == 0 || cell_run.separator == piece_run.separator)
        })
}

/// Reduce text to lowercase alphanumerics, dropping whitespace and punctuation entirely.
///
/// Cell assembly does not preserve a printed run's boundaries: one visual line commonly spans
/// several cells, and a wrapped cell inserts separators a printed run does not have. GH#1616's
/// first fix compared whitespace-collapsed text, so any run the grid split across cells failed to
/// match and was emitted a second time as prose -- on `issue-912` that cost 81 of 263 words,
/// dropping precision from 0.984 to 0.692 while recall stayed flat, which is the signature of
/// duplication rather than loss. Concatenating glyphs makes the test indifferent to where the grid
/// chose to put its boundaries, which is the only thing it was ever wrong about. ~keep
pub(super) fn normalize_for_table_coverage(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// A whitespace-separated word as the cells and the page are compared word by word: its
/// [`normalize_for_table_coverage`] glyphs, with whatever is printed between two digits kept. A
/// cell `2:42` does not hold the number `242`: on an MTA timetable the body's `2:42` and the `St`
/// of another heading stood in for the heading `242 St`, which was then printed nowhere. So is a minus
/// before a number: `-45.00` is no copy of `45.00`. ~keep
pub(super) fn table_coverage_word(word: &str) -> String {
    let mut normalized = String::with_capacity(word.len());
    let mut between = String::new();
    let mut is_negative = false;
    for character in word.chars() {
        if !character.is_alphanumeric() {
            between.push(character);
            continue;
        }
        is_negative |=
            normalized.is_empty() && character.is_numeric() && between.contains(['-', '\u{2212}', '\u{2013}']);
        if character.is_numeric() && normalized.ends_with(char::is_numeric) {
            normalized.push_str(&between);
        }
        between.clear();
        normalized.extend(character.to_lowercase());
    }
    // A fraction is held by its numbers, whatever its sign. ~keep
    if is_negative && !normalized.contains('/') {
        normalized.insert(0, '-');
    }
    normalized
}

/// The words of `text` as [`table_coverage_word`] writes them.
fn coverage_words(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(table_coverage_word)
        .filter(|word| !word.is_empty())
        .collect()
}

pub(super) fn table_bboxes_by_page(tables: &[crate::types::Table]) -> ahash::AHashMap<usize, Vec<TableCoverage>> {
    let mut coverage_by_page: ahash::AHashMap<usize, Vec<TableCoverage>> = ahash::AHashMap::new();
    for table in tables {
        if let Some(coverage) = table_coverage(table) {
            coverage_by_page
                .entry(table.page_number.saturating_sub(1) as usize)
                .or_default()
                .push(coverage);
        }
    }
    coverage_by_page
}

pub(super) fn table_coverage(table: &crate::types::Table) -> Option<TableCoverage> {
    let bbox = table.bounding_box?;
    // `cells` is authoritative when populated, but a table can reach here
    // carrying only rendered `markdown` (layout-sourced tables, and the
    // overlap-preference merge, both produce that shape). Falling back to the
    // markdown keeps suppression working for those instead of silently
    // disabling it, which would emit their contents twice. ~keep
    Some(if table.cells.iter().any(|row| !row.is_empty()) {
        let mut coverage = TableCoverage::from_rows(
            bbox,
            table.cells.iter().map(|row| row.iter().map(String::as_str).collect()),
        );
        coverage.add_cell_script_words(table);
        coverage
    } else {
        let markdown = crate::table_to_markdown(table);
        TableCoverage::from_rows(
            bbox,
            markdown
                .lines()
                .map(|line| line.split('|').collect::<Vec<&str>>())
                .collect::<Vec<_>>(),
        )
    })
}

/// The normalized words of a row's cells. A fraction `a/b` is also its two numbers: the page
/// prints them as separate runs, and a formula rebuilt from them spells them apart.
fn cell_words<'a>(row: &'a [&'a str]) -> impl Iterator<Item = String> + 'a {
    row.iter()
        .flat_map(|cell| cell.split_whitespace())
        .map(table_coverage_word)
        .filter(|word| !word.is_empty())
        .flat_map(|word| {
            let is_number =
                |part: &str| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | ','));
            let parts = word
                .split_once('/')
                .filter(|(numerator, denominator)| is_number(numerator) && is_number(denominator))
                .map(|(numerator, denominator)| [numerator.to_string(), denominator.to_string()]);
            std::iter::once(word).chain(parts.into_iter().flatten())
        })
}

/// Filter out segments a table both COVERS and CARRIES.
///
/// Suppression exists so text a table already renders is not emitted a second time as
/// prose. Geometry alone was the whole test, and that is unsound: a reconstructed grid
/// need not span every printed column inside its own bounding box, and the runs in the
/// columns it left out were dropped from the prose flow without ever reaching a cell.
/// They were deleted from the document -- not in a cell, not in an element, nowhere.
/// Measured on GH#1616: a four-column fault-finding grid was reconstructed with two
/// columns over a bbox spanning all four, and 26 words vanished across two pages.
///
/// The text test restores the invariant that a bounding box cannot delete content the
/// grid does not represent: a covered run is dropped only when some cell actually
/// carries it. Matching is on [`normalize_for_table_coverage`]'s glyph concatenation, so
/// it is indifferent to where cell assembly put its boundaries -- a printed run split
/// across two cells, or a visual line spanning several, still matches. Requiring the
/// grid's own whitespace instead suppressed almost nothing and re-emitted whole tables
/// as prose (GH#1616 again, from the other side).
///
/// Segments with empty text are always kept. A run with no width has no area to overlap, so the table covers
/// it when its position lies inside the table's box, and it is carried like any other run. A run with no
/// width and no letter or digit is the exception: no cell spells it, so it is kept. ~keep
pub(super) fn filter_segments_by_table_bboxes(
    segments: Vec<SegmentData>,
    tables: &[TableCoverage],
) -> Vec<SegmentData> {
    if tables.is_empty() {
        return segments;
    }
    let split_numbers = carried_split_numbers(&segments, tables);
    let split_words = carried_split_words(&segments, tables);
    let split: Vec<bool> = split_numbers.iter().zip(&split_words).map(|(a, b)| *a || *b).collect();
    let carried = carried_where_printed(&segments, &split, tables);
    segments
        .into_iter()
        .enumerate()
        .filter(|(index, _)| !carried[*index])
        .map(|(_, seg)| seg)
        .collect()
}

/// Segments that print one text together, and that text.
type PrintedRun = (std::ops::Range<usize>, SegmentData);

/// The segments as the cells spell them: those that touch are one run where together they spell cell
/// words, as `Total` and its note mark `6` do a `Total6`, `2` and its power `9` a `29`, or where `split`
/// marks them. ~keep
fn printed_runs(segments: &[SegmentData], split: &[bool], tables: &[TableCoverage]) -> Vec<PrintedRun> {
    const MAX_PARTS: usize = 12;
    const TOUCH_EM: f32 = 0.15;
    const MAX_KERN_EM: f32 = 0.3;
    const SCRIPT_SIZE: f32 = 0.9;
    const SCRIPT_SHIFT_EM: f32 = 0.6;
    let touch = |left: &SegmentData, right: &SegmentData| {
        let em = left.font_size.max(right.font_size).max(1.0);
        left.is_unrotated()
            && right.is_unrotated()
            && (-MAX_KERN_EM * em..=TOUCH_EM * em).contains(&(right.x - left.x - left.width))
            && (left.baseline_y - right.baseline_y).abs() <= em * SCRIPT_SHIFT_EM
    };
    let digits_meet = |left: &SegmentData, right: &SegmentData| {
        let em = left.font_size.max(right.font_size).max(1.0);
        let mut right_chars = right.text.chars();
        let right_starts_number = match right_chars.next() {
            Some('.' | ',') => right_chars.next().is_some_and(char::is_numeric),
            Some(first) => first.is_numeric(),
            None => false,
        };
        left.font_size.min(right.font_size) >= em * SCRIPT_SIZE
            && left.text.ends_with(char::is_numeric)
            && right_starts_number
    };
    let mut runs: Vec<PrintedRun> = Vec::new();
    let mut start = 0;
    while start < segments.len() {
        let (mut end, mut text, mut has_split_number) = (start + 1, segments[start].text.clone(), false);
        runs.push((start..end, segments[start].clone()));
        while end < segments.len().min(start + MAX_PARTS) && touch(&segments[end - 1], &segments[end]) {
            has_split_number |= digits_meet(&segments[end - 1], &segments[end]);
            text.push_str(&segments[end].text);
            end += 1;
            let words = coverage_words(&text);
            // Digits that meet may be the numbers of two columns, unless letters hold them together.
            let is_safe = |word: &String| !has_split_number || word.contains(char::is_alphabetic);
            let spells_words =
                |table: &TableCoverage| words.iter().all(|word| is_safe(word) && table.words.contains(word));
            if split[start..end].iter().all(|split| *split) || !words.is_empty() && tables.iter().any(spells_words) {
                let last = &segments[end - 1];
                let width = last.x + last.width - segments[start].x;
                runs.pop();
                runs.push((
                    start..end,
                    SegmentData {
                        text: text.clone(),
                        width,
                        ..segments[start].clone()
                    },
                ));
            }
        }
        start = runs.last().map_or(end, |(range, _)| range.end);
    }
    runs
}

/// [`segment_is_carried`] for each segment, limited to as many copies of a word as the table
/// prints. A table's box and an equal value in one of its cells do not show that a run is that
/// cell's print: a date or an amount of a row the grid missed equals the one a row it holds
/// prints, and dropping both lost it from the document.
///
/// The runs take the table's copies of their words in turn, those first whose line agrees best with a
/// row that holds them, and a lone word or a turned run, which has no line to place it by, last. A
/// run that finds its words used up is kept: a value of a missed row, a column head `0` above a
/// grid whose body cells hold `0` (#3983), a turned axis tick `4` below a grid whose cells hold
/// their upright `4` (#5156). A formula, a piece of a word of the line's own row and a run drawn a second
/// time in one place, as for a bold face, take no copy and are dropped. ~keep
pub(super) fn carried_where_printed(segments: &[SegmentData], split: &[bool], tables: &[TableCoverage]) -> Vec<bool> {
    const SAME_LINE_EM: f32 = 0.3;
    let runs = printed_runs(segments, split, tables);
    let mut carried = vec![false; segments.len()];
    for table in tables {
        let mut covered: Vec<&PrintedRun> = runs
            .iter()
            .filter(|(range, run)| !carried[range.start] && covers(run, table))
            .collect();
        covered.sort_by(|(_, a), (_, b)| a.baseline_y.total_cmp(&b.baseline_y));
        let (upright, turned): (Vec<_>, Vec<_>) = covered.into_iter().partition(|(_, run)| run.is_unrotated());
        // Each run that takes a copy, with the share of its line that a row holding it prints.
        let mut takers: Vec<(usize, &PrintedRun, Vec<String>)> = Vec::new();
        for run in turned {
            if covers_and_carries(&run.1, table) {
                takers.push((0, run, coverage_words(&run.1.text)));
            }
        }
        for line in upright.chunk_by(|(_, a), (_, b)| {
            b.baseline_y - a.baseline_y <= a.font_size.max(b.font_size).max(1.0) * SAME_LINE_EM
        }) {
            let printed: ahash::AHashSet<String> = line.iter().flat_map(|(_, run)| coverage_words(&run.text)).collect();
            let mut shown: ahash::AHashMap<u32, usize> = ahash::AHashMap::new();
            for &row in printed.iter().filter_map(|word| table.word_rows.get(word)).flatten() {
                *shown.entry(row).or_default() += 1;
            }
            for &run in line {
                let (range, SegmentData { text, .. }) = run;
                if !split[range.start] && !covers_and_carries(&run.1, table) {
                    continue;
                }
                let words = coverage_words(text);
                match table.print_of(&words, &printed, &shown) {
                    _ if crate::pdf::native::math_latex::sentinels::contains_sentinel(text) => {
                        carried[range.clone()].fill(true);
                    }
                    // A single character alone on its line is a mark. ~keep
                    Print::Words(_) if line.len() == 1 && text.trim().chars().count() == 1 => {
                        carried[range.clone()].fill(true);
                    }
                    Print::Piece => carried[range.clone()].fill(true),
                    Print::Words(_) if line.len() == 1 => takers.push((0, run, words)),
                    // In thousandths: a short row printed whole goes before a longer likeness.
                    Print::Words(agreement) => takers.push((agreement * 1000 / printed.len(), run, words)),
                    Print::Unplaced => {
                        if split[range.start] || !words.iter().any(|word| word.contains(char::is_numeric)) {
                            carried[range.clone()].fill(true);
                        } else if let Some(words) = table.cells_joined(&words, &normalize_for_table_coverage(text)) {
                            takers.push((0, run, words));
                        }
                    }
                }
            }
        }
        takers.sort_by_key(|(share, (range, _), words)| (std::cmp::Reverse((*share, words.len())), range.start));
        let mut used: ahash::AHashMap<String, usize> = ahash::AHashMap::new();
        let mut drawn: ahash::AHashSet<(&str, i32, i32, i32)> = ahash::AHashSet::new();
        for (_, (range, run), words) in takers {
            let place = |x: f32, y: f32| {
                (
                    run.text.trim(),
                    run.rotation_degrees as i32,
                    x.round() as i32,
                    y.round() as i32,
                )
            };
            let beside = [-1.0, 0.0, 1.0];
            let drawn_again = beside.iter().any(|x| {
                beside
                    .iter()
                    .any(|y| drawn.contains(&place(run.x + x, run.baseline_y + y)))
            });
            if !drawn_again {
                let mut wanted: ahash::AHashMap<&String, usize> = ahash::AHashMap::new();
                for word in &words {
                    *wanted.entry(word).or_default() += 1;
                }
                let (mut gone, mut lacks_a_number) = (0, false);
                for (word, count) in wanted {
                    let left = table
                        .copies_of(word)
                        .saturating_sub(used.get(word).copied().unwrap_or(0));
                    gone += count.saturating_sub(left);
                    // A number is never one of the few words a cell may spell in another way.
                    lacks_a_number |= count > left && word.contains(char::is_numeric);
                }
                if lacks_a_number || gone * 2 >= words.len().max(1) {
                    continue;
                }
                for word in words {
                    *used.entry(word).or_default() += 1;
                }
                drawn.insert(place(run.x, run.baseline_y));
            }
            carried[range.clone()].fill(true);
        }
    }
    carried
}

/// Segments that print one word in two runs because a kerning pair split it: `Body T` +
/// `emperature`, the `Te` pair pulled `e` back under the `T`. The grid holds `Body Temperature`;
/// the long piece matches its row, but the short one ends in `T`, which is no cell word, so it
/// survived as a prose copy after the table. A pair is carried together when the two runs touch
/// on one baseline, the seam falls between letters (touching digit runs are a split number, not a
/// kerning pair), the right run is the rest of one word (a run that goes on to further words is
/// matched, or kept, as the row text it is), and a covering table carries the joined word.
///
/// The grid itself joins the pairs of [`is_kerned_pair`], so a chain of runs split at them, `T` + `o set
/// the f` + `ollowing`, is one row text whatever follows the seam. ~keep
pub(super) fn carried_split_words(segments: &[SegmentData], tables: &[TableCoverage]) -> Vec<bool> {
    const MAX_KERN_OVERLAP_EM: f32 = 0.3;
    const MAX_TOUCH_GAP_EM: f32 = 0.1;
    let mut carried = vec![false; segments.len()];
    for start in 0..segments.len().saturating_sub(1) {
        let [left, right] = [&segments[start], &segments[start + 1]];
        let font_size = left.font_size.max(right.font_size).max(1.0);
        let gap = right.x - (left.x + left.width);
        let accent_over_left = accent_drawn_back_over(left, right);
        let splits_a_word = left.text.ends_with(char::is_alphabetic)
            && right.text.starts_with(char::is_alphabetic)
            && !right.text.trim().contains(char::is_whitespace);
        if !(splits_a_word || accent_over_left.is_some())
            || !left.is_unrotated()
            || !right.is_unrotated()
            || (left.baseline_y - right.baseline_y).abs() > font_size * MAX_TOUCH_GAP_EM
            || (accent_over_left.is_none() && gap < -font_size * MAX_KERN_OVERLAP_EM)
            || gap > font_size * MAX_TOUCH_GAP_EM
        {
            continue;
        }
        let joined = SegmentData {
            text: accent_over_left.unwrap_or_else(|| format!("{}{}", left.text, right.text)),
            width: right.x + right.width - left.x,
            ..left.clone()
        };
        if segment_is_carried(&joined, tables) {
            carried[start..start + 2].fill(true);
        }
    }
    let kerned_seam = |index: usize| {
        let [left, right] = [&segments[index], &segments[index + 1]];
        left.is_unrotated() && right.is_unrotated() && is_kerned_pair(left, &left.text, right, &right.text)
    };
    let mut start = 0;
    while start < segments.len() {
        let end = (start..segments.len() - 1)
            .find(|&index| !kerned_seam(index))
            .unwrap_or(segments.len() - 1);
        if end > start {
            let joined = SegmentData {
                text: segments[start..=end].iter().map(|seg| seg.text.as_str()).collect(),
                width: segments[end].x + segments[end].width - segments[start].x,
                ..segments[start].clone()
            };
            if segment_is_carried(&joined, tables) {
                carried[start..=end].fill(true);
            }
        }
        start = end + 1;
    }
    carried
}

/// The text of `left` and `right` read as one, when `right` opens with a spacing accent drawn
/// back inside `left` and `left` ends in a letter: span extraction composes the accent into that
/// letter, so a cell holds `Fröhlich` where the body holds `Fro` and `¨hlich` (#3979). ~keep
pub(super) fn accent_drawn_back_over(left: &SegmentData, right: &SegmentData) -> Option<String> {
    let mut glyphs = right.text.chars();
    let accent = glyphs.next()?;
    let starts_inside_left = right.x >= left.x && right.x < left.x + left.width;
    if !starts_inside_left || !glyphs.next().is_some_and(char::is_alphabetic) {
        return None;
    }
    let composed = xberg_native_pdf::text::compose_onto_last_letter(&left.text, accent)?;
    Some(composed + &right.text[accent.len_utf8()..])
}

/// Segments that print one number in three font runs, `8` `.` `63%`: TeX sets a math-mode
/// decimal point in CMMI between CMR digits. The grid holds `8.63%` as one run, which neither
/// digit piece matches on its own, so without this the digits survived as prose beside the
/// table while the point alone was suppressed. A piece is carried only together with its
/// touching neighbours, as the whole number some covering table carries; a lone piece of a
/// cell number is still not that cell's text. ~keep
pub(super) fn carried_split_numbers(segments: &[SegmentData], tables: &[TableCoverage]) -> Vec<bool> {
    let mut carried = vec![false; segments.len()];
    for start in 0..segments.len().saturating_sub(2) {
        let [integer, point, fraction] = [&segments[start], &segments[start + 1], &segments[start + 2]];
        if !prints_one_split_number(integer, point, fraction) {
            continue;
        }
        let joined = SegmentData {
            text: format!("{}{}{}", integer.text.trim(), point.text.trim(), fraction.text.trim()),
            width: fraction.x + fraction.width - integer.x,
            ..integer.clone()
        };
        if segment_is_carried(&joined, tables) {
            carried[start..start + 3].fill(true);
        }
    }
    carried
}

pub(super) fn prints_one_split_number(integer: &SegmentData, point: &SegmentData, fraction: &SegmentData) -> bool {
    const TOUCH_EM: f32 = 0.1;
    let integer_text = integer.text.trim();
    let fraction_text = fraction.text.trim();
    let font_size = integer.font_size.max(fraction.font_size).max(1.0);
    let touches =
        |left: &SegmentData, right: &SegmentData| (right.x - (left.x + left.width)).abs() <= font_size * TOUCH_EM;
    matches!(point.text.trim(), "." | ",")
        && integer.is_unrotated()
        && point.is_unrotated()
        && fraction.is_unrotated()
        && integer_text.ends_with(|character: char| character.is_ascii_digit())
        && fraction_text.starts_with(|character: char| character.is_ascii_digit())
        && !integer_text.contains(char::is_whitespace)
        && !fraction_text.contains(char::is_whitespace)
        && (integer.baseline_y - fraction.baseline_y).abs() <= font_size * TOUCH_EM
        && point.y + point.height >= integer.y - font_size * TOUCH_EM
        && point.y <= integer.y + integer.height + font_size * TOUCH_EM
        && touches(integer, point)
        && touches(point, fraction)
}

/// Whether some table both covers a segment and carries its text. See [`filter_segments_by_table_bboxes`].
pub(super) fn segment_is_carried<'t>(seg: &SegmentData, tables: impl IntoIterator<Item = &'t TableCoverage>) -> bool {
    tables.into_iter().any(|table| covers_and_carries(seg, table))
}

/// The share of a segment's area inside `bb`. A run with no width has no area: its share is the share of its
/// height inside the box when its position lies between the box's left and right edges. ~keep
pub(super) fn covered_fraction(seg: &SegmentData, bb: &crate::types::BoundingBox) -> f32 {
    if seg.height <= 0.0 {
        return 0.0;
    }
    let (left, bottom, right, top) = seg.page_rect();
    let inter_bottom = bottom.max(bb.y0 as f32);
    let inter_top = top.min(bb.y1 as f32);
    // Negative when the run lies outside the box: the half-area threshold then rejects it. ~keep
    let height_share = (inter_top - inter_bottom) / (top - bottom);
    if seg.width == 0.0 && seg.is_unrotated() {
        return if (bb.x0 as f32..=bb.x1 as f32).contains(&seg.x) {
            height_share
        } else {
            0.0
        };
    }
    let inter_left = left.max(bb.x0 as f32);
    let inter_right = right.min(bb.x1 as f32);
    if seg.width <= 0.0 || inter_left >= inter_right {
        return 0.0;
    }
    (inter_right - inter_left) / (right - left) * height_share
}

/// Whether a table covers at least half of a segment and carries its text.
pub(super) fn covers_and_carries(seg: &SegmentData, table: &TableCoverage) -> bool {
    covers_and_carries_with(seg, table, |normalized| {
        table.rows.iter().any(|row| row.contains(normalized))
    })
}

/// Whether a table's box covers at least half of a segment that prints text.
pub(super) fn covers(seg: &SegmentData, table: &TableCoverage) -> bool {
    !seg.text.trim().is_empty() && covered_fraction(seg, &table.bbox) >= 0.5
}

/// [`covers_and_carries`], with `row_holds` answering [`TableCoverage::carries_with`].
pub(super) fn covers_and_carries_with(
    seg: &SegmentData,
    table: &TableCoverage,
    row_holds: impl FnOnce(&str) -> bool,
) -> bool {
    let seg_text = seg.text.trim();
    if !covers(seg, table) {
        return false;
    }
    #[cfg(test)]
    CARRY_CHECKS.with(|checks| checks.set(checks.get() + 1));
    // A formula's text is its TeX, which no cell spells: its words and function names are what the grid
    // can carry. Every one must be there, so a formula in a column the grid omitted is kept. A formula of
    // several glyph runs that one cell prints in order is that cell's text, emitted once, by the table.
    // A fraction's parts are stacked, so a grid over it puts them in rows of their own. A fraction
    // rebuilt from only part of the cells that hold it is a broken copy of what the grid prints and is
    // dropped; a whole one is kept ([`TableCoverage::holds_more_than`]).
    if crate::pdf::native::math_latex::sentinels::contains_sentinel(seg_text) {
        let spelled = tex_as_cell_text(seg_text, false);
        let runs = alphanumeric_runs(&spelled);
        let formula_runs = ascii_runs(&runs);
        let incomplete_copy = seg_text.contains("\\frac")
            && formula_runs.len() >= MIN_FORMULA_CELL_RUNS
            && table.holds_more_than(&formula_runs) == Some(true);
        let carried = table.carries_spelled_formula(&spelled);
        // Joined, a formula must match one cell's runs with their separators, from its first
        // operator to its last: its words alone drop the operators (`x2+y3` against a cell
        // `x2-y3`). A command the spelling drops (`\sqrt`) leaves content no cell prints, and a
        // formula of one glyph run (`x^{2}`) occurs inside many cells by accident.
        let joined = tex_as_cell_text(seg_text, true);
        let joined_runs = alphanumeric_runs(&joined);
        let joined_carried = joined_runs.len() >= MIN_FORMULA_CELL_RUNS
            && !drops_a_command(seg_text)
            && ends_in_sentence_punctuation_only(&joined)
            && table.cell_spells_spaced_apart(&joined_runs);
        return incomplete_copy || carried || joined_carried;
    }
    // A run with no width and no letter or digit (a marker such as `*`) has no text a cell could carry:
    // the grid cannot have printed it, so it is kept, as every run with no width was before. ~keep
    if seg.width == 0.0 && normalize_for_table_coverage(seg_text).is_empty() {
        return false;
    }
    table.carries_with(seg_text, row_holds)
}

/// The runs of ASCII letters and digits: TeX spells a Greek letter as a command, which a cell
/// prints as the letter itself, so only these compare between a formula and the cells.
pub(super) fn ascii_runs(runs: &[TextRun]) -> Vec<String> {
    runs.iter()
        .filter(|run| run.run.chars().all(|c| c.is_ascii_alphanumeric()))
        .map(|run| run.run.clone())
        .collect()
}

/// Glyph runs a formula needs before one cell holding them in order makes it that cell's text: a run
/// or two (`x`, `x^{2}`) occur inside many cells by accident.
pub(super) const MIN_FORMULA_CELL_RUNS: usize = 3;

/// Whether TeX `text` holds a command [`tex_as_cell_text`] drops (`\sqrt`, a Greek letter):
/// its spelling then leaves out what the command prints.
pub(super) fn drops_a_command(text: &str) -> bool {
    text.split('\\').skip(1).any(|rest| {
        let name: String = rest.chars().take_while(char::is_ascii_alphabetic).collect();
        !name.is_empty()
            && !TEX_FUNCTION_NAMES.contains(&name.as_str())
            && !TEX_OPERATOR_GLYPHS.iter().any(|(command, _)| *command == name)
    })
}

/// Whether `spelled` ends with its last letter or digit, or with sentence punctuation after it
/// (`x2=5.`), not with an operator a cell may not print (`x2!`).
pub(super) fn ends_in_sentence_punctuation_only(spelled: &str) -> bool {
    spelled.rsplit(char::is_alphanumeric).next().is_none_or(|tail| {
        tail.chars().all(|c| {
            c.is_whitespace()
                || matches!(c, '.' | ',' | ';')
                || crate::pdf::native::math_latex::sentinels::is_sentinel(c)
        })
    })
}

/// Operators a TeX command stands for, kept as the glyph a cell prints.
pub(super) const TEX_OPERATOR_GLYPHS: [(&str, char); 8] = [
    ("times", '×'),
    ("div", '÷'),
    ("cdot", '·'),
    ("pm", '±'),
    ("mp", '∓'),
    ("leq", '≤'),
    ("geq", '≥'),
    ("neq", '≠'),
];

/// Function names a TeX command stands for in printed text, kept when commands are stripped.
pub(super) const TEX_FUNCTION_NAMES: [&str; 11] = [
    "sin", "cos", "tan", "cot", "sec", "csc", "log", "ln", "exp", "lim", "max",
];

/// A segment holding math as the words a table cell would spell: sentinels, TeX commands (but
/// not the function names they print) and the script and group marks removed. With
/// `join_scripts` a script joins its base (`60x^{2}` spells `60x2`); otherwise, and for any other
/// group, it is a word apart.
pub(super) fn tex_as_cell_text(text: &str, join_scripts: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    // For each open group, whether it is a script's, whose braces print nothing.
    let mut groups: Vec<bool> = Vec::new();
    let mut after_script_mark = false;
    while let Some(ch) = chars.next() {
        let opens_script = std::mem::take(&mut after_script_mark);
        if ch == '{' {
            groups.push(opens_script);
            if !opens_script {
                out.push(' ');
            }
            continue;
        }
        if ch == '}' {
            if !groups.pop().unwrap_or(false) {
                out.push(' ');
            }
            continue;
        }
        if matches!(ch, '^' | '_') {
            after_script_mark = join_scripts;
            if !join_scripts {
                out.push(' ');
            }
            continue;
        }
        if crate::pdf::native::math_latex::sentinels::is_sentinel(ch) {
            out.push(' ');
        } else if ch == '\\' {
            let mut name = String::new();
            while let Some(&next) = chars.peek() {
                if !next.is_ascii_alphabetic() {
                    break;
                }
                name.push(next);
                chars.next();
            }
            if TEX_FUNCTION_NAMES.contains(&name.as_str()) {
                out.push_str(&name);
            } else if let Some(&(_, glyph)) = TEX_OPERATOR_GLYPHS.iter().find(|(command, _)| *command == name) {
                out.push(' ');
                out.push(glyph);
            }
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    out
}

#[cfg(test)]
thread_local! {
    /// How many times a table's grid was read for a segment, to bound the page split's work.
    pub(super) static CARRY_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The carrier of each page segment, as a position in `holders`. A run of neighbouring segments goes to
/// the first table that covers and carries each of them and holds a word containing each seam, so no
/// carrier splits one printed copy; any other segment goes to its first covering table. The page's
/// seams and its long segments are each searched in every table's text once, and a table's grid is
/// read for a segment only where the run or the next seam can still use it.
pub(super) fn occurrence_carriers(
    segments: &[SegmentData],
    holders: &[(&TableCoverage, &WordCounts)],
) -> Vec<Option<usize>> {
    let mut carriers = Vec::with_capacity(segments.len());
    let mut run_start = 0;
    let mut run_first: Option<usize> = None;
    let mut run: Vec<usize> = Vec::new();
    let mut joined_any = false;
    let words: Vec<Vec<String>> = segments
        .iter()
        .map(|segment| word_sequence([segment.text.as_str()]))
        .collect();
    let seam_holders = seam_holders(&words, holders);
    let row_hits = RowHits::new(segments, holders);
    let mut stamp = vec![usize::MAX; holders.len()];
    let mut value = vec![false; holders.len()];
    for (index, segment) in segments.iter().enumerate() {
        let mut covers = |holder: usize| -> bool {
            if stamp[holder] != index {
                stamp[holder] = index;
                value[holder] = covers_and_carries_with(segment, holders[holder].0, |normalized| {
                    row_hits.holds(holder, normalized, holders[holder].0)
                });
            }
            value[holder]
        };
        let joined: Vec<usize> = run
            .iter()
            .copied()
            .filter(|&holder| seam_holders[index].binary_search(&holder).is_ok() && covers(holder))
            .collect();
        if joined.is_empty() {
            let finished = if joined_any { run.first().copied() } else { run_first };
            carriers.extend(std::iter::repeat_n(finished, index - run_start));
            run_start = index;
            joined_any = false;
            // The first covering table is the carrier of a run that never joins, so only that one is
            // searched for. The tables that can join the next segment are the only others kept. ~keep
            run_first = (0..holders.len()).find(|&holder| covers(holder));
            run = match seam_holders.get(index + 1) {
                Some(next) if !next.is_empty() => next.iter().copied().filter(|&holder| covers(holder)).collect(),
                _ => Vec::new(),
            };
        } else {
            run = joined;
            joined_any = true;
        }
    }
    let finished = if joined_any { run.first().copied() } else { run_first };
    carriers.extend(std::iter::repeat_n(finished, segments.len() - run_start));
    carriers
}

/// Which of the page's long segments each table's rows hold, found by one automaton over the
/// segments' normalized texts run over every row once, so a long segment is not searched for in every
/// row of every table.
pub(super) struct RowHits {
    pub(super) ids: ahash::AHashMap<String, usize>,
    pub(super) held: Vec<ahash::AHashSet<usize>>,
    pub(super) found: bool,
}

impl RowHits {
    pub(super) fn new(segments: &[SegmentData], holders: &[(&TableCoverage, &WordCounts)]) -> Self {
        let mut ids: ahash::AHashMap<String, usize> = ahash::AHashMap::new();
        let mut patterns: Vec<String> = Vec::new();
        for segment in segments {
            let normalized = normalize_for_table_coverage(segment.text.trim());
            if normalized.chars().count() >= MIN_CROSS_CELL_RUN_GLYPHS && !ids.contains_key(&normalized) {
                ids.insert(normalized.clone(), patterns.len());
                patterns.push(normalized);
            }
        }
        // The build fails only past the automaton's size limits; then every row is searched as it
        // was before, one segment at a time. ~keep
        let Some(automaton) = (!patterns.is_empty())
            .then(|| aho_corasick::AhoCorasick::new(&patterns).ok())
            .flatten()
        else {
            return Self {
                ids: ahash::AHashMap::new(),
                held: Vec::new(),
                found: false,
            };
        };
        let held = holders
            .iter()
            .map(|(table, _)| {
                table
                    .rows
                    .iter()
                    .flat_map(|row| automaton.find_overlapping_iter(row.as_str()))
                    .map(|found| found.pattern().as_usize())
                    .collect()
            })
            .collect();
        Self { ids, held, found: true }
    }

    pub(super) fn holds(&self, holder: usize, normalized: &str, table: &TableCoverage) -> bool {
        if !self.found {
            return table.rows.iter().any(|row| row.contains(normalized));
        }
        self.ids
            .get(normalized)
            .is_some_and(|id| self.held[holder].contains(id))
    }
}

/// For each segment, the positions in `holders` of the tables that hold a word containing its seam: the
/// last word of the segment before it run into its own first word. One automaton over the page's
/// seams reads each table's words once, so the cost grows with the page and the tables, not their product.
pub(super) fn seam_holders(words: &[Vec<String>], holders: &[(&TableCoverage, &WordCounts)]) -> Vec<Vec<usize>> {
    let mut ids: ahash::AHashMap<String, usize> = ahash::AHashMap::new();
    let mut seam_of: Vec<Option<usize>> = vec![None; words.len()];
    for index in 1..words.len() {
        if let (Some(last), Some(first)) = (words[index - 1].last(), words[index].first()) {
            let next = ids.len();
            seam_of[index] = Some(*ids.entry(format!("{last}{first}")).or_insert(next));
        }
    }
    let mut patterns = vec![""; ids.len()];
    for (seam, &id) in &ids {
        patterns[id] = seam.as_str();
    }
    // The build fails only past the automaton's size limits; then no seam joins two segments and
    // each segment goes to its first covering table, the carrier it had before seams were read. ~keep
    let automaton = match aho_corasick::AhoCorasick::new(&patterns) {
        Ok(automaton) if !patterns.is_empty() => automaton,
        _ => return vec![Vec::new(); words.len()],
    };
    let held: Vec<ahash::AHashSet<usize>> = holders
        .iter()
        .map(|(_, table_words)| {
            table_words
                .keys()
                .flat_map(|word| automaton.find_overlapping_iter(word.as_str()))
                .map(|found| found.pattern().as_usize())
                .collect()
        })
        .collect();
    seam_of
        .iter()
        .map(|seam| match seam {
            Some(id) => (0..holders.len()).filter(|&holder| held[holder].contains(id)).collect(),
            None => Vec::new(),
        })
        .collect()
}

/// Apply all 5 text repair passes in a single traversal over a segment's text.
///
/// Returns `Cow::Borrowed` if nothing changed, `Cow::Owned` otherwise.
///
/// A monospace face gives every glyph the same advance, so a space in it is a real word boundary
/// and never the gap a decomposed ligature leaves; the ligature-space weld is skipped for it, or
/// `of inbound` read `ofinbound`.
pub(super) fn fused_text_repairs<'a>(
    text: &'a str,
    witnesses: &TextRepairWitnesses,
    monospace: bool,
    inferred_space_offsets: &'a [usize],
) -> Cow<'a, str> {
    let (t1, inferred_t1) = normalize_text_encoding_with_inferred_spaces(text, inferred_space_offsets);
    let t2 = if monospace {
        Cow::Borrowed(&*t1)
    } else {
        repair_ligature_spaces(&t1, &witnesses.words, &inferred_t1)
    };
    let t3 = expand_ligatures(&t2, witnesses.ocr_text);
    let t3b = collapse_spaced_hyphens(&t3);
    let t4 = normalize_unicode_text(&t3b);
    let t5 = clean_duplicate_punctuation(&t4);
    match (&t1, &t2, &t3, &t3b, &t4, &t5) {
        (
            Cow::Borrowed(_),
            Cow::Borrowed(_),
            Cow::Borrowed(_),
            Cow::Borrowed(_),
            Cow::Borrowed(_),
            Cow::Borrowed(_),
        ) => Cow::Borrowed(text),
        _ => Cow::Owned(t5.into_owned()),
    }
}

/// Deduplicate tables that overlap on the same page.
///
/// When both native detection and layout-based table extraction produce tables
/// for the same region, they can overlap. Tables at index `< native_count` are native;
/// the rest are layout (TATR/SLANeXT) tables. Complete side-by-side layout replacements
/// are selected atomically before ordinary pairwise arbitration. Outside those replacements,
/// `preference` decides mixed native/layout overlaps, while content weight decides same-origin
/// overlaps and [`TableOverlapPreference::Content`]. A mixed removal holds only while its winner
/// stays: when a later pass removes the winner, the pair is set aside and the page is resolved
/// again. Each round sets aside at least one new pair, so the rounds end.
pub(super) fn deduplicate_overlapping_tables(
    tables: &mut Vec<crate::types::Table>,
    native_count: usize,
    preference: crate::core::config::layout::TableOverlapPreference,
    page_segments: &[Vec<SegmentData>],
) -> Vec<bool> {
    use crate::core::config::layout::TableOverlapPreference;

    if tables.len() < 2 {
        return vec![false; tables.len()];
    }

    let mut to_remove = ahash::AHashSet::new();
    let mut protected_layout_children = ahash::AHashSet::new();
    let mut evidence = OverlapEvidence::new(page_segments);
    to_remove.extend(enclosing_native_duplicates(tables, native_count, &mut evidence));

    if preference != TableOverlapPreference::Native {
        // A complete split cohort is one structural alternative to its native source
        // cohort. Select it atomically for every non-Native preference: pairwise
        // content weighting could otherwise mix incompatible rows from both grids.
        let replacements = side_by_side_layout_replacements(tables, native_count, &to_remove);
        for (parents, children) in replacements {
            protected_layout_children.extend(children);
            to_remove.extend(parents);
        }
    }

    // A mixed decision removes its loser only while its winner survives. A later step can remove
    // the winner, and then the pair is set aside and the page is resolved again with both tables.
    // Each round sets aside at least one new pair, so the loop ends.
    let replaced = to_remove.clone();
    let mut set_aside = ahash::AHashSet::new();
    loop {
        let mut removed = replaced.clone();
        let mut mixed_losses = Vec::new();
        for pass in [OverlapPass::Mixed, OverlapPass::SameOrigin] {
            resolve_overlaps(
                tables,
                native_count,
                preference,
                &protected_layout_children,
                &mut evidence,
                &mut removed,
                OverlapRound {
                    pass,
                    set_aside: &set_aside,
                    mixed_losses: &mut mixed_losses,
                },
            );
        }
        let orphaned: Vec<(usize, usize)> = mixed_losses
            .into_iter()
            .filter(|&(_, winner)| removed.contains(&winner))
            .collect();
        if orphaned.is_empty() {
            to_remove = removed;
            break;
        }
        set_aside.extend(orphaned);
    }

    let affected_rows = protected_layout_children
        .iter()
        .filter(|index| !to_remove.contains(index))
        .filter_map(|&index| tables[index].bounding_box.map(|bbox| (tables[index].page_number, bbox)))
        .collect();
    let positioned = std::mem::take(tables)
        .into_iter()
        .enumerate()
        .filter(|(index, _)| !to_remove.contains(index))
        .map(|(index, table)| (table, protected_layout_children.contains(&index)))
        .collect();
    let (survivors, protected) = canonicalize_affected_table_rows(positioned, affected_rows)
        .into_iter()
        .unzip();
    *tables = survivors;
    protected
}

/// Which overlapping pairs of a page a pass decides.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum OverlapPass {
    /// A native table against a layout table.
    Mixed,
    /// Two native tables, or two layout tables.
    SameOrigin,
}

/// What one pass shares with the loop that calls it.
pub(super) struct OverlapRound<'a> {
    pub(super) pass: OverlapPass,
    /// Mixed pairs, as `(loser, winner)`, whose decision is set aside because the winner is removed.
    pub(super) set_aside: &'a ahash::AHashSet<(usize, usize)>,
    /// The mixed pairs this pass decided, as `(loser, winner)`.
    pub(super) mixed_losses: &'a mut Vec<(usize, usize)>,
}

// An identical outer box cannot stand for two disjoint grids it contains. ~keep
pub(super) fn enclosing_native_duplicates(
    tables: &[crate::types::Table],
    native_count: usize,
    evidence: &mut OverlapEvidence<'_>,
) -> Vec<usize> {
    if native_count < 3 {
        return Vec::new();
    }
    let mut groups: ahash::AHashMap<_, Vec<_>> = ahash::AHashMap::new();
    for (index, table) in tables.iter().take(native_count).enumerate() {
        if let Some(bounds) = table
            .bounding_box
            .filter(|&bounds| crate::pdf::native::table::finite_table_bounds(bounds))
        {
            groups
                .entry((table.page_number, crate::table_to_markdown(table)))
                .or_default()
                .push((index, bounds));
        }
    }

    let removed = ahash::AHashSet::new();
    groups
        .values()
        .filter(|group| group.len() >= 3)
        .flat_map(|group| {
            group.iter().filter_map(|&(index, parent)| {
                let contained = group.iter().filter_map(|&(child_index, child)| {
                    (index != child_index
                        && parent.x0 <= child.x0
                        && parent.y0 <= child.y0
                        && parent.x1 >= child.x1
                        && parent.y1 >= child.y1)
                        .then_some(child)
                });
                let (max_left, max_bottom, min_right, min_top) = contained.fold(
                    (f64::NEG_INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::INFINITY),
                    |(max_left, max_bottom, min_right, min_top), child| {
                        (
                            max_left.max(child.x0),
                            max_bottom.max(child.y0),
                            min_right.min(child.x1),
                            min_top.min(child.y1),
                        )
                    },
                );
                (min_right < max_left || min_top < max_bottom).then_some(index)
            })
        })
        .filter(|&index| !evidence.holds_unprinted_words(tables, index, &removed).unwrap_or(false))
        .collect()
}

/// The table of an overlapping pair that goes, or `None` when both stay. `native_first` is `None`
/// for a pair of one origin, and otherwise says whether the first table is the native one.
/// `shares` is the part of each table that the overlap covers.
pub(super) fn overlap_loser(
    tables: &[crate::types::Table],
    preference: crate::core::config::layout::TableOverlapPreference,
    protected_layout_children: &ahash::AHashSet<usize>,
    (i, j): (usize, usize),
    native_first: Option<bool>,
    shares: (f64, f64),
) -> Option<usize> {
    use crate::core::config::layout::TableOverlapPreference;

    match (
        protected_layout_children.contains(&i),
        protected_layout_children.contains(&j),
    ) {
        (true, false) => Some(j),
        (false, true) => Some(i),
        (true, true) => {
            let duplicate = protected_layout_shares_duplicate(shares);
            duplicate.then(|| lower_content_table(tables, i, j))
        }
        (false, false) => Some(match (preference, native_first) {
            (TableOverlapPreference::Native, Some(true)) | (TableOverlapPreference::Layout, Some(false)) => j,
            (TableOverlapPreference::Native, Some(false)) | (TableOverlapPreference::Layout, Some(true)) => i,
            _ => lower_content_table(tables, i, j),
        }),
    }
}

/// One pass over the overlapping pairs of a page. The pass over the mixed native and layout pairs
/// runs first so the same-origin pass counts words against its surviving tables. Weak overlaps
/// require identical Markdown and page-text evidence before either pass can remove a table.
/// A table that a later step removes never stands in for the words of another.
pub(super) fn resolve_overlaps(
    tables: &[crate::types::Table],
    native_count: usize,
    preference: crate::core::config::layout::TableOverlapPreference,
    protected_layout_children: &ahash::AHashSet<usize>,
    evidence: &mut OverlapEvidence<'_>,
    to_remove: &mut ahash::AHashSet<usize>,
    round: OverlapRound<'_>,
) {
    for i in 0..tables.len() {
        if to_remove.contains(&i) {
            continue;
        }
        for j in (i + 1)..tables.len() {
            if to_remove.contains(&j) {
                continue;
            }
            if tables[i].page_number != tables[j].page_number {
                continue;
            }
            if let (Some(a), Some(b)) = (&tables[i].bounding_box, &tables[j].bounding_box) {
                let inter_x = (a.x1.min(b.x1) - a.x0.max(b.x0)).max(0.0);
                let inter_y = (a.y1.min(b.y1) - a.y0.max(b.y0)).max(0.0);
                let intersection = inter_x * inter_y;
                let area_a = (a.x1 - a.x0) * (a.y1 - a.y0);
                let area_b = (b.x1 - b.x0) * (b.y1 - b.y0);
                let min_area = area_a.min(area_b);

                let overlap = intersection / min_area;
                if min_area <= 0.0 || intersection <= 0.0 || !overlap.is_finite() {
                    continue;
                }
                let weak_overlap = overlap <= 0.5;
                if weak_overlap && crate::table_to_markdown(&tables[i]) != crate::table_to_markdown(&tables[j]) {
                    continue;
                }
                let i_is_native = i < native_count;
                let j_is_native = j < native_count;
                let mixed_origin = i_is_native != j_is_native;
                let pair_pass = if mixed_origin {
                    OverlapPass::Mixed
                } else {
                    OverlapPass::SameOrigin
                };
                if pair_pass != round.pass {
                    continue;
                }
                if !weak_overlap
                    && i_is_native
                    && j_is_native
                    && !boxes_near_coincident(a, b)
                    && keeps_overlapping_native_pair(evidence, tables, (i, j), to_remove)
                {
                    continue;
                }
                let shares = (intersection / area_a, intersection / area_b);
                let native_first = mixed_origin.then_some(i_is_native);
                let loser = overlap_loser(
                    tables,
                    preference,
                    protected_layout_children,
                    (i, j),
                    native_first,
                    shares,
                );
                let Some(remove) = loser else {
                    continue;
                };
                if weak_overlap && evidence.holds_unprinted_words(tables, remove, to_remove) != Some(false) {
                    continue;
                }
                if mixed_origin {
                    let winner = if remove == i { j } else { i };
                    if round.set_aside.contains(&(remove, winner)) {
                        continue;
                    }
                    round.mixed_losses.push((remove, winner));
                }
                to_remove.insert(remove);
                if remove == i {
                    break;
                }
            }
        }
    }
}

/// Share of a table's words that the page must still lack for the table to count as new content.
pub(super) const NEW_WORD_FRACTION: f64 = 0.5;

/// Fraction of the smaller table's rows that must reappear in the larger one for the pair to
/// count as two detections of the same region, when the page gives no text to count against.
pub(super) const SHARED_ROW_FRACTION: f64 = 0.5;

/// Boxes covering this much of each other are one region read twice, whatever their rows say.
pub(super) const NEAR_COINCIDENT_OVERLAP: f64 = 0.8;

pub(super) type WordCounts = ahash::AHashMap<String, usize>;

/// Count the words of the texts the way the page and the cells are compared: ligatures expanded on
/// both sides, then each word reduced to lowercase letters and digits. ~keep
pub(super) fn count_words<'a>(texts: impl IntoIterator<Item = &'a str>) -> WordCounts {
    let mut counts = WordCounts::new();
    for word in word_sequence(texts) {
        *counts.entry(word).or_default() += 1;
    }
    counts
}

/// The most whole words that one joined word can be made of. A cell joins a few page segments
/// ("Estimated" and "Increases"), not a line. ~keep
pub(super) const MAX_JOINED_PARTS: usize = 4;

/// The words of the texts in reading order: ligatures expanded, then each word reduced to lowercase
/// letters and digits. [`count_words`] and [`count_occurrences`] count this one sequence. ~keep
pub(super) fn word_sequence<'a>(texts: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    texts
        .into_iter()
        .flat_map(|text| {
            expand_ligatures(text, false)
                .split_whitespace()
                .map(normalize_for_table_coverage)
                .filter(|word| !word.is_empty())
                .collect::<Vec<_>>()
        })
        .collect()
}

/// The occurrences a reading order holds: every word once for each copy, and every word that two to
/// [`MAX_JOINED_PARTS`] neighbouring words make when run together. A word that a cell joins or a
/// hyphen repair rebuilds is one of these. The page, the text no table carries and every table
/// are counted by this one function, each in its own reading order, so a segment seam on the page
/// and a cell seam in a table are the same kind of seam and a representation is never counted
/// twice. ~keep
pub(super) fn count_occurrences(words: &[String]) -> WordCounts {
    let mut counts = WordCounts::new();
    for start in 0..words.len() {
        *counts.entry(words[start].clone()).or_default() += 1;
        let mut joined = words[start].clone();
        for next in words.iter().skip(start + 1).take(MAX_JOINED_PARTS - 1) {
            joined.push_str(next);
            *counts.entry(joined.clone()).or_default() += 1;
        }
    }
    counts
}

pub(super) fn table_word_counts(table: &crate::types::Table) -> WordCounts {
    count_words(table.cells.iter().flatten().map(String::as_str))
}

pub(super) fn row_words(row: &[String]) -> Vec<&str> {
    let mut words: Vec<&str> = row.iter().flat_map(|cell| cell.split_whitespace()).collect();
    words.sort_unstable();
    words
}

/// Whether the smaller of two same-page native tables mostly holds rows the larger lacks.
///
/// The fallback for a page that gives no text to count words against (a scanned or recognized
/// page). A row is shared when its words fit inside one row of the other table, whatever the
/// cell split. Tables without cell text give no evidence.
pub(super) fn holds_distinct_rows(left: &crate::types::Table, right: &crate::types::Table) -> bool {
    let (small, large) = if left.cells.len() <= right.cells.len() {
        (left, right)
    } else {
        (right, left)
    };
    let large_rows: Vec<Vec<&str>> = large.cells.iter().map(|row| row_words(row)).collect();
    let small_rows: Vec<Vec<&str>> = small
        .cells
        .iter()
        .map(|row| row_words(row))
        .filter(|words| !words.is_empty())
        .collect();
    if small_rows.is_empty() || large_rows.iter().all(Vec::is_empty) {
        return false;
    }
    let shared = small_rows
        .iter()
        .filter(|words| {
            large_rows.iter().any(|candidate| {
                let mut available = candidate.clone();
                words.iter().all(|word| {
                    available
                        .iter()
                        .position(|other| other == word)
                        .map(|at| available.swap_remove(at))
                        .is_some()
                })
            })
        })
        .count();
    (shared as f64) < SHARED_ROW_FRACTION * small_rows.len() as f64
}

/// What one table holds: its words, its occurrences in cell order, and where it carries page text.
pub(super) struct TableText {
    pub(super) words: WordCounts,
    pub(super) occurrences: WordCounts,
    pub(super) coverage: Option<TableCoverage>,
}

/// What the page prints, split by who carries it, for one set of live tables: the occurrences of
/// the text that no live table carries, and the occurrences of the text that the live tables
/// carry, each carrier counted in its own stream of page segments.
pub(super) struct PageSplit {
    pub(super) live: Vec<usize>,
    pub(super) occurrences: WordCounts,
    pub(super) carried: WordCounts,
}

/// The reads for the overlap test. Each table is read once for the whole call. The page text is
/// read once for each set of live tables: the split between carriers changes only when arbitration
/// removes a table. What stays per pair is the sum over the tables other than the dropped one,
/// because that sum depends on which table is dropped.
pub(super) struct OverlapEvidence<'a> {
    pub(super) page_segments: &'a [Vec<SegmentData>],
    pub(super) tables: ahash::AHashMap<usize, TableText>,
    pub(super) splits: ahash::AHashMap<u32, PageSplit>,
}

/// Two boxes that cover nearly all of each other: one region, read twice.
pub(super) fn boxes_near_coincident(a: &crate::types::BoundingBox, b: &crate::types::BoundingBox) -> bool {
    let inter_x = (a.x1.min(b.x1) - a.x0.max(b.x0)).max(0.0);
    let inter_y = (a.y1.min(b.y1) - a.y0.max(b.y0)).max(0.0);
    let intersection = inter_x * inter_y;
    let area_a = (a.x1 - a.x0) * (a.y1 - a.y0);
    let area_b = (b.x1 - b.x0) * (b.y1 - b.y0);
    intersection / area_a >= NEAR_COINCIDENT_OVERLAP && intersection / area_b >= NEAR_COINCIDENT_OVERLAP
}

/// Group the tables into physical regions: tables whose boxes nearly coincide are one region,
/// whatever their order. Each group lists its tables in ascending order.
pub(super) fn near_coincident_groups(tables: &[crate::types::Table], members: &[usize]) -> Vec<Vec<usize>> {
    let mut group_of: Vec<usize> = (0..members.len()).collect();
    for left in 0..members.len() {
        for right in (left + 1)..members.len() {
            let (Some(a), Some(b)) = (
                &tables[members[left]].bounding_box,
                &tables[members[right]].bounding_box,
            ) else {
                continue;
            };
            if boxes_near_coincident(a, b) {
                let (keep, absorb) = (group_of[left], group_of[right]);
                group_of
                    .iter_mut()
                    .filter(|group| **group == absorb)
                    .for_each(|group| *group = keep);
            }
        }
    }
    let mut groups: Vec<Vec<usize>> = vec![Vec::new(); members.len()];
    for (position, &member) in members.iter().enumerate() {
        groups[group_of[position]].push(member);
    }
    groups.retain(|group| !group.is_empty());
    groups
}

/// Add each word's highest count over the group's members: a region read twice prints its words once.
pub(super) fn add_group_max(counts: &mut WordCounts, members: &[&WordCounts]) {
    let mut highest = WordCounts::new();
    for member in members {
        for (word, &count) in member.iter() {
            let slot = highest.entry(word.clone()).or_default();
            *slot = (*slot).max(count);
        }
    }
    for (word, count) in highest {
        *counts.entry(word).or_default() += count;
    }
}

impl<'a> OverlapEvidence<'a> {
    pub(super) fn new(page_segments: &'a [Vec<SegmentData>]) -> Self {
        Self {
            page_segments,
            tables: ahash::AHashMap::new(),
            splits: ahash::AHashMap::new(),
        }
    }

    pub(super) fn table(&mut self, tables: &[crate::types::Table], index: usize) -> &TableText {
        self.tables.entry(index).or_insert_with(|| {
            let table = &tables[index];
            let words = word_sequence(table.cells.iter().flatten().map(String::as_str));
            TableText {
                words: table_word_counts(table),
                occurrences: count_occurrences(&words),
                coverage: table_coverage(table),
            }
        })
    }

    /// The page split by carrier. Read again only when the live set changes.
    pub(super) fn page_split(&mut self, page_number: u32, live: &[usize]) -> &PageSplit {
        if self.splits.get(&page_number).is_none_or(|cached| cached.live != live) {
            let page_index = page_number.saturating_sub(1) as usize;
            let holders: Vec<(&TableCoverage, &WordCounts)> = live
                .iter()
                .filter_map(|&index| self.tables.get(&index))
                .filter_map(|table| table.coverage.as_ref().map(|coverage| (coverage, &table.words)))
                .collect();
            let segments = self.page_segments.get(page_index).map_or(&[][..], Vec::as_slice);
            // Stream 0 is the text no live table carries. Stream k is the text that the k-th live
            // table with a coverage carries, so a join never crosses from one carrier to another.
            let mut streams: Vec<Vec<&str>> = vec![Vec::new(); holders.len() + 1];
            for (segment, carrier) in segments.iter().zip(occurrence_carriers(segments, &holders)) {
                streams[carrier.map_or(0, |carrier| carrier + 1)].push(segment.text.as_str());
            }
            let mut counts = streams
                .iter()
                .map(|texts| count_occurrences(&word_sequence(texts.iter().copied())));
            let occurrences = counts.next().unwrap_or_default();
            let mut carried = WordCounts::new();
            for stream in counts {
                for (word, count) in stream {
                    *carried.entry(word).or_default() += count;
                }
            }
            let split = PageSplit {
                live: live.to_vec(),
                occurrences,
                carried,
            };
            self.splits.insert(page_number, split);
        }
        &self.splits[&page_number]
    }

    /// Whether the table that overlap arbitration would drop holds words the page would otherwise lack.
    ///
    /// Box overlap cannot tell a repeated detection from an L-shaped grid whose boxed corner lies
    /// beside another table. The page can: it prints each word a fixed number of times. A word counts
    /// as new when the page text has more copies of it than the rest of the page output prints, that
    /// is the other live tables on the page and the text no live table suppresses. The table stays
    /// when at least [`NEW_WORD_FRACTION`] of its words are new.
    ///
    /// A cell can join or repair words that the page prints apart (two segments in one cell, a
    /// hyphen repair). A stream prints a word once for each whole copy and once for each run of
    /// two to four neighbouring words that spell it. The page is split into one stream for each
    /// carrier, a live table or the text that none carries, and each table is one stream of its
    /// cells. One function counts every stream, and a join never crosses from one carrier to
    /// another, so a printed copy and a copy in the rest of the output are the same kind of
    /// occurrence. A word that the page prints in neither form is new, so a short word never
    /// matches inside a longer one. Live tables whose
    /// boxes nearly coincide are one region read twice and count once, so the order of the tables
    /// does not change the rest of the page. `None` means no evidence: the table has no cell text,
    /// the page has no text, or the page is not in the text.
    pub(super) fn holds_unprinted_words(
        &mut self,
        tables: &[crate::types::Table],
        dropped: usize,
        removed: &ahash::AHashSet<usize>,
    ) -> Option<bool> {
        let page_number = tables[dropped].page_number;
        let live: Vec<usize> = (0..tables.len())
            .filter(|&index| tables[index].page_number == page_number && !removed.contains(&index))
            .collect();
        for &index in live.iter().chain(&[dropped]) {
            self.table(tables, index);
        }
        self.page_split(page_number, &live);
        let page = &self.splits[&page_number];
        if page.occurrences.is_empty() && page.carried.is_empty() {
            return None;
        }
        let own = &self.tables[&dropped];
        let own_total: usize = own.words.values().sum();
        if own_total == 0 {
            return None;
        }
        let others: Vec<usize> = live.iter().copied().filter(|&index| index != dropped).collect();
        let mut rest = WordCounts::new();
        for group in near_coincident_groups(tables, &others) {
            add_group_max(
                &mut rest,
                &group
                    .iter()
                    .map(|index| &self.tables[index].occurrences)
                    .collect::<Vec<_>>(),
            );
        }
        let count_of = |counts: &WordCounts, word: &String| counts.get(word).copied().unwrap_or(0);
        let mut new_words = 0usize;
        for (word, &count) in &own.words {
            let carried = count_of(&page.carried, word);
            if carried + count_of(&page.occurrences, word) == 0 {
                new_words += count;
                continue;
            }
            // The text that no live table carries is in the page and in the rest of the output
            // alike, so only the carried text is set against the other tables.
            new_words += count.min(carried.saturating_sub(count_of(&rest, word)));
        }
        Some(new_words as f64 >= NEW_WORD_FRACTION * own_total as f64)
    }
}

/// Whether the pair's lower-content table holds words that the page would otherwise lack. A page
/// without text falls back to comparing the rows of the two tables.
pub(super) fn keeps_overlapping_native_pair(
    evidence: &mut OverlapEvidence<'_>,
    tables: &[crate::types::Table],
    pair: (usize, usize),
    removed: &ahash::AHashSet<usize>,
) -> bool {
    let dropped = lower_content_table(tables, pair.0, pair.1);
    evidence
        .holds_unprinted_words(tables, dropped, removed)
        .unwrap_or_else(|| holds_distinct_rows(&tables[pair.0], &tables[pair.1]))
}

/// Required containment for a layout child and, in one-to-one cohort matching,
/// reciprocal coverage of its corresponding native parent.
pub(super) const SIDE_BY_SIDE_CHILD_PARENT_OVERLAP: f64 = 0.8;
/// Crop jitter tolerance for reciprocal one-to-one cohort correspondence.
pub(super) const SIDE_BY_SIDE_CORRESPONDENCE_EPSILON: f64 = 0.005;
/// Both children must describe the same row band, rather than stacked tables.
pub(super) const SIDE_BY_SIDE_VERTICAL_OVERLAP: f64 = 0.6;
/// The children together must account for most of the parent's horizontal span.
pub(super) const SIDE_BY_SIDE_PARENT_WIDTH_COVERAGE: f64 = 0.75;
/// Every child must span most of the parent's height, rejecting shallow row fragments.
pub(super) const SIDE_BY_SIDE_PARENT_HEIGHT_COVERAGE: f64 = 0.75;
/// Disjoint children must jointly explain most of the parent's total area.
pub(super) const SIDE_BY_SIDE_PARENT_AREA_COVERAGE: f64 = 0.65;
/// Candidate detections that mutually cover nearly all of one another represent
/// the same layout table rather than distinct parts of a split table.
pub(super) const LAYOUT_CHILD_DUPLICATE_OVERLAP: f64 = 0.9;

pub(super) fn protected_layout_shares_duplicate(shares: (f64, f64)) -> bool {
    shares.0 >= LAYOUT_CHILD_DUPLICATE_OVERLAP && shares.1 >= LAYOUT_CHILD_DUPLICATE_OVERLAP
}

pub(super) fn protected_layout_boxes_duplicate(a: &crate::types::BoundingBox, b: &crate::types::BoundingBox) -> bool {
    protected_layout_shares_duplicate((bbox_overlap_fraction(a, b), bbox_overlap_fraction(b, a)))
}

pub(super) fn side_by_side_layout_replacements(
    tables: &[crate::types::Table],
    native_count: usize,
    excluded: &ahash::AHashSet<usize>,
) -> Vec<(Vec<usize>, Vec<usize>)> {
    let native_count = native_count.min(tables.len());
    let rows = native_candidate_rows(tables, native_count, excluded);
    let mut used_native = ahash::AHashSet::new();
    let mut used_layout = ahash::AHashSet::new();
    let mut replacements = Vec::new();
    for parent in rows.iter().flatten().copied() {
        let parent_bbox = tables[parent].bounding_box.as_ref().expect("candidate has bbox");
        let mut children = layout_children_for_parent(tables, native_count, tables[parent].page_number, parent_bbox);
        children.retain(|child| !used_layout.contains(child));
        if !used_native.contains(&parent) && is_side_by_side_replacement(tables, parent_bbox, &children) {
            used_native.insert(parent);
            used_layout.extend(children.iter().copied());
            replacements.push((vec![parent], children));
        }
    }
    replacements.extend(side_by_side_native_cohort_replacements(
        tables,
        native_count,
        &rows,
        &mut used_native,
        &mut used_layout,
    ));
    replacements
}

pub(super) fn side_by_side_native_cohort_replacements(
    tables: &[crate::types::Table],
    native_count: usize,
    rows: &[Vec<usize>],
    used_native: &mut ahash::AHashSet<usize>,
    used_layout: &mut ahash::AHashSet<usize>,
) -> Vec<(Vec<usize>, Vec<usize>)> {
    let mut replacements = Vec::new();
    for pair in rows.iter().flat_map(|row| row.windows(2)) {
        let parents = vec![pair[0], pair[1]];
        if parents.iter().any(|parent| used_native.contains(parent)) {
            continue;
        }
        let Some(parent_bbox) = table_union_bbox(&tables[parents[0]], &tables[parents[1]]) else {
            continue;
        };
        if !is_side_by_side_replacement(tables, &parent_bbox, &parents) {
            continue;
        }
        let mut children =
            layout_children_for_parent(tables, native_count, tables[parents[0]].page_number, &parent_bbox);
        children.retain(|child| !used_layout.contains(child));
        if children.len() != 2
            || !is_side_by_side_replacement(tables, &parent_bbox, &children)
            || !replacement_children_correspond(tables, &parents, &children)
        {
            continue;
        }
        used_native.extend(parents.iter().copied());
        used_layout.extend(children.iter().copied());
        replacements.push((parents, children));
    }
    replacements
}

pub(super) fn native_candidate_rows(
    tables: &[crate::types::Table],
    native_count: usize,
    excluded: &ahash::AHashSet<usize>,
) -> Vec<Vec<usize>> {
    let mut candidates: Vec<_> = (0..native_count)
        .filter(|&index| !excluded.contains(&index) && tables[index].bounding_box.is_some())
        .collect();
    candidates.sort_by(|&left, &right| {
        tables[left]
            .page_number
            .cmp(&tables[right].page_number)
            .then_with(|| table_top(tables, right).total_cmp(&table_top(tables, left)))
            .then_with(|| table_left(tables, left).total_cmp(&table_left(tables, right)))
    });
    let mut rows: Vec<Vec<usize>> = Vec::new();
    for candidate in candidates {
        let joins_last_row = rows.last().is_some_and(|row| {
            tables[row[0]].page_number == tables[candidate].page_number
                && vertical_overlap_fraction(
                    tables[row[0]].bounding_box.as_ref().expect("candidate has bbox"),
                    tables[candidate].bounding_box.as_ref().expect("candidate has bbox"),
                ) >= SIDE_BY_SIDE_VERTICAL_OVERLAP
        });
        if joins_last_row {
            rows.last_mut().expect("row exists").push(candidate);
        } else {
            rows.push(vec![candidate]);
        }
    }
    for row in &mut rows {
        row.sort_by(|&left, &right| table_left(tables, left).total_cmp(&table_left(tables, right)));
    }
    rows
}

pub(super) fn replacement_children_correspond(
    tables: &[crate::types::Table],
    parents: &[usize],
    children: &[usize],
) -> bool {
    parents
        .iter()
        .zip(children)
        .enumerate()
        .all(|(position, (&parent, &child))| {
            let parent_bbox = tables[parent].bounding_box.as_ref().expect("candidate has bbox");
            let child_bbox = tables[child].bounding_box.as_ref().expect("candidate has bbox");
            let paired_intersection = bbox_intersection_area(parent_bbox, child_bbox);
            let sibling_intersection = children
                .get(1 - position)
                .and_then(|&sibling| tables[sibling].bounding_box.as_ref())
                .map_or(0.0, |sibling_bbox| bbox_intersection_area(parent_bbox, sibling_bbox));
            bbox_center_x(child_bbox) >= parent_bbox.x0
                && bbox_center_x(child_bbox) <= parent_bbox.x1
                && paired_intersection > sibling_intersection
                && bbox_overlap_fraction(child_bbox, parent_bbox) + SIDE_BY_SIDE_CORRESPONDENCE_EPSILON
                    >= SIDE_BY_SIDE_CHILD_PARENT_OVERLAP
                && bbox_overlap_fraction(parent_bbox, child_bbox) + SIDE_BY_SIDE_CORRESPONDENCE_EPSILON
                    >= SIDE_BY_SIDE_CHILD_PARENT_OVERLAP
        })
}

pub(super) fn bbox_center_x(bbox: &crate::types::BoundingBox) -> f64 {
    (bbox.x0 + bbox.x1) / 2.0
}

pub(super) fn table_top(tables: &[crate::types::Table], index: usize) -> f64 {
    tables[index]
        .bounding_box
        .as_ref()
        .map_or(f64::NEG_INFINITY, |bbox| bbox.y1)
}

pub(super) fn layout_children_for_parent(
    tables: &[crate::types::Table],
    native_count: usize,
    page_number: u32,
    parent_bbox: &crate::types::BoundingBox,
) -> Vec<usize> {
    let children = (native_count..tables.len())
        .filter(|&child| {
            tables[child].page_number == page_number
                && tables[child]
                    .bounding_box
                    .as_ref()
                    .is_some_and(|bbox| bbox_overlap_fraction(bbox, parent_bbox) >= SIDE_BY_SIDE_CHILD_PARENT_OVERLAP)
        })
        .collect();
    deduplicate_layout_candidates(tables, children)
}

pub(super) fn table_union_bbox(
    left: &crate::types::Table,
    right: &crate::types::Table,
) -> Option<crate::types::BoundingBox> {
    let left = left.bounding_box.as_ref()?;
    let right = right.bounding_box.as_ref()?;
    Some(crate::types::BoundingBox {
        x0: left.x0.min(right.x0),
        y0: left.y0.min(right.y0),
        x1: left.x1.max(right.x1),
        y1: left.y1.max(right.y1),
    })
}

pub(super) fn deduplicate_layout_candidates(tables: &[crate::types::Table], mut candidates: Vec<usize>) -> Vec<usize> {
    candidates.sort_by(|&left, &right| table_left(tables, left).total_cmp(&table_left(tables, right)));
    let mut unique: Vec<usize> = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        let duplicate = unique.iter().position(|&existing| {
            let candidate_bbox = tables[candidate].bounding_box.as_ref().expect("candidate has bbox");
            let existing_bbox = tables[existing].bounding_box.as_ref().expect("candidate has bbox");
            bbox_overlap_fraction(candidate_bbox, existing_bbox) >= LAYOUT_CHILD_DUPLICATE_OVERLAP
                && bbox_overlap_fraction(existing_bbox, candidate_bbox) >= LAYOUT_CHILD_DUPLICATE_OVERLAP
        });
        if let Some(position) = duplicate {
            let existing = unique[position];
            if table_content_weight(&tables[candidate]) > table_content_weight(&tables[existing]) {
                unique[position] = candidate;
            }
        } else {
            unique.push(candidate);
        }
    }
    unique.sort_by(|&left, &right| table_left(tables, left).total_cmp(&table_left(tables, right)));
    unique
}

pub(super) fn lower_content_table(tables: &[crate::types::Table], left: usize, right: usize) -> usize {
    if table_content_weight(&tables[left]) >= table_content_weight(&tables[right]) {
        right
    } else {
        left
    }
}

pub(super) fn table_content_weight(table: &crate::types::Table) -> usize {
    table.cells.len() + crate::table_to_markdown(table).len()
}

pub(super) fn is_side_by_side_replacement(
    tables: &[crate::types::Table],
    parent: &crate::types::BoundingBox,
    children: &[usize],
) -> bool {
    let parent_width = parent.x1 - parent.x0;
    let parent_height = parent.y1 - parent.y0;
    if children.len() < 2 || parent_width <= 0.0 || parent_height <= 0.0 {
        return false;
    }
    let horizontally_disjoint = children.windows(2).all(|pair| {
        let left = tables[pair[0]].bounding_box.as_ref().expect("candidate has bbox");
        let right = tables[pair[1]].bounding_box.as_ref().expect("candidate has bbox");
        left.x1 <= right.x0 && vertical_overlap_fraction(left, right) >= SIDE_BY_SIDE_VERTICAL_OVERLAP
    });
    if !horizontally_disjoint {
        return false;
    }
    let covers_parent_height = children.iter().all(|&index| {
        let bbox = tables[index].bounding_box.as_ref().expect("candidate has bbox");
        let covered_height = (bbox.y1.min(parent.y1) - bbox.y0.max(parent.y0)).max(0.0);
        covered_height / parent_height >= SIDE_BY_SIDE_PARENT_HEIGHT_COVERAGE
    });
    if !covers_parent_height {
        return false;
    }
    let covered_width: f64 = children
        .iter()
        .map(|&index| {
            let bbox = tables[index].bounding_box.as_ref().expect("candidate has bbox");
            (bbox.x1.min(parent.x1) - bbox.x0.max(parent.x0)).max(0.0)
        })
        .sum();
    let covered_area: f64 = children
        .iter()
        .map(|&index| bbox_intersection_area(tables[index].bounding_box.as_ref().expect("candidate has bbox"), parent))
        .sum();
    covered_width / parent_width >= SIDE_BY_SIDE_PARENT_WIDTH_COVERAGE
        && covered_area / (parent_width * parent_height) >= SIDE_BY_SIDE_PARENT_AREA_COVERAGE
}

pub(super) fn bbox_overlap_fraction(child: &crate::types::BoundingBox, parent: &crate::types::BoundingBox) -> f64 {
    let child_area = (child.x1 - child.x0).max(0.0) * (child.y1 - child.y0).max(0.0);
    if child_area == 0.0 {
        return 0.0;
    }
    bbox_intersection_area(child, parent) / child_area
}

pub(super) fn bbox_intersection_area(a: &crate::types::BoundingBox, b: &crate::types::BoundingBox) -> f64 {
    let intersection_width = (a.x1.min(b.x1) - a.x0.max(b.x0)).max(0.0);
    let intersection_height = (a.y1.min(b.y1) - a.y0.max(b.y0)).max(0.0);
    intersection_width * intersection_height
}

pub(super) fn vertical_overlap_fraction(a: &crate::types::BoundingBox, b: &crate::types::BoundingBox) -> f64 {
    let overlap = (a.y1.min(b.y1) - a.y0.max(b.y0)).max(0.0);
    let min_height = (a.y1 - a.y0).min(b.y1 - b.y0);
    if min_height <= 0.0 { 0.0 } else { overlap / min_height }
}

pub(super) fn table_left(tables: &[crate::types::Table], index: usize) -> f64 {
    tables[index]
        .bounding_box
        .as_ref()
        .map_or(f64::INFINITY, |bbox| bbox.x0)
}

pub(super) fn canonicalize_affected_table_rows(
    tables: Vec<(crate::types::Table, bool)>,
    affected_rows: Vec<(u32, crate::types::BoundingBox)>,
) -> Vec<(crate::types::Table, bool)> {
    let cohorts = affected_row_cohorts(affected_rows);
    if cohorts.is_empty() {
        return tables;
    }
    let assignments: Vec<_> = tables
        .iter()
        .map(|(table, _)| table_row_cohort(table, &cohorts))
        .collect();
    let mut cohort_tables: Vec<Vec<_>> = (0..cohorts.len()).map(|_| Vec::new()).collect();
    let mut source: Vec<Option<_>> = tables.into_iter().map(Some).collect();
    for (index, cohort) in assignments.iter().enumerate() {
        if let Some(cohort) = cohort {
            cohort_tables[*cohort].push(source[index].take().expect("assigned table is present"));
        }
    }
    for cohort in &mut cohort_tables {
        cohort.sort_by(|(left, _), (right, _)| canonical_table_order(left, right));
        cohort.reverse();
    }
    for (index, cohort) in assignments.iter().enumerate() {
        if let Some(cohort) = cohort {
            source[index] = Some(
                cohort_tables[*cohort]
                    .pop()
                    .expect("cohort table count matches assigned slots"),
            );
        }
    }
    source.into_iter().flatten().collect()
}

pub(super) fn affected_row_cohorts(
    mut rows: Vec<(u32, crate::types::BoundingBox)>,
) -> Vec<(u32, Vec<crate::types::BoundingBox>)> {
    let mut cohorts = Vec::new();
    while let Some((page, seed)) = rows.pop() {
        let mut cohort = vec![seed];
        let mut changed = true;
        while changed {
            changed = false;
            rows.retain(|(candidate_page, candidate)| {
                let connected = *candidate_page == page
                    && cohort
                        .iter()
                        .any(|member| vertical_overlap_fraction(member, candidate) >= SIDE_BY_SIDE_VERTICAL_OVERLAP);
                if connected {
                    cohort.push(*candidate);
                    changed = true;
                }
                !connected
            });
        }
        cohorts.push((page, cohort));
    }
    cohorts.sort_by(|(left_page, left_rows), (right_page, right_rows)| {
        left_page.cmp(right_page).then_with(|| {
            let left_y = left_rows.iter().map(|row| row.y0).fold(f64::INFINITY, f64::min);
            let right_y = right_rows.iter().map(|row| row.y0).fold(f64::INFINITY, f64::min);
            left_y.total_cmp(&right_y)
        })
    });
    cohorts
}

pub(super) fn table_row_cohort(
    table: &crate::types::Table,
    cohorts: &[(u32, Vec<crate::types::BoundingBox>)],
) -> Option<usize> {
    let bbox = table.bounding_box.as_ref()?;
    cohorts
        .iter()
        .enumerate()
        .filter(|(_, (page, _))| *page == table.page_number)
        .map(|(index, (_, rows))| {
            let overlap = rows
                .iter()
                .map(|row| vertical_overlap_fraction(bbox, row))
                .fold(0.0_f64, f64::max);
            (index, overlap)
        })
        .filter(|(_, overlap)| *overlap >= SIDE_BY_SIDE_VERTICAL_OVERLAP)
        .max_by(|left, right| left.1.total_cmp(&right.1).then_with(|| right.0.cmp(&left.0)))
        .map(|(index, _)| index)
}

pub(super) fn canonical_table_order(left: &crate::types::Table, right: &crate::types::Table) -> std::cmp::Ordering {
    let left_bbox = left.bounding_box.as_ref();
    let right_bbox = right.bounding_box.as_ref();
    left.page_number
        .cmp(&right.page_number)
        .then_with(|| {
            left_bbox
                .map_or(f64::INFINITY, |bbox| bbox.y0)
                .total_cmp(&right_bbox.map_or(f64::INFINITY, |bbox| bbox.y0))
        })
        .then_with(|| {
            left_bbox
                .map_or(f64::INFINITY, |bbox| bbox.x0)
                .total_cmp(&right_bbox.map_or(f64::INFINITY, |bbox| bbox.x0))
        })
        .then_with(|| crate::table_to_markdown(left).cmp(&crate::table_to_markdown(right)))
}

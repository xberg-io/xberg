//! Table structure recognition for native PDF pages (TATR + SLANeXT backends).

use super::super::geometry::Rect;

#[cfg(feature = "layout-detection")]
mod structure;

#[cfg(all(test, feature = "layout-detection"))]
#[path = "table_recognition/metadata_tests.rs"]
mod metadata_tests;

#[cfg(all(test, feature = "layout-detection"))]
#[path = "table_recognition/adjacent_span_tests.rs"]
mod adjacent_span_tests;

#[cfg(feature = "layout-detection")]
use crate::pdf::structure::types::{LayoutHint, LayoutHintClass};
#[cfg(feature = "layout-detection")]
use crate::types::Table;
#[cfg(feature = "layout-detection")]
use crate::utils::escape_html_entities;

#[cfg(feature = "layout-detection")]
/// Calibrated on the BlackRock two-up table (stable 4 pt tracks, 27 pt center
/// whitespace) while keeping the Accenture five-column control unsplit. These are
/// intentionally evidence thresholds, not model confidence cutoffs.
const SPLIT_TRACK_BIN_PTS: f32 = 4.0;
#[cfg(feature = "layout-detection")]
const SPLIT_TRACK_TOLERANCE_PTS: f32 = 8.0;
#[cfg(feature = "layout-detection")]
const SPLIT_MIN_TRACK_ROWS: usize = 4;
#[cfg(feature = "layout-detection")]
const SPLIT_MIN_NUMERIC_TRACKS: usize = 2;
#[cfg(feature = "layout-detection")]
/// Each child must have enough source and consumed evidence for at least a 2x2
/// topology; coverage prevents a geometrically plausible but mostly empty crop.
const SPLIT_MIN_CHILD_ELIGIBLE_WORDS: usize = 8;
#[cfg(feature = "layout-detection")]
const SPLIT_MIN_CHILD_CONSUMED_WORDS: usize = 4;
#[cfg(feature = "layout-detection")]
const SPLIT_MIN_CHILD_FILLED_CELLS: usize = 4;
#[cfg(feature = "layout-detection")]
const SPLIT_MIN_CONSUMED_FRACTION: f32 = 0.5;
#[cfg(feature = "layout-detection")]
const SPLIT_MAX_CANDIDATES: usize = 3;
#[cfg(feature = "layout-detection")]
/// The BlackRock seam is ~5% of the hint width. Two percent admits rendering
/// jitter but still rejects ordinary inter-column spacing in the Accenture control.
const SPLIT_MIN_SEAM_FRACTION: f32 = 0.02;
#[cfg(feature = "layout-detection")]
const SPLIT_MIN_CHILD_WIDTH_FRACTION: f32 = 0.3;
#[cfg(feature = "layout-detection")]
const SPLIT_TRANSLATION_MIN_FRACTION: f32 = 0.4;
#[cfg(feature = "layout-detection")]
const SPLIT_TRANSLATION_MAX_FRACTION: f32 = 0.6;
#[cfg(feature = "layout-detection")]
/// Layout detector boxes can clip the first or last word by a few points.
/// Outermost TATR cells may match words crossing the detector edge by this amount.
const TATR_OUTER_EDGE_PADDING_MAX_PTS: f32 = 4.0;

#[cfg(feature = "layout-detection")]
struct RecognizedTatrTable {
    table: Table,
    grid: Option<crate::types::TableGrid>,
    eligible_word_ids: std::collections::BTreeSet<usize>,
    consumed_word_ids: std::collections::BTreeSet<usize>,
}

#[cfg(feature = "layout-detection")]
struct SideBySidePlan {
    children: [LayoutHint; 2],
    ownership: [std::collections::BTreeSet<usize>; 2],
}

/// Compute intersection-over-word-area between an HocrWord and a rectangular region.
///
/// Both word and region must be in the same coordinate space (image coords).
pub(in crate::pdf::structure) fn word_hint_iow(
    w: &crate::pdf::table_reconstruct::HocrWord,
    region_left: f32,
    region_top: f32,
    region_right: f32,
    region_bottom: f32,
) -> f32 {
    let word_rect = Rect::from_xywh(w.left as f32, w.top as f32, w.width as f32, w.height as f32);
    let region_rect = Rect::from_ltrb(region_left, region_top, region_right, region_bottom);
    if word_rect.area() <= 0.0 {
        return if region_rect.contains_point(word_rect.center_x(), word_rect.center_y()) {
            1.0
        } else {
            0.0
        };
    }
    word_rect.intersection_over_self(&region_rect)
}

#[cfg(feature = "layout-detection")]
pub(in crate::pdf::structure) struct NativeTatrRecognitionOptions {
    pub(in crate::pdf::structure) page_index: usize,
    pub(in crate::pdf::structure) allow_single_column: bool,
}

/// Recognize tables on a native PDF page using TATR structure prediction.
///
/// Crops table regions from the rendered layout detection image, runs TATR
/// inference, then matches predicted cell bboxes against native PDF words.
///
/// # Coordinate conversion
///
/// Three coordinate spaces are involved:
/// - **PDF coords**: LayoutHint bboxes and HocrWord positions (y=0 at bottom for hints;
///   HocrWord uses image-coords with y=0 at top, converted via `page_height - pdf_top`).
/// - **Rendered image pixels**: The ~640px image used for layout detection.
/// - **TATR crop pixels**: Cell bboxes relative to the cropped table region.
#[cfg(feature = "layout-detection")]
pub(in crate::pdf::structure) fn recognize_tables_for_native_page(
    page_image: &image::RgbImage,
    hints: &[LayoutHint],
    words: &[crate::pdf::table_reconstruct::HocrWord],
    page_result: &crate::pdf::structure::types::PageLayoutResult,
    page_height: f32,
    options: NativeTatrRecognitionOptions,
    tatr_model: &mut crate::layout::models::tatr::TatrModel,
) -> crate::pdf::structure::table_grid::RecognizedNativeTables {
    let rgb_image = page_image;

    let table_hints: Vec<&LayoutHint> = hints
        .iter()
        .filter(|h| {
            h.class_name == LayoutHintClass::Table && h.confidence.partial_cmp(&0.5) != Some(std::cmp::Ordering::Less)
        })
        .collect();

    let mut tables = Vec::new();
    let context = TatrPageContext {
        image: rgb_image,
        words,
        page_result,
        page_height,
        page_index: options.page_index,
        allow_single_column: options.allow_single_column,
    };

    for hint in table_hints {
        tables.extend(recognize_hint_with_optional_split(
            hint,
            words,
            page_height,
            |candidate, allowed_word_ids| recognize_tatr_hint(&context, candidate, allowed_word_ids, tatr_model),
        ));
    }

    let mut result = crate::pdf::structure::table_grid::RecognizedNativeTables::default();
    for recognized in tables {
        if let Some(grid) = recognized.grid {
            result.grids.push(crate::pdf::structure::table_grid::TableGridSidecar {
                table: recognized.table.clone(),
                grid,
            });
        }
        result.tables.push(recognized.table);
    }
    result
}

#[cfg(feature = "layout-detection")]
fn recognize_hint_with_optional_split<F>(
    hint: &LayoutHint,
    words: &[crate::pdf::table_reconstruct::HocrWord],
    page_height: f32,
    mut recognize: F,
) -> Vec<RecognizedTatrTable>
where
    F: FnMut(&LayoutHint, Option<&std::collections::BTreeSet<usize>>) -> Option<RecognizedTatrTable>,
{
    let plans = side_by_side_table_plans(hint, words, page_height);
    tracing::debug!(
        split_candidates = plans.len(),
        hint_left = hint.left,
        hint_right = hint.right,
        "TATR side-by-side split candidates"
    );
    for plan in plans {
        let left = recognize(&plan.children[0], Some(&plan.ownership[0]));
        let right = recognize(&plan.children[1], Some(&plan.ownership[1]));
        tracing::debug!(
            seam = plan.children[0].right,
            left_eligible = plan.ownership[0].len(),
            right_eligible = plan.ownership[1].len(),
            left_recognized = left.is_some(),
            right_recognized = right.is_some(),
            "TATR side-by-side split recognition"
        );
        if let (Some(left), Some(right)) = (left, right)
            && split_child_is_credible(&left)
            && split_child_is_credible(&right)
            && left.consumed_word_ids.is_disjoint(&right.consumed_word_ids)
        {
            return vec![left, right];
        }
    }

    recognize(hint, None).into_iter().collect()
}

#[cfg(feature = "layout-detection")]
fn split_child_is_credible(result: &RecognizedTatrTable) -> bool {
    let table = &result.table;
    let columns = table.cells.first().map_or(0, Vec::len);
    let filled_cells = table
        .cells
        .iter()
        .flat_map(|row| row.iter())
        .filter(|cell| !cell.trim().is_empty())
        .count();
    if table.cells.len() < 2
        || columns < 2
        || filled_cells < SPLIT_MIN_CHILD_FILLED_CELLS
        || result.consumed_word_ids.len() < SPLIT_MIN_CHILD_CONSUMED_WORDS
        || result.eligible_word_ids.len() < SPLIT_MIN_CHILD_ELIGIBLE_WORDS
    {
        return false;
    }
    result.consumed_word_ids.len() as f32 / result.eligible_word_ids.len() as f32 >= SPLIT_MIN_CONSUMED_FRACTION
}

#[cfg(feature = "layout-detection")]
struct TatrPageContext<'a> {
    image: &'a image::RgbImage,
    words: &'a [crate::pdf::table_reconstruct::HocrWord],
    page_result: &'a crate::pdf::structure::types::PageLayoutResult,
    page_height: f32,
    page_index: usize,
    allow_single_column: bool,
}

#[cfg(feature = "layout-detection")]
fn recognize_tatr_hint(
    context: &TatrPageContext<'_>,
    hint: &LayoutHint,
    allowed_word_ids: Option<&std::collections::BTreeSet<usize>>,
    tatr_model: &mut crate::layout::models::tatr::TatrModel,
) -> Option<RecognizedTatrTable> {
    let crop = prepare_tatr_crop(
        context.image,
        hint,
        context.words,
        context.page_result,
        context.page_height,
        context.page_index,
    )?;
    let cell_grid = infer_tatr_grid(tatr_model, &crop, context.page_index)?;
    assemble_tatr_table(&cell_grid, &crop, hint, allowed_word_ids, context)
}

#[cfg(feature = "layout-detection")]
struct TatrCrop {
    image: image::RgbImage,
    px_left: u32,
    px_top: u32,
    width: u32,
    height: u32,
    sx: f32,
    sy: f32,
    extended_bottom_pt: f32,
}

#[cfg(feature = "layout-detection")]
fn prepare_tatr_crop(
    rgb_image: &image::RgbImage,
    hint: &LayoutHint,
    words: &[crate::pdf::table_reconstruct::HocrWord],
    page_result: &crate::pdf::structure::types::PageLayoutResult,
    page_height: f32,
    page_index: usize,
) -> Option<TatrCrop> {
    let img_w = rgb_image.width();
    let img_h = rgb_image.height();
    let sx = img_w as f32 / page_result.page_width_pts;
    let sy = img_h as f32 / page_result.page_height_pts;
    let extended_bottom_pt = extend_table_bottom_rows(
        words,
        hint.left,
        hint.right,
        (page_height - hint.top).max(0.0),
        (page_height - hint.bottom).max(0.0),
        page_height,
    );

    let px_left = (hint.left * sx).round().max(0.0) as u32;
    let px_top = ((page_height - hint.top) * sy).round().max(0.0) as u32;
    let px_right = (hint.right * sx).round().min(img_w as f32) as u32;
    let px_bottom = (extended_bottom_pt * sy).round().min(img_h as f32) as u32;

    let crop_w = px_right.saturating_sub(px_left);
    let crop_h = px_bottom.saturating_sub(px_top);
    tracing::debug!(
        page = page_index,
        extended_bottom_pt,
        sy,
        img_h,
        px_top,
        px_bottom,
        crop_h,
        "TATR crop bounds"
    );

    if crop_w < 10 || crop_h < 10 || (crop_w as u64) * (crop_h as u64) > 4_000_000 {
        tracing::debug!(
            page = page_index,
            crop_w,
            crop_h,
            "Skipping TATR for oversized table crop"
        );
        return None;
    }
    Some(TatrCrop {
        image: image::imageops::crop_imm(rgb_image, px_left, px_top, crop_w, crop_h).to_image(),
        px_left,
        px_top,
        width: crop_w,
        height: crop_h,
        sx,
        sy,
        extended_bottom_pt,
    })
}

#[cfg(feature = "layout-detection")]
fn infer_tatr_grid(
    tatr_model: &mut crate::layout::models::tatr::TatrModel,
    crop: &TatrCrop,
    page_index: usize,
) -> Option<TatrInference> {
    let tatr_result = match tatr_model.recognize(&crop.image) {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!("TATR inference failed for table on page {}: {e}", page_index);
            return None;
        }
    };

    if tatr_result.rows.is_empty() || tatr_result.columns.is_empty() {
        tracing::debug!(
            page = page_index,
            rows = tatr_result.rows.len(),
            columns = tatr_result.columns.len(),
            "TATR: no rows or columns detected"
        );
        return None;
    }

    let table_bbox_crop = [0.0_f32, 0.0, crop.width as f32, crop.height as f32];
    let (cell_grid, structure) =
        crate::layout::models::tatr::build_cell_grid_with_structure(&tatr_result, Some(table_bbox_crop));
    let num_rows = cell_grid.len();
    let num_cols = if num_rows > 0 { cell_grid[0].len() } else { 0 };

    tracing::debug!(
        page = page_index,
        detected_rows = tatr_result.rows.len(),
        detected_columns = tatr_result.columns.len(),
        grid_rows = num_rows,
        grid_cols = num_cols,
        crop = format!("{}x{}", crop.width, crop.height),
        "TATR inference result"
    );

    if num_rows == 0 || num_cols == 0 {
        return None;
    }
    Some(TatrInference {
        cells: cell_grid,
        structure,
    })
}

#[cfg(feature = "layout-detection")]
struct TatrInference {
    cells: Vec<Vec<crate::layout::models::tatr::CellBBox>>,
    structure: crate::layout::models::tatr::TableStructure,
}

#[cfg(feature = "layout-detection")]
fn assemble_tatr_table(
    inference: &TatrInference,
    crop: &TatrCrop,
    hint: &LayoutHint,
    allowed_word_ids: Option<&std::collections::BTreeSet<usize>>,
    context: &TatrPageContext<'_>,
) -> Option<RecognizedTatrTable> {
    let indexed_table_words = collect_tatr_words(
        hint,
        context.words,
        allowed_word_ids,
        crop.extended_bottom_pt,
        context.page_height,
    );
    let table_words: Vec<_> = indexed_table_words.iter().map(|(_, word)| *word).collect();
    let mut grid_output = build_tatr_grid_table(
        &inference.cells,
        &table_words,
        crop,
        allowed_word_ids.map(|_| (hint.left, hint.right)),
    );
    if !tatr_grid_is_credible(&grid_output, context.page_index, context.allow_single_column) {
        return None;
    }
    let recovered = recover_ruled_parent(inference, crop, &table_words, &mut grid_output);
    let inference = recovered.as_ref().unwrap_or(inference);
    let bounding_box = tatr_table_bbox(hint, &table_words, &grid_output, context.page_height);
    let eligible_word_ids = indexed_table_words.iter().map(|(word_id, _)| *word_id).collect();
    let consumed_word_ids = grid_output
        .consumed_word_indices
        .iter()
        .map(|local_id| indexed_table_words[*local_id].0)
        .collect();
    let ownership = (allowed_word_ids.is_none()
        && recovered.is_none()
        && grid_output.grid.len() == grid_output.source_row_bands.len())
    .then(|| structure::SourceOwnership::new(&grid_output.source_placements, context.words));
    let source = structure::StructureWords {
        words: &table_words,
        ownership,
    };
    let grid = structure::apply_structure_with_source(
        &mut grid_output.grid,
        &grid_output.source_row_bands,
        source,
        inference,
        crop,
        context.page_height,
    );
    let columns =
        (inference.structure.header_row_count > 0).then(|| grid_output.grid[usize::from(recovered.is_some())].clone());
    grid_output.markdown = render_grid_as_markdown(&grid_output.grid);
    Some(RecognizedTatrTable {
        grid: Some(grid),
        table: Table {
            cells: grid_output.grid,
            columns,
            page_number: (context.page_index + 1) as u32,
            bounding_box: Some(bounding_box),
            ..Default::default()
        },
        eligible_word_ids,
        consumed_word_ids,
    })
}

#[cfg(feature = "layout-detection")]
fn recover_ruled_parent(
    inference: &TatrInference,
    crop: &TatrCrop,
    words: &[&crate::pdf::table_reconstruct::HocrWord],
    output: &mut TatrGridOutput,
) -> Option<TatrInference> {
    let first = inference.cells.first()?;
    let years = output.grid.first()?.get(1..)?;
    if first.len() < 4
        || inference.structure.header_row_count == 0
        || !years
            .iter()
            .all(|year| year.len() == 4 && year.bytes().all(|b| b.is_ascii_digit()))
        || !years.windows(2).all(|pair| pair[0] != pair[1])
    {
        return None;
    }
    let row_top = first[0].y1;
    let to_x = |x: u32| x as f32 * crop.sx - crop.px_left as f32;
    let to_y = |y: u32| y as f32 * crop.sy - crop.px_top as f32;
    let mut ids: Vec<_> = words
        .iter()
        .enumerate()
        .filter(|(_, word)| {
            let bottom = to_y(word.top.saturating_add(word.height));
            bottom <= row_top && row_top - bottom <= 12.0 * crop.sy
        })
        .collect();
    ids.sort_by_key(|(_, word)| word.left);
    let (_, start) = *ids.first()?;
    if ids.len() < 2
        || ids.windows(2).any(|pair| {
            let (_, previous) = pair[0];
            let (_, next) = pair[1];
            let previous_end = previous.left.saturating_add(previous.width);
            next.left < previous_end || next.left - previous_end > previous.height.min(next.height) / 2 + 1
        })
        || ids.iter().any(|(id, word)| {
            output.consumed_word_indices.contains(id)
                || word.top.abs_diff(start.top) > 2
                || !word.text.chars().any(char::is_alphabetic)
        })
    {
        return None;
    }
    let left = to_x(start.left);
    let right = to_x(ids.iter().map(|(_, word)| word.left.saturating_add(word.width)).max()?);
    let top = to_y(ids.iter().map(|(_, word)| word.top).min()?);
    let bottom = to_y(ids.iter().map(|(_, word)| word.top.saturating_add(word.height)).max()?);
    let year_center = |year: &str| {
        let mut matches = output.consumed_word_indices.iter().filter_map(|&id| {
            let word = words[id];
            (word.text == year && to_y(word.top) < first[0].y2 && to_y(word.top.saturating_add(word.height)) > row_top)
                .then(|| (to_x(word.left), word.width as f32 * crop.sx / 2.0))
        });
        let center = matches.next()?;
        matches.next().is_none().then_some(center)
    };
    let (first_label_left, first_half_width) = year_center(years.first()?)?;
    let (last_label_left, last_half_width) = year_center(years.last()?)?;
    let track_center = (first_label_left + first_half_width + last_label_left + last_half_width) / 2.0;
    if ((left + right) / 2.0 - track_center).abs() > 10.0 * crop.sx {
        return None;
    }
    let rule = ruled_year_parent(crop, first, first_label_left, left, right, bottom, row_top)?;
    let mut recovered = TatrInference {
        cells: inference.cells.clone(),
        structure: inference.structure.clone(),
    };
    let parent = first
        .iter()
        .enumerate()
        .map(|(col, cell)| crate::layout::models::tatr::CellBBox {
            x1: if col == 1 { rule.0 } else { cell.x1 },
            x2: if col + 1 == first.len() { rule.1 } else { cell.x2 },
            y1: top,
            y2: rule.2,
        })
        .collect();
    recovered.cells.insert(0, parent);
    recovered.structure.header_row_count += 1;
    for span in &mut recovered.structure.spans {
        span.0 += 1;
        span.1 += 1;
    }
    recovered.structure.spans.push((0, 1, 1, first.len()));
    let mut row = vec![String::new(); first.len()];
    row[1] = ids
        .iter()
        .map(|(_, word)| word.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    output.grid.insert(0, row);
    output.source_row_bands.insert(0, None);
    output.consumed_word_indices.extend(ids.into_iter().map(|(id, _)| id));
    Some(recovered)
}

#[cfg(feature = "layout-detection")]
fn ruled_year_parent(
    crop: &TatrCrop,
    cells: &[crate::layout::models::tatr::CellBBox],
    first_label_left: f32,
    left: f32,
    right: f32,
    bottom: f32,
    row_top: f32,
) -> Option<(f32, f32, f32)> {
    let last = cells.last()?;
    if bottom < 0.0 || left < cells[1].x1 || right > last.x2 {
        return None;
    }
    // Model track 1 includes whitespace before its right-aligned year label.
    // Bound an inset rule start by the assigned label rather than that whitespace. ~keep
    let start_tolerance = 20.0 * crop.sx;
    let end_tolerance = 14.0 * crop.sx;
    for y in bottom.ceil() as u32..(row_top.ceil() as u32).min(crop.height) {
        let mut x = 0;
        while x < crop.width {
            let start = x;
            while x < crop.width && crop.image.get_pixel(x, y).0.iter().all(|&channel| channel < 200) {
                x += 1;
            }
            let rule_left = start as f32;
            let rule_right = x as f32;
            if rule_left >= cells[0].x2
                && rule_left <= left
                && rule_right >= right
                && rule_left <= first_label_left
                && first_label_left - rule_left <= start_tolerance
                && rule_right >= last.x2
                && rule_right - last.x2 <= end_tolerance
            {
                return Some((rule_left, rule_right, y as f32));
            }
            x += 1;
        }
    }
    None
}

#[cfg(feature = "layout-detection")]
fn collect_tatr_words<'a>(
    hint: &LayoutHint,
    words: &'a [crate::pdf::table_reconstruct::HocrWord],
    allowed_word_ids: Option<&std::collections::BTreeSet<usize>>,
    extended_bottom_pt: f32,
    page_height: f32,
) -> Vec<(usize, &'a crate::pdf::table_reconstruct::HocrWord)> {
    if let Some(allowed) = allowed_word_ids {
        return words
            .iter()
            .enumerate()
            .filter(|(word_id, word)| allowed.contains(word_id) && !word.text.trim().is_empty())
            .collect();
    }

    let hint_width = hint.right - hint.left;
    let hint_height = hint.top - hint.bottom;
    let pad_x = hint_width * 0.03;
    let pad_y = hint_height * 0.02;
    let padded_left = (hint.left - pad_x).max(0.0);
    let padded_right = hint.right + pad_x;
    let padded_top_pdf = hint.top + pad_y;
    let padded_bottom_pdf = (page_height - extended_bottom_pt - pad_y).max(0.0);

    let hint_img_top = (page_height - padded_top_pdf).max(0.0);
    let hint_img_bottom = (page_height - padded_bottom_pdf).max(0.0);

    words
        .iter()
        .enumerate()
        .filter(|(_, w)| {
            if w.text.trim().is_empty() {
                return false;
            }
            word_hint_iow(w, padded_left, hint_img_top, padded_right, hint_img_bottom) >= 0.2
        })
        .collect()
}

#[cfg(feature = "layout-detection")]
fn tatr_grid_is_credible(grid_output: &TatrGridOutput, page_index: usize, allow_single_column: bool) -> bool {
    tracing::debug!(
        page = page_index,
        grid_rows = grid_output.grid.len(),
        grid_cols = grid_output.grid.first().map_or(0, |r| r.len()),
        markdown_len = grid_output.markdown.len(),
        "TATR: word matching and markdown generation"
    );
    if grid_output.markdown.is_empty() {
        tracing::debug!(page = page_index, "TATR: empty markdown output");
        return false;
    }
    let column_count = grid_output.grid.iter().map(Vec::len).max().unwrap_or(0);
    let effective_columns = (0..column_count)
        .filter(|column| {
            grid_output
                .grid
                .iter()
                .any(|row| row.get(*column).is_some_and(|cell| !cell.trim().is_empty()))
        })
        .count();
    if effective_columns < 2 && !allow_single_column {
        tracing::debug!(
            page = page_index,
            effective_columns,
            "TATR table rejected: fewer than two populated columns"
        );
        return false;
    }
    let total_cells = grid_output.model_grid_cell_count;
    let filled_cells = grid_output
        .grid
        .iter()
        .flat_map(|r| r.iter())
        .filter(|c| !c.trim().is_empty())
        .count();
    if total_cells > 4 && filled_cells < total_cells / 4 {
        tracing::debug!(
            page = page_index,
            total_cells,
            filled_cells,
            "TATR table rejected: too few filled cells"
        );
        return false;
    }
    true
}

#[cfg(feature = "layout-detection")]
fn tatr_table_bbox(
    hint: &LayoutHint,
    table_words: &[&crate::pdf::table_reconstruct::HocrWord],
    grid_output: &TatrGridOutput,
    page_height: f32,
) -> crate::types::BoundingBox {
    let table_width = hint.right - hint.left;
    let col_gap_for_tighten = compute_col_gap_for_word_refs(table_words, table_width);
    let tatr_num_cols = grid_output.grid.first().map_or(0, Vec::len);
    let min_column_gaps = (tatr_num_cols / 2).max(1);
    let tightened_y1 = tighten_table_bbox_top(
        table_words,
        (page_height - hint.top).max(0.0),
        hint.top,
        col_gap_for_tighten,
        min_column_gaps,
        page_height,
    );

    crate::types::BoundingBox {
        x0: hint.left as f64,
        y0: table_bbox_bottom_from_consumed(grid_output.consumed_bottom, hint.bottom, page_height),
        x1: hint.right as f64,
        y1: tightened_y1,
    }
}

#[cfg(feature = "layout-detection")]
fn side_by_side_table_plans(
    hint: &LayoutHint,
    words: &[crate::pdf::table_reconstruct::HocrWord],
    page_height: f32,
) -> Vec<SideBySidePlan> {
    let hint_width = hint.right - hint.left;
    if hint_width <= 0.0 {
        return Vec::new();
    }

    let hint_img_top = (page_height - hint.top).max(0.0);
    let hint_img_bottom = extend_table_bottom_rows(
        words,
        hint.left,
        hint.right,
        hint_img_top,
        (page_height - hint.bottom).max(0.0),
        page_height,
    );
    let indexed_table_words: Vec<_> = words
        .iter()
        .enumerate()
        .filter(|(_, word)| {
            !word.text.trim().is_empty()
                && word_hint_iow(word, hint.left, hint_img_top, hint.right, hint_img_bottom) >= 0.5
        })
        .collect();
    if indexed_table_words.is_empty() {
        return Vec::new();
    }
    let table_words: Vec<_> = indexed_table_words.iter().map(|(_, word)| *word).collect();
    let ownership_words = collect_tatr_words(hint, words, None, hint_img_bottom, page_height);

    let semantic_tracks = recurring_tracks(&table_words, |word| {
        word.text.chars().any(char::is_alphabetic).then_some(word.left as f32)
    });
    let numeric_tracks = recurring_tracks(&table_words, |word| {
        word.text
            .chars()
            .any(|ch| ch.is_ascii_digit())
            .then_some(word.right() as f32)
    });
    let mut seen_seams = std::collections::BTreeSet::new();
    let candidates = ranked_split_candidates(&semantic_tracks, &numeric_tracks, &table_words, hint);
    tracing::debug!(
        semantic_tracks = semantic_tracks.len(),
        numeric_tracks = numeric_tracks.len(),
        ranked_candidates = candidates.len(),
        "TATR side-by-side geometry evidence"
    );
    candidates
        .into_iter()
        .filter_map(|candidate| {
            let seam_bin = (candidate.seam / SPLIT_TRACK_BIN_PTS).round() as i32;
            if !seen_seams.insert(seam_bin) {
                return None;
            }
            split_plan_for_seam(hint, &ownership_words, candidate.seam)
        })
        .take(SPLIT_MAX_CANDIDATES)
        .collect()
}

#[cfg(feature = "layout-detection")]
#[derive(Debug)]
struct RecurringTrack {
    x: f32,
    rows: std::collections::BTreeSet<i32>,
}

#[cfg(feature = "layout-detection")]
fn recurring_tracks<F>(words: &[&crate::pdf::table_reconstruct::HocrWord], mut edge: F) -> Vec<RecurringTrack>
where
    F: FnMut(&crate::pdf::table_reconstruct::HocrWord) -> Option<f32>,
{
    let mut bins: std::collections::BTreeMap<i32, std::collections::BTreeSet<i32>> = std::collections::BTreeMap::new();
    for word in words {
        let Some(x) = edge(word) else {
            continue;
        };
        let x_bin = (x / SPLIT_TRACK_BIN_PTS).round() as i32;
        let row_bin = (word.top as f32 / SPLIT_TRACK_BIN_PTS).round() as i32;
        bins.entry(x_bin).or_default().insert(row_bin);
    }

    bins.into_iter()
        .filter(|(_, rows)| rows.len() >= SPLIT_MIN_TRACK_ROWS)
        .map(|(bin, rows)| RecurringTrack {
            x: bin as f32 * SPLIT_TRACK_BIN_PTS,
            rows,
        })
        .collect()
}

#[cfg(feature = "layout-detection")]
#[derive(Debug)]
struct SplitCandidate {
    seam: f32,
    semantic_support: usize,
    numeric_support: usize,
    half_width_distance: f32,
    gap_width: f32,
}

#[cfg(feature = "layout-detection")]
fn ranked_split_candidates(
    semantic_tracks: &[RecurringTrack],
    numeric_tracks: &[RecurringTrack],
    words: &[&crate::pdf::table_reconstruct::HocrWord],
    hint: &LayoutHint,
) -> Vec<SplitCandidate> {
    let width = hint.right - hint.left;
    let midpoint = (hint.left + hint.right) * 0.5;
    let mut translations = std::collections::BTreeSet::new();
    for left in semantic_tracks.iter().filter(|track| track.x < midpoint) {
        for right in semantic_tracks.iter().filter(|track| track.x > midpoint) {
            let translation = right.x - left.x;
            if translation >= width * SPLIT_TRANSLATION_MIN_FRACTION
                && translation <= width * SPLIT_TRANSLATION_MAX_FRACTION
                && left.rows.intersection(&right.rows).count() >= SPLIT_MIN_TRACK_ROWS
            {
                translations.insert((translation / SPLIT_TRACK_BIN_PTS).round() as i32);
            }
        }
    }

    let mut candidates = Vec::new();
    for translation_bin in translations {
        let translation = translation_bin as f32 * SPLIT_TRACK_BIN_PTS;
        let semantic_support = mirrored_track_count(semantic_tracks, hint, translation);
        let numeric_support = mirrored_track_count(numeric_tracks, hint, translation);
        if semantic_support == 0 || numeric_support < SPLIT_MIN_NUMERIC_TRACKS {
            continue;
        }
        for (seam, gap_width) in central_whitespace_seams(words, hint, hint.left + translation) {
            candidates.push(SplitCandidate {
                seam,
                semantic_support,
                numeric_support,
                half_width_distance: (translation - width * 0.5).abs(),
                gap_width,
            });
        }
    }
    candidates.sort_by(|left, right| {
        right
            .semantic_support
            .cmp(&left.semantic_support)
            .then_with(|| right.numeric_support.cmp(&left.numeric_support))
            .then_with(|| left.half_width_distance.total_cmp(&right.half_width_distance))
            .then_with(|| right.gap_width.total_cmp(&left.gap_width))
            .then_with(|| left.seam.total_cmp(&right.seam))
    });
    candidates
}

#[cfg(feature = "layout-detection")]
fn mirrored_track_count(tracks: &[RecurringTrack], hint: &LayoutHint, translation: f32) -> usize {
    let midpoint = (hint.left + hint.right) * 0.5;
    tracks
        .iter()
        .filter(|left| left.x < midpoint)
        .filter(|left| {
            tracks.iter().any(|right| {
                right.x > midpoint
                    && (right.x - left.x - translation).abs() <= SPLIT_TRACK_TOLERANCE_PTS
                    && left.rows.intersection(&right.rows).count() >= SPLIT_MIN_TRACK_ROWS
            })
        })
        .count()
}

#[cfg(feature = "layout-detection")]
fn central_whitespace_seams(
    words: &[&crate::pdf::table_reconstruct::HocrWord],
    hint: &LayoutHint,
    target: f32,
) -> Vec<(f32, f32)> {
    let width = hint.right - hint.left;
    let search_radius = width * 0.1;
    let mut intervals: Vec<_> = words
        .iter()
        .map(|word| (word.left as f32, word.right() as f32))
        .collect();
    intervals.sort_by(|left, right| left.0.total_cmp(&right.0));

    let mut merged_right = hint.left;
    let mut seams = Vec::new();
    for (left, right) in intervals {
        if left > merged_right {
            let center = (merged_right + left) * 0.5;
            let gap = left - merged_right;
            if (center - target).abs() <= search_radius && gap >= width * SPLIT_MIN_SEAM_FRACTION {
                seams.push((center, gap));
            }
        }
        merged_right = merged_right.max(right);
    }
    seams
}

#[cfg(feature = "layout-detection")]
fn split_plan_for_seam(
    hint: &LayoutHint,
    words: &[(usize, &crate::pdf::table_reconstruct::HocrWord)],
    seam: f32,
) -> Option<SideBySidePlan> {
    let width = hint.right - hint.left;
    if seam - hint.left < width * SPLIT_MIN_CHILD_WIDTH_FRACTION
        || hint.right - seam < width * SPLIT_MIN_CHILD_WIDTH_FRACTION
    {
        return None;
    }

    let mut ownership = [std::collections::BTreeSet::new(), std::collections::BTreeSet::new()];
    for &(word_id, word) in words {
        let word_left = word.left as f32;
        let word_right = word.right() as f32;
        if word_right <= seam {
            ownership[0].insert(word_id);
        } else if word_left >= seam {
            ownership[1].insert(word_id);
        } else {
            return None;
        }
    }
    if ownership
        .iter()
        .any(|child| child.len() < SPLIT_MIN_CHILD_ELIGIBLE_WORDS)
    {
        return None;
    }

    let mut left = hint.clone();
    left.right = seam;
    let mut right = hint.clone();
    right.left = seam;
    Some(SideBySidePlan {
        children: [left, right],
        ownership,
    })
}

#[cfg(feature = "layout-detection")]
type TatrCellWords = Vec<(usize, f32, f32)>;

/// Build markdown table from TATR cell grid + PDF words.
///
/// Cell bboxes are in crop-pixel space. Words are in PDF image-coord space
/// (HocrWord: left in PDF x-units, top = page_height - pdf_top).
/// Converts cell coords to word space via crop offset + scale factors.
///
/// Uses best-match assignment: each word is assigned to the single cell with
/// the highest IoW overlap, preventing duplication across cells.
///
/// The third return value is the bottom edge (image-y, `top + height`) of the
/// lowest word actually consumed into a cell, used to bound the emitted table
/// bbox to the recognized content.
#[cfg(feature = "layout-detection")]
struct TatrGridOutput {
    grid: Vec<Vec<String>>,
    markdown: String,
    consumed_bottom: Option<u32>,
    consumed_word_indices: Vec<usize>,
    model_grid_cell_count: usize,
    source_row_bands: Vec<Option<(f32, f32)>>,
    source_placements: Vec<Option<(usize, usize)>>,
}

#[cfg(feature = "layout-detection")]
fn build_tatr_grid_table(
    cell_grid: &[Vec<crate::layout::models::tatr::CellBBox>],
    words: &[&crate::pdf::table_reconstruct::HocrWord],
    crop: &TatrCrop,
    split_outer_edges: Option<(f32, f32)>,
) -> TatrGridOutput {
    let (crop_offset_px_x, crop_offset_px_y) = (crop.px_left as f32, crop.px_top as f32);
    let (sx, sy) = (crop.sx, crop.sy);
    if cell_grid.is_empty() {
        return TatrGridOutput {
            grid: Vec::new(),
            markdown: String::new(),
            consumed_bottom: None,
            consumed_word_indices: Vec::new(),
            model_grid_cell_count: 0,
            source_row_bands: Vec::new(),
            source_placements: Vec::new(),
        };
    }

    let num_rows = cell_grid.len();
    let num_cols = cell_grid[0].len();
    if num_cols == 0 {
        return TatrGridOutput {
            grid: Vec::new(),
            markdown: String::new(),
            consumed_bottom: None,
            consumed_word_indices: Vec::new(),
            model_grid_cell_count: 0,
            source_row_bands: Vec::new(),
            source_placements: Vec::new(),
        };
    }

    let mut converted_cells: Vec<Vec<(f32, f32, f32, f32)>> = Vec::with_capacity(num_rows);
    for row in cell_grid {
        let mut conv_row = Vec::with_capacity(num_cols);
        for cell in row {
            let cell_left = (cell.x1 + crop_offset_px_x) / sx;
            let cell_right = (cell.x2 + crop_offset_px_x) / sx;
            let cell_top = (cell.y1 + crop_offset_px_y) / sy;
            let cell_bottom = (cell.y2 + crop_offset_px_y) / sy;
            conv_row.push((cell_left, cell_top, cell_right, cell_bottom));
        }
        converted_cells.push(conv_row);
    }

    let mut cell_words: Vec<Vec<TatrCellWords>> = (0..num_rows)
        .map(|_| (0..num_cols).map(|_| Vec::new()).collect())
        .collect();
    let mut consumed_bottom: Option<u32> = None;
    let mut word_consumed = vec![false; words.len()];

    for (wi, &word) in words.iter().enumerate() {
        let mut best_iow: f32 = 0.0;
        let mut best_row: usize = 0;
        let mut best_col: usize = 0;

        for (ri, conv_row) in converted_cells.iter().enumerate() {
            for (ci, &(cl, ct, cr, cb)) in conv_row.iter().enumerate() {
                let iow = tatr_cell_word_iow(word, (cl, ct, cr, cb), ci, conv_row.len(), split_outer_edges);
                if iow > best_iow {
                    best_iow = iow;
                    best_row = ri;
                    best_col = ci;
                }
            }
        }

        if best_iow >= 0.2 {
            let cx = word.left as f32 + word.width as f32 / 2.0;
            let cy = word.top as f32 + word.height as f32 / 2.0;
            cell_words[best_row][best_col].push((wi, cx, cy));
            let word_bottom = word.bottom();
            consumed_bottom = Some(consumed_bottom.map_or(word_bottom, |b| b.max(word_bottom)));
            word_consumed[wi] = true;
        }
    }

    separate_tatr_header_and_first_record(&mut cell_words, &converted_cells, words, &mut word_consumed, crop);

    let source_row_bands = cell_words
        .iter()
        .map(|row| {
            let mut centers = row.iter().flatten().map(|&(_, _, y)| y);
            let first = centers.next()?;
            Some(centers.fold((first, first), |(top, bottom), y| (top.min(y), bottom.max(y))))
        })
        .collect();
    let mut grid: Vec<Vec<String>> = Vec::with_capacity(num_rows);
    let mut source_placements = vec![None; words.len()];
    for (ri, row_cells) in cell_words.iter().enumerate() {
        let mut grid_row = vec![String::new(); num_cols];
        for (ci, cell_word_indices) in row_cells.iter().enumerate() {
            if cell_word_indices.is_empty() {
                continue;
            }
            let ordered = words_in_reading_order(cell_word_indices.iter().map(|&(wi, _, _)| wi), |wi| words[wi]);
            let text: String = ordered
                .iter()
                .map(|&wi| {
                    source_placements[wi] = Some((ri, ci));
                    words[wi].text.trim()
                })
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            grid_row[ci] = text;
        }
        grid.push(grid_row);
    }
    let consumed_bottom =
        append_unconsumed_aligned_rows(&mut grid, words, &mut word_consumed, consumed_bottom, &converted_cells);

    let markdown = render_grid_as_markdown(&grid);
    let consumed_word_indices = word_consumed
        .iter()
        .enumerate()
        .filter_map(|(word_id, consumed)| consumed.then_some(word_id))
        .collect();
    TatrGridOutput {
        grid,
        markdown,
        consumed_bottom,
        consumed_word_indices,
        model_grid_cell_count: num_rows * num_cols,
        source_row_bands,
        source_placements,
    }
}

#[cfg(feature = "layout-detection")]
fn separate_tatr_header_and_first_record(
    cells: &mut [Vec<TatrCellWords>],
    bounds: &[Vec<(f32, f32, f32, f32)>],
    words: &[&crate::pdf::table_reconstruct::HocrWord],
    consumed: &mut [bool],
    crop: &TatrCrop,
) {
    let [header, record, ..] = cells else { return };
    if header.len() < 3 || record.iter().any(|cell| !cell.is_empty()) {
        return;
    }
    let is_decimal = |text: &str| {
        text.trim().split_once('.').is_some_and(|(left, right)| {
            !left.is_empty() && !right.is_empty() && left.bytes().chain(right.bytes()).all(|b| b.is_ascii_digit())
        })
    };
    let Some(first_row) = header
        .iter()
        .enumerate()
        .map(|(column, cell)| {
            let last = *cell.iter().max_by(|a, b| a.2.total_cmp(&b.2))?;
            let text = words[last.0].text.trim();
            let numeric = if column == 0 {
                !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
            } else {
                is_decimal(text)
            };
            numeric.then_some(last)
        })
        .collect::<Option<Vec<_>>>()
    else {
        return;
    };
    let body_y = first_row[0].2;
    if first_row.iter().any(|entry| (entry.2 - body_y).abs() > 2.0) {
        return;
    }
    let Some(destination) = bounds.get(1).filter(|row| row.len() == first_row.len()) else {
        return;
    };
    // Model boundaries can bisect glyphs. Require actual overlap with each empty destination cell. ~keep
    if first_row
        .iter()
        .zip(destination)
        .any(|(entry, &(left, top, right, bottom))| word_hint_iow(words[entry.0], left, top, right, bottom) < 0.2)
    {
        return;
    }
    let Some(anchor) = header[0]
        .iter()
        .filter(|entry| entry.2 < body_y - 4.0)
        .max_by(|a, b| a.2.total_cmp(&b.2))
    else {
        return;
    };
    let header_y = anchor.2;
    let anchor_word = words[anchor.0];
    let label_top = anchor_word.top as f32;
    let label_bottom = label_top + anchor_word.height as f32;
    let (Some(first), Some(last)) = (bounds[0].first(), bounds[0].last()) else {
        return;
    };
    if !has_tatr_source_separator(crop, first.0, last.2, header_y, body_y) {
        return;
    }
    let mut labels = vec![Vec::new(); header.len()];
    for (column, (cell, &last)) in header.iter().zip(&first_row).enumerate() {
        if cell
            .iter()
            .any(|entry| entry.0 != last.0 && (entry.2 - header_y).abs() > 2.0)
        {
            return;
        }
        labels[column].extend(cell.iter().filter(|entry| entry.0 != last.0).copied());
    }
    for (index, word) in words.iter().enumerate().filter(|(index, _)| !consumed[*index]) {
        let y = word.top as f32 + word.height as f32 / 2.0;
        if (y - header_y).abs() > 2.0 {
            continue;
        }
        let x = word.left as f32 + word.width as f32 / 2.0;
        let mut columns = bounds[0].iter().enumerate().filter(|&(column, &(left, _, right, _))| {
            let padded_left = if column == 0 {
                left - TATR_OUTER_EDGE_PADDING_MAX_PTS
            } else {
                left
            };
            // Use the assigned label's source band when the predicted header top clips text. ~keep
            x >= padded_left
                && x <= right
                && word_hint_iow(word, padded_left, label_top, right, label_bottom) >= 0.5
                && (x >= left || continues_tatr_header_label(word, left, &header[column], first_row[column].0, words))
        });
        if let Some((column, _)) = columns.next()
            && columns.next().is_none()
        {
            labels[column].push((index, x, header_y));
        }
    }
    if labels.iter().any(|cell| {
        !cell
            .iter()
            .any(|entry| words[entry.0].text.chars().any(char::is_alphabetic))
    }) {
        return;
    }
    for ((header_cell, body_cell), (label, entry)) in
        header.iter_mut().zip(record).zip(labels.into_iter().zip(first_row))
    {
        for word in &label {
            consumed[word.0] = true;
        }
        *header_cell = label;
        body_cell.push(entry);
    }
}

#[cfg(feature = "layout-detection")]
fn continues_tatr_header_label(
    word: &crate::pdf::table_reconstruct::HocrWord,
    cell_left: f32,
    assigned_labels: &[(usize, f32, f32)],
    record_index: usize,
    words: &[&crate::pdf::table_reconstruct::HocrWord],
) -> bool {
    let word_right = word.left as f32 + word.width as f32;
    if word_right <= cell_left {
        return false;
    }
    assigned_labels
        .iter()
        .filter(|entry| entry.0 != record_index)
        .any(|&(index, _, _)| {
            let label = words[index];
            let gap = label.left as f32 - word_right;
            let half_height = word.height.min(label.height) as f32 / 2.0;
            let shared_height = word
                .bottom()
                .min(label.bottom())
                .saturating_sub(word.top.max(label.top));
            gap.abs() <= half_height && shared_height as f32 >= half_height
        })
}

#[cfg(feature = "layout-detection")]
fn has_tatr_source_separator(crop: &TatrCrop, left: f32, right: f32, header_y: f32, body_y: f32) -> bool {
    has_tatr_rule_in_band(crop, (left, right), (header_y, body_y))
}

#[cfg(feature = "layout-detection")]
fn has_tatr_rule_in_band(crop: &TatrCrop, horizontal: (f32, f32), vertical: (f32, f32)) -> bool {
    has_tatr_rule_run(
        crop,
        tatr_rule_track(crop, horizontal),
        tatr_rule_band(crop, vertical),
        |_, _| true,
        |_| true,
    )
}

#[cfg(feature = "layout-detection")]
fn has_tatr_rule_coverage(covered: u32, width: u32) -> bool {
    width > 0 && u64::from(covered) * 10 >= u64::from(width) * 9
}

#[cfg(feature = "layout-detection")]
fn has_contiguous_tatr_rule_coverage(mut track: std::ops::Range<u32>, matches: impl Fn(u32) -> bool) -> bool {
    let width = track.end.saturating_sub(track.start);
    let mut run = 0;
    track.any(|column| {
        run = if matches(column) { run + 1 } else { 0 };
        has_tatr_rule_coverage(run, width)
    })
}

#[cfg(feature = "layout-detection")]
fn has_tatr_rule_run(
    crop: &TatrCrop,
    track: std::ops::Range<u32>,
    band: std::ops::Range<u32>,
    column_visible: impl Fn(u32, &std::ops::Range<u32>) -> bool,
    accept: impl Fn(std::ops::Range<u32>) -> bool,
) -> bool {
    let (left, right) = (track.start, track.end);
    let width = right.saturating_sub(left);
    if width == 0 {
        return false;
    }
    let is_rule_row =
        |row| has_contiguous_tatr_rule_coverage(left..right, |column| tatr_pixel_below_white_cutoff(crop, column, row));
    let max_rule_height = (crop.sy * TATR_MAX_RULE_HEIGHT_PT).ceil() as u32;
    if band.is_empty() {
        return false;
    }
    let (start, end) = (band.start, band.end);
    let mut run_height = 0;
    for row in start.saturating_sub(1)..=end {
        if is_rule_row(row) {
            run_height += 1;
        } else {
            if row > start && run_height > 0 && run_height <= max_rule_height && row - run_height >= start {
                let first = row - run_height;
                // Vertical grid lines interrupt the shoulders while leaving the separator continuous. ~keep
                let rows = first..row;
                let coverage = (left..right)
                    .filter(|&column| {
                        column_visible(column, &rows)
                            && tatr_rule_contrasts(crop, column, first, first - 1)
                            && tatr_rule_contrasts(crop, column, row - 1, row)
                    })
                    .count() as u32;
                if has_tatr_rule_coverage(coverage, width) && accept(rows) {
                    return true;
                }
            }
            run_height = 0;
        }
    }
    false
}

#[cfg(feature = "layout-detection")]
const TATR_NEAR_WHITE_CHANNEL: u8 = 220;

#[cfg(feature = "layout-detection")]
const TATR_MAX_RULE_HEIGHT_PT: f32 = 2.0;

#[cfg(feature = "layout-detection")]
fn tatr_pixel_below_white_cutoff(crop: &TatrCrop, column: u32, row: u32) -> bool {
    crop.image
        .get_pixel(column, row)
        .0
        .iter()
        .all(|&channel| channel < TATR_NEAR_WHITE_CHANNEL)
}

#[cfg(feature = "layout-detection")]
fn tatr_rule_contrasts(crop: &TatrCrop, column: u32, ink: u32, shoulder: u32) -> bool {
    const MIN_SHOULDER_CONTRAST: u8 = 16;
    crop.image
        .get_pixel(column, ink)
        .0
        .iter()
        .zip(crop.image.get_pixel(column, shoulder).0)
        .all(|(&dark, light)| light.saturating_sub(dark) >= MIN_SHOULDER_CONTRAST)
}

#[cfg(feature = "layout-detection")]
fn has_tatr_span_rule_run(
    crop: &TatrCrop,
    track: std::ops::Range<u32>,
    band: std::ops::Range<u32>,
    column_visible: impl Fn(u32, &std::ops::Range<u32>) -> bool,
    accept: impl Fn(std::ops::Range<u32>) -> bool,
) -> bool {
    // A tint can be below the absolute ink cutoff. Require the thin rule to be
    // darker than its immediate shoulders without treating the tint itself as ink. ~keep
    if has_tatr_rule_run(crop, track.clone(), band.clone(), &column_visible, &accept) {
        return true;
    }

    let width = track.end.saturating_sub(track.start);
    let max_rule_height = (crop.sy * TATR_MAX_RULE_HEIGHT_PT).ceil() as u32;
    band.clone().any(|start| {
        let upper = start - 1;
        if !has_contiguous_tatr_rule_coverage(track.clone(), |column| tatr_rule_contrasts(crop, column, start, upper)) {
            return false;
        }
        let maximum_end = band.end.min(start.saturating_add(max_rule_height));
        (start + 1..=maximum_end).any(|end| {
            let rows = start..end;
            if !rows.clone().all(|ink| {
                has_contiguous_tatr_rule_coverage(track.clone(), |column| {
                    tatr_rule_contrasts(crop, column, ink, upper) || tatr_rule_contrasts(crop, column, ink, end)
                })
            }) {
                return false;
            }
            let coverage = track
                .clone()
                .filter(|&column| {
                    column_visible(column, &rows)
                        && (tatr_pixel_below_white_cutoff(crop, column, upper)
                            || tatr_pixel_below_white_cutoff(crop, column, end))
                        && rows.clone().all(|ink| {
                            tatr_rule_contrasts(crop, column, ink, upper) && tatr_rule_contrasts(crop, column, ink, end)
                        })
                })
                .count() as u32;
            has_tatr_rule_coverage(coverage, width) && accept(rows)
        })
    })
}

#[cfg(feature = "layout-detection")]
fn tatr_rule_track(crop: &TatrCrop, horizontal: (f32, f32)) -> std::ops::Range<u32> {
    let x = |value: f32| {
        (value * crop.sx - crop.px_left as f32)
            .round()
            .clamp(0.0, crop.width as f32) as u32
    };
    x(horizontal.0)..x(horizontal.1)
}

#[cfg(feature = "layout-detection")]
fn tatr_rule_band(crop: &TatrCrop, vertical: (f32, f32)) -> std::ops::Range<u32> {
    let y = |value: f32| {
        (value * crop.sy - crop.px_top as f32)
            .ceil()
            .clamp(0.0, crop.height as f32) as u32
    };
    y(vertical.0 + 2.0).max(1)..y(vertical.1 - 2.0).min(crop.height.saturating_sub(1))
}

#[cfg(feature = "layout-detection")]
fn tatr_cell_word_iow(
    word: &crate::pdf::table_reconstruct::HocrWord,
    (mut cell_left, cell_top, mut cell_right, cell_bottom): (f32, f32, f32, f32),
    column: usize,
    column_count: usize,
    split_outer_edges: Option<(f32, f32)>,
) -> f32 {
    if let Some((table_left, table_right)) = split_outer_edges {
        let word_left = word.left as f32;
        let word_right = word.left.saturating_add(word.width) as f32;
        if column == 0
            && word_left < table_left
            && word_right > table_left
            && table_left - word_left <= TATR_OUTER_EDGE_PADDING_MAX_PTS
        {
            cell_left = cell_left.min(word_left);
        }
        if column + 1 == column_count
            && word_right > table_right
            && word_left < table_right
            && word_right - table_right <= TATR_OUTER_EDGE_PADDING_MAX_PTS
        {
            cell_right = cell_right.max(word_right);
        }
    }
    word_hint_iow(word, cell_left, cell_top, cell_right, cell_bottom)
}

/// Append word rows the recognizer failed to consume below the grid.
///
/// Walks unconsumed word rows below the consumed region top-to-bottom; a row
/// whose words mostly fall within the table's per-column x-spans is rebuilt as
/// a grid row (each word joined into the column containing its center, or the
/// nearest column). The walk stops at the first non-aligned row so trailing
/// prose is never absorbed. Returns the updated consumed-bottom.
#[cfg(feature = "layout-detection")]
fn append_unconsumed_aligned_rows(
    grid: &mut Vec<Vec<String>>,
    words: &[&crate::pdf::table_reconstruct::HocrWord],
    word_consumed: &mut [bool],
    consumed_bottom: Option<u32>,
    converted_cells: &[Vec<(f32, f32, f32, f32)>],
) -> Option<u32> {
    /// A row is appended when at least this fraction of its words fall in column spans.
    const MIN_ALIGNED_FRACTION: f32 = 0.6;
    /// Rows with fewer words than this are never treated as table rows.
    const MIN_ROW_WORDS: usize = 3;
    /// Column x-spans are widened by this slack on both sides.
    const COLUMN_SPAN_SLACK_PTS: f32 = 4.0;

    let mut current_bottom = consumed_bottom?;
    let num_cols = grid.first().map_or(0, |r| r.len());
    if num_cols == 0 {
        return Some(current_bottom);
    }

    let mut col_spans: Vec<(f32, f32)> = Vec::with_capacity(num_cols);
    for col in 0..num_cols {
        let mut lefts: Vec<f32> = converted_cells.iter().filter_map(|r| r.get(col).map(|c| c.0)).collect();
        let mut rights: Vec<f32> = converted_cells.iter().filter_map(|r| r.get(col).map(|c| c.2)).collect();
        if lefts.is_empty() {
            return Some(current_bottom);
        }
        lefts.sort_by(f32::total_cmp);
        rights.sort_by(f32::total_cmp);
        col_spans.push((
            lefts[lefts.len() / 2] - COLUMN_SPAN_SLACK_PTS,
            rights[rights.len() / 2] + COLUMN_SPAN_SLACK_PTS,
        ));
    }

    let mut pending: Vec<usize> = (0..words.len())
        .filter(|&wi| !word_consumed[wi] && !words[wi].text.trim().is_empty() && words[wi].top >= current_bottom)
        .collect();
    if pending.is_empty() {
        return Some(current_bottom);
    }
    pending.sort_by_key(|&wi| words[wi].top);

    let same_row_tolerance = {
        let mut heights: Vec<u32> = pending.iter().map(|&wi| words[wi].height).collect();
        heights.sort_unstable();
        (heights[heights.len() / 2] / 2).clamp(2, 5)
    };

    let column_of = |w: &crate::pdf::table_reconstruct::HocrWord| -> Option<usize> {
        let center = w.left as f32 + w.width as f32 / 2.0;
        col_spans.iter().position(|&(l, r)| center >= l && center <= r)
    };
    let nearest_column = |w: &crate::pdf::table_reconstruct::HocrWord| -> usize {
        let center = w.left as f32 + w.width as f32 / 2.0;
        col_spans
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                let d1 = (center - (a.0 + a.1) / 2.0).abs();
                let d2 = (center - (b.0 + b.1) / 2.0).abs();
                d1.total_cmp(&d2)
            })
            .map_or(0, |(i, _)| i)
    };

    let mut appended_rows = 0_usize;
    let mut row_start = 0_usize;
    while row_start < pending.len() {
        let row_anchor = words[pending[row_start]].top;
        let row_end = pending[row_start..]
            .iter()
            .position(|&wi| words[wi].top.saturating_sub(row_anchor) > same_row_tolerance)
            .map(|p| row_start + p)
            .unwrap_or(pending.len());

        let row = &pending[row_start..row_end];
        let aligned = row.iter().filter(|&&wi| column_of(words[wi]).is_some()).count();
        if row.len() < MIN_ROW_WORDS || (aligned as f32 / row.len() as f32) < MIN_ALIGNED_FRACTION {
            break;
        }

        let mut row_cells: Vec<Vec<(u32, &str)>> = vec![Vec::new(); num_cols];
        for &wi in row {
            let w = words[wi];
            let col = column_of(w).unwrap_or_else(|| nearest_column(w));
            row_cells[col].push((w.left, w.text.trim()));
            word_consumed[wi] = true;
        }
        let mut grid_row = Vec::with_capacity(num_cols);
        for mut cell in row_cells {
            cell.sort_by_key(|&(x, _)| x);
            grid_row.push(
                cell.iter()
                    .map(|&(_, t)| t)
                    .filter(|t| !t.is_empty())
                    .collect::<Vec<_>>()
                    .join(" "),
            );
        }
        grid.push(grid_row);
        appended_rows += 1;

        current_bottom = row
            .iter()
            .map(|&wi| words[wi].bottom())
            .max()
            .unwrap_or(row_anchor)
            .max(current_bottom);
        row_start = row_end;
    }

    if appended_rows > 0 {
        tracing::debug!(appended_rows, "TATR: appended unconsumed aligned rows to grid");
    }
    Some(current_bottom)
}

/// Detect and fix vertically-oriented table header text.
///
/// PDFs with rotated column headers (common in wide tables) produce garbled
/// text when the PDF extractor extracts characters individually: "y t i r o h t u A o N"
/// instead of "No Authority". Detected by: ≥3 tokens, >70% single characters.
/// Fixed by joining characters and reversing (the chars are in bottom-to-top order).
#[cfg(feature = "layout-detection")]
fn fix_vertical_header_text(text: &str) -> String {
    let trimmed = text.trim();
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    if tokens.len() < 3 {
        return text.to_string();
    }
    let single_chars = tokens.iter().filter(|t| t.len() == 1).count();
    let ratio = single_chars as f32 / tokens.len() as f32;
    if ratio > 0.7 {
        let joined: String = tokens.concat();
        joined.chars().rev().collect()
    } else {
        text.to_string()
    }
}

/// Render a grid of cell text strings as a markdown table.
#[cfg(feature = "layout-detection")]
fn render_grid_as_markdown(grid: &[Vec<String>]) -> String {
    if grid.is_empty() {
        return String::new();
    }

    let max_cols = grid.iter().map(|r| r.len()).max().unwrap_or(0);
    if max_cols == 0 {
        return String::new();
    }

    let mut md = String::new();

    for (row_idx, row) in grid.iter().enumerate() {
        md.push('|');
        for col in 0..max_cols {
            let raw_cell = row.get(col).map(|s| s.as_str()).unwrap_or("");
            let cell = fix_vertical_header_text(raw_cell);
            let pipe_escaped = cell.replace('|', "\\|");
            let escaped = escape_html_entities(&pipe_escaped);
            md.push(' ');
            md.push_str(escaped.trim());
            md.push_str(" |");
        }
        md.push('\n');

        if row_idx == 0 {
            md.push('|');
            for _ in 0..max_cols {
                md.push_str(" --- |");
            }
            md.push('\n');
        }
    }

    if md.ends_with('\n') {
        md.pop();
    }
    md
}

/// Recognize tables on a native PDF page using SLANeXT structure prediction.
///
/// Unlike TATR (which works on cropped table regions), SLANeXT requires the
/// **full page image** to detect table structure. We run inference once per page,
/// then filter detected cells by RT-DETR table region bounding boxes.
///
/// Cell bboxes from SLANeXT are in full-page image coordinates. We match them
/// to RT-DETR table hint regions, then match words to cells within each table.
///
/// When `classifier` is provided, each table region is classified as wired or
/// wireless and the appropriate SLANeXT variant is used. The classifier runs on
/// the cropped table region (works on crops), then we run full-page inference
/// with the selected model.
#[cfg(feature = "layout-detection")]
#[allow(clippy::too_many_arguments)]
pub(in crate::pdf::structure) fn recognize_tables_slanet(
    page_image: &image::RgbImage,
    hints: &[LayoutHint],
    words: &[crate::pdf::table_reconstruct::HocrWord],
    page_result: &crate::pdf::structure::types::PageLayoutResult,
    page_height: f32,
    page_index: usize,
    slanet_model: &mut crate::layout::models::slanet::SlanetModel,
    classifier: Option<(
        &mut crate::layout::models::table_classifier::TableClassifier,
        &mut crate::layout::models::slanet::SlanetModel,
    )>,
) -> Vec<Table> {
    let rgb_image = page_image;
    let img_w = rgb_image.width();
    let img_h = rgb_image.height();

    let sx = img_w as f32 / page_result.page_width_pts;
    let sy = img_h as f32 / page_result.page_height_pts;

    let table_hints: Vec<&LayoutHint> = hints
        .iter()
        .filter(|h| h.class_name == LayoutHintClass::Table && h.confidence >= 0.5)
        .collect();

    if table_hints.is_empty() {
        return Vec::new();
    }

    let active_model: &mut crate::layout::models::slanet::SlanetModel = if let Some((cls, alt_model)) = classifier {
        let first_hint = table_hints[0];
        let px_left = (first_hint.left * sx).round().max(0.0) as u32;
        let px_top = ((page_height - first_hint.top) * sy).round().max(0.0) as u32;
        let px_right = (first_hint.right * sx).round().min(img_w as f32) as u32;
        let px_bottom = ((page_height - first_hint.bottom) * sy).round().min(img_h as f32) as u32;
        let crop_w = px_right.saturating_sub(px_left).max(10);
        let crop_h = px_bottom.saturating_sub(px_top).max(10);
        let crop = image::imageops::crop_imm(rgb_image, px_left, px_top, crop_w, crop_h).to_image();

        match cls.classify(&crop) {
            Ok(crate::layout::models::table_classifier::TableType::Wireless) => {
                tracing::debug!(
                    page = page_index,
                    "TableClassifier: page classified as wireless, using wireless SLANeXT"
                );
                alt_model
            }
            Ok(crate::layout::models::table_classifier::TableType::Wired) => {
                tracing::debug!(
                    page = page_index,
                    "TableClassifier: page classified as wired, using wired SLANeXT"
                );
                slanet_model
            }
            Err(e) => {
                tracing::warn!(page = page_index, "TableClassifier failed: {e}, defaulting to wired");
                slanet_model
            }
        }
    } else {
        slanet_model
    };

    tracing::trace!(
        page = page_index,
        page_image_w = img_w,
        page_image_h = img_h,
        table_hints = table_hints.len(),
        "SLANeXT: running full-page inference"
    );

    let slanet_result = match active_model.recognize(rgb_image) {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!("SLANeXT inference failed on page {}: {e}", page_index);
            return Vec::new();
        }
    };

    if slanet_result.cells.is_empty() {
        tracing::debug!(
            page = page_index,
            tokens = slanet_result.structure_tokens.len(),
            confidence = format!("{:.3}", slanet_result.confidence),
            "SLANeXT: no cells detected on full page"
        );
        return Vec::new();
    }

    tracing::debug!(
        page = page_index,
        cells = slanet_result.cells.len(),
        rows = slanet_result.num_rows,
        cols = slanet_result.num_cols,
        confidence = format!("{:.3}", slanet_result.confidence),
        "SLANeXT: full-page inference result"
    );

    let mut tables = Vec::new();

    for hint in &table_hints {
        let extended_bottom_pt = extend_table_bottom_rows(
            words,
            hint.left,
            hint.right,
            (page_height - hint.top).max(0.0),
            (page_height - hint.bottom).max(0.0),
            page_height,
        );

        let hint_img_left = hint.left * sx;
        let hint_img_top = (page_height - hint.top) * sy;
        let hint_img_right = hint.right * sx;
        let hint_img_bottom = extended_bottom_pt * sy;

        let mut matching_cells: Vec<&crate::layout::models::slanet::SlanetCell> = Vec::new();
        for cell in &slanet_result.cells {
            let cx = (cell.bbox[0] + cell.bbox[2]) / 2.0;
            let cy = (cell.bbox[1] + cell.bbox[3]) / 2.0;
            if cx >= hint_img_left && cx <= hint_img_right && cy >= hint_img_top && cy <= hint_img_bottom {
                matching_cells.push(cell);
            }
        }

        if matching_cells.is_empty() {
            tracing::trace!(
                page = page_index,
                hint_left = format!("{:.0}", hint.left),
                hint_top = format!("{:.0}", hint.top),
                "SLANeXT: no cells overlap this table hint"
            );
            continue;
        }

        let max_row = matching_cells.iter().map(|c| c.row).max().unwrap_or(0);
        let max_col = matching_cells.iter().map(|c| c.col).max().unwrap_or(0);
        let num_rows = max_row + 1;
        let num_cols = max_col + 1;

        tracing::trace!(
            page = page_index,
            matching_cells = matching_cells.len(),
            num_rows,
            num_cols,
            "SLANeXT: cells matched to table hint"
        );

        let hint_img_top = (page_height - hint.top).max(0.0);
        let hint_img_bottom = extended_bottom_pt;

        let table_words: Vec<&crate::pdf::table_reconstruct::HocrWord> = words
            .iter()
            .filter(|w| {
                if w.text.trim().is_empty() {
                    return false;
                }
                word_hint_iow(w, hint.left, hint_img_top, hint.right, hint_img_bottom) >= 0.2
            })
            .collect();

        let (grid, markdown, consumed_bottom) =
            build_slanet_cells_table(&matching_cells, num_rows, num_cols, &table_words, sx, sy);

        if markdown.is_empty() {
            tracing::debug!(page = page_index, "SLANeXT: empty markdown output for table hint");
            continue;
        }

        let total_cells = num_rows * num_cols;
        let filled_cells = grid
            .iter()
            .flat_map(|r| r.iter())
            .filter(|c| !c.trim().is_empty())
            .count();
        if total_cells > 4 && filled_cells < total_cells / 4 {
            tracing::debug!(
                page = page_index,
                total_cells,
                filled_cells,
                "SLANeXT table rejected: too few filled cells"
            );
            continue;
        }

        let table_width = hint.right - hint.left;
        let col_gap_for_tighten = compute_col_gap_for_word_refs(&table_words, table_width);
        let slanet_num_cols = grid.first().map_or(0, |r| r.len());
        let min_column_gaps = (slanet_num_cols / 2).max(1);
        let tightened_y1 = tighten_table_bbox_top(
            &table_words,
            hint_img_top,
            hint.top,
            col_gap_for_tighten,
            min_column_gaps,
            page_height,
        );

        let bounding_box = Some(crate::types::BoundingBox {
            x0: hint.left as f64,
            y0: table_bbox_bottom_from_consumed(consumed_bottom, hint.bottom, page_height),
            x1: hint.right as f64,
            y1: tightened_y1,
        });

        tables.push(Table {
            cells: grid,
            page_number: (page_index + 1) as u32,
            bounding_box,
            ..Default::default()
        });
    }

    tables
}

/// The words of one table cell, line by line and left to right within a line.
///
/// Two words share a line when their vertical extents overlap by at least half the height of the
/// shorter one, so a raised mark or a slightly offset word stays in its line.
#[cfg(feature = "layout-detection")]
fn words_in_reading_order<'a>(
    indices: impl Iterator<Item = usize>,
    word: impl Fn(usize) -> &'a crate::pdf::table_reconstruct::HocrWord,
) -> Vec<usize> {
    let mut by_height: Vec<usize> = indices.collect();
    by_height.sort_by_key(|&index| word(index).mid_y());

    // Each line is measured against its tallest word, so that a chain of offset words cannot
    // join two lines. ~keep
    let mut lines: Vec<(usize, Vec<usize>)> = Vec::new();
    for index in by_height {
        let next = word(index);
        match lines.last_mut() {
            Some((tallest, line)) if share_a_line(word(*tallest), next) => {
                if next.height > word(*tallest).height {
                    *tallest = index;
                }
                line.push(index);
            }
            _ => lines.push((index, vec![index])),
        }
    }
    lines
        .into_iter()
        .flat_map(|(_, mut line)| {
            line.sort_by_key(|&index| word(index).left);
            line
        })
        .collect()
}

#[cfg(feature = "layout-detection")]
fn share_a_line(a: &crate::pdf::table_reconstruct::HocrWord, b: &crate::pdf::table_reconstruct::HocrWord) -> bool {
    let overlap = a.bottom().min(b.bottom()).saturating_sub(a.top.max(b.top));
    overlap.saturating_mul(2) >= a.height.min(b.height).max(1)
}

/// Build markdown table from SLANeXT cells matched to a single table region.
///
/// `cells` are already filtered to those overlapping the RT-DETR table hint.
/// Cell bboxes are in full-page image pixel coords; convert to PDF coords for
/// word matching.
#[cfg(feature = "layout-detection")]
fn build_slanet_cells_table(
    cells: &[&crate::layout::models::slanet::SlanetCell],
    num_rows: usize,
    num_cols: usize,
    words: &[&crate::pdf::table_reconstruct::HocrWord],
    sx: f32,
    sy: f32,
) -> (Vec<Vec<String>>, String, Option<u32>) {
    if cells.is_empty() || num_rows == 0 || num_cols == 0 {
        return (Vec::new(), String::new(), None);
    }

    let min_row = cells.iter().map(|c| c.row).min().unwrap_or(0);
    let min_col = cells.iter().map(|c| c.col).min().unwrap_or(0);

    let grid_rows = num_rows.min(cells.iter().map(|c| c.row - min_row + 1).max().unwrap_or(1));
    let grid_cols = num_cols.min(cells.iter().map(|c| c.col - min_col + 1).max().unwrap_or(1));

    let mut grid: Vec<Vec<String>> = (0..grid_rows).map(|_| vec![String::new(); grid_cols]).collect();

    let converted_cells: Vec<(usize, usize, f32, f32, f32, f32)> = cells
        .iter()
        .map(|cell| {
            let cell_left = cell.bbox[0] / sx;
            let cell_top = cell.bbox[1] / sy;
            let cell_right = cell.bbox[2] / sx;
            let cell_bottom = cell.bbox[3] / sy;
            (
                cell.row - min_row,
                cell.col - min_col,
                cell_left,
                cell_top,
                cell_right,
                cell_bottom,
            )
        })
        .collect();

    let mut word_assignments: Vec<(usize, usize, f32, f32)> = Vec::new();
    let mut consumed_bottom: Option<u32> = None;

    for (wi, &word) in words.iter().enumerate() {
        let mut best_iow: f32 = 0.0;
        let mut best_cell_idx: usize = 0;

        for (ci, &(_row, _col, cl, ct, cr, cb)) in converted_cells.iter().enumerate() {
            let iow = word_hint_iow(word, cl, ct, cr, cb);
            if iow > best_iow {
                best_iow = iow;
                best_cell_idx = ci;
            }
        }

        if best_iow >= 0.2 {
            let cx = word.left as f32 + word.width as f32 / 2.0;
            let cy = word.top as f32 + word.height as f32 / 2.0;
            word_assignments.push((wi, best_cell_idx, cx, cy));
            let word_bottom = word.bottom();
            consumed_bottom = Some(consumed_bottom.map_or(word_bottom, |b| b.max(word_bottom)));
        }
    }

    let mut cell_word_groups: Vec<Vec<(usize, f32, f32)>> = vec![Vec::new(); cells.len()];
    for &(wi, cell_idx, cx, cy) in &word_assignments {
        if cell_idx < cell_word_groups.len() {
            cell_word_groups[cell_idx].push((wi, cx, cy));
        }
    }

    let assigned_count = cell_word_groups.iter().filter(|g| !g.is_empty()).count();
    tracing::trace!(
        total_words = words.len(),
        assigned_words = word_assignments.len(),
        cells_with_words = assigned_count,
        total_cells = cells.len(),
        "SLANeXT: word-to-cell assignment complete"
    );

    for (ci, group) in cell_word_groups.iter().enumerate() {
        let text: String = words_in_reading_order(group.iter().map(|&(wi, _, _)| wi), |wi| words[wi])
            .into_iter()
            .map(|wi| words[wi].text.trim())
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join(" ");

        let (row, col) = (converted_cells[ci].0, converted_cells[ci].1);
        if row < grid_rows && col < grid_cols {
            grid[row][col] = text;
        }
    }

    let markdown = render_grid_as_markdown(&grid);
    (grid, markdown, consumed_bottom)
}

/// Compute the adaptive column-gap threshold for a slice of `&HocrWord` references.
///
/// Mirrors the logic in `tables::compute_adaptive_column_gap` for borrowed slices.
#[cfg(feature = "layout-detection")]
fn compute_col_gap_for_word_refs(words: &[&crate::pdf::table_reconstruct::HocrWord], table_width: f32) -> u32 {
    let mut gaps: Vec<u32> = Vec::new();

    if words.len() >= 4 {
        let mut heights: Vec<u32> = words.iter().map(|w| w.height).collect();
        heights.sort_unstable();
        let median_h = heights[heights.len() / 2];
        let row_tolerance = (median_h / 2).max(3);

        let mut sorted: Vec<(u32, u32, u32)> = words
            .iter()
            .map(|w| {
                let yc = w.mid_y();
                (yc, w.left, w.right())
            })
            .collect();
        sorted.sort_by_key(|&(yc, x, _)| (yc, x));

        let mut row_start = 0;
        while row_start < sorted.len() {
            let row_yc = sorted[row_start].0;
            let mut row_end = row_start + 1;
            while row_end < sorted.len() && sorted[row_end].0.abs_diff(row_yc) <= row_tolerance {
                row_end += 1;
            }
            for i in row_start + 1..row_end {
                let prev_right = sorted[i - 1].2;
                let curr_left = sorted[i].1;
                if curr_left > prev_right {
                    gaps.push(curr_left - prev_right);
                }
            }
            row_start = row_end;
        }
    }

    if gaps.len() >= 3 {
        gaps.sort_unstable();
        let large_gaps: Vec<u32> = gaps.iter().copied().filter(|&g| g >= 40).collect();
        if !large_gaps.is_empty() {
            let median_gap = large_gaps[large_gaps.len() / 2];
            return (median_gap / 2).clamp(20, 60);
        } else {
            let median_gap = gaps[gaps.len() / 2];
            return (median_gap * 3).clamp(20, 60);
        }
    }

    if table_width < 200.0 {
        10
    } else if table_width < 400.0 {
        15
    } else if table_width < 600.0 {
        20
    } else {
        30
    }
}

/// Extend a table's bottom edge across word rows that continue its column structure.
///
/// The layout model's Table bbox often underestimates the table's bottom edge,
/// cutting off the last rows (e.g. the final states on the NICS form). Words
/// below the hint never reach table recognition — the TATR crop and the
/// word-to-cell matching are both bounded by the hint — and the missing rows
/// silently vanish from the output.
///
/// Strategy: learn the table's column x-positions from the words inside the
/// hint (left edges for text columns, right edges for right-aligned numeric
/// columns), then walk word rows strictly below the hint bottom in image-y
/// order. A row continues the table while most of its words align with known
/// column positions; the walk stops at the first non-aligned row so trailing
/// paragraphs are never swallowed. Alignment is robust for dense many-column
/// tables where inter-column gaps are too small for gap-based heuristics.
/// The extension is capped at half the hinted table height.
///
/// All coordinates are in HocrWord space (PDF-point units, image-oriented y).
/// Returns the extended bottom, `>= hint_img_bottom`.
#[cfg(feature = "layout-detection")]
fn extend_table_bottom_rows(
    words: &[crate::pdf::table_reconstruct::HocrWord],
    hint_left: f32,
    hint_right: f32,
    hint_img_top: f32,
    hint_img_bottom: f32,
    page_height: f32,
) -> f32 {
    /// Downward margin so the last continuation row's descenders stay inside the bbox.
    const TABLE_BBOX_BOTTOM_EXTEND_MARGIN_PTS: u32 = 4;
    /// The extension may grow the table by at most this fraction of its hinted height.
    const MAX_EXTENSION_FRACTION: f32 = 0.5;
    /// Column x-positions are quantized to bins of this width.
    const X_BIN_PTS: u32 = 4;
    /// A bin is a column position if words from at least this many rows hit it.
    const MIN_BIN_COUNT: u32 = 3;
    /// A row continues the table when at least this fraction of its words align.
    const MIN_ALIGNED_FRACTION: f32 = 0.6;
    /// Rows with fewer words than this are never treated as table rows.
    const MIN_ROW_WORDS: usize = 3;

    let horizontally_in_hint = |w: &crate::pdf::table_reconstruct::HocrWord| {
        !w.text.trim().is_empty() && w.right() as f32 >= hint_left && (w.left as f32) <= hint_right
    };

    let in_hint: Vec<&crate::pdf::table_reconstruct::HocrWord> = words
        .iter()
        .filter(|w| horizontally_in_hint(w) && (w.top as f32) >= hint_img_top && (w.top as f32) < hint_img_bottom)
        .collect();
    if in_hint.len() < 4 {
        return hint_img_bottom;
    }

    let mut left_bins: ahash::AHashMap<u32, u32> = ahash::AHashMap::new();
    let mut right_bins: ahash::AHashMap<u32, u32> = ahash::AHashMap::new();
    for w in &in_hint {
        *left_bins.entry(w.left / X_BIN_PTS).or_insert(0) += 1;
        *right_bins.entry(w.right() / X_BIN_PTS).or_insert(0) += 1;
    }
    let bin_hit = |bins: &ahash::AHashMap<u32, u32>, bin: u32| {
        (bin.saturating_sub(1)..=bin + 1).any(|b| bins.get(&b).copied().unwrap_or(0) >= MIN_BIN_COUNT)
    };
    let word_aligns = |w: &crate::pdf::table_reconstruct::HocrWord| {
        bin_hit(&left_bins, w.left / X_BIN_PTS) || bin_hit(&right_bins, w.right() / X_BIN_PTS)
    };

    let same_row_tolerance = {
        let mut heights: Vec<u32> = in_hint.iter().map(|w| w.height).collect();
        heights.sort_unstable();
        (heights[heights.len() / 2] / 2).clamp(2, 5)
    };

    let hint_height = (hint_img_bottom - hint_img_top).max(0.0);
    let max_bottom = (hint_img_bottom + hint_height * MAX_EXTENSION_FRACTION).min(page_height);

    let mut below: Vec<&crate::pdf::table_reconstruct::HocrWord> = words
        .iter()
        .filter(|w| horizontally_in_hint(w) && (w.top as f32) >= hint_img_bottom && (w.top as f32) < max_bottom)
        .collect();
    tracing::debug!(
        hint_img_bottom,
        max_bottom,
        same_row_tolerance,
        in_hint_words = in_hint.len(),
        below_words = below.len(),
        "extend_table_bottom_rows: calibration"
    );
    if below.is_empty() {
        return hint_img_bottom;
    }
    below.sort_by_key(|w| w.top);

    let mut extended_bottom = hint_img_bottom;
    let mut row_start = 0_usize;
    while row_start < below.len() {
        let row_anchor = below[row_start].top;
        let row_end = below[row_start..]
            .iter()
            .position(|w| w.top.saturating_sub(row_anchor) > same_row_tolerance)
            .map(|p| row_start + p)
            .unwrap_or(below.len());

        let row_words = row_end - row_start;
        let aligned = below[row_start..row_end].iter().filter(|w| word_aligns(w)).count();
        let aligned_fraction = aligned as f32 / row_words as f32;
        tracing::debug!(row_anchor, row_words, aligned, "extend_table_bottom_rows: row");
        if row_words < MIN_ROW_WORDS || aligned_fraction < MIN_ALIGNED_FRACTION {
            break;
        }
        let row_bottom = below[row_start..row_end]
            .iter()
            .map(|w| w.bottom())
            .max()
            .unwrap_or(row_anchor);
        extended_bottom = (row_bottom.saturating_add(TABLE_BBOX_BOTTOM_EXTEND_MARGIN_PTS) as f32).min(max_bottom);
        row_start = row_end;
    }

    tracing::debug!(hint_img_bottom, extended_bottom, "extend_table_bottom_rows: result");
    extended_bottom
}

/// Table bbox bottom edge (PDF y0) from the lowest word consumed into the grid.
///
/// Falls back to the raw hint bottom when the recognizer consumed no words.
/// Using the consumed extent instead of the hint keeps
/// `filter_segments_by_table_bboxes` from suppressing text the recognizer did
/// not actually place in the table (the silent-text-loss failure mode).
#[cfg(feature = "layout-detection")]
fn table_bbox_bottom_from_consumed(consumed_bottom: Option<u32>, hint_bottom_pdf: f32, page_height: f32) -> f64 {
    /// Small downward margin so the last row's descenders stay inside the bbox.
    /// Mirrors `TABLE_BBOX_TOP_TIGHTEN_MARGIN_PTS` on the top edge.
    const TABLE_BBOX_BOTTOM_MARGIN_PTS: u32 = 4;

    match consumed_bottom {
        Some(bottom) => (page_height - bottom.saturating_add(TABLE_BBOX_BOTTOM_MARGIN_PTS) as f32).max(0.0) as f64,
        None => hint_bottom_pdf as f64,
    }
}

/// Tighten the table bounding-box top edge to the first row with genuine column structure.
///
/// The layout model hint bbox often extends above the actual table grid to cover
/// an adjacent header/metadata block (e.g. "Precinct RUN 12/3/2014" on election
/// pages).  Using raw `hint.top` as `bbox.y1` causes
/// `filter_segments_by_table_bboxes` to suppress those header paragraphs, making
/// them invisible in the extraction output.
///
/// Strategy: walk word rows in image-y order (ascending = top-of-page first).
/// The first row whose words span at least `min_column_gaps` gaps ≥ `col_gap` is
/// the first genuine table content row.  Setting `min_column_gaps` to
/// `(num_table_cols / 2).max(1)` lets header rows with 1–2 text blocks pass
/// through while still accepting sparse table rows.
///
/// Returns the tightened PDF y coordinate (≤ `hint_top_pdf`).
#[cfg(feature = "layout-detection")]
fn tighten_table_bbox_top(
    table_words: &[&crate::pdf::table_reconstruct::HocrWord],
    unpadded_hint_img_top: f32,
    hint_top_pdf: f32,
    col_gap: u32,
    min_column_gaps: usize,
    page_height: f32,
) -> f64 {
    /// Small upward margin (image pts) added to the first-row top so that the
    /// row's own top edge is fully inside the bbox.  Must match the constant
    /// `TABLE_BBOX_TOP_TIGHTEN_MARGIN_PTS` in `tables.rs`.
    const TABLE_BBOX_TOP_TIGHTEN_MARGIN_PTS: u32 = 4;
    const SAME_ROW_TOLERANCE_PTS: u32 = 5;

    let mut sorted: Vec<&crate::pdf::table_reconstruct::HocrWord> = table_words.to_vec();
    sorted.sort_by_key(|w| w.top);

    let mut first_table_row_top: Option<u32> = None;
    let mut row_start = 0_usize;
    while row_start < sorted.len() {
        let row_anchor = sorted[row_start].top;
        let row_end = sorted[row_start..]
            .iter()
            .position(|w| w.top.saturating_sub(row_anchor) > SAME_ROW_TOLERANCE_PTS)
            .map(|p| row_start + p)
            .unwrap_or(sorted.len());

        let mut left_rights: Vec<(u32, u32)> = sorted[row_start..row_end].iter().map(|w| (w.left, w.right())).collect();
        left_rights.sort_by_key(|&(l, _)| l);
        let n_col_gaps = left_rights
            .windows(2)
            .filter(|pair| pair[1].0.saturating_sub(pair[0].1) >= col_gap)
            .count();
        if n_col_gaps >= min_column_gaps {
            first_table_row_top = Some(row_anchor);
            break;
        }
        row_start = row_end;
    }

    let img_top = first_table_row_top.unwrap_or(unpadded_hint_img_top as u32);
    let img_top_with_margin = img_top.saturating_sub(TABLE_BBOX_TOP_TIGHTEN_MARGIN_PTS);
    let pdf_top = page_height - img_top_with_margin as f32;
    (pdf_top as f64).min(hint_top_pdf as f64)
}

#[cfg(test)]
#[cfg(feature = "layout-detection")]
mod tests {
    use super::{
        RecognizedTatrTable, TatrGridOutput, collect_tatr_words, compute_col_gap_for_word_refs,
        extend_table_bottom_rows, ranked_split_candidates, recognize_hint_with_optional_split, recurring_tracks,
        side_by_side_table_plans, split_child_is_credible, table_bbox_bottom_from_consumed, tatr_cell_word_iow,
        tatr_grid_is_credible, tighten_table_bbox_top,
    };
    use crate::pdf::structure::types::{LayoutHint, LayoutHintClass};
    use crate::pdf::table_reconstruct::HocrWord;
    use crate::types::{BoundingBox, Table};

    fn make_word(text: &str, left: u32, top: u32, width: u32, height: u32) -> HocrWord {
        HocrWord {
            text: text.to_string(),
            left,
            top,
            width,
            height,
            confidence: 95.0,
        }
    }

    #[test]
    fn should_order_the_words_of_a_cell_by_line_then_left_edge() {
        let words = [
            make_word("income", 40, 9, 30, 10),
            make_word("Net", 10, 10, 20, 10),
            make_word("1", 72, 8, 4, 6),
            make_word("2024", 40, 24, 20, 10),
            make_word("fiscal", 10, 25, 25, 10),
        ];

        let ordered = super::words_in_reading_order(0..words.len(), |index| &words[index]);

        let text: Vec<&str> = ordered.iter().map(|&index| words[index].text.as_str()).collect();
        assert_eq!(text, ["Net", "income", "1", "fiscal", "2024"]);
    }

    #[test]
    fn separates_an_aligned_first_record_from_the_header_into_the_empty_model_row() {
        let words = [
            make_word("Zip", 4, 10, 8, 6),
            make_word("Code", 11, 10, 12, 6),
            make_word("Peril 1", 35, 10, 15, 6),
            make_word("Peril 2", 65, 10, 15, 6),
            make_word("84001", 10, 20, 15, 6),
            make_word("1.155", 35, 20, 15, 6),
            make_word("0.709", 65, 20, 15, 6),
            make_word("Neighbor", 7, 10, 4, 6),
            make_word("Tall neighbor", 0, 0, 14, 26),
        ];
        let refs = words.iter().collect::<Vec<_>>();
        let header_bounds = vec![
            (11.0, 12.0, 28.0, 26.0),
            (30.0, 12.0, 60.0, 26.0),
            (60.0, 12.0, 90.0, 26.0),
        ];
        let bounds = vec![
            header_bounds.clone(),
            header_bounds
                .iter()
                .map(|&(left, _, right, _)| (left, 24.0, right, 34.0))
                .collect(),
        ];
        let original = vec![
            vec![
                vec![(1, 17.0, 13.0), (4, 17.5, 23.0)],
                vec![(2, 42.5, 13.0), (5, 42.5, 23.0)],
                vec![(3, 72.5, 13.0), (6, 72.5, 23.0)],
            ],
            vec![vec![]; 3],
        ];
        let mut crop = super::TatrCrop {
            image: image::RgbImage::from_pixel(100, 50, image::Rgb([255; 3])),
            px_left: 0,
            px_top: 0,
            width: 100,
            height: 50,
            sx: 1.0,
            sy: 1.0,
            extended_bottom_pt: 50.0,
        };
        let mut partial_overlap_header = original.clone();
        let mut untouched = [false, true, true, true, true, true, true, false, false];
        super::separate_tatr_header_and_first_record(
            &mut partial_overlap_header,
            &bounds,
            &refs,
            &mut untouched,
            &crop,
        );
        assert_eq!(partial_overlap_header, original);
        assert!(!untouched[0]);
        for y in 16..=20 {
            for x in 11..90 {
                crop.image.put_pixel(x, y, image::Rgb([180; 3]));
            }
        }
        super::separate_tatr_header_and_first_record(
            &mut partial_overlap_header,
            &bounds,
            &refs,
            &mut untouched,
            &crop,
        );
        assert_eq!(partial_overlap_header, original);
        assert_eq!(untouched, [false, true, true, true, true, true, true, false, false]);
        for (above, below) in [(220, 220), (255, 220), (220, 255)] {
            for x in 11..90 {
                for (y, shade) in [(16, above), (17, 219), (18, 219), (19, below), (20, 255)] {
                    crop.image.put_pixel(x, y, image::Rgb([shade; 3]));
                }
            }
            assert!(!super::has_tatr_source_separator(&crop, 11.0, 90.0, 13.0, 23.0));
        }
        for y in 16..=20 {
            for x in 11..90 {
                let shade = if y == 18 || matches!(x, 30 | 60) { 0 } else { 255 };
                crop.image.put_pixel(x, y, image::Rgb([shade; 3]));
            }
        }
        let mut cells = original.clone();
        let mut consumed = [false, true, true, true, true, true, true, false, false];
        super::separate_tatr_header_and_first_record(&mut cells, &bounds, &refs, &mut consumed, &crop);
        assert_eq!(
            cells[1],
            [vec![(4, 17.5, 23.0)], vec![(5, 42.5, 23.0)], vec![(6, 72.5, 23.0)]]
        );
        assert_eq!(
            cells[0],
            [
                vec![(1, 17.0, 13.0), (0, 8.0, 13.0)],
                vec![(2, 42.5, 13.0)],
                vec![(3, 72.5, 13.0)]
            ]
        );
        assert_eq!(consumed, [true, true, true, true, true, true, true, false, false]);

        let numeric_header_bounds = vec![
            bounds[0].clone(),
            bounds[1]
                .iter()
                .map(|&(left, _, right, _)| (left, 28.0, right, 38.0))
                .collect(),
        ];
        let mut numeric_header = original.clone();
        let original_consumed = [false, true, true, true, true, true, true, false, false];
        let mut header_consumed = original_consumed;
        super::separate_tatr_header_and_first_record(
            &mut numeric_header,
            &numeric_header_bounds,
            &refs,
            &mut header_consumed,
            &crop,
        );
        assert_eq!(numeric_header, original);
        assert_eq!(header_consumed, original_consumed);

        let mut misaligned = original;
        misaligned[0][2][1].2 += 4.0;
        let expected = misaligned.clone();
        super::separate_tatr_header_and_first_record(&mut misaligned, &bounds, &refs, &mut consumed, &crop);
        assert_eq!(misaligned, expected);
    }

    fn table_hint() -> LayoutHint {
        LayoutHint {
            class_name: LayoutHintClass::Table,
            confidence: 0.95,
            left: 0.0,
            bottom: 0.0,
            right: 200.0,
            top: 100.0,
        }
    }

    fn side_by_side_words() -> Vec<HocrWord> {
        let mut words = Vec::new();
        for row in 0..5 {
            let top = 10 + row * 15;
            words.push(make_word("Fund", 10, top, 20, 8));
            words.push(make_word("1.0", 40, top, 10, 8));
            words.push(make_word("10.0", 70, top, 10, 8));
            words.push(make_word("Fund", 110, top, 20, 8));
            words.push(make_word("1.0", 140, top, 10, 8));
            words.push(make_word("10.0", 170, top, 10, 8));
        }
        words
    }

    fn unpadded_split_seam(hint: &LayoutHint, words: &[HocrWord]) -> f32 {
        let table_words: Vec<_> = words.iter().collect();
        let semantic_tracks = recurring_tracks(&table_words, |word| {
            word.text.chars().any(char::is_alphabetic).then_some(word.left as f32)
        });
        let numeric_tracks = recurring_tracks(&table_words, |word| {
            word.text
                .chars()
                .any(|character| character.is_ascii_digit())
                .then_some((word.left + word.width) as f32)
        });
        ranked_split_candidates(&semantic_tracks, &numeric_tracks, &table_words, hint)
            .first()
            .expect("unmodified hint should have a split candidate")
            .seam
    }

    fn recognized_table(hint: &LayoutHint, allowed: Option<&std::collections::BTreeSet<usize>>) -> RecognizedTatrTable {
        let eligible_word_ids = allowed
            .cloned()
            .unwrap_or_else(|| (0..30).collect::<std::collections::BTreeSet<_>>());
        RecognizedTatrTable {
            grid: None,
            table: Table {
                cells: vec![
                    vec!["name".to_string(), "value".to_string()],
                    vec!["Fund".to_string(), "10.0".to_string()],
                ],
                page_number: 1,
                bounding_box: Some(BoundingBox {
                    x0: hint.left as f64,
                    y0: hint.bottom as f64,
                    x1: hint.right as f64,
                    y1: hint.top as f64,
                }),
                ..Default::default()
            },
            consumed_word_ids: eligible_word_ids.clone(),
            eligible_word_ids,
        }
    }

    #[test]
    fn genuine_three_by_three_tables_split_on_mirrored_tracks() {
        let plans = side_by_side_table_plans(&table_hint(), &side_by_side_words(), 100.0);
        let plan = plans.first().expect("mirrored tables should split");

        assert!(plan.children[0].right > 80.0 && plan.children[0].right < 110.0);
        assert_eq!(plan.children[0].right, plan.children[1].left);
        assert!(plan.children[0].left < plan.children[1].left);
    }

    #[test]
    fn split_outer_cell_matching_does_not_move_crop_or_center_seam() {
        let mut words = side_by_side_words();
        words[0].text = "Sixth".to_string();
        let mut hint = table_hint();
        hint.left = 12.0;
        hint.right = 188.0;
        let original_seam = unpadded_split_seam(&hint, &words);

        let mut attempts = Vec::new();
        let tables = recognize_hint_with_optional_split(&hint, &words, 100.0, |candidate, allowed| {
            attempts.push((candidate.left, candidate.right, allowed.cloned()));
            Some(recognized_table(candidate, allowed))
        });

        assert_eq!(tables.len(), 2, "outer matching must preserve atomic split recognition");
        assert_eq!(attempts.len(), 2, "credible children should avoid parent fallback");
        assert_eq!(attempts[0].0, hint.left, "left inference crop must remain unchanged");
        assert_eq!(
            attempts[0].1, original_seam,
            "outer cell matching must not move the center seam"
        );
        assert_eq!(
            attempts[1].0, original_seam,
            "right child must still begin at the center seam"
        );
        assert_eq!(attempts[1].1, hint.right, "right inference crop must remain unchanged");
    }

    #[test]
    fn split_outer_cell_matching_retains_crossing_left_prefix() {
        let prefix = make_word("Sixth", 10, 20, 5, 10);
        let cell = (20.0, 15.0, 80.0, 35.0);

        assert_eq!(
            tatr_cell_word_iow(&prefix, cell, 0, 3, None),
            0.0,
            "the unchanged TATR cell must not already match the clipped prefix"
        );
        assert!(
            tatr_cell_word_iow(&prefix, cell, 0, 3, Some((12.0, 188.0))) >= 0.2,
            "a prefix crossing the left detector edge by two points should match the outermost cell"
        );
    }

    #[test]
    fn split_outer_cell_matching_is_bounded_and_requires_edge_crossing() {
        let cell = (20.0, 15.0, 80.0, 35.0);
        let too_far = make_word("far", 7, 20, 8, 10);
        let wholly_outside = make_word("outside", 9, 20, 2, 10);
        let touching_left_edge = make_word("touching", 9, 20, 3, 10);

        assert_eq!(
            tatr_cell_word_iow(&too_far, cell, 0, 3, Some((12.0, 188.0))),
            0.0,
            "matching must not expand more than four points"
        );
        assert_eq!(
            tatr_cell_word_iow(&wholly_outside, cell, 0, 3, Some((12.0, 188.0))),
            0.0,
            "words that do not cross the detector edge must remain excluded"
        );
        assert_eq!(
            tatr_cell_word_iow(&touching_left_edge, cell, 0, 3, Some((12.0, 188.0))),
            0.0,
            "words that only touch the detector edge must remain excluded"
        );
    }

    #[test]
    fn split_outer_cell_matching_handles_right_edge_symmetrically() {
        let suffix = make_word("suffix", 187, 20, 4, 10);
        let touching_right_edge = make_word("touching", 188, 20, 3, 10);
        let cell = (120.0, 15.0, 180.0, 35.0);

        assert_eq!(
            tatr_cell_word_iow(&suffix, cell, 2, 3, None),
            0.0,
            "the unchanged TATR cell must not already match the clipped suffix"
        );
        assert!(
            tatr_cell_word_iow(&suffix, cell, 2, 3, Some((12.0, 188.0))) >= 0.2,
            "a suffix crossing the right detector edge by three points should match the outermost cell"
        );
        assert_eq!(
            tatr_cell_word_iow(&touching_right_edge, cell, 2, 3, Some((12.0, 188.0))),
            0.0,
            "words that only touch the right detector edge must remain excluded"
        );
    }

    #[test]
    fn blackrock_observed_tracks_reach_live_center_seam() {
        let hint = LayoutHint {
            class_name: LayoutHintClass::Table,
            confidence: 0.95,
            left: 18.0,
            bottom: 0.0,
            right: 573.0,
            top: 120.0,
        };
        let mut words = Vec::new();
        for row in 0..5 {
            let top = 10 + row * 18;
            words.push(make_word("Holding", 27, top, 55, 9));
            words.push(make_word("1.0", 150, top, 20, 9));
            words.push(make_word("10.0", 215, top, 20, 9));
            words.push(make_word("100.0", 260, top, 22, 9));
            words.push(make_word("Holding", 318, top, 55, 9));
            words.push(make_word("1.0", 441, top, 20, 9));
            words.push(make_word("10.0", 506, top, 20, 9));
            words.push(make_word("100.0", 551, top, 22, 9));
        }

        let plans = side_by_side_table_plans(&hint, &words, 120.0);
        let seam = plans.first().expect("BlackRock geometry should reach split").children[0].right;
        assert!((282.0..318.0).contains(&seam), "unexpected seam: {seam}");
    }

    #[test]
    fn split_tries_later_translation_and_seam_candidates() {
        let mut words = side_by_side_words();
        for row in 0..5 {
            words.push(make_word("Decoy", 90, 10 + row * 15, 5, 8));
        }

        assert!(side_by_side_table_plans(&table_hint(), &words, 100.0).len() >= 2);
    }

    #[test]
    fn seam_partitions_every_word_exactly_once() {
        let words = side_by_side_words();
        let plans = side_by_side_table_plans(&table_hint(), &words, 100.0);
        let ownership = &plans.first().expect("split plan").ownership;
        let union: std::collections::BTreeSet<_> = ownership[0].union(&ownership[1]).copied().collect();

        assert!(ownership[0].is_disjoint(&ownership[1]));
        assert_eq!(union, (0..words.len()).collect());
    }

    #[test]
    fn padding_edge_words_are_owned_once_and_preserved_for_children() {
        let hint = LayoutHint {
            class_name: LayoutHintClass::Table,
            confidence: 0.95,
            left: 18.0,
            bottom: 0.0,
            right: 573.0,
            top: 120.0,
        };
        let mut words = Vec::new();
        for row in 0..5 {
            let top = 10 + row * 18;
            words.push(make_word("Holding", 27, top, 55, 9));
            words.push(make_word("1.0", 150, top, 20, 9));
            words.push(make_word("10.0", 260, top, 22, 9));
            words.push(make_word("Holding", 318, top, 55, 9));
            words.push(make_word("1.0", 441, top, 20, 9));
            words.push(make_word("10.0", 551, top, 22, 9));
        }
        words.push(make_word("left-pad", 10, 10, 10, 9));
        words.push(make_word("right-pad", 573, 10, 10, 9));

        let plan = side_by_side_table_plans(&hint, &words, 120.0)
            .into_iter()
            .next()
            .expect("split plan");
        let union: std::collections::BTreeSet<_> = plan.ownership[0].union(&plan.ownership[1]).copied().collect();
        assert!(plan.ownership[0].is_disjoint(&plan.ownership[1]));
        assert_eq!(union, (0..words.len()).collect());

        for (child, owned) in plan.children.iter().zip(plan.ownership.iter()) {
            let child_words = collect_tatr_words(child, &words, Some(owned), 120.0, 120.0);
            let child_ids: std::collections::BTreeSet<_> =
                child_words.into_iter().map(|(word_id, _)| word_id).collect();
            assert_eq!(&child_ids, owned);
        }

        let mut lossy_child = recognized_table(&plan.children[0], Some(&plan.ownership[0]));
        lossy_child.consumed_word_ids = lossy_child
            .eligible_word_ids
            .iter()
            .take(lossy_child.eligible_word_ids.len() / 2 - 1)
            .copied()
            .collect();
        assert!(!split_child_is_credible(&lossy_child));
    }

    #[test]
    fn sparse_appended_row_preserves_original_model_density() {
        let mut grid = vec![vec![String::new(); 4]; 6];
        for cell in grid.iter_mut().flatten().take(5) {
            *cell = "value".to_string();
        }
        let output = TatrGridOutput {
            grid,
            markdown: "| value |".to_string(),
            consumed_bottom: Some(10),
            consumed_word_indices: vec![0, 1, 2, 3, 4],
            model_grid_cell_count: 20,
            source_row_bands: Vec::new(),
            source_placements: Vec::new(),
        };

        assert!(tatr_grid_is_credible(&output, 0, false));
    }

    #[test]
    fn phantom_second_column_is_rejected_by_default() {
        let output = TatrGridOutput {
            grid: (0..5)
                .map(|row| vec![format!("prose row {row}"), String::new()])
                .collect(),
            markdown: "| prose |  |".to_string(),
            consumed_bottom: Some(10),
            consumed_word_indices: (0..5).collect(),
            model_grid_cell_count: 10,
            source_row_bands: Vec::new(),
            source_placements: Vec::new(),
        };

        assert!(!tatr_grid_is_credible(&output, 0, false));
    }

    #[test]
    fn phantom_second_column_honors_single_column_opt_in() {
        let output = TatrGridOutput {
            grid: (0..5).map(|row| vec![format!("value {row}"), String::new()]).collect(),
            markdown: "| value |  |".to_string(),
            consumed_bottom: Some(10),
            consumed_word_indices: (0..5).collect(),
            model_grid_cell_count: 10,
            source_row_bands: Vec::new(),
            source_placements: Vec::new(),
        };

        assert!(tatr_grid_is_credible(&output, 0, true));
    }

    #[test]
    fn sparse_two_effective_columns_are_credible() {
        let output = TatrGridOutput {
            grid: vec![
                vec!["left 1".to_string(), String::new(), String::new()],
                vec!["left 2".to_string(), String::new(), String::new()],
                vec!["left 3".to_string(), String::new(), "right".to_string()],
                vec![String::new(), String::new(), String::new()],
                vec![String::new(), String::new(), String::new()],
            ],
            markdown: "| left |  | right |".to_string(),
            consumed_bottom: Some(10),
            consumed_word_indices: (0..4).collect(),
            model_grid_cell_count: 15,
            source_row_bands: Vec::new(),
            source_placements: Vec::new(),
        };

        assert!(tatr_grid_is_credible(&output, 0, false));
    }

    #[test]
    fn ragged_grid_counts_populated_columns_beyond_first_row() {
        let output = TatrGridOutput {
            grid: vec![
                vec!["left header".to_string()],
                vec!["left".to_string(), String::new(), "right".to_string()],
            ],
            markdown: "| left |  | right |".to_string(),
            consumed_bottom: Some(10),
            consumed_word_indices: (0..3).collect(),
            model_grid_cell_count: 6,
            source_row_bands: Vec::new(),
            source_placements: Vec::new(),
        };

        assert!(tatr_grid_is_credible(&output, 0, false));
    }

    #[test]
    fn split_recognition_is_atomic_and_falls_back_to_parent() {
        let hint = table_hint();
        let mut calls = Vec::new();
        let tables = recognize_hint_with_optional_split(&hint, &side_by_side_words(), 100.0, |candidate, allowed| {
            calls.push((candidate.left, candidate.right));
            if candidate.left > 0.0 {
                None
            } else {
                Some(recognized_table(candidate, allowed))
            }
        });

        assert_eq!(tables.len(), 1);
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[2], (hint.left, hint.right));
        assert_eq!(tables[0].table.bounding_box.as_ref().map(|bbox| bbox.x1), Some(200.0));
    }

    #[test]
    fn split_recognition_emits_children_left_to_right() {
        let hint = table_hint();
        let tables = recognize_hint_with_optional_split(&hint, &side_by_side_words(), 100.0, |candidate, allowed| {
            Some(recognized_table(candidate, allowed))
        });

        assert_eq!(tables.len(), 2);
        let left = tables[0].table.bounding_box.as_ref().expect("left bbox");
        let right = tables[1].table.bounding_box.as_ref().expect("right bbox");
        assert!(left.x0 < right.x0);
        assert_eq!(left.x1, right.x0);
    }

    #[test]
    fn split_recognition_rejects_sparse_child_topology() {
        let hint = table_hint();
        let mut calls = 0;
        let tables = recognize_hint_with_optional_split(&hint, &side_by_side_words(), 100.0, |candidate, allowed| {
            calls += 1;
            if calls == 2 {
                let mut sparse = recognized_table(candidate, allowed);
                sparse.table = Table {
                    cells: vec![vec!["value".to_string()]],
                    page_number: 1,
                    bounding_box: None,
                    ..Default::default()
                };
                Some(sparse)
            } else {
                Some(recognized_table(candidate, allowed))
            }
        });

        assert_eq!(calls, 3);
        assert_eq!(tables.len(), 1);
        assert_eq!(tables[0].table.bounding_box.as_ref().map(|bbox| bbox.x1), Some(200.0));
    }

    #[test]
    fn split_recognition_rejects_low_consumed_word_coverage() {
        let hint = table_hint();
        let mut calls = 0;
        let tables = recognize_hint_with_optional_split(&hint, &side_by_side_words(), 100.0, |candidate, allowed| {
            calls += 1;
            let mut result = recognized_table(candidate, allowed);
            if calls == 2 {
                result.consumed_word_ids = result.eligible_word_ids.iter().take(2).copied().collect();
            }
            Some(result)
        });

        assert_eq!(calls, 3);
        assert_eq!(tables.len(), 1);
    }

    #[test]
    fn later_split_plan_can_succeed_after_first_fails() {
        let hint = table_hint();
        let mut words = side_by_side_words();
        for row in 0..5 {
            words.push(make_word("Decoy", 90, 10 + row * 15, 5, 8));
        }
        let mut calls = 0;
        let tables = recognize_hint_with_optional_split(&hint, &words, 100.0, |candidate, allowed| {
            calls += 1;
            if calls == 2 {
                None
            } else {
                Some(recognized_table(candidate, allowed))
            }
        });

        assert!(calls >= 4);
        assert_eq!(tables.len(), 2);
    }

    #[test]
    fn seam_crossing_spanning_word_rejects_split() {
        let mut words = side_by_side_words();
        words.push(make_word("Spanning header", 75, 2, 45, 8));

        assert!(side_by_side_table_plans(&table_hint(), &words, 100.0).is_empty());
    }

    #[test]
    fn unsplit_parent_recognition_has_parity() {
        let hint = table_hint();
        let words = vec![make_word("Only prose", 10, 10, 50, 8)];
        let mut calls = 0;
        let tables = recognize_hint_with_optional_split(&hint, &words, 100.0, |candidate, allowed| {
            calls += 1;
            assert!(allowed.is_none());
            Some(recognized_table(candidate, allowed))
        });

        assert_eq!(calls, 1);
        assert_eq!(tables.len(), 1);
        assert_eq!(tables[0].table.bounding_box.as_ref().map(|bbox| bbox.x1), Some(200.0));
    }

    #[test]
    fn accenture_shaped_five_column_table_does_not_split() {
        let mut words = Vec::new();
        for row in 0..5 {
            let top = 10 + row * 15;
            words.push(make_word("Revenue", 10, top, 20, 8));
            for right in [50, 85, 120, 155, 190] {
                words.push(make_word("10.0", right - 20, top, 20, 8));
            }
        }

        assert!(side_by_side_table_plans(&table_hint(), &words, 100.0).is_empty());
    }

    /// Verifies that a two-text-block header row (1 column gap) is skipped when
    /// `min_column_gaps = 2` (4-column table), and the first genuine table row
    /// (3 column gaps) is found instead.
    ///
    /// Models the la-precinct-bulletin-2014-p1 regression: the ballot header had
    /// two text blocks at widely-separated x positions, giving it a 181 pt gap
    /// that exceeded the col_gap threshold — making it look like a table row
    /// under the old `min_column_gaps = 1` logic.
    #[test]
    fn test_tighten_skips_two_block_header_finds_four_column_table_row() {
        let page_height = 612.0_f32;

        let header_precinct = make_word("Precinct", 34, 16, 47, 10);
        let header_registrar = make_word("REGISTRAR", 262, 16, 90, 10);

        let col1 = make_word("GOVERNOR", 33, 86, 47, 10);
        let col2 = make_word("COLUMN2", 217, 86, 70, 10);
        let col3 = make_word("COLUMN3", 400, 86, 70, 10);
        let col4 = make_word("COLUMN4", 580, 86, 70, 10);

        let all_words: Vec<&HocrWord> = vec![&header_precinct, &header_registrar, &col1, &col2, &col3, &col4];

        let hint_img_top = (page_height - 596.0_f32).max(0.0);
        let result = tighten_table_bbox_top(&all_words, hint_img_top, 596.0, 30, 2, page_height);

        assert!(
            (result - 530.0).abs() < 1.0,
            "expected tightened_y1 ≈ 530.0, got {result}"
        );
    }

    /// When `min_column_gaps = 1` (2-column table), a two-block header is
    /// accepted as the first table row — tightening stops there, which is the
    /// correct behaviour for tables that look exactly like a 2-block row.
    #[test]
    fn test_tighten_two_column_table_accepts_first_gap_row() {
        let page_height = 612.0_f32;

        let block_a = make_word("LEFT", 10, 16, 60, 10);
        let block_b = make_word("RIGHT", 200, 16, 60, 10);

        let all_words: Vec<&HocrWord> = vec![&block_a, &block_b];

        let hint_img_top = (page_height - 596.0_f32).max(0.0);
        let result = tighten_table_bbox_top(&all_words, hint_img_top, 596.0, 30, 1, page_height);

        assert!(
            (result - 596.0).abs() < 1.0,
            "expected tightened_y1 ≈ 596.0 (no tightening past hint), got {result}"
        );
    }

    /// When no words meet the min-column-gaps threshold, the function falls back
    /// to `unpadded_hint_img_top` — bbox top stays at the original hint top.
    #[test]
    fn test_tighten_no_qualifying_row_falls_back_to_hint_top() {
        let page_height = 612.0_f32;

        let w1 = make_word("word1", 10, 20, 40, 10);
        let w2 = make_word("word2", 55, 20, 40, 10);

        let all_words: Vec<&HocrWord> = vec![&w1, &w2];
        let hint_img_top = (page_height - 592.0_f32).max(0.0);
        let result = tighten_table_bbox_top(&all_words, hint_img_top, 592.0, 30, 2, page_height);

        assert!(
            (result - 592.0).abs() < 1.0,
            "expected fallback to hint_top_pdf=592.0, got {result}"
        );
    }

    #[test]
    fn test_compute_col_gap_for_word_refs_returns_sensible_gap() {
        let page_height = 800.0_f32;
        let w1 = make_word("A", 10, 10, 40, 10);
        let w2 = make_word("B", 60, 10, 40, 10);
        let w3 = make_word("C", 300, 10, 40, 10);
        let w4 = make_word("D", 350, 10, 40, 10);
        let _ = page_height;

        let words: Vec<&HocrWord> = vec![&w1, &w2, &w3, &w4];
        let col_gap = compute_col_gap_for_word_refs(&words, 400.0);
        assert_eq!(
            col_gap, 60,
            "expected col_gap=60 (large-gap median/2 clamped), got {col_gap}"
        );
    }

    /// Build a nics-shaped page: a 4-column table whose hint bbox cuts off the
    /// last rows. Column x-positions leave ~100pt gaps between columns.
    fn four_column_row(y: u32) -> Vec<HocrWord> {
        [50_u32, 200, 350, 500]
            .iter()
            .map(|&x| make_word("12,345", x, y, 60, 12))
            .collect()
    }

    /// Rows below the hint that continue the table's column structure must
    /// extend the bottom edge; the walk stops at the first prose row so
    /// trailing paragraphs are never swallowed (mimics the NICS truncation:
    /// Texas..Wyoming rows below the hint bottom).
    #[test]
    fn test_extend_bottom_covers_continuation_rows_and_stops_at_prose() {
        let page_height = 800.0_f32;
        let hint_left = 40.0_f32;
        let hint_right = 580.0_f32;
        let hint_img_top = 100.0_f32;
        let hint_img_bottom = 400.0_f32;

        let mut words: Vec<HocrWord> = Vec::new();
        for y in (120..390).step_by(30) {
            words.extend(four_column_row(y));
        }
        words.extend(four_column_row(410));
        words.extend(four_column_row(440));
        for x in [80_u32, 120, 240, 300, 440, 470] {
            words.push(make_word("footnote", x, 480, 10, 12));
        }
        words.extend(four_column_row(520));

        let extended = extend_table_bottom_rows(
            &words,
            hint_left,
            hint_right,
            hint_img_top,
            hint_img_bottom,
            page_height,
        );

        assert_eq!(
            extended, 456.0,
            "expected extension to the last continuation row, got {extended}"
        );
    }

    /// A hint with no rows below it stays unextended.
    #[test]
    fn test_extend_bottom_no_rows_below_returns_hint_bottom() {
        let page_height = 800.0_f32;
        let mut words: Vec<HocrWord> = Vec::new();
        for y in (120..390).step_by(30) {
            words.extend(four_column_row(y));
        }

        let extended = extend_table_bottom_rows(&words, 40.0, 580.0, 100.0, 400.0, page_height);
        assert_eq!(
            extended, 400.0,
            "no continuation rows → bottom unchanged, got {extended}"
        );
    }

    /// The extension is capped at half the hinted table height even when
    /// structured rows continue beyond the cap.
    #[test]
    fn test_extend_bottom_capped_at_half_hint_height() {
        let page_height = 2000.0_f32;
        let hint_img_top = 100.0_f32;
        let hint_img_bottom = 300.0_f32;

        let mut words: Vec<HocrWord> = Vec::new();
        for y in (120..290).step_by(30) {
            words.extend(four_column_row(y));
        }
        for y in (310..700).step_by(30) {
            words.extend(four_column_row(y));
        }

        let extended = extend_table_bottom_rows(&words, 40.0, 580.0, hint_img_top, hint_img_bottom, page_height);
        assert!(
            extended <= 400.0,
            "extension must be capped at hint_bottom + half hint height (400), got {extended}"
        );
        assert!(
            extended > 300.0,
            "cap must not prevent extension entirely, got {extended}"
        );
    }

    #[test]
    fn bbox_bottom_edges_saturate_at_the_coordinate_limit() {
        let x_positions = [50_u32, 200, 350, 500];
        // A position counts as a column once three rows of the hint hit it. ~keep
        let mut words: Vec<HocrWord> = [100_u32, 130, 160]
            .into_iter()
            .flat_map(|top| x_positions.map(|x| make_word("42", x, top, 60, 12)))
            .collect();
        words.extend(x_positions.map(|x| make_word("42", x, 210, 60, u32::MAX)));

        let extended = extend_table_bottom_rows(&words, 40.0, 580.0, 100.0, 200.0, 800.0);

        assert_eq!(extended, 250.0);
        assert_eq!(table_bbox_bottom_from_consumed(Some(u32::MAX), 200.0, 800.0), 0.0);
    }

    /// The emitted bbox bottom must reflect consumed words, not the hint.
    #[test]
    fn test_table_bbox_bottom_from_consumed() {
        let page_height = 800.0_f32;
        let y0 = table_bbox_bottom_from_consumed(Some(452), 200.0, page_height);
        assert_eq!(y0, 344.0, "consumed bottom must drive y0, got {y0}");
        let fallback = table_bbox_bottom_from_consumed(None, 200.0, page_height);
        assert_eq!(fallback, 200.0, "no consumed words → hint bottom, got {fallback}");
    }
}

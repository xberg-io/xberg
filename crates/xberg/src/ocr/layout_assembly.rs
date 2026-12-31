//! Layout-aware OCR table recognition.
//!
//! This module provides TATR-based table structure recognition for OCR pages.
//! It operates entirely in pixel space — no coordinate conversion is needed
//! because both OCR elements and layout detections use the same image
//! coordinate system (origin top-left, y increases downward).

use crate::layout::models::tatr::{self, TatrModel};
use crate::layout::types::{BBox, DetectionResult, LayoutClass, LayoutDetection, RecognizedTable};
use crate::types::OcrCellWord;
use crate::types::internal::table_grid::TableGridSidecar;
use crate::types::tables::LayoutOcrWord;
use crate::types::{BoundingBox, GridCell, OcrElement, OcrElementLevel, Table, TableGrid};

#[cfg(all(test, feature = "ocr"))]
#[path = "layout_assembly/metadata_tests.rs"]
pub(crate) mod metadata_tests;

/// Default confidence threshold for layout detections.
const MIN_CONFIDENCE: f32 = 0.3;

/// Minimum intersection-over-word-area required to assign an OCR element to a table cell.
const MIN_CELL_ELEMENT_IOW: f32 = 0.2;

/// Outcome of table recognition for all `Table` regions detected on a page.
///
/// `unrecognized_table_text` carries the reading-order OCR text of every `Table` region whose
/// cell grid TATR could not structurally reconstruct (see [`TableRegionOutcome::FallbackText`]),
/// so a caller can still surface it as ordinary text instead of silently losing it
/// (xberg-io/xberg#1622). ~keep
#[derive(Debug, Default, Clone)]
pub(crate) struct RecognizedTablesOutcome {
    pub(crate) tables: Vec<RecognizedTable>,
    pub(crate) unrecognized_table_text: Vec<RejectedTableRegion>,
    /// Index-aligned with tables; cell boxes use the same top-left page-image pixels. ~keep
    pub(crate) grids: Vec<Option<TableGrid>>,
    /// OCR words that each recognized table prints, grouped by the original physical row.
    pub(crate) word_rows: Vec<Vec<Vec<LayoutOcrWord>>>,
    /// Index-aligned with tables: each OCR element that the cells of the table were built from, before
    /// `word_rows` leaves any out, placed by parts of the page image. ~keep
    pub(crate) cell_words: Vec<Vec<OcrCellWord>>,
}

/// Reading-order fallback with the source OCR element indices grouped by visual line.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RejectedTableRegion {
    pub(crate) text: String,
    pub(crate) element_lines: Vec<Vec<usize>>,
}

impl RecognizedTablesOutcome {
    /// The words that the cells of the table at `index` print, each with its place, and whether these are
    /// all the words of the cells. No word, and not all, when the words are not known.
    ///
    /// The cells must print the texts of the words and no other text, each as often as the words hold
    /// it. When a step changed, joined or dropped a text, a cell could take the place of another word
    /// with its text, so such a table records no word. ~keep
    #[cfg(all(pdf_ocr, any(feature = "ocr", feature = "ocr-wasm")))]
    pub(crate) fn cell_words_at(&self, index: usize) -> (Vec<OcrCellWord>, bool) {
        let words = self.cell_words.get(index).zip(self.tables.get(index));
        let printed_as_read = |(words, table): &(&Vec<OcrCellWord>, &RecognizedTable)| {
            let mut open = std::collections::HashMap::<&str, isize>::new();
            for text in words.iter().flat_map(|word| word.text.split_whitespace()) {
                *open.entry(text).or_default() += 1;
            }
            for text in table.cells.iter().flatten().flat_map(|cell| cell.split_whitespace()) {
                *open.entry(text).or_default() -= 1;
            }
            open.values().all(|count| *count == 0)
        };
        words
            .filter(printed_as_read)
            .map_or((Vec::new(), false), |(words, table)| {
                OcrCellWord::printed_by(&table.cells, words.clone())
            })
    }

    pub(crate) fn grid_sidecars(&self, page_number: u32) -> Vec<TableGridSidecar> {
        (0..self.tables.len())
            .filter_map(|index| self.sidecar_at(index, page_number))
            .collect()
    }

    pub(crate) fn sidecar_at(&self, index: usize, page_number: u32) -> Option<TableGridSidecar> {
        if self.grids.len() != self.tables.len() {
            return None;
        }
        let recognized = self.tables.get(index)?;
        let grid = self.grids.get(index)?.as_ref()?.clone();
        let columns = grid
            .cells
            .iter()
            .any(|cell| cell.row == 0 && cell.is_header)
            .then(|| recognized.cells.first().cloned())
            .flatten();
        let table = Table {
            cells: recognized.cells.clone(),
            page_number,
            bounding_box: Some(BoundingBox {
                x0: f64::from(recognized.detection_bbox.x1),
                y0: f64::from(recognized.detection_bbox.y1),
                x1: f64::from(recognized.detection_bbox.x2),
                y1: f64::from(recognized.detection_bbox.y2),
            }),
            columns,
            ..Default::default()
        };
        crate::types::tables::native_grid_matches_table(&table, &grid).then_some(TableGridSidecar { table, grid })
    }
}

pub(crate) fn can_recognize_table_region(detection: &LayoutDetection) -> bool {
    !(detection.class_name != LayoutClass::Table || detection.confidence < MIN_CONFIDENCE)
}

/// Recognize detected table regions while retaining private structure metadata and unrecognized OCR text.
pub(crate) fn recognize_page_tables_with_fallback(
    page_image: &image::RgbImage,
    detection: &DetectionResult,
    elements: &[OcrElement],
    tatr_model: &mut TatrModel,
    retain_word_rows: bool,
) -> RecognizedTablesOutcome {
    let mut outcome = RecognizedTablesOutcome::default();

    for det in &detection.detections {
        if !can_recognize_table_region(det) {
            continue;
        }

        let selected = select_table_elements(elements, &det.bbox);
        let table_elements: Vec<_> = selected.iter().map(|&index| &elements[index]).collect();
        match recognize_single_table(page_image, &det.bbox, &table_elements, tatr_model, retain_word_rows) {
            TableRegionOutcome::Recognized(cells, markdown, grid, word_rows) => {
                outcome.tables.push(RecognizedTable {
                    detection_bbox: det.bbox,
                    cells,
                    markdown,
                });
                outcome.grids.push(grid);
                outcome.word_rows.push(word_rows);
                let frame = (f64::from(page_image.width()), f64::from(page_image.height()));
                let words = table_elements.iter().map(|element| {
                    let (left, top, width, height) = element.geometry.to_aabb();
                    let bounds = [left, top, left + width, top + height].map(f64::from);
                    OcrCellWord::placed(&element.text, bounds, frame)
                });
                outcome.cell_words.push(words.collect());
            }
            TableRegionOutcome::FallbackText(mut region) => {
                for index in region.element_lines.iter_mut().flatten() {
                    *index = selected[*index];
                }
                outcome.unrecognized_table_text.push(region);
            }
            TableRegionOutcome::Empty => {}
        }
    }

    outcome
}

/// Result of attempting to recognize a single `Table`-classified region.
#[derive(Debug, Clone, PartialEq)]
enum TableRegionOutcome {
    /// TATR reconstructed dense text, its transcript, and validated private grid metadata.
    Recognized(Vec<Vec<String>>, String, Option<TableGrid>, Vec<Vec<LayoutOcrWord>>),
    /// TATR could not reconstruct the region's structure, but OCR found text inside it. Carries
    /// that text in reading order so it is not silently discarded (xberg-io/xberg#1622).
    FallbackText(RejectedTableRegion),
    /// Nothing recoverable: an empty crop, or a region with no matching OCR text at all (e.g. a
    /// genuinely blank or non-textual region misclassified as a table).
    Empty,
}

/// Build the [`TableRegionOutcome`] for elements that failed structural recognition: reading-order
/// text when there is any, otherwise [`TableRegionOutcome::Empty`].
fn fallback_table_outcome(table_elements: &[&OcrElement]) -> TableRegionOutcome {
    let element_lines = reading_order_lines(table_elements);
    let text = join_reading_order_lines(table_elements, &element_lines);
    if text.is_empty() {
        TableRegionOutcome::Empty
    } else {
        TableRegionOutcome::FallbackText(RejectedTableRegion { text, element_lines })
    }
}

/// Fraction of the median element height within which two elements' vertical centres belong to the
/// same visual line. Mirrors the cell word ordering in `table_core`. ~keep
const SAME_LINE_CENTER_HEIGHT_RATIO: f32 = 0.5;

/// Join `elements`' text top-to-bottom by visual line, left to right within a line.
///
/// Word boxes are tight around their glyphs, so words on one baseline have different vertical
/// centres and cannot be ordered by centre alone.
fn reading_order_text(elements: &[&OcrElement]) -> String {
    join_reading_order_lines(elements, &reading_order_lines(elements))
}

fn reading_order_lines(elements: &[&OcrElement]) -> Vec<Vec<usize>> {
    let mut heights: Vec<u32> = elements.iter().map(|element| element.geometry.to_aabb().3).collect();
    heights.sort_unstable();
    let Some(&median_height) = heights.get(heights.len() / 2) else {
        return Vec::new();
    };
    let line_gap = median_height as f32 * SAME_LINE_CENTER_HEIGHT_RATIO;

    let mut ordered: Vec<(f32, f32, usize)> = elements
        .iter()
        .enumerate()
        .map(|(index, &element)| {
            let (center_x, center_y) = element_center_f32(element);
            (center_x, center_y, index)
        })
        .collect();
    ordered.sort_by(|left, right| left.1.total_cmp(&right.1).then_with(|| left.0.total_cmp(&right.0)));

    let mut lines: Vec<Vec<(f32, f32, usize)>> = Vec::new();
    for item in ordered {
        match lines.last_mut() {
            Some(line)
                if (item.1 - line.iter().map(|member| member.1).sum::<f32>() / line.len() as f32).abs() <= line_gap =>
            {
                line.push(item);
            }
            _ => lines.push(vec![item]),
        }
    }
    for line in &mut lines {
        line.sort_by(|left, right| left.0.total_cmp(&right.0));
    }

    lines
        .into_iter()
        .map(|line| line.into_iter().map(|(_, _, index)| index).collect())
        .collect()
}

fn join_reading_order_lines(elements: &[&OcrElement], lines: &[Vec<usize>]) -> String {
    lines
        .iter()
        .flatten()
        .map(|&index| elements[index].text.trim())
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Recognize a single table from a cropped region of the page.
fn recognize_single_table(
    page_image: &image::RgbImage,
    table_bbox: &BBox,
    table_elements: &[&OcrElement],
    tatr_model: &mut TatrModel,
    retain_word_rows: bool,
) -> TableRegionOutcome {
    let crop_x = table_bbox.x1.max(0.0) as u32;
    let crop_y = table_bbox.y1.max(0.0) as u32;
    let crop_w = (table_bbox.width() as u32).min(page_image.width().saturating_sub(crop_x));
    let crop_h = (table_bbox.height() as u32).min(page_image.height().saturating_sub(crop_y));

    if crop_w == 0 || crop_h == 0 {
        return fallback_table_outcome(table_elements);
    }

    let cropped = image::imageops::crop_imm(page_image, crop_x, crop_y, crop_w, crop_h).to_image();

    let tatr_result = match tatr_model.recognize(&cropped) {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!("TATR inference failed: {e}");
            return fallback_table_outcome(table_elements);
        }
    };

    if tatr_result.rows.is_empty() || tatr_result.columns.is_empty() {
        return fallback_table_outcome(table_elements);
    }

    let crop_table_bbox = effective_table_bbox(tatr_result.table_bbox, crop_w as f32, crop_h as f32);
    let (cell_grid, structure) = tatr::build_cell_grid_with_structure(&tatr_result, Some(crop_table_bbox));
    if cell_grid.is_empty() || cell_grid[0].is_empty() {
        return fallback_table_outcome(table_elements);
    }

    table_region_outcome(
        &cell_grid,
        table_elements,
        (crop_x as f32, crop_y as f32),
        &structure,
        retain_word_rows,
    )
}

/// Validate the reconstructed cell grid and either build the markdown table or fall back to the
/// region's raw OCR text (xberg-io/xberg#1622). Split out from [`recognize_single_table`] so it
/// is unit-testable without a live [`TatrModel`].
fn table_region_outcome(
    cell_grid: &[Vec<tatr::CellBBox>],
    table_elements: &[&OcrElement],
    offset: (f32, f32),
    structure: &tatr::TableStructure,
    retain_word_rows: bool,
) -> TableRegionOutcome {
    // A geometrically valid grid says nothing about whether any OCR text reached it. When
    // `select_table_elements` discarded every element -- its `MIN_CELL_ELEMENT_IOW` test is against
    // the whole table bbox, so a region whose word boxes and TATR crop disagree about coordinates
    // loses all of them -- `build_markdown_table` still returns a fully shaped grid of empty
    // strings whose markdown is non-empty (the header separator alone). The caller then publishes a
    // table holding none of the page's values, and because the outcome is `Recognized` the GH#1622
    // text fallback never runs, so the words are absent from both outputs. Decide on the elements,
    // not on the geometry alone (xberg-io/xberg#1813). ~keep
    if table_elements.is_empty() {
        tracing::warn!("TATR table region has no OCR elements after the cell-overlap filter; skipping the table");
        return fallback_table_outcome(table_elements);
    }

    if !is_cell_grid_valid(cell_grid) {
        tracing::debug!("TATR cell grid is invalid (too many empty cells or malformed); skipping table");
        return fallback_table_outcome(table_elements);
    }

    let assigned = assign_elements_to_best_cells(cell_grid, table_elements, offset.0, offset.1, cell_grid[0].len());
    let proof = crate::table_core::producer_cell_proof::enabled();
    if proof {
        let bands = cell_grid.iter().map(|row| {
            let top = row.iter().map(|cell| cell.y1 + offset.1).fold(f32::INFINITY, f32::min);
            let bottom = row
                .iter()
                .map(|cell| cell.y2 + offset.1)
                .fold(f32::NEG_INFINITY, f32::max);
            (f64::from(top), f64::from(bottom))
        });
        crate::table_core::producer_cell_proof::record(
            "layout",
            "fitted",
            table_elements.iter().copied(),
            &assigned,
            |element| {
                let (x, y, width, height) = element.geometry.to_aabb();
                (element.text.as_str(), [x, y, x + width, y + height].map(f64::from))
            },
            bands,
        );
    }
    let (cells, markdown) = render_assigned_cells(&assigned, structure);
    let grid = structure_grid(&cells, cell_grid, offset, structure);
    if proof {
        tracing::debug!(target: "xberg::pdf::ocr::producer_cell_proof",
            rows = cells.len(),
            columns = cells.first().map_or(0, Vec::len),
            spans = structure.spans.len(),
            retained_grid = grid.is_some(),
            "layout grid projection");
    }
    let word_rows = if retain_word_rows && grid.is_some() {
        printed_word_rows(cell_grid, &assigned, offset.1)
    } else {
        Vec::new()
    };
    TableRegionOutcome::Recognized(cells, markdown, grid, word_rows)
}

/// Choose the crop-local bounding box used to widen table columns to the
/// table's full horizontal extent: prefer TATR's own detected `Table` region
/// (already in crop-pixel coordinates); otherwise fall back to the full crop
/// extent, which was itself sized from the layout detector's table bbox.
///
/// Previously this call site always passed `None`, so column widening was
/// inferred purely from row detections, clipping any column that extended
/// past the outermost detected row (xberg-io/xberg#193).
fn effective_table_bbox(tatr_table_bbox: Option<[f32; 4]>, crop_w: f32, crop_h: f32) -> [f32; 4] {
    tatr_table_bbox.unwrap_or([0.0, 0.0, crop_w, crop_h])
}

fn select_table_elements(elements: &[OcrElement], table_bbox: &BBox) -> Vec<usize> {
    let mut words = Vec::new();
    let mut lines = Vec::new();
    let mut blocks = Vec::new();

    for (index, element) in elements.iter().enumerate() {
        if element.text.trim().is_empty() || element_bbox_iow(element, table_bbox) < MIN_CELL_ELEMENT_IOW {
            continue;
        }

        match element.level {
            OcrElementLevel::Word => words.push(index),
            OcrElementLevel::Line => lines.push(index),
            // Block is a legitimate fallback: some backends only emit block-level
            // geometry. Previously it was dropped outright, so a table region
            // whose OCR output has no Word/Line elements produced an empty grid
            // instead of falling back further (xberg-io/xberg#193). Page-level
            // elements remain excluded — they span the whole page and cannot be
            // usefully assigned to a single cell.
            OcrElementLevel::Block => blocks.push(index),
            OcrElementLevel::Page => {}
        }
    }

    if !words.is_empty() {
        words
    } else if !lines.is_empty() {
        lines
    } else {
        blocks
    }
}

/// Build a markdown table from TATR cell grid + OCR elements.
///
/// Cell bboxes from TATR are in cropped-image coordinates.
/// OCR elements are in page coordinates. `offset_x/y` translates between them.
#[cfg(test)]
fn build_markdown_table(
    cell_grid: &[Vec<tatr::CellBBox>],
    elements: &[&OcrElement],
    offset_x: f32,
    offset_y: f32,
    structure: &tatr::TableStructure,
) -> (Vec<Vec<String>>, String) {
    let Some(row) = cell_grid.first() else {
        return (Vec::new(), String::new());
    };
    let assigned = assign_elements_to_best_cells(cell_grid, elements, offset_x, offset_y, row.len());
    render_assigned_cells(&assigned, structure)
}

fn render_assigned_cells(
    assigned: &CellAssignments<'_>,
    structure: &tatr::TableStructure,
) -> (Vec<Vec<String>>, String) {
    let num_cols = assigned.first().map_or(0, Vec::len);
    if num_cols == 0 {
        return (Vec::new(), String::new());
    }

    let mut grid: Vec<Vec<String>> = Vec::with_capacity(assigned.len());
    for row in assigned {
        let mut grid_row = vec![String::new(); num_cols];
        for (column, cell_elements) in row.iter().enumerate() {
            grid_row[column] = reading_order_text(cell_elements);
        }
        grid.push(grid_row);
    }

    merge_spanning_cells(&mut grid, &structure.spans);

    // TATR's own header rows are the ground truth for where the separator
    // belongs; default to "row 0 only" when it detected none, matching the
    // prior hardcoded behavior (xberg-io/xberg#176).
    let header_rows = structure.header_row_count.max(1).min(grid.len());

    let mut md = String::new();

    for (row_idx, row) in grid.iter().enumerate() {
        md.push('|');
        for cell in row {
            let escaped = cell.replace('|', "\\|");
            md.push(' ');
            md.push_str(escaped.trim());
            md.push_str(" |");
        }
        md.push('\n');

        if row_idx + 1 == header_rows {
            md.push('|');
            for _ in 0..num_cols {
                md.push_str(" --- |");
            }
            md.push('\n');
        }
    }

    if md.ends_with('\n') {
        md.pop();
    }

    (grid, md)
}

/// Preserve the actual word assignments used for the cell text, before spans move the cell text.
fn printed_word_rows(
    cell_grid: &[Vec<tatr::CellBBox>],
    assigned: &CellAssignments<'_>,
    y_offset: f32,
) -> Vec<Vec<LayoutOcrWord>> {
    cell_grid
        .iter()
        .zip(assigned)
        .map(|(cells, assigned)| {
            let top = cells
                .iter()
                .map(|cell| cell.y1 + y_offset)
                .fold(f32::INFINITY, f32::min);
            let bottom = cells
                .iter()
                .map(|cell| cell.y2 + y_offset)
                .fold(f32::NEG_INFINITY, f32::max);
            let Some(mut words) = assigned
                .iter()
                .flatten()
                .map(|element| {
                    let text = element.text.trim();
                    let (left, top, width, height) = element.geometry.to_aabb();
                    (element.level == OcrElementLevel::Word
                        && width > 0
                        && height > 0
                        && text.split_whitespace().count() == 1)
                        .then(|| LayoutOcrWord {
                            text: text.into(),
                            bounds: BoundingBox {
                                x0: f64::from(left),
                                y0: f64::from(top),
                                x1: f64::from(left) + f64::from(width),
                                y1: f64::from(top) + f64::from(height),
                            },
                        })
                })
                .collect::<Option<Vec<_>>>()
            else {
                return Vec::new();
            };
            let (top, bottom) = (f64::from(top), f64::from(bottom));
            words.retain(|word| (top..=bottom).contains(&f64::midpoint(word.bounds.y0, word.bounds.y1)));
            words.sort_by(|left, right| {
                f64::midpoint(left.bounds.x0, left.bounds.x1)
                    .total_cmp(&f64::midpoint(right.bounds.x0, right.bounds.x1))
            });
            words
        })
        .collect()
}

/// Merge each TATR spanning-cell region into its top-left grid cell and blank
/// the rest of the covered cells.
///
/// TATR's cell grid is built as the rectangular row∩column intersection of
/// independently detected rows/columns, so a single merged source cell (e.g.
/// a two-column header) is split across several grid cells and any OCR
/// element inside it is assigned to whichever cell it geometrically falls
/// in — splitting one label into fragments across neighboring cells
/// (xberg-io/xberg#176). Concatenating the covered cells' text back together
/// restores the original single-cell content.
fn merge_spanning_cells(grid: &mut [Vec<String>], spans: &[(usize, usize, usize, usize)]) {
    for &(row_start, row_end, col_start, col_end) in spans {
        if grid.is_empty() || row_end > grid.len() || col_end > grid[0].len() {
            continue;
        }
        let mut combined: Vec<String> = Vec::new();
        for row in grid.iter_mut().take(row_end).skip(row_start) {
            for cell in row.iter_mut().take(col_end).skip(col_start) {
                if !cell.is_empty() {
                    combined.push(std::mem::take(cell));
                }
            }
        }
        grid[row_start][col_start] = combined.join(" ");
    }
}

type CellSpanPlan = Vec<Vec<Option<(usize, usize)>>>;

fn structure_grid(
    dense: &[Vec<String>],
    boxes: &[Vec<tatr::CellBBox>],
    offset: (f32, f32),
    structure: &tatr::TableStructure,
) -> Option<TableGrid> {
    let plan = structure_span_plan(dense, &structure.spans)?;
    let mut cells = Vec::new();
    for (row, columns) in plan.iter().enumerate() {
        for (col, span) in columns.iter().enumerate() {
            let Some((height, width)) = *span else {
                continue;
            };
            let first = boxes.get(row)?.get(col)?;
            let last = boxes.get(row + height - 1)?.get(col + width - 1)?;
            cells.push(GridCell {
                content: dense[row][col].clone(),
                row: row as u32,
                col: col as u32,
                row_span: height as u32,
                col_span: width as u32,
                is_header: row < structure.header_row_count,
                bbox: Some(BoundingBox {
                    x0: f64::from(first.x1 + offset.0),
                    y0: f64::from(first.y1 + offset.1),
                    x1: f64::from(last.x2 + offset.0),
                    y1: f64::from(last.y2 + offset.1),
                }),
                heading_level: None,
                style_name: None,
            });
        }
    }
    Some(TableGrid {
        rows: dense.len() as u32,
        cols: dense.first()?.len() as u32,
        cells,
    })
}

fn structure_span_plan(dense: &[Vec<String>], spans: &[(usize, usize, usize, usize)]) -> Option<CellSpanPlan> {
    let cols = dense.first()?.len();
    let mut plan = vec![vec![Some((1, 1)); cols]; dense.len()];
    for &(row_start, row_end, col_start, col_end) in spans {
        if row_start >= row_end || col_start >= col_end || row_end > dense.len() || col_end > cols {
            return None;
        }
        for row in row_start..row_end {
            for col in col_start..col_end {
                if plan[row][col] != Some((1, 1))
                    || ((row, col) != (row_start, col_start) && !dense[row][col].is_empty())
                {
                    return None;
                }
                plan[row][col] = None;
            }
        }
        plan[row_start][col_start] = Some((row_end - row_start, col_end - col_start));
    }
    Some(plan)
}

type CellAssignments<'a> = Vec<Vec<Vec<&'a OcrElement>>>;

/// Assign every OCR element to its single highest-IoW cell across the full grid.
/// Elements without cell overlap use the nearest cell. Equal scores keep the
/// first cell in row-major order.
fn assign_elements_to_best_cells<'a>(
    cell_grid: &[Vec<tatr::CellBBox>],
    elements: &[&'a OcrElement],
    offset_x: f32,
    offset_y: f32,
    num_cols: usize,
) -> CellAssignments<'a> {
    let page_cells = cell_grid
        .iter()
        .map(|row| {
            row.iter()
                .take(num_cols)
                .map(|cell| {
                    BBox::new(
                        cell.x1 + offset_x,
                        cell.y1 + offset_y,
                        cell.x2 + offset_x,
                        cell.y2 + offset_y,
                    )
                })
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let mut assigned: CellAssignments<'a> = page_cells.iter().map(|row| vec![Vec::new(); row.len()]).collect();

    for &element in elements {
        let mut best_iow = 0.0;
        let mut best_cell = None;
        let mut nearest_distance = f32::INFINITY;
        let mut nearest_cell = None;
        let (center_x, center_y) = element_center_f32(element);
        for (row, cells) in page_cells.iter().enumerate() {
            for (column, cell) in cells.iter().enumerate() {
                let iow = element_bbox_iow(element, cell);
                if iow > best_iow {
                    best_iow = iow;
                    best_cell = Some((row, column));
                }
                let distance = point_to_bbox_distance_squared(center_x, center_y, cell);
                if distance < nearest_distance {
                    nearest_distance = distance;
                    nearest_cell = Some((row, column));
                }
            }
        }
        if let Some((row, column)) = best_cell.or(nearest_cell) {
            assigned[row][column].push(element);
        }
    }
    assigned
}

/// Compute intersection-over-word-area (IoW) between an OCR element and a BBox.
///
/// Returns the fraction of the element's area that overlaps with the given bbox.
/// For zero-area elements, falls back to center-point containment (returns 0.0 or 1.0).
fn element_bbox_iow(elem: &OcrElement, bbox: &BBox) -> f32 {
    let (left, top, width, height) = elem.geometry.to_aabb();
    let e_left = left as f32;
    let e_top = top as f32;
    let e_right = e_left + width as f32;
    let e_bottom = e_top + height as f32;
    let elem_area = width as f32 * height as f32;

    if elem_area <= 0.0 {
        let cx = e_left + width as f32 / 2.0;
        let cy = e_top + height as f32 / 2.0;
        return if point_in_bbox(cx, cy, bbox) { 1.0 } else { 0.0 };
    }

    let inter_left = e_left.max(bbox.x1);
    let inter_top = e_top.max(bbox.y1);
    let inter_right = e_right.min(bbox.x2);
    let inter_bottom = e_bottom.min(bbox.y2);
    let inter_area = (inter_right - inter_left).max(0.0) * (inter_bottom - inter_top).max(0.0);

    inter_area / elem_area
}

/// Get element center as f32 (for matching with BBox which uses f32).
fn element_center_f32(elem: &OcrElement) -> (f32, f32) {
    let (cx, cy) = elem.geometry.center();
    (cx as f32, cy as f32)
}

/// Check if a point (cx, cy) is inside a BBox (pixel coords: y increases downward).
fn point_in_bbox(cx: f32, cy: f32, bbox: &BBox) -> bool {
    cx >= bbox.x1 && cx <= bbox.x2 && cy >= bbox.y1 && cy <= bbox.y2
}

fn point_to_bbox_distance_squared(x: f32, y: f32, bbox: &BBox) -> f32 {
    let horizontal = if x < bbox.x1 {
        bbox.x1 - x
    } else if x > bbox.x2 {
        x - bbox.x2
    } else {
        0.0
    };
    let vertical = if y < bbox.y1 {
        bbox.y1 - y
    } else if y > bbox.y2 {
        y - bbox.y2
    } else {
        0.0
    };
    horizontal * horizontal + vertical * vertical
}

/// Validate TATR cell grid sanity.
///
/// Detects malformed tables from low-confidence TATR output (category C).
/// Returns false if:
/// - More than 30% of cells are empty (indicates bad segmentation)
/// - Grid has < 2 rows or < 2 columns (degenerate)
fn is_cell_grid_valid(cell_grid: &[Vec<tatr::CellBBox>]) -> bool {
    if cell_grid.len() < 2 {
        return false;
    }
    if cell_grid[0].len() < 2 {
        return false;
    }

    let mut empty_count = 0;
    let total_count = cell_grid.len() * cell_grid[0].len();

    for row in cell_grid {
        for cell in row {
            let width = (cell.x2 - cell.x1).abs();
            let height = (cell.y2 - cell.y1).abs();
            if width < 1.0 || height < 1.0 {
                empty_count += 1;
            }
        }
    }

    let empty_ratio = empty_count as f32 / total_count as f32;
    if empty_ratio > 0.3 {
        tracing::debug!(
            empty_count,
            total_count,
            empty_ratio,
            "TATR cell grid has too many empty cells ({:.1}%)",
            empty_ratio * 100.0
        );
        return false;
    }

    true
}

#[cfg(all(test, feature = "ocr"))]
mod tests {
    use super::*;
    use crate::types::{OcrBoundingGeometry, OcrConfidence, OcrElementLevel};

    fn cell(x1: f32, y1: f32, x2: f32, y2: f32) -> tatr::CellBBox {
        tatr::CellBBox { x1, y1, x2, y2 }
    }

    /// A `TableStructure` carrying no header/span information, matching what
    /// `build_cell_grid_with_structure` returns when TATR detected neither.
    fn no_structure() -> tatr::TableStructure {
        tatr::TableStructure {
            header_row_count: 0,
            spans: Vec::new(),
        }
    }

    fn word(text: &str, left: u32, top: u32, width: u32, height: u32) -> OcrElement {
        OcrElement::new(
            text,
            OcrBoundingGeometry::Rectangle {
                left,
                top,
                width,
                height,
            },
            OcrConfidence::from_tesseract(95.0),
        )
        .with_level(OcrElementLevel::Word)
    }

    fn line(text: &str, left: u32, top: u32, width: u32, height: u32) -> OcrElement {
        OcrElement::new(
            text,
            OcrBoundingGeometry::Rectangle {
                left,
                top,
                width,
                height,
            },
            OcrConfidence::from_tesseract(95.0),
        )
        .with_level(OcrElementLevel::Line)
    }

    #[test]
    fn should_prefer_valid_words_over_lines_for_table_assignment() {
        let table_bbox = BBox::new(0.0, 0.0, 100.0, 100.0);
        let elements = [
            line("duplicated line", 10, 10, 80, 10),
            word("first", 10, 10, 20, 10),
            word("second", 40, 10, 25, 10),
            line("block", 10, 30, 80, 10).with_level(OcrElementLevel::Block),
            word("", 70, 10, 10, 10),
            word("outside", 150, 10, 20, 10),
        ];

        let selected = select_table_elements(&elements, &table_bbox);
        let selected_text = selected
            .iter()
            .map(|&index| elements[index].text.as_str())
            .collect::<Vec<_>>();

        assert_eq!(selected_text, vec!["first", "second"]);
    }

    #[test]
    fn should_fall_back_to_valid_lines_when_table_has_no_valid_words() {
        let table_bbox = BBox::new(0.0, 0.0, 100.0, 100.0);
        let elements = [line("line text", 10, 10, 80, 10), word("outside", 150, 10, 20, 10)];

        let selected = select_table_elements(&elements, &table_bbox);
        let selected_text = selected
            .iter()
            .map(|&index| elements[index].text.as_str())
            .collect::<Vec<_>>();

        assert_eq!(selected_text, vec!["line text"]);
    }

    #[test]
    fn should_fall_back_to_valid_blocks_when_table_has_no_words_or_lines() {
        let table_bbox = BBox::new(0.0, 0.0, 100.0, 100.0);
        let block = line("block text", 10, 10, 80, 10).with_level(OcrElementLevel::Block);
        let elements = [block, word("outside", 150, 10, 20, 10)];

        let selected = select_table_elements(&elements, &table_bbox);
        let selected_text = selected
            .iter()
            .map(|&index| elements[index].text.as_str())
            .collect::<Vec<_>>();

        assert_eq!(
            selected_text,
            vec!["block text"],
            "a table region with only block-level OCR output must not yield an empty cell grid (#193)"
        );
    }

    #[test]
    fn should_prefer_tatr_detected_table_bbox_over_full_crop_extent() {
        let bbox = effective_table_bbox(Some([5.0, 5.0, 95.0, 45.0]), 100.0, 50.0);
        assert_eq!(bbox, [5.0, 5.0, 95.0, 45.0]);
    }

    #[test]
    fn should_fall_back_to_full_crop_extent_when_tatr_has_no_table_detection() {
        let bbox = effective_table_bbox(None, 100.0, 50.0);
        assert_eq!(
            bbox,
            [0.0, 0.0, 100.0, 50.0],
            "must widen to the full crop instead of the previous hardcoded None (#193)"
        );
    }

    /// Tight word boxes on one baseline: a capital or ascender raises the top and a descender
    /// lowers the bottom, so no two centres match.
    #[test]
    fn words_on_one_baseline_keep_their_horizontal_order() {
        let grid = vec![vec![cell(0.0, 0.0, 200.0, 60.0)]];
        let elements = [
            word("price", 10, 14, 40, 13),
            word("per", 55, 15, 30, 12),
            word("Unit", 90, 10, 35, 14),
            word("sold", 10, 40, 40, 14),
        ];
        let element_refs = elements.iter().collect::<Vec<_>>();

        let (cells, _) = build_markdown_table(&grid, &element_refs, 0.0, 0.0, &no_structure());

        assert_eq!(cells, vec![vec!["price per Unit sold"]]);
        assert_eq!(reading_order_text(&element_refs), "price per Unit sold");
    }

    #[test]
    fn should_assign_ordinary_grid_elements_in_reading_order() {
        let grid = vec![
            vec![cell(0.0, 0.0, 50.0, 50.0), cell(50.0, 0.0, 100.0, 50.0)],
            vec![cell(0.0, 50.0, 50.0, 100.0), cell(50.0, 50.0, 100.0, 100.0)],
        ];
        let elements = [
            word("B", 70, 10, 10, 10),
            word("two", 25, 10, 10, 10),
            word("one", 10, 10, 10, 10),
            word("D", 70, 70, 10, 10),
            word("C", 10, 70, 10, 10),
        ];
        let element_refs = elements.iter().collect::<Vec<_>>();

        let (cells, markdown) = build_markdown_table(&grid, &element_refs, 0.0, 0.0, &no_structure());

        assert_eq!(cells, vec![vec!["one two", "B"], vec!["C", "D"]]);
        assert_eq!(markdown, "| one two | B |\n| --- | --- |\n| C | D |");
    }

    #[test]
    fn should_assign_overlapping_element_only_to_highest_iow_cell() {
        let grid = vec![vec![cell(0.0, 0.0, 60.0, 50.0), cell(40.0, 0.0, 100.0, 50.0)]];
        let elements = [word("overlap", 50, 10, 20, 10)];
        let element_refs = elements.iter().collect::<Vec<_>>();

        let (cells, _) = build_markdown_table(&grid, &element_refs, 0.0, 0.0, &no_structure());

        assert_eq!(cells, vec![vec!["", "overlap"]]);
    }

    #[test]
    fn should_break_equal_iow_ties_by_row_then_column() {
        let grid = vec![vec![cell(0.0, 0.0, 60.0, 50.0), cell(40.0, 0.0, 100.0, 50.0)]];
        let elements = [word("tie", 45, 10, 10, 10)];
        let element_refs = elements.iter().collect::<Vec<_>>();

        let (cells, _) = build_markdown_table(&grid, &element_refs, 0.0, 0.0, &no_structure());

        assert_eq!(cells, vec![vec!["tie", ""]]);
    }

    #[test]
    fn should_assign_zero_area_element_by_center_without_duplication() {
        let grid = vec![vec![cell(0.0, 0.0, 50.0, 50.0), cell(50.0, 0.0, 100.0, 50.0)]];
        let elements = [word("point", 75, 25, 0, 0)];
        let element_refs = elements.iter().collect::<Vec<_>>();

        let (cells, _) = build_markdown_table(&grid, &element_refs, 0.0, 0.0, &no_structure());

        assert_eq!(cells, vec![vec!["", "point"]]);
    }

    #[test]
    fn should_emit_spanning_cell_element_once_for_repeated_boxes() {
        let spanning = cell(0.0, 0.0, 100.0, 50.0);
        let grid = vec![vec![spanning, spanning]];
        let elements = [word("span", 40, 10, 20, 10)];
        let element_refs = elements.iter().collect::<Vec<_>>();

        let (cells, _) = build_markdown_table(&grid, &element_refs, 0.0, 0.0, &no_structure());

        assert_eq!(cells, vec![vec!["span", ""]]);
    }

    #[test]
    fn should_assign_low_iow_element_to_best_overlapping_cell() {
        let grid = vec![vec![cell(0.0, 0.0, 40.0, 50.0), cell(60.0, 0.0, 100.0, 50.0)]];
        let elements = [word("edge", 30, 10, 400, 10)];
        let element_refs = elements.iter().collect::<Vec<_>>();

        let (cells, _) = build_markdown_table(&grid, &element_refs, 0.0, 0.0, &no_structure());

        assert_eq!(cells, vec![vec!["", "edge"]]);
    }

    #[test]
    fn should_assign_non_overlapping_element_to_nearest_cell_once() {
        let grid = vec![vec![cell(0.0, 0.0, 40.0, 50.0), cell(60.0, 0.0, 100.0, 50.0)]];
        let elements = [word("gap", 45, 10, 10, 10)];
        let element_refs = elements.iter().collect::<Vec<_>>();

        let (cells, _) = build_markdown_table(&grid, &element_refs, 0.0, 0.0, &no_structure());

        assert_eq!(cells, vec![vec!["gap", ""]]);
        assert_eq!(cells.iter().flatten().filter(|text| text.contains("gap")).count(), 1);
    }

    #[test]
    fn should_preserve_duplicate_word_multiset_without_multiplying_assignments() {
        let grid = vec![vec![cell(0.0, 0.0, 40.0, 50.0), cell(60.0, 0.0, 100.0, 50.0)]];
        let elements = [word("total", 30, 10, 400, 10), word("total", 30, 20, 400, 10)];
        let element_refs = elements.iter().collect::<Vec<_>>();

        let (cells, _) = build_markdown_table(&grid, &element_refs, 0.0, 0.0, &no_structure());

        assert_eq!(cells, vec![vec!["", "total total"]]);
        assert_eq!(
            cells.iter().flatten().flat_map(|cell| cell.split_whitespace()).count(),
            2
        );
    }

    #[test]
    fn should_merge_spanning_cell_content_instead_of_splitting_across_columns() {
        // A 2-column header ("Quarterly Report") is split into two grid cells
        // by TATR's row∩column intersection; the structure says (row 0, cols
        // 0..2) is one spanning cell.
        let grid = vec![
            vec![cell(0.0, 0.0, 50.0, 20.0), cell(50.0, 0.0, 100.0, 20.0)],
            vec![cell(0.0, 20.0, 50.0, 40.0), cell(50.0, 20.0, 100.0, 40.0)],
        ];
        let elements = [
            word("Quarterly", 10, 5, 30, 10),
            word("Report", 60, 5, 30, 10),
            word("Q1", 10, 25, 10, 10),
            word("Q2", 60, 25, 10, 10),
        ];
        let element_refs = elements.iter().collect::<Vec<_>>();
        let structure = tatr::TableStructure {
            header_row_count: 1,
            spans: vec![(0, 1, 0, 2)],
        };

        let (cells, markdown) = build_markdown_table(&grid, &element_refs, 0.0, 0.0, &structure);

        assert_eq!(
            cells,
            vec![vec!["Quarterly Report", ""], vec!["Q1", "Q2"]],
            "spanning cell content must be merged into the origin cell, not split (#176)"
        );
        assert_eq!(markdown, "| Quarterly Report |  |\n| --- | --- |\n| Q1 | Q2 |");
    }

    #[test]
    fn should_place_header_separator_after_all_tatr_detected_header_rows() {
        let grid = vec![
            vec![cell(0.0, 0.0, 50.0, 20.0), cell(50.0, 0.0, 100.0, 20.0)],
            vec![cell(0.0, 20.0, 50.0, 40.0), cell(50.0, 20.0, 100.0, 40.0)],
            vec![cell(0.0, 40.0, 50.0, 60.0), cell(50.0, 40.0, 100.0, 60.0)],
        ];
        let elements = [
            word("Title", 10, 5, 10, 10),
            word("Region", 60, 5, 10, 10),
            word("Sub", 10, 25, 10, 10),
            word("Head", 60, 25, 10, 10),
            word("A", 10, 45, 10, 10),
            word("B", 60, 45, 10, 10),
        ];
        let element_refs = elements.iter().collect::<Vec<_>>();
        let structure = tatr::TableStructure {
            header_row_count: 2,
            spans: Vec::new(),
        };

        let (_, markdown) = build_markdown_table(&grid, &element_refs, 0.0, 0.0, &structure);

        assert_eq!(
            markdown, "| Title | Region |\n| Sub | Head |\n| --- | --- |\n| A | B |",
            "the separator must follow both TATR-detected header rows, not just row 0 (#176)"
        );
    }

    #[test]
    fn should_fall_back_to_reading_order_text_when_cell_grid_is_invalid() {
        // A single-column grid fails `is_cell_grid_valid`'s "< 2 columns" degenerate check.
        let grid = vec![vec![cell(0.0, 0.0, 100.0, 20.0)]];
        let elements = [word("recovered", 10, 5, 30, 10), word("text", 50, 5, 20, 10)];
        let element_refs = elements.iter().collect::<Vec<_>>();

        let outcome = table_region_outcome(&grid, &element_refs, (0.0, 0.0), &no_structure(), false);

        assert_eq!(
            outcome,
            TableRegionOutcome::FallbackText(RejectedTableRegion {
                text: "recovered text".to_string(),
                element_lines: vec![vec![0, 1]],
            }),
            "an invalid cell grid must not silently discard the region's OCR text (#1622)"
        );
    }

    #[test]
    fn should_report_empty_when_invalid_grid_region_has_no_ocr_text() {
        let grid = vec![vec![cell(0.0, 0.0, 100.0, 20.0)]];
        let elements: [OcrElement; 0] = [];
        let element_refs = elements.iter().collect::<Vec<_>>();

        let outcome = table_region_outcome(&grid, &element_refs, (0.0, 0.0), &no_structure(), false);

        assert_eq!(
            outcome,
            TableRegionOutcome::Empty,
            "a region with no OCR text has nothing to fall back to"
        );
    }

    /// A valid grid whose elements were all discarded by the overlap filter must not be published
    /// as a table of empty cells. Before this guard the outcome was `Recognized` with a non-empty
    /// markdown header separator, so the caller emitted a table holding none of the page's values
    /// and the GH#1622 text fallback never ran (xberg-io/xberg#1813).
    #[test]
    fn should_not_recognize_a_valid_grid_whose_elements_were_all_filtered_out() {
        let grid = vec![
            vec![cell(0.0, 0.0, 50.0, 50.0), cell(50.0, 0.0, 100.0, 50.0)],
            vec![cell(0.0, 50.0, 50.0, 100.0), cell(50.0, 50.0, 100.0, 100.0)],
        ];
        assert!(
            is_cell_grid_valid(&grid),
            "the grid must be geometrically valid, or this test would pass via the invalid-grid arm"
        );
        let element_refs: Vec<&OcrElement> = Vec::new();

        let outcome = table_region_outcome(&grid, &element_refs, (0.0, 0.0), &no_structure(), false);

        assert_eq!(
            outcome,
            TableRegionOutcome::Empty,
            "a table region with no surviving OCR elements must publish no table"
        );
    }

    #[test]
    fn should_still_recognize_a_valid_grid_via_table_region_outcome() {
        let grid = vec![
            vec![cell(0.0, 0.0, 50.0, 50.0), cell(50.0, 0.0, 100.0, 50.0)],
            vec![cell(0.0, 50.0, 50.0, 100.0), cell(50.0, 50.0, 100.0, 100.0)],
        ];
        let elements = [
            word("one", 10, 10, 10, 10),
            word("two", 60, 10, 10, 10),
            word("three", 10, 60, 10, 10),
            word("four", 60, 60, 10, 10),
        ];
        let element_refs = elements.iter().collect::<Vec<_>>();

        let outcome = table_region_outcome(&grid, &element_refs, (0.0, 0.0), &no_structure(), false);

        let TableRegionOutcome::Recognized(cells, markdown, grid, _) = outcome else {
            panic!("recognized table");
        };
        assert_eq!(
            cells,
            vec![
                vec!["one".to_string(), "two".to_string()],
                vec!["three".to_string(), "four".to_string()]
            ]
        );
        assert_eq!(markdown, "| one | two |\n| --- | --- |\n| three | four |");
        assert!(grid.is_some());
    }

    #[test]
    fn should_surface_unrecognized_table_text_from_recognize_page_tables_outcome_default() {
        // `RecognizedTablesOutcome::default()` is what the pipeline falls back to when there is
        // no render-scaled detection or no TATR model available for a page; it must carry no
        // tables and no fallback text rather than panicking downstream on an absent field.
        let outcome = RecognizedTablesOutcome::default();
        assert!(outcome.tables.is_empty());
        assert!(outcome.unrecognized_table_text.is_empty());
    }

    /// A table records the places of its words only when its cells print exactly the texts of its
    /// elements. One element is a dash glyph that a cell prints as a hyphen, and another element is a
    /// hyphen that no cell prints: the counts of the hyphen agree, and the cell would take the place of
    /// the hyphen that it does not print.
    #[cfg(all(pdf_ocr, any(feature = "ocr", feature = "ocr-wasm")))]
    #[test]
    fn a_table_whose_cells_do_not_print_exactly_its_elements_records_no_word() {
        let placed = |text: &str, left: u16| OcrCellWord {
            text: text.into(),
            bounds: [left, 100, left + 50, 150],
        };
        let outcome = |cells: &[&str], elements: &[&str]| RecognizedTablesOutcome {
            tables: vec![RecognizedTable {
                detection_bbox: BBox::new(0.0, 0.0, 100.0, 100.0),
                cells: vec![cells.iter().map(|cell| cell.to_string()).collect()],
                markdown: "| x |".into(),
            }],
            cell_words: vec![
                elements
                    .iter()
                    .zip([100u16, 200, 300])
                    .map(|(text, left)| placed(text, left))
                    .collect(),
            ],
            ..Default::default()
        };

        let (words, complete) = outcome(&["Pay", "-"], &["Pay", "-"]).cell_words_at(0);
        assert_eq!(words, [placed("Pay", 100), placed("-", 200)]);
        assert!(complete);

        for (cells, elements) in [
            (["Pay", "-"], vec!["Pay", "\u{2014}", "-"]),
            (["Pay", "-"], vec!["Pay", "\u{2014}"]),
            (["Pay", "-"], vec!["Pay", "-", "note"]),
        ] {
            let read = outcome(&cells, &elements).cell_words_at(0);
            assert_eq!(read, (Vec::new(), false), "{cells:?} from {elements:?}");
        }
    }
}

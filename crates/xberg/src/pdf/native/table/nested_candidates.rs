use std::collections::HashMap;

use xberg_native_pdf::geometry::Rect;
use xberg_native_pdf::structure::table_extractor::{Table, TableCell};

use super::source_members::{MAX_PROOF_WORK, MAX_TABLE_CELLS, MAX_TABLE_TEXT_BYTES, source_size};
use super::{NativeTable, finite_table_bounds};
use crate::extraction::grid_flatten::resolve_span_grid;

type RowPositions = Vec<Option<Vec<SpanPosition>>>;

#[derive(Debug, PartialEq)]
struct SpanPosition {
    bounds: Rect,
    text: String,
}

#[derive(Debug)]
pub(super) struct CellPositions {
    rows: Vec<RowPositions>,
    window_work: usize,
}

pub(super) fn cell_positions(table: &Table, cells: &[Vec<String>]) -> Option<CellPositions> {
    source_size(table)?;
    let columns = cells.first()?.len();
    let cell_count = cells.len().checked_mul(columns)?;
    if columns == 0 || cell_count > MAX_TABLE_CELLS || cells.iter().any(|row| row.len() != columns) {
        return None;
    }
    let text_bytes = cells
        .iter()
        .flatten()
        .map(String::len)
        .try_fold(0usize, usize::checked_add)?;
    if text_bytes > MAX_TABLE_TEXT_BYTES {
        return None;
    }

    let mut window_work = cells.len() + cell_count + text_bytes;
    let mut positions: Vec<RowPositions> = cells
        .iter()
        .map(|row| std::iter::repeat_with(|| None).take(row.len()).collect())
        .collect();
    let rows: Vec<Vec<_>> = table.rows.iter().map(|row| row.cells.iter().collect()).collect();
    resolve_span_grid(
        &rows,
        |cell| cell.colspan,
        |cell| cell.rowspan,
        |row, col, cell| {
            if let Some(position) = positions
                .get_mut(row as usize)
                .and_then(|row| row.get_mut(col as usize))
            {
                *position = source_spans(cell);
                if let Some(spans) = position {
                    window_work += spans.iter().map(|span| 1 + span.text.len()).sum::<usize>();
                }
            }
        },
    );
    Some(CellPositions {
        rows: positions,
        window_work,
    })
}

fn source_spans(cell: &TableCell) -> Option<Vec<SpanPosition>> {
    if cell.rowspan != 1 || cell.colspan != 1 {
        return None;
    }

    let spans: Vec<_> = cell
        .spans
        .iter()
        .filter(|span| !span.text.trim().is_empty())
        .map(|span| {
            let bounds = span.bbox;
            ([bounds.x, bounds.y, bounds.right(), bounds.bottom()]
                .into_iter()
                .all(f32::is_finite)
                && bounds.right() > bounds.x
                && bounds.bottom() > bounds.y)
                .then(|| SpanPosition {
                    bounds,
                    text: span.text.clone(),
                })
        })
        .collect::<Option<_>>()?;
    (!spans.is_empty()).then_some(spans)
}

struct PageCandidates<'a> {
    parents: Vec<&'a NativeTable>,
    remaining: usize,
}

pub(super) fn remove_covered_strict_tables(strict: &mut Vec<NativeTable>, bordered: &[NativeTable]) {
    let mut parents_by_page = HashMap::new();
    for parent in bordered.iter().filter(|candidate| candidate.cell_positions.is_some()) {
        parents_by_page
            .entry(parent.table.page_number)
            .or_insert_with(|| PageCandidates {
                parents: Vec::new(),
                remaining: MAX_PROOF_WORK,
            })
            .parents
            .push(parent);
    }
    strict.retain(|child| {
        let Some(page) = parents_by_page.get_mut(&child.table.page_number) else {
            return true;
        };
        let Some(positions) = &child.cell_positions else {
            return true;
        };
        if page.remaining == 0 || positions.rows.iter().flatten().any(Option::is_none) {
            return true;
        }
        for parent in &page.parents {
            if page.remaining == 0 {
                break;
            }
            if covers_child(parent, child, positions, &mut page.remaining) {
                return false;
            }
        }
        true
    });
}

fn covers_child(
    parent: &NativeTable,
    child: &NativeTable,
    child_positions: &CellPositions,
    remaining: &mut usize,
) -> bool {
    *remaining -= 1;
    let (Some(parent_box), Some(child_box), Some(parent_positions)) = (
        parent.table.bounding_box,
        child.table.bounding_box,
        &parent.cell_positions,
    ) else {
        return false;
    };
    let child_rows = child.table.cells.len();
    if child_rows < 2
        || child_rows >= parent.table.cells.len()
        || !finite_table_bounds(parent_box)
        || !finite_table_bounds(child_box)
        || parent_box.x0 > child_box.x0
        || parent_box.x1 < child_box.x1
        || parent_box.y0 > child_box.y0
        || parent_box.y1 < child_box.y1
    {
        return false;
    }

    // Both passes must report the same ordered source spans in the same
    // columns across consecutive rows. A cell's envelope can hide differences
    // between its interior spans. ~keep
    for (positions, cells) in parent_positions
        .rows
        .windows(child_rows)
        .zip(parent.table.cells.windows(child_rows))
    {
        let Some(left) = remaining.checked_sub(child_positions.window_work) else {
            *remaining = 0;
            break;
        };
        *remaining = left;
        if positions == child_positions.rows.as_slice() && cells == child.table.cells.as_slice() {
            return true;
        }
    }
    false
}

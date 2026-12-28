//! Fair table-cell allocation for XLSX workbooks.
//!
//! A long sheet keeps its leading rows when it does not fit, so charging sheets in workbook order
//! can spend the whole `max_table_cells` budget before short later sheets are seen. Measure every
//! sheet first, keep whole sheets smallest first while they fit, and give the remaining cells to the
//! leading rows of the sheets that did not fit, in workbook order. A workbook that fits is not read a
//! second time.

use super::preflight_budget;
use std::io::{Read, Seek};

use crate::Result;
use crate::extractors::security::{SecurityBudget, SecurityLimits};

use super::{
    FormulaText, RowProgress, SkippedSheets, UnavailableFormulas, XlsxPreflight, is_cell_limit, validate_xlsx_sheet,
};

pub(super) fn validate_xlsx_fair<R: Read + Seek>(
    workbook: &mut calamine::Xlsx<R>,
    names: &[String],
    limits: &SecurityLimits,
) -> Result<SkippedSheets> {
    let mut budget = preflight_budget(limits);
    let measured = measure_sheets(workbook, names, limits, &mut budget)?;
    let mut skipped = SkippedSheets::new(limits);
    if measured.keeps_every_sheet(limits) {
        return Ok(skipped);
    }
    let measured = measured.cells;
    // Measurement and the fair preflight share the same monotonic iteration count.
    budget.reset_sheet_charges();
    let whole = plan_whole_sheets(&measured, limits.max_table_cells);
    let mut formula_text = FormulaText {
        used: 0,
        max: limits.max_content_size,
    };
    let mut reserved_whole = measured
        .iter()
        .zip(&whole)
        .filter(|(_, is_whole)| **is_whole)
        .fold(0usize, |total, (cells, _)| total.saturating_add(*cells));
    let mut preflight = XlsxPreflight::new(limits, &mut skipped, &mut formula_text);
    for (index, name) in names.iter().enumerate() {
        let used = budget.table.current_cells();
        let cap = if whole[index] {
            let cells = measured[index];
            reserved_whole = reserved_whole.saturating_sub(cells);
            cells.min(limits.max_table_cells.saturating_sub(used))
        } else {
            limits
                .max_table_cells
                .saturating_sub(used)
                .saturating_sub(reserved_whole)
        };
        let previous_ceiling = budget.table.max_cells();
        budget.table.set_max_cells(used.saturating_add(cap));
        let result = preflight.preflight_sheet(workbook, index, name, &mut budget);
        budget.table.set_max_cells(previous_ceiling);
        result?;
    }
    Ok(skipped)
}

/// Slack cells that let a workbook with a few capped sheets and small sheets be measured whole.
const MEASURE_WORK_SLACK_CELLS: usize = 16;

/// What measuring every sheet found.
struct Measured {
    /// Cell charge of each sheet, `max_table_cells + 1` for one over its ceiling.
    cells: Vec<usize>,
    /// Text bytes of all sheets together.
    text: usize,
    /// Whether any sheet's formula text was left out.
    suppressed: bool,
}

impl Measured {
    /// Whether the preflight would charge every sheet as measured and skip nothing.
    ///
    /// A workbook with formula text left out is not covered: the preflight's first read of such a
    /// sheet runs under its smaller measured cell cap, and can stop before it reaches that text.
    fn keeps_every_sheet(&self, limits: &SecurityLimits) -> bool {
        let cells = self
            .cells
            .iter()
            .fold(0usize, |total, cells| total.saturating_add(*cells));
        !self.suppressed && self.text <= limits.max_content_size && cells <= limits.max_table_cells
    }
}

/// The charges of one measured sheet.
struct SheetMeasure {
    cells: usize,
    text: usize,
    suppressed: bool,
}

/// Measured cell charges of every sheet, capped once one sheet exceeds `max_table_cells`.
///
/// Measurement shares the caller's content ceilings and iteration budget, and resets only the
/// per-sheet table/text charges between sheets. It stops reading a sheet as soon as it crosses its
/// ceiling, recording `max_table_cells + 1`, which the plan never keeps whole. The ceiling is the
/// table-cell limit until the total measured cells pass a small multiple of it, then an equal share
/// of the limit for each sheet. So parser work stays proportional to `max_table_cells`, and every
/// sheet no larger than its share is still measured and kept whole.
fn measure_sheets<R: Read + Seek>(
    workbook: &mut calamine::Xlsx<R>,
    names: &[String],
    limits: &SecurityLimits,
    budget: &mut SecurityBudget,
) -> Result<Measured> {
    let mut formula_text = FormulaText {
        used: 0,
        max: limits.max_content_size,
    };
    let max_work = limits
        .max_table_cells
        .saturating_mul(3)
        .saturating_add(MEASURE_WORK_SLACK_CELLS);
    let share = limits.max_table_cells / names.len().max(1);
    let mut measured = Measured {
        cells: Vec::with_capacity(names.len()),
        text: 0,
        suppressed: false,
    };
    let mut total = 0usize;
    for name in names {
        let ceiling = if total > max_work {
            share
        } else {
            limits.max_table_cells
        };
        budget.table.set_max_cells(ceiling);
        let sheet = measure_sheet(workbook, name, limits, budget, &mut formula_text)?;
        total = total.saturating_add(sheet.cells);
        measured.cells.push(sheet.cells);
        measured.text = measured.text.saturating_add(sheet.text);
        measured.suppressed |= sheet.suppressed;
    }
    Ok(measured)
}

fn measure_sheet<R: Read + Seek>(
    workbook: &mut calamine::Xlsx<R>,
    name: &str,
    limits: &SecurityLimits,
    budget: &mut SecurityBudget,
    formula_text: &mut FormulaText,
) -> Result<SheetMeasure> {
    budget.reset_sheet_charges();
    let text_before = formula_text.used;
    let mut progress = RowProgress::default();
    let mut unavailable = UnavailableFormulas::default();
    let result = validate_xlsx_sheet(
        workbook,
        name,
        limits,
        budget,
        &mut progress,
        formula_text,
        &mut unavailable,
    );
    match result {
        Ok(_) if unavailable.suppressed => {
            formula_text.used = text_before;
            measure_suppressed_sheet(workbook, name, limits, budget, formula_text)
        }
        Ok(text) => Ok(SheetMeasure {
            cells: budget.table.current_cells(),
            text,
            suppressed: false,
        }),
        Err(error) if is_cell_limit(&error) && unavailable.suppressed => {
            formula_text.used = text_before;
            measure_suppressed_sheet(workbook, name, limits, budget, formula_text)
        }
        Err(error) if is_cell_limit(&error) => {
            formula_text.used = text_before;
            Ok(SheetMeasure {
                cells: limits.max_table_cells.saturating_add(1),
                text: 0,
                suppressed: false,
            })
        }
        Err(error) => Err(error),
    }
}

/// The preflight rereads a sheet from the start with unavailable formula text left empty when it
/// suppresses any such cell; mirror that reread so the measured cell charge and shared formula-text
/// state match the sheet's preflight.
fn measure_suppressed_sheet<R: Read + Seek>(
    workbook: &mut calamine::Xlsx<R>,
    name: &str,
    limits: &SecurityLimits,
    budget: &mut SecurityBudget,
    formula_text: &mut FormulaText,
) -> Result<SheetMeasure> {
    budget.reset_sheet_charges();
    let mut progress = RowProgress::default();
    let mut unavailable = UnavailableFormulas {
        suppressed: true,
        ..Default::default()
    };
    match validate_xlsx_sheet(
        workbook,
        name,
        limits,
        budget,
        &mut progress,
        formula_text,
        &mut unavailable,
    ) {
        Ok(text) => Ok(SheetMeasure {
            cells: budget.table.current_cells(),
            text,
            suppressed: true,
        }),
        Err(error) if is_cell_limit(&error) => Ok(SheetMeasure {
            cells: limits.max_table_cells.saturating_add(1),
            text: 0,
            suppressed: true,
        }),
        Err(error) => Err(error),
    }
}

/// Mark the sheets kept whole, smallest first, while their measured cell counts fit the limit.
fn plan_whole_sheets(measured: &[usize], max_cells: usize) -> Vec<bool> {
    let mut order: Vec<usize> = (0..measured.len()).collect();
    order.sort_by_key(|&index| (measured[index], index));
    let mut whole = vec![false; measured.len()];
    let mut remaining = max_cells;
    for index in order {
        let cells = measured[index];
        if cells <= remaining {
            whole[index] = true;
            remaining -= cells;
        }
    }
    whole
}

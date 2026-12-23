//! Fair table-cell allocation for XLSX workbooks.
//!
//! A long sheet keeps its leading rows when it does not fit, so charging sheets in workbook order
//! can spend the whole `max_table_cells` budget before short later sheets are seen. Measure every
//! sheet first, keep whole sheets smallest first while they fit, and give the remaining cells to the
//! leading rows of the sheets that did not fit, in workbook order.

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
    let mut budget = SecurityBudget::from_limits(limits);
    let measured = measure_sheets(workbook, names, limits, &mut budget)?;
    // Measurement and the fair preflight share the same monotonic iteration count.
    budget.reset_sheet_charges();
    let whole = plan_whole_sheets(&measured, limits.max_table_cells);
    let mut skipped = SkippedSheets::new(limits);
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
) -> Result<Vec<usize>> {
    let mut formula_text = FormulaText {
        used: 0,
        max: limits.max_content_size,
    };
    let max_work = limits
        .max_table_cells
        .saturating_mul(3)
        .saturating_add(MEASURE_WORK_SLACK_CELLS);
    let share = limits.max_table_cells / names.len().max(1);
    let mut measured = Vec::with_capacity(names.len());
    let mut total = 0usize;
    for name in names {
        let ceiling = if total > max_work {
            share
        } else {
            limits.max_table_cells
        };
        budget.table.set_max_cells(ceiling);
        let cells = measure_sheet(workbook, name, limits, budget, &mut formula_text)?;
        total = total.saturating_add(cells);
        measured.push(cells);
    }
    Ok(measured)
}

fn measure_sheet<R: Read + Seek>(
    workbook: &mut calamine::Xlsx<R>,
    name: &str,
    limits: &SecurityLimits,
    budget: &mut SecurityBudget,
    formula_text: &mut FormulaText,
) -> Result<usize> {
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
        Ok(()) if unavailable.suppressed => {
            formula_text.used = text_before;
            measure_suppressed_sheet(workbook, name, limits, budget, formula_text)
        }
        Ok(()) => Ok(budget.table.current_cells()),
        Err(error) if is_cell_limit(&error) && unavailable.suppressed => {
            formula_text.used = text_before;
            measure_suppressed_sheet(workbook, name, limits, budget, formula_text)
        }
        Err(error) if is_cell_limit(&error) => {
            formula_text.used = text_before;
            Ok(limits.max_table_cells.saturating_add(1))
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
) -> Result<usize> {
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
        Ok(()) => Ok(budget.table.current_cells()),
        Err(error) if is_cell_limit(&error) => Ok(limits.max_table_cells.saturating_add(1)),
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

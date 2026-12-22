//! Fair table-cell allocation for XLSX workbooks.
//!
//! A long sheet keeps its leading rows when it does not fit, so charging sheets in workbook order
//! can spend the whole `max_table_cells` budget before short later sheets are seen. Measure every
//! sheet first, keep whole sheets smallest first while they fit, and give the remaining cells to the
//! leading rows of the sheets that did not fit, in workbook order.

use std::io::{Read, Seek};

use crate::Result;
use crate::extractors::security::{SecurityBudget, SecurityLimits};

use super::{FormulaText, RowProgress, SkippedSheets, UnavailableFormulas, XlsxPreflight, validate_xlsx_sheet};

pub(super) fn validate_xlsx_fair<R: Read + Seek>(
    workbook: &mut calamine::Xlsx<R>,
    names: &[String],
    limits: &SecurityLimits,
) -> Result<SkippedSheets> {
    let measured = measure_sheets(workbook, names, limits)?;
    let whole = plan_whole_sheets(&measured, limits.max_table_cells);
    let mut budget = SecurityBudget::from_limits(limits);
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

/// Full cell charges of every sheet, read past where a shared budget would have cut each one.
///
/// Measurement shares the iteration budget monotonically across all sheets; a workbook whose
/// sheets do not fit that budget falls back to the sequential preflight. Text and per-sheet cell
/// ceilings are relaxed so the full geometry is measured without failing on limits the selected
/// sheets then respect.
fn measure_sheets<R: Read + Seek>(
    workbook: &mut calamine::Xlsx<R>,
    names: &[String],
    limits: &SecurityLimits,
) -> Result<Vec<usize>> {
    let measure_limits = SecurityLimits {
        max_table_cells: usize::MAX,
        max_content_size: usize::MAX,
        ..limits.clone()
    };
    let mut budget = SecurityBudget::from_limits(&measure_limits);
    let mut measured = Vec::with_capacity(names.len());
    for name in names {
        let before = budget.table.current_cells();
        let mut progress = RowProgress::default();
        let mut formula_text = FormulaText {
            used: 0,
            max: limits.max_content_size,
        };
        let mut unavailable = UnavailableFormulas::default();
        validate_xlsx_sheet(
            workbook,
            name,
            &measure_limits,
            &mut budget,
            &mut progress,
            &mut formula_text,
            &mut unavailable,
        )?;
        measured.push(budget.table.current_cells().saturating_sub(before));
    }
    Ok(measured)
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

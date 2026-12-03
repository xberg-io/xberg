//! Per-sheet reading for XLSX workbooks, split out to keep `excel.rs` under the
//! line-count limit.

use calamine::Reader;
use std::collections::HashSet;
use std::io::{Read, Seek};

use crate::types::{ExcelSheet, ProcessingWarning};

use super::table_budget;
use super::unavailable_formulas::{
    SheetFormulas, format_sheet_formulas, read_sheet_formulas, warn_suppressed_formulas, warn_unreadable_formulas,
};
use super::{
    SkippedSheets, SpreadsheetOptions, XlsxSheetView, XlsxVisibilityHints, final_view::FinalViewBudget,
    process_xlsx_sheet_safe,
};

pub(super) fn hidden_sheet_names<RS: Read + Seek>(workbook: &calamine::Xlsx<RS>) -> HashSet<String> {
    workbook
        .sheets_metadata()
        .iter()
        .filter(|sheet| !matches!(sheet.visible, calamine::SheetVisible::Visible))
        .map(|sheet| sheet.name.clone())
        .collect()
}

pub(super) struct XlsxSheetReader<'a, RS> {
    pub(super) workbook: &'a mut calamine::Xlsx<RS>,
    pub(super) epoch_1904: bool,
    pub(super) skipped: &'a SkippedSheets,
    pub(super) options: SpreadsheetOptions,
    pub(super) visibility: Option<&'a XlsxVisibilityHints>,
    pub(super) budget: &'a mut FinalViewBudget,
}

pub(super) fn read_xlsx_sheet<RS: Read + Seek>(
    reader: &mut XlsxSheetReader<'_, RS>,
    index: usize,
    name: &str,
    warnings: &mut Vec<ProcessingWarning>,
) -> (Option<ExcelSheet>, Option<String>) {
    let truncated = reader.skipped.truncated(index);
    let suppressed = reader.skipped.suppressed_formulas(index);
    // A truncated sheet's formula range would be built in full, past the cell budget.
    let formula_read =
        (truncated.is_none() && suppressed.is_none()).then(|| read_sheet_formulas(reader.workbook, name));
    let formula_range = formula_read.as_ref().and_then(|read| read.as_ref().ok());
    let show_formulas = suppressed.is_none();
    let mut formula_metadata = formula_range.and_then(format_sheet_formulas);
    let view = if reader.options.final_view {
        XlsxSheetView::Final(reader.visibility.and_then(|hints| hints.get(name)))
    } else {
        XlsxSheetView::Raw
    };
    // A sheet that is skipped (failed or hidden) must not keep the text it charged to the
    // shared budget, or later visible sheets would be rejected by bytes nobody retains.
    let checkpoint = reader.budget.checkpoint();
    let sheet = match truncated {
        Some(truncated) => {
            let (sheet, kept_formulas) = table_budget::read_truncated_xlsx_sheet(
                reader.workbook,
                table_budget::TruncatedSheetRead {
                    name,
                    sheet: truncated,
                    epoch_1904: reader.epoch_1904,
                    show_formulas,
                    view,
                    budget: reader.budget,
                },
                warnings,
            );
            formula_metadata = kept_formulas;
            sheet
        }
        None => process_xlsx_sheet_safe(
            reader.workbook,
            name,
            reader.epoch_1904,
            SheetFormulas::new(show_formulas, formula_range),
            warnings,
            view,
            reader.budget,
        ),
    };
    if sheet.is_err() {
        reader.budget.restore(checkpoint);
    }
    if let Some(count) = suppressed {
        warn_suppressed_formulas(warnings, name, count);
    }
    let sheet = match sheet {
        Ok(sheet) => {
            if let Some(Err(error)) = &formula_read {
                warn_unreadable_formulas(warnings, name, error);
            }
            Some(sheet)
        }
        Err(error) => {
            tracing::warn!("Failed to process sheet '{}': {}", name, error);
            super::push_warning(
                warnings,
                "excel",
                format!("Sheet '{name}' could not be processed and was skipped ({error})"),
            );
            None
        }
    };
    (sheet, formula_metadata)
}

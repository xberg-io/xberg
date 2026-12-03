//! Reading the kept leading rows of a truncated XLSX worksheet, split out to keep
//! `table_budget.rs` under the line-count limit.

use std::collections::HashMap;
use std::io::{Read, Seek};

use calamine::DataRef;

use crate::error::{Result, XbergError};

use super::super::{
    MAX_METADATA_ENTRIES_PER_SHEET, SheetVisibilityHints, XlsxSheetView, datetime, final_view,
    final_view::FinalViewBudget, process_sheet, unavailable_formula_value,
    unavailable_formulas::format_formula_entries, warn_unavailable_formulas,
};
use super::{SheetBounds, TruncatedSheet};

/// Builds the kept leading rows of a truncated worksheet from its streamed cells, never spanning more
/// cells than the preflight charged for them.
pub(crate) struct TruncatedRange {
    sheet: TruncatedSheet,
    cells: Vec<calamine::Cell<calamine::Data>>,
    kept: SheetBounds,
    /// Lowest kept row seen; rows can arrive out of order.
    first_row: Option<u32>,
}

impl TruncatedRange {
    pub(super) fn new(sheet: TruncatedSheet) -> Self {
        Self {
            sheet,
            cells: Vec::new(),
            kept: SheetBounds::default(),
            first_row: None,
        }
    }

    pub(super) fn len(&self) -> usize {
        self.cells.len()
    }

    /// Adds a cell of the kept rows; returns `false` at the first cell past them, where reading stops.
    pub(super) fn push(&mut self, position: (u32, u32), value: calamine::Data) -> bool {
        let row = position.0;
        if row >= self.sheet.row_end {
            return false;
        }
        self.first_row = Some(self.first_row.map_or(row, |first| first.min(row)));
        if matches!(value, calamine::Data::Empty) {
            return true;
        }
        let mut grown = self.kept.clone();
        if grown.grow(position).is_ok_and(|cells| cells <= self.sheet.max_cells) {
            self.kept = grown;
            self.cells.push(calamine::Cell::new(position, value));
        }
        true
    }

    pub(super) fn finish(
        self,
        name: &str,
        warnings: &mut Vec<crate::types::ProcessingWarning>,
    ) -> crate::types::ExcelSheet {
        let range = match calamine::Range::from_sparse(self.cells) {
            Ok(range) => range,
            // calamine refuses a dense range over 100 million cells instead of allocating it;
            // our kept rows stay inside `security_limits.max_table_cells`, so only a limit set
            // above that cap reaches this. Skip the sheet instead of panicking and say why. ~keep
            Err(_) => {
                crate::core::diagnostics::push_warning(
                    warnings,
                    "excel",
                    format!(
                        "Sheet '{name}' was skipped: the rows kept for it span more than {} cells, \
                         the dense-range limit calamine enforces; lower `security_limits.max_table_cells` \
                         to read a prefix of it",
                        calamine::MAX_CELLS
                    ),
                );
                return process_sheet(name, &calamine::Range::empty(), warnings);
            }
        };
        let sheet = process_sheet(name, &range, warnings);
        let first = u64::from(self.first_row.unwrap_or_default());
        let kept = range
            .end()
            .map_or(0, |(row, _)| (u64::from(row) + 1).saturating_sub(first));
        let message = format!(
            "Sheet '{name}' was truncated to its first {kept} {}: the remaining rows did not fit in the \
             remaining table-cell budget (`security_limits.max_table_cells` is {}); raise the limit to extract \
             the whole sheet",
            if kept == 1 { "row" } else { "rows" },
            self.sheet.limit
        );
        crate::core::diagnostics::push_warning(warnings, "excel", message);
        sheet
    }
}

/// One truncated worksheet read: what to keep and how to render it.
pub(crate) struct TruncatedSheetRead<'a> {
    pub(crate) name: &'a str,
    pub(crate) sheet: TruncatedSheet,
    pub(crate) epoch_1904: bool,
    pub(crate) show_formulas: bool,
    pub(crate) view: XlsxSheetView<'a>,
    pub(crate) budget: &'a mut FinalViewBudget,
}

/// Read the kept leading rows of an XLSX worksheet the preflight truncated. Reading stops at the first
/// row past them, so the rows left out are never read.
pub(crate) fn read_truncated_xlsx_sheet<R: Read + Seek>(
    workbook: &mut calamine::Xlsx<R>,
    request: TruncatedSheetRead<'_>,
    warnings: &mut Vec<crate::types::ProcessingWarning>,
) -> (Result<crate::types::ExcelSheet>, Option<String>) {
    let TruncatedSheetRead {
        name,
        sheet,
        epoch_1904,
        show_formulas,
        view,
        budget,
    } = request;
    let mut kept = TruncatedRange::new(sheet);
    let mut unavailable = 0usize;
    let mut formulas = KeptFormulas::default();
    {
        let reader = workbook.worksheet_cells_reader(name);
        let mut reader = match reader {
            Ok(reader) => reader,
            Err(error) => {
                return (
                    Err(XbergError::parsing(format!(
                        "Failed to read worksheet '{name}': {error}"
                    ))),
                    formulas.metadata(),
                );
            }
        };
        loop {
            let cell = match reader.next_cell_with_formula() {
                Ok(Some(cell)) => cell,
                Ok(None) => break,
                Err(error) => {
                    return (
                        Err(XbergError::parsing(format!(
                            "Failed to read worksheet '{name}': {error}"
                        ))),
                        formulas.metadata(),
                    );
                }
            };
            let value = match (&cell.value, cell.formula.as_deref()) {
                (DataRef::Empty, Some(formula)) if show_formulas && !formula.is_empty() => {
                    unavailable_formula_value(formula)
                }
                (value, _) => super::super::owned_xlsx_cell_value(value),
            };
            let shown_formula = matches!(cell.value, DataRef::Empty) && !matches!(value, calamine::Data::Empty);
            let before = kept.len();
            if !kept.push(cell.pos, value) {
                break;
            }
            formulas.push(cell.pos, cell.formula.as_deref());
            unavailable += usize::from(shown_formula && kept.len() > before);
        }
    }
    if epoch_1904 {
        datetime::resolve_xlsx_epoch_zero_in_sparse(workbook, name, &mut kept.cells);
    }
    warn_unavailable_formulas(warnings, name, unavailable);
    let sheet = match view {
        // Final view filters the same kept cells the raw path would return, so truncation
        // and visibility agree instead of showing an unfiltered prefix.
        XlsxSheetView::Final(hints) => {
            let last_row = kept.cells.iter().map(|cell| cell.get_position().0).max();
            let kept_rows = last_row.map_or(0, |row| {
                (u64::from(row) + 1).saturating_sub(u64::from(kept.first_row.unwrap_or_default()))
            });
            let default = SheetVisibilityHints::default();
            let visibility = hints.unwrap_or(&default);
            let merged = workbook.merge_cells_by_sheet_name(name).unwrap_or_default();
            let number_formats = read_kept_number_formats(workbook, name, kept.sheet.row_end);
            final_view::build_final_view_grid(
                kept.cells
                    .into_iter()
                    .map(|cell| (cell.get_position(), cell.get_value().clone())),
                visibility,
                &merged,
                |row, col| number_formats.get(&(row, col)).cloned(),
                budget,
            )
            .map(|grid| {
                push_truncation_warning(name, kept_rows, kept.sheet.limit, warnings);
                final_view::process_display_grid(name, grid)
            })
        }
        XlsxSheetView::Raw => Ok(kept.finish(name, warnings)),
    };
    // The metadata collected for the kept prefix survives a render failure: the sheet is
    // skipped, but its formulas are still reported for the rows that were read.
    (sheet, formulas.metadata())
}

/// Number formats of the retained prefix cells, read only up to `row_end`.
///
/// `worksheet_style` reopens the sheet and reads all of `sheetData`, which a small
/// `max_table_cells` does not bound; a parse error in the discarded suffix would
/// also make it drop every format of the valid prefix.
fn read_kept_number_formats<R: Read + Seek>(
    workbook: &mut calamine::Xlsx<R>,
    name: &str,
    row_end: u32,
) -> HashMap<(u32, u32), String> {
    let Ok(mut reader) = workbook.worksheet_cells_reader(name) else {
        return HashMap::new();
    };
    let mut formats = HashMap::new();
    while let Ok(Some((cell, style_id))) = reader.next_cell_with_style_id() {
        if cell.get_position().0 >= row_end {
            break;
        }
        let style = reader.styles().get(style_id);
        if let Some(format) = style.and_then(|style| style.number_format.as_ref()) {
            formats.insert(cell.get_position(), format.format_code.clone());
        }
    }
    formats
}

fn push_truncation_warning(
    name: &str,
    kept_rows: u64,
    limit: usize,
    warnings: &mut Vec<crate::types::ProcessingWarning>,
) {
    let message = format!(
        "Sheet '{name}' was truncated to its first {kept_rows} {}: the remaining rows did not fit in the \
         remaining table-cell budget (`security_limits.max_table_cells` is {limit}); raise the limit to extract \
         the whole sheet",
        if kept_rows == 1 { "row" } else { "rows" }
    );
    crate::core::diagnostics::push_warning(warnings, "excel", message);
}

/// The formulas of a truncated sheet's kept rows, for its `formulas_<sheet>` metadata. Only the first
/// entries are kept as text, but the origin their references are relative to is the top-left formula
/// cell of all of them, as for a sheet read in full.
#[derive(Default)]
struct KeptFormulas {
    origin: Option<(u32, u32)>,
    entries: Vec<((u32, u32), String)>,
}

impl KeptFormulas {
    fn push(&mut self, position: (u32, u32), formula: Option<&str>) {
        let Some(formula) = formula.filter(|formula| !formula.is_empty()) else {
            return;
        };
        let origin = self.origin.get_or_insert(position);
        *origin = (origin.0.min(position.0), origin.1.min(position.1));
        if self.entries.len() < MAX_METADATA_ENTRIES_PER_SHEET {
            self.entries.push((position, formula.to_owned()));
        }
    }

    fn metadata(mut self) -> Option<String> {
        self.entries.sort_by_key(|(position, _)| *position);
        format_formula_entries(
            self.entries
                .iter()
                .map(|(position, formula)| (*position, formula.as_str())),
            self.origin?,
        )
    }
}

//! Excel and spreadsheet extraction functions.
//!
//! This module provides Excel file parsing using the `calamine` library.
//! Supports both modern Office Open XML formats (.xlsx, .xlsm, .xlam, .xltm, .xlsb)
//! and legacy binary formats (.xls, .xla), as well as OpenDocument spreadsheets (.ods).
//!
//! # Features
//!
//! - **Multiple formats**: XLSX, XLSM, XLS, XLSB, ODS
//! - **Sheet extraction**: Reads all sheets from workbook
//! - **Markdown conversion**: Converts spreadsheet data to Markdown tables
//! - **Office metadata**: Extracts core properties, custom properties (when `office` feature enabled)
//! - **Error handling**: Distinguishes between format errors and true I/O errors
//!
//! # Example
//!
//! Not run as a doctest: `pub(crate)`, so it is unreachable from a downstream crate.
//!
//! ```ignore
//! use xberg::extraction::excel::read_excel_file;
//!
//! # fn example() -> xberg::Result<()> {
//! let (workbook, _warnings) = read_excel_file("data.xlsx", &Default::default())?;
//!
//! println!("Sheet count: {}", workbook.sheets.len());
//! for sheet in &workbook.sheets {
//!     println!("Sheet: {}", sheet.name);
//! }
//! # Ok(())
//! # }
//! ```
use calamine::{Data, DataRef, Range, Reader, SheetVisible};
use std::collections::{HashMap, HashSet};
use std::fmt::Write as FmtWrite;
use std::io::{Cursor, Read, Seek};
use std::path::Path;

use crate::core::diagnostics::push_warning;
use crate::error::{Result, XbergError};
use crate::extraction::capacity;
use crate::extractors::security::SecurityLimits;
use crate::types::revisions::{DocumentRevision, RevisionDelta, RevisionKind};
use crate::types::{ExcelSheet, ExcelWorkbook, ProcessingWarning};

/// Maximum number of cells in a Range's bounding box before we consider it pathological.
/// This threshold is set to prevent OOM when processing files with sparse data at extreme
/// positions (e.g., Excel Solver files that have cells at A1 and XFD1048575).
///
/// 100 million cells at ~64 bytes each = ~6.4 GB, which is a reasonable upper limit.
const MAX_BOUNDING_BOX_CELLS: u64 = 100_000_000;

/// Most rows and columns listed by a sparse table that is over [`MAX_UNCUT_SPARSE_POSITIONS`].
const MAX_SPARSE_OUTPUT_ROWS: usize = 1000;
const MAX_SPARSE_OUTPUT_COLS: usize = 50;
/// A sparse table with at most this many positions (used rows x used columns) is kept whole.
const MAX_UNCUT_SPARSE_POSITIONS: usize = 1_000_000;

/// The rows and columns that a sparse table shows, out of its used rows and columns.
fn sparse_display_size(rows: usize, cols: usize) -> (usize, usize) {
    if rows.saturating_mul(cols) <= MAX_UNCUT_SPARSE_POSITIONS {
        (rows, cols)
    } else {
        (rows.min(MAX_SPARSE_OUTPUT_ROWS), cols.min(MAX_SPARSE_OUTPUT_COLS))
    }
}

/// A sheet claiming more rows than this with fewer than
/// [`MIN_ACTUAL_CELLS_FOR_EXTREME_SHEET`] non-empty cells is rendered sparsely rather
/// than allocating every position in its span.
const MAX_REASONABLE_DENSE_ROWS: usize = 100_000;
const MIN_ACTUAL_CELLS_FOR_EXTREME_SHEET: usize = 10_000;

/// Dense grids keep blank rows and columns between stored cells. When a sheet's
/// bounding span holds more positions per populated cell than this, it renders
/// through the sparse layout so a few far-apart cells cannot allocate a huge
/// blank grid.
const MAX_DENSE_POSITIONS_PER_VISIBLE_CELL: u64 = 64;

/// Maximum number of formula/hyperlink/comment entries recorded per sheet in
/// `ExcelWorkbook::metadata` before the list is truncated. Keeps the metadata
/// map bounded for a pathological sheet with tens of thousands of formulas or
/// hyperlinks (xberg-io/xberg#89); this is a defensive cap, not a
/// user-configurable limit.
const MAX_METADATA_ENTRIES_PER_SHEET: usize = 200;

#[cfg(feature = "office")]
use crate::extraction::office_metadata::{
    app_properties::{DOC_SECURITY_KEY, decode_doc_security_flags},
    parse_core_properties, parse_custom_properties, parse_xlsx_app_properties, read_properties,
};
#[cfg(feature = "office")]
use serde_json::Value;

/// Office-metadata, revision-header, and cell-comment extraction, split out to keep this file
/// under the line-count limit.
mod package_metadata;
#[cfg(test)]
use package_metadata::extract_xlsx_revisions_from_bytes;
#[cfg(feature = "office")]
pub(crate) use package_metadata::hidden_sheet_embedding_parts;
#[cfg(test)]
use package_metadata::parse_comments_xml;
#[cfg(feature = "office")]
use package_metadata::{
    extract_ods_office_metadata_from_bytes, extract_ods_office_metadata_from_file,
    extract_xlsx_office_metadata_from_bytes, extract_xlsx_office_metadata_from_file,
};

mod datetime;
mod display;
mod final_view;
mod table_budget;
mod table_headers;
mod unavailable_formulas;
mod xlsx_sheet;

use crate::extractors::excel::{discard_external_formula_warnings, warn_external_formulas};
use final_view::{FinalViewBudget, SheetVisibilityHints, XlsWorkbookHints, XlsxVisibilityHints};
use table_budget::SkippedSheets;
pub(crate) use table_headers::{DeclaredTableHeaders, read_xlsx_table_headers};
use xlsx_sheet::{XlsxSheetReader, hidden_sheet_names, read_xlsx_sheet};

thread_local! {
    static SHEET_CANCEL: std::cell::RefCell<Option<crate::cancellation::CancellationToken>> =
        const { std::cell::RefCell::new(None) };
}

/// Restores the previous token of this thread's sheet loops when dropped.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(crate) struct SheetCancelScope(Option<crate::cancellation::CancellationToken>);

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
impl Drop for SheetCancelScope {
    fn drop(&mut self) {
        SHEET_CANCEL.with(|slot| *slot.borrow_mut() = self.0.take());
    }
}

/// Makes the sheet loops on this thread stop with [`crate::XbergError::Cancelled`] once `token`
/// is cancelled. A thread-local keeps the parser signatures unchanged: the workbook is parsed
/// on one blocking worker thread.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(crate) fn scope_sheet_cancel(token: Option<&crate::cancellation::CancellationToken>) -> SheetCancelScope {
    SheetCancelScope(SHEET_CANCEL.with(|slot| slot.replace(token.cloned())))
}

/// The token [`scope_sheet_cancel`] installed on this thread, for the preflight budgets.
fn sheet_cancel_token() -> Option<crate::cancellation::CancellationToken> {
    SHEET_CANCEL.with(|slot| slot.borrow().clone())
}

fn check_sheet_cancelled() -> Result<()> {
    SHEET_CANCEL.with(|slot| crate::cancellation::check_cancelled(slot.borrow().as_ref()))
}

/// Options that change how a spreadsheet is rendered.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct SpreadsheetOptions {
    /// Render only what the saved workbook shows: visible sheets, rows and
    /// columns, merged ranges, and saved number formats.
    pub final_view: bool,
    /// Leave hidden and very-hidden sheets out, with their formulas, hyperlinks and
    /// comments. Unlike `final_view`, nothing about the visible sheets changes.
    pub skip_hidden_sheets: bool,
    /// Leave cell comments out.
    pub skip_comments: bool,
}
use unavailable_formulas::{
    SheetFormulas, format_sheet_formulas, read_sheet_formulas, show_unavailable_formulas, unavailable_formula_value,
    warn_unavailable_formulas, warn_unreadable_formulas,
};

/// Format dispatch and the `read_excel_file`/`read_excel_bytes` entry points, split out to
/// keep this file under the line-count limit.
mod open;
#[cfg(all(test, unix))]
pub(crate) use open::read_xlsx_family_file;
pub(crate) use open::{
    is_xlsx_family_path, read_converted_spreadsheet_file, read_excel_bytes_with_options, read_excel_file_with_options,
    read_xlsx_family_file_with_options, utf16_file_parts_to_utf8, utf16_parts_to_utf8,
};
#[cfg(test)]
pub(crate) use open::{read_excel_bytes, read_excel_file};

/// Result of reading a spreadsheet: the parsed workbook plus any
/// [`ProcessingWarning`]s accumulated while reading it (a sheet that failed
/// to parse, a worksheet range that could not be read, or output truncated
/// against an internal safety cap). See the module doc on
/// `core::diagnostics` for the warning convention this follows.
pub(crate) type ExcelReadResult = (ExcelWorkbook, Vec<ProcessingWarning>);

/// Process XLSX workbooks with special handling for pathological sparse files.
///
/// This function uses calamine's `worksheet_cells_reader()` API to detect sheets with
/// extreme bounding boxes BEFORE allocating memory for the full Range. This prevents
/// OOM when processing files like Excel Solver files that have cells at both A1 and
/// XFD1048575, creating a bounding box of ~17 billion cells.
fn process_xlsx_workbook<RS: Read + Seek>(
    mut workbook: calamine::Xlsx<RS>,
    office_metadata: Option<HashMap<String, String>>,
    warnings: &mut Vec<ProcessingWarning>,
    skipped: &SkippedSheets,
    options: SpreadsheetOptions,
    visibility: Option<&XlsxVisibilityHints>,
    max_content_size: usize,
) -> Result<ExcelWorkbook> {
    let sheet_names = workbook.sheet_names();
    let epoch_1904 = workbook.has_1904_epoch();
    let hidden_sheets = hidden_sheet_names(&workbook);
    let mut sheets = Vec::with_capacity(sheet_names.len());
    let mut extra_metadata: HashMap<String, String> = HashMap::new();
    let mut budget = FinalViewBudget::new(max_content_size);
    let mut reader = XlsxSheetReader {
        workbook: &mut workbook,
        epoch_1904,
        skipped,
        options,
        visibility,
        budget: &mut budget,
    };

    for (index, name) in sheet_names.iter().enumerate() {
        check_sheet_cancelled()?;
        let hidden = (options.final_view || options.skip_hidden_sheets) && hidden_sheets.contains(name);
        if let Some(sheet) = skipped.placeholder(index, name, warnings) {
            if !hidden {
                sheets.push(sheet);
            }
            continue;
        }
        // Final view filters rendered content, not workbook metadata: a hidden sheet
        // is still read so its `formulas_<sheet>` and `hyperlinks_<sheet>` survive.
        let checkpoint = reader.budget.checkpoint();
        let warned = warnings.len();
        let (sheet, formulas) = read_xlsx_sheet(&mut reader, index, name, warnings);
        if hidden {
            // The sheet is discarded, so its rendered text must not reduce the budget
            // available to visible sheets, and its cells are not warned about.
            reader.budget.restore(checkpoint);
            discard_external_formula_warnings(warnings, warned);
        }
        if !hidden && let Some(sheet) = sheet {
            sheets.push(sheet);
        }
        if hidden && options.skip_hidden_sheets {
            continue;
        }
        if let Some(formulas) = formulas {
            extra_metadata.insert(format!("formulas_{name}"), formulas);
        }
        if let Some(hyperlinks) = collect_sheet_hyperlinks(reader.workbook, name) {
            extra_metadata.insert(format!("hyperlinks_{name}"), hyperlinks);
        }
    }

    let mut metadata = extract_metadata(&workbook, &sheet_names, office_metadata);
    metadata.extend(extra_metadata);
    Ok(ExcelWorkbook {
        sheets,
        metadata,
        revisions: None,
    })
}

/// Process a single XLSX sheet safely by pre-checking the bounding box.
///
/// This function streams cells to compute the actual bounding box without allocating
/// a full Range, then only creates the Range if the bounding box is within safe limits.
fn process_xlsx_sheet_safe<RS: Read + Seek>(
    workbook: &mut calamine::Xlsx<RS>,
    sheet_name: &str,
    epoch_1904: bool,
    formulas: SheetFormulas<'_>,
    warnings: &mut Vec<ProcessingWarning>,
    view: XlsxSheetView<'_>,
    budget: &mut FinalViewBudget,
) -> Result<ExcelSheet> {
    if let XlsxSheetView::Final(visibility) = view {
        return final_view::process_xlsx_final_view_sheet(
            workbook, sheet_name, epoch_1904, formulas, warnings, visibility, budget,
        );
    }
    match classify_xlsx_sheet_shape(workbook, sheet_name, formulas.show)? {
        XlsxSheetShape::Empty => return Ok(empty_excel_sheet(sheet_name)),
        XlsxSheetShape::Dense => {}
        XlsxSheetShape::Sparse => {
            let (mut cells, row_min, row_max, col_min, col_max) =
                collect_xlsx_sheet_cells(workbook, sheet_name, formulas.show, warnings)?;
            if epoch_1904 {
                datetime::resolve_xlsx_epoch_zero_in_cells(workbook, sheet_name, &mut cells);
            }
            if cells.is_empty() {
                return Ok(empty_excel_sheet(sheet_name));
            }
            let bounding_box = SparseSheetBoundingBox {
                row_min,
                row_max,
                col_min,
                col_max,
            };
            return Ok(process_sparse_sheet_from_cells(
                sheet_name,
                cells,
                bounding_box,
                warnings,
            ));
        }
    }

    let mut range = workbook
        .worksheet_range(sheet_name)
        .map_err(|e| XbergError::parsing(format!("Failed to parse sheet '{}': {}", sheet_name, e)))?;
    if epoch_1904 {
        datetime::resolve_xlsx_epoch_zero_in_range(workbook, sheet_name, &mut range);
    }

    let range = match formulas.range {
        Some(formulas) => show_unavailable_formulas(range, formulas, sheet_name, warnings),
        None => range,
    };

    Ok(process_sheet(sheet_name, &range, warnings))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum XlsxSheetShape {
    Empty,
    Dense,
    Sparse,
}

/// How one XLSX worksheet should be rendered.
#[derive(Clone, Copy)]
enum XlsxSheetView<'a> {
    Raw,
    Final(Option<&'a SheetVisibilityHints>),
}

/// Whether one streamed XLSX cell produces any rendered content: a non-empty value, or a
/// formula with no saved result that is shown as its formula text.
fn xlsx_cell_has_content(value: &DataRef<'_>, formula: Option<&str>, show_formulas: bool) -> bool {
    match (value, formula) {
        (DataRef::Empty, Some(formula)) => show_formulas && !formula.is_empty(),
        (value, _) => !matches!(value, DataRef::Empty),
    }
}

fn classify_xlsx_sheet_shape<RS: Read + Seek>(
    workbook: &mut calamine::Xlsx<RS>,
    sheet_name: &str,
    show_formulas: bool,
) -> Result<XlsxSheetShape> {
    let mut cell_reader = workbook
        .worksheet_cells_reader(sheet_name)
        .map_err(|e| XbergError::parsing(format!("Failed to read sheet '{}': {}", sheet_name, e)))?;
    let mut bounds: Option<(u32, u32, u32, u32)> = None;
    let mut cell_count = 0usize;

    loop {
        let cell = match cell_reader.next_cell_with_formula() {
            Ok(Some(cell)) => cell,
            Ok(None) => break,
            // The cells not seen may hold content, so the sheet is left to `worksheet_range`, which
            // reads values without formula metadata and reports a sheet it cannot read. ~keep
            Err(_) => return Ok(XlsxSheetShape::Dense),
        };
        if !xlsx_cell_has_content(&cell.value, cell.formula.as_deref(), show_formulas) {
            continue;
        }
        cell_count += 1;
        let (row, col) = cell.pos;
        let (row_min, row_max, col_min, col_max) = bounds.get_or_insert((row, row, col, col));
        *row_min = (*row_min).min(row);
        *row_max = (*row_max).max(row);
        *col_min = (*col_min).min(col);
        *col_max = (*col_max).max(col);

        let row_count = u64::from(*row_max - *row_min + 1);
        let col_count = u64::from(*col_max - *col_min + 1);
        if row_count.saturating_mul(col_count) > MAX_BOUNDING_BOX_CELLS {
            return Ok(XlsxSheetShape::Sparse);
        }
    }

    Ok(match bounds {
        None => XlsxSheetShape::Empty,
        Some((row_min, row_max, col_min, col_max)) => {
            let row_count = u64::from(row_max - row_min + 1);
            let col_count = u64::from(col_max - col_min + 1);
            let span_cells = row_count.saturating_mul(col_count);
            let too_padded =
                cell_count > 0 && span_cells > (cell_count as u64).saturating_mul(MAX_DENSE_POSITIONS_PER_VISIBLE_CELL);
            let extreme_rows =
                row_count > MAX_REASONABLE_DENSE_ROWS as u64 && cell_count < MIN_ACTUAL_CELLS_FOR_EXTREME_SHEET;
            if extreme_rows || too_padded {
                XlsxSheetShape::Sparse
            } else {
                XlsxSheetShape::Dense
            }
        }
    })
}

type XlsxOwnedCells = (Vec<((u32, u32), Data)>, u32, u32, u32, u32);

fn collect_xlsx_sheet_cells<RS: Read + Seek>(
    workbook: &mut calamine::Xlsx<RS>,
    sheet_name: &str,
    show_formulas: bool,
    warnings: &mut Vec<ProcessingWarning>,
) -> Result<XlsxOwnedCells> {
    let mut cell_reader = workbook
        .worksheet_cells_reader(sheet_name)
        .map_err(|e| XbergError::parsing(format!("Failed to read sheet '{}': {}", sheet_name, e)))?;
    let mut cells = Vec::new();
    let mut row_min = u32::MAX;
    let mut row_max = 0;
    let mut col_min = u32::MAX;
    let mut col_max = 0;
    let mut unavailable = 0usize;

    loop {
        let cell = match cell_reader.next_cell_with_formula() {
            Ok(Some(cell)) => cell,
            Ok(None) => break,
            Err(error) => {
                push_warning(
                    warnings,
                    "excel",
                    format!(
                        "Sheet '{sheet_name}' could not be read past its first {} cells ({error}); the remaining \
                         cells are missing",
                        cells.len()
                    ),
                );
                break;
            }
        };
        let (row, col) = cell.pos;
        let value = match (&cell.value, cell.formula.as_deref()) {
            (DataRef::Empty, Some(formula)) if show_formulas && !formula.is_empty() => {
                unavailable += 1;
                unavailable_formula_value(formula)
            }
            (DataRef::Empty, _) => continue,
            (value, _) => owned_xlsx_cell_value(value),
        };
        row_min = row_min.min(row);
        row_max = row_max.max(row);
        col_min = col_min.min(col);
        col_max = col_max.max(col);
        cells.push(((row, col), value));
    }
    warn_unavailable_formulas(warnings, sheet_name, unavailable);

    Ok((cells, row_min, row_max, col_min, col_max))
}

fn owned_xlsx_cell_value(value: &DataRef<'_>) -> Data {
    match value {
        DataRef::Empty => Data::Empty,
        DataRef::String(value) => Data::String(value.clone()),
        DataRef::SharedString(value) => Data::String(value.to_string()),
        DataRef::Float(value) => Data::Float(*value),
        DataRef::Int(value) => Data::Int(*value),
        DataRef::Bool(value) => Data::Bool(*value),
        DataRef::DateTime(value) => Data::DateTime(*value),
        DataRef::DateTimeIso(value) => Data::DateTimeIso(value.clone()),
        DataRef::DurationIso(value) => Data::DurationIso(value.clone()),
        DataRef::Error(value) => Data::Error(value.clone()),
    }
}

fn empty_excel_sheet(sheet_name: &str) -> ExcelSheet {
    ExcelSheet {
        name: sheet_name.to_owned(),
        markdown: format!("## {}\n\n*Empty sheet*", sheet_name),
        row_count: 0,
        col_count: 0,
        cell_count: 0,
        table_cells: None,
    }
}

/// A sparse sheet's cell bounding box: the inclusive min/max row and column indices spanned
/// by its non-empty cells, as streamed by `collect_xlsx_sheet_cells`. Grouped into one type
/// so [`process_sparse_sheet_from_cells`] takes a bounded parameter count — the four values
/// are always read and passed together, never independently. ~keep
#[derive(Clone, Copy)]
struct SparseSheetBoundingBox {
    row_min: u32,
    row_max: u32,
    col_min: u32,
    col_max: u32,
}

/// The deduplicated, sorted non-empty columns/rows of a sparse sheet, plus a lookup map from
/// `(row, col)` to cell value — built once from the sheet's collected cells and shared by the
/// header row, body rows, and empty-sheet check in [`process_sparse_sheet_from_cells`].
struct SparseSheetIndex<'a> {
    cols: Vec<u32>,
    rows: Vec<u32>,
    cell_map: HashMap<(u32, u32), &'a Data>,
}

/// Build a [`SparseSheetIndex`] from a sparse sheet's collected cells, dropping empty cells
/// (they contribute to neither the column/row sets nor the lookup map).
fn index_sparse_sheet_cells(cells: &[((u32, u32), Data)]) -> SparseSheetIndex<'_> {
    let mut col_set = std::collections::BTreeSet::new();
    let mut row_set = std::collections::BTreeSet::new();
    let mut cell_map: HashMap<(u32, u32), &Data> = HashMap::with_capacity(cells.len());

    for ((row, col), data) in cells {
        if !matches!(data, Data::Empty) {
            col_set.insert(*col);
            row_set.insert(*row);
            cell_map.insert((*row, *col), data);
        }
    }

    SparseSheetIndex {
        cols: col_set.into_iter().collect(),
        rows: row_set.into_iter().collect(),
        cell_map,
    }
}

/// Write one markdown pipe-table row for `row` across `display_cols` (looking each cell up in
/// `cell_map`, defaulting to empty when absent), appending it to `markdown`, and return the
/// row's cell strings for `table_cells`. Shared by the header row and every body row.
fn write_sparse_sheet_row(
    markdown: &mut String,
    cell_map: &HashMap<(u32, u32), &Data>,
    row: u32,
    display_cols: &[u32],
) -> Vec<String> {
    let mut row_cells = Vec::with_capacity(display_cols.len());
    markdown.push_str("| ");
    for (i, &col) in display_cols.iter().enumerate() {
        if i > 0 {
            markdown.push_str(" | ");
        }
        let cell_str = cell_map
            .get(&(row, col))
            .map(|d| format_cell_to_string(d))
            .unwrap_or_default();
        escape_markdown_into(markdown, &cell_str);
        row_cells.push(cell_str);
    }
    markdown.push_str(" |\n");
    row_cells
}

/// A sparse sheet's actual non-empty row/column counts alongside how many of each were
/// actually displayed (after the `MAX_OUTPUT_ROWS`/`MAX_OUTPUT_COLS` caps), grouped into one
/// type so [`note_sparse_sheet_truncation`] takes a bounded parameter count.
struct SparseSheetDisplayCounts {
    total_rows: usize,
    total_cols: usize,
    display_rows: usize,
    display_cols: usize,
}

/// Append an in-markdown truncation notice and push a matching `ProcessingWarning`, if and
/// only if `counts` shows fewer rows or columns were displayed than the sheet actually has.
fn note_sparse_sheet_truncation(
    sheet_name: &str,
    counts: SparseSheetDisplayCounts,
    markdown: &mut String,
    warnings: &mut Vec<ProcessingWarning>,
) {
    let SparseSheetDisplayCounts {
        total_rows,
        total_cols,
        display_rows,
        display_cols,
    } = counts;
    if total_rows <= display_rows && total_cols <= display_cols {
        return;
    }

    write!(
        markdown,
        "\n*Truncated: showing {display_rows}x{display_cols} of {total_rows}x{total_cols} cells*\n"
    )
    .expect("write to String cannot fail");

    push_warning(
        warnings,
        "excel",
        format!(
            "Sheet '{sheet_name}' output truncated to {display_rows}x{display_cols} of \
             {total_rows}x{total_cols} non-empty rows/columns (internal sparse-sheet output cap)"
        ),
    );
}

/// Process a sparse sheet directly from collected cells without creating a full Range.
///
/// This is used when the bounding box would exceed MAX_BOUNDING_BOX_CELLS or when the
/// sheet is too sparse for a dense table. Instead of creating a dense Range, we generate
/// a markdown pipe table from the sparse cells.
fn process_sparse_sheet_from_cells(
    sheet_name: &str,
    cells: Vec<((u32, u32), Data)>,
    bounding_box: SparseSheetBoundingBox,
    warnings: &mut Vec<ProcessingWarning>,
) -> ExcelSheet {
    let SparseSheetBoundingBox {
        row_min,
        row_max,
        col_min,
        col_max,
    } = bounding_box;
    let cell_count = cells.len();
    let bb_rows = (row_max - row_min + 1) as usize;
    let bb_cols = (col_max - col_min + 1) as usize;

    let SparseSheetIndex { cols, rows, cell_map } = index_sparse_sheet_cells(&cells);

    if cols.is_empty() || rows.is_empty() {
        let markdown = format!("## {}\n\n*Empty sheet*", sheet_name);
        return ExcelSheet {
            name: sheet_name.to_owned(),
            markdown,
            row_count: bb_rows,
            col_count: bb_cols,
            cell_count,
            table_cells: None,
        };
    }

    let (display_rows, display_cols) = sparse_display_size(rows.len(), cols.len());
    let display_col_ids = &cols[..display_cols];

    let mut markdown = String::with_capacity(500 + cell_count * 20);
    let mut table_cells: Vec<Vec<String>> = Vec::with_capacity(display_rows + 1);

    write!(markdown, "## {}\n\n", sheet_name).expect("write to String cannot fail");

    table_cells.push(write_sparse_sheet_row(
        &mut markdown,
        &cell_map,
        rows[0],
        display_col_ids,
    ));

    markdown.push_str("| ");
    for i in 0..display_cols {
        if i > 0 {
            markdown.push_str(" | ");
        }
        markdown.push_str("---");
    }
    markdown.push_str(" |\n");

    for &row in rows.iter().skip(1).take(display_rows - 1) {
        table_cells.push(write_sparse_sheet_row(&mut markdown, &cell_map, row, display_col_ids));
    }

    // The table keeps only used rows and columns, listed in `rows` and `display_col_ids`.
    warn_external_formulas(warnings, sheet_name, &table_cells, |row, col| {
        (rows[row], display_col_ids[col])
    });

    let display_counts = SparseSheetDisplayCounts {
        total_rows: rows.len(),
        total_cols: cols.len(),
        display_rows,
        display_cols,
    };
    note_sparse_sheet_truncation(sheet_name, display_counts, &mut markdown, warnings);

    ExcelSheet {
        name: sheet_name.to_owned(),
        markdown,
        row_count: bb_rows,
        col_count: bb_cols,
        cell_count,
        table_cells: Some(table_cells),
    }
}

/// Whether a workbook uses the 1904 date system, which calamine exposes per backend rather than on `Reader`.
trait DateSystem {
    fn is_1904(&self) -> bool;

    /// Merged regions for a sheet; backends that do not expose them return none.
    fn merged_regions(&mut self, _sheet_name: &str) -> Vec<calamine::Dimensions> {
        Vec::new()
    }
}

impl<RS: Read + Seek> DateSystem for calamine::Xls<RS> {
    fn is_1904(&self) -> bool {
        self.has_1904_epoch()
    }

    fn merged_regions(&mut self, sheet_name: &str) -> Vec<calamine::Dimensions> {
        self.merge_cells_by_sheet_name(sheet_name).unwrap_or_default()
    }
}

impl<RS: Read + Seek> DateSystem for calamine::Xlsb<RS> {
    fn is_1904(&self) -> bool {
        self.has_1904_epoch()
    }

    fn merged_regions(&mut self, sheet_name: &str) -> Vec<calamine::Dimensions> {
        self.merge_cells_by_sheet_name(sheet_name).unwrap_or_default()
    }
}

impl<RS: Read + Seek> DateSystem for calamine::Ods<RS> {
    fn is_1904(&self) -> bool {
        false
    }
}

fn process_workbook<RS, R>(
    mut workbook: R,
    office_metadata: Option<HashMap<String, String>>,
    warnings: &mut Vec<ProcessingWarning>,
    skipped: &SkippedSheets,
    options: SpreadsheetOptions,
    xls_hints: Option<&XlsWorkbookHints>,
    max_content_size: usize,
) -> Result<ExcelWorkbook>
where
    RS: std::io::Read + std::io::Seek,
    R: Reader<RS> + DateSystem,
    // Forwarded from `process_named_sheets`, which names the cause in its warning.
    R::Error: std::fmt::Display,
{
    let sheet_names = workbook.sheet_names();
    let mut budget = FinalViewBudget::new(max_content_size);
    let (sheets, extra_metadata) = process_named_sheets(
        &mut workbook,
        &sheet_names,
        warnings,
        skipped,
        options,
        xls_hints,
        &mut budget,
    )?;

    let mut metadata = extract_metadata(&workbook, &sheet_names, office_metadata);
    metadata.extend(extra_metadata);

    Ok(ExcelWorkbook {
        sheets,
        metadata,
        revisions: None,
    })
}

/// Read each named sheet's range and formulas from a generic calamine `Reader`
/// (xls/xlsb/ods — the XLSX path has its own bounding-box-aware
/// `process_xlsx_sheet_safe`). Split out from [`process_workbook`] so a sheet
/// name that the backend cannot resolve to a range can be exercised directly
/// in tests without needing a corrupt on-disk fixture (xberg-io/xberg#103):
/// pass a real, open workbook plus a sheet-name list containing a name the
/// backend doesn't recognize, and the failure is real `calamine::Reader`
/// behavior, not test-only scaffolding.
///
/// A worksheet range that fails to read is skipped with a warning naming the
/// sheet instead of silently dropped, mirroring the XLSX-side handling in
/// [`process_xlsx_workbook`].
fn process_named_sheets<RS, R>(
    workbook: &mut R,
    sheet_names: &[String],
    warnings: &mut Vec<ProcessingWarning>,
    skipped: &SkippedSheets,
    options: SpreadsheetOptions,
    xls_hints: Option<&XlsWorkbookHints>,
    budget: &mut FinalViewBudget,
) -> Result<(Vec<ExcelSheet>, HashMap<String, String>)>
where
    RS: std::io::Read + std::io::Seek,
    R: Reader<RS> + DateSystem,
    // The warning names the failure cause, so the reader's error type has to be
    // renderable. Every concrete calamine reader (Xlsx, Xls, Ods) satisfies this.
    R::Error: std::fmt::Display,
{
    let mut sheets = Vec::with_capacity(sheet_names.len());
    let mut extra_metadata: HashMap<String, String> = HashMap::new();
    let epoch_1904 = workbook.is_1904();
    let hidden_sheets: HashSet<String> = workbook
        .sheets_metadata()
        .iter()
        .filter(|sheet| !matches!(sheet.visible, SheetVisible::Visible))
        .map(|sheet| sheet.name.clone())
        .collect();

    for (index, name) in sheet_names.iter().enumerate() {
        check_sheet_cancelled()?;
        let hidden = (options.final_view || options.skip_hidden_sheets) && hidden_sheets.contains(name);
        if let Some(sheet) = skipped.placeholder(index, name, warnings) {
            if !hidden {
                sheets.push(sheet);
            }
            continue;
        }
        let formulas = read_sheet_formulas(workbook, name);
        match workbook.worksheet_range(name) {
            Ok(mut range) => {
                if epoch_1904 {
                    datetime::resolve_unstyled_epoch_zero_in_range(&mut range);
                }
                let range = match &formulas {
                    Ok(formulas) => show_unavailable_formulas(range, formulas, name, warnings),
                    Err(error) => {
                        warn_unreadable_formulas(warnings, name, error);
                        range
                    }
                };
                if !hidden {
                    if options.final_view {
                        let merged = workbook.merged_regions(name);
                        sheets.push(process_final_view_sheet(
                            name, &range, &merged, xls_hints, index, budget, warnings,
                        )?);
                    } else {
                        sheets.push(process_sheet(name, &range, warnings));
                    }
                }
            }
            Err(e) => {
                tracing::warn!("Failed to read worksheet range '{}': {}", name, e);
                push_warning(
                    warnings,
                    "excel",
                    format!("Sheet '{name}' worksheet range could not be read and was skipped ({e})"),
                );
            }
        }

        if !(hidden && options.skip_hidden_sheets)
            && let Some(formulas) = formulas.as_ref().ok().and_then(format_sheet_formulas)
        {
            extra_metadata.insert(format!("formulas_{name}"), formulas);
        }
    }

    Ok((sheets, extra_metadata))
}

fn process_final_view_sheet(
    name: &str,
    range: &Range<Data>,
    merged: &[calamine::Dimensions],
    xls_hints: Option<&XlsWorkbookHints>,
    index: usize,
    budget: &mut FinalViewBudget,
    warnings: &mut Vec<ProcessingWarning>,
) -> Result<ExcelSheet> {
    let default_visibility = SheetVisibilityHints::default();
    let visibility = xls_hints
        .and_then(|hints| hints.sheet(index))
        .map(|hints| &hints.visibility)
        .unwrap_or(&default_visibility);
    let grid = final_view::build_final_view_grid(
        final_view::range_cells(range),
        visibility,
        merged,
        |row, col| {
            xls_hints
                .and_then(|hints| hints.format_code(index, row, col))
                .map(str::to_string)
        },
        budget,
    )?;
    Ok(final_view::process_display_grid(name, grid, warnings))
}

#[inline]
fn process_sheet(name: &str, range: &Range<Data>, warnings: &mut Vec<ProcessingWarning>) -> ExcelSheet {
    let (rows, cols) = range.get_size();
    let cell_count = range.used_cells().count();

    let estimated_capacity = 50 + (cols * 20) + (cell_count * 12);

    if rows == 0 || cols == 0 {
        let markdown = format!("## {}\n\n*Empty sheet*", name);
        ExcelSheet {
            name: name.to_owned(),
            markdown,
            row_count: rows,
            col_count: cols,
            cell_count,
            table_cells: None,
        }
    } else if is_extreme_sparse_range(range) {
        let start = range.start().unwrap_or_default();
        let end = range.end().unwrap_or(start);
        let bounding_box = SparseSheetBoundingBox {
            row_min: start.0,
            row_max: end.0,
            col_min: start.1,
            col_max: end.1,
        };
        process_sparse_sheet_from_cells(name, final_view::range_cells(range), bounding_box, warnings)
    } else {
        let (markdown, table_cells) = generate_markdown_and_cells(name, range, estimated_capacity, warnings);
        // The table starts at the range's first cell, not at A1.
        let start = range.start().unwrap_or_default();
        warn_external_formulas(warnings, name, &table_cells, |row, col| {
            (start.0 + row as u32, start.1 + col as u32)
        });
        ExcelSheet {
            name: name.to_owned(),
            markdown,
            row_count: rows,
            col_count: cols,
            cell_count,
            table_cells: Some(table_cells),
        }
    }
}

/// Whether `range` declares far more rows than its populated cells justify, so it
/// should be rendered through the sparse path instead of a dense table.
fn is_extreme_sparse_range(range: &Range<Data>) -> bool {
    let (declared_rows, _declared_cols) = range.get_size();
    declared_rows > MAX_REASONABLE_DENSE_ROWS && range.used_cells().count() < MIN_ACTUAL_CELLS_FOR_EXTREME_SHEET
}

/// Estimate the markdown-string capacity to pre-allocate for a dense sheet table: an exact
/// estimate from the header/body shape, the range's own general table-size hint
/// (`capacity::estimate_table_markdown_capacity`), and the caller-provided reuse hint —
/// whichever is largest, so growth reallocation stays rare.
fn estimate_dense_sheet_capacity(sheet_name: &str, row_count: usize, header_len: usize, caller_hint: usize) -> usize {
    let table_capacity = capacity::estimate_table_markdown_capacity(row_count, header_len);

    let mut exact_size = 16 + sheet_name.len();
    exact_size += 2 + (header_len * 2);
    exact_size += header_len * 10;
    exact_size += 5 + (header_len * 5);
    exact_size += (row_count - 1) * (5 + header_len * 15);

    exact_size.max(table_capacity).max(caller_hint)
}

/// Generate both markdown and extracted cells in a single pass.
///
/// This function produces both the markdown representation and the structured
/// cell data simultaneously, avoiding the expensive markdown re-parsing that
/// was previously done in `sheets_to_tables()`.
///
/// Returns (markdown, table_cells) where table_cells is a 2D vector of strings.
fn generate_markdown_and_cells(
    sheet_name: &str,
    range: &Range<Data>,
    capacity: usize,
    _warnings: &mut Vec<ProcessingWarning>,
) -> (String, Vec<Vec<String>>) {
    let rows: Vec<_> = range.rows().collect();
    if rows.is_empty() {
        let result_capacity = 50 + sheet_name.len();
        let mut result = String::with_capacity(result_capacity);
        write!(result, "## {}\n\n*No data*", sheet_name).unwrap();
        return (result, Vec::new());
    }

    let header = &rows[0];
    let header_len = header.len();
    let row_count = rows.len();

    let mut markdown = String::with_capacity(estimate_dense_sheet_capacity(
        sheet_name, row_count, header_len, capacity,
    ));
    let mut cells: Vec<Vec<String>> = Vec::with_capacity(row_count);

    write!(markdown, "## {}\n\n", sheet_name).unwrap();

    let mut header_cells = Vec::with_capacity(header_len);
    markdown.push_str("| ");
    for (i, cell) in header.iter().enumerate() {
        if i > 0 {
            markdown.push_str(" | ");
        }
        let cell_str = format_cell_to_string(cell);
        escape_markdown_into(&mut markdown, &cell_str);
        header_cells.push(cell_str);
    }
    markdown.push_str(" |\n");
    cells.push(header_cells);

    markdown.push_str("| ");
    for i in 0..header_len {
        if i > 0 {
            markdown.push_str(" | ");
        }
        markdown.push_str("---");
    }
    markdown.push_str(" |\n");

    for row in rows.iter().skip(1) {
        let mut row_cells = Vec::with_capacity(header_len);
        markdown.push_str("| ");
        for i in 0..header_len {
            if i > 0 {
                markdown.push_str(" | ");
            }
            let cell_str = if let Some(cell) = row.get(i) {
                let cell_str = format_cell_to_string(cell);
                escape_markdown_into(&mut markdown, &cell_str);
                cell_str
            } else {
                String::new()
            };
            row_cells.push(cell_str);
        }
        markdown.push_str(" |\n");
        cells.push(row_cells);
    }

    (markdown, cells)
}

const DURATION_PREFIX: &str = "DURATION: ";

/// Convert a Data cell to its string representation.
///
/// This helper function is shared between markdown generation and cell extraction
/// to ensure byte-identical output.
///
/// Float values that are whole numbers (e.g. 1.0, 42.0) are formatted without the
/// trailing decimal point (e.g. "1", "42") so that numeric ground-truth comparisons
/// produce correct F1 scores; see [`format_excel_float`].
#[inline]
fn format_cell_to_string(data: &Data) -> String {
    match data {
        Data::Empty => String::new(),
        Data::String(s) => s.clone(),
        Data::Float(f) => format_excel_float(*f),
        Data::Int(i) => format!("{}", i),
        Data::Bool(b) => {
            if *b {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        Data::DateTime(dt) => datetime::format_excel_datetime(dt),
        Data::Error(e) => format!("#ERR: {:?}", e),
        Data::DateTimeIso(s) => s.clone(),
        Data::DurationIso(s) => format!("{DURATION_PREFIX}{s}"),
    }
}

/// Format a float with at most the 15 significant digits Excel keeps.
///
/// A formula result is the double the calculation produced, with its binary noise past
/// those digits: `=0.1+0.2` is `0.30000000000000004` and `=100*1.19` is
/// `118.99999999999999`, which Excel shows as `0.3` and `119`. Rounding to 15 significant
/// digits before printing the shortest form drops that noise and keeps every digit a typed
/// value can have. Rust's `{}` already prints a whole number without a trailing decimal point.
/// Near `f64::MAX` the rounded form overflows to infinity, so the value is kept as it is.
fn format_excel_float(value: f64) -> String {
    if !value.is_finite() {
        return format!("{value}");
    }
    let rounded = format!("{value:.14e}")
        .parse::<f64>()
        .ok()
        .filter(|rounded| rounded.is_finite())
        .unwrap_or(value);
    format!("{rounded}")
}

/// Stand-in for a line break inside a spreadsheet cell (Alt+Enter). A raw
/// newline would end the markdown table row, splitting one cell's content
/// across two rows (xberg-io/xberg#163).
const CELL_LINE_BREAK: &str = "<br>";

/// Push `s` into `buffer`, escaping everything that would let a spreadsheet cell
/// break out of its markdown table cell.
///
/// Deliberately *not* routed through the shared `rendering::common` table
/// renderer: this path streams a whole sheet (heading, table, truncation notice)
/// into one buffer rather than rendering a `&[Vec<String>]` grid, and
/// spreadsheet text is literal, so a `\` typed into a cell is doubled to survive
/// markdown unescaping. The shared renderer must not double backslashes because
/// its inputs (DOCX, HTML, PDF) already carry markdown-significant text.
///
/// Escapes `|`, doubles `\`, and turns any line break into [`CELL_LINE_BREAK`].
#[inline]
fn escape_markdown_into(buffer: &mut String, s: &str) {
    if !s.bytes().any(|b| matches!(b, b'|' | b'\\' | b'\n' | b'\r')) {
        buffer.push_str(s);
        return;
    }
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '|' => buffer.push_str("\\|"),
            '\\' => buffer.push_str("\\\\"),
            '\r' => {
                // Consume the LF of a CRLF pair so it yields one break, not two.
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                buffer.push_str(CELL_LINE_BREAK);
            }
            '\n' => buffer.push_str(CELL_LINE_BREAK),
            _ => buffer.push(ch),
        }
    }
}

/// Render a zero-based column index as spreadsheet column letters, e.g.
/// `0 -> "A"`, `25 -> "Z"`, `26 -> "AA"`.
fn column_letters(mut col: u32) -> String {
    let mut letters = Vec::new();
    loop {
        let rem = (col % 26) as u8;
        letters.push(b'A' + rem);
        if col < 26 {
            break;
        }
        col = col / 26 - 1;
    }
    letters.reverse();
    // SAFETY-free: every byte pushed above is in b'A'..=b'Z', which is valid UTF-8. ~keep
    String::from_utf8(letters).unwrap_or_default()
}

/// Render a zero-based `(row, col)` position as an A1-style cell reference.
/// Formula and hyperlink metadata pass sheet coordinates.
fn cell_reference(row: u32, col: u32) -> String {
    format!("{}{}", column_letters(col), row + 1)
}

/// Collect hyperlinks from an XLSX sheet as `"<anchor>=<target>"` entries
/// joined by `"; "`. XLSX-only: hyperlink relationships are not part of the
/// shared calamine `Reader` trait. Returns `None` when the sheet has no
/// hyperlinks or the relationships cannot be read.
fn collect_sheet_hyperlinks<RS: Read + Seek>(workbook: &mut calamine::Xlsx<RS>, sheet_name: &str) -> Option<String> {
    let hyperlinks = workbook.hyperlinks_by_sheet_name(sheet_name).ok()?;
    if hyperlinks.is_empty() {
        return None;
    }

    let entries: Vec<String> = hyperlinks
        .iter()
        .take(MAX_METADATA_ENTRIES_PER_SHEET)
        .map(|link| {
            let target = link.target.as_deref().or(link.location.as_deref()).unwrap_or("");
            let anchor = cell_reference(link.range.start.0, link.range.start.1);
            format!("{anchor}={target}")
        })
        .collect();

    Some(entries.join("; "))
}

fn extract_metadata<RS, R>(
    workbook: &R,
    sheet_names: &[String],
    office_metadata: Option<HashMap<String, String>>,
) -> HashMap<String, String>
where
    RS: std::io::Read + std::io::Seek,
    R: Reader<RS>,
{
    let mut metadata = HashMap::with_capacity(4);

    let sheet_count = sheet_names.len();
    metadata.insert("sheet_count".to_owned(), sheet_count.to_string());

    let sheet_names_str = if sheet_count <= 5 {
        sheet_names.join(", ")
    } else {
        let mut result = String::with_capacity(100);
        for (i, name) in sheet_names.iter().take(5).enumerate() {
            if i > 0 {
                result.push_str(", ");
            }
            result.push_str(name);
        }
        write!(result, ", ... ({} total)", sheet_count).unwrap();
        result
    };
    metadata.insert("sheet_names".to_owned(), sheet_names_str);

    let _workbook_metadata = workbook.metadata();

    let defined_names = workbook.defined_names();
    if !defined_names.is_empty() {
        let joined = defined_names
            .iter()
            .map(|(name, formula)| format!("{name}={formula}"))
            .collect::<Vec<_>>()
            .join("; ");
        metadata.insert("defined_names".to_owned(), joined);
    }

    let hidden_sheets: Vec<&str> = workbook
        .sheets_metadata()
        .iter()
        .filter(|sheet| !matches!(sheet.visible, SheetVisible::Visible))
        .map(|sheet| sheet.name.as_str())
        .collect();
    if !hidden_sheets.is_empty() {
        metadata.insert("hidden_sheets".to_owned(), hidden_sheets.join(", "));
    }

    if let Some(office_meta) = office_metadata {
        for (key, value) in office_meta {
            metadata.insert(key, value);
        }
    }

    metadata
}

/// Convert an Excel workbook to plain text (space-separated cells, one row per line).
///
/// Each sheet is separated by a blank line. Sheet names are included as headers.
/// This produces text suitable for quality scoring against ground truth.
#[cfg_attr(alef, alef(skip))]
pub fn excel_to_text(workbook: &ExcelWorkbook) -> String {
    let mut result = String::new();

    for (i, sheet) in workbook.sheets.iter().enumerate() {
        if i > 0 {
            result.push_str("\n\n");
        }

        if let Some(cells) = &sheet.table_cells {
            for (row_idx, row) in cells.iter().enumerate() {
                if row_idx > 0 {
                    result.push('\n');
                }
                let line: String = row
                    .iter()
                    .map(|cell| cell.trim())
                    .filter(|cell| !cell.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                result.push_str(&line);
            }
        }
    }

    result
}

/// Render all sheets in an [`ExcelWorkbook`] as a single Markdown string.
///
/// Sheets are separated by double newlines; each sheet's pre-rendered markdown
/// is trimmed of trailing whitespace before joining.
#[cfg_attr(alef, alef(skip))]
pub fn excel_to_markdown(workbook: &ExcelWorkbook) -> String {
    let total_capacity: usize = workbook.sheets.iter().map(|sheet| sheet.markdown.len() + 2).sum();

    let mut result = String::with_capacity(total_capacity);

    for (i, sheet) in workbook.sheets.iter().enumerate() {
        if i > 0 {
            result.push_str("\n\n");
        }
        let sheet_content = sheet.markdown.trim_end();
        result.push_str(sheet_content);
    }

    result
}

#[cfg(test)]
mod tests;

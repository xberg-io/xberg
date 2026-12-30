//! Final-view support: render the cells a saved workbook shows to its reader.
//!
//! The raw extraction path keeps every saved cell. This module filters hidden
//! sheets, rows and columns, blanks the cells covered by a merged range, and
//! applies the saved number format. XLSX carries all of that in the package;
//! BIFF (`.xls`) is read here directly because calamine exposes only the sheet
//! list, values and merged ranges for that backend.

use calamine::{Data, Dimensions, Range};
use roxmltree::Document;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::io::{Cursor, Read, Seek};

use crate::error::{Result, XbergError};
use crate::extraction::ooxml::rels::{Relationship, parse_relationships};
use crate::extraction::package::Package;
use crate::security::{SecurityError, SecurityLimits};
use crate::types::{ExcelSheet, ProcessingWarning};

use super::SheetFormulas;
use super::display::display_cell;

/// Build a final-view sheet from the streamed cells of one XLSX worksheet.
pub(super) fn process_xlsx_final_view_sheet<RS: std::io::Read + std::io::Seek>(
    workbook: &mut calamine::Xlsx<RS>,
    sheet_name: &str,
    epoch_1904: bool,
    formulas: SheetFormulas<'_>,
    warnings: &mut Vec<ProcessingWarning>,
    visibility: Option<&SheetVisibilityHints>,
    budget: &mut FinalViewBudget,
) -> Result<ExcelSheet> {
    let (mut cells, _, _, _, _) = super::collect_xlsx_sheet_cells(workbook, sheet_name, formulas.show, warnings)?;
    if epoch_1904 {
        super::datetime::resolve_xlsx_epoch_zero_in_cells(workbook, sheet_name, &mut cells);
    }
    let default_format = workbook.worksheet_cells_reader(sheet_name).ok().and_then(|reader| {
        reader
            .styles()
            .first()
            .and_then(|style| style.number_format.as_ref())
            .map(|format| format.format_code.clone())
    });
    let styles = workbook.worksheet_style(sheet_name).unwrap_or_default();
    let merged = workbook.merge_cells_by_sheet_name(sheet_name).unwrap_or_default();
    let default_visibility = SheetVisibilityHints::default();
    let grid = build_final_view_grid(
        cells,
        visibility.unwrap_or(&default_visibility),
        &merged,
        |row, col| match styles.get((row, col)) {
            // `StyleRange::get` returns `None` outside the nondefault-style bounds; those
            // cells still use the default style (id 0), which can carry a number format.
            Some(style) => style.number_format.as_ref().map(|format| format.format_code.clone()),
            None => default_format.clone(),
        },
        budget,
    )?;
    Ok(process_display_grid(sheet_name, grid, warnings))
}

/// Visibility hints for one worksheet.
#[derive(Debug, Clone)]
pub(crate) struct SheetVisibilityHints {
    hidden_rows: HashSet<u32>,
    hidden_cols: HiddenColumns,
    /// Rows carrying an explicit `ht`; they override `zeroHeight` as the default.
    rows_with_height: HashSet<u32>,
    show_zeros: bool,
    /// `<sheetFormatPr zeroHeight="1">`: rows without an explicit height are zero high.
    zero_height_by_default: bool,
}

impl Default for SheetVisibilityHints {
    fn default() -> Self {
        Self {
            hidden_rows: HashSet::new(),
            hidden_cols: HiddenColumns::default(),
            rows_with_height: HashSet::new(),
            show_zeros: true,
            zero_height_by_default: false,
        }
    }
}

/// Hidden columns as merged 0-based spans.
///
/// A worksheet can repeat a `<col>` element pointing at the same span thousands of
/// times. Inserting per column would make the visibility pass quadratic in the
/// attacker-controlled span width, so spans merge on insert and a repeated range
/// costs one lookup.
#[derive(Debug, Clone, Default)]
struct HiddenColumns {
    spans: BTreeMap<u32, u32>,
    /// Number of span inserts attempted, so a test can assert the parser's work scales
    /// with `<col>` elements rather than with the columns each one covers.
    #[cfg(test)]
    work: usize,
}

impl HiddenColumns {
    #[cfg(test)]
    fn insert(&mut self, column: u32) {
        self.insert_range(column, column);
    }

    fn insert_range(&mut self, start: u32, end: u32) {
        if start > end {
            return;
        }
        #[cfg(test)]
        {
            self.work += 1;
        }
        let mut merged_start = start;
        let mut merged_end = end;
        if let Some((&span_start, &span_end)) = self.spans.range(..start).next_back()
            && span_end.saturating_add(1) >= start
        {
            merged_start = span_start;
            merged_end = merged_end.max(span_end);
            self.spans.remove(&span_start);
        }
        let absorbed: Vec<u32> = self
            .spans
            .range(merged_start..=end.saturating_add(1))
            .map(|(&span_start, _)| span_start)
            .collect();
        for span_start in absorbed {
            if let Some(span_end) = self.spans.remove(&span_start) {
                merged_end = merged_end.max(span_end);
            }
        }
        self.spans.insert(merged_start, merged_end);
    }

    fn contains(&self, column: u32) -> bool {
        self.spans
            .range(..=column)
            .next_back()
            .is_some_and(|(_, &end)| end >= column)
    }

    /// Columns in `first..=last` that no hidden span covers.
    fn visible_count(&self, first: u32, last: u32) -> usize {
        if first > last {
            return 0;
        }
        let span = u64::from(last) - u64::from(first) + 1;
        let mut hidden = 0u64;
        for (&start, &end) in self.spans.range(..=last) {
            if end < first {
                continue;
            }
            let low = start.max(first);
            let high = end.min(last);
            if low <= high {
                hidden = hidden.saturating_add(u64::from(high) - u64::from(low) + 1);
            }
        }
        usize::try_from(span.saturating_sub(hidden)).unwrap_or(usize::MAX)
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.spans.iter().map(|(&start, &end)| (end - start + 1) as usize).sum()
    }
}

impl SheetVisibilityHints {
    fn row_is_hidden(&self, row: u32) -> bool {
        self.hidden_rows.contains(&row) || (self.zero_height_by_default && !self.rows_with_height.contains(&row))
    }

    /// Visible rows in `first..=last`, counted without walking a large sparse span.
    fn visible_row_count(&self, first: u32, last: u32) -> usize {
        if first > last {
            return 0;
        }
        if self.zero_height_by_default {
            let visible = self
                .rows_with_height
                .iter()
                .filter(|row| **row >= first && **row <= last && !self.hidden_rows.contains(*row))
                .count();
            return visible;
        }
        let span = u64::from(last) - u64::from(first) + 1;
        let hidden = self
            .hidden_rows
            .iter()
            .filter(|row| **row >= first && **row <= last)
            .count() as u64;
        usize::try_from(span.saturating_sub(hidden)).unwrap_or(usize::MAX)
    }

    fn visible_col_count(&self, first: u32, last: u32) -> usize {
        self.hidden_cols.visible_count(first, last)
    }
}

/// The last 0-based column Excel supports (column XFD, 16384 in 1-based terms).
const MAX_EXCEL_COLUMN_INDEX: u32 = 16_383;

/// Hints parsed from an XLSX package, keyed by sheet name.
#[derive(Debug, Default)]
pub(crate) struct XlsxVisibilityHints {
    sheets: HashMap<String, SheetVisibilityHints>,
}

impl XlsxVisibilityHints {
    pub(crate) fn get(&self, sheet_name: &str) -> Option<&SheetVisibilityHints> {
        self.sheets.get(sheet_name)
    }
}

/// Formats and visibility read from an XLS (BIFF8) workbook stream.
#[derive(Debug, Default)]
pub(crate) struct XlsWorkbookHints {
    sheets: Vec<XlsSheetHints>,
    formats: Vec<Option<String>>,
}

impl XlsWorkbookHints {
    pub(crate) fn sheet(&self, index: usize) -> Option<&XlsSheetHints> {
        self.sheets.get(index)
    }

    pub(crate) fn format_code(&self, sheet_index: usize, row: u32, col: u32) -> Option<&str> {
        let style = *self.sheets.get(sheet_index)?.cell_formats.get(&(row, col))?;
        self.formats.get(style as usize)?.as_deref()
    }
}

#[derive(Debug, Default)]
pub(crate) struct XlsSheetHints {
    pub(crate) visibility: SheetVisibilityHints,
    cell_formats: HashMap<(u32, u32), u16>,
}

pub(super) fn read_zip_member<R: Read + Seek>(
    archive: &mut zip::ZipArchive<R>,
    name: &str,
    limit: usize,
) -> Option<Vec<u8>> {
    if let Ok(mut member) = archive.by_name(name) {
        let size = member.size();
        return read_limited_member(&mut member, size, limit);
    }
    // Calamine resolves a part path case-insensitively with either path separator
    // (`ZipPathCache`), so the visibility pass must resolve it the same way; an exact
    // lookup would otherwise keep rows and columns calamine hid.
    let index = archive
        .file_names()
        .enumerate()
        .find(|(_, entry)| entry.as_ref().is_ok_and(|entry| part_names_match(entry.as_ref(), name)))
        .map(|(index, _)| index)?;
    let mut member = archive.by_index(index).ok()?;
    let size = member.size();
    read_limited_member(&mut member, size, limit)
}

/// Calamine indexes raw ZIP names after folding ASCII case and separators. Later
/// entries with the same normalized name replace earlier ones in that index.
fn visibility_member_names<R: Read + Seek>(package: &mut Package<R>) -> HashMap<String, String> {
    package
        .archive_mut()
        .file_names_raw()
        .filter_map(|name| std::str::from_utf8(name).ok())
        .map(|name| (name.replace('\\', "/").to_ascii_lowercase(), name.to_owned()))
        .collect()
}

/// Resolve a spreadsheet part as Calamine does, then read it under the package budget.
fn read_visibility_member<R: Read + Seek>(
    package: &mut Package<R>,
    names: &HashMap<String, String>,
    path: &str,
) -> Option<Vec<u8>> {
    let name = names.get(&path.replace('\\', "/").to_ascii_lowercase())?;
    package.read_member(name).ok().flatten()
}

fn read_limited_member<R: Read>(member: &mut R, size: u64, limit: usize) -> Option<Vec<u8>> {
    if size > limit as u64 {
        return None;
    }
    let mut bytes = Vec::with_capacity(size as usize);
    member
        .take((limit as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= limit).then_some(bytes)
}

/// Whether a ZIP entry name is the package part path, ignoring ASCII case and separator style.
pub(super) fn part_names_match(entry: &str, name: &str) -> bool {
    entry.len() == name.len()
        && entry.bytes().zip(name.bytes()).all(|(entry, part)| {
            let entry = if entry == b'\\' {
                b'/'
            } else {
                entry.to_ascii_lowercase()
            };
            let part = if part == b'\\' { b'/' } else { part.to_ascii_lowercase() };
            entry == part
        })
}

/// The workbook part, resolved through the package relationships like calamine does.
///
/// A package may store its workbook at any path (`xl/report.xml`); reading a fixed
/// `xl/workbook.xml` would lose the visibility hints of such a workbook.
pub(super) fn workbook_part_path<R: Read + Seek>(archive: &mut zip::ZipArchive<R>, limit: usize) -> Option<String> {
    let relationships = read_zip_member(archive, "_rels/.rels", limit)?;
    workbook_part_from_relationships(&relationships)
}

fn workbook_part_from_relationships(relationships: &[u8]) -> Option<String> {
    well_formed_relationships(relationships)?
        .into_iter()
        .find(|relationship| relationship.rel_type.ends_with("/officeDocument"))
        .filter(|relationship| !relationship.target.is_empty())
        .map(|relationship| relationship.target.trim_start_matches('/').to_string())
}

/// The relationships of a `.rels` part, or `None` when it is not UTF-8 or not well-formed.
pub(super) fn well_formed_relationships(part: &[u8]) -> Option<Vec<Relationship>> {
    let parsed = parse_relationships(std::str::from_utf8(part).ok()?);
    parsed.error.is_none().then_some(parsed.entries)
}

/// Split a package part path into its directory (with trailing slash) and name.
pub(super) fn split_part_path(path: &str) -> (&str, &str) {
    match path.rfind('/') {
        Some(index) => path.split_at(index + 1),
        None => ("", path),
    }
}

/// Read the row/column visibility and zero-display hints from an XLSX package.
///
/// The caller passes the already-validated archive: `max_archive_size` bounds the
/// uncompressed entries, not the container, so a byte prefix of the input can omit
/// the ZIP end record even when every entry fits.
///
/// A package that cannot be parsed yields no hints; final-view extraction then
/// still hides hidden sheets, blanks merged cells and applies calamine styles, but
/// keeps hidden rows and columns and reports why through an `excel_final_view`
/// processing warning.
pub(crate) fn read_xlsx_visibility<R: Read + Seek>(
    package: &mut Package<R>,
    warnings: &mut Vec<ProcessingWarning>,
) -> XlsxVisibilityHints {
    let names = visibility_member_names(package);
    let Some(workbook_part) = read_visibility_member(package, &names, "_rels/.rels")
        .as_deref()
        .and_then(workbook_part_from_relationships)
    else {
        warn_unreadable_worksheet_visibility(warnings, "the workbook part could not be located".to_owned());
        return XlsxVisibilityHints::default();
    };
    let (workbook_dir, workbook_name) = split_part_path(&workbook_part);
    let relationships_part = format!("{workbook_dir}_rels/{workbook_name}.rels");
    let Some(workbook) = read_visibility_member(package, &names, &workbook_part) else {
        warn_unreadable_worksheet_visibility(warnings, format!("{workbook_part} could not be read"));
        return XlsxVisibilityHints::default();
    };
    let Some(relationships) = read_visibility_member(package, &names, &relationships_part) else {
        warn_unreadable_worksheet_visibility(warnings, format!("{relationships_part} could not be read"));
        return XlsxVisibilityHints::default();
    };
    let Some(paths) = sheet_paths(&workbook, &relationships, workbook_dir) else {
        warn_unreadable_worksheet_visibility(warnings, "the workbook sheet list could not be parsed".to_owned());
        return XlsxVisibilityHints::default();
    };

    let mut sheets = HashMap::with_capacity(paths.len());
    let mut unreadable = 0usize;
    for (name, path) in paths {
        let Some(xml) = read_visibility_member(package, &names, &path) else {
            unreadable += 1;
            continue;
        };
        let Ok(text) = std::str::from_utf8(&xml) else {
            unreadable += 1;
            continue;
        };
        match parse_sheet_visibility(text) {
            Some(hints) => {
                sheets.insert(name, hints);
            }
            None => unreadable += 1,
        }
    }
    if unreadable > 0 {
        warn_unreadable_worksheet_visibility(warnings, format!("{unreadable} worksheet(s) could not be parsed"));
    }
    XlsxVisibilityHints { sheets }
}

fn warn_unreadable_worksheet_visibility(warnings: &mut Vec<ProcessingWarning>, reason: String) {
    crate::core::diagnostics::push_warning(
        warnings,
        "excel_final_view",
        format!(
            "Final-view visibility could not be read from the XLSX package ({reason}); \
             hidden rows and columns are kept"
        ),
    );
}

pub(super) fn sheet_paths(
    workbook: &[u8],
    relationships: &[u8],
    workbook_dir: &str,
) -> Option<HashMap<String, String>> {
    let workbook = std::str::from_utf8(workbook).ok()?;
    let workbook = Document::parse(workbook).ok()?;
    let relationships = well_formed_relationships(relationships)?;

    let targets: HashMap<&str, &str> = relationships
        .iter()
        .filter(|relationship| !relationship.id.is_empty() && !relationship.target.is_empty())
        .map(|relationship| (relationship.id.as_str(), relationship.target.as_str()))
        .collect();

    let mut paths = HashMap::new();
    for sheet in workbook.descendants().filter(|node| node.tag_name().name() == "sheet") {
        let Some(name) = sheet.attribute("name") else {
            continue;
        };
        let relationship_id = sheet
            .attributes()
            .find(|attribute| attribute.name() == "id")
            .map(|attribute| attribute.value());
        let Some(target) = relationship_id.and_then(|id| targets.get(id)) else {
            continue;
        };
        paths.insert(name.to_string(), resolve_part(workbook_dir, target));
    }
    Some(paths)
}

/// A relationship target as a package part path: absolute from the package root, or
/// relative to `base_dir` (`../tables/table1.xml` from `xl/worksheets/`).
pub(super) fn resolve_part(base_dir: &str, target: &str) -> String {
    let (mut segments, target) = match target.strip_prefix('/') {
        Some(target) => (Vec::new(), target),
        None => (
            base_dir.split('/').filter(|segment| !segment.is_empty()).collect(),
            target,
        ),
    };
    for segment in target.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            segment => segments.push(segment),
        }
    }
    segments.join("/")
}

/// Hide columns `first..=last` (1-based XML values), clamped to Excel's column range.
///
/// `min`/`max` are attacker-controlled, so a bogus `max` must not expand past column XFD
/// (16384 in 1-based terms).
fn hide_column_range(hints: &mut SheetVisibilityHints, first: u32, last: u32) {
    let start = first.saturating_sub(1).min(MAX_EXCEL_COLUMN_INDEX);
    let end = last.saturating_sub(1).min(MAX_EXCEL_COLUMN_INDEX);
    hints.hidden_cols.insert_range(start, end);
}

/// Parse one worksheet's visibility hints without building a DOM.
///
/// A worksheet can hold millions of cells, so retaining a node per element would
/// dwarf the `max_table_cells` budget this runs before. Only the elements that
/// carry visibility attributes are inspected; their text is skipped.
fn parse_sheet_visibility(xml: &str) -> Option<SheetVisibilityHints> {
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut hints = SheetVisibilityHints::default();
    // Rows are in document order and `r` is optional; an omitted index is one past
    // the previous row, which is the position calamine assigns it.
    let mut next_row = 1u32;

    loop {
        let event = match reader.read_event() {
            Ok(event) => event,
            Err(_) => return None,
        };
        let element = match event {
            quick_xml::events::Event::Start(element) | quick_xml::events::Event::Empty(element) => element,
            quick_xml::events::Event::Eof => break,
            _ => continue,
        };
        match element.local_name().as_ref() {
            "col" => {
                let Some(first) = element_attribute(&element, "min").and_then(|value| value.parse::<u32>().ok()) else {
                    continue;
                };
                let Some(last) = element_attribute(&element, "max").and_then(|value| value.parse::<u32>().ok()) else {
                    continue;
                };
                // `collapsed` marks an outline summary, not a hidden column.
                let hidden = is_true_attribute(&element, "hidden");
                let width = element_attribute(&element, "width").and_then(|value| value.parse::<f64>().ok());
                if hidden || width == Some(0.0) {
                    hide_column_range(&mut hints, first, last);
                }
            }
            "row" => {
                let row = element_attribute(&element, "r")
                    .and_then(|value| value.parse::<u32>().ok())
                    .filter(|row| *row > 0)
                    .unwrap_or(next_row);
                next_row = row.saturating_add(1);
                let row = row.saturating_sub(1);
                // `collapsed` marks an outline summary, not a hidden row.
                let hidden = is_true_attribute(&element, "hidden");
                let height = element_attribute(&element, "ht").and_then(|value| value.parse::<f64>().ok());
                if height.is_some() {
                    hints.rows_with_height.insert(row);
                }
                if hidden || height == Some(0.0) {
                    hints.hidden_rows.insert(row);
                }
            }
            "sheetView" => {
                if let Some(value) = element_attribute(&element, "showZeros") {
                    hints.show_zeros = !(value.eq_ignore_ascii_case("false") || value == "0");
                }
            }
            "sheetFormatPr" => {
                hints.zero_height_by_default = is_true_attribute(&element, "zeroHeight");
            }
            _ => {}
        }
    }
    Some(hints)
}

pub(super) fn element_attribute(element: &quick_xml::events::BytesStart<'_>, name: &str) -> Option<String> {
    for attribute in element.attributes().with_checks(false) {
        let Ok(attribute) = attribute else {
            return None;
        };
        if attribute.key.local_name().as_ref() == name {
            return attribute
                .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                .ok()
                .map(|value| value.into_owned());
        }
    }
    None
}

fn is_true_attribute(element: &quick_xml::events::BytesStart<'_>, name: &str) -> bool {
    element_attribute(element, name).is_some_and(|value| value.eq_ignore_ascii_case("true") || value == "1")
}

/// Workbook-wide budget for the text a final-view grid retains.
///
/// A number format can expand a cell far past its raw value, so the rendered text
/// is charged against `max_content_size` across the whole workbook rather than once
/// per sheet; many small sheets must not multiply the allowance.
pub(crate) struct FinalViewBudget {
    max_content_size: usize,
    used: usize,
}

impl FinalViewBudget {
    pub(crate) fn new(max_content_size: usize) -> Self {
        Self {
            max_content_size,
            used: 0,
        }
    }

    fn max_content_size(&self) -> usize {
        self.max_content_size
    }

    /// The bytes charged so far, for restoring the budget when a sheet is discarded.
    pub(crate) fn checkpoint(&self) -> usize {
        self.used
    }

    pub(crate) fn restore(&mut self, checkpoint: usize) {
        self.used = checkpoint;
    }

    fn retain(&mut self, text: String) -> Result<String> {
        let size = self.used.saturating_add(text.len());
        if size > self.max_content_size {
            return Err(XbergError::from(SecurityError::ContentTooLarge {
                size,
                max: self.max_content_size,
            }));
        }
        self.used = size;
        Ok(text)
    }
}

/// The displayed cells of one sheet, with the sheet row of each grid row and the sheet
/// column of each grid column.
#[derive(Debug, Default)]
pub(crate) struct FinalViewGrid {
    cells: Vec<Vec<String>>,
    rows: Vec<u32>,
    cols: Vec<u32>,
    row_count: usize,
    col_count: usize,
    /// Used rows/columns when a huge span was compacted to its filled positions.
    sparse_total: Option<(usize, usize)>,
}

/// Build the displayed grid: drop hidden rows/columns, blank covered merge
/// cells, and render each value with its number format.
///
/// Rows and columns between the retained content bounds stay in place even when every cell
/// on them is blank, so a value in column C is not moved next to one in column A.
/// Only the positions the workbook marks hidden are compacted.
///
/// When the bounds of the visible content span more than `MAX_BOUNDING_BOX_CELLS` positions, or the
/// dense positions outnumber the visible non-empty cells by more than
/// [`super::MAX_DENSE_POSITIONS_PER_VISIBLE_CELL`], the grid falls back to the sparse layout
/// the raw path uses: blank rows and columns between visible cells are dropped, and
/// the visible rows and columns are capped like the sparse renderer's output.
///
/// A number format can expand a cell far past its raw value, so each retained cell
/// text is charged against `max_content_size`; a format that would cross the limit
/// falls back to the raw value instead.
pub(crate) fn build_final_view_grid(
    cells: impl IntoIterator<Item = ((u32, u32), Data)>,
    visibility: &SheetVisibilityHints,
    merged: &[Dimensions],
    format_code: impl Fn(u32, u32) -> Option<String>,
    budget: &mut FinalViewBudget,
) -> Result<FinalViewGrid> {
    let max_content_size = budget.max_content_size();
    let cells: Vec<((u32, u32), Data)> = cells.into_iter().collect();
    let mut positions: Vec<(u32, u32)> = cells
        .iter()
        .filter(|((row, col), value)| {
            !visibility.row_is_hidden(*row) && !visibility.hidden_cols.contains(*col) && !matches!(value, Data::Empty)
        })
        .map(|(position, _)| *position)
        .collect();
    if positions.is_empty() {
        return Ok(FinalViewGrid::default());
    }
    positions.sort_unstable();
    positions.dedup();

    // Bounds of the stored cells only filter merges before formatting; the grid bounds
    // below follow the visible content that survives formatting.
    let min_col = positions.iter().map(|(_, col)| *col).min().unwrap_or_default();
    let max_col = positions.iter().map(|(_, col)| *col).max().unwrap_or_default();

    // Decide which stored cells a merge covers before formatting any of them: their
    // text is blank in the grid, so charging it would reject a sheet whose visible
    // text fits. Only stored cells inside a merge are considered; iterating a merged
    // range's full area would let one huge A1:XFD1048576 range pin the extractor.
    let mut covered: HashSet<(u32, u32)> = HashSet::new();
    for region in merged {
        // A merge entirely outside the retained columns cannot cover a stored cell.
        if region.end.1 < min_col || region.start.1 > max_col {
            continue;
        }
        let start = positions.partition_point(|(row, _)| *row < region.start.0);
        let end = positions.partition_point(|(row, _)| *row <= region.end.0);
        for position in &positions[start..end] {
            if *position != region.start && position.1 >= region.start.1 && position.1 <= region.end.1 {
                covered.insert(*position);
            }
        }
    }

    let mut displayed: HashMap<(u32, u32), String> = HashMap::new();
    for ((row, col), value) in cells {
        if visibility.row_is_hidden(row) || visibility.hidden_cols.contains(col) || matches!(value, Data::Empty) {
            continue;
        }
        if covered.contains(&(row, col)) {
            displayed.insert((row, col), String::new());
            continue;
        }
        let code = format_code(row, col);
        let raw = super::format_cell_to_string(&value);
        let rendered = match code.as_deref() {
            Some(code) if code.len() <= max_content_size => display_cell(&value, Some(code), visibility.show_zeros),
            Some(_) => raw.clone(),
            None => display_cell(&value, None, visibility.show_zeros),
        };
        // A single formatting pass is bounded by the limit too: fall back to the raw
        // value rather than retain an expanded string that already crosses it.
        let rendered = if rendered.len() > max_content_size {
            raw
        } else {
            rendered
        };
        // Spaces alone, such as the padding of an empty number, are no content.
        let rendered = if rendered.trim().is_empty() {
            String::new()
        } else {
            budget.retain(rendered)?
        };
        displayed.insert((row, col), rendered);
    }

    let content_positions: Vec<(u32, u32)> = positions
        .iter()
        .copied()
        .filter(|position| displayed.get(position).is_some_and(|text| !text.is_empty()))
        .collect();
    if content_positions.is_empty() {
        return Ok(FinalViewGrid::default());
    }
    let min_row = content_positions.iter().map(|(row, _)| *row).min().unwrap_or_default();
    let max_row = content_positions.iter().map(|(row, _)| *row).max().unwrap_or_default();
    let min_col = content_positions.iter().map(|(_, col)| *col).min().unwrap_or_default();
    let max_col = content_positions.iter().map(|(_, col)| *col).max().unwrap_or_default();

    // A far-apart pair still spans a huge grid even when `max_table_cells` permits it.
    // Mirror the default view's sparse path with the same `MAX_BOUNDING_BOX_CELLS`
    // cutoff, and keep a small amount of visible content from allocating a huge dense
    // grid of blank positions between its cells.
    let span_cells = u64::from(max_row)
        .saturating_sub(u64::from(min_row))
        .saturating_add(1)
        .checked_mul(u64::from(max_col).saturating_sub(u64::from(min_col)).saturating_add(1));
    let visible_positions = content_positions.len() as u64;
    let dense_limit = visible_positions.saturating_mul(super::MAX_DENSE_POSITIONS_PER_VISIBLE_CELL);
    if span_cells.is_none_or(|cells| cells > super::MAX_BOUNDING_BOX_CELLS || cells > dense_limit) {
        return Ok(build_sparse_final_view_grid(
            &content_positions,
            &displayed,
            (min_row, max_row, min_col, max_col),
            visibility,
        ));
    }

    let rows: Vec<u32> = (min_row..=max_row)
        .filter(|row| !visibility.row_is_hidden(*row))
        .collect();
    let cols: Vec<u32> = (min_col..=max_col)
        .filter(|col| !visibility.hidden_cols.contains(*col))
        .collect();
    let cells = rows
        .iter()
        .map(|row| {
            cols.iter()
                .map(|col| displayed.get(&(*row, *col)).cloned().unwrap_or_default())
                .collect()
        })
        .collect();
    Ok(FinalViewGrid {
        cells,
        row_count: rows.len(),
        col_count: cols.len(),
        rows,
        cols,
        sparse_total: None,
    })
}

/// Build a table from the visible content cells only when their bounding box is too
/// large to walk or too sparse for a dense grid.
fn build_sparse_final_view_grid(
    content_positions: &[(u32, u32)],
    displayed: &HashMap<(u32, u32), String>,
    bounds: (u32, u32, u32, u32),
    visibility: &SheetVisibilityHints,
) -> FinalViewGrid {
    let (min_row, max_row, min_col, max_col) = bounds;
    let mut rows: Vec<u32> = content_positions.iter().map(|(row, _)| *row).collect();
    rows.sort_unstable();
    rows.dedup();
    let mut cols: Vec<u32> = content_positions.iter().map(|(_, col)| *col).collect();
    cols.sort_unstable();
    cols.dedup();
    let total_rows = rows.len();
    let total_cols = cols.len();
    let (display_rows, display_cols) = super::sparse_display_size(total_rows, total_cols);
    rows.truncate(display_rows);
    cols.truncate(display_cols);
    let cells = rows
        .iter()
        .map(|row| {
            cols.iter()
                .map(|col| displayed.get(&(*row, *col)).cloned().unwrap_or_default())
                .collect()
        })
        .collect();
    FinalViewGrid {
        cells,
        row_count: visibility.visible_row_count(min_row, max_row),
        col_count: visibility.visible_col_count(min_col, max_col),
        sparse_total: (total_rows > rows.len() || total_cols > cols.len()).then_some((total_rows, total_cols)),
        rows,
        cols,
    }
}

/// Turn the collected cells of a dense calamine range into absolute positions.
pub(crate) fn range_cells(range: &Range<Data>) -> Vec<((u32, u32), Data)> {
    let Some(start) = range.start() else {
        return Vec::new();
    };
    range
        .used_cells()
        .map(|(row, col, value)| ((start.0 + row as u32, start.1 + col as u32), value.clone()))
        .collect()
}

/// Render a final-view grid with the same heading and table shape as the raw path.
pub(crate) fn process_display_grid(
    sheet_name: &str,
    grid: FinalViewGrid,
    warnings: &mut Vec<ProcessingWarning>,
) -> ExcelSheet {
    let FinalViewGrid {
        cells: grid,
        rows,
        cols,
        row_count,
        col_count,
        sparse_total,
    } = grid;
    if grid.is_empty() {
        return super::empty_excel_sheet(sheet_name);
    }
    super::warn_external_formulas(warnings, sheet_name, &grid, |row, col| (rows[row], cols[col]));
    let table_rows = grid.len();
    let table_cols = grid.iter().map(Vec::len).max().unwrap_or(0);
    let cell_count = grid.iter().flatten().filter(|cell| !cell.is_empty()).count();

    let mut markdown = String::with_capacity(
        table_rows
            .saturating_mul(table_cols)
            .saturating_mul(8)
            .saturating_add(64),
    );
    write!(markdown, "## {sheet_name}\n\n").expect("write to String cannot fail");
    write_markdown_row(&mut markdown, &grid[0], table_cols);
    markdown.push('|');
    for _ in 0..table_cols {
        markdown.push_str(" --- |");
    }
    markdown.push('\n');
    for row in &grid[1..] {
        write_markdown_row(&mut markdown, row, table_cols);
    }
    if let Some((total_rows, total_cols)) = sparse_total
        && (total_rows > table_rows || total_cols > table_cols)
    {
        super::note_sparse_sheet_truncation(
            sheet_name,
            super::SparseSheetDisplayCounts {
                total_rows,
                total_cols,
                display_rows: table_rows,
                display_cols: table_cols,
            },
            &mut markdown,
            warnings,
        );
    }

    ExcelSheet {
        name: sheet_name.to_owned(),
        markdown,
        row_count,
        col_count,
        cell_count,
        table_cells: Some(grid),
    }
}

fn write_markdown_row(markdown: &mut String, row: &[String], col_count: usize) {
    markdown.push('|');
    for index in 0..col_count {
        markdown.push(' ');
        if let Some(cell) = row.get(index) {
            super::escape_markdown_into(markdown, cell);
        }
        markdown.push_str(" |");
    }
    markdown.push('\n');
}

/// Read the BIFF8 records this mode needs from an XLS workbook stream.
pub(crate) fn read_xls_hints(data: &[u8], limits: &SecurityLimits) -> Result<XlsWorkbookHints> {
    let mut compound = cfb::OpenOptions::new()
        .open_with(Cursor::new(data))
        .map_err(|error| XbergError::validation(format!("Invalid XLS compound container: {error}")))?;
    let stream_name = if compound.is_stream("/Workbook") {
        "/Workbook"
    } else {
        "/Book"
    };
    if !compound.is_stream(stream_name) {
        return Ok(XlsWorkbookHints::default());
    }
    let mut stream = compound
        .open_stream(stream_name)
        .map_err(|error| XbergError::validation(format!("Cannot open the XLS workbook stream: {error}")))?;
    let limit = limits.max_archive_size as u64;
    let mut bytes = Vec::new();
    stream
        .by_ref()
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(XbergError::from)?;
    if bytes.len() as u64 > limit {
        return Err(XbergError::validation(
            "The XLS workbook stream exceeds the configured archive size".to_owned(),
        ));
    }
    Ok(parse_xls_stream(&bytes))
}

fn parse_xls_stream(stream: &[u8]) -> XlsWorkbookHints {
    let mut parser = XlsRecordParser::default();
    let mut offset = 0usize;
    while offset + 4 <= stream.len() {
        let kind = u16::from_le_bytes([stream[offset], stream[offset + 1]]);
        let length = u16::from_le_bytes([stream[offset + 2], stream[offset + 3]]) as usize;
        let start = offset + 4;
        let Some(end) = start.checked_add(length) else {
            break;
        };
        if end > stream.len() {
            break;
        }
        parser.record(kind, &stream[start..end], offset);
        offset = end;
    }
    parser.finish()
}

#[derive(Default)]
struct XlsRecordParser {
    custom_formats: HashMap<u16, String>,
    xf_num_formats: Vec<u16>,
    sheet_starts: Vec<u32>,
    sheets: Vec<XlsSheetHints>,
    current_sheet: Option<usize>,
    /// Open blocks inside the current sheet that are not part of it, such as an embedded chart.
    nested_substreams: usize,
}

impl XlsRecordParser {
    fn record(&mut self, kind: u16, data: &[u8], offset: usize) {
        match kind {
            0x0809 => self.start_substream(offset),
            0x000A => self.end_substream(),
            0x0085 => self.sheet_starts.push(u32::from_le_bytes(read_u32(data, 0))),
            0x023E => self.window2_record(data),
            0x041E => self.format_record(data),
            0x00E0 => self.xf_record(data),
            0x0208 => self.row_record(data),
            0x007D => self.column_record(data),
            0x0203 | 0x027E | 0x0006 | 0x0205 | 0x0204 | 0x0201 | 0x00FD | 0x00D6 => {
                self.cell_record(data, 0);
            }
            0x00BD => self.multi_rk_record(data, 0),
            0x00BE => self.multi_blank_record(data, 0),
            _ => {}
        }
    }

    /// A BOF that no BOUNDSHEET names (the globals, a skipped sheet, an embedded chart) collects
    /// no hints, and suspends an enclosing sheet until its EOF.
    fn start_substream(&mut self, offset: usize) {
        if let Some(index) = self.sheet_starts.iter().position(|start| *start as usize == offset) {
            self.current_sheet = Some(index);
            self.nested_substreams = 0;
            // Sheets need not appear in tab order; a later tab must never drop the
            // hints already collected for a sheet parsed earlier.
            if self.sheets.len() <= index {
                self.sheets.resize_with(index + 1, XlsSheetHints::default);
            }
        } else if self.current_sheet.is_some() {
            self.nested_substreams = self.nested_substreams.saturating_add(1);
        }
    }

    fn end_substream(&mut self) {
        if self.nested_substreams > 0 {
            self.nested_substreams -= 1;
        } else {
            self.current_sheet = None;
        }
    }

    fn sheet(&mut self) -> Option<&mut XlsSheetHints> {
        let index = self.current_sheet.filter(|_| self.nested_substreams == 0)?;
        self.sheets.get_mut(index)
    }

    fn format_record(&mut self, data: &[u8]) {
        let Some((id, text)) = parse_bi_format(data) else {
            return;
        };
        self.custom_formats.insert(id, text);
    }

    /// WINDOW2 (0x023E): bit 0x0010 is `fDspZeros`, off when the sheet hides zero values.
    fn window2_record(&mut self, data: &[u8]) {
        if data.len() < 2 {
            return;
        }
        let flags = u16::from_le_bytes([data[0], data[1]]);
        if let Some(sheet) = self.sheet() {
            sheet.visibility.show_zeros = flags & 0x0010 != 0;
        }
    }

    fn xf_record(&mut self, data: &[u8]) {
        if data.len() >= 4 {
            self.xf_num_formats.push(u16::from_le_bytes([data[2], data[3]]));
        }
    }

    fn row_record(&mut self, data: &[u8]) {
        if data.len() < 14 {
            return;
        }
        let row = u16::from_le_bytes([data[0], data[1]]) as u32;
        let height = u16::from_le_bytes([data[6], data[7]]);
        let flags = u16::from_le_bytes([data[12], data[13]]);
        if (height == 0 || flags & 0x0020 != 0)
            && let Some(sheet) = self.sheet()
        {
            sheet.visibility.hidden_rows.insert(row);
        }
    }

    fn column_record(&mut self, data: &[u8]) {
        if data.len() < 12 {
            return;
        }
        let first = u16::from_le_bytes([data[0], data[1]]) as u32;
        let last = u16::from_le_bytes([data[2], data[3]]) as u32;
        let width = u16::from_le_bytes([data[4], data[5]]);
        let flags = u16::from_le_bytes([data[8], data[9]]);
        if (width == 0 || flags & 0x0001 != 0)
            && let Some(sheet) = self.sheet()
        {
            sheet.visibility.hidden_cols.insert_range(first, last);
        }
    }

    fn cell_record(&mut self, data: &[u8], offset: usize) {
        if data.len() < offset + 6 {
            return;
        }
        let row = u16::from_le_bytes([data[offset], data[offset + 1]]) as u32;
        let col = u16::from_le_bytes([data[offset + 2], data[offset + 3]]) as u32;
        let style = u16::from_le_bytes([data[offset + 4], data[offset + 5]]);
        if let Some(sheet) = self.sheet() {
            sheet.cell_formats.insert((row, col), style);
        }
    }

    fn multi_rk_record(&mut self, data: &[u8], offset: usize) {
        if data.len() < offset + 6 {
            return;
        }
        let row = u16::from_le_bytes([data[offset], data[offset + 1]]) as u32;
        let first = u16::from_le_bytes([data[offset + 2], data[offset + 3]]) as u32;
        let styles = (data.len().saturating_sub(offset + 6)) / 6;
        let mut entries = Vec::with_capacity(styles);
        for index in 0..styles {
            let start = offset + 4 + index * 6;
            entries.push((first + index as u32, u16::from_le_bytes([data[start], data[start + 1]])));
        }
        self.insert_cell_styles(row, entries);
    }

    fn multi_blank_record(&mut self, data: &[u8], offset: usize) {
        if data.len() < offset + 6 {
            return;
        }
        let row = u16::from_le_bytes([data[offset], data[offset + 1]]) as u32;
        let first = u16::from_le_bytes([data[offset + 2], data[offset + 3]]) as u32;
        let styles = (data.len().saturating_sub(offset + 6)) / 2;
        let mut entries = Vec::with_capacity(styles);
        for index in 0..styles {
            let start = offset + 4 + index * 2;
            entries.push((first + index as u32, u16::from_le_bytes([data[start], data[start + 1]])));
        }
        self.insert_cell_styles(row, entries);
    }

    fn insert_cell_styles(&mut self, row: u32, entries: Vec<(u32, u16)>) {
        if let Some(sheet) = self.sheet() {
            for (col, style) in entries {
                sheet.cell_formats.insert((row, col), style);
            }
        }
    }

    fn finish(self) -> XlsWorkbookHints {
        let formats = self
            .xf_num_formats
            .iter()
            .map(|id| {
                self.custom_formats
                    .get(id)
                    .cloned()
                    .or_else(|| builtin_format_code(*id).map(str::to_string))
            })
            .collect();
        XlsWorkbookHints {
            sheets: self.sheets,
            formats,
        }
    }
}

fn read_u32(data: &[u8], offset: usize) -> [u8; 4] {
    let mut value = [0u8; 4];
    if let Some(bytes) = data.get(offset..offset + 4) {
        value.copy_from_slice(bytes);
    }
    value
}

fn parse_bi_format(data: &[u8]) -> Option<(u16, String)> {
    if data.len() < 5 {
        return None;
    }
    let id = u16::from_le_bytes([data[0], data[1]]);
    let length = u16::from_le_bytes([data[2], data[3]]) as usize;
    let flags = data[4];
    let start: usize = 5;
    if flags & 1 != 0 {
        let end = start.checked_add(length.checked_mul(2)?)?;
        let bytes = data.get(start..end)?;
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        Some((id, String::from_utf16_lossy(&units)))
    } else {
        let end = start.checked_add(length)?;
        let bytes = data.get(start..end)?;
        // A compressed BIFF8 string stores each character as its Unicode low byte,
        // not as UTF-8.
        Some((id, bytes.iter().map(|byte| char::from(*byte)).collect()))
    }
}

fn builtin_format_code(id: u16) -> Option<&'static str> {
    match id {
        0 => Some("General"),
        1 => Some("0"),
        2 => Some("0.00"),
        3 => Some("#,##0"),
        4 => Some("#,##0.00"),
        9 => Some("0%"),
        10 => Some("0.00%"),
        11 => Some("0.00E+00"),
        12 => Some("# ?/?"),
        13 => Some("# ??/??"),
        14 => Some("mm-dd-yy"),
        15 => Some("d-mmm-yy"),
        16 => Some("d-mmm"),
        17 => Some("mmm-yy"),
        18 => Some("h:mm AM/PM"),
        19 => Some("h:mm:ss AM/PM"),
        20 => Some("h:mm"),
        21 => Some("h:mm:ss"),
        22 => Some("m/d/yy h:mm"),
        37 => Some("#,##0 ;(#,##0)"),
        38 => Some("#,##0 ;[Red](#,##0)"),
        39 => Some("#,##0.00;(#,##0.00)"),
        40 => Some("#,##0.00;[Red](#,##0.00)"),
        41 => Some("_(* #,##0_);_(* (#,##0);_(* \"-\"_);_(@_)"),
        42 => Some("_($* #,##0_);_($* (#,##0);_($* \"-\"_);_(@_)"),
        43 => Some("_(* #,##0.00_);_(* (#,##0.00);_(* \"-\"??_);_(@_)"),
        44 => Some("_($* #,##0.00_);_($* (#,##0.00);_($* \"-\"??_);_(@_)"),
        45 => Some("mm:ss"),
        46 => Some("[h]:mm:ss"),
        47 => Some("mmss.0"),
        48 => Some("##0.0E+0"),
        49 => Some("@"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sheet_paths_follow_escaped_targets_and_reject_a_damaged_relationships_part() {
        let workbook = br#"<workbook xmlns:r="urn:r"><sheets><sheet name="S" r:id="rId1"/></sheets></workbook>"#;
        let relationships = br#"<pr:Relationships xmlns:pr="urn:pr"><pr:Relationship Id="rId1" Target="worksheets/a&amp;b.xml"/></pr:Relationships>"#;
        assert_eq!(
            sheet_paths(workbook, relationships, "xl/"),
            Some(HashMap::from([("S".to_string(), "xl/worksheets/a&b.xml".to_string())]))
        );
        let damaged = br#"<Relationships><Relationship Id="rId1" Target="worksheets/sheet1.xml"/>"#;
        assert_eq!(sheet_paths(workbook, damaged, "xl/"), None);
        for rootless in [&b""[..], &b"not xml"[..]] {
            assert_eq!(sheet_paths(workbook, rootless, "xl/"), None);
        }
    }

    #[test]
    fn a_part_is_found_by_any_case_and_separator_and_left_out_over_the_limit() {
        use std::io::Write as _;

        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        writer
            .start_file("XL\\Workbook.xml", zip::write::SimpleFileOptions::default())
            .expect("start member");
        writer.write_all(b"abcd").expect("write member");
        let data = writer.finish().expect("finish archive").into_inner();
        let mut archive = zip::ZipArchive::new(Cursor::new(data)).expect("open archive");

        assert_eq!(
            read_zip_member(&mut archive, "xl/workbook.xml", 4),
            Some(b"abcd".to_vec())
        );
        assert_eq!(read_zip_member(&mut archive, "xl/workbook.xml", 3), None);
    }

    #[test]
    fn should_drop_hidden_rows_and_columns() {
        let mut visibility = SheetVisibilityHints::default();
        visibility.hidden_rows.insert(0);
        visibility.hidden_cols.insert(1);
        let grid = build_final_view_grid(
            vec![
                ((0, 0), Data::String("drop row".to_string())),
                ((1, 0), Data::String("keep".to_string())),
                ((1, 1), Data::String("drop column".to_string())),
                ((1, 2), Data::String("keep too".to_string())),
            ],
            &visibility,
            &[],
            |_, _| None,
            &mut FinalViewBudget::new(SecurityLimits::default().max_content_size),
        )
        .expect("the grid builds");
        assert_eq!(grid.cells, vec![vec!["keep".to_string(), "keep too".to_string()]]);
    }

    #[test]
    fn should_infer_a_row_position_when_the_index_is_omitted() {
        let xml = r#"<worksheet>
            <sheetData><row><c r="A1"/></row><row hidden="1"><c r="A2"/></row></sheetData>
        </worksheet>"#;
        let hints = parse_sheet_visibility(xml).expect("the worksheet parses");
        assert!(!hints.row_is_hidden(0));
        assert!(hints.row_is_hidden(1), "an omitted index continues the row sequence");
    }

    #[test]
    fn should_ignore_a_merge_outside_the_retained_columns() {
        let merged = vec![Dimensions::new((0, 5), (1, 6))];
        let grid = build_final_view_grid(
            vec![
                ((0, 0), Data::String("keep".to_string())),
                ((1, 0), Data::String("also".to_string())),
            ],
            &SheetVisibilityHints::default(),
            &merged,
            |_, _| None,
            &mut FinalViewBudget::new(SecurityLimits::default().max_content_size),
        )
        .expect("the grid builds");
        assert_eq!(grid.cells, vec![vec!["keep".to_string()], vec!["also".to_string()]]);
    }

    #[test]
    fn should_not_hide_collapsed_rows_or_columns_without_hidden() {
        let xml = r#"<worksheet>
            <cols><col min="1" max="1" collapsed="1" width="9"/></cols>
            <sheetData><row r="1" collapsed="1"><c r="A1"><v>1</v></c></row></sheetData>
        </worksheet>"#;
        let hints = parse_sheet_visibility(xml).expect("the worksheet parses");
        assert!(!hints.row_is_hidden(0), "collapsed alone is an outline summary");
        assert!(!hints.hidden_cols.contains(0), "collapsed alone is an outline summary");
    }

    #[test]
    fn should_apply_zero_height_only_to_rows_without_an_explicit_height() {
        let xml = r#"<worksheet>
            <sheetFormatPr zeroHeight="1"/>
            <sheetData><row r="1" ht="15"/></sheetData>
        </worksheet>"#;
        let hints = parse_sheet_visibility(xml).expect("the worksheet parses");
        assert!(!hints.row_is_hidden(0), "an explicit height overrides zeroHeight");
        assert!(hints.row_is_hidden(1), "a row with no height is zero high");
    }

    #[test]
    fn should_clamp_a_bogus_column_range_to_excel_columns() {
        let xml = r#"<worksheet><cols><col min="1" max="4000000000" hidden="1"/></cols></worksheet>"#;
        let hints = parse_sheet_visibility(xml).expect("the worksheet parses");
        assert_eq!(hints.hidden_cols.len(), 16_384);
        assert!(hints.hidden_cols.contains(16_383));
        assert!(!hints.hidden_cols.contains(16_384));
    }

    #[test]
    fn should_not_charge_text_covered_by_a_merge() {
        let merged = vec![Dimensions::new((0, 0), (0, 1))];
        let mut budget = FinalViewBudget::new(6);
        let grid = build_final_view_grid(
            vec![
                ((0, 0), Data::String("anchor".to_string())),
                ((0, 1), Data::String("xyz".to_string())),
            ],
            &SheetVisibilityHints::default(),
            &merged,
            |_, _| None,
            &mut budget,
        )
        .expect("the covered text must not be charged");
        assert_eq!(grid.cells, vec![vec!["anchor".to_string()]]);
    }

    #[test]
    fn should_restore_a_discarded_sheets_text_charge() {
        let mut budget = FinalViewBudget::new(6);
        let checkpoint = budget.checkpoint();
        budget.retain("hidden".to_string()).expect("the hidden text fits");
        budget.restore(checkpoint);
        assert!(
            budget.retain("shown".to_string()).is_ok(),
            "a discarded sheet must not consume the next sheet's allowance"
        );
    }

    #[test]
    fn should_clear_only_stored_cells_inside_a_huge_merge() {
        let merged = vec![Dimensions::new((5, 5), (1_048_575, 16_383))];
        let grid = build_final_view_grid(
            vec![
                ((0, 0), Data::String("label".to_string())),
                ((5, 5), Data::String("covered".to_string())),
                ((6, 0), Data::String("after".to_string())),
            ],
            &SheetVisibilityHints::default(),
            &merged,
            |_, _| None,
            &mut FinalViewBudget::new(SecurityLimits::default().max_content_size),
        )
        .expect("the grid builds");
        assert_eq!(
            grid.cells,
            vec![
                vec![
                    "label".to_string(),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new()
                ],
                vec![String::new(); 6],
                vec![String::new(); 6],
                vec![String::new(); 6],
                vec![String::new(); 6],
                vec![
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    "covered".to_string()
                ],
                vec![
                    "after".to_string(),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new()
                ],
            ]
        );
    }

    #[test]
    fn should_read_visibility_from_a_large_worksheet_body() {
        let mut xml = String::with_capacity(3_000_000);
        xml.push_str(r#"<worksheet><dimension ref="A1:XFD1048576"/><sheetData><row r="1">"#);
        for _ in 0..100_000u32 {
            xml.push_str("<c r=\"A1\"/>");
        }
        xml.push_str("</row><row r=\"2\" hidden=\"1\"><c r=\"A2\"/></row></sheetData></worksheet>");

        let hints = parse_sheet_visibility(&xml).expect("the worksheet parses");
        assert!(
            hints.row_is_hidden(1),
            "visibility data after a large body must still be read"
        );
        assert!(!hints.row_is_hidden(0));
    }

    #[test]
    fn should_warn_when_xlsx_visibility_cannot_be_read() {
        let bytes = zip_with(&[("xl/workbook.xml", "<workbook/>")]);
        let archive = zip::ZipArchive::new(Cursor::new(bytes.as_slice())).expect("a readable archive");
        let mut package = Package::validated(archive, &SecurityLimits::default());
        let mut warnings = Vec::new();
        let hints = read_xlsx_visibility(&mut package, &mut warnings);
        assert!(hints.sheets.is_empty());
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].source, "excel_final_view");
        assert!(warnings[0].message.contains("hidden rows and columns are kept"));
    }

    fn zip_with(entries: &[(&str, &str)]) -> Vec<u8> {
        use std::io::Write;
        let mut buffer = Vec::new();
        {
            let mut zip = zip::ZipWriter::new(Cursor::new(&mut buffer));
            let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            for (name, contents) in entries {
                zip.start_file(*name, options).expect("start a synthetic member");
                zip.write_all(contents.as_bytes()).expect("write a synthetic member");
            }
            zip.finish().expect("finish the synthetic archive");
        }
        buffer
    }

    #[test]
    fn should_resolve_the_workbook_part_through_the_package_relationship() {
        let bytes = zip_with(&[
            (
                "_rels/.rels",
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
                    <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/report.xml"/>
                </Relationships>"#,
            ),
            (
                "xl/report.xml",
                r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
                    xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
                    <sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets>
                </workbook>"#,
            ),
            (
                "xl/_rels/report.xml.rels",
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
                    <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/SHEET1.xml"/>
                </Relationships>"#,
            ),
            (
                "xl/worksheets/sheet1.xml",
                r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
                    <sheetData><row r="1" hidden="1"><c r="A1"><v>1</v></c></row></sheetData>
                </worksheet>"#,
            ),
        ]);
        let archive = zip::ZipArchive::new(Cursor::new(bytes.as_slice())).expect("a readable archive");
        let mut package = Package::validated(archive, &SecurityLimits::default());
        let mut warnings = Vec::new();
        let hints = read_xlsx_visibility(&mut package, &mut warnings);

        let sheet = hints
            .get("Sheet1")
            .expect("the workbook part resolves through the package relationship");
        assert!(sheet.row_is_hidden(0));
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn visibility_members_follow_the_content_limit_and_calamine_paths() {
        let sheet = format!(
            r#"<worksheet><sheetData><row r="1" hidden="1"/></sheetData><!--{}--></worksheet>"#,
            "x".repeat(512)
        );
        let bytes = zip_with(&[
            (
                "_rels/.rels",
                r#"<Relationships><Relationship Id="rId1" Type="urn:/officeDocument" Target="xl/workbook.xml"/></Relationships>"#,
            ),
            (
                "xl/workbook.xml",
                r#"<workbook><sheets><sheet name="Sheet1" id="rId1"/></sheets></workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                r#"<Relationships><Relationship Id="rId1" Type="urn:/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#,
            ),
            ("XL\\WORKSHEETS\\SHEET1.XML", &sheet),
        ]);

        for (limit, readable) in [(256, false), (2048, true)] {
            let limits = SecurityLimits {
                max_content_size: limit,
                ..SecurityLimits::default()
            };
            let mut package = Package::open(Cursor::new(bytes.as_slice()), &limits).expect("valid package");
            let mut warnings = Vec::new();
            let hints = read_xlsx_visibility(&mut package, &mut warnings);
            assert_eq!(
                hints.get("Sheet1").is_some_and(|sheet| sheet.row_is_hidden(0)),
                readable
            );
            assert_eq!(warnings.is_empty(), readable);
            if !readable {
                assert_eq!(warnings[0].source, "excel_final_view");
                assert!(warnings[0].message.contains("worksheet(s) could not be parsed"));
            }
        }
    }

    #[test]
    fn visibility_uses_the_last_normalized_zip_name_like_calamine() {
        let visible = r#"<worksheet><sheetData><row r="1"/></sheetData></worksheet>"#;
        let hidden = r#"<worksheet><sheetData><row r="1" hidden="1"/></sheetData></worksheet>"#;
        for (first, last, expected_hidden) in [(visible, hidden, true), (hidden, visible, false)] {
            let bytes = zip_with(&[
                (
                    "_rels/.rels",
                    r#"<Relationships><Relationship Id="rId1" Type="urn:/officeDocument" Target="xl/workbook.xml"/></Relationships>"#,
                ),
                (
                    "xl/workbook.xml",
                    r#"<workbook><sheets><sheet name="Sheet1" id="rId1"/></sheets></workbook>"#,
                ),
                (
                    "xl/_rels/workbook.xml.rels",
                    r#"<Relationships><Relationship Id="rId1" Type="urn:/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#,
                ),
                ("xl/worksheets/sheet1.xml", first),
                ("XL\\WORKSHEETS\\SHEET1.XML", last),
            ]);
            let mut package =
                Package::open(Cursor::new(bytes.as_slice()), &SecurityLimits::default()).expect("valid package");
            let mut warnings = Vec::new();
            let hints = read_xlsx_visibility(&mut package, &mut warnings);
            assert_eq!(
                hints.get("Sheet1").expect("sheet hints").row_is_hidden(0),
                expected_hidden
            );
            assert!(warnings.is_empty());
        }
    }

    #[test]
    fn should_merge_repeated_hidden_column_ranges_without_per_column_work() {
        let mut xml = String::from("<worksheet><cols>");
        for _ in 0..30_000 {
            xml.push_str(r#"<col min="1" max="16384" hidden="1"/>"#);
        }
        xml.push_str("</cols></worksheet>");

        let hints = parse_sheet_visibility(&xml).expect("the worksheet parses");
        assert_eq!(hints.hidden_cols.len(), 16_384);
        assert!(hints.hidden_cols.contains(0));
        assert!(hints.hidden_cols.contains(16_383));
        assert!(
            hints.hidden_cols.work <= 30_000,
            "repeated hidden ranges must insert one merged span per range, not every covered column: {} span inserts",
            hints.hidden_cols.work
        );
    }

    #[test]
    fn should_blank_cells_covered_by_a_merge() {
        let merged = vec![Dimensions::new((1, 0), (1, 1))];
        let grid = build_final_view_grid(
            vec![
                ((1, 0), Data::String("label".to_string())),
                ((1, 1), Data::String("covered".to_string())),
                ((1, 2), Data::String("after".to_string())),
            ],
            &SheetVisibilityHints::default(),
            &merged,
            |_, _| None,
            &mut FinalViewBudget::new(SecurityLimits::default().max_content_size),
        )
        .expect("the grid builds");
        assert_eq!(
            grid.cells,
            vec![vec!["label".to_string(), String::new(), "after".to_string()]]
        );
    }

    #[test]
    fn should_keep_a_cell_that_shows_only_the_point() {
        let grid = build_final_view_grid(
            vec![((0, 0), Data::Float(-0.001))],
            &SheetVisibilityHints::default(),
            &[],
            |_, _| Some("#.##".to_string()),
            &mut FinalViewBudget::new(SecurityLimits::default().max_content_size),
        )
        .expect("the grid builds");
        assert_eq!(grid.cells, vec![vec![".".to_string()]]);
    }

    #[test]
    fn should_not_count_a_cell_that_shows_only_spaces() {
        let grid = build_final_view_grid(
            vec![((0, 0), Data::Float(0.25)), ((1, 1), Data::String("label".to_string()))],
            &SheetVisibilityHints::default(),
            &[],
            |row, _| (row == 0).then(|| "#_)#".to_string()),
            &mut FinalViewBudget::new(SecurityLimits::default().max_content_size),
        )
        .expect("the grid builds");
        assert_eq!(grid.cells, vec![vec!["label".to_string()]]);
    }

    #[test]
    fn should_keep_a_visible_blank_column_between_stored_cells() {
        let grid = build_final_view_grid(
            vec![
                ((0, 0), Data::String("a".to_string())),
                ((0, 2), Data::String("c".to_string())),
            ],
            &SheetVisibilityHints::default(),
            &[],
            |_, _| None,
            &mut FinalViewBudget::new(SecurityLimits::default().max_content_size),
        )
        .expect("the grid builds");
        assert_eq!(grid.cells, vec![vec!["a".to_string(), String::new(), "c".to_string()]]);
    }

    #[test]
    fn should_compute_sparse_bounds_from_rendered_content_not_blank_cells() {
        let visibility = SheetVisibilityHints {
            show_zeros: false,
            ..Default::default()
        };
        let merged = vec![Dimensions::new((1000, 0), (1000, 1))];
        let grid = build_final_view_grid(
            vec![
                ((0, 0), Data::String("a".to_string())),
                ((2, 2), Data::String("c".to_string())),
                ((999, 0), Data::Float(0.0)),
                ((999, 1), Data::String("hidden".to_string())),
                ((1000, 1), Data::String("covered".to_string())),
            ],
            &visibility,
            &merged,
            |row, col| ((row, col) == (999, 1)).then(|| ";;;".to_string()),
            &mut FinalViewBudget::new(SecurityLimits::default().max_content_size),
        )
        .expect("the grid builds");
        assert_eq!(
            grid.cells,
            vec![
                vec!["a".to_string(), String::new(), String::new()],
                vec![String::new(), String::new(), String::new()],
                vec![String::new(), String::new(), "c".to_string()],
            ]
        );
        assert_eq!(grid.rows, vec![0, 1, 2]);
        assert_eq!(grid.cols, vec![0, 1, 2]);
        assert_eq!(grid.row_count, 3);
        assert_eq!(grid.col_count, 3);
        assert_eq!(grid.sparse_total, None);
    }

    #[test]
    fn should_compact_only_the_hidden_blank_column_between_stored_cells() {
        let mut visibility = SheetVisibilityHints::default();
        visibility.hidden_cols.insert(1);
        let grid = build_final_view_grid(
            vec![
                ((0, 0), Data::String("a".to_string())),
                ((0, 2), Data::String("c".to_string())),
            ],
            &visibility,
            &[],
            |_, _| None,
            &mut FinalViewBudget::new(SecurityLimits::default().max_content_size),
        )
        .expect("the grid builds");
        assert_eq!(grid.cells, vec![vec!["a".to_string(), "c".to_string()]]);
    }

    #[test]
    fn should_render_far_apart_cells_sparsely_without_a_dense_grid() {
        let grid = build_final_view_grid(
            vec![
                ((0, 0), Data::String("a".to_string())),
                ((1_048_575, 99), Data::String("b".to_string())),
            ],
            &SheetVisibilityHints::default(),
            &[],
            |_, _| None,
            &mut FinalViewBudget::new(SecurityLimits::default().max_content_size),
        )
        .expect("the grid builds");
        assert_eq!(
            grid.cells,
            vec![
                vec!["a".to_string(), String::new()],
                vec![String::new(), "b".to_string()]
            ]
        );
        assert_eq!(grid.rows, vec![0, 1_048_575]);
        assert_eq!(grid.cols, vec![0, 99]);
        assert_eq!(grid.row_count, 1_048_576);
        assert_eq!(grid.col_count, 100);
        let sheet = process_display_grid("S1", grid, &mut Vec::new());
        assert_eq!(sheet.markdown, "## S1\n\n| a |  |\n| --- | --- |\n|  | b |\n");
    }

    #[test]
    fn should_count_visible_rows_and_columns_across_a_large_span() {
        let mut visibility = SheetVisibilityHints::default();
        visibility.hidden_rows.insert(1);
        visibility.hidden_rows.insert(1_048_575);
        visibility.hidden_cols.insert_range(1, 99);
        assert_eq!(visibility.visible_row_count(0, 1_048_575), 1_048_574);
        assert_eq!(visibility.visible_col_count(0, 100), 2);
        visibility.zero_height_by_default = true;
        visibility.rows_with_height.insert(0);
        visibility.rows_with_height.insert(8);
        assert_eq!(visibility.visible_row_count(0, 1_048_575), 2);
    }

    #[test]
    fn should_apply_formats_visibility_and_merges_in_the_sparse_final_view() {
        let mut visibility = SheetVisibilityHints::default();
        visibility.hidden_rows.insert(1);
        visibility.hidden_cols.insert_range(2, 2);
        let merged = vec![Dimensions::new((0, 0), (0, 1))];
        let grid = build_final_view_grid(
            vec![
                ((0, 0), Data::String("a".to_string())),
                ((0, 1), Data::String("covered".to_string())),
                ((0, 2), Data::String("hidden column".to_string())),
                ((1, 0), Data::String("hidden row".to_string())),
                ((1_048_575, 99), Data::Float(12.5)),
            ],
            &visibility,
            &merged,
            |row, col| ((row, col) == (1_048_575, 99)).then(|| "0.00".to_string()),
            &mut FinalViewBudget::new(SecurityLimits::default().max_content_size),
        )
        .expect("the grid builds");
        assert_eq!(
            grid.cells,
            vec![
                vec!["a".to_string(), String::new()],
                vec![String::new(), "12.50".to_string()],
            ]
        );
        assert_eq!(grid.rows, vec![0, 1_048_575]);
        assert_eq!(grid.cols, vec![0, 99]);
        assert_eq!(grid.row_count, 1_048_575);
        assert_eq!(grid.col_count, 99);
    }

    #[test]
    fn should_warn_external_formula_at_its_sparse_final_view_position() {
        let grid = build_final_view_grid(
            vec![
                ((0, 0), Data::String("a".to_string())),
                ((1_048_575, 99), Data::String("=DDE(\"cmd\")".to_string())),
            ],
            &SheetVisibilityHints::default(),
            &[],
            |_, _| None,
            &mut FinalViewBudget::new(SecurityLimits::default().max_content_size),
        )
        .expect("the grid builds");
        let mut warnings = Vec::new();
        let sheet = process_display_grid("Sheet1", grid, &mut warnings);
        assert_eq!(
            sheet.table_cells,
            Some(vec![
                vec!["a".to_string(), String::new()],
                vec![String::new(), "=DDE(\"cmd\")".to_string()],
            ])
        );
        let warning = warnings
            .iter()
            .find(|warning| warning.source == "excel_dde_scan")
            .expect("the formula warning is recorded");
        assert!(warning.message.contains("Sheet1!R1048576C100"), "{warning:?}");
        assert!(warning.message.contains("DDE"), "{warning:?}");
    }

    #[test]
    fn should_note_sparse_final_view_truncation_past_the_output_cap() {
        let mut cells: Vec<_> = (0..20_000u32)
            .map(|row| ((row, 0), Data::String(format!("r{row}"))))
            .collect();
        cells.extend((1..=48u32).map(|col| ((0, col), Data::String(format!("h{col}")))));
        cells.push(((1_048_575, 99), Data::String("far".to_string())));
        let grid = build_final_view_grid(
            cells,
            &SheetVisibilityHints::default(),
            &[],
            |_, _| None,
            &mut FinalViewBudget::new(SecurityLimits::default().max_content_size),
        )
        .expect("the grid builds");
        let mut warnings = Vec::new();
        let sheet = process_display_grid("Sheet1", grid, &mut warnings);
        assert_eq!(sheet.table_cells.as_ref().map(Vec::len), Some(1000));
        assert!(
            sheet
                .markdown
                .contains("*Truncated: showing 1000x50 of 20001x50 cells*"),
            "{}",
            sheet.markdown
        );
        let warning = warnings
            .iter()
            .find(|warning| warning.source == "excel")
            .expect("the truncation warning is recorded");
        assert!(warning.message.contains("Sheet1"), "{warning:?}");
        assert!(warning.message.contains("1000x50 of 20001x50"), "{warning:?}");

        let mut columns: Vec<_> = (0..=1000u32)
            .map(|col| ((0, col), Data::String(format!("c{col}"))))
            .collect();
        columns.extend((1..999u32).map(|row| ((row, 0), Data::String(format!("r{row}")))));
        columns.push(((999, 5000), Data::String("far".to_string())));
        let grid = build_final_view_grid(
            columns,
            &SheetVisibilityHints::default(),
            &[],
            |_, _| None,
            &mut FinalViewBudget::new(SecurityLimits::default().max_content_size),
        )
        .expect("the grid builds");
        let mut warnings = Vec::new();
        let sheet = process_display_grid("Sheet1", grid, &mut warnings);
        assert_eq!(
            sheet.table_cells.as_ref().and_then(|rows| rows.first()).map(Vec::len),
            Some(50)
        );
        assert!(
            sheet
                .markdown
                .contains("*Truncated: showing 1000x50 of 1000x1002 cells*"),
            "{}",
            sheet.markdown
        );
        assert!(
            warnings
                .iter()
                .any(|warning| warning.source == "excel" && warning.message.contains("1000x50 of 1000x1002")),
            "{warnings:?}"
        );
    }

    #[test]
    fn should_fall_back_to_the_raw_value_when_a_format_expands_past_the_limit() {
        let format = format!("0\"{}\"", "x".repeat(100));
        let grid = build_final_view_grid(
            vec![((0, 0), Data::Int(5))],
            &SheetVisibilityHints::default(),
            &[],
            |_, _| Some(format.clone()),
            &mut FinalViewBudget::new(10),
        )
        .expect("the fallback fits");
        assert_eq!(grid.cells, vec![vec!["5".to_string()]]);
    }

    #[test]
    fn should_reject_formatted_text_past_the_content_limit() {
        let result = build_final_view_grid(
            vec![((0, 0), Data::String("too long".to_string()))],
            &SheetVisibilityHints::default(),
            &[],
            |_, _| None,
            &mut FinalViewBudget::new(2),
        );
        assert!(
            result.is_err(),
            "retained cell text must be charged against the content limit"
        );
    }

    fn parser_for_sheet() -> XlsRecordParser {
        XlsRecordParser {
            current_sheet: Some(0),
            sheets: vec![XlsSheetHints::default()],
            ..Default::default()
        }
    }

    #[test]
    fn should_read_two_byte_styles_from_a_mulblank_record() {
        let mut parser = parser_for_sheet();
        // row 3, colFirst 1, XFs 5/6/7, colLast 3
        let body = [3, 0, 1, 0, 5, 0, 6, 0, 7, 0, 3, 0];
        parser.record(0x00BE, &body, 0);

        let styles = &parser.sheets[0].cell_formats;
        assert_eq!(styles.get(&(3, 1)), Some(&5));
        assert_eq!(styles.get(&(3, 2)), Some(&6));
        assert_eq!(styles.get(&(3, 3)), Some(&7));
    }

    #[test]
    fn should_read_six_byte_entries_from_a_mulrk_record() {
        let mut parser = parser_for_sheet();
        // row 3, colFirst 1, three XF+RK entries, colLast 3
        let body = [3, 0, 1, 0, 5, 0, 0, 0, 0, 0, 6, 0, 0, 0, 0, 0, 7, 0, 0, 0, 0, 0, 3, 0];
        parser.record(0x00BD, &body, 0);

        let styles = &parser.sheets[0].cell_formats;
        assert_eq!(styles.get(&(3, 1)), Some(&5));
        assert_eq!(styles.get(&(3, 2)), Some(&6));
        assert_eq!(styles.get(&(3, 3)), Some(&7));
    }

    #[test]
    fn should_reject_a_labelsst_record_without_row_column_and_style_fields() {
        let mut parser = parser_for_sheet();
        // A valid LABELSST carries row, column and XF fields; the length guard rejects shorter ones.
        parser.record(0x00FD, &[2, 0, b'o', b'k'], 0);
        assert!(parser.sheets[0].cell_formats.is_empty());
    }

    #[test]
    fn should_hide_labelsst_text_when_its_xf_selects_an_empty_text_section() {
        let mut parser = parser_for_sheet();
        // XF 0 is General; XF 1 selects custom format 164, the hide-all format.
        parser.record(0x00E0, &[0, 0, 0, 0], 0);
        parser.record(0x00E0, &[0, 0, 164, 0], 0);
        parser.record(0x041E, &[164, 0, 3, 0, 0, b';', b';', b';'], 0);
        // LABELSST: row 0, column 0, XF 1, shared-string index 0.
        parser.record(0x00FD, &[0, 0, 0, 0, 1, 0, 0, 0, 0, 0], 0);
        assert_eq!(parser.sheets[0].cell_formats.get(&(0, 0)), Some(&1));

        let hints = parser.finish();
        assert_eq!(hints.format_code(0, 0, 0), Some(";;;"));
        assert_eq!(
            display_cell(&Data::String("secret".to_string()), hints.format_code(0, 0, 0), true),
            "",
            "a LABELSST whose XF hides text must not reach the final view"
        );
    }

    #[test]
    fn should_read_the_saved_zero_display_from_window2() {
        let mut hidden = parser_for_sheet();
        // WINDOW2 grbit with fDspZeros (0x0010) clear.
        hidden.record(0x023E, &[0x00, 0x00], 0);
        assert!(!hidden.sheets[0].visibility.show_zeros);

        let mut shown = parser_for_sheet();
        shown.record(0x023E, &[0x10, 0x00], 0);
        assert!(shown.sheets[0].visibility.show_zeros);
    }

    #[test]
    fn should_keep_the_zero_display_default_without_a_window2_record() {
        assert!(parser_for_sheet().sheets[0].visibility.show_zeros);
    }

    #[test]
    fn should_hide_rstring_text_when_its_xf_selects_an_empty_text_section() {
        let mut parser = parser_for_sheet();
        parser.record(0x00E0, &[0, 0, 0, 0], 0);
        parser.record(0x00E0, &[0, 0, 164, 0], 0);
        parser.record(0x041E, &[164, 0, 3, 0, 0, b';', b';', b';'], 0);
        // RSTRING: row 0, column 0, XF 1, then the string.
        parser.record(0x00D6, &[0, 0, 0, 0, 1, 0, 4, 0, 0, b't', b'e', b'x', b't'], 0);
        assert_eq!(parser.sheets[0].cell_formats.get(&(0, 0)), Some(&1));

        let hints = parser.finish();
        assert_eq!(
            display_cell(&Data::String("secret".to_string()), hints.format_code(0, 0, 0), true),
            "",
            "an RSTRING whose XF hides text must not reach the final view"
        );
    }

    #[test]
    fn should_keep_hints_of_a_sheet_parsed_before_an_earlier_tab() {
        let mut parser = XlsRecordParser {
            sheet_starts: vec![100, 50],
            ..Default::default()
        };
        // Tab 1 starts before tab 0 in the stream; starting tab 0 must not shrink the table.
        parser.record(0x0809, &[], 50);
        let mut row = [0u8; 14];
        row[12] = 0x20;
        parser.record(0x0208, &row, 0);
        parser.record(0x0809, &[], 100);

        assert_eq!(parser.sheets.len(), 2);
        assert!(parser.sheets[1].visibility.row_is_hidden(0));
        assert!(!parser.sheets[0].visibility.row_is_hidden(0));
    }

    #[test]
    fn should_not_give_a_skipped_sheets_records_to_the_sheet_before_it() {
        let mut parser = XlsRecordParser {
            sheet_starts: vec![0],
            ..Default::default()
        };
        parser.record(0x0809, &[], 0);
        parser.record(0x000A, &[], 4);
        let mut row = [0u8; 14];
        row[0] = 5;
        row[12] = 0x20;
        parser.record(0x0208, &row, 0);
        // The skipped sheet's own records follow at an offset that no BOUNDSHEET names.
        parser.record(0x0809, &[], 50);
        row[0] = 3;
        parser.record(0x0208, &row, 0);
        parser.record(0x0203, &[3, 0, 0, 0, 7, 0], 0);
        parser.record(0x000A, &[], 90);

        assert!(!parser.sheets[0].visibility.row_is_hidden(3));
        assert!(!parser.sheets[0].visibility.row_is_hidden(5));
        assert!(parser.sheets[0].cell_formats.is_empty());
    }

    #[test]
    fn should_return_to_the_sheet_after_an_embedded_chart() {
        let mut parser = XlsRecordParser {
            sheet_starts: vec![0],
            ..Default::default()
        };
        parser.record(0x0809, &[], 0);
        parser.record(0x0203, &[1, 0, 1, 0, 23, 0], 0);
        // The chart keeps copies of its numbers, with row, column and style of its own.
        parser.record(0x0809, &[], 50);
        parser.record(0x0203, &[1, 0, 1, 0, 0, 0], 0);
        parser.record(0x000A, &[], 90);
        parser.record(0x023E, &[0, 0], 0);

        assert_eq!(parser.sheets[0].cell_formats.get(&(1, 1)), Some(&23));
        assert!(!parser.sheets[0].visibility.show_zeros);
    }

    #[test]
    fn should_decode_a_compressed_biff8_format_as_unicode_low_bytes() {
        // id 0, length 5, compressed flags, "0.00" plus the low byte of `£`.
        let data = [0u8, 0u8, 5u8, 0u8, 0u8, b'0', b'.', b'0', b'0', 0xA3];
        assert_eq!(parse_bi_format(&data), Some((0, "0.00£".to_string())));
    }
}

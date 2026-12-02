//! Final-view support: render the cells a saved workbook shows to its reader.
//!
//! The raw extraction path keeps every saved cell. This module filters hidden
//! sheets, rows and columns, blanks the cells covered by a merged range, and
//! applies the saved number format. XLSX carries all of that in the package;
//! BIFF (`.xls`) is read here directly because calamine exposes only the sheet
//! list, values and merged ranges for that backend.

use calamine::{Data, Dimensions, Range};
use roxmltree::Document;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::io::{Cursor, Read};

use crate::error::{Result, XbergError};
use crate::extractors::security::SecurityLimits;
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
) -> Result<ExcelSheet> {
    let (mut cells, _, _, _, _) = super::collect_xlsx_sheet_cells(workbook, sheet_name, formulas.show, warnings)?;
    if epoch_1904 {
        super::datetime::resolve_xlsx_epoch_zero_in_cells(workbook, sheet_name, &mut cells);
    }
    let styles = workbook.worksheet_style(sheet_name).unwrap_or_default();
    let merged = workbook.merge_cells_by_sheet_name(sheet_name).unwrap_or_default();
    let default_visibility = SheetVisibilityHints::default();
    let grid = build_final_view_grid(cells, visibility.unwrap_or(&default_visibility), &merged, |row, col| {
        styles
            .get((row, col))
            .and_then(|style| style.number_format.as_ref())
            .map(|format| format.format_code.clone())
    });
    Ok(process_display_grid(sheet_name, grid))
}

/// Visibility hints for one worksheet.
#[derive(Debug, Clone)]
pub(crate) struct SheetVisibilityHints {
    hidden_rows: HashSet<u32>,
    hidden_cols: HashSet<u32>,
    show_zeros: bool,
    all_rows_hidden: bool,
}

impl Default for SheetVisibilityHints {
    fn default() -> Self {
        Self {
            hidden_rows: HashSet::new(),
            hidden_cols: HashSet::new(),
            show_zeros: true,
            all_rows_hidden: false,
        }
    }
}

impl SheetVisibilityHints {
    fn row_is_hidden(&self, row: u32) -> bool {
        self.all_rows_hidden || self.hidden_rows.contains(&row)
    }
}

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

fn read_zip_member(archive: &mut zip::ZipArchive<Cursor<&[u8]>>, name: &str, limit: usize) -> Option<Vec<u8>> {
    let member = archive.by_name(name).ok()?;
    if member.size() > limit as u64 {
        return None;
    }
    let mut bytes = Vec::with_capacity(member.size() as usize);
    member.take(limit as u64 + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() <= limit).then_some(bytes)
}

/// Read the row/column visibility and zero-display hints from an XLSX package.
///
/// A package that cannot be parsed yields no hints; final-view extraction then
/// still hides hidden sheets, blanks merged cells and applies calamine styles.
pub(crate) fn read_xlsx_visibility(data: &[u8], limits: &SecurityLimits) -> XlsxVisibilityHints {
    let Ok(mut archive) = zip::ZipArchive::new(Cursor::new(data)) else {
        return XlsxVisibilityHints::default();
    };
    let Some(workbook) = read_zip_member(&mut archive, "xl/workbook.xml", limits.max_archive_size) else {
        return XlsxVisibilityHints::default();
    };
    let Some(relationships) = read_zip_member(&mut archive, "xl/_rels/workbook.xml.rels", limits.max_archive_size)
    else {
        return XlsxVisibilityHints::default();
    };
    let Some(paths) = sheet_paths(&workbook, &relationships) else {
        return XlsxVisibilityHints::default();
    };

    let mut sheets = HashMap::with_capacity(paths.len());
    for (name, path) in paths {
        let Some(xml) = read_zip_member(&mut archive, &path, limits.max_archive_size) else {
            continue;
        };
        let Ok(text) = std::str::from_utf8(&xml) else {
            continue;
        };
        if let Some(hints) = parse_sheet_visibility(text) {
            sheets.insert(name, hints);
        }
    }
    XlsxVisibilityHints { sheets }
}

fn sheet_paths(workbook: &[u8], relationships: &[u8]) -> Option<HashMap<String, String>> {
    let workbook = std::str::from_utf8(workbook).ok()?;
    let relationships = std::str::from_utf8(relationships).ok()?;
    let workbook = Document::parse(workbook).ok()?;
    let relationships = Document::parse(relationships).ok()?;

    let targets: HashMap<&str, &str> = relationships
        .descendants()
        .filter(|node| node.tag_name().name() == "Relationship")
        .filter_map(|node| Some((node.attribute("Id")?, node.attribute("Target")?)))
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
        paths.insert(name.to_string(), worksheet_path(target));
    }
    Some(paths)
}

fn worksheet_path(target: &str) -> String {
    if let Some(path) = target.strip_prefix('/') {
        path.to_string()
    } else if target.starts_with("xl/") {
        target.to_string()
    } else {
        format!("xl/{}", target.trim_start_matches("./"))
    }
}

fn parse_sheet_visibility(xml: &str) -> Option<SheetVisibilityHints> {
    let document = Document::parse(xml).ok()?;
    let mut hints = SheetVisibilityHints::default();

    for node in document.descendants() {
        match node.tag_name().name() {
            "col" => {
                let Some(first) = node.attribute("min").and_then(|value| value.parse::<u32>().ok()) else {
                    continue;
                };
                let Some(last) = node.attribute("max").and_then(|value| value.parse::<u32>().ok()) else {
                    continue;
                };
                let hidden = node
                    .attribute("hidden")
                    .is_some_and(|value| value.eq_ignore_ascii_case("true") || value == "1")
                    || node
                        .attribute("collapsed")
                        .is_some_and(|value| value.eq_ignore_ascii_case("true") || value == "1");
                let width = node.attribute("width").and_then(|value| value.parse::<f64>().ok());
                if hidden || width == Some(0.0) {
                    for column in first..=last {
                        hints.hidden_cols.insert(column.saturating_sub(1));
                    }
                }
            }
            "row" => {
                let Some(row) = node.attribute("r").and_then(|value| value.parse::<u32>().ok()) else {
                    continue;
                };
                let hidden = node
                    .attribute("hidden")
                    .is_some_and(|value| value.eq_ignore_ascii_case("true") || value == "1")
                    || node
                        .attribute("collapsed")
                        .is_some_and(|value| value.eq_ignore_ascii_case("true") || value == "1");
                let height = node.attribute("ht").and_then(|value| value.parse::<f64>().ok());
                if hidden || height == Some(0.0) {
                    hints.hidden_rows.insert(row.saturating_sub(1));
                }
            }
            "sheetView" => {
                if let Some(value) = node.attribute("showZeros") {
                    hints.show_zeros = !(value.eq_ignore_ascii_case("false") || value == "0");
                }
            }
            "sheetFormatPr" => {
                hints.all_rows_hidden = node
                    .attribute("zeroHeight")
                    .is_some_and(|value| value.eq_ignore_ascii_case("true") || value == "1");
            }
            _ => {}
        }
    }
    Some(hints)
}

/// Build the displayed grid: drop hidden rows/columns, blank covered merge
/// cells, and render each value with its number format.
pub(crate) fn build_final_view_grid(
    cells: impl IntoIterator<Item = ((u32, u32), Data)>,
    visibility: &SheetVisibilityHints,
    merged: &[Dimensions],
    format_code: impl Fn(u32, u32) -> Option<String>,
) -> Vec<Vec<String>> {
    let mut displayed: HashMap<(u32, u32), String> = HashMap::new();
    for ((row, col), value) in cells {
        if visibility.row_is_hidden(row) || visibility.hidden_cols.contains(&col) || matches!(value, Data::Empty) {
            continue;
        }
        let code = format_code(row, col);
        displayed.insert((row, col), display_cell(&value, code.as_deref(), visibility.show_zeros));
    }
    if displayed.is_empty() {
        return Vec::new();
    }

    for region in merged {
        for row in region.start.0..=region.end.0 {
            for col in region.start.1..=region.end.1 {
                if (row, col) != region.start
                    && let Some(cell) = displayed.get_mut(&(row, col))
                {
                    cell.clear();
                }
            }
        }
    }

    let rows: BTreeSet<u32> = displayed.keys().map(|(row, _)| *row).collect();
    let cols: BTreeSet<u32> = displayed.keys().map(|(_, col)| *col).collect();
    rows.into_iter()
        .map(|row| {
            cols.iter()
                .map(|col| displayed.get(&(row, *col)).cloned().unwrap_or_default())
                .collect()
        })
        .collect()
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
pub(crate) fn process_display_grid(sheet_name: &str, grid: Vec<Vec<String>>) -> ExcelSheet {
    if grid.is_empty() {
        return super::empty_excel_sheet(sheet_name);
    }
    let row_count = grid.len();
    let col_count = grid.iter().map(Vec::len).max().unwrap_or(0);
    let cell_count = grid.iter().flatten().filter(|cell| !cell.is_empty()).count();

    let mut markdown = String::with_capacity(64 + row_count * col_count * 8);
    write!(markdown, "## {sheet_name}\n\n").expect("write to String cannot fail");
    write_markdown_row(&mut markdown, &grid[0], col_count);
    markdown.push('|');
    for _ in 0..col_count {
        markdown.push_str(" --- |");
    }
    markdown.push('\n');
    for row in &grid[1..] {
        write_markdown_row(&mut markdown, row, col_count);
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
}

impl XlsRecordParser {
    fn record(&mut self, kind: u16, data: &[u8], offset: usize) {
        match kind {
            0x0809 => self.start_sheet(offset),
            0x0085 => self.sheet_starts.push(u32::from_le_bytes(read_u32(data, 0))),
            0x041E => self.format_record(data),
            0x00E0 => self.xf_record(data),
            0x0208 => self.row_record(data),
            0x007D => self.column_record(data),
            0x0203 | 0x027E | 0x0006 | 0x0205 | 0x0204 | 0x0201 => {
                self.cell_record(data, 0);
            }
            0x00BD => self.multi_rk_record(data, 0),
            0x00BE => self.multi_blank_record(data, 0),
            _ => {}
        }
    }

    fn start_sheet(&mut self, offset: usize) {
        if let Some(index) = self.sheet_starts.iter().position(|start| *start as usize == offset) {
            self.current_sheet = Some(index);
            self.sheets.resize_with(index + 1, XlsSheetHints::default);
        }
    }

    fn sheet(&mut self) -> Option<&mut XlsSheetHints> {
        let index = self.current_sheet?;
        self.sheets.get_mut(index)
    }

    fn format_record(&mut self, data: &[u8]) {
        let Some((id, text)) = parse_bi_format(data) else {
            return;
        };
        self.custom_formats.insert(id, text);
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
        if height == 0 || flags & 0x0020 != 0 {
            if let Some(sheet) = self.sheet() {
                sheet.visibility.hidden_rows.insert(row);
            }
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
        if width == 0 || flags & 0x0001 != 0 {
            if let Some(sheet) = self.sheet() {
                for column in first..=last {
                    sheet.visibility.hidden_cols.insert(column);
                }
            }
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
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        Some((id, String::from_utf16_lossy(&units)))
    } else {
        let end = start.checked_add(length)?;
        let bytes = data.get(start..end)?;
        Some((id, String::from_utf8_lossy(bytes).into_owned()))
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
        );
        assert_eq!(grid, vec![vec!["keep".to_string(), "keep too".to_string()]]);
    }

    #[test]
    fn should_blank_cells_covered_by_a_merge() {
        let merged = vec![Dimensions::new((1, 0), (1, 1))];
        let grid = build_final_view_grid(
            vec![
                ((1, 0), Data::String("label".to_string())),
                ((1, 1), Data::String("covered".to_string())),
            ],
            &SheetVisibilityHints::default(),
            &merged,
            |_, _| None,
        );
        assert_eq!(grid, vec![vec!["label".to_string(), String::new()]]);
    }

    fn parser_for_sheet() -> XlsRecordParser {
        let mut parser = XlsRecordParser::default();
        parser.current_sheet = Some(0);
        parser.sheets.push(XlsSheetHints::default());
        parser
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
    fn should_not_treat_a_zero_fd_record_as_a_cell_record() {
        let mut parser = parser_for_sheet();
        // Only records carrying row, column and style fields are cell records.
        parser.record(0x00FD, &[2, 0, b'o', b'k'], 0);
        assert!(parser.sheets[0].cell_formats.is_empty());
    }
}

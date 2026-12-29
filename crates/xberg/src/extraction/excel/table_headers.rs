//! Header rows an XLSX package declares through its tables (`xl/tables/tableN.xml`).
//!
//! A range formatted as an Excel table names its columns in the table part and, unless
//! `headerRowCount="0"`, shows those names as the first row of its `ref`.

use crate::extraction::package::Package;
use crate::extractors::security::SecurityLimits;
use roxmltree::{Document, ParsingOptions};
use std::collections::{HashMap, HashSet};
use std::io::{BufReader, Read, Seek};

use super::final_view::{
    element_attribute, part_names_match, read_zip_member, resolve_part, sheet_paths, split_part_path,
    well_formed_relationships, workbook_part_path,
};

/// Table parts read per workbook; a package naming more keeps the first ones.
const MAX_TABLE_PARTS: usize = 256;
/// Excel's last column, 0-based (`XFD`).
const MAX_COLUMN_INDEX: u32 = 16_383;

/// A table that shows its column names as a header row.
#[derive(Debug)]
struct DeclaredTable {
    /// The 0-based (row, column) of the table's top-left cell, where its header row starts.
    top_left: (u32, u32),
    names: Vec<String>,
}

#[derive(Debug, Default)]
struct SheetTables {
    /// The 0-based (row, column) of the top-left corner of the cells that hold a value, which
    /// is the first cell of the sheet's extracted grid. `None` when it could not be read.
    origin: Option<(u32, u32)>,
    tables: Vec<DeclaredTable>,
}

/// The tables that declare a header row, by sheet name.
#[derive(Debug, Default)]
pub(crate) struct DeclaredTableHeaders {
    sheets: HashMap<String, SheetTables>,
}

impl DeclaredTableHeaders {
    /// Whether `row`, the first row of the sheet's extracted grid, is the header row of a table
    /// on `sheet_name`: the table starts at the grid's first cell and its column names read
    /// `row` cell for cell.
    pub(crate) fn declares(&self, sheet_name: &str, row: &[String]) -> bool {
        let Some(sheet) = self.sheets.get(sheet_name) else {
            return false;
        };
        sheet.tables.iter().any(|table| {
            sheet.origin == Some(table.top_left)
                && table.names.len() == row.len()
                && table
                    .names
                    .iter()
                    .zip(row)
                    .all(|(name, cell)| name.trim() == cell.trim())
        })
    }
}

/// Read declared header rows under the caller's package limits. Anything that is not a readable
/// XLSX package (XLS, ODS, a damaged part) declares none.
pub(crate) fn read_xlsx_table_headers<R: Read + Seek>(reader: R, limits: &SecurityLimits) -> DeclaredTableHeaders {
    // The workbook has already been validated by the spreadsheet reader. Validate this separate
    // archive too, then share one Package budget across table-part reads.
    let Ok(mut package) = Package::open(reader, limits) else {
        return DeclaredTableHeaders::default();
    };
    let limit = limits.max_archive_size;
    let Some(workbook_part) = workbook_part_path(package.archive_mut(), limit) else {
        return DeclaredTableHeaders::default();
    };
    let (workbook_dir, workbook_name) = split_part_path(&workbook_part);
    let relationships_part = format!("{workbook_dir}_rels/{workbook_name}.rels");
    let (Some(workbook), Some(relationships)) = (
        read_zip_member(package.archive_mut(), &workbook_part, limit),
        read_zip_member(package.archive_mut(), &relationships_part, limit),
    ) else {
        return DeclaredTableHeaders::default();
    };
    let Some(paths) = sheet_paths(&workbook, &relationships, workbook_dir) else {
        return DeclaredTableHeaders::default();
    };

    let mut seen_parts: HashSet<String> = HashSet::new();
    let mut sheets = HashMap::new();
    for (name, sheet_path) in paths {
        let (sheet_dir, sheet_name) = split_part_path(&sheet_path);
        let Some(sheet_relationships) = read_zip_member(
            package.archive_mut(),
            &format!("{sheet_dir}_rels/{sheet_name}.rels"),
            limit,
        ) else {
            continue;
        };
        let mut tables = Vec::new();
        for part in table_parts(&sheet_relationships, sheet_dir) {
            if seen_parts.len() >= MAX_TABLE_PARTS {
                break;
            }
            if !seen_parts.insert(part.clone()) {
                continue;
            }
            if let Some(table) = read_table_part(&mut package, &part)
                .and_then(|xml| declared_table(&xml, limits.max_iterations))
            {
                tables.push(table);
            }
        }
        if !tables.is_empty() {
            let origin = value_origin(package.archive_mut(), &sheet_path, limit);
            sheets.insert(name, SheetTables { origin, tables });
        }
    }
    DeclaredTableHeaders { sheets }
}

/// Resolve names the same way as other spreadsheet parts, then charge the actual expanded
/// bytes to the package. The metadata and worksheet-origin scans retain their existing bounds.
fn read_table_part<R: Read + Seek>(package: &mut Package<R>, path: &str) -> Option<Vec<u8>> {
    let archive = package.archive_mut();
    let name = if archive.index_for_name(path).is_some() {
        path.to_owned()
    } else {
        archive.file_names().find_map(|name| {
            let name = name.ok()?;
            part_names_match(name.as_ref(), path).then(|| name.into_owned())
        })?
    };
    package.read_member(&name).ok().flatten()
}

/// The table parts a worksheet's relationships name, resolved against the worksheet's directory.
fn table_parts(relationships: &[u8], sheet_dir: &str) -> Vec<String> {
    well_formed_relationships(relationships)
        .unwrap_or_default()
        .iter()
        .filter(|relationship| {
            relationship.rel_type.ends_with("/relationships/table") && !relationship.target.is_empty()
        })
        .map(|relationship| resolve_part(sheet_dir, &relationship.target))
        .collect()
}

/// A table part's top-left cell and column names, when the table shows them as a header row.
/// `headerRowCount` defaults to 1 (ECMA-376 Part 1, §18.5.1.2).
fn declared_table(table: &[u8], max_iterations: usize) -> Option<DeclaredTable> {
    let table = std::str::from_utf8(table).ok()?;
    let table = Document::parse_with_options(
        table,
        ParsingOptions {
            nodes_limit: u32::try_from(max_iterations).unwrap_or(u32::MAX),
            ..Default::default()
        },
    )
    .ok()?;
    let root = table.root_element();
    if root.tag_name().name() != "table" {
        return None;
    }
    let header_rows = root
        .attribute("headerRowCount")
        .map_or(Some(1), |count| count.parse::<u32>().ok())?;
    if header_rows == 0 {
        return None;
    }
    let top_left = cell_position(root.attribute("ref")?.split(':').next()?)?;
    let names = root
        .descendants()
        .filter(|node| node.tag_name().name() == "tableColumn")
        .map(|column| column.attribute("name").map(str::to_owned))
        .collect::<Option<Vec<_>>>()?;
    Some(DeclaredTable { top_left, names })
}

/// The 0-based (row, column) of an A1-style cell reference such as `B12`.
fn cell_position(reference: &str) -> Option<(u32, u32)> {
    let digits = reference.find(|c: char| c.is_ascii_digit())?;
    let (letters, digits) = reference.split_at(digits);
    if letters.is_empty() || !letters.chars().all(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    let mut column: u32 = 0;
    for letter in letters.chars() {
        column = column
            .checked_mul(26)?
            .checked_add(u32::from(letter.to_ascii_uppercase() as u8 - b'A') + 1)?;
        if column > MAX_COLUMN_INDEX + 1 {
            return None;
        }
    }
    let row = digits.parse::<u32>().ok()?.checked_sub(1)?;
    Some((row, column - 1))
}

/// The top-left corner of the worksheet's cells that hold a value (`<v>` or `<is>`), streamed
/// from the part. `None` when the part cannot be read to the end of its `sheetData` within
/// `limit` bytes, or a row or cell reference is malformed.
fn value_origin<R: Read + Seek>(archive: &mut zip::ZipArchive<R>, path: &str, limit: usize) -> Option<(u32, u32)> {
    use quick_xml::events::Event;

    let index = archive.index_for_name(path).or_else(|| {
        archive
            .file_names()
            .position(|entry| entry.as_ref().is_ok_and(|entry| part_names_match(entry.as_ref(), path)))
    })?;
    let member = archive.by_index(index).ok()?;
    let mut reader = quick_xml::Reader::from_reader(BufReader::new(member.take(limit as u64)));
    let mut buffer = Vec::new();
    let mut row: Option<u32> = None;
    let mut cell: Option<(u32, u32)> = None;
    let mut next_column: u32 = 0;
    let mut origin: Option<(u32, u32)> = None;
    loop {
        buffer.clear();
        let event = reader.read_event_into(&mut buffer).ok()?;
        let (element, is_start) = match &event {
            Event::Start(element) => (element, true),
            Event::Empty(element) => (element, false),
            Event::End(element) if element.local_name().as_ref() == "sheetData" => return origin,
            Event::Eof => return None,
            _ => continue,
        };
        match element.local_name().as_ref() {
            "row" => {
                row = Some(match element_attribute(element, "r") {
                    Some(r) => r.parse::<u32>().ok()?.checked_sub(1)?,
                    None => row.map_or(0, |row| row + 1),
                });
                next_column = 0;
            }
            "c" => {
                let position = match element_attribute(element, "r") {
                    Some(r) => cell_position(&r)?,
                    None => (row?, next_column),
                };
                next_column = position.1 + 1;
                cell = Some(position);
            }
            "v" | "is" if is_start => {
                let (r, c) = cell?;
                let (min_row, min_col) = origin.get_or_insert((r, c));
                *min_row = (*min_row).min(r);
                *min_col = (*min_col).min(c);
                if origin == Some((0, 0)) {
                    return origin;
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_and_absolute_targets_resolve_to_package_parts() {
        assert_eq!(
            resolve_part("xl/worksheets/", "../tables/table1.xml"),
            "xl/tables/table1.xml"
        );
        assert_eq!(
            resolve_part("xl/worksheets/", "/xl/tables/table2.xml"),
            "xl/tables/table2.xml"
        );
        assert_eq!(
            resolve_part("xl/worksheets/", "./table3.xml"),
            "xl/worksheets/table3.xml"
        );
        assert_eq!(resolve_part("xl/", "worksheets/sheet1.xml"), "xl/worksheets/sheet1.xml");
    }

    #[test]
    fn cell_references_resolve_to_zero_based_positions() {
        assert_eq!(cell_position("A1"), Some((0, 0)));
        assert_eq!(cell_position("B12"), Some((11, 1)));
        assert_eq!(cell_position("AA3"), Some((2, 26)));
        assert_eq!(cell_position("XFD1"), Some((0, 16_383)));
        assert_eq!(cell_position("XFE1"), None);
        assert_eq!(cell_position("A0"), None);
        assert_eq!(cell_position("12"), None);
    }

    #[test]
    fn only_a_table_with_a_header_row_declares_column_names() {
        let table = |attributes: &str| {
            format!(
                r#"<table xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" ref="B3:C4"{attributes}><tableColumns count="2"><tableColumn id="1" name="Name"/><tableColumn id="2" name="Ort"/></tableColumns></table>"#
            )
        };
        let declared = declared_table(table("").as_bytes(), 32).expect("header row by default");
        assert_eq!(declared.top_left, (2, 1));
        assert_eq!(declared.names, ["Name", "Ort"]);
        assert_eq!(
            declared_table(table(r#" headerRowCount="1""#).as_bytes(), 32).map(|table| table.names),
            Some(vec!["Name".to_owned(), "Ort".to_owned()])
        );
        assert!(declared_table(table(r#" headerRowCount="0""#).as_bytes(), 32).is_none());
    }

    /// One worksheet whose relationships name `table1.xml` `repeats` times and `distinct` other
    /// table parts once each.
    fn package_with_table_relationships(repeats: usize, distinct: usize) -> Vec<u8> {
        package_with_table_padding(repeats, distinct, 0)
    }

    fn package_with_table_padding(repeats: usize, distinct: usize, padding: usize) -> Vec<u8> {
        use std::io::Write;
        use zip::write::SimpleFileOptions;

        let table = |index: usize| {
            let mut xml = format!(
                r#"<table xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" ref="A1:A2"><tableColumns count="1"><tableColumn id="1" name="T{index}"/></tableColumns></table>"#
            );
            if index == 1 {
                xml.extend(std::iter::repeat_n(' ', padding));
            }
            xml
        };
        let relationship = |id: usize, part: usize| {
            format!(
                r#"<Relationship Id="rId{id}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/table" Target="../tables/table{part}.xml"/>"#
            )
        };
        let relationships: String = (0..repeats)
            .map(|id| relationship(id, 1))
            .chain((0..distinct).map(|part| relationship(repeats + part, part + 2)))
            .collect();
        let mut parts = vec![
            (
                "_rels/.rels".to_owned(),
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#.to_owned(),
            ),
            (
                "xl/workbook.xml".to_owned(),
                r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="S" sheetId="1" r:id="rId1"/></sheets></workbook>"#.to_owned(),
            ),
            (
                "xl/_rels/workbook.xml.rels".to_owned(),
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#.to_owned(),
            ),
            (
                "xl/worksheets/sheet1.xml".to_owned(),
                r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>T1</t></is></c></row></sheetData></worksheet>"#.to_owned(),
            ),
            (
                "xl/worksheets/_rels/sheet1.xml.rels".to_owned(),
                format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{relationships}</Relationships>"#),
            ),
        ];
        parts.extend((1..=distinct + 1).map(|part| (format!("xl/tables/table{part}.xml"), table(part))));

        let mut buffer = Vec::new();
        {
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(&mut buffer));
            for (name, data) in &parts {
                zip.start_file(
                    name.as_str(),
                    SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
                )
                .unwrap();
                zip.write_all(data.as_bytes()).unwrap();
            }
            zip.finish().unwrap();
        }
        buffer
    }

    #[test]
    fn repeated_table_relationships_are_read_once() {
        let package = package_with_table_relationships(1000, 0);
        let headers = read_xlsx_table_headers(std::io::Cursor::new(package), &SecurityLimits::default());
        let sheet = &headers.sheets["S"];
        assert_eq!(sheet.tables.len(), 1);
        assert_eq!(sheet.origin, Some((0, 0)));
        assert!(headers.declares("S", &["T1".to_owned()]));
    }

    #[test]
    fn table_parts_follow_the_configured_xml_node_limit() {
        let package = package_with_table_relationships(1, 0);
        // The synthetic root, table, column container, and column cost four nodes.
        for (max_iterations, expected) in [(4, true), (3, false)] {
            let limits = SecurityLimits {
                max_iterations,
                ..Default::default()
            };
            let headers = read_xlsx_table_headers(std::io::Cursor::new(&package), &limits);
            assert_eq!(headers.declares("S", &["T1".to_owned()]), expected);
        }
    }

    #[test]
    fn table_parts_follow_the_configured_member_limit() {
        // Whitespace after the document element keeps the XML valid while crossing the old cap.
        let package = package_with_table_padding(1, 0, 4 * 1024 * 1024 + 1);
        let roomy = SecurityLimits {
            max_content_size: 5 * 1024 * 1024,
            ..Default::default()
        };
        let headers = read_xlsx_table_headers(std::io::Cursor::new(&package), &roomy);
        assert!(headers.declares("S", &["T1".to_owned()]));
        assert!(!headers.declares("S", &["different".to_owned()]));

        let tight = SecurityLimits {
            max_content_size: 4 * 1024 * 1024,
            ..Default::default()
        };
        let headers = read_xlsx_table_headers(std::io::Cursor::new(&package), &tight);
        assert!(!headers.declares("S", &["T1".to_owned()]));
    }

    #[test]
    fn table_parts_beyond_the_workbook_cap_are_not_read() {
        let package = package_with_table_relationships(3, MAX_TABLE_PARTS + 10);
        let headers = read_xlsx_table_headers(std::io::Cursor::new(package), &SecurityLimits::default());
        assert_eq!(headers.sheets["S"].tables.len(), MAX_TABLE_PARTS);
    }
}

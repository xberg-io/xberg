//! Header rows an XLSX package declares through its tables (`xl/tables/tableN.xml`).
//!
//! A range formatted as an Excel table names its columns in the table part and, unless
//! `headerRowCount="0"`, shows those names as the range's first row.

use roxmltree::Document;
use std::collections::HashMap;
use std::io::{Read, Seek};

use super::final_view::{read_zip_member, sheet_paths, split_part_path, workbook_part_path};

/// The column names of each table that declares a header row, by sheet name.
#[derive(Debug, Default)]
pub(crate) struct DeclaredTableHeaders {
    sheets: HashMap<String, Vec<Vec<String>>>,
}

impl DeclaredTableHeaders {
    /// Whether a table on `sheet_name` declares a header row that reads `row` cell for cell.
    pub(crate) fn declares(&self, sheet_name: &str, row: &[String]) -> bool {
        self.sheets.get(sheet_name).is_some_and(|tables| {
            tables.iter().any(|names| {
                names.len() == row.len() && names.iter().zip(row).all(|(name, cell)| name.trim() == cell.trim())
            })
        })
    }
}

/// Read the declared header rows of an XLSX package; each member read is bounded by `limit`.
/// Anything that is not a readable XLSX package (XLS, ODS, a damaged part) declares none.
pub(crate) fn read_xlsx_table_headers<R: Read + Seek>(reader: R, limit: usize) -> DeclaredTableHeaders {
    let Ok(mut archive) = zip::ZipArchive::new(reader) else {
        return DeclaredTableHeaders::default();
    };
    let Some(workbook_part) = workbook_part_path(&mut archive, limit) else {
        return DeclaredTableHeaders::default();
    };
    let (workbook_dir, workbook_name) = split_part_path(&workbook_part);
    let relationships_part = format!("{workbook_dir}_rels/{workbook_name}.rels");
    let (Some(workbook), Some(relationships)) = (
        read_zip_member(&mut archive, &workbook_part, limit),
        read_zip_member(&mut archive, &relationships_part, limit),
    ) else {
        return DeclaredTableHeaders::default();
    };
    let Some(paths) = sheet_paths(&workbook, &relationships, workbook_dir) else {
        return DeclaredTableHeaders::default();
    };

    let mut sheets = HashMap::new();
    for (name, sheet_path) in paths {
        let (sheet_dir, sheet_name) = split_part_path(&sheet_path);
        let Some(sheet_relationships) =
            read_zip_member(&mut archive, &format!("{sheet_dir}_rels/{sheet_name}.rels"), limit)
        else {
            continue;
        };
        let tables: Vec<Vec<String>> = table_parts(&sheet_relationships, sheet_dir)
            .into_iter()
            .filter_map(|part| declared_column_names(&read_zip_member(&mut archive, &part, limit)?))
            .collect();
        if !tables.is_empty() {
            sheets.insert(name, tables);
        }
    }
    DeclaredTableHeaders { sheets }
}

/// The table parts a worksheet's relationships name, resolved against the worksheet's directory.
fn table_parts(relationships: &[u8], sheet_dir: &str) -> Vec<String> {
    let Some(relationships) = std::str::from_utf8(relationships)
        .ok()
        .and_then(|xml| Document::parse(xml).ok())
    else {
        return Vec::new();
    };
    relationships
        .descendants()
        .filter(|node| node.tag_name().name() == "Relationship")
        .filter(|node| {
            node.attribute("Type")
                .is_some_and(|kind| kind.ends_with("/relationships/table"))
        })
        .filter_map(|node| node.attribute("Target"))
        .map(|target| resolve_part(sheet_dir, target))
        .collect()
}

/// A relationship target as a package part path: absolute from the package root, or
/// relative to `base_dir` (`../tables/table1.xml` from `xl/worksheets/`).
fn resolve_part(base_dir: &str, target: &str) -> String {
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

/// The column names of a table part, when the table shows them as a header row.
/// `headerRowCount` defaults to 1 (ECMA-376 Part 1, §18.5.1.2).
fn declared_column_names(table: &[u8]) -> Option<Vec<String>> {
    let table = std::str::from_utf8(table).ok()?;
    let table = Document::parse(table).ok()?;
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
    root.descendants()
        .filter(|node| node.tag_name().name() == "tableColumn")
        .map(|column| column.attribute("name").map(str::to_owned))
        .collect()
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
    }

    #[test]
    fn only_a_table_with_a_header_row_declares_column_names() {
        let table = |attributes: &str| {
            format!(
                r#"<table xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" ref="A1:B2"{attributes}><tableColumns count="2"><tableColumn id="1" name="Name"/><tableColumn id="2" name="Ort"/></tableColumns></table>"#
            )
        };
        let names = Some(vec!["Name".to_owned(), "Ort".to_owned()]);
        assert_eq!(declared_column_names(table("").as_bytes()), names);
        assert_eq!(declared_column_names(table(r#" headerRowCount="1""#).as_bytes()), names);
        assert_eq!(declared_column_names(table(r#" headerRowCount="0""#).as_bytes()), None);
    }
}

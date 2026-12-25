//! Tests for the Excel (.xlsx) extraction module, split out of `excel.rs` to keep
//! that file under the line-count limit.

use super::*;

mod content_limits;
mod datetime;

/// Permissive `SecurityLimits` for tests that only care about the entry-count
/// ceiling and want the default ratio/size limits (which any small test fixture
/// passes comfortably).
fn test_limits(max_files_in_archive: usize) -> SecurityLimits {
    SecurityLimits {
        max_files_in_archive,
        ..Default::default()
    }
}

/// Build an OLE workbook followed by a ZIP central directory whose local-file
/// header is corrupt. ZIP discovery accepts the central directory, then security
/// accounting fails when it seeks back to the bogus local header. This mirrors
/// the false ZIP detection in #1938 while keeping the outer CFB independently
/// valid. ~keep
#[cfg(feature = "office")]
fn legacy_xls_with_misleading_embedded_zip() -> Vec<u8> {
    use std::io::{Seek as _, Write as _};

    let mut compound = cfb::CompoundFile::create(Cursor::new(Vec::new())).expect("create OLE workbook");
    compound
        .create_stream("/Workbook")
        .expect("create Workbook stream")
        .write_all(b"synthetic workbook stream")
        .expect("write Workbook stream");
    let ole = compound.into_inner().into_inner();

    let mut cursor = Cursor::new(ole);
    cursor
        .seek(std::io::SeekFrom::End(0))
        .expect("seek after OLE container");
    let mut zip = zip::ZipWriter::new(cursor);
    zip.start_file("drs/shapexml.xml", zip::write::SimpleFileOptions::default())
        .expect("start embedded ZIP member");
    zip.write_all(b"<shape/>").expect("write embedded ZIP member");
    let mut bytes = zip.finish().expect("finish embedded ZIP").into_inner();

    let local_header = bytes
        .windows(4)
        .rposition(|window| window == b"PK\x03\x04")
        .expect("embedded ZIP local header");
    bytes[local_header] = b'X';
    bytes
}

#[test]
#[cfg(feature = "office")]
fn should_not_validate_ole_xls_as_zip_at_bytes_boundary() {
    let bytes = legacy_xls_with_misleading_embedded_zip();
    let error = read_excel_bytes(&bytes, ".XLS", &test_limits(10_000))
        .expect_err("synthetic workbook payload is intentionally not valid BIFF");

    assert!(
        !error.to_string().contains("Archive entry"),
        "the OLE workbook must reach the XLS parser instead of ZIP validation: {error}"
    );
}

#[test]
#[cfg(feature = "office")]
fn should_not_validate_ole_xls_as_zip_at_file_boundary() {
    let directory = tempfile::tempdir().expect("create temporary directory");
    let path = directory.path().join("legacy.XLS");
    std::fs::write(&path, legacy_xls_with_misleading_embedded_zip()).expect("write synthetic XLS");

    let error = read_excel_file(path.to_str().expect("UTF-8 path"), &test_limits(10_000))
        .expect_err("synthetic workbook payload is intentionally not valid BIFF");

    assert!(
        !error.to_string().contains("Archive entry"),
        "the OLE workbook must reach the XLS parser instead of ZIP validation: {error}"
    );
}

#[test]
#[cfg(feature = "office")]
fn should_keep_zip_validation_for_zip_backed_spreadsheets() {
    let bytes = legacy_xls_with_misleading_embedded_zip();
    let error = read_excel_bytes(&bytes, ".xlsx", &test_limits(10_000))
        .expect_err("corrupt ZIP local header must fail security accounting");

    assert!(
        error.to_string().contains("Archive entry"),
        "ZIP-backed spreadsheets must retain ZIP security validation: {error}"
    );
}

/// Regression test for #102: office metadata was computed only for the OOXML
/// spreadsheet extensions, so an `.ods` reached `ExcelWorkbook` with an empty
/// metadata map — no title, no author, no dates — even though ODT and ODP read
/// the very same `meta.xml` through `extract_odt_properties`.
///
/// The expectations are read straight out of the fixture's own `meta.xml`.
#[cfg(feature = "office")]
#[test]
fn should_read_ods_document_metadata_from_meta_xml() {
    let path =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../test_documents/data_formats/test_01.ods");
    if !path.exists() {
        println!("Skipping: test document not found at {}", path.display());
        return;
    }
    let bytes = std::fs::read(&path).expect("read fixture");

    let (workbook, _warnings) =
        read_excel_bytes(&bytes, ".ods", &test_limits(10_000)).expect("ODS extraction should succeed");

    assert_eq!(
        workbook.metadata.get("creator").map(String::as_str),
        Some("Peter Staar"),
        "meta:initial-creator must map to the document author; got {:?}",
        workbook.metadata
    );
    assert_eq!(
        workbook.metadata.get("modified_by").map(String::as_str),
        Some("Peter Staar"),
        "dc:creator is ODF's last-modifier"
    );
    assert_eq!(
        workbook.metadata.get("created_at").map(String::as_str),
        Some("2024-11-16T05:17:41")
    );
    assert_eq!(
        workbook.metadata.get("modified_at").map(String::as_str),
        Some("2025-01-24T13:18:51")
    );
}

#[test]
fn test_format_cell_to_string_basic() {
    assert_eq!(format_cell_to_string(&Data::Empty), "");
    assert_eq!(format_cell_to_string(&Data::String("test".to_owned())), "test");
    assert_eq!(format_cell_to_string(&Data::Float(42.0)), "42");
    assert_eq!(format_cell_to_string(&Data::Int(100)), "100");
    assert_eq!(format_cell_to_string(&Data::Bool(true)), "true");
}

#[test]
fn test_escape_markdown_into() {
    let mut buffer = String::with_capacity(50);

    escape_markdown_into(&mut buffer, "normal text");
    assert_eq!(buffer, "normal text");

    buffer.clear();
    escape_markdown_into(&mut buffer, "text|with|pipes");
    assert_eq!(buffer, "text\\|with\\|pipes");

    buffer.clear();
    escape_markdown_into(&mut buffer, "back\\slash");
    assert_eq!(buffer, "back\\\\slash");
}

#[test]
fn test_capacity_optimization() {
    let buffer = String::with_capacity(100);
    assert!(buffer.capacity() >= 100);
}

#[test]
fn test_format_cell_value_datetime() {
    use calamine::{ExcelDateTime, ExcelDateTimeType};
    let dt = Data::DateTime(ExcelDateTime::new(49353.5, ExcelDateTimeType::DateTime, false));
    let result = format_cell_to_string(&dt);
    assert!(!result.is_empty());
    assert!(result.contains('-'), "Expected datetime string, got: {}", result);
}

#[test]
fn test_format_cell_value_error() {
    use calamine::CellErrorType;
    let result = format_cell_to_string(&Data::Error(CellErrorType::Div0));
    assert!(result.contains("#ERR"));
}

#[test]
fn test_format_cell_value_datetime_iso() {
    let result = format_cell_to_string(&Data::DateTimeIso("2024-01-01T10:30:00".to_owned()));
    assert_eq!(result, "2024-01-01T10:30:00");
}

#[test]
fn test_format_cell_value_duration_iso() {
    let result = format_cell_to_string(&Data::DurationIso("PT1H30M".to_owned()));
    assert_eq!(result, "DURATION: PT1H30M");
}

#[test]
fn test_escape_markdown_combined() {
    let mut buffer = String::new();
    escape_markdown_into(&mut buffer, "text|with|pipes\\and\\slashes");
    assert_eq!(buffer, "text\\|with\\|pipes\\\\and\\\\slashes");
}

#[test]
fn test_escape_markdown_no_special_chars() {
    let mut buffer = String::new();
    escape_markdown_into(&mut buffer, "plain text");
    assert_eq!(buffer, "plain text");
}

/// xberg-io/xberg#163: a spreadsheet cell may contain a hard line break
/// (Alt+Enter). Emitted raw it ends the markdown table row, so the tail of
/// the cell becomes a malformed extra row.
#[test]
fn should_replace_cell_line_break_with_break_tag() {
    let mut buffer = String::new();
    escape_markdown_into(&mut buffer, "line1\nline2");
    assert_eq!(buffer, "line1<br>line2");
}

#[test]
fn should_collapse_cell_crlf_to_a_single_break_tag() {
    let mut buffer = String::new();
    escape_markdown_into(&mut buffer, "line1\r\nline2");
    assert_eq!(buffer, "line1<br>line2");
}

#[test]
fn should_replace_lone_carriage_return_with_break_tag() {
    let mut buffer = String::new();
    escape_markdown_into(&mut buffer, "line1\rline2");
    assert_eq!(buffer, "line1<br>line2");
}

#[test]
fn should_escape_pipes_backslashes_and_line_breaks_together() {
    let mut buffer = String::new();
    escape_markdown_into(&mut buffer, "a|b\\c\nd");
    assert_eq!(buffer, "a\\|b\\\\c<br>d");
}

#[test]
fn test_process_sheet_empty() {
    let range: Range<Data> = Range::empty();
    let mut warnings = Vec::new();
    let sheet = process_sheet("EmptySheet", &range, &mut warnings);

    assert_eq!(sheet.name, "EmptySheet");
    assert_eq!(sheet.row_count, 0);
    assert_eq!(sheet.col_count, 0);
    assert_eq!(sheet.cell_count, 0);
    assert!(sheet.markdown.contains("Empty sheet"));
}

#[test]
fn test_process_sheet_single_cell() {
    let mut range: Range<Data> = Range::new((0, 0), (0, 0));
    range.set_value((0, 0), Data::String("Single Cell".to_owned()));

    let mut warnings = Vec::new();
    let sheet = process_sheet("Sheet1", &range, &mut warnings);

    assert_eq!(sheet.name, "Sheet1");
    assert_eq!(sheet.row_count, 1);
    assert_eq!(sheet.col_count, 1);
    assert_eq!(sheet.cell_count, 1);
    assert!(sheet.markdown.contains("Single Cell"));
}

#[test]
fn test_process_sheet_with_data() {
    let mut range: Range<Data> = Range::new((0, 0), (2, 1));
    range.set_value((0, 0), Data::String("Name".to_owned()));
    range.set_value((0, 1), Data::String("Age".to_owned()));
    range.set_value((1, 0), Data::String("Alice".to_owned()));
    range.set_value((1, 1), Data::Int(30));
    range.set_value((2, 0), Data::String("Bob".to_owned()));
    range.set_value((2, 1), Data::Int(25));

    let mut warnings = Vec::new();
    let sheet = process_sheet("People", &range, &mut warnings);

    assert_eq!(sheet.name, "People");
    assert_eq!(sheet.row_count, 3);
    assert_eq!(sheet.col_count, 2);
    assert!(sheet.markdown.contains("Name"));
    assert!(sheet.markdown.contains("Age"));
    assert!(sheet.markdown.contains("Alice"));
    assert!(sheet.markdown.contains("30"));
}

#[test]
fn test_generate_markdown_and_cells_empty() {
    let range: Range<Data> = Range::empty();
    let mut warnings = Vec::new();
    let (markdown, cells) = generate_markdown_and_cells("Test", &range, 100, &mut warnings);

    assert!(markdown.contains("## Test"));
    assert!(cells.is_empty());
}

#[test]
fn test_generate_markdown_and_cells_with_data() {
    let mut range: Range<Data> = Range::new((0, 0), (1, 2));
    range.set_value((0, 0), Data::String("Col1".to_owned()));
    range.set_value((0, 1), Data::String("Col2".to_owned()));
    range.set_value((0, 2), Data::String("Col3".to_owned()));
    range.set_value((1, 0), Data::String("A".to_owned()));
    range.set_value((1, 1), Data::String("B".to_owned()));
    range.set_value((1, 2), Data::String("C".to_owned()));

    let mut warnings = Vec::new();
    let (markdown, cells) = generate_markdown_and_cells("Sheet1", &range, 200, &mut warnings);

    assert!(markdown.contains("## Sheet1"));
    assert!(markdown.contains("Col1"));
    assert!(markdown.contains("---"));
    assert_eq!(cells.len(), 2);
}

#[test]
fn test_generate_markdown_and_cells_sparse() {
    let mut range: Range<Data> = Range::new((0, 0), (2, 2));
    range.set_value((0, 0), Data::String("A".to_owned()));
    range.set_value((0, 1), Data::String("B".to_owned()));
    range.set_value((0, 2), Data::String("C".to_owned()));
    range.set_value((1, 0), Data::String("X".to_owned()));
    range.set_value((1, 2), Data::String("Z".to_owned()));

    let mut warnings = Vec::new();
    let (markdown, cells) = generate_markdown_and_cells("Sparse", &range, 200, &mut warnings);

    assert!(markdown.contains("X"));
    assert!(markdown.contains("Z"));
    assert_eq!(cells.len(), 3);
}

#[test]
fn test_format_cell_value_float_integer() {
    let result = format_cell_to_string(&Data::Float(100.0));
    assert_eq!(result, "100");
}

#[test]
fn test_format_cell_value_float_decimal() {
    let result = format_cell_to_string(&Data::Float(12.3456));
    assert_eq!(result, "12.3456");
}

#[test]
fn test_format_cell_value_float_drops_binary_noise_past_fifteen_digits() {
    // `=0.1+0.2` and `=100*1.19` as Excel stores their results
    assert_eq!(format_cell_to_string(&Data::Float(0.1 + 0.2)), "0.3");
    assert_eq!(format_cell_to_string(&Data::Float(100.0 * 1.19)), "119");
    assert_eq!(format_cell_to_string(&Data::Float(1.0 / 3.0)), "0.333333333333333");
    assert_eq!(format_cell_to_string(&Data::Float(-2.675)), "-2.675");
    assert_eq!(format_cell_to_string(&Data::Float(1e21)), "1000000000000000000000");
}

#[test]
fn test_format_cell_value_float_keeps_the_finite_limits_finite() {
    // 15 significant digits of either limit round past it, which parses as infinity
    assert_eq!(format_cell_to_string(&Data::Float(f64::MAX)), f64::MAX.to_string());
    assert_eq!(format_cell_to_string(&Data::Float(f64::MIN)), f64::MIN.to_string());
}

#[test]
fn test_format_cell_value_bool_false() {
    let result = format_cell_to_string(&Data::Bool(false));
    assert_eq!(result, "false");
}

#[test]
fn test_format_cell_escape_pipe() {
    let mut buffer = String::new();
    escape_markdown_into(&mut buffer, "value|with|pipes");
    assert_eq!(buffer, "value\\|with\\|pipes");
}

#[test]
fn test_format_cell_escape_backslash() {
    let mut buffer = String::new();
    escape_markdown_into(&mut buffer, "path\\to\\file");
    assert_eq!(buffer, "path\\\\to\\\\file");
}

#[test]
fn test_markdown_table_structure() {
    let mut range: Range<Data> = Range::new((0, 0), (2, 1));
    range.set_value((0, 0), Data::String("H1".to_owned()));
    range.set_value((0, 1), Data::String("H2".to_owned()));
    range.set_value((1, 0), Data::String("A".to_owned()));
    range.set_value((1, 1), Data::String("B".to_owned()));

    let mut warnings = Vec::new();
    let (markdown, _cells) = generate_markdown_and_cells("Test", &range, 100, &mut warnings);

    let lines: Vec<&str> = markdown.lines().collect();
    assert!(lines[0].contains("## Test"));
    assert!(lines[2].starts_with("| "));
    assert!(lines[3].contains("---"));
    assert!(lines[4].starts_with("| "));
}

#[test]
fn test_process_sheet_metadata() {
    let mut range: Range<Data> = Range::new((0, 0), (9, 4));
    for row in 0..10 {
        for col in 0..5 {
            range.set_value((row, col), Data::String(format!("R{}C{}", row, col)));
        }
    }

    let mut warnings = Vec::new();
    let sheet = process_sheet("Data", &range, &mut warnings);

    assert_eq!(sheet.row_count, 10);
    assert_eq!(sheet.col_count, 5);
    assert_eq!(sheet.cell_count, 50);
}

fn make_xlsx_with_worksheet(worksheet_xml: &str) -> Vec<u8> {
    use std::io::Write;
    use zip::write::{SimpleFileOptions, ZipWriter};

    let mut buffer = Vec::new();
    {
        let mut zip = ZipWriter::new(Cursor::new(&mut buffer));
        let options = SimpleFileOptions::default();

        zip.start_file("[Content_Types].xml", options).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="xml" ContentType="application/xml"/>
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Override PartName="/xl/workbook.xml"
ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml"
ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>"#,
        )
        .unwrap();

        zip.start_file("_rels/.rels", options).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1"
Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument"
Target="xl/workbook.xml"/>
</Relationships>"#,
        )
        .unwrap();

        zip.start_file("xl/workbook.xml", options).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
      xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#,
        )
        .unwrap();

        zip.start_file("xl/_rels/workbook.xml.rels", options).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1"
Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet"
Target="worksheets/sheet1.xml"/>
</Relationships>"#,
        )
        .unwrap();

        zip.start_file("xl/worksheets/sheet1.xml", options).unwrap();
        zip.write_all(worksheet_xml.as_bytes()).unwrap();
        zip.finish().unwrap();
    }
    buffer
}

#[test]
fn should_preserve_dense_xlsx_output_after_position_only_preflight() {
    let bytes = make_xlsx_with_worksheet(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <dimension ref="A1:B2"/>
  <sheetData>
<row r="1">
  <c r="A1" t="inlineStr"><is><t>Header</t></is></c>
  <c r="B1" t="inlineStr"><is><t>Value</t></is></c>
</row>
<row r="2">
  <c r="A2" t="inlineStr"><is><t>Alpha</t></is></c>
  <c r="B2" t="inlineStr"><is><t>Beta</t></is></c>
</row>
  </sheetData>
</worksheet>"#,
    );
    let mut workbook = calamine::Xlsx::new(Cursor::new(bytes.as_slice())).unwrap();

    assert_eq!(
        classify_xlsx_sheet_shape(&mut workbook, "Sheet1", true).unwrap(),
        XlsxSheetShape::Dense
    );
    let mut warnings = Vec::new();
    let sheet = process_xlsx_sheet_safe(
        &mut workbook,
        "Sheet1",
        false,
        SheetFormulas::default(),
        &mut warnings,
        XlsxSheetView::Raw,
        &mut FinalViewBudget::new(SecurityLimits::default().max_content_size),
    )
    .unwrap();

    assert_eq!(sheet.row_count, 2);
    assert_eq!(sheet.col_count, 2);
    assert_eq!(sheet.cell_count, 4);
    assert_eq!(
        sheet.table_cells,
        Some(vec![
            vec!["Header".to_string(), "Value".to_string()],
            vec!["Alpha".to_string(), "Beta".to_string()],
        ])
    );
    assert_eq!(
        sheet.markdown,
        "## Sheet1\n\n| Header | Value |\n| --- | --- |\n| Alpha | Beta |\n"
    );
}

#[test]
fn should_preserve_pathological_sparse_xlsx_output_after_reopening_reader() {
    let bytes = make_xlsx_with_worksheet(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <dimension ref="A1:XFD1048575"/>
  <sheetData>
<row r="1"><c r="A1" t="inlineStr"><is><t>Start</t></is></c></row>
<row r="1048575"><c r="XFD1048575" t="inlineStr"><is><t>End</t></is></c></row>
  </sheetData>
</worksheet>"#,
    );
    let mut workbook = calamine::Xlsx::new(Cursor::new(bytes.as_slice())).unwrap();

    assert_eq!(
        classify_xlsx_sheet_shape(&mut workbook, "Sheet1", true).unwrap(),
        XlsxSheetShape::Sparse
    );
    let mut warnings = Vec::new();
    let sheet = process_xlsx_sheet_safe(
        &mut workbook,
        "Sheet1",
        false,
        SheetFormulas::default(),
        &mut warnings,
        XlsxSheetView::Raw,
        &mut FinalViewBudget::new(SecurityLimits::default().max_content_size),
    )
    .unwrap();

    assert_eq!(sheet.row_count, 1_048_575);
    assert_eq!(sheet.col_count, 16_384);
    assert_eq!(sheet.cell_count, 2);
    assert_eq!(
        sheet.table_cells,
        Some(vec![
            vec!["Start".to_string(), String::new()],
            vec![String::new(), "End".to_string()],
        ])
    );
    assert_eq!(sheet.markdown, "## Sheet1\n\n| Start |  |\n| --- | --- |\n|  | End |\n");
}

#[test]
fn should_keep_two_cell_sheets_under_the_span_cutoff_in_final_view_gh4930() {
    let limits = SecurityLimits {
        max_table_cells: 20_000_000_000,
        ..Default::default()
    };
    for last_row in [999_999u32, 1_000_000, 1_000_001] {
        let bytes = make_xlsx_with_worksheet(&format!(
            r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>
            <row r="1"><c r="A1" t="inlineStr"><is><t>a</t></is></c></row>
            <row r="{last_row}"><c r="CV{last_row}" t="inlineStr"><is><t>b</t></is></c></row>
            </sheetData></worksheet>"#
        ));
        let (raw, raw_warnings) =
            read_excel_bytes_with_options(&bytes, ".xlsx", &limits, SpreadsheetOptions::default())
                .expect("the default view extracts");
        assert_eq!(
            raw.sheets[0].markdown, "## Sheet1\n\n| a |  |\n| --- | --- |\n|  | b |\n",
            "{last_row}"
        );
        assert!(
            !raw_warnings
                .iter()
                .any(|warning| warning.message.contains("truncated") || warning.message.contains("Truncated")),
            "{last_row}: {raw_warnings:?}"
        );
        let (workbook, warnings) = read_excel_bytes_with_options(
            &bytes,
            ".xlsx",
            &limits,
            SpreadsheetOptions {
                final_view: true,
                ..Default::default()
            },
        )
        .expect("the final view extracts");
        let sheet = &workbook.sheets[0];
        assert_eq!(
            sheet.markdown, "## Sheet1\n\n| a |  |\n| --- | --- |\n|  | b |\n",
            "{last_row}"
        );
        assert_eq!(
            sheet.table_cells,
            Some(vec![
                vec!["a".to_string(), String::new()],
                vec![String::new(), "b".to_string()]
            ]),
            "{last_row}"
        );
        assert_eq!(sheet.row_count, last_row as usize, "{last_row}");
        assert_eq!(sheet.col_count, 100, "{last_row}");
        assert_eq!(sheet.cell_count, 2, "{last_row}");
        assert!(
            !warnings
                .iter()
                .any(|warning| warning.message.contains("truncated") || warning.message.contains("Truncated")),
            "{last_row}: {warnings:?}"
        );
    }
}

fn extract_final_view_sheet_gh4931(bytes: &[u8]) -> (ExcelSheet, Vec<ProcessingWarning>) {
    let limits = SecurityLimits {
        max_table_cells: 20_000_000_000,
        ..Default::default()
    };
    let (workbook, warnings) = read_excel_bytes_with_options(
        bytes,
        ".xlsx",
        &limits,
        SpreadsheetOptions {
            final_view: true,
            ..Default::default()
        },
    )
    .expect("the final view extracts");
    assert_eq!(workbook.sheets.len(), 1);
    (workbook.sheets[0].clone(), warnings)
}

fn assert_lost_kept_gh4931(sheet: &ExcelSheet, warnings: &[ProcessingWarning], case: &str) {
    assert!(sheet.markdown.contains("LOST"), "{case}: {}", sheet.markdown);
    assert!(
        !warnings
            .iter()
            .any(|warning| warning.message.contains("truncated") || warning.message.contains("Truncated")),
        "{case}: {warnings:?}"
    );
}

#[test]
fn should_not_count_hidden_zero_rows_against_the_final_view_cap_gh4931() {
    let sheet_xml = format!(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
        <sheetViews><sheetView showZeros="0" workbookViewId="0"/></sheetViews>
        <sheetData>{}<row r="1048576"><c r="CV1048576" t="inlineStr"><is><t>LOST</t></is></c></row></sheetData>
        </worksheet>"#,
        (1..=1000)
            .map(|row| format!(r#"<row r="{row}"><c r="A{row}"><v>0</v></c></row>"#))
            .collect::<String>()
    );
    let (sheet, warnings) = extract_final_view_sheet_gh4931(&make_xlsx_with_worksheet(&sheet_xml));
    assert_lost_kept_gh4931(&sheet, &warnings, "hidden zero rows");
    assert_eq!(sheet.table_cells, Some(vec![vec!["LOST".to_string()]]));
}

#[test]
fn should_not_count_hidden_format_rows_against_the_final_view_cap_gh4931() {
    let sheet_xml = format!(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>{}
        <row r="1048576"><c r="CV1048576" t="inlineStr"><is><t>LOST</t></is></c></row></sheetData></worksheet>"#,
        (1..=1000)
            .map(|row| format!(r#"<row r="{row}"><c r="A{row}" s="1" t="inlineStr"><is><t>hidden</t></is></c></row>"#))
            .collect::<String>()
    );
    let styles = styles_with_format(
        ";;;",
        r#"<xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="164" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/>"#,
    );
    let bytes = make_xlsx(
        r#"<sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets>"#,
        WORKSHEET_REL,
        &[
            ("xl/worksheets/sheet1.xml", sheet_xml.into_bytes()),
            ("xl/styles.xml", styles.into_bytes()),
        ],
    );
    let (sheet, warnings) = extract_final_view_sheet_gh4931(&bytes);
    assert_lost_kept_gh4931(&sheet, &warnings, "hidden format rows");
    assert_eq!(sheet.table_cells, Some(vec![vec!["LOST".to_string()]]));
}

#[test]
fn should_not_count_merged_rows_against_the_final_view_cap_gh4931() {
    let sheet_xml = format!(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>{}<row r="1048576">{}</row></sheetData>
        <mergeCells count="1"><mergeCell ref="A1:A1001"/></mergeCells></worksheet>"#,
        (1..=1001)
            .map(|row| {
                let text = if row == 1 { "anchor" } else { "covered" };
                format!(r#"<row r="{row}"><c r="A{row}" t="inlineStr"><is><t>{text}</t></is></c></row>"#)
            })
            .collect::<String>(),
        r#"<c r="CV1048576" t="inlineStr"><is><t>LOST</t></is></c>"#
    );
    let (sheet, warnings) = extract_final_view_sheet_gh4931(&make_xlsx_with_worksheet(&sheet_xml));
    assert_lost_kept_gh4931(&sheet, &warnings, "merged rows");
    assert!(sheet.markdown.contains("anchor"), "{}", sheet.markdown);
}

#[test]
fn should_not_count_blank_rendered_cells_in_final_view_sparse_bounds_gh4931() {
    let sheet_xml = r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
        <sheetViews><sheetView showZeros="0" workbookViewId="0"/></sheetViews>
        <sheetData>
        <row r="1"><c r="A1" t="inlineStr"><is><t>a</t></is></c></row>
        <row r="3"><c r="C3" t="inlineStr"><is><t>c</t></is></c></row>
        <row r="1000"><c r="A1000"><v>0</v></c><c r="B1000" s="1" t="inlineStr"><is><t>hidden</t></is></c></row>
        <row r="1002"><c r="B1002" t="inlineStr"><is><t>covered</t></is></c></row>
        </sheetData>
        <mergeCells count="1"><mergeCell ref="A1002:B1002"/></mergeCells>
        </worksheet>"#;
    let styles = styles_with_format(
        ";;;",
        r#"<xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="164" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/>"#,
    );
    let bytes = make_xlsx(
        r#"<sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets>"#,
        WORKSHEET_REL,
        &[
            ("xl/worksheets/sheet1.xml", sheet_xml.as_bytes().to_vec()),
            ("xl/styles.xml", styles.into_bytes()),
        ],
    );
    let (sheet, warnings) = extract_final_view_sheet_gh4931(&bytes);
    assert_eq!(
        sheet.markdown,
        "## Sheet1\n\n| a |  |  |\n| --- | --- | --- |\n|  |  |  |\n|  |  | c |\n"
    );
    assert_eq!(
        sheet.table_cells,
        Some(vec![
            vec!["a".to_string(), String::new(), String::new()],
            vec![String::new(), String::new(), String::new()],
            vec![String::new(), String::new(), "c".to_string()],
        ])
    );
    assert_eq!(sheet.row_count, 3);
    assert_eq!(sheet.col_count, 3);
    assert_eq!(sheet.cell_count, 2);
    assert!(
        !warnings
            .iter()
            .any(|warning| warning.message.contains("truncated") || warning.message.contains("Truncated")),
        "{warnings:?}"
    );
}

#[test]
fn should_not_count_hidden_zero_columns_against_the_final_view_cap_gh4931() {
    let sheet_xml = format!(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
        <sheetViews><sheetView showZeros="0" workbookViewId="0"/></sheetViews>
        <sheetData><row r="1">{}</row>
        <row r="1048576"><c r="CV1048576" t="inlineStr"><is><t>LOST</t></is></c></row></sheetData>
        </worksheet>"#,
        (1..=50)
            .map(|col| format!(r#"<c r="{}{}" s="0"><v>0</v></c>"#, column_name(col), 1))
            .collect::<String>()
    );
    let (sheet, warnings) = extract_final_view_sheet_gh4931(&make_xlsx_with_worksheet(&sheet_xml));
    assert_lost_kept_gh4931(&sheet, &warnings, "hidden zero columns");
    assert_eq!(sheet.table_cells, Some(vec![vec!["LOST".to_string()]]));
}

fn column_name(column: u32) -> String {
    let mut name = String::new();
    let mut value = column;
    while value > 0 {
        let remainder = (value - 1) % 26;
        name.insert(0, (b'A' + remainder as u8) as char);
        value = (value - 1) / 26;
    }
    name
}

#[test]
fn should_ignore_far_empty_cells_when_classifying_and_rendering_a_dense_sheet_gh4931() {
    let bytes = make_xlsx(
        r#"<sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets>"#,
        WORKSHEET_REL,
        &[
            (
                "xl/worksheets/sheet1.xml",
                r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>
                <row r="1"><c r="A1" t="inlineStr"><is><t>a</t></is></c></row>
                <row r="3"><c r="C3" t="inlineStr"><is><t>c</t></is></c></row>
                <row r="1000"><c r="A1000" s="1"/></row>
                </sheetData></worksheet>"#
                    .as_bytes()
                    .to_vec(),
            ),
            (
                "xl/styles.xml",
                r#"<?xml version="1.0" encoding="UTF-8"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <fonts count="1"><font/></fonts>
  <fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills>
  <borders count="1"><border/></borders>
  <cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>
  <cellXfs count="2"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/></cellXfs>
</styleSheet>"#
                    .as_bytes()
                    .to_vec(),
            ),
        ],
    );
    let mut workbook = calamine::Xlsx::new(Cursor::new(bytes.as_slice())).unwrap();
    assert_eq!(
        classify_xlsx_sheet_shape(&mut workbook, "Sheet1", true).unwrap(),
        XlsxSheetShape::Dense
    );
    let (workbook, warnings) = read_excel_bytes(&bytes, ".xlsx", &test_limits(10_000)).expect("workbook must read");
    let sheet = &workbook.sheets[0];
    assert_eq!(
        sheet.markdown,
        "## Sheet1\n\n| a |  |  |\n| --- | --- | --- |\n|  |  |  |\n|  |  | c |\n"
    );
    assert_eq!(
        sheet.table_cells,
        Some(vec![
            vec!["a".to_string(), String::new(), String::new()],
            vec![String::new(), String::new(), String::new()],
            vec![String::new(), String::new(), "c".to_string()],
        ])
    );
    assert_eq!(sheet.row_count, 3);
    assert_eq!(sheet.col_count, 3);
    assert_eq!(sheet.cell_count, 2);
    assert!(
        !warnings.iter().any(|warning| warning.message.contains("skipped")),
        "{warnings:?}"
    );
}

#[test]
fn should_count_unavailable_formulas_when_classifying_a_sheet_gh4931() {
    let bytes = make_xlsx_with_worksheet(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>
        <row r="1"><c r="A1"><f>1+1</f></c></row>
        <row r="3000"><c r="CV3000"><f>2+2</f></c></row>
        </sheetData></worksheet>"#,
    );
    let mut workbook = calamine::Xlsx::new(Cursor::new(bytes.as_slice())).unwrap();
    assert_eq!(
        classify_xlsx_sheet_shape(&mut workbook, "Sheet1", true).unwrap(),
        XlsxSheetShape::Sparse
    );
    let mut workbook = calamine::Xlsx::new(Cursor::new(bytes.as_slice())).unwrap();
    assert_eq!(
        classify_xlsx_sheet_shape(&mut workbook, "Sheet1", false).unwrap(),
        XlsxSheetShape::Empty
    );
    let limits = SecurityLimits {
        max_table_cells: 20_000_000_000,
        ..Default::default()
    };
    let (workbook, warnings) = read_excel_bytes_with_options(&bytes, ".xlsx", &limits, SpreadsheetOptions::default())
        .expect("the default view extracts");
    let sheet = &workbook.sheets[0];
    assert_eq!(
        sheet.table_cells,
        Some(vec![
            vec!["=1+1".to_string(), String::new()],
            vec![String::new(), "=2+2".to_string()],
        ])
    );
    assert_eq!(sheet.row_count, 3000);
    assert_eq!(sheet.col_count, 100);
    assert_eq!(sheet.cell_count, 2);
    assert!(
        warnings
            .iter()
            .any(|warning| warning.message.contains("has 2 formula cells")),
        "{warnings:?}"
    );
}

#[test]
fn should_keep_far_apart_cells_in_default_view_gh4932() {
    let bytes = make_xlsx_with_worksheet(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>
        <row r="1"><c r="A1" t="inlineStr"><is><t>a</t></is></c></row>
        <row r="200000"><c r="A200000" t="inlineStr"><is><t>b</t></is></c></row>
        </sheetData></worksheet>"#,
    );
    let limits = SecurityLimits {
        max_table_cells: 1_000_000,
        ..Default::default()
    };
    let (workbook, warnings) = read_excel_bytes_with_options(&bytes, ".xlsx", &limits, SpreadsheetOptions::default())
        .expect("the default view extracts");
    let sheet = &workbook.sheets[0];
    assert_eq!(sheet.markdown, "## Sheet1\n\n| a |\n| --- |\n| b |\n");
    assert_eq!(
        sheet.table_cells,
        Some(vec![vec!["a".to_string()], vec!["b".to_string()]])
    );
    assert_eq!(sheet.row_count, 200_000);
    assert_eq!(sheet.col_count, 1);
    assert_eq!(sheet.cell_count, 2);
    assert!(
        !warnings.iter().any(|warning| warning.message.contains("skipped")),
        "{warnings:?}"
    );
}

#[test]
fn should_keep_far_apart_cells_in_final_view_gh4869() {
    let limits = SecurityLimits {
        max_table_cells: 20_000_000_000,
        ..Default::default()
    };
    let expected_cells = vec![
        vec!["a".to_string(), String::new()],
        vec![String::new(), "b".to_string()],
    ];
    for (last, col_count) in [("CV1048576", 100usize), ("XFD1048576", 16_384)] {
        let bytes = make_xlsx_with_worksheet(&format!(
            r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>
            <row r="1"><c r="A1" t="inlineStr"><is><t>a</t></is></c></row>
            <row r="1048576"><c r="{last}" t="inlineStr"><is><t>b</t></is></c></row>
            </sheetData></worksheet>"#
        ));
        let (raw, raw_warnings) =
            read_excel_bytes_with_options(&bytes, ".xlsx", &limits, SpreadsheetOptions::default())
                .expect("the default view extracts");
        let (final_view, final_warnings) = read_excel_bytes_with_options(
            &bytes,
            ".xlsx",
            &limits,
            SpreadsheetOptions {
                final_view: true,
                ..Default::default()
            },
        )
        .expect("the final view extracts");

        assert_eq!(
            raw.sheets[0].markdown, "## Sheet1\n\n| a |  |\n| --- | --- |\n|  | b |\n",
            "{last}"
        );
        assert_eq!(final_view.sheets[0].markdown, raw.sheets[0].markdown, "{last}");
        assert_eq!(final_view.sheets[0].table_cells, Some(expected_cells.clone()), "{last}");
        assert_eq!(final_view.sheets[0].row_count, 1_048_576, "{last}");
        assert_eq!(final_view.sheets[0].col_count, col_count, "{last}");
        assert_eq!(final_view.sheets[0].cell_count, 2, "{last}");
        assert!(
            !raw_warnings
                .iter()
                .chain(&final_warnings)
                .any(|warning| { warning.message.contains("truncated") || warning.message.contains("Truncated") }),
            "{last}: {final_warnings:?}"
        );
    }
}

#[test]
fn should_apply_final_view_filters_to_far_apart_cells_gh4869() {
    let sheet_xml = r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
        <cols><col min="3" max="3" hidden="1"/></cols>
        <sheetData>
        <row r="1"><c r="A1" t="inlineStr"><is><t>a</t></is></c><c r="B1" t="inlineStr"><is><t>covered</t></is></c><c r="C1" t="inlineStr"><is><t>hidden column</t></is></c></row>
        <row r="2" hidden="1"><c r="A2" t="inlineStr"><is><t>hidden row</t></is></c></row>
        <row r="1048576"><c r="CV1048576" s="1"><v>12.5</v></c><c r="XFD1048576" t="inlineStr"><is><t>=DDE("cmd")</t></is></c></row>
        </sheetData>
        <mergeCells count="1"><mergeCell ref="A1:B1"/></mergeCells>
        </worksheet>"#;
    let styles = styles_with_format(
        "0.00",
        r#"<xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="164" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/>"#,
    );
    let bytes = make_xlsx(
        r#"<sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets>"#,
        WORKSHEET_REL,
        &[
            ("xl/worksheets/sheet1.xml", sheet_xml.as_bytes().to_vec()),
            ("xl/styles.xml", styles.into_bytes()),
        ],
    );
    let limits = SecurityLimits {
        max_table_cells: 20_000_000_000,
        ..Default::default()
    };
    let (workbook, warnings) = read_excel_bytes_with_options(
        &bytes,
        ".xlsx",
        &limits,
        SpreadsheetOptions {
            final_view: true,
            ..Default::default()
        },
    )
    .expect("the final view extracts");
    let sheet = &workbook.sheets[0];
    assert_eq!(
        sheet.markdown,
        "## Sheet1\n\n| a |  |  |\n| --- | --- | --- |\n|  | 12.50 | =DDE(\"cmd\") |\n"
    );
    assert_eq!(
        sheet.table_cells,
        Some(vec![
            vec!["a".to_string(), String::new(), String::new()],
            vec![String::new(), "12.50".to_string(), "=DDE(\"cmd\")".to_string(),],
        ])
    );
    assert_eq!(sheet.row_count, 1_048_575);
    assert_eq!(sheet.col_count, 16_383);
    assert_eq!(sheet.cell_count, 3);
    let warning = warnings
        .iter()
        .find(|warning| warning.source == "excel_dde_scan")
        .expect("the external formula warning is recorded");
    assert!(warning.message.contains("Sheet1!R1048576C16384"), "{warning:?}");
    assert!(warning.message.contains("DDE"), "{warning:?}");
    assert!(
        !warnings.iter().any(|warning| warning.message.contains("runcated")),
        "{warnings:?}"
    );
}

mod external_formula_warnings;
mod revisions;
mod spreadsheet_compatibility;
mod unavailable_formulas;

/// Build a minimal in-memory `.xlsx` zip from a caller-supplied `<workbook>`
/// inner body (the `<sheets>`/`<definedNames>` elements) and workbook-rels
/// relationships, plus any additional zip parts (worksheet XML, worksheet
/// relationships, comment parts). `[Content_Types].xml`/`_rels/.rels` mirror
/// `make_xlsx_with_worksheet`'s already-proven-working shape.
fn make_xlsx(workbook_body: &str, workbook_rels_body: &str, extra_parts: &[(&str, Vec<u8>)]) -> Vec<u8> {
    use std::io::Write;
    use zip::write::{SimpleFileOptions, ZipWriter};

    let mut buffer = Vec::new();
    {
        let mut zip = ZipWriter::new(Cursor::new(&mut buffer));
        let options = SimpleFileOptions::default();

        zip.start_file("[Content_Types].xml", options).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="xml" ContentType="application/xml"/>
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Override PartName="/xl/workbook.xml"
ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml"
ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>"#,
        )
        .unwrap();

        zip.start_file("_rels/.rels", options).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1"
Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument"
Target="xl/workbook.xml"/>
</Relationships>"#,
        )
        .unwrap();

        zip.start_file("xl/workbook.xml", options).unwrap();
        let workbook_xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" \
             xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">\
             {workbook_body}</workbook>"
        );
        zip.write_all(workbook_xml.as_bytes()).unwrap();

        zip.start_file("xl/_rels/workbook.xml.rels", options).unwrap();
        let rels_xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
             {workbook_rels_body}</Relationships>"
        );
        zip.write_all(rels_xml.as_bytes()).unwrap();

        for (path, data) in extra_parts {
            zip.start_file(*path, options).unwrap();
            zip.write_all(data).unwrap();
        }

        zip.finish().unwrap();
    }
    buffer
}

const WORKSHEET_REL: &str = r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>"#;

/// A `styles.xml` with one custom number format and the given `cellXfs` entries.
fn styles_with_format(format_code: &str, cell_xfs: &str) -> String {
    let count = cell_xfs.matches("<xf ").count();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <numFmts count="1"><numFmt numFmtId="164" formatCode="{format_code}"/></numFmts>
  <fonts count="1"><font/></fonts>
  <fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills>
  <borders count="1"><border/></borders>
  <cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>
  <cellXfs count="{count}">{cell_xfs}</cellXfs>
</styleSheet>"#
    )
}

/// xberg-io/xberg#84: a sheet declared in `workbook.xml`/`workbook.xml.rels`
/// whose worksheet part is missing from the zip must not silently vanish —
/// the workbook must come back with the readable sheets plus a warning
/// naming the one that failed.
#[test]
fn should_warn_when_xlsx_sheet_part_is_missing() {
    let sheet1_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <dimension ref="A1"/>
  <sheetData>
<row r="1"><c r="A1" t="inlineStr"><is><t>Present</t></is></c></row>
  </sheetData>
</worksheet>"#;

    let bytes = make_xlsx(
        r#"<sheets><sheet name="Good" sheetId="1" r:id="rId1"/><sheet name="Missing" sheetId="2" r:id="rId2"/></sheets>"#,
        &format!(
            "{WORKSHEET_REL}\
             <Relationship Id=\"rId2\" \
             Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" \
             Target=\"worksheets/sheet2.xml\"/>"
        ),
        &[("xl/worksheets/sheet1.xml", sheet1_xml.to_vec())],
    );

    let (workbook, warnings) = read_excel_bytes(&bytes, ".xlsx", &test_limits(10_000))
        .expect("a workbook with one missing sheet part must still parse");

    assert_eq!(workbook.sheets.len(), 1, "only the readable sheet must be kept");
    assert_eq!(workbook.sheets[0].name, "Good");

    let sheet_warnings: Vec<_> = warnings.iter().filter(|w| w.source == "excel").collect();
    assert_eq!(
        sheet_warnings.len(),
        1,
        "expected exactly one warning for the unreadable sheet, got: {warnings:?}"
    );
    assert!(
        sheet_warnings[0].message.contains("Missing"),
        "warning must name the failed sheet: {}",
        sheet_warnings[0].message
    );

    let directory = tempfile::tempdir().expect("create temporary directory");
    let path = directory.path().join("missing-sheet.xlsx");
    std::fs::write(&path, &bytes).expect("write XLSX");
    let (file_workbook, file_warnings) =
        read_excel_file(path.to_str().expect("UTF-8 path"), &test_limits(10_000)).expect("partial workbook must parse");
    assert_eq!(file_workbook.sheets.len(), 1);
    assert_eq!(file_workbook.sheets[0].table_cells, workbook.sheets[0].table_cells);
    assert_eq!(file_warnings.len(), 1);
    assert!(file_warnings[0].message.contains("Missing"));
}

#[test]
fn should_keep_tall_sparse_process_sheet_cells_without_skipping_gh4932() {
    let mut range: Range<Data> = Range::new((0, 0), (100_001, 111));
    for row in 0..=100_001u32 {
        if row < 8999 || row == 100_001 {
            range.set_value((row, 0), Data::String(format!("r{row}")));
        }
    }
    for col in 1..=111u32 {
        range.set_value((0, col), Data::String(format!("h{col}")));
    }

    let mut warnings = Vec::new();
    let sheet = process_sheet("Tall", &range, &mut warnings);

    assert_eq!(sheet.row_count, 100_002);
    assert_eq!(sheet.col_count, 112);
    assert_eq!(sheet.cell_count, 9111);
    assert_eq!(sheet.table_cells.as_ref().map(Vec::len), Some(1000));
    assert!(sheet.markdown.contains("r0"), "{}", sheet.markdown);
    assert!(
        sheet.markdown.contains("*Truncated: showing 1000x50 of 9000x112"),
        "{}",
        sheet.markdown
    );
    assert!(
        !warnings.iter().any(|warning| warning.message.contains("skipped")),
        "the tall sparse sheet must not be skipped: {warnings:?}"
    );
}

/// xberg-io/xberg#222 / #4932: a tall sheet whose declared dimensions vastly
/// exceed its actual data is rendered sparsely instead of being skipped.
#[test]
fn should_keep_far_apart_cells_when_declared_dimensions_greatly_exceed_actual_data() {
    let sheet1_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <dimension ref="A1:A100002"/>
  <sheetData>
<row r="1"><c r="A1" t="inlineStr"><is><t>Start</t></is></c></row>
<row r="100002"><c r="A100002" t="inlineStr"><is><t>End</t></is></c></row>
  </sheetData>
</worksheet>"#;

    let bytes = make_xlsx(
        r#"<sheets><sheet name="Huge" sheetId="1" r:id="rId1"/></sheets>"#,
        WORKSHEET_REL,
        &[("xl/worksheets/sheet1.xml", sheet1_xml.to_vec())],
    );

    let truncated = assert_sheet_truncated_for_cell_limit(
        read_excel_bytes(&bytes, ".xlsx", &test_limits(10_000)),
        "Huge",
        SecurityLimits::default().max_table_cells,
        1,
    );
    assert_eq!(
        truncated.sheets[0].table_cells.as_ref().unwrap(),
        &[vec!["Start".to_string()]]
    );
    let limits = SecurityLimits {
        max_table_cells: 100_002,
        ..test_limits(10_000)
    };
    let (workbook, warnings) =
        read_excel_bytes(&bytes, ".xlsx", &limits).expect("explicitly bounded workbook must parse");

    assert_eq!(workbook.sheets.len(), 1);
    assert_eq!(
        workbook.sheets[0].table_cells,
        Some(vec![vec!["Start".to_string()], vec!["End".to_string()]])
    );
    assert_eq!(workbook.sheets[0].markdown, "## Huge\n\n| Start |\n| --- |\n| End |\n");
    assert!(
        !warnings.iter().any(|warning| warning.message.contains("skipped")),
        "the tall sheet must not be skipped: {warnings:?}"
    );
}

/// xberg-io/xberg#222: a sparse sheet whose non-empty rows/columns exceed the
/// internal display cap must warn, naming the sheet and the actual vs.
/// displayed size, in addition to the existing in-markdown truncation notice.
#[test]
fn should_warn_when_sparse_sheet_output_is_truncated() {
    let mut cells: Vec<((u32, u32), Data)> = (0..20_001u32)
        .map(|row| ((row, 0u32), Data::String(format!("v{row}"))))
        .collect();
    cells.extend((1..50u32).map(|col| ((0, col), Data::String(format!("h{col}")))));

    let mut warnings = Vec::new();
    let bounding_box = SparseSheetBoundingBox {
        row_min: 0,
        row_max: 20_000,
        col_min: 0,
        col_max: 49,
    };
    let sheet = process_sparse_sheet_from_cells("Big", cells, bounding_box, &mut warnings);

    assert_eq!(sheet.row_count, 20_001);
    assert!(
        sheet.markdown.contains("Truncated: showing 1000x50"),
        "markdown must retain the existing truncation notice: {}",
        sheet.markdown
    );

    let truncation_warnings: Vec<_> = warnings.iter().filter(|w| w.source == "excel").collect();
    assert_eq!(
        truncation_warnings.len(),
        1,
        "expected exactly one truncation warning, got: {warnings:?}"
    );
    assert!(truncation_warnings[0].message.contains("Big"));
    assert!(truncation_warnings[0].message.contains("1000x50 of 20001x50"));
}

#[test]
fn should_cut_a_sparse_table_only_above_the_position_limit_gh4995() {
    assert_eq!(sparse_display_size(20_000, 50), (20_000, 50));
    assert_eq!(sparse_display_size(20_001, 50), (1000, 50));
    assert_eq!(sparse_display_size(2, 500_001), (2, 50));
}

/// Both views must print every value of a sheet with few filled cells.
fn assert_every_value_printed_gh4995(cells: &[(u32, u32, String)]) {
    let rows: std::collections::BTreeSet<u32> = cells.iter().map(|(row, _, _)| *row).collect();
    let data: String = rows
        .iter()
        .map(|row| {
            let body: String = cells
                .iter()
                .filter(|(cell_row, _, _)| cell_row == row)
                .map(|(_, col, value)| {
                    let reference = format!("{}{}", excel_column_name(*col), row + 1);
                    format!(r#"<c r="{reference}" t="inlineStr"><is><t>{value}</t></is></c>"#)
                })
                .collect();
            format!(r#"<row r="{}">{body}</row>"#, row + 1)
        })
        .collect();
    let bytes = make_xlsx_with_worksheet(&format!(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>{data}</sheetData></worksheet>"#
    ));
    for final_view in [false, true] {
        let options = SpreadsheetOptions {
            final_view,
            ..Default::default()
        };
        let (workbook, warnings) = read_excel_bytes_with_options(&bytes, ".xlsx", &SecurityLimits::default(), options)
            .expect("the workbook extracts");
        let sheet = &workbook.sheets[0];
        let printed: std::collections::HashSet<&str> =
            sheet.markdown.split(|c: char| c == '|' || c.is_whitespace()).collect();
        let lost = cells
            .iter()
            .filter(|(_, _, value)| !printed.contains(value.as_str()))
            .count();
        assert_eq!(lost, 0, "final_view={final_view}: {warnings:?}");
    }
}

fn excel_column_name(col: u32) -> String {
    let mut index = col + 1;
    let mut name = Vec::new();
    while index > 0 {
        index -= 1;
        name.push(char::from(b'A' + (index % 26) as u8));
        index /= 26;
    }
    name.iter().rev().collect()
}

#[test]
fn should_keep_a_long_list_with_one_far_note_gh4995() {
    let mut cells: Vec<(u32, u32, String)> = (0..1200).map(|row| (row, 0, format!("item{row}"))).collect();
    cells.push((0, 69, "NOTE".to_string()));
    assert_every_value_printed_gh4995(&cells);
}

#[test]
fn should_keep_values_on_a_long_diagonal_gh4995() {
    let cells: Vec<(u32, u32, String)> = (0..120).map(|i| (i, i, format!("item{i}"))).collect();
    assert_every_value_printed_gh4995(&cells);
}

/// xberg-io/xberg#119: a hidden or very-hidden sheet must be flagged in
/// workbook metadata so a caller can tell it apart from a visible sheet;
/// its content is still extracted, not dropped.
#[test]
fn should_record_hidden_sheets_in_workbook_metadata() {
    let sheet1_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <dimension ref="A1"/>
  <sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Visible</t></is></c></row></sheetData>
</worksheet>"#;
    let sheet2_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <dimension ref="A1"/>
  <sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Secret</t></is></c></row></sheetData>
</worksheet>"#;

    let bytes = make_xlsx(
        r#"<sheets><sheet name="Visible" sheetId="1" r:id="rId1"/><sheet name="Hidden" sheetId="2" state="hidden" r:id="rId2"/></sheets>"#,
        &format!(
            "{WORKSHEET_REL}\
             <Relationship Id=\"rId2\" \
             Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" \
             Target=\"worksheets/sheet2.xml\"/>"
        ),
        &[
            ("xl/worksheets/sheet1.xml", sheet1_xml.to_vec()),
            ("xl/worksheets/sheet2.xml", sheet2_xml.to_vec()),
        ],
    );

    let (workbook, _warnings) = read_excel_bytes(&bytes, ".xlsx", &test_limits(10_000)).expect("workbook must parse");

    assert_eq!(workbook.sheets.len(), 2, "hidden sheet content must still be extracted");
    assert_eq!(
        workbook.metadata.get("hidden_sheets").map(String::as_str),
        Some("Hidden")
    );
    let hidden_sheet = workbook.sheets.iter().find(|s| s.name == "Hidden").unwrap();
    assert!(hidden_sheet.markdown.contains("Secret"));
}

#[test]
fn should_keep_hidden_sheet_metadata_when_final_view_filters_content() {
    let sheet_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
       xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <dimension ref="A1:B1"/>
  <sheetData><row r="1"><c r="A1"><f>SUM(B1:B1)</f><v>5</v></c><c r="B1"><v>5</v></c></row></sheetData>
  <hyperlinks><hyperlink ref="A1" r:id="rId1"/></hyperlinks>
</worksheet>"#;
    let sheet_rels = br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1"
Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink"
Target="https://example.com/" TargetMode="External"/>
</Relationships>"#;

    let bytes = make_xlsx(
        r#"<sheets><sheet name="Hidden" sheetId="1" state="hidden" r:id="rId1"/></sheets>"#,
        WORKSHEET_REL,
        &[
            ("xl/worksheets/sheet1.xml", sheet_xml.to_vec()),
            ("xl/worksheets/_rels/sheet1.xml.rels", sheet_rels.to_vec()),
        ],
    );

    let (workbook, _warnings) = read_excel_bytes_with_options(
        &bytes,
        ".xlsx",
        &test_limits(10_000),
        SpreadsheetOptions {
            final_view: true,
            ..Default::default()
        },
    )
    .expect("workbook must parse");

    assert!(workbook.sheets.is_empty(), "final view omits hidden sheet content");
    assert_eq!(
        workbook.metadata.get("formulas_Hidden").map(String::as_str),
        Some("A1=SUM(B1:B1)")
    );
    assert_eq!(
        workbook.metadata.get("hyperlinks_Hidden").map(String::as_str),
        Some("A1=https://example.com/")
    );
}

/// xberg-io/xberg#89 / #119: non-empty cell formulas must be recoverable from
/// the workbook, not silently discarded once calamine resolves them to a
/// cached value.
#[test]
fn should_record_sheet_formulas_in_workbook_metadata() {
    let sheet1_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <dimension ref="A1:B1"/>
  <sheetData>
<row r="1">
  <c r="A1"><f>SUM(B1:B1)</f><v>5</v></c>
  <c r="B1"><v>5</v></c>
</row>
  </sheetData>
</worksheet>"#;

    let bytes = make_xlsx(
        r#"<sheets><sheet name="Calc" sheetId="1" r:id="rId1"/></sheets>"#,
        WORKSHEET_REL,
        &[("xl/worksheets/sheet1.xml", sheet1_xml.to_vec())],
    );

    let (workbook, _warnings) = read_excel_bytes(&bytes, ".xlsx", &test_limits(10_000)).expect("workbook must parse");

    assert_eq!(
        workbook.metadata.get("formulas_Calc").map(String::as_str),
        Some("A1=SUM(B1:B1)")
    );
}

/// xberg-io/xberg#89: cell hyperlinks must be recoverable, not dropped —
/// calamine 0.36 exposes them via `hyperlinks_by_sheet_name`, superseding the
/// "not accessible through the crate" limitation this module used to document.
#[test]
fn should_record_sheet_hyperlinks_in_workbook_metadata() {
    let sheet1_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
       xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <dimension ref="A1"/>
  <sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Visit</t></is></c></row></sheetData>
  <hyperlinks><hyperlink ref="A1" r:id="rId1"/></hyperlinks>
</worksheet>"#;
    let sheet1_rels = br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1"
Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink"
Target="https://example.com/" TargetMode="External"/>
</Relationships>"#;

    let bytes = make_xlsx(
        r#"<sheets><sheet name="Links" sheetId="1" r:id="rId1"/></sheets>"#,
        WORKSHEET_REL,
        &[
            ("xl/worksheets/sheet1.xml", sheet1_xml.to_vec()),
            ("xl/worksheets/_rels/sheet1.xml.rels", sheet1_rels.to_vec()),
        ],
    );

    let (workbook, _warnings) = read_excel_bytes(&bytes, ".xlsx", &test_limits(10_000)).expect("workbook must parse");

    assert_eq!(
        workbook.metadata.get("hyperlinks_Links").map(String::as_str),
        Some("A1=https://example.com/")
    );
}

/// xberg-io/xberg#89: workbook-level defined names must be recoverable.
#[test]
fn should_record_defined_names_in_workbook_metadata() {
    let sheet1_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <dimension ref="A1"/>
  <sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Value</t></is></c></row></sheetData>
</worksheet>"#;

    let bytes = make_xlsx(
        r#"<sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets><definedNames><definedName name="MyRange">Sheet1!$A$1</definedName></definedNames>"#,
        WORKSHEET_REL,
        &[("xl/worksheets/sheet1.xml", sheet1_xml.to_vec())],
    );

    let (workbook, _warnings) = read_excel_bytes(&bytes, ".xlsx", &test_limits(10_000)).expect("workbook must parse");

    assert_eq!(
        workbook.metadata.get("defined_names").map(String::as_str),
        Some("MyRange=Sheet1!$A$1")
    );
}

/// xberg-io/xberg#89: a `<comment>` element's rich-text runs must be
/// concatenated into one string, keyed by cell reference.
#[test]
fn should_parse_comment_text_and_cell_ref_from_comments_xml() {
    let xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<comments xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <authors><author>Alice</author></authors>
  <commentList>
<comment ref="B2" authorId="0"><text><r><t>Needs review</t></r></text></comment>
  </commentList>
</comments>"#;

    let entries = parse_comments_xml(xml).expect("comments.xml must parse");
    assert_eq!(entries, vec!["B2: Needs review".to_string()]);
}

/// xberg-io/xberg#89: comments must be surfaced end-to-end through
/// `read_excel_bytes`, not just parsed in isolation.
#[test]
fn should_surface_comments_in_full_xlsx_extraction() {
    let sheet1_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <dimension ref="A1"/>
  <sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Value</t></is></c></row></sheetData>
</worksheet>"#;
    let comments_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<comments xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <authors><author>Alice</author></authors>
  <commentList>
<comment ref="A1" authorId="0"><text><r><t>Check this</t></r></text></comment>
  </commentList>
</comments>"#;

    let bytes = make_xlsx(
        r#"<sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets>"#,
        WORKSHEET_REL,
        &[
            ("xl/worksheets/sheet1.xml", sheet1_xml.to_vec()),
            ("xl/comments1.xml", comments_xml.to_vec()),
        ],
    );

    let (workbook, _warnings) = read_excel_bytes(&bytes, ".xlsx", &test_limits(10_000)).expect("workbook must parse");

    assert_eq!(
        workbook.metadata.get("comments").map(String::as_str),
        Some("A1: Check this")
    );
}

/// Sibling of `test_revisions_read_rejects_an_oversized_member` for the `xl/comments*.xml`
/// read path: a part over the configured limit is an error, not a truncated read.
#[test]
fn test_comments_read_rejects_an_oversized_member() {
    let xml = format!(
        "<comments xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"><!--{}--></comments>",
        "x".repeat(64)
    );

    let mut buffer = Vec::new();
    {
        use std::io::Write as _;
        let mut zip = zip::ZipWriter::new(Cursor::new(&mut buffer));
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        zip.start_file("xl/comments1.xml", opts).unwrap();
        zip.write_all(xml.as_bytes()).unwrap();
        zip.finish().unwrap();
    }

    let limits = SecurityLimits {
        max_content_size: 64,
        ..Default::default()
    };
    let mut package = crate::extraction::package::Package::open(Cursor::new(buffer.as_slice()), &limits).unwrap();
    let error = package_metadata::extract_xlsx_comments_from_archive(&mut package, &Default::default()).unwrap_err();

    assert!(matches!(error, XbergError::Security { .. }), "{error:?}");
}

/// xberg-io/xberg#103: `process_named_sheets` (the xls/xlsb/ods worksheet-range
/// loop shared via `process_workbook`) must warn on a sheet name the backend
/// cannot resolve, instead of silently dropping it. Uses a real on-disk `.xls`
/// fixture plus one name that does not exist in it, so the `Err` this exercises
/// is genuine `calamine::Reader::worksheet_range` behavior, not test-only
/// scaffolding.
#[test]
fn should_warn_when_named_sheet_range_cannot_be_read() {
    let fixture_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test_documents/xls/test_excel.xls");
    let Ok(bytes) = std::fs::read(&fixture_path) else {
        eprintln!("skipping: fixture not present at {fixture_path:?}");
        return;
    };

    let mut workbook =
        calamine::Xls::new(Cursor::new(bytes.as_slice())).expect("fixture must parse as a valid XLS workbook");
    let real_names = Reader::sheet_names(&workbook);
    assert!(!real_names.is_empty(), "fixture must have at least one real sheet");

    let mut names = real_names.clone();
    names.push("Definitely-Not-A-Real-Sheet".to_owned());

    let mut warnings = Vec::new();
    let (sheets, _extra_metadata) = process_named_sheets(
        &mut workbook,
        &names,
        &mut warnings,
        &SkippedSheets::default(),
        SpreadsheetOptions::default(),
        None,
        &mut FinalViewBudget::new(SecurityLimits::default().max_content_size),
    )
    .expect("sheet processing succeeds");

    assert_eq!(
        sheets.len(),
        real_names.len(),
        "only the real sheets should be processed"
    );
    assert_eq!(
        warnings.len(),
        1,
        "expected exactly one warning for the unresolvable sheet name, got: {warnings:?}"
    );
    assert_eq!(warnings[0].source, "excel");
    assert!(
        warnings[0].message.contains("Definitely-Not-A-Real-Sheet"),
        "warning must name the failed sheet: {}",
        warnings[0].message
    );
}

#[test]
fn should_truncate_xlsx_before_reading_cells_after_an_oversized_box_gh2296() {
    let bytes = make_xlsx_with_worksheet(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
        <sheetData><row r="1"><c r="A1"><v>1</v></c></row>
        <row r="2"><c r="E2"><v>2</v></c><c r="INVALID"><v>3</v></c></row></sheetData>
        </worksheet>"#,
    );
    let limits = SecurityLimits {
        max_table_cells: 8,
        ..Default::default()
    };
    let workbook = assert_sheet_truncated_for_cell_limit(read_excel_bytes(&bytes, ".xlsx", &limits), "Sheet1", 8, 1);
    assert_eq!(
        workbook.sheets[0].table_cells.as_ref().unwrap(),
        &[vec!["1".to_string()]]
    );
}

#[test]
fn should_keep_retained_prefix_formats_when_a_discarded_cell_is_unreadable() {
    let sheet_xml = r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
        <sheetData><row r="1"><c r="A1" s="1"><v>0.125</v></c></row>
        <row r="2"><c r="E2"><v>2</v></c><c r="INVALID"><v>3</v></c></row></sheetData>
        </worksheet>"#;
    let styles_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <numFmts count="1"><numFmt numFmtId="164" formatCode="0.0%"/></numFmts>
  <fonts count="1"><font/></fonts>
  <fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills>
  <borders count="1"><border/></borders>
  <cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>
  <cellXfs count="2">
    <xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/>
    <xf numFmtId="164" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/>
  </cellXfs>
</styleSheet>"#;
    let bytes = make_xlsx(
        r#"<sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets>"#,
        WORKSHEET_REL,
        &[
            ("xl/worksheets/sheet1.xml", sheet_xml.as_bytes().to_vec()),
            ("xl/styles.xml", styles_xml.as_bytes().to_vec()),
        ],
    );
    let limits = SecurityLimits {
        max_table_cells: 8,
        ..Default::default()
    };

    let (workbook, _warnings) = read_excel_bytes_with_options(
        &bytes,
        ".xlsx",
        &limits,
        SpreadsheetOptions {
            final_view: true,
            ..Default::default()
        },
    )
    .expect("a truncated sheet must still extract");

    assert_eq!(
        workbook.sheets[0].table_cells.as_ref().unwrap(),
        &[vec!["12.5%".to_string()]],
        "the retained cell keeps its format even though the discarded suffix is unreadable"
    );
}

#[test]
fn should_filter_hidden_rows_from_a_truncated_final_view_sheet() {
    let bytes = make_xlsx_with_worksheet(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
        <dimension ref="A1:A3"/>
        <sheetData>
        <row r="1"><c r="A1" t="inlineStr"><is><t>header</t></is></c></row>
        <row r="2" hidden="true"><c r="A2" t="inlineStr"><is><t>secret</t></is></c></row>
        <row r="3"><c r="A3" t="inlineStr"><is><t>tail</t></is></c></row>
        </sheetData></worksheet>"#,
    );
    let limits = SecurityLimits {
        max_table_cells: 2,
        ..Default::default()
    };
    // The same truncated read without final view proves the hidden row really is kept there,
    // so the assertion below exercises the filter rather than an untruncated sheet.
    let (raw, _) = read_excel_bytes_with_options(&bytes, ".xlsx", &limits, SpreadsheetOptions::default())
        .expect("the control read must extract");
    assert_eq!(
        raw.sheets[0].table_cells.as_ref().unwrap(),
        &[vec!["header".to_string()], vec!["secret".to_string()]]
    );

    let (workbook, warnings) = read_excel_bytes_with_options(
        &bytes,
        ".xlsx",
        &limits,
        SpreadsheetOptions {
            final_view: true,
            ..Default::default()
        },
    )
    .expect("a truncated sheet must still extract");

    assert_eq!(
        workbook.sheets[0].table_cells.as_ref().unwrap(),
        &[vec!["header".to_string()]],
        "the hidden kept row must be filtered, not shown"
    );
    assert!(
        warnings
            .iter()
            .any(|warning| warning.message.contains("was truncated to its first 2 rows")),
        "{warnings:?}"
    );
}

#[test]
fn should_read_final_view_visibility_when_the_container_exceeds_the_archive_budget() {
    let sheet_xml = r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
        <sheetData>
        <row r="1"><c r="A1" t="inlineStr"><is><t>header</t></is></c></row>
        <row r="2" hidden="true"><c r="A2" t="inlineStr"><is><t>secret</t></is></c></row>
        </sheetData></worksheet>"#;
    // Long-named empty members push the ZIP container over the budget while the
    // uncompressed payload stays under it.
    let filler_names: Vec<String> = (0..20)
        .map(|index| format!("xl/padding/{}_{index}.xml", "a".repeat(90)))
        .collect();
    let mut parts: Vec<(&str, Vec<u8>)> = vec![("xl/worksheets/sheet1.xml", sheet_xml.as_bytes().to_vec())];
    for name in &filler_names {
        parts.push((name.as_str(), Vec::new()));
    }
    let bytes = make_xlsx(
        r#"<sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets>"#,
        WORKSHEET_REL,
        &parts,
    );
    assert!(
        bytes.len() > 4096,
        "the fixture must exceed the archive budget: {} bytes",
        bytes.len()
    );
    let limits = SecurityLimits {
        max_archive_size: 4096,
        ..Default::default()
    };

    let (workbook, warnings) = read_excel_bytes_with_options(
        &bytes,
        ".xlsx",
        &limits,
        SpreadsheetOptions {
            final_view: true,
            ..Default::default()
        },
    )
    .expect("the workbook must extract");

    assert_eq!(
        workbook.sheets[0].table_cells.as_ref().unwrap(),
        &[vec!["header".to_string()]],
        "visibility must come from the validated archive, not a byte prefix"
    );
    assert!(
        !warnings.iter().any(|warning| warning.source == "excel_final_view"),
        "the visible ZIP must not report an unreadable visibility pass: {warnings:?}"
    );
}

#[test]
fn should_apply_the_default_xlsx_number_format_outside_the_styled_range() {
    let sheet_xml = r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
        <sheetData><row r="1"><c r="A1"><v>12.5</v></c></row></sheetData>
        </worksheet>"#;
    let styles = styles_with_format(
        "0.00",
        r#"<xf numFmtId="164" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/>"#,
    );
    let bytes = make_xlsx(
        r#"<sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets>"#,
        WORKSHEET_REL,
        &[
            ("xl/worksheets/sheet1.xml", sheet_xml.as_bytes().to_vec()),
            ("xl/styles.xml", styles.into_bytes()),
        ],
    );

    let (workbook, _warnings) = read_excel_bytes_with_options(
        &bytes,
        ".xlsx",
        &SecurityLimits::default(),
        SpreadsheetOptions {
            final_view: true,
            ..Default::default()
        },
    )
    .expect("the workbook must extract");

    assert_eq!(
        workbook.sheets[0].table_cells.as_ref().unwrap(),
        &[vec!["12.50".to_string()]],
        "an unstyled cell still uses style 0's saved number format"
    );
}

#[test]
fn should_not_charge_a_hidden_sheets_text_against_visible_sheets() {
    let format = format!("0&quot;{}&quot;", "A".repeat(200));
    let hidden = r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
        <sheetData><row r="1"><c r="A1" s="1"><v>2</v></c></row></sheetData>
        </worksheet>"#;
    let visible = format!(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
        <sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>{}</t></is></c></row></sheetData>
        </worksheet>"#,
        "x".repeat(201)
    );
    let styles = styles_with_format(
        &format,
        r#"<xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="164" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/>"#,
    );
    let bytes = make_xlsx(
        r#"<sheets><sheet name="Hidden" sheetId="1" state="hidden" r:id="rId1"/><sheet name="Visible" sheetId="2" r:id="rId2"/></sheets>"#,
        &format!(
            "{WORKSHEET_REL}\
             <Relationship Id=\"rId2\" \
             Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" \
             Target=\"worksheets/sheet2.xml\"/>"
        ),
        &[
            ("xl/worksheets/sheet1.xml", hidden.as_bytes().to_vec()),
            ("xl/worksheets/sheet2.xml", visible.into_bytes()),
            ("xl/styles.xml", styles.into_bytes()),
        ],
    );
    let limits = SecurityLimits {
        max_content_size: 401,
        ..Default::default()
    };

    let (workbook, _warnings) = read_excel_bytes_with_options(
        &bytes,
        ".xlsx",
        &limits,
        SpreadsheetOptions {
            final_view: true,
            ..Default::default()
        },
    )
    .expect("the visible sheet must still extract");

    assert_eq!(workbook.sheets.len(), 1, "only the visible sheet is returned");
    assert_eq!(workbook.sheets[0].name, "Visible");
    assert_eq!(
        workbook.sheets[0].table_cells.as_ref().unwrap(),
        &[vec!["x".repeat(201)]],
        "the hidden sheet's rendered text must not consume the visible sheet's allowance"
    );
}
#[test]
fn should_restore_a_failed_sheets_text_charge() {
    let format = format!("0&quot;{}&quot;", "A".repeat(200));
    let first = r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
        <sheetData><row r="1"><c r="A1" s="1"><v>2</v></c><c r="B1" s="1"><v>3</v></c></row></sheetData>
        </worksheet>"#;
    let second = format!(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
        <sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>{}</t></is></c></row></sheetData>
        </worksheet>"#,
        "y".repeat(300)
    );
    let styles = styles_with_format(
        &format,
        r#"<xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="164" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/>"#,
    );
    let bytes = make_xlsx(
        r#"<sheets><sheet name="First" sheetId="1" r:id="rId1"/><sheet name="Second" sheetId="2" r:id="rId2"/></sheets>"#,
        &format!(
            "{WORKSHEET_REL}\
             <Relationship Id=\"rId2\" \
             Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" \
             Target=\"worksheets/sheet2.xml\"/>"
        ),
        &[
            ("xl/worksheets/sheet1.xml", first.as_bytes().to_vec()),
            ("xl/worksheets/sheet2.xml", second.into_bytes()),
            ("xl/styles.xml", styles.into_bytes()),
        ],
    );
    let limits = SecurityLimits {
        max_content_size: 401,
        ..Default::default()
    };

    let (workbook, warnings) = read_excel_bytes_with_options(
        &bytes,
        ".xlsx",
        &limits,
        SpreadsheetOptions {
            final_view: true,
            ..Default::default()
        },
    )
    .expect("a failed sheet must not abort the workbook");

    assert_eq!(workbook.sheets.len(), 1, "only the second sheet fits");
    assert_eq!(workbook.sheets[0].name, "Second");
    assert_eq!(
        workbook.sheets[0].table_cells.as_ref().unwrap(),
        &[vec!["y".repeat(300)]],
        "the failed sheet's text charge must not consume the next sheet's allowance"
    );
    assert!(
        warnings
            .iter()
            .any(|warning| warning.message.contains("Sheet 'First' could not be processed")),
        "{warnings:?}"
    );
}
#[test]
fn should_keep_truncated_formula_metadata_when_final_view_rendering_fails() {
    let format = format!("0&quot;{}&quot;", "A".repeat(200));
    let sheet_xml = r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
        <sheetData>
        <row r="1"><c r="A1" s="1"><f>1+1</f><v>2</v></c><c r="B1" s="1"><v>7</v></c></row>
        <row r="2"><c r="A2"><v>8</v></c><c r="B2"><v>9</v></c></row>
        </sheetData></worksheet>"#;
    let styles = styles_with_format(
        &format,
        r#"<xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="164" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/>"#,
    );
    let bytes = make_xlsx(
        r#"<sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets>"#,
        WORKSHEET_REL,
        &[
            ("xl/worksheets/sheet1.xml", sheet_xml.as_bytes().to_vec()),
            ("xl/styles.xml", styles.into_bytes()),
        ],
    );
    let limits = SecurityLimits {
        max_table_cells: 2,
        max_content_size: 401,
        ..Default::default()
    };

    let (workbook, warnings) = read_excel_bytes_with_options(
        &bytes,
        ".xlsx",
        &limits,
        SpreadsheetOptions {
            final_view: true,
            ..Default::default()
        },
    )
    .expect("a render failure must not abort the workbook");

    assert!(workbook.sheets.is_empty(), "the truncated sheet is skipped");
    assert_eq!(
        workbook.metadata.get("formulas_Sheet1").map(String::as_str),
        Some("A1=1+1"),
        "formula metadata from the kept prefix survives the render failure"
    );
    assert!(
        warnings
            .iter()
            .any(|warning| warning.message.contains("Sheet 'Sheet1' could not be processed")),
        "{warnings:?}"
    );
}
/// An XLSX sheet that tripped `max_table_cells` after its leading rows keeps only those rows, with a
/// warning naming the kept row count.
fn assert_sheet_truncated_for_cell_limit(
    result: Result<ExcelReadResult>,
    sheet: &str,
    max: usize,
    kept: usize,
) -> ExcelWorkbook {
    let (workbook, warnings) = result.expect("a sheet over the table-cell limit must degrade, not fail");
    assert_eq!(workbook.sheets.len(), 1);
    assert_eq!(workbook.sheets[0].name, sheet);
    assert!(workbook.sheets[0].row_count <= kept, "{:?}", workbook.sheets[0]);
    let unit = if kept == 1 { "row" } else { "rows" };
    let expected = format!("Sheet '{sheet}' was truncated to its first {kept} {unit}:");
    let limit = format!("`security_limits.max_table_cells` is {max}");
    assert!(
        warnings
            .iter()
            .any(|warning| warning.message.contains(&expected) && warning.message.contains(&limit)),
        "{warnings:?}"
    );
    workbook
}

/// A sheet that tripped `max_table_cells` comes back empty with a warning naming it, never as an error.
pub(super) fn assert_sheet_skipped_for_cell_limit(result: Result<ExcelReadResult>, sheet: &str, max: usize) {
    let (workbook, warnings) = result.expect("a sheet over the table-cell limit must degrade, not fail");
    assert_eq!(
        workbook.sheets.len(),
        1,
        "the workbook's only sheet stays as a placeholder"
    );
    assert_eq!(workbook.sheets[0].name, sheet);
    assert!(workbook.sheets.iter().all(|candidate| candidate.table_cells.is_none()));
    let expected = format!("Sheet '{sheet}' was skipped");
    let limit = format!("`security_limits.max_table_cells` is {max}");
    assert!(
        warnings
            .iter()
            .any(|warning| warning.message.contains(&expected) && warning.message.contains(&limit)),
        "{warnings:?}"
    );
}

fn inline_string_sheet(rows: usize, cols: usize, prefix: &str) -> Vec<u8> {
    let mut xml = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#,
    );
    for row in 0..rows {
        xml.push_str(&format!(r#"<row r="{}">"#, row + 1));
        for col in 0..cols {
            let column = (b'A' + col as u8) as char;
            xml.push_str(&format!(
                r#"<c r="{column}{}" t="inlineStr"><is><t>{prefix}{row}{col}</t></is></c>"#,
                row + 1
            ));
        }
        xml.push_str("</row>");
    }
    xml.push_str("</sheetData></worksheet>");
    xml.into_bytes()
}

fn three_sheet_workbook() -> Vec<u8> {
    const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet";
    make_xlsx(
        r#"<sheets><sheet name="Small" sheetId="1" r:id="rId1"/><sheet name="Big" sheetId="2" r:id="rId2"/><sheet name="Tail" sheetId="3" r:id="rId3"/></sheets>"#,
        &format!(
            r#"<Relationship Id="rId1" Type="{REL}" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="{REL}" Target="worksheets/sheet2.xml"/><Relationship Id="rId3" Type="{REL}" Target="worksheets/sheet3.xml"/>"#
        ),
        &[
            ("xl/worksheets/sheet1.xml", inline_string_sheet(2, 2, "s")),
            ("xl/worksheets/sheet2.xml", inline_string_sheet(5, 5, "b")),
            ("xl/worksheets/sheet3.xml", inline_string_sheet(1, 2, "t")),
        ],
    )
}

fn inline_string_grid(rows: &[&[&str]]) -> Vec<u8> {
    let mut xml = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#,
    );
    for (row_index, row) in rows.iter().enumerate() {
        xml.push_str(&format!(r#"<row r="{}">"#, row_index + 1));
        for (col_index, text) in row.iter().enumerate() {
            let column = (b'A' + col_index as u8) as char;
            xml.push_str(&format!(
                r#"<c r="{column}{}" t="inlineStr"><is><t>{text}</t></is></c>"#,
                row_index + 1
            ));
        }
        xml.push_str("</row>");
    }
    xml.push_str("</sheetData></worksheet>");
    xml.into_bytes()
}

fn issue_4808_workbook(order: [&str; 3], readings_rows: usize) -> Vec<u8> {
    const WORKSHEET_REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet";
    let parts = [
        ("Readings", inline_string_sheet(readings_rows, 10, "n")),
        (
            "Stations",
            inline_string_grid(&[
                &["Station", "Keeper"],
                &["North pier", "Lighthouse crew"],
                &["South quay", "Ferry office"],
            ]),
        ),
        (
            "Notes",
            inline_string_grid(&[
                &["Note"],
                &["Replace the tide gauge before winter"],
                &["Calibrate the barometer every quarter"],
            ]),
        ),
    ];
    let mut sheets = String::from("<sheets>");
    let mut relationships = String::new();
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    for (position, name) in order.iter().copied().enumerate() {
        let number = position + 1;
        sheets.push_str(&format!(
            r#"<sheet name="{name}" sheetId="{number}" r:id="rId{number}"/>"#
        ));
        relationships.push_str(&format!(
            r#"<Relationship Id="rId{number}" Type="{WORKSHEET_REL}" Target="worksheets/sheet{number}.xml"/>"#
        ));
        let xml = parts.iter().find(|(part, _)| *part == name).unwrap().1.clone();
        files.push((format!("xl/worksheets/sheet{number}.xml"), xml));
    }
    sheets.push_str("</sheets>");
    let file_refs: Vec<(&str, Vec<u8>)> = files.iter().map(|(path, xml)| (path.as_str(), xml.clone())).collect();
    make_xlsx(&sheets, &relationships, &file_refs)
}

fn workbook_from_sheet_parts(parts: &[(&str, Vec<u8>)]) -> Vec<u8> {
    const WORKSHEET_REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet";
    let mut sheets = String::from("<sheets>");
    let mut relationships = String::new();
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    for (position, (name, xml)) in parts.iter().enumerate() {
        let number = position + 1;
        sheets.push_str(&format!(
            r#"<sheet name="{name}" sheetId="{number}" r:id="rId{number}"/>"#
        ));
        relationships.push_str(&format!(
            r#"<Relationship Id="rId{number}" Type="{WORKSHEET_REL}" Target="worksheets/sheet{number}.xml"/>"#
        ));
        files.push((format!("xl/worksheets/sheet{number}.xml"), xml.clone()));
    }
    sheets.push_str("</sheets>");
    let file_refs: Vec<(&str, Vec<u8>)> = files.iter().map(|(path, xml)| (path.as_str(), xml.clone())).collect();
    make_xlsx(&sheets, &relationships, &file_refs)
}

#[test]
fn should_validate_a_workbook_that_fits_in_one_read_per_sheet() {
    super::table_budget::take_sheet_reads();
    let (workbook, warnings) = read_excel_bytes(&three_sheet_workbook(), ".xlsx", &SecurityLimits::default())
        .expect("a workbook within the limits must extract");

    assert_eq!(super::table_budget::take_sheet_reads(), ["Small", "Big", "Tail"]);
    assert_eq!(kept_rows(&workbook), [2, 5, 1], "{warnings:?}");
}

#[test]
fn should_validate_a_workbook_over_the_table_budget_in_two_reads_per_sheet() {
    let limits = SecurityLimits {
        max_table_cells: 10,
        ..Default::default()
    };
    super::table_budget::take_sheet_reads();
    let (workbook, warnings) = read_excel_bytes(&three_sheet_workbook(), ".xlsx", &limits)
        .expect("a workbook over the cell limit must degrade, not fail");

    assert_eq!(
        super::table_budget::take_sheet_reads(),
        ["Small", "Big", "Tail", "Small", "Big", "Tail"]
    );
    assert_eq!(kept_rows(&workbook), [2, 0, 1], "{warnings:?}");
}

#[test]
fn should_still_reject_sheets_whose_text_only_together_exceeds_the_content_limit() {
    use calamine::Reader;

    // The sheets hold 12, 75 and 6 bytes of text.
    let limits = SecurityLimits {
        max_content_size: 80,
        ..Default::default()
    };
    let mut workbook = calamine::Xlsx::new(Cursor::new(three_sheet_workbook())).unwrap();
    super::table_budget::take_sheet_reads();
    let result = super::table_budget::validate_xlsx(&mut workbook, &limits);

    assert!(matches!(result, Err(crate::XbergError::Security { .. })), "{result:?}");
    assert_eq!(
        super::table_budget::take_sheet_reads(),
        ["Small", "Big", "Tail", "Small", "Big", "Small", "Big"]
    );
}

#[test]
fn should_keep_whole_sheets_that_fit_before_truncating_a_large_sheet_gh3417_gh4808() {
    let limits = SecurityLimits {
        max_table_cells: 10,
        ..Default::default()
    };
    let (workbook, warnings) = read_excel_bytes(&three_sheet_workbook(), ".xlsx", &limits)
        .expect("a workbook over the cell limit must degrade, not fail");

    let names: Vec<&str> = workbook.sheets.iter().map(|sheet| sheet.name.as_str()).collect();
    assert_eq!(names, ["Small", "Big", "Tail"]);
    assert_eq!(
        workbook.sheets[0].table_cells.as_ref().unwrap(),
        &[
            vec!["s00".to_string(), "s01".to_string()],
            vec!["s10".to_string(), "s11".to_string()]
        ]
    );
    // Small (4) and Tail (2) fit whole, leaving 4 cells; Big's first row needs 5, so it is skipped.
    assert!(workbook.sheets[1].table_cells.is_none());
    assert_eq!(
        workbook.sheets[2].table_cells.as_ref().unwrap(),
        &[vec!["t00".to_string(), "t01".to_string()]]
    );
    let budget: Vec<&str> = warnings
        .iter()
        .filter(|warning| warning.message.contains("`security_limits.max_table_cells` is 10"))
        .map(|warning| warning.message.as_ref())
        .collect();
    assert_eq!(budget.len(), 1, "{warnings:?}");
    assert!(budget[0].contains("Sheet 'Big' was skipped"), "{}", budget[0]);
}

#[test]
fn should_keep_short_sheets_when_a_long_sheet_comes_first_gh4808() {
    let limits = SecurityLimits {
        max_table_cells: 100,
        ..Default::default()
    };
    for order in [["Readings", "Stations", "Notes"], ["Stations", "Notes", "Readings"]] {
        let (workbook, warnings) = read_excel_bytes(&issue_4808_workbook(order, 12), ".xlsx", &limits)
            .expect("a long sheet over the cell limit must degrade, not fail");
        let names: Vec<&str> = workbook.sheets.iter().map(|sheet| sheet.name.as_str()).collect();
        assert_eq!(names, order);
        for phrase in ["Lighthouse crew", "Ferry office", "tide gauge", "barometer"] {
            assert!(
                workbook.sheets.iter().any(|sheet| sheet.markdown.contains(phrase)),
                "{order:?}: missing {phrase}: {warnings:?}"
            );
        }
        let readings = workbook.sheets.iter().find(|sheet| sheet.name == "Readings").unwrap();
        assert_eq!(readings.table_cells.as_ref().unwrap().len(), 9, "{order:?}");
        let used_cells: usize = workbook
            .sheets
            .iter()
            .filter_map(|sheet| sheet.table_cells.as_ref())
            .map(|cells| cells.len() * cells.first().map_or(0, Vec::len))
            .sum();
        assert_eq!(used_cells, 99, "{order:?}");
        assert_eq!(
            warnings
                .iter()
                .filter(|warning| warning
                    .message
                    .contains("Sheet 'Readings' was truncated to its first 9 rows"))
                .count(),
            1,
            "{order:?}: {warnings:?}"
        );
        assert!(
            !warnings.iter().any(|warning| warning.message.contains("was skipped")),
            "{order:?}: {warnings:?}"
        );
    }
}

#[test]
fn should_keep_the_whole_workbook_under_the_table_budget_gh4808() {
    let limits = SecurityLimits {
        max_table_cells: 100,
        ..Default::default()
    };
    let (workbook, warnings) = read_excel_bytes(
        &issue_4808_workbook(["Readings", "Stations", "Notes"], 9),
        ".xlsx",
        &limits,
    )
    .expect("a workbook under the cell limit must extract whole");
    let names: Vec<&str> = workbook.sheets.iter().map(|sheet| sheet.name.as_str()).collect();
    assert_eq!(names, ["Readings", "Stations", "Notes"]);
    assert_eq!(workbook.sheets[0].table_cells.as_ref().unwrap().len(), 9);
    for phrase in ["Lighthouse crew", "Ferry office", "tide gauge", "barometer"] {
        assert!(
            workbook.sheets.iter().any(|sheet| sheet.markdown.contains(phrase)),
            "missing {phrase}: {warnings:?}"
        );
    }
    assert!(
        !warnings
            .iter()
            .any(|warning| warning.message.contains("max_table_cells") || warning.message.contains("was truncated")),
        "{warnings:?}"
    );
}

#[test]
fn should_fall_back_to_sequential_order_when_measurement_exceeds_max_iterations_gh4808() {
    let limits = SecurityLimits {
        max_table_cells: 100,
        max_iterations: 110,
        ..Default::default()
    };
    let (workbook, warnings) = read_excel_bytes(
        &issue_4808_workbook(["Readings", "Stations", "Notes"], 12),
        ".xlsx",
        &limits,
    )
    .expect("a measurement that does not fit max_iterations must fall back, not fail");
    assert_eq!(workbook.sheets[0].table_cells.as_ref().unwrap().len(), 10);
    assert!(workbook.sheets[1].table_cells.is_none());
    assert!(workbook.sheets[2].table_cells.is_none());
    for expected in [
        "Sheet 'Readings' was truncated to its first 10 rows",
        "Sheet 'Stations' was skipped",
        "Sheet 'Notes' was skipped",
    ] {
        assert!(
            warnings.iter().any(|warning| warning.message.contains(expected)),
            "{expected}: {warnings:?}"
        );
    }
}

#[test]
fn should_stop_measuring_an_oversized_sheet_within_the_iteration_budget_gh4808() {
    let bytes = workbook_from_sheet_parts(&[
        ("Long", inline_string_sheet(10, 10, "n")),
        ("Short", inline_string_grid(&[&["kept text"]])),
    ]);
    let limits = SecurityLimits {
        max_table_cells: 10,
        max_iterations: 30,
        ..Default::default()
    };
    let (workbook, warnings) =
        read_excel_bytes(&bytes, ".xlsx", &limits).expect("measurement must stop at the cell budget");
    assert!(workbook.sheets[0].table_cells.is_none(), "{warnings:?}");
    assert_eq!(
        workbook.sheets[1].table_cells.as_ref().unwrap(),
        &[vec!["kept text".to_string()]]
    );
    assert!(
        warnings
            .iter()
            .any(|warning| warning.message.contains("Sheet 'Long' was skipped")),
        "{warnings:?}"
    );
}

/// `long` sheets of 120 cells each, then one more sheet.
fn long_sheets_then(long: usize, name: &str, last: Vec<u8>) -> Vec<u8> {
    let names: Vec<String> = (1..=long).map(|number| format!("Long{number}")).collect();
    let mut parts: Vec<(&str, Vec<u8>)> = names
        .iter()
        .map(|name| (name.as_str(), inline_string_sheet(12, 10, "n")))
        .collect();
    parts.push((name, last));
    workbook_from_sheet_parts(&parts)
}

fn kept_rows(workbook: &ExcelWorkbook) -> Vec<usize> {
    workbook
        .sheets
        .iter()
        .map(|sheet| sheet.table_cells.as_ref().map_or(0, Vec::len))
        .collect()
}

#[test]
fn should_keep_a_short_sheet_after_sheets_far_over_the_table_budget_gh4837() {
    // ~keep At 100 cells every long sheet is over the limit. At 150 each one fits.
    for (max_table_cells, rows) in [(100, [9, 0, 0, 0, 1]), (150, [12, 2, 0, 0, 1])] {
        let limits = SecurityLimits {
            max_table_cells,
            ..Default::default()
        };
        let bytes = long_sheets_then(4, "Short", inline_string_grid(&[&["Ferry office", "tide gauge"]]));
        let (workbook, warnings) =
            read_excel_bytes(&bytes, ".xlsx", &limits).expect("a workbook over the cell limit must degrade, not fail");
        let names: Vec<&str> = workbook.sheets.iter().map(|sheet| sheet.name.as_str()).collect();
        assert_eq!(names, ["Long1", "Long2", "Long3", "Long4", "Short"]);
        assert_eq!(kept_rows(&workbook), rows, "{max_table_cells}: {warnings:?}");
        assert_eq!(
            workbook.sheets[4].table_cells.as_ref().unwrap(),
            &[vec!["Ferry office".to_string(), "tide gauge".to_string()]]
        );
    }
}

#[test]
fn should_read_only_a_share_of_each_sheet_once_the_measuring_is_far_over_the_table_budget_gh4837() {
    let limits = SecurityLimits {
        max_table_cells: 100,
        // ~keep Enough to read four sheets up to the limit and four up to their share, not eight up to the limit.
        max_iterations: 700,
        ..Default::default()
    };
    let bytes = long_sheets_then(8, "Short", inline_string_grid(&[&["Ferry office", "tide gauge"]]));
    let (workbook, warnings) =
        read_excel_bytes(&bytes, ".xlsx", &limits).expect("a workbook over the cell limit must degrade, not fail");
    assert_eq!(kept_rows(&workbook), [9, 0, 0, 0, 0, 0, 0, 0, 1], "{warnings:?}");
}

#[test]
fn should_not_plan_a_sheet_over_its_share_as_whole_gh4837() {
    let limits = SecurityLimits {
        max_table_cells: 100,
        ..Default::default()
    };
    // ~keep Five sheets give a share of 20 cells, and the last sheet holds 30.
    let bytes = long_sheets_then(4, "Middle", inline_string_sheet(3, 10, "m"));
    let (workbook, warnings) =
        read_excel_bytes(&bytes, ".xlsx", &limits).expect("a workbook over the cell limit must degrade, not fail");
    assert_eq!(kept_rows(&workbook), [10, 0, 0, 0, 0], "{warnings:?}");
}

#[test]
fn should_measure_every_sheet_up_to_the_limit_while_the_total_stays_near_the_table_budget_gh4837() {
    let limits = SecurityLimits {
        max_table_cells: 100,
        ..Default::default()
    };
    // ~keep The 60 cells of the second sheet are more than half of the limit and still stay whole.
    let bytes = long_sheets_then(1, "Middle", inline_string_sheet(6, 10, "m"));
    let (workbook, warnings) =
        read_excel_bytes(&bytes, ".xlsx", &limits).expect("a workbook over the cell limit must degrade, not fail");
    assert_eq!(kept_rows(&workbook), [4, 6], "{warnings:?}");
}

#[test]
fn should_share_iteration_budget_between_measurement_and_fair_preflight_gh4808() {
    let bytes = workbook_from_sheet_parts(&[
        ("Long", inline_string_sheet(10, 10, "n")),
        ("Short", inline_string_grid(&[&["kept text"]])),
    ]);
    let limits = SecurityLimits {
        max_table_cells: 10,
        max_iterations: 18,
        ..Default::default()
    };
    let (workbook, warnings) = read_excel_bytes(&bytes, ".xlsx", &limits)
        .expect("a fair preflight without iterations left must fall back to the sequential result");
    let first_row: Vec<String> = (0..10).map(|col| format!("n0{col}")).collect();
    assert_eq!(workbook.sheets[0].table_cells.as_ref().unwrap(), &[first_row]);
    assert!(workbook.sheets[1].table_cells.is_none());
    for expected in [
        "Sheet 'Long' was truncated to its first 1 row",
        "Sheet 'Short' was skipped",
    ] {
        assert!(
            warnings.iter().any(|warning| warning.message.contains(expected)),
            "{expected}: {warnings:?}"
        );
    }
}

#[test]
fn should_measure_suppressed_formula_sheets_with_the_shared_formula_budget_gh4808() {
    let anchor_formula = format!("{}1", "1+".repeat(2500));
    let later_formula = format!("{}1", "1+".repeat(2000));
    let anchor = format!(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>
        <row r="1"><c r="A1"><v>1</v></c><c r="B1"><f>{anchor_formula}</f></c></row>
        </sheetData></worksheet>"#
    );
    let later = format!(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>
        <row r="1"><c r="A1"><v>1</v></c><c r="B1"><f>{later_formula}</f></c></row>
        <row r="2"><c r="B2"><f>{later_formula}</f></c></row>
        <row r="3"><c r="A3" t="inlineStr"><is><t>kept</t></is></c></row>
        </sheetData></worksheet>"#
    );
    let bytes = workbook_from_sheet_parts(&[
        ("Anchor", anchor.into_bytes()),
        ("Middle", inline_string_sheet(4, 2, "m")),
        ("Later", later.into_bytes()),
    ]);
    let limits = SecurityLimits {
        max_table_cells: 5,
        max_content_size: 8192,
        ..Default::default()
    };
    let (workbook, warnings) = read_excel_bytes(&bytes, ".xlsx", &limits).unwrap();

    let later_sheet = &workbook.sheets[2];
    assert_eq!(later_sheet.name, "Later");
    assert!(
        later_sheet
            .table_cells
            .as_ref()
            .is_some_and(|rows| rows.iter().flatten().any(|cell| cell == "kept")),
        "{warnings:?}"
    );
    assert!(
        !warnings.iter().any(|warning| {
            warning.message.contains("Sheet 'Later' was skipped")
                || warning.message.contains("Sheet 'Later' was truncated")
        }),
        "{warnings:?}"
    );
    assert!(
        warnings
            .iter()
            .any(|warning| warning.message.contains("Sheet 'Later'") && warning.message.contains("left empty")),
        "{warnings:?}"
    );
}

#[test]
fn should_keep_the_leading_rows_of_a_sheet_over_the_table_budget_gh3417() {
    let bytes = make_xlsx_with_worksheet(std::str::from_utf8(&inline_string_sheet(6, 3, "d")).unwrap());
    let limits = SecurityLimits {
        max_table_cells: 10,
        ..Default::default()
    };
    let (workbook, warnings) = read_excel_bytes(&bytes, ".xlsx", &limits).unwrap();

    assert_eq!(workbook.sheets.len(), 1);
    let sheet = &workbook.sheets[0];
    let expected: Vec<Vec<String>> = (0..3)
        .map(|row| (0..3).map(|col| format!("d{row}{col}")).collect())
        .collect();
    assert_eq!(sheet.table_cells.as_ref().unwrap(), &expected);
    assert_eq!((sheet.row_count, sheet.col_count), (3, 3));
    assert!(sheet.markdown.contains("d22"), "{}", sheet.markdown);
    assert!(!sheet.markdown.contains("d30"), "{}", sheet.markdown);
    let messages: Vec<&str> = warnings.iter().map(|warning| warning.message.as_ref()).collect();
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(
        messages[0].contains("Sheet 'Sheet1' was truncated to its first 3 rows:"),
        "{}",
        messages[0]
    );
    assert!(
        messages[0].contains("`security_limits.max_table_cells` is 10"),
        "{}",
        messages[0]
    );
}

#[test]
fn should_count_kept_rows_when_a_truncated_sheet_lists_rows_out_of_order_gh3417() {
    let bytes = make_xlsx_with_worksheet(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
        <sheetData><row r="5"><c r="A5"/></row><row r="1"><c r="A1"><v>1</v></c></row>
        <row r="10"><c r="A10"><v>2</v></c></row></sheetData></worksheet>"#,
    );
    let limits = SecurityLimits {
        max_table_cells: 1,
        ..Default::default()
    };

    let (workbook, warnings) = read_excel_bytes(&bytes, ".xlsx", &limits).expect("out-of-order rows must not fail");

    assert_eq!(workbook.sheets.len(), 1);
    let messages: Vec<&str> = warnings.iter().map(|warning| warning.message.as_ref()).collect();
    assert!(
        messages
            .iter()
            .any(|message| message.contains("Sheet 'Sheet1' was truncated to its first 1 row:")),
        "{messages:?}"
    );
}

#[test]
fn should_allow_the_exact_xlsx_table_budget_gh2296() {
    let bytes = make_xlsx_with_worksheet(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
        <sheetData><row r="1"><c r="A1"><v>1</v></c></row>
        <row r="2"><c r="B2"><v>2</v></c></row></sheetData></worksheet>"#,
    );
    let limits = SecurityLimits {
        max_table_cells: 4,
        ..Default::default()
    };
    let (workbook, _) = read_excel_bytes(&bytes, ".xlsx", &limits).unwrap();
    assert_eq!(workbook.sheets.len(), 1);
    assert_eq!(
        workbook.sheets[0].table_cells.as_ref().unwrap(),
        &[
            vec!["1".to_string(), String::new()],
            vec![String::new(), "2".to_string()]
        ]
    );
}

#[test]
fn should_budget_formula_only_xlsx_ranges_before_collecting_formulas_gh2296() {
    let bytes = make_xlsx_with_worksheet(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
        <sheetData><row r="1"><c r="A1"><f>1+1</f></c></row>
        <row r="2"><c r="E2"><f>2+2</f></c></row></sheetData></worksheet>"#,
    );
    let limits = SecurityLimits {
        max_table_cells: 8,
        ..Default::default()
    };
    let workbook = assert_sheet_truncated_for_cell_limit(read_excel_bytes(&bytes, ".xlsx", &limits), "Sheet1", 8, 1);
    assert_eq!(workbook.sheets[0].table_cells, Some(vec![vec!["=1+1".to_string()]]));
    assert_eq!(
        workbook.metadata.get("formulas_Sheet1").map(String::as_str),
        Some("A1=1+1"),
        "{:?}",
        workbook.metadata
    );
}

#[test]
fn should_apply_the_xlsx_preflight_to_file_inputs_and_addins_gh2296() {
    let bytes = make_xlsx_with_worksheet(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
        <sheetData><row r="1"><c r="A1"><v>1</v></c></row>
        <row r="2"><c r="E2"><v>2</v></c></row></sheetData></worksheet>"#,
    );
    let limits = SecurityLimits {
        max_table_cells: 8,
        ..Default::default()
    };
    let directory = tempfile::tempdir().unwrap();
    for extension in [".xlsx", ".xlsm", ".xltm", ".xlam"] {
        assert_sheet_truncated_for_cell_limit(read_excel_bytes(&bytes, extension, &limits), "Sheet1", 8, 1);
        let path = directory.path().join(format!("budget{extension}"));
        std::fs::write(&path, &bytes).unwrap();
        assert_sheet_truncated_for_cell_limit(read_excel_file(path.to_str().unwrap(), &limits), "Sheet1", 8, 1);
    }
}

/// A formula without a saved result is output as text, so it is charged with the values it
/// widens the table to (xberg-io/xberg#3442); the rows past the budget are dropped as for any cell.
#[test]
fn should_charge_a_disjoint_unavailable_xlsx_formula_to_the_table_budget_gh2296() {
    let bytes = make_xlsx_with_worksheet(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
        <sheetData><row r="1"><c r="A1"><v>1</v></c></row>
        <row r="6"><c r="F6"><f>2+2</f></c></row></sheetData></worksheet>"#,
    );
    let limits = SecurityLimits {
        max_table_cells: 1,
        ..Default::default()
    };
    let workbook = assert_sheet_truncated_for_cell_limit(read_excel_bytes(&bytes, ".xlsx", &limits), "Sheet1", 1, 1);
    assert_eq!(
        workbook.sheets[0].table_cells.as_ref().unwrap(),
        &[vec!["1".to_string()]]
    );
}

#[test]
fn should_charge_cached_xlsx_formulas_once_at_the_table_budget_gh2296() {
    let bytes = make_xlsx_with_worksheet(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
        <sheetData><row r="1"><c r="A1"><f>1+1</f><v>2</v></c></row>
        <row r="2"><c r="B2"><f>2+2</f><v>4</v></c></row></sheetData></worksheet>"#,
    );
    let limits = SecurityLimits {
        max_table_cells: 4,
        ..Default::default()
    };
    let (workbook, _) = read_excel_bytes(&bytes, ".xlsx", &limits).unwrap();
    assert_eq!((workbook.sheets[0].row_count, workbook.sheets[0].col_count), (2, 2));
    let cells = workbook.sheets[0].table_cells.as_ref().unwrap();
    assert_eq!(cells[0][0], "2");
    assert_eq!(cells[1][1], "4");
}

#[test]
fn should_keep_xlsx_cell_guards_when_a_file_is_renamed_gh2296() {
    let bytes = make_xlsx_with_worksheet(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
        <sheetData><row r="1"><c r="A1"><v>1</v></c></row>
        <row r="2"><c r="B2"><v>2</v></c></row></sheetData></worksheet>"#,
    );
    let directory = tempfile::tempdir().unwrap();
    for filename in ["renamed.dat", "no_extension"] {
        let path = directory.path().join(filename);
        std::fs::write(&path, &bytes).unwrap();
        let low = SecurityLimits {
            max_table_cells: 3,
            ..Default::default()
        };
        assert_sheet_truncated_for_cell_limit(read_excel_file(path.to_str().unwrap(), &low), "Sheet1", 3, 1);
        let exact = SecurityLimits {
            max_table_cells: 4,
            ..Default::default()
        };
        let (workbook, _) = read_excel_file(path.to_str().unwrap(), &exact).unwrap();
        assert_eq!((workbook.sheets[0].row_count, workbook.sheets[0].col_count), (2, 2));
    }
}

fn xlsx_with_shared_strings(unique_count: usize, actual_strings: usize) -> Vec<u8> {
    let items = "<si><t>x</t></si>".repeat(actual_strings);
    xlsx_with_shared_strings_part(&format!(
        r#"<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" uniqueCount="{unique_count}">{items}</sst>"#
    ))
}

fn xlsx_with_shared_strings_part(shared_strings_xml: &str) -> Vec<u8> {
    use std::io::Write;
    let original = make_xlsx_with_worksheet(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
        <sheetData><row r="1"><c r="A1" t="s"><v>0</v></c></row></sheetData></worksheet>"#,
    );
    let mut archive = zip::ZipArchive::new(Cursor::new(original)).unwrap();
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).unwrap();
        let name = entry.name().unwrap().into_owned();
        let mut xml = String::new();
        entry.read_to_string(&mut xml).unwrap();
        if name == "xl/_rels/workbook.xml.rels" {
            xml = xml.replace("</Relationships>", r#"<Relationship Id="rIdStrings" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings" Target="sharedStrings.xml"/></Relationships>"#);
        } else if name == "[Content_Types].xml" {
            xml = xml.replace("</Types>", r#"<Override PartName="/xl/sharedStrings.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml"/></Types>"#);
        }
        writer
            .start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(xml.as_bytes()).unwrap();
    }
    writer
        .start_file("xl/sharedStrings.xml", zip::write::SimpleFileOptions::default())
        .unwrap();
    writer.write_all(shared_strings_xml.as_bytes()).unwrap();
    writer.finish().unwrap().into_inner()
}

#[test]
fn should_reject_a_shared_string_part_that_really_holds_more_strings_than_the_budget_gh2296() {
    let bytes = xlsx_with_shared_strings(100, 100);
    let limits = SecurityLimits {
        max_content_size: std::mem::size_of::<String>() * 9,
        ..Default::default()
    };
    let error = read_excel_bytes(&bytes, ".xlsx", &limits).unwrap_err();
    assert!(error.to_string().contains("Content too large"), "{error}");
    let ample = SecurityLimits {
        max_content_size: 1 << 20,
        ..Default::default()
    };
    let (workbook, _) = read_excel_bytes(&bytes, ".xlsx", &ample).unwrap();
    assert_eq!(
        workbook.sheets[0].table_cells.as_ref().unwrap(),
        &[vec!["x".to_string()]]
    );
}

#[test]
fn should_read_xlsx_whose_shared_string_unique_count_overstates_the_entries_gh3443() {
    let bytes = xlsx_with_shared_strings(4_294_967_295, 1);
    let (workbook, _) = read_excel_bytes(&bytes, ".xlsx", &SecurityLimits::default()).unwrap();
    assert_eq!(
        workbook.sheets[0].table_cells.as_ref().unwrap(),
        &[vec!["x".to_string()]]
    );
}

#[test]
fn should_read_xlsx_file_whose_shared_string_unique_count_overstates_the_entries_gh3443() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("overstated.xlsx");
    std::fs::write(&path, xlsx_with_shared_strings(4_294_967_295, 1)).unwrap();
    let (workbook, _) = read_excel_file(path.to_str().unwrap(), &SecurityLimits::default()).unwrap();
    assert_eq!(
        workbook.sheets[0].table_cells.as_ref().unwrap(),
        &[vec!["x".to_string()]]
    );
}

#[test]
fn should_read_xlsx_whose_overstated_unique_count_exceeds_a_tight_budget_but_the_strings_fit_gh3443() {
    let bytes = xlsx_with_shared_strings(1_000, 1);
    let limits = SecurityLimits {
        max_content_size: std::mem::size_of::<String>() * 100,
        ..Default::default()
    };
    let (workbook, _) = read_excel_bytes(&bytes, ".xlsx", &limits).unwrap();
    assert_eq!(
        workbook.sheets[0].table_cells.as_ref().unwrap(),
        &[vec!["x".to_string()]]
    );
}

#[test]
fn should_rewrite_the_workbook_only_when_the_declared_reservation_does_not_fit_gh3443() {
    let validate = |bytes: Vec<u8>, limits: &SecurityLimits| {
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        super::table_budget::validate_xlsx_string_parts(&mut archive, limits).unwrap()
    };
    let tight = SecurityLimits {
        max_content_size: std::mem::size_of::<String>() * 100,
        ..Default::default()
    };
    assert!(!validate(xlsx_with_shared_strings(2, 1), &tight));
    assert!(!validate(xlsx_with_shared_strings(1, 1), &tight));
    assert!(validate(xlsx_with_shared_strings(1_000, 1), &tight));
}

#[test]
fn should_read_xlam_whose_shared_string_unique_count_overstates_the_entries_gh3443() {
    let bytes = xlsx_with_shared_strings(4_294_967_295, 1);
    let (workbook, _) = read_excel_bytes(&bytes, ".xlam", &SecurityLimits::default()).unwrap();
    assert_eq!(
        workbook.sheets[0].table_cells.as_ref().unwrap(),
        &[vec!["x".to_string()]]
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("overstated.xlam");
    std::fs::write(&path, &bytes).unwrap();
    let (workbook, _) = read_excel_file(path.to_str().unwrap(), &SecurityLimits::default()).unwrap();
    assert_eq!(
        workbook.sheets[0].table_cells.as_ref().unwrap(),
        &[vec!["x".to_string()]]
    );
}

#[test]
fn should_charge_cdata_shared_string_text_to_the_content_budget_gh3443() {
    let text = "y".repeat(4096);
    let bytes = xlsx_with_shared_strings_part(&format!(
        r#"<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" uniqueCount="1"><si><t><![CDATA[{text}]]></t></si></sst>"#
    ));
    let limits = SecurityLimits {
        max_content_size: 1024,
        ..Default::default()
    };
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let error = super::table_budget::validate_xlsx_string_parts(&mut archive, &limits).unwrap_err();
    assert!(error.to_string().contains("Content too large"), "{error}");
}

#[test]
fn should_bound_shared_formula_vector_capacity_before_formula_collection_gh2296() {
    let bytes = make_xlsx_with_worksheet(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
        <sheetData><row r="1"><c r="A1"><f t="shared" si="3" ref="A1">1+1</f><v>2</v></c></row></sheetData></worksheet>"#,
    );
    let slot = std::mem::size_of::<Option<(String, calamine::Dimensions)>>();
    let limits = SecurityLimits {
        max_content_size: slot * 3,
        ..Default::default()
    };
    let error = read_excel_bytes(&bytes, ".xlsx", &limits).unwrap_err();
    assert!(error.to_string().contains("Content too large"), "{error}");
    let ample = SecurityLimits {
        max_content_size: 4096,
        ..Default::default()
    };
    let (workbook, _) = read_excel_bytes(&bytes, ".xlsx", &ample).unwrap();
    assert_eq!(
        workbook.sheets[0].table_cells.as_ref().unwrap(),
        &[vec!["2".to_string()]]
    );
    assert!(workbook.metadata.get("formulas_Sheet1").unwrap().contains("1+1"));
}

#[test]
fn should_not_inflate_xlsx_formula_bounds_with_empty_formula_records_gh2296() {
    let bytes = make_xlsx_with_worksheet(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
        <sheetData><row r="1"><c r="A1"><v>1</v></c><c r="F1"><f/></c></row>
        <row r="6"><c r="F6"><f/></c></row></sheetData></worksheet>"#,
    );
    let limits = SecurityLimits {
        max_table_cells: 1,
        ..Default::default()
    };
    let (workbook, _) = read_excel_bytes(&bytes, ".xlsx", &limits).unwrap();
    assert_eq!(
        workbook.sheets[0].table_cells.as_ref().unwrap(),
        &[vec!["1".to_string()]]
    );
    assert!(!workbook.metadata.contains_key("formulas_Sheet1"));
}

fn ods_with_table_rows(rows: &str) -> Vec<u8> {
    ods_with_document(&format!(
        r#"<office:body><office:spreadsheet><table:table table:name="Data">{rows}</table:table></office:spreadsheet></office:body>"#
    ))
}

fn ods_with_document(children: &str) -> Vec<u8> {
    use std::io::Write;
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    writer.start_file("mimetype", options).unwrap();
    writer
        .write_all(b"application/vnd.oasis.opendocument.spreadsheet")
        .unwrap();
    // Calamine needs the part. It stays empty because its size is held to `max_content_size` too,
    // which the text budget tests set to a few bytes.
    writer.start_file("META-INF/manifest.xml", options).unwrap();
    writer.start_file("content.xml", options).unwrap();
    write!(writer, r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" office:version="1.2">{children}</office:document-content>"#).unwrap();
    writer.finish().unwrap().into_inner()
}

#[test]
fn should_bound_ods_repeated_rows_and_columns_before_construction_gh2296() {
    let bytes = ods_with_table_rows(
        r#"<table:table-row table:number-rows-repeated="3"><table:table-cell table:number-columns-repeated="2" office:value-type="float" office:value="1"/></table:table-row>"#,
    );
    let low = SecurityLimits {
        max_table_cells: 5,
        ..Default::default()
    };
    assert_sheet_skipped_for_cell_limit(read_excel_bytes(&bytes, ".ods", &low), "Data", 5);
    let exact = SecurityLimits {
        max_table_cells: 6,
        ..Default::default()
    };
    let (workbook, _) = read_excel_bytes(&bytes, ".ods", &exact).unwrap();
    assert_eq!((workbook.sheets[0].row_count, workbook.sheets[0].col_count), (3, 2));
    assert_eq!(
        workbook.sheets[0].table_cells.as_ref().unwrap(),
        &vec![vec!["1".to_string(); 2]; 3]
    );
}

#[test]
fn should_ignore_ods_formatted_empty_tails_without_origin_padding_gh2296() {
    let bytes = ods_with_table_rows(
        r#"<table:table-row table:number-rows-repeated="1000"><table:table-cell/></table:table-row><table:table-row><table:table-cell table:number-columns-repeated="50"/><table:table-cell office:value-type="float" office:value="1"/><table:table-cell office:value-type="float" office:value="2"/><table:table-cell table:number-columns-repeated="16384"/></table:table-row><table:table-row table:number-rows-repeated="1048576"><table:table-cell table:number-columns-repeated="16384"/></table:table-row>"#,
    );
    let limits = SecurityLimits {
        max_table_cells: 2,
        ..Default::default()
    };
    let (workbook, _) = read_excel_bytes(&bytes, ".ods", &limits).unwrap();
    assert_eq!(
        workbook.sheets[0].table_cells.as_ref().unwrap(),
        &[vec!["1".to_string(), "2".to_string()]]
    );
}

#[test]
fn should_charge_an_uncached_ods_formula_with_the_values_it_widens_the_table_to_gh2296() {
    let bytes = ods_with_table_rows(
        r#"<table:table-row><table:table-cell office:value-type="float" office:value="1"/></table:table-row><table:table-row table:number-rows-repeated="4"><table:table-cell/></table:table-row><table:table-row><table:table-cell table:number-columns-repeated="5"/><table:table-cell table:formula="of:=2+2"/></table:table-row>"#,
    );
    let limits = SecurityLimits {
        max_table_cells: 1,
        ..Default::default()
    };
    assert_sheet_skipped_for_cell_limit(read_excel_bytes(&bytes, ".ods", &limits), "Data", 1);
}

#[test]
fn should_bound_ods_space_expansion_before_the_constructor_gh2296() {
    let bytes = ods_with_table_rows(
        r#"<table:table-row><table:table-cell office:value-type="string"><text:p>x<text:s text:c="50"/></text:p></table:table-cell></table:table-row>"#,
    );
    let low = SecurityLimits {
        max_content_size: 32,
        ..Default::default()
    };
    let error = read_excel_bytes(&bytes, ".ods", &low).unwrap_err();
    assert!(error.to_string().contains("Content too large"), "{error}");
    let ample = SecurityLimits {
        max_content_size: 128,
        ..Default::default()
    };
    let (workbook, _) = read_excel_bytes(&bytes, ".ods", &ample).unwrap();
    assert_eq!((workbook.sheets[0].row_count, workbook.sheets[0].col_count), (1, 1));
}

#[test]
fn should_reject_nested_ods_annotations_before_backend_space_expansion_gh2296() {
    let bytes = ods_with_table_rows(
        r#"<table:table-row><table:table-cell office:value-type="string"><text:p>x<office:annotation><office:annotation/><text:s text:c="50"/></office:annotation></text:p></table:table-cell></table:table-row>"#,
    );
    let mut backend = calamine::Ods::new(Cursor::new(&bytes)).unwrap();
    let range = backend.worksheet_range("Data").unwrap();
    let Data::String(text) = range.get_value((0, 0)).unwrap() else {
        panic!("expected a string cell");
    };
    assert_eq!(text, &format!("x{}", " ".repeat(50)));
    let limits = SecurityLimits {
        max_content_size: 32,
        ..Default::default()
    };
    let error = read_excel_bytes(&bytes, ".ods", &limits).unwrap_err();
    assert!(error.to_string().contains("nested annotations"), "{error}");
}

#[test]
fn should_account_for_repeated_ods_cell_text_before_cloning_it_gh2296() {
    let bytes = ods_with_table_rows(
        r#"<table:table-row table:number-rows-repeated="3"><table:table-cell table:number-columns-repeated="2" office:value-type="string"><text:p>x</text:p></table:table-cell></table:table-row>"#,
    );
    let low = SecurityLimits {
        max_content_size: 5,
        max_table_cells: 6,
        ..Default::default()
    };
    let error = read_excel_bytes(&bytes, ".ods", &low).unwrap_err();
    assert!(error.to_string().contains("Content too large"), "{error}");
    let exact = SecurityLimits {
        max_content_size: 6,
        max_table_cells: 6,
        ..Default::default()
    };
    let (workbook, _) = read_excel_bytes(&bytes, ".ods", &exact).unwrap();
    assert_eq!(
        workbook.sheets[0].table_cells.as_ref().unwrap(),
        &vec![vec!["x".to_string(); 2]; 3]
    );
}

#[test]
fn should_share_the_ods_table_budget_between_sheets_gh2296() {
    let bytes = ods_with_table_rows(
        r#"<table:table-row><table:table-cell office:value-type="float" office:value="1"/></table:table-row></table:table><table:table table:name="Second"><table:table-row><table:table-cell office:value-type="float" office:value="2"/></table:table-row>"#,
    );
    let low = SecurityLimits {
        max_table_cells: 1,
        ..Default::default()
    };
    let (workbook, warnings) = read_excel_bytes(&bytes, ".ods", &low).unwrap();
    assert_eq!(workbook.sheets.len(), 2);
    assert_eq!(
        workbook.sheets[0].table_cells.as_ref().unwrap(),
        &[vec!["1".to_string()]]
    );
    assert!(workbook.sheets[1].table_cells.is_none());
    assert!(
        warnings
            .iter()
            .any(|warning| warning.message.contains("Sheet 'Second' was skipped")),
        "{warnings:?}"
    );
    let exact = SecurityLimits {
        max_table_cells: 2,
        ..Default::default()
    };
    let (workbook, _) = read_excel_bytes(&bytes, ".ods", &exact).unwrap();
    assert_eq!(workbook.sheets.len(), 2);
}

#[test]
fn should_apply_ods_preflight_to_file_and_renamed_inputs_gh2296() {
    let bytes = ods_with_table_rows(
        r#"<table:table-row table:number-rows-repeated="3"><table:table-cell table:number-columns-repeated="2" office:value-type="float" office:value="1"/></table:table-row>"#,
    );
    let directory = tempfile::tempdir().unwrap();
    let low = SecurityLimits {
        max_table_cells: 5,
        ..Default::default()
    };
    let exact = SecurityLimits {
        max_table_cells: 6,
        ..Default::default()
    };
    for filename in ["budget.ods", "renamed.dat", "no_extension"] {
        let path = directory.path().join(filename);
        std::fs::write(&path, &bytes).unwrap();
        assert_sheet_skipped_for_cell_limit(read_excel_file(path.to_str().unwrap(), &low), "Data", 5);
        let (workbook, _) = read_excel_file(path.to_str().unwrap(), &exact).unwrap();
        assert_eq!((workbook.sheets[0].row_count, workbook.sheets[0].col_count), (3, 2));
    }
}

#[test]
fn should_reject_nested_ods_rows_before_repeat_arithmetic_gh2296() {
    let bytes = ods_with_table_rows(
        r#"<table:table-row><table:table-row table:number-rows-repeated="1048576"/></table:table-row><table:table-row/>"#,
    );
    let error = read_excel_bytes(&bytes, ".ods", &SecurityLimits::default()).unwrap_err();
    assert!(error.to_string().contains("nested worksheet row"), "{error}");
}

fn replace_first_xlsb_number_with_unsupported_formula(sheet: &mut Vec<u8>) {
    let mut position = 0;
    while position < sheet.len() {
        let start = position;
        let first = sheet[position];
        position += 1;
        let kind = if first & 0x80 == 0 {
            u16::from(first)
        } else {
            let second = sheet[position];
            position += 1;
            u16::from(first & 0x7f) | (u16::from(second & 0x7f) << 7)
        };
        let mut length = 0usize;
        for shift in 0..4 {
            let byte = sheet[position];
            position += 1;
            length |= usize::from(byte & 0x7f) << (7 * shift);
            if byte & 0x80 == 0 {
                break;
            }
        }
        let end = position.checked_add(length).unwrap();
        let payload = &sheet[position..end];
        if kind == 0x0002 {
            assert_eq!(payload.len(), 12, "expected a complete BrtCellRk");
            let encoded = u32::from_le_bytes(payload[8..12].try_into().unwrap());
            let value = if encoded & 2 != 0 {
                f64::from((encoded as i32) >> 2)
            } else {
                f64::from_bits(u64::from(encoded & !3) << 32)
            };
            let value = value / if encoded & 1 != 0 { 100.0 } else { 1.0 };
            // ~keep BrtFmlaNum keeps the same cached number but has one deliberately unsupported Ptg.
            let mut record = vec![0x0009, 23];
            record.extend_from_slice(&payload[..8]);
            record.extend_from_slice(&value.to_le_bytes());
            record.extend_from_slice(&[0, 0]);
            record.extend_from_slice(&1u32.to_le_bytes());
            record.push(0xff);
            sheet.splice(start..end, record);
            return;
        }
        position = end;
    }
    panic!("fixture has no numeric cell to replace");
}

fn xlsb_with_unsupported_formula(bytes: &[u8]) -> Vec<u8> {
    use std::io::{Read as _, Write as _};
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let mut replaced = 0;
    for index in 0..archive.len() {
        let mut member = archive.by_index(index).unwrap();
        let name = member.name().unwrap().to_string();
        let mut content = Vec::new();
        member.read_to_end(&mut content).unwrap();
        if name == "xl/worksheets/sheet1.bin" {
            replace_first_xlsb_number_with_unsupported_formula(&mut content);
            replaced += 1;
        }
        writer.start_file(name, options).unwrap();
        writer.write_all(&content).unwrap();
    }
    assert_eq!(replaced, 1, "must mutate exactly one worksheet");
    writer.finish().unwrap().into_inner()
}

#[test]
fn should_preserve_xlsb_values_when_optional_formula_parsing_fails_gh2296() {
    let original = crate::utils::read_test_fixture("xlsx/test_xlsb.xlsb").expect("required XLSB fixture");
    let bytes = xlsb_with_unsupported_formula(&original);
    let mut control = calamine::Xlsb::new(Cursor::new(&original)).unwrap();
    let mut backend = calamine::Xlsb::new(Cursor::new(&bytes)).unwrap();
    let names = backend.sheet_names();
    assert!(!names.is_empty(), "the control must exercise actual worksheets");
    let mut formula_errors = 0;
    for name in &names {
        let expected = control.worksheet_range(name).unwrap();
        let actual = backend.worksheet_range(name).unwrap();
        assert_eq!((actual.start(), actual.end()), (expected.start(), expected.end()));
        let values = |range: &calamine::Range<Data>| {
            range
                .rows()
                .map(|row| row.iter().map(ToString::to_string).collect::<Vec<_>>())
                .collect::<Vec<_>>()
        };
        assert_eq!(values(&actual), values(&expected), "cached values in {name}");
        match backend.worksheet_formula(name) {
            Err(calamine::XlsbError::Ptg(0xff)) => formula_errors += 1,
            other => {
                other.unwrap();
            }
        }
    }
    assert_eq!(formula_errors, 1, "must exercise the exact optional formula failure");
    let limits = SecurityLimits::default();
    let (expected, _) = read_excel_bytes(&original, ".xlsb", &limits).unwrap();
    let (workbook, _) = read_excel_bytes(&bytes, ".xlsb", &limits).unwrap();
    assert_eq!(workbook.sheets.len(), expected.sheets.len());
    assert!(
        workbook
            .sheets
            .iter()
            .any(|sheet| sheet.row_count > 0 && sheet.col_count > 0)
    );
    for (actual, expected) in workbook.sheets.iter().zip(&expected.sheets) {
        assert_eq!(actual.table_cells, expected.table_cells);
        assert_eq!(
            (actual.row_count, actual.col_count),
            (expected.row_count, expected.col_count)
        );
    }
}

#[test]
fn should_bound_xlsx_declared_sparse_capacity_without_charging_padding_as_cells_gh2296() {
    let bytes = make_xlsx_with_worksheet(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><dimension ref="A1:J10"/><sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData></worksheet>"#,
    );
    let low = SecurityLimits {
        max_content_size: 300,
        max_table_cells: 1,
        ..Default::default()
    };
    let error = read_excel_bytes(&bytes, ".xlsx", &low).unwrap_err();
    assert!(error.to_string().contains("sparse cell allocation"), "{error}");
    let ample = SecurityLimits {
        max_content_size: 8192,
        max_table_cells: 1,
        ..Default::default()
    };
    let (workbook, _) = read_excel_bytes(&bytes, ".xlsx", &ample).unwrap();
    assert_eq!((workbook.sheets[0].row_count, workbook.sheets[0].col_count), (1, 1));
}

#[test]
fn should_reject_truncated_xlsb_record_lengths_before_constructor_allocation_gh2296() {
    use std::io::Write;
    for path in [
        "xl/workbook.bin",
        "xl/styles.bin",
        "XL/SHAREDSTRINGS.BIN",
        "xl/worksheets/custom.data",
    ] {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        writer.start_file("xl/_rels/workbook.bin.rels", options).unwrap();
        writer
            .write_all(br#"<Relationships><Relationship Id="rId1" Target="worksheets/custom.data"/></Relationships>"#)
            .unwrap();
        writer.start_file(path, options).unwrap();
        writer.write_all(&[0, 0xff, 0xff, 0xff, 0x7f]).unwrap();
        let bytes = writer.finish().unwrap().into_inner();
        let error = read_excel_bytes(&bytes, ".xlsb", &SecurityLimits::default()).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("declared payload exceeds remaining member bytes"),
            "{path}: {error}"
        );
    }
}

#[tokio::test]
async fn should_extract_the_sheets_within_budget_through_the_extractor_gh2820() {
    use crate::plugins::InternalDocumentExtractor;

    let config = crate::core::config::ExtractionConfig {
        security_limits: Some(SecurityLimits {
            max_table_cells: 10,
            ..Default::default()
        }),
        // Plain output keeps the extractor's own page text, which the assertions below read.
        output_format: crate::core::config::OutputFormat::Plain,
        ..Default::default()
    };
    let doc = crate::extractors::excel::ExcelExtractor::new()
        .extract_content(
            &three_sheet_workbook(),
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            &config,
        )
        .await
        .expect("a workbook over the cell limit must still extract");

    let pages = doc.prebuilt_pages.expect("one page per sheet");
    assert_eq!(pages.len(), 3);
    assert!(pages[0].content.contains("s11"), "{}", pages[0].content);
    assert!(!pages[1].content.contains("b04"), "{}", pages[1].content);
    assert!(pages[2].content.contains("t01"), "{}", pages[2].content);
    assert!(
        doc.processing_warnings
            .iter()
            .any(|warning| warning.message.contains("Sheet 'Big' was skipped")),
        "{:?}",
        doc.processing_warnings
    );
    assert!(
        !doc.processing_warnings
            .iter()
            .any(|warning| warning.message.contains("Sheet 'Tail' was skipped")),
        "{:?}",
        doc.processing_warnings
    );
}

#[test]
fn should_skip_only_the_ods_sheets_over_the_table_budget_gh2820() {
    let cell = |value: u32| format!(r#"<table:table-cell office:value-type="float" office:value="{value}"/>"#);
    let rows = format!(
        r#"<table:table-row>{}{}</table:table-row><table:table-row>{}{}</table:table-row></table:table><table:table table:name="Big"><table:table-row table:number-rows-repeated="5"><table:table-cell table:number-columns-repeated="5" office:value-type="float" office:value="9"/></table:table-row></table:table><table:table table:name="Tail"><table:table-row>{}{}</table:table-row>"#,
        cell(1),
        cell(2),
        cell(3),
        cell(4),
        cell(7),
        cell(8),
    );
    let bytes = ods_with_table_rows(&rows);
    let limits = SecurityLimits {
        max_table_cells: 10,
        ..Default::default()
    };
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("budget.ods");
    std::fs::write(&path, &bytes).unwrap();
    for (label, result) in [
        ("bytes", read_excel_bytes(&bytes, ".ods", &limits)),
        ("file", read_excel_file(path.to_str().unwrap(), &limits)),
    ] {
        let (workbook, warnings) = result.unwrap_or_else(|error| panic!("{label}: {error}"));
        let names: Vec<&str> = workbook.sheets.iter().map(|sheet| sheet.name.as_str()).collect();
        assert_eq!(names, ["Data", "Big", "Tail"], "{label}");
        assert_eq!(
            workbook.sheets[0].table_cells.as_ref().unwrap(),
            &[
                vec!["1".to_string(), "2".to_string()],
                vec!["3".to_string(), "4".to_string()]
            ],
            "{label}"
        );
        assert!(workbook.sheets[1].table_cells.is_none(), "{label}");
        assert_eq!(
            workbook.sheets[2].table_cells.as_ref().unwrap(),
            &[vec!["7".to_string(), "8".to_string()]],
            "{label}"
        );
        let skipped: Vec<&str> = warnings
            .iter()
            .filter(|warning| warning.message.contains("max_table_cells"))
            .map(|warning| warning.message.as_ref())
            .collect();
        assert_eq!(skipped.len(), 1, "{label}: {warnings:?}");
        assert!(
            skipped[0].contains("Sheet 'Big' was skipped"),
            "{label}: {}",
            skipped[0]
        );
    }
}

#[test]
fn should_skip_xlsb_sheets_over_the_table_budget_gh2820() {
    let path = format!(
        "{}/../../test_documents/xlsx/test_xlsb.xlsb",
        env!("CARGO_MANIFEST_DIR")
    );
    let bytes = std::fs::read(path).expect("required XLSB fixture");
    let (baseline, _) = read_excel_bytes(&bytes, ".xlsb", &SecurityLimits::default()).unwrap();
    let limits = SecurityLimits {
        max_table_cells: 1,
        ..Default::default()
    };
    let (workbook, warnings) =
        read_excel_bytes(&bytes, ".xlsb", &limits).expect("an XLSB over the cell limit must degrade, not fail");
    assert_eq!(workbook.sheets.len(), baseline.sheets.len());
    let mut expected_skips = 0;
    for (kept, full) in workbook.sheets.iter().zip(&baseline.sheets) {
        assert_eq!(kept.name, full.name);
        if full.row_count * full.col_count > 1 {
            expected_skips += 1;
            assert!(kept.table_cells.is_none(), "{}", kept.name);
        }
    }
    assert!(expected_skips > 0, "the fixture must exceed one cell");
    let skips = warnings
        .iter()
        .filter(|warning| warning.message.contains("was skipped: its cells did not fit"))
        .count();
    assert_eq!(skips, expected_skips, "{warnings:?}");
}

#[test]
fn should_not_blank_an_ods_sheet_that_shares_a_name_with_a_skipped_one_gh2820() {
    let cell = |value: u32| format!(r#"<table:table-cell office:value-type="float" office:value="{value}"/>"#);
    let big = r#"<table:table-row table:number-rows-repeated="5"><table:table-cell table:number-columns-repeated="5" office:value-type="float" office:value="9"/></table:table-row>"#.to_string();
    let small = format!("<table:table-row>{}{}</table:table-row>", cell(1), cell(2));
    let limits = SecurityLimits {
        max_table_cells: 10,
        ..Default::default()
    };
    for (label, first, second) in [("big first", &big, &small), ("small first", &small, &big)] {
        let rows = format!(r#"{first}</table:table><table:table table:name="Data">{second}"#);
        let (workbook, warnings) = read_excel_bytes(&ods_with_table_rows(&rows), ".ods", &limits).unwrap();
        assert_eq!(workbook.sheets.len(), 2, "{label}");
        assert!(workbook.sheets.iter().all(|sheet| sheet.name == "Data"), "{label}");
        let kept: Vec<_> = workbook
            .sheets
            .iter()
            .filter_map(|sheet| sheet.table_cells.clone())
            .collect();
        assert_eq!(
            kept,
            vec![vec![vec!["1".to_string(), "2".to_string()]]; kept.len()],
            "{label}: {:?}",
            workbook.sheets
        );
        assert!(!kept.is_empty(), "{label}: the fitting sheet came back empty");
        assert_eq!(
            warnings
                .iter()
                .filter(|warning| warning.message.contains("was skipped"))
                .count(),
            1,
            "{label}: {warnings:?}"
        );
    }
}

#[test]
fn should_keep_the_iteration_budget_monotonic_across_skipped_xlsx_sheets_gh2820() {
    const WORKSHEET: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet";
    let count = 40;
    let sheets: String = (1..=count)
        .map(|n| format!(r#"<sheet name="S{n}" sheetId="{n}" r:id="rId{n}"/>"#))
        .collect();
    let rels: String = (1..=count)
        .map(|n| format!(r#"<Relationship Id="rId{n}" Type="{WORKSHEET}" Target="worksheets/sheet1.xml"/>"#))
        .collect();
    let bytes = make_xlsx(
        &format!("<sheets>{sheets}</sheets>"),
        &rels,
        &[("xl/worksheets/sheet1.xml", inline_string_sheet(5, 5, "a"))],
    );
    let limits = SecurityLimits {
        max_table_cells: 10,
        max_iterations: 40,
        ..Default::default()
    };
    let error = read_excel_bytes(&bytes, ".xlsx", &limits).unwrap_err();
    assert!(error.to_string().contains("Too many iterations"), "{error}");
    let (workbook, _) = read_excel_bytes(&bytes, ".xlsx", &SecurityLimits::default()).unwrap();
    assert_eq!(workbook.sheets.len(), count);
}

#[test]
fn should_pick_an_ods_replacement_name_no_sheet_already_uses_gh2820() {
    let cell = |value: u32| format!(r#"<table:table-cell office:value-type="float" office:value="{value}"/>"#);
    let small = |a: u32, b: u32| format!("<table:table-row>{}{}</table:table-row>", cell(a), cell(b));
    let big = r#"<table:table-row table:number-rows-repeated="5"><table:table-cell table:number-columns-repeated="5" office:value-type="float" office:value="9"/></table:table-row>"#;
    // The skipped third sheet shares its name with the first, and a middle sheet already
    // carries the name the rename would pick for index 2.
    let rows = format!(
        r#"{}</table:table><table:table table:name="xberg-skipped-sheet-2">{}</table:table><table:table table:name="Data">{big}"#,
        small(1, 2),
        small(5, 6),
    );
    let limits = SecurityLimits {
        max_table_cells: 10,
        ..Default::default()
    };
    let (workbook, warnings) = read_excel_bytes(&ods_with_table_rows(&rows), ".ods", &limits).unwrap();
    assert_eq!(workbook.sheets.len(), 3);
    let cells = |index: usize| workbook.sheets[index].table_cells.clone();
    assert_eq!(cells(0), Some(vec![vec!["1".to_string(), "2".to_string()]]));
    assert_eq!(cells(1), Some(vec![vec!["5".to_string(), "6".to_string()]]));
    assert_eq!(cells(2), None);
    assert_eq!(workbook.sheets[2].name, "Data");
    assert_eq!(
        warnings
            .iter()
            .filter(|warning| warning.message.contains("Sheet 'Data' was skipped"))
            .count(),
        1,
        "{warnings:?}"
    );
}

#[test]
fn should_walk_past_a_chain_of_taken_ods_replacement_names_gh2820() {
    let cell = |value: u32| format!(r#"<table:table-cell office:value-type="float" office:value="{value}"/>"#);
    let small = |value: u32| format!("<table:table-row>{}</table:table-row>", cell(value));
    let big = r#"<table:table-row table:number-rows-repeated="5"><table:table-cell table:number-columns-repeated="5" office:value-type="float" office:value="9"/></table:table-row>"#;
    // The skipped fifth sheet (index 4) shares "Data" with the first; the first three names
    // it could take are already used by other sheets.
    let rows = format!(
        r#"{}</table:table><table:table table:name="xberg-skipped-sheet-4">{}</table:table><table:table table:name="xberg-skipped-sheet-4-1">{}</table:table><table:table table:name="xberg-skipped-sheet-4-2">{}</table:table><table:table table:name="Data">{big}"#,
        small(1),
        small(2),
        small(3),
        small(4),
    );
    let limits = SecurityLimits {
        max_table_cells: 10,
        ..Default::default()
    };
    let (workbook, warnings) = read_excel_bytes(&ods_with_table_rows(&rows), ".ods", &limits).unwrap();
    assert_eq!(workbook.sheets.len(), 5);
    for (index, value) in [(0, "1"), (1, "2"), (2, "3"), (3, "4")] {
        assert_eq!(
            workbook.sheets[index].table_cells,
            Some(vec![vec![value.to_string()]]),
            "sheet {index}"
        );
    }
    assert_eq!(workbook.sheets[4].name, "Data");
    assert!(workbook.sheets[4].table_cells.is_none());
    assert_eq!(
        warnings
            .iter()
            .filter(|warning| warning.message.contains("Sheet 'Data' was skipped"))
            .count(),
        1,
        "{warnings:?}"
    );
}

fn read_with_hidden_sheets_skipped(bytes: &[u8], extension: &str, skip: bool) -> ExcelWorkbook {
    let options = SpreadsheetOptions {
        skip_hidden_sheets: skip,
        ..Default::default()
    };
    read_excel_bytes_with_options(bytes, extension, &test_limits(10_000), options)
        .expect("workbook must parse")
        .0
}

fn sheet_names_of(workbook: &ExcelWorkbook) -> Vec<&str> {
    workbook.sheets.iter().map(|sheet| sheet.name.as_str()).collect()
}

/// Two sheets with a formula and a comment each, the second one hidden.
fn xlsx_with_a_hidden_commented_sheet() -> Vec<u8> {
    xlsx_with_hidden_comment_links("../comments2.xml", None)
}

/// [`xlsx_with_a_hidden_commented_sheet`] with the hidden sheet linking `target`, or holding
/// `relationships` as its whole relationships part.
fn xlsx_with_hidden_comment_links(target: &str, relationships_override: Option<&str>) -> Vec<u8> {
    let sheet = br#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><dimension ref="A1:B1"/><sheetData><row r="1"><c r="A1"><f>SUM(B1:B1)</f><v>5</v></c><c r="B1"><v>5</v></c></row></sheetData></worksheet>"#;
    let relationships = |target: &str| {
        format!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="{target}"/></Relationships>"#
        )
        .into_bytes()
    };
    let hidden_relationships =
        relationships_override.map_or_else(|| relationships(target), |part| part.as_bytes().to_vec());
    let comments = |text: &str| {
        format!(
            r#"<comments xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><commentList><comment ref="A1" authorId="0"><text><t>{text}</t></text></comment></commentList></comments>"#
        )
        .into_bytes()
    };
    make_xlsx(
        r#"<sheets><sheet name="Shown" sheetId="1" r:id="rId1"/><sheet name="Secret" sheetId="2" state="hidden" r:id="rId2"/></sheets>"#,
        &format!(
            "{WORKSHEET_REL}\
             <Relationship Id=\"rId2\" \
             Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" \
             Target=\"worksheets/sheet2.xml\"/>"
        ),
        &[
            ("xl/worksheets/sheet1.xml", sheet.to_vec()),
            ("xl/worksheets/sheet2.xml", sheet.to_vec()),
            ("xl/worksheets/_rels/sheet1.xml.rels", relationships("../comments1.xml")),
            ("xl/worksheets/_rels/sheet2.xml.rels", hidden_relationships),
            ("xl/comments1.xml", comments("public note")),
            ("xl/comments2.xml", comments("private note")),
        ],
    )
}

#[test]
fn should_follow_the_hidden_sheet_switch_for_xlsx_sheets_formulas_and_comments() {
    let bytes = xlsx_with_a_hidden_commented_sheet();

    let kept = read_with_hidden_sheets_skipped(&bytes, ".xlsx", false);
    assert_eq!(sheet_names_of(&kept), ["Shown", "Secret"]);
    assert_eq!(
        kept.metadata.get("comments").map(String::as_str),
        Some("A1: public note; A1: private note")
    );
    assert!(kept.metadata.contains_key("formulas_Secret"));

    let skipped = read_with_hidden_sheets_skipped(&bytes, ".xlsx", true);
    assert_eq!(sheet_names_of(&skipped), ["Shown"]);
    assert_eq!(
        skipped.metadata.get("comments").map(String::as_str),
        Some("A1: public note")
    );
    assert!(skipped.metadata.contains_key("formulas_Shown"));
    assert!(!skipped.metadata.contains_key("formulas_Secret"));
}

#[test]
fn should_leave_out_a_hidden_sheets_comments_linked_in_another_letter_case() {
    for target in ["../Comments2.xml", r"..\COMMENTS2.XML"] {
        let skipped = read_with_hidden_sheets_skipped(&xlsx_with_hidden_comment_links(target, None), ".xlsx", true);

        assert_eq!(
            skipped.metadata.get("comments").map(String::as_str),
            Some("A1: public note"),
            "{target}"
        );
    }
}

#[test]
fn should_leave_all_comments_out_when_a_hidden_sheets_links_cannot_be_read() {
    let bytes = xlsx_with_hidden_comment_links("", Some("<Relationships><Relationship"));
    let options = SpreadsheetOptions {
        skip_hidden_sheets: true,
        ..Default::default()
    };

    let (workbook, warnings) =
        read_excel_bytes_with_options(&bytes, ".xlsx", &test_limits(10_000), options).expect("workbook must parse");

    assert_eq!(workbook.metadata.get("comments"), None);
    let messages: Vec<&str> = warnings
        .iter()
        .filter(|warning| warning.message.contains("comments"))
        .map(|warning| warning.message.as_ref())
        .collect();
    assert_eq!(
        messages,
        ["Could not tell which cell comments belong to hidden sheets; no cell comments were extracted"]
    );
}

#[test]
fn should_leave_xlsx_comments_out_when_asked() {
    let options = SpreadsheetOptions {
        skip_comments: true,
        ..Default::default()
    };

    let (workbook, _) = read_excel_bytes_with_options(
        &xlsx_with_a_hidden_commented_sheet(),
        ".xlsx",
        &test_limits(10_000),
        options,
    )
    .expect("workbook must parse");

    assert_eq!(workbook.metadata.get("comments"), None);
    assert_eq!(sheet_names_of(&workbook), ["Shown", "Secret"]);
}

#[test]
fn should_follow_the_hidden_sheet_switch_for_ods_and_never_read_ods_comments() {
    let cell = |text: &str| {
        format!(
            r#"<table:table-row><table:table-cell office:value-type="string"><office:annotation><text:p>private note</text:p></office:annotation><text:p>{text}</text:p></table:table-cell></table:table-row>"#
        )
    };
    let bytes = ods_with_document(&format!(
        r#"<office:automatic-styles><style:style style:name="hidden" style:family="table"><style:table-properties table:display="false"/></style:style></office:automatic-styles><office:body><office:spreadsheet><table:table table:name="Shown">{}</table:table><table:table table:name="Secret" table:style-name="hidden">{}</table:table></office:spreadsheet></office:body>"#,
        cell("visible"),
        cell("concealed"),
    ));

    let kept = read_with_hidden_sheets_skipped(&bytes, ".ods", false);
    assert_eq!(sheet_names_of(&kept), ["Shown", "Secret"]);
    assert_eq!(
        kept.sheets[0].table_cells.as_ref().expect("cells"),
        &[vec!["visible".to_string()]]
    );

    let skipped = read_with_hidden_sheets_skipped(&bytes, ".ods", true);
    assert_eq!(sheet_names_of(&skipped), ["Shown"]);
}

/// A one-row sheet in which the cell at `column` carries an array formula whose range calamine's
/// formula reader rejects.
fn xlsx_with_an_unreadable_formula_cell(column: usize) -> Vec<u8> {
    let cells: String = [("A1", "first"), ("B1", "second"), ("C1", "third")]
        .iter()
        .enumerate()
        .map(|(index, (reference, value))| {
            let formula = if index == column {
                r#"<f t="array" ref="bogus">1</f>"#
            } else {
                ""
            };
            format!(r#"<c r="{reference}" t="str">{formula}<v>{value}</v></c>"#)
        })
        .collect();
    make_xlsx_with_worksheet(&format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1">{cells}</row></sheetData></worksheet>"#
    ))
}

#[test]
fn should_warn_when_a_streamed_sheet_stops_at_an_unreadable_cell() {
    let mut workbook = calamine::Xlsx::new(Cursor::new(xlsx_with_an_unreadable_formula_cell(1))).unwrap();
    let mut warnings = Vec::new();

    let (cells, ..) = collect_xlsx_sheet_cells(&mut workbook, "Sheet1", true, &mut warnings).unwrap();

    assert_eq!(cells, vec![((0, 0), Data::String("first".to_owned()))]);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0]
            .message
            .starts_with("Sheet 'Sheet1' could not be read past its first 1 cells ("),
        "{warnings:?}"
    );
}

#[test]
fn should_keep_a_dense_sheet_whose_first_formula_cannot_be_read() {
    let bytes = xlsx_with_an_unreadable_formula_cell(0);

    let (workbook, _) = read_excel_bytes(&bytes, ".xlsx", &test_limits(10_000)).unwrap();

    assert_eq!(
        workbook.sheets[0].table_cells,
        Some(vec![vec!["first".to_owned(), "second".to_owned(), "third".to_owned()]])
    );
}

//! The warning about an external formula names the cell's position on the sheet, however much
//! of the sheet the extracted grid leaves out.

use super::*;
use crate::core::config::ExtractionConfig;
use crate::core::config::SpreadsheetConfig;
use crate::extractors::excel::ExcelExtractor;
use crate::plugins::InternalDocumentExtractor;

const SHEET_NS: &str = r#"xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main""#;
const XLSX_MIME: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
const ODS_MIME: &str = "application/vnd.oasis.opendocument.spreadsheet";

fn xlsx(rows: &str) -> Vec<u8> {
    make_xlsx_with_worksheet(&format!(
        "<worksheet {SHEET_NS}><sheetData>{rows}</sheetData></worksheet>"
    ))
}

fn text_cell(reference: &str, text: &str) -> String {
    format!(r#"<c r="{reference}" t="inlineStr"><is><t>{text}</t></is></c>"#)
}

const PAYLOAD: &str = "=cmd|' /C calc'!A0";

/// Text in B3 and the payload in C5.
fn rows_away_from_a1() -> String {
    format!(
        r#"<row r="3">{}</row><row r="5">{}</row>"#,
        text_cell("B3", "label"),
        text_cell("C5", PAYLOAD)
    )
}

fn config(max_table_cells: Option<usize>, final_view: bool) -> ExtractionConfig {
    ExtractionConfig {
        security_limits: max_table_cells.map(|max_table_cells| SecurityLimits {
            max_table_cells,
            ..Default::default()
        }),
        spreadsheet_options: Some(SpreadsheetConfig { final_view }),
        ..Default::default()
    }
}

async fn warned_cells(bytes: &[u8], mime_type: &str, config: &ExtractionConfig) -> Vec<String> {
    let document = ExcelExtractor::new()
        .extract_content(bytes, mime_type, config)
        .await
        .expect("the workbook extracts");
    document
        .processing_warnings
        .iter()
        .filter(|warning| warning.source == "excel_dde_scan")
        .map(|warning| {
            let (_, rest) = warning.message.split_once('[').expect("the warning names a cell");
            let (cell, _) = rest.split_once(']').expect("the cell name is closed");
            cell.to_owned()
        })
        .collect()
}

#[tokio::test]
async fn should_name_the_sheet_position_in_a_sheet_loaded_whole() {
    let cells = warned_cells(&xlsx(&rows_away_from_a1()), XLSX_MIME, &config(None, false)).await;

    assert_eq!(cells, ["Sheet1!R5C3"]);
}

#[tokio::test]
async fn should_name_the_sheet_position_when_an_uncached_formula_widens_the_table() {
    let rows = r#"<row r="3"><c r="B3"><f>WEBSERVICE("https://example.invalid/")</f></c></row>
        <row r="5"><c r="C5"><v>1</v></c></row>"#;

    let cells = warned_cells(&xlsx(rows), XLSX_MIME, &config(None, false)).await;

    assert_eq!(cells, ["Sheet1!R3C2"]);
}

#[tokio::test]
async fn should_name_the_sheet_position_in_a_sheet_cut_to_its_first_rows() {
    let rows = format!(
        r#"{}<row r="9">{}</row>"#,
        rows_away_from_a1(),
        text_cell("B9", "left out")
    );

    let cells = warned_cells(&xlsx(&rows), XLSX_MIME, &config(Some(6), false)).await;

    assert_eq!(cells, ["Sheet1!R5C3"]);
}

/// Cells this far apart are read without a dense range, and the table keeps only used rows
/// and columns.
#[tokio::test]
async fn should_name_the_sheet_position_in_a_sheet_whose_empty_rows_and_columns_are_left_out() {
    let rows = format!(
        r#"{}<row r="1048000">{}</row>"#,
        rows_away_from_a1().replace("C5", "E5"),
        text_cell("XFD1048000", "far")
    );

    let cells = warned_cells(&xlsx(&rows), XLSX_MIME, &config(Some(usize::MAX), false)).await;

    assert_eq!(cells, ["Sheet1!R5C5"]);
}

/// Row 4 and column C are hidden, so the displayed table leaves them out.
fn final_view_xlsx(trailing_rows: &str) -> Vec<u8> {
    make_xlsx_with_worksheet(&format!(
        r#"<worksheet {SHEET_NS}><cols><col min="3" max="3" hidden="1"/></cols><sheetData>
        <row r="3">{}</row><row r="4" hidden="1">{}</row><row r="6">{}</row>{trailing_rows}
        </sheetData></worksheet>"#,
        text_cell("B3", "label"),
        text_cell("B4", "hidden"),
        text_cell("D6", PAYLOAD)
    ))
}

#[tokio::test]
async fn should_name_the_sheet_position_in_final_view_with_hidden_rows_and_columns() {
    let cells = warned_cells(&final_view_xlsx(""), XLSX_MIME, &config(None, true)).await;

    assert_eq!(cells, ["Sheet1!R6C4"]);
}

#[tokio::test]
async fn should_name_the_sheet_position_in_final_view_of_a_sheet_cut_to_its_first_rows() {
    let trailing = format!(r#"<row r="20">{}</row>"#, text_cell("B20", "left out"));

    let cells = warned_cells(&final_view_xlsx(&trailing), XLSX_MIME, &config(Some(12), true)).await;

    assert_eq!(cells, ["Sheet1!R6C4"]);
}

#[tokio::test]
async fn should_name_the_sheet_position_in_an_ods_sheet() {
    let bytes = ods_with_table_rows(&format!(
        r#"<table:table-row table:number-rows-repeated="2"><table:table-cell/></table:table-row>
        <table:table-row><table:table-cell/><table:table-cell office:value-type="string"><text:p>label</text:p></table:table-cell></table:table-row>
        <table:table-row><table:table-cell/></table:table-row>
        <table:table-row><table:table-cell table:number-columns-repeated="2"/><table:table-cell office:value-type="string"><text:p>{PAYLOAD}</text:p></table:table-cell></table:table-row>"#
    ));

    for final_view in [false, true] {
        let cells = warned_cells(&bytes, ODS_MIME, &config(None, final_view)).await;

        assert_eq!(cells, ["Data!R5C3"], "final_view = {final_view}");
    }
}

/// Final view leaves a hidden sheet out, so it is not warned about.
#[tokio::test]
async fn should_not_warn_about_a_sheet_final_view_leaves_out() {
    let sheet = format!(
        r#"<worksheet {SHEET_NS}><sheetData>{}</sheetData></worksheet>"#,
        rows_away_from_a1()
    );
    let bytes = make_xlsx(
        r#"<sheets><sheet name="Hidden" sheetId="1" state="hidden" r:id="rId1"/><sheet name="Shown" sheetId="2" r:id="rId2"/></sheets>"#,
        r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/>"#,
        &[
            ("xl/worksheets/sheet1.xml", sheet.clone().into_bytes()),
            ("xl/worksheets/sheet2.xml", sheet.into_bytes()),
        ],
    );

    let cells = warned_cells(&bytes, XLSX_MIME, &config(None, true)).await;

    assert_eq!(cells, ["Shown!R5C3"]);
}

/// The warnings for a hidden sheet are discarded, so they do not use up the limit for the
/// visible sheet.
#[tokio::test]
async fn should_not_let_a_hidden_sheet_use_up_the_warning_limit() {
    let hidden_rows: String = (1..=100)
        .map(|row| format!(r#"<row r="{row}">{}</row>"#, text_cell(&format!("A{row}"), PAYLOAD)))
        .collect();
    let hidden = format!(r#"<worksheet {SHEET_NS}><sheetData>{hidden_rows}</sheetData></worksheet>"#);
    let shown = format!(
        r#"<worksheet {SHEET_NS}><sheetData>{}</sheetData></worksheet>"#,
        rows_away_from_a1()
    );
    let bytes = make_xlsx(
        r#"<sheets><sheet name="Hidden" sheetId="1" state="hidden" r:id="rId1"/><sheet name="Shown" sheetId="2" r:id="rId2"/></sheets>"#,
        r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/>"#,
        &[
            ("xl/worksheets/sheet1.xml", hidden.into_bytes()),
            ("xl/worksheets/sheet2.xml", shown.into_bytes()),
        ],
    );

    let cells = warned_cells(&bytes, XLSX_MIME, &config(None, true)).await;

    assert_eq!(cells, ["Shown!R5C3"]);
}

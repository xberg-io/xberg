// Serials are written with the digits a workbook stores, which can exceed what an f64 holds.
#![allow(clippy::excessive_precision)]

use super::*;
use calamine::{ExcelDateTime, ExcelDateTimeType};

fn cell(value: f64, kind: ExcelDateTimeType) -> String {
    format_cell_to_string(&Data::DateTime(ExcelDateTime::new(value, kind, false)))
}

#[test]
fn test_format_cell_value_date_time_and_duration_kinds() {
    assert_eq!(cell(45565.0, ExcelDateTimeType::DateTime), "2024-09-30");
    assert_eq!(cell(45565.5, ExcelDateTimeType::DateTime), "2024-09-30 12:00:00");
    assert_eq!(cell(0.5, ExcelDateTimeType::DateTime), "12:00:00");
    assert_eq!(cell(0.0, ExcelDateTimeType::DateTime), "00:00:00");
    assert_eq!(cell(1.5, ExcelDateTimeType::TimeDelta), "36:00:00");
    assert_eq!(cell(0.0625, ExcelDateTimeType::TimeDelta), "1:30:00");
    assert_eq!(cell(-0.25, ExcelDateTimeType::TimeDelta), "-6:00:00");
    assert_eq!(
        cell(1.0 / 24.0 + 1.0 / 1440.0 + 1.0 / 86400.0, ExcelDateTimeType::TimeDelta),
        "1:01:01"
    );
}

#[test]
fn test_format_cell_value_date_in_the_1904_system() {
    let date = Data::DateTime(ExcelDateTime::new(44103.0, ExcelDateTimeType::DateTime, true));
    assert_eq!(format_cell_to_string(&date), "2024-09-30");
}

fn cell_1904(value: f64) -> String {
    format_cell_to_string(&Data::DateTime(ExcelDateTime::new(
        value,
        ExcelDateTimeType::DateTime,
        true,
    )))
}

#[test]
fn should_round_a_time_alone_to_the_nearest_second_half_up() {
    assert_eq!(cell(0.64604166, ExcelDateTimeType::DateTime), "15:30:18");
    assert_eq!(cell_1904(0.64604166), "15:30:18");
    assert_eq!(cell(0.5 + 0.5 / 86_400.0, ExcelDateTimeType::DateTime), "12:00:01");
    assert_eq!(cell(0.5, ExcelDateTimeType::DateTime), "12:00:00");
    assert_eq!(cell(30.0 / 86_400.0, ExcelDateTimeType::DateTime), "00:00:30");
}

#[test]
fn should_show_a_time_alone_that_rounds_to_the_end_of_the_day_as_midnight() {
    assert_eq!(cell(0.99999999, ExcelDateTimeType::DateTime), "00:00:00");
    assert_eq!(cell_1904(0.99999999), "00:00:00");
}

#[test]
fn should_round_a_date_with_a_time_to_the_nearest_second() {
    assert_eq!(
        cell(41224.999988368058, ExcelDateTimeType::DateTime),
        "2012-11-11 23:59:59"
    );
    assert_eq!(cell(45565.5, ExcelDateTimeType::DateTime), "2024-09-30 12:00:00");
    assert_eq!(
        cell(45565.500005787037, ExcelDateTimeType::DateTime),
        "2024-09-30 12:00:01"
    );
    assert_eq!(cell_1904(39762.999988368058), "2012-11-11 23:59:59");
}

#[test]
fn should_carry_a_date_with_a_time_that_rounds_to_midnight_into_the_next_day() {
    // 45356.999999999999 parses to exactly 45357.0, a whole date, so it stays a date.
    assert_eq!(cell(45356.999999999999, ExcelDateTimeType::DateTime), "2024-03-06");
    assert_eq!(
        cell(45356.99999999999, ExcelDateTimeType::DateTime),
        "2024-03-06 00:00:00"
    );
    assert_eq!(cell_1904(43894.99999999999), "2024-03-06 00:00:00");
    assert_eq!(cell(45382.999999, ExcelDateTimeType::DateTime), "2024-04-01 00:00:00");
    assert_eq!(cell(45291.999999, ExcelDateTimeType::DateTime), "2024-01-01 00:00:00");
    assert_eq!(cell_1904(43829.999999), "2024-01-01 00:00:00");
    assert_eq!(cell(59.999999, ExcelDateTimeType::DateTime), "1900-02-29 00:00:00");
    assert_eq!(cell(60.999999, ExcelDateTimeType::DateTime), "1900-03-01 00:00:00");
}

#[test]
fn should_keep_a_whole_date_as_a_date_when_its_time_is_already_exact() {
    assert_eq!(cell(45565.0, ExcelDateTimeType::DateTime), "2024-09-30");
    assert_eq!(cell_1904(44103.0), "2024-09-30");
}

#[test]
fn should_keep_the_last_second_of_the_calendar_in_both_date_systems() {
    // 9999-12-31 23:59:59.6 in each system: the half second would pass the last day.
    assert_eq!(
        cell(2_958_465.999_995_370_4, ExcelDateTimeType::DateTime),
        "9999-12-31 23:59:59"
    );
    assert_eq!(cell_1904(2_957_003.999_995_370_4), "9999-12-31 23:59:59");
}

#[test]
fn should_round_a_half_second_up_at_the_end_of_the_calendar() {
    // 12:00:14.5 on 9999-12-31, which the serial holds about 30 microseconds short of the half.
    let past_noon = 43_214.5 / 86_400.0;
    assert_eq!(
        cell(2_958_465.0 + past_noon, ExcelDateTimeType::DateTime),
        "9999-12-31 12:00:15"
    );
    assert_eq!(cell_1904(2_957_003.0 + past_noon), "9999-12-31 12:00:15");
}

#[test]
fn should_round_only_once_just_below_half_a_second() {
    // 0.4996 of a second past noon, which rounding to milliseconds first would turn into a half.
    assert_eq!(
        cell(45_565.500_005_782_407, ExcelDateTimeType::DateTime),
        "2024-09-30 12:00:00"
    );
    assert_eq!(cell_1904(44_103.500_005_782_407), "2024-09-30 12:00:00");
}

#[test]
fn should_stop_at_the_last_second_from_the_last_millisecond_of_the_calendar() {
    assert_eq!(
        cell(2_958_465.999_999_999, ExcelDateTimeType::DateTime),
        "9999-12-31 23:59:59"
    );
    assert_eq!(cell_1904(2_957_003.999_999_999), "9999-12-31 23:59:59");
}

#[test]
fn should_leave_a_serial_past_the_calendar_as_stored() {
    assert_eq!(cell(2_958_466.5, ExcelDateTimeType::DateTime), "9999-12-31 12:00:00");
}

#[test]
fn should_keep_the_1904_system_for_a_serial_that_is_not_a_number() {
    assert_eq!(cell_1904(f64::NAN), "1904-01-01 00:00:00");
}

#[test]
fn should_round_times_in_the_final_view_in_both_date_systems() {
    let cells = r#"<c r="A1" s="3"><v>0.64604166</v></c><c r="B1" s="3"><v>0.5000057870370371</v></c><c r="C1" s="3"><v>0.99999999</v></c>"#;
    for date1904 in [false, true] {
        let bytes = xlsx_with_zero_row(cells, date1904);
        let options = SpreadsheetOptions {
            final_view: true,
            ..Default::default()
        };
        let (workbook, _) =
            read_excel_bytes_with_options(&bytes, ".xlsx", &SecurityLimits::default(), options).unwrap();
        assert_eq!(
            workbook.sheets[0].table_cells.as_ref().unwrap()[0],
            ["15:30:18", "12:00:01", "00:00:00"],
            "1904 system: {date1904}"
        );
    }
}

#[test]
fn should_round_a_whole_second_format_to_the_nearest_second_in_both_date_systems() {
    let show = |serial: f64, is_1904: bool, code: &str| {
        let value = ExcelDateTime::new(serial, ExcelDateTimeType::DateTime, is_1904);
        crate::extraction::excel::display::display_cell(&Data::DateTime(value), Some(code), true)
    };
    for is_1904 in [false, true] {
        assert_eq!(show(0.64604166, is_1904, "hh:mm:ss"), "15:30:18");
        assert_eq!(show(43_200.5 / 86_400.0, is_1904, "hh:mm:ss"), "12:00:01");
        assert_eq!(show(43_200.499_6 / 86_400.0, is_1904, "hh:mm:ss"), "12:00:00");
        assert_eq!(show(0.99999999, is_1904, "hh:mm:ss"), "00:00:00");
    }
    assert_eq!(
        show(45_356.999_999_999_99, false, "yyyy-mm-dd hh:mm:ss"),
        "2024-03-06 00:00:00"
    );
    assert_eq!(
        show(43_894.999_999_999_99, true, "yyyy-mm-dd hh:mm:ss"),
        "2024-03-06 00:00:00"
    );
    assert_eq!(show(0.64604166, false, "h:mm:ss.00"), "15:30:17.99");
}

#[test]
fn should_round_every_second_of_a_day_to_the_nearest_second_in_both_date_systems() {
    // 2024-03-20 is serial 45370 in the 1900 system and 43908 in the 1904 system.
    for (base, is_1904) in [(45_370.0_f64, false), (43_908.0_f64, true)] {
        let value = |serial: f64| ExcelDateTime::new(serial, ExcelDateTimeType::DateTime, is_1904);
        let shown = |serial: f64| format_cell_to_string(&Data::DateTime(value(serial)));
        let day = shown(base);
        let next_day = shown(base + 1.0);
        for second in 0..86_400_u32 {
            let clock = |total: u32| format!("{:02}:{:02}:{:02}", total / 3600, total / 60 % 60, total % 60);
            let exact = base + f64::from(second) / 86_400.0;
            let expected = if second == 0 {
                day.clone()
            } else {
                format!("{day} {}", clock(second))
            };
            assert_eq!(shown(exact), expected, "exact second {second}, 1904 system: {is_1904}");

            // Half a second later rounds up to the next second, and the end of the day carries into the next date.
            let half = base + (f64::from(second) + 0.5) / 86_400.0;
            let up = second + 1;
            let date = if up == 86_400 { &next_day } else { &day };
            assert_eq!(
                shown(half),
                format!("{date} {}", clock(up % 86_400)),
                "half second after {second}, 1904 system: {is_1904}"
            );

            let time_alone = f64::from(second) / 86_400.0;
            assert_eq!(
                shown(time_alone),
                clock(second),
                "time alone at second {second}, 1904 system: {is_1904}"
            );
            assert_eq!(
                shown((f64::from(second) + 0.5) / 86_400.0),
                clock(up % 86_400),
                "time alone half a second after {second}, 1904 system: {is_1904}"
            );
        }
    }
}

fn xlsx_with_zero_serials(date1904: bool) -> Vec<u8> {
    xlsx_with_zero_row(
        r#"<c r="A1" s="1"><v>0</v></c><c r="B1" s="2"><v>0</v></c><c r="C1" s="2"><v>0.7027777777777777</v></c>"#,
        date1904,
    )
}

fn xlsx_with_styled_zero_row(cells: &str) -> Vec<u8> {
    xlsx_with_zero_row(cells, true)
}

fn xlsx_with_zero_row(cells: &str, date1904: bool) -> Vec<u8> {
    use std::io::Write;
    let original = make_xlsx_with_worksheet(&format!(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1">{cells}</row></sheetData></worksheet>"#
    ));
    let mut archive = zip::ZipArchive::new(Cursor::new(original)).unwrap();
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).unwrap();
        let name = entry.name().unwrap().into_owned();
        let mut xml = String::new();
        entry.read_to_string(&mut xml).unwrap();
        if name == "xl/workbook.xml" && date1904 {
            xml = xml.replace("<sheets>", r#"<workbookPr date1904="1"/><sheets>"#);
        } else if name == "xl/_rels/workbook.xml.rels" {
            xml = xml.replace("</Relationships>", r#"<Relationship Id="rIdStyles" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#);
        }
        writer
            .start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(xml.as_bytes()).unwrap();
    }
    writer
        .start_file("xl/styles.xml", zip::write::SimpleFileOptions::default())
        .unwrap();
    writer
        .write_all(
            br#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
            <numFmts count="3"><numFmt numFmtId="164" formatCode="dd/mm/yyyy"/><numFmt numFmtId="165" formatCode="h:mm"/><numFmt numFmtId="166" formatCode="hh:mm:ss"/></numFmts>
            <cellXfs count="4"><xf numFmtId="0"/><xf numFmtId="164" applyNumberFormat="1"/><xf numFmtId="165" applyNumberFormat="1"/><xf numFmtId="166" applyNumberFormat="1"/></cellXfs>
            </styleSheet>"#,
        )
        .unwrap();
    writer.finish().unwrap().into_inner()
}

fn first_row(bytes: &[u8]) -> Vec<String> {
    let (workbook, _) = read_excel_bytes(bytes, ".xlsx", &SecurityLimits::default()).unwrap();
    workbook.sheets[0].table_cells.as_ref().unwrap()[0].clone()
}

#[test]
fn should_render_a_date_formatted_zero_in_the_1904_system_as_its_epoch_date_gh3441() {
    assert_eq!(first_row(&xlsx_with_zero_serials(true))[0], "1904-01-01");
}

#[test]
fn should_keep_a_time_formatted_zero_in_the_1904_system_as_midnight_gh3441() {
    let row = first_row(&xlsx_with_zero_serials(true));
    assert_eq!(&row[1..], ["00:00:00", "16:52:00"]);
}

#[test]
fn should_keep_serial_zero_in_the_1900_system_as_midnight_gh3441() {
    assert_eq!(
        first_row(&xlsx_with_zero_serials(false)),
        ["00:00:00", "00:00:00", "16:52:00"]
    );
}

#[test]
fn should_read_every_zero_serial_without_cell_styles_as_the_date_for_xls_and_xlsb_gh3441() {
    let zero = Data::DateTime(ExcelDateTime::new(0.0, ExcelDateTimeType::DateTime, true));
    let mut range = calamine::Range::new((0, 0), (0, 1));
    range.set_value((0, 0), zero);
    range.set_value(
        (0, 1),
        Data::DateTime(ExcelDateTime::new(0.5, ExcelDateTimeType::DateTime, true)),
    );
    crate::extraction::excel::datetime::resolve_unstyled_epoch_zero_in_range(&mut range);
    assert_eq!(
        range.get_value((0, 0)),
        Some(&Data::DateTimeIso("1904-01-01".to_owned()))
    );
    assert_eq!(
        range.get_value((0, 1)).map(format_cell_to_string).as_deref(),
        Some("12:00:00")
    );
}

#[test]
fn should_resolve_zero_serials_in_a_1904_sheet_with_many_styled_cells_gh3441() {
    let mut cells = String::from(r#"<c r="A1" s="1"><v>0</v></c><c r="B1" s="2"><v>0</v></c>"#);
    for column in 0..20_000 {
        cells.push_str(&format!(r#"<c r="C{}" s="2"/>"#, column + 1));
    }
    let bytes = xlsx_with_styled_zero_row(&cells);
    let row = first_row(&bytes);
    assert_eq!(&row[..2], ["1904-01-01", "00:00:00"]);
}

#[test]
fn should_classify_the_format_section_that_applies_to_zero_gh3441() {
    use crate::extraction::excel::datetime::is_time_only_format as time_only;
    assert!(time_only("h:mm", None));
    assert!(time_only("hh:mm:ss AM/PM", None));
    assert!(time_only("yyyy-mm-dd;yyyy-mm-dd;hh:mm", None));
    assert!(!time_only("hh:mm;hh:mm;yyyy-mm-dd", None));
    assert!(!time_only("dd/mm/yyyy", None));
    assert!(!time_only("[$-409]d-mmm-yy", None));
    assert!(!time_only("General", Some(30)));
    assert!(time_only("General", Some(20)));
    assert!(!time_only("\"hours\" yyyy", None));
    assert!(!time_only("mmm hh:mm", None));
    assert!(time_only("mm:ss", None));
    assert!(time_only("[h]:mm:ss", None));
    assert!(time_only("hh:mm;hh:mm;[h]:mm", None));
    assert!(time_only("hh:mm;hh:mm;[mm]", None));
    assert!(!time_only("hh:mm;hh:mm;[s] mm", None));
    assert!(!time_only("hh:mm;hh:mm;mm [m]", None));
    assert!(time_only("hh:mm;hh:mm;mm:[ss]", None));
    assert!(!time_only("[$-411]ge hh:mm", None));
    assert!(time_only("B1hh:mm", None));
    assert!(!time_only("bbbb hh:mm", None));
    assert!(!time_only("hh mmm", None));
    assert!(time_only("hh:mm", None));
    assert!(time_only("hh:mm AM/PM", None));
    assert!(time_only("[>0]yyyy-mm-dd;hh:mm", None));
    assert!(!time_only("[=0]yyyy-mm-dd;hh:mm", None));
    assert!(time_only("[>100]yyyy-mm-dd;yyyy-mm-dd;hh:mm", None));
    assert!(time_only("yyyy-mm-dd;[<-5]yyyy-mm-dd;hh:mm", None));
    // Excel fills the cell with `#` here, as no section is for zero.
    assert!(time_only("hh:mm;[>100]yyyy-mm-dd", None));
    assert!(!time_only("yyyy-mm-dd;[>100]hh:mm", None));
    // 255 characters and one more: Excel accepts no longer format.
    assert!(time_only(&format!("hh:mm;hh:mm;hh:mm{}", ";".repeat(238)), None));
    assert!(!time_only(&format!("hh:mm;hh:mm;hh:mm{}", ";".repeat(239)), None));
    assert!(time_only("General", Some(32)));
    assert!(time_only("General", Some(33)));
}

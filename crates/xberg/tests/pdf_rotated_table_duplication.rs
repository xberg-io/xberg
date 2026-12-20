//! A borderless table on a turned page is emitted once, by the table, and not again as prose
//! (xberg-io/xberg#4313). The table's box was computed in the turned text's upright frame, so it
//! covered none of the page's segments. A turned heading on an upright page is dropped only when the
//! table holds its text.
#![cfg(all(feature = "pdf", feature = "tokio-runtime"))]

mod helpers;

use helpers::extract_bytes_document_blocking;
use xberg::{ExtractionConfig, OutputFormat};

const CAPTION: &str = "Table 1. Sampling stations at selected rivers in the state.";
const CLOSING: &str = "The stations above were sampled during the water year.";
const STATIONS: usize = 12;

fn station(row: usize) -> String {
    format!("0109{:04}", row * 37)
}

/// One page read as 792 x 612 landscape, its text turned by `rotation` degrees and `/Rotate`
/// set to match.
fn build_pdf(rotation: i32) -> Vec<u8> {
    let mut content = String::new();
    let mut text = |u: i32, v: i32, value: &str| {
        let (a, b, c, d, e, f) = match rotation {
            0 => (1, 0, 0, 1, u, v),
            90 => (0, 1, -1, 0, 612 - v, u),
            180 => (-1, 0, 0, -1, 792 - u, 612 - v),
            270 => (0, -1, 1, 0, v, 792 - u),
            _ => unreachable!(),
        };
        content.push_str(&format!("BT /F1 10 Tf {a} {b} {c} {d} {e} {f} Tm ({value}) Tj ET\n"));
    };
    let columns = [72, 130, 240, 480, 580];
    text(72, 560, CAPTION);
    for (x, head) in columns
        .into_iter()
        .zip(["Site", "Station", "Name", "Latitude", "Longitude"])
    {
        text(x, 520, head);
    }
    for row in 1..=STATIONS {
        let cells = [
            row.to_string(),
            station(row),
            format!("RIVER STATION {row}"),
            format!("42.{:03}", row * 41),
            format!("71.{:03}", row * 53),
        ];
        for (x, cell) in columns.into_iter().zip(cells) {
            text(x, 520 - 16 * row as i32, &cell);
        }
    }
    text(72, 280, CLOSING);

    let media_box = if rotation % 180 == 0 {
        "0 0 792 612"
    } else {
        "0 0 612 792"
    };
    single_page_pdf(media_box, rotation, &content)
}

fn single_page_pdf(media_box: &str, rotation: i32, content: &str) -> Vec<u8> {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [{media_box}] /Rotate {rotation} /Contents 4 0 R \
             /Resources << /Font << /F1 5 0 R >> >> >>"
        ),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string(),
    ];
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", index + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    pdf
}

#[test]
fn should_emit_a_borderless_table_once_on_a_turned_page() {
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        output_format: OutputFormat::Markdown,
        ..Default::default()
    };
    for rotation in [0, 90, 180, 270] {
        let document = extract_bytes_document_blocking(&build_pdf(rotation), "application/pdf", &config)
            .unwrap_or_else(|error| panic!("rotation {rotation}: {error}"));
        let content = &document.content;

        assert_eq!(document.tables.len(), 1, "rotation {rotation}:\n{content}");
        for row in 1..=STATIONS {
            let count = content.matches(&station(row)).count();
            assert_eq!(count, 1, "rotation {rotation}, station {}:\n{content}", station(row));
        }
        assert_eq!(content.matches(CAPTION).count(), 1, "rotation {rotation}:\n{content}");
        assert_eq!(content.matches(CLOSING).count(), 1, "rotation {rotation}:\n{content}");
        assert!(
            content.find(CAPTION) < content.find(&station(1)),
            "rotation {rotation}: the table moved ahead of its caption:\n{content}"
        );

        let (width, height) = if rotation % 180 == 0 {
            (792.0, 612.0)
        } else {
            (612.0, 792.0)
        };
        let bbox = document.tables[0]
            .bounding_box
            .unwrap_or_else(|| panic!("rotation {rotation}: the table has no box"));
        assert!(
            bbox.x0 >= 0.0 && bbox.y0 >= 0.0 && bbox.x1 <= width && bbox.y1 <= height,
            "rotation {rotation}: {bbox:?} is not on the {width} x {height} page"
        );
    }
}

/// An upright ruled timetable whose column headings are turned a quarter turn, on one or two
/// lines, as New York's subway timetables print them. The body holds the time `2:42`.
fn timetable_pdf() -> Vec<u8> {
    const PITCH: f32 = 26.97;
    const LEFT: f32 = 24.3;
    const HEAD_BOTTOM: f32 = 631.4;
    const ROWS: usize = 14;
    let headings: [&[&str]; 13] = [
        &["Notes"],
        &["South Ferry"],
        &["Chambers St"],
        &["Times Sq", "42 St"],
        &["66 St", "Lincoln Center"],
        &["96 St"],
        &["103 St"],
        &["137 St", "City College"],
        &["168 St", "Washington Hts"],
        &["Dyckman St"],
        &["215 St"],
        &["238 St"],
        &["Van Cortlandt Park", "242 St"],
    ];
    let minutes_from_start = [0, 0, 4, 17, 23, 28, 30, 36, 42, 46, 49, 56, 57];
    let column = |index: usize| LEFT + PITCH * index as f32;
    let row_line = |index: usize| HEAD_BOTTOM - 12.0 * index as f32;

    let mut content = "0.5 w\n".to_string();
    let right = column(headings.len());
    for y in std::iter::once(742.3).chain((0..=ROWS).map(row_line)) {
        content.push_str(&format!("{LEFT} {y} m {right} {y} l S\n"));
    }
    for x in (0..=headings.len()).map(column) {
        content.push_str(&format!("{x} 742.3 m {x} {} l S\n", row_line(ROWS)));
    }
    for (index, lines) in headings.iter().enumerate() {
        let first = column(index) + if lines.len() == 1 { 17.0 } else { 10.6 };
        for (line, text) in lines.iter().enumerate() {
            let x = first + 13.0 * line as f32;
            content.push_str(&format!("BT /F1 10 Tf 0 1 -1 0 {x} 634.8 Tm ({text}) Tj ET\n"));
        }
    }
    for row in 0..ROWS {
        let y = row_line(row + 1) + 3.2;
        for (index, minutes) in minutes_from_start.iter().enumerate().skip(1) {
            let time = 14 * row + minutes;
            let (hour, minute) = ((time / 60 + 11) % 12 + 1, time % 60);
            let x = column(index) + if hour > 9 { 3.0 } else { 5.0 };
            content.push_str(&format!("BT /F1 8 Tf 1 0 0 1 {x} {y} Tm ({hour}:{minute:02}) Tj ET\n"));
        }
    }
    single_page_pdf("0 0 612 792", 0, &content)
}

#[test]
fn should_keep_a_turned_heading_whose_number_the_table_holds_only_as_a_time() {
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        output_format: OutputFormat::Markdown,
        ..Default::default()
    };
    let document = extract_bytes_document_blocking(&timetable_pdf(), "application/pdf", &config)
        .unwrap_or_else(|error| panic!("{error}"));
    let content = &document.content;

    assert_eq!(document.tables.len(), 1, "{content}");
    assert!(
        content.contains("| 2:42 |"),
        "the body must hold the time that reads like the heading's number:\n{content}"
    );
    assert!(content.contains("Van Cortlandt Park 242 St"), "{content}");
}

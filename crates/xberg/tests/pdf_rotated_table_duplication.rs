//! A borderless table on a turned page is emitted once, by the table, and not again as prose
//! (xberg-io/xberg#4313). The table's box was computed in the turned text's upright frame, so it
//! covered none of the page's segments.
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
        disable_ocr: true,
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

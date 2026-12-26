//! A ruled table that carries on over a page break gives one entry per page, and both entries hold
//! the same `table_id` (xberg-io/xberg#5138).
#![cfg(all(feature = "pdf", feature = "tokio-runtime"))]

mod helpers;

use helpers::extract_bytes_document_blocking;
use xberg::{ExtractionConfig, OutputFormat};

/// A ruled three-column table with its header, its top edge at `top` on a page whose MediaBox
/// starts at `origin`.
fn ruled_table(origin: (i32, i32), top: i32, first_item: usize) -> String {
    const COLUMNS: [i32; 4] = [72, 232, 392, 540];
    const PITCH: i32 = 20;
    const ROWS: i32 = 7;
    let (dx, dy) = origin;
    let mut content = "0.5 w\n".to_string();
    for row in 0..=ROWS {
        let y = top - PITCH * row + dy;
        content.push_str(&format!("{} {y} m {} {y} l S\n", COLUMNS[0] + dx, COLUMNS[3] + dx));
    }
    for x in COLUMNS {
        content.push_str(&format!(
            "{0} {1} m {0} {2} l S\n",
            x + dx,
            top + dy,
            top - PITCH * ROWS + dy
        ));
    }
    for row in 0..ROWS {
        let cells = if row == 0 {
            ["Item".to_string(), "Count".to_string(), "Price".to_string()]
        } else {
            let item = first_item + row as usize;
            [format!("Part {item}"), format!("{}", item * 3), format!("{item}.50")]
        };
        for (x, cell) in COLUMNS.into_iter().zip(cells) {
            let y = top - PITCH * (row + 1) + 6 + dy;
            content.push_str(&format!("BT /F1 10 Tf 1 0 0 1 {} {y} Tm ({cell}) Tj ET\n", x + 6 + dx));
        }
    }
    content
}

fn two_page_pdf() -> Vec<u8> {
    let first = ruled_table((0, 0), 212, 0);
    let second = ruled_table((10, 20), 720, 6);
    let page = |media_box: &str, contents: usize| {
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [{media_box}] /Contents {contents} 0 R \
             /Resources << /Font << /F1 7 0 R >> >> >>"
        )
    };
    let stream = |content: &str| format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len());
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_string(),
        page("0 0 612 792", 5),
        page("10 20 622 812", 6),
        stream(&first),
        stream(&second),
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
fn should_share_one_table_id_across_a_page_break() {
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        output_format: OutputFormat::Markdown,
        pages: Some(xberg::PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    let document = extract_bytes_document_blocking(&two_page_pdf(), "application/pdf", &config)
        .unwrap_or_else(|error| panic!("{error}"));
    let content = &document.content;

    assert_eq!(document.tables.len(), 2, "{content}");
    let ids: Vec<_> = document.tables.iter().map(|table| table.table_id.as_deref()).collect();
    assert_eq!(ids, [Some("table-1"), Some("table-1")], "{content}");
    for table in &document.tables {
        assert_eq!(table.cells.len(), 7, "{:?}", table.cells);
    }
    let page_ids: Vec<_> = document
        .pages
        .iter()
        .flatten()
        .flat_map(|page| page.tables.iter().map(|table| table.table_id.as_deref()))
        .collect();
    assert_eq!(page_ids, ids);
}

#![cfg(feature = "pdf")]

//! A page set as two copies of one table side by side, the left copy written to the content stream
//! before the right, reads left copy then right copy whether or not the producer tagged the header
//! cells as untyped pagination. Both pages are built from scratch on a landscape sheet with a
//! different type size, offset and header than the IRS tax tables the behaviour was found on.

mod helpers;

use helpers::extract_bytes_document_blocking;
use xberg::{ExtractionConfig, OutputFormat};

const PAGE_WIDTH: i32 = 842;
const PAGE_HEIGHT: i32 = 595;
const COPY_OFFSET: i32 = 410;
const LEFT_EDGE: i32 = 40;
const COLUMN_OFFSETS: [i32; 3] = [0, 130, 260];
const HEADER_CELLS: [[&str; 3]; 3] = [
    ["Taxable", "income", "bracket"],
    ["Unmarried filers", "with one or", "more children"],
    ["Joint filers", "with children", "in the home"],
];
const CAPTION: &str = "Eligible households are";
const TAG: &str = "/Artifact << /Type /Pagination >> BDC";

struct Cell {
    x: i32,
    y: i32,
    text: String,
    tagged: bool,
}

/// One copy of the table: the caption over two columns, the three stacked header cells written
/// column by column, then the rows written row by row.
fn copy(left: i32, rows: &[[&str; 3]], tag_header: bool) -> Vec<Cell> {
    let cell = |x: i32, y: i32, text: &str, tagged: bool| Cell {
        x,
        y,
        text: text.to_string(),
        tagged,
    };
    let mut cells = vec![cell(left + COLUMN_OFFSETS[1], 520, CAPTION, tag_header)];
    for (column, texts) in HEADER_CELLS.iter().enumerate() {
        for (line, text) in texts.iter().enumerate() {
            cells.push(cell(
                left + COLUMN_OFFSETS[column],
                500 - 14 * line as i32,
                text,
                tag_header,
            ));
        }
    }
    for (row, values) in rows.iter().enumerate() {
        for (column, value) in values.iter().enumerate() {
            cells.push(cell(left + COLUMN_OFFSETS[column], 440 - 18 * row as i32, value, false));
        }
    }
    cells
}

fn pdf(tag_header: bool) -> Vec<u8> {
    let left_rows = [
        ["1,000", "210", "340"],
        ["1,050", "205", "335"],
        ["1,100", "200", "330"],
    ];
    let right_rows = [
        ["8,000", "880", "990"],
        ["8,050", "875", "985"],
        ["8,100", "870", "980"],
    ];
    let mut cells = copy(LEFT_EDGE, &left_rows, tag_header);
    cells.extend(copy(LEFT_EDGE + COPY_OFFSET, &right_rows, tag_header));
    let mut content = String::new();
    for cell in &cells {
        let show = format!("BT /F1 11 Tf 1 0 0 1 {} {} Tm ({}) Tj ET\n", cell.x, cell.y, cell.text);
        if cell.tagged {
            content.push_str(&format!("{TAG}\n{show}EMC\n"));
        } else {
            content.push_str(&show);
        }
    }
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [4 0 R] /Count 1 >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {PAGE_WIDTH} {PAGE_HEIGHT}] /Contents 5 0 R \
             /Resources << /Font << /F1 3 0 R >> >> >>"
        ),
        format!("<< /Length {} >>\nstream\n{content}endstream", content.len()),
    ];
    let mut out = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.push_str(&format!("{} 0 obj\n{object}\nendobj\n", index + 1));
    }
    let xref = out.len();
    out.push_str(&format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1));
    for offset in offsets {
        out.push_str(&format!("{offset:010} 00000 n \n"));
    }
    out.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    ));
    out.into_bytes()
}

fn markdown(tag_header: bool) -> String {
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        enable_quality_processing: false,
        output_format: OutputFormat::Markdown,
        ..Default::default()
    };
    extract_bytes_document_blocking(&pdf(tag_header), "application/pdf", &config)
        .unwrap()
        .content
}

fn header_text() -> String {
    let texts: Vec<&str> = std::iter::once(CAPTION)
        .chain(HEADER_CELLS.iter().flatten().copied())
        .collect();
    texts.join(" ")
}

fn assert_repeated_halves(content: &str) {
    assert_eq!(content.matches(CAPTION).count(), 2, "{content}");

    // Only the caption's paragraph break may change. The full header pair must
    // still occur together in copy order, with each caption attached to its titles.
    let joined = content.replace(&format!("{CAPTION}\n\n"), &format!("{CAPTION} "));
    let header = header_text();
    assert!(joined.contains(&format!("{header}\n\n{header}")), "{content}");

    let numbers: Vec<&str> = content
        .split(|c: char| !c.is_ascii_digit() && c != ',')
        .filter(|part| part.bytes().any(|byte| byte.is_ascii_digit()))
        .collect();
    assert_eq!(
        numbers,
        [
            "1,000", "210", "340", "1,050", "205", "335", "1,100", "200", "330", "8,000", "880", "990", "8,050", "875",
            "985", "8,100", "870", "980",
        ],
        "{content}"
    );
}

#[test]
fn left_copy_reads_before_right_copy_when_the_header_cells_are_untagged() {
    assert_repeated_halves(&markdown(false));
}

#[test]
fn left_copy_reads_before_right_copy_when_the_header_cells_are_tagged_untyped_pagination() {
    assert_repeated_halves(&markdown(true));
}

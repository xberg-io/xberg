//! Regressions for #4944 and #4945: a vertical-writing span's box covers the whole physical
//! column, so reading order and plain-text spacing must use its top/start and font size rather
//! than its lower edge and column length.

#![cfg(feature = "pdf")]

mod helpers;
use helpers::extract_bytes_document_blocking;
use xberg::{ExtractionConfig, OcrMode, OutputFormat};

const GREEK_NINE: &str = "αβγδεζηθι";
const GREEK_SIX: &str = "νξοπρς";
const GREEK_TWELVE: &str = "αβγδεζηθικλμ";
const GREEK_TEN: &str = "αβγδεζηθικ";

fn build_pdf(content: &str) -> Vec<u8> {
    let cmap = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap \
        1 begincodespacerange <0000> <FFFF> endcodespacerange \
        1 beginbfrange <0041> <0054> <03B1> endbfrange endcmap end end";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 6 0 R /F2 8 0 R >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        format!("<< /Length {} >>\nstream\n{cmap}\nendstream", cmap.len()),
        "<< /Type /Font /Subtype /Type0 /BaseFont /Vert /Encoding /Identity-V \
         /DescendantFonts [7 0 R] /ToUnicode 5 0 R >>"
            .to_string(),
        "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Vert /DW 600 \
         /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> >>"
            .to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    let mut data = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (number, body) in objects.iter().enumerate() {
        offsets.push(data.len());
        data.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", number + 1).as_bytes());
    }
    let start = data.len();
    data.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        data.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    data.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    data
}

fn column(x: f32, y: f32, letters: usize, first: usize) -> String {
    let codes: String = (0..letters).map(|i| format!("{:04X}", 0x41 + first + i)).collect();
    format!("BT /F1 20 Tf {x} {y} Td <{codes}> Tj ET\n")
}

fn columns_pdf() -> Vec<u8> {
    // Right to left: 12 letters at x=500, 6 letters from the 13th at x=470, 9 letters at x=440.
    build_pdf(
        &[
            column(500.0, 720.0, 12, 0),
            column(470.0, 720.0, 6, 12),
            column(440.0, 720.0, 9, 0),
        ]
        .concat(),
    )
}

fn equal_height_columns_pdf() -> Vec<u8> {
    // Three 6-letter columns starting at the same height: right to left 12th, 6th, first letter.
    build_pdf(
        &[
            column(500.0, 720.0, 6, 12),
            column(470.0, 720.0, 6, 6),
            column(440.0, 720.0, 6, 0),
        ]
        .concat(),
    )
}

fn side_pdf() -> Vec<u8> {
    let lines: String = (0..20)
        .map(|i| {
            format!(
                "BT /F2 12 Tf 80 {} Td (alpha{i} bravo{i} charlie{i} delta{i} echo{i}) Tj ET\n",
                700 - 16 * i
            )
        })
        .collect();
    build_pdf(&(column(560.0, 700.0, 10, 0) + &lines))
}

fn extract(pdf: &[u8], output_format: OutputFormat) -> String {
    let config = ExtractionConfig {
        use_cache: false,
        output_format,
        ocr_mode: OcrMode::Disabled,
        ..Default::default()
    };
    extract_bytes_document_blocking(pdf, "application/pdf", &config)
        .expect("extract vertical-column PDF")
        .content
}

#[test]
fn vertical_column_reading_order_does_not_depend_on_column_length() {
    // Right to left like pdftotext: the 12-letter column at x=500, then 6 at x=470, then 9 at x=440.
    let expected = format!("{GREEK_TWELVE} {GREEK_SIX} {GREEK_NINE}");
    for output_format in [OutputFormat::Markdown, OutputFormat::Plain] {
        let content = extract(&columns_pdf(), output_format.clone());
        assert_eq!(content.trim(), expected, "output format {output_format:?}");
    }
}

#[test]
fn equal_height_vertical_columns_read_right_to_left() {
    let expected = "νξοπρς ηθικλμ αβγδεζ";
    for output_format in [OutputFormat::Markdown, OutputFormat::Plain] {
        let content = extract(&equal_height_columns_pdf(), output_format.clone());
        assert_eq!(content.trim(), expected, "output format {output_format:?}");
    }
}

#[test]
fn vertical_side_column_stays_at_its_start_line_in_markdown() {
    let content = extract(&side_pdf(), OutputFormat::Markdown);
    let column_at = content.find(GREEK_TEN).expect("side column present");
    let first_line = content.find("alpha0").expect("first paragraph line present");
    let next_line = content.find("alpha1").expect("second paragraph line present");
    let last_line = content.find("alpha19").expect("last paragraph line present");
    assert!(
        first_line < column_at && column_at < next_line && column_at < last_line,
        "side column must stay beside its starting line, before alpha1:\n{content}"
    );
}

#[test]
fn plain_vertical_columns_are_separated_by_spaces() {
    let content = extract(&columns_pdf(), OutputFormat::Plain);
    let words: Vec<&str> = content.split_whitespace().collect();
    assert_eq!(words, [GREEK_TWELVE, GREEK_SIX, GREEK_NINE]);
}

#[test]
fn plain_side_column_is_separated_from_the_next_word() {
    let content = extract(&side_pdf(), OutputFormat::Plain);
    assert!(
        !content.contains(&format!("{GREEK_TEN}alpha")),
        "side column and next word must not be joined:\n{content}"
    );
    let lines: Vec<&str> = content.lines().collect();
    assert_eq!(
        lines.first().copied(),
        Some("alpha0 bravo0 charlie0 delta0 echo0 αβγδεζηθικ")
    );
    assert_eq!(lines.get(1).copied(), Some("alpha1 bravo1 charlie1 delta1 echo1"));
}

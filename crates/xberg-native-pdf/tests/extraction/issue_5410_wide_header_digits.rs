//! A header number set with wide character spacing keeps each digit in its own column (#5410).

use crate::common;
use xberg_native_pdf::PdfDocument;

fn wide_pdf(digits: &str) -> Vec<u8> {
    let mut draw = vec!["BT /Helvetica 8 Tf 1 0 0 1 60 720 Tm (Month) Tj 0 Tc ET".to_string()];
    draw.push(format!(
        "BT /Helvetica 1 Tf 8 0 0 8 60 700 Tm 4.544 Tc ({digits}) Tj 0 Tc (9) Tj ET"
    ));
    for row in 0..6 {
        for column in 0..=digits.len() {
            draw.push(format!(
                "BT /Helvetica 8 Tf 1 0 0 1 {:.1} {} Tm ({}.{}5) Tj ET",
                60.0 + 40.8 * column as f32,
                684 - 14 * row,
                row + 1,
                column + 1
            ));
        }
    }
    let content = draw.join("\n");
    common::build_pdf_with_standard_fonts(content.as_bytes(), b"/Type /Page /Parent 2 0 R /MediaBox [0 0 612 792]")
}

#[test]
fn wide_tracked_header_digits_split_at_their_column_gaps() {
    for (digits, expected_header, expected_row) in [
        ("78", "7 8 9", "1.15 1.25 1.35"),
        ("678", "6 7 8 9", "1.15 1.25 1.35 1.45"),
    ] {
        let document = PdfDocument::from_bytes(wide_pdf(digits)).expect("open wide header PDF");
        let text = document.extract_text(0).expect("extract text");
        let lines: Vec<&str> = text.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
        assert_eq!(lines[0], "Month", "{digits}");
        assert_eq!(lines[1], expected_header, "{digits}");
        assert_eq!(lines[2], expected_row, "{digits}");
    }
}

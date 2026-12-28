//! A sideways line between two columns is measured by the box it paints, not the
//! run-local box that puts its advance along page x (GH#4864).
//!
//! `with.pdf` differs from `without.pdf` by one 90-degree line standing wholly in the
//! gutter between a two-column page's columns. Its stored box is level and reaches into
//! the right column; measuring that box puts the line inside the right column's rows and
//! splits a wrapped sentence around it. Its page-space box is narrow and tall in the
//! gutter, so the right column keeps reading as one paragraph and the turned line stands
//! outside it.
//!
//! Hand-built synthetic PDF; no third-party fixture.

#![cfg(feature = "pdf")]

mod helpers;
use helpers::extract_bytes_document_blocking;

use xberg::core::config::{ExtractionConfig, OutputFormat};

const LEFT: [&str; 10] = [
    "The committee met in the north hall",
    "and heard the report of the year.",
    "Spending on the library rose again",
    "while the pool stayed closed for",
    "repairs to the roof and the pumps.",
    "Members asked for a new schedule",
    "before the end of the autumn term.",
    "The chair will bring a draft back",
    "at the next meeting in November.",
    "No other business was raised.",
];

const RIGHT: [&str; 10] = [
    "Visitors may park behind the hall",
    "on weekdays after half past five.",
    "The side door is locked at night.",
    "Please sign the book at the desk",
    "and take a badge from the tray.",
    "Return the badge when you leave.",
    "Coffee is served in the lobby.",
    "Minutes are posted each Friday.",
    "Copies cost ten cents a page.",
    "The office is closed on Sunday.",
];

fn line(x: i32, y: i32, text: &str) -> String {
    format!("BT /F1 9 Tf {x} {y} Td ({text}) Tj ET")
}

fn page(turned: bool) -> Vec<u8> {
    let mut body: Vec<String> = Vec::new();
    for (x, column) in [(72, LEFT), (290, RIGHT)] {
        for (index, text) in column.iter().enumerate() {
            body.push(line(x, 700 - 12 * index as i32, text));
        }
    }
    if turned {
        body.push("BT /F1 8 Tf 0 -1 1 0 270 660 Tm (ARCHIVE COPY 0007) Tj ET".to_string());
    }
    let stream = body.join("\n").into_bytes();
    let objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
           /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_vec(),
        [
            format!("<< /Length {} >>\nstream\n", stream.len()).into_bytes(),
            stream,
            b"\nendstream".to_vec(),
        ]
        .concat(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (number, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", number + 1).as_bytes());
        pdf.extend_from_slice(object);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let start = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    pdf
}

fn extract(pdf: &[u8], output_format: OutputFormat) -> String {
    let config = ExtractionConfig {
        output_format,
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        ..ExtractionConfig::default()
    };
    extract_bytes_document_blocking(pdf, "application/pdf", &config)
        .expect("synthetic PDF extraction must succeed")
        .content
}

fn compact(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn assert_turned_line_stays_outside_right_column(output_format: OutputFormat, label: &str) {
    let without = extract(&page(false), output_format.clone());
    let with = extract(&page(true), output_format);

    let without_text = compact(&without);
    let with_text = compact(&with);
    let right_paragraph = RIGHT.join(" ");
    assert!(
        without_text.contains(&right_paragraph),
        "{label}: the control must read the right column as one paragraph:\n{without_text}"
    );
    assert!(
        with_text.contains(&right_paragraph),
        "{label}: the turned line must not split the right column's sentence:\n{with_text}"
    );
    assert!(
        with_text.contains("ARCHIVE COPY 0007"),
        "{label}: the turned line must be kept:\n{with_text}"
    );
    let without_line = with_text
        .replacen(" ARCHIVE COPY 0007", "", 1)
        .replacen("ARCHIVE COPY 0007 ", "", 1);
    assert_eq!(
        compact(&without_line),
        without_text,
        "{label}: the page must read as the control apart from the turned line:\nwith: {with_text}\nwithout: {without_text}"
    );
}

#[test]
fn markdown_sideways_line_in_the_gutter_does_not_split_the_right_column_sentence() {
    assert_turned_line_stays_outside_right_column(OutputFormat::Markdown, "markdown");
}

#[test]
fn plain_sideways_line_in_the_gutter_does_not_split_the_right_column_sentence() {
    assert_turned_line_stays_outside_right_column(OutputFormat::Plain, "plain");
}

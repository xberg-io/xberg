//! One-line entries set at a loose pitch below a tight paragraph stay one paragraph each
//! (xberg-io/xberg#3987). The entries end well short of the column, so they are paragraphs
//! with space after rather than the lines of one wrapped block.

#![cfg(feature = "pdf")]

mod helpers;

use helpers::extract_bytes_document_blocking;
use xberg::core::config::ExtractionConfig;
use xberg::{OutputFormat, ResultFormat};

fn build(stream: &str) -> Vec<u8> {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_owned(),
        format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_owned(),
    ];
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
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

/// A three-line paragraph at `tight` points of pitch and `size` points, then `days` one per
/// line at `loose` points of pitch.
fn page(size: u32, tight: f32, loose: f32, days: &[&str]) -> Vec<u8> {
    let paragraph = [
        "The office opens at eight in the morning and closes at noon on",
        "weekdays. Visitors bring a valid identity card and the letter",
        "they received by post.",
    ];
    let mut lines: Vec<(f32, &str)> = paragraph
        .iter()
        .enumerate()
        .map(|(k, t)| (720.0 - tight * k as f32, *t))
        .collect();
    let last = 720.0 - tight * 2.0;
    lines.extend(
        days.iter()
            .enumerate()
            .map(|(k, d)| (last - loose * (k + 1) as f32, *d)),
    );
    let stream: String = lines
        .iter()
        .map(|(y, t)| format!("BT /F1 {size} Tf 72 {y} Td ({t}) Tj ET\n"))
        .collect();
    build(&stream)
}

fn content(pdf: &[u8]) -> String {
    let config = ExtractionConfig {
        disable_ocr: true,
        use_cache: false,
        result_format: ResultFormat::Unified,
        output_format: OutputFormat::Markdown,
        ..Default::default()
    };
    extract_bytes_document_blocking(pdf, "application/pdf", &config)
        .unwrap()
        .content
}

fn paragraphs(content: &str) -> Vec<&str> {
    content.split("\n\n").filter(|p| !p.trim().is_empty()).collect()
}

const DAYS: [&str; 4] = [
    "Monday 8 to 12",
    "Tuesday 8 to 12",
    "Wednesday closed",
    "Thursday 8 to 12",
];

#[test]
fn loose_one_line_entries_below_a_tight_paragraph_stay_separate() {
    let content = content(&page(10, 16.0, 23.0, &DAYS));
    let paragraphs = paragraphs(&content);
    assert_eq!(paragraphs.len(), 5, "{content}");
    for (paragraph, day) in paragraphs[1..].iter().zip(DAYS) {
        assert_eq!(paragraph.trim(), day, "{content}");
    }
}

/// Larger type at a different pitch ratio: the thresholds follow the page's own line heights.
#[test]
fn loose_one_line_entries_stay_separate_at_another_geometry() {
    let content = content(&page(14, 22.0, 34.0, &DAYS));
    assert_eq!(paragraphs(&content).len(), 5, "{content}");
}

const CLOSING: [&str; 3] = [
    "Visitors who cannot come in person may write to the office and",
    "ask for an appointment by post. The office answers every letter",
    "within two weeks of receiving it.",
];

/// Six entries between two tight paragraphs: the second paragraph's first words do not join
/// the last entry.
#[test]
fn loose_one_line_entries_between_two_tight_paragraphs_stay_separate() {
    let days = [
        "Monday 8 to 12",
        "Tuesday 8 to 12",
        "Wednesday closed",
        "Thursday 8 to 12",
        "Friday 8 to 11",
        "Saturday closed",
    ];
    let mut stream = String::new();
    let paragraph = [
        "The office opens at eight in the morning and closes at noon on",
        "weekdays. Visitors bring a valid identity card and the letter",
        "they received by post.",
    ];
    for (k, text) in paragraph.iter().enumerate() {
        stream += &format!("BT /F1 10 Tf 72 {} Td ({text}) Tj ET\n", 720.0 - 16.0 * k as f32);
    }
    for (k, day) in days.iter().enumerate() {
        stream += &format!("BT /F1 10 Tf 72 {} Td ({day}) Tj ET\n", 688.0 - 23.0 * (k + 1) as f32);
    }
    let last = 688.0 - 23.0 * days.len() as f32;
    for (k, text) in CLOSING.iter().enumerate() {
        stream += &format!("BT /F1 10 Tf 72 {} Td ({text}) Tj ET\n", last - 23.0 - 16.0 * k as f32);
    }

    let content = content(&build(&stream));
    let paragraphs = paragraphs(&content);
    assert_eq!(paragraphs.len(), 8, "{content}");
    for (paragraph, day) in paragraphs[1..7].iter().zip(days) {
        assert_eq!(paragraph.trim(), day, "{content}");
    }
}

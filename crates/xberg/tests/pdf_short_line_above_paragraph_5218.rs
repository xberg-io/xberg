//! A short line set far right of the column stays its own paragraph above a lower-case paragraph
//! and across a 17 pt gap (#5218).
#![cfg(feature = "pdf")]

mod helpers;
use helpers::extract_bytes_document_blocking;
use xberg::core::config::{ExtractionConfig, OutputFormat};

const PDF_MIME: &str = "application/pdf";
const ABOVE: [&str; 3] = [
    "The text above the short line fills the whole",
    "width of the column in two lines and it ends here.",
    "A third line follows it at once and is long too.",
];
const LOWER: [&str; 3] = [
    "for the first harbour and the best lamps, which the",
    "keeper put into five groups, and those of group",
    "one burn all night.",
];
const UPPER: [&str; 3] = [
    "For the first harbour and the best lamps, which the",
    "keeper put into five groups, and those of group",
    "one burn all night.",
];

fn line(x: u32, y: u32, text: &str) -> String {
    format!("BT /F1 10 Tf 1 0 0 1 {x} {y} Tm ({text}) Tj ET\n")
}

fn page(below: &[&str; 3], gap: u32) -> String {
    let mut content = String::new();
    for (row, text) in ABOVE.iter().enumerate() {
        content.push_str(&line(315, 400 - 12 * row as u32, text));
    }
    content.push_str(&line(432, 342, "Summary of results"));
    for (row, text) in below.iter().enumerate() {
        content.push_str(&line(315, 342 - gap - 12 * row as u32, text));
    }
    content
}

fn markdown(content: &str) -> String {
    let body = content.as_bytes();
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{}\nendstream", body.len(), content),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman /Encoding /WinAnsiEncoding >>".to_string(),
    ];
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{}\nendobj\n", index + 1, object).as_bytes());
    }
    let xref = pdf.len();
    let size = objects.len() + 1;
    pdf.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    let config = ExtractionConfig {
        output_format: OutputFormat::Markdown,
        use_cache: false,
        ..Default::default()
    };
    extract_bytes_document_blocking(&pdf, PDF_MIME, &config)
        .expect("fixture must extract")
        .content
}

#[test]
fn short_line_stays_apart_above_lower_and_upper_case_paragraphs_at_17_and_20_points() {
    for (name, below, gap) in [
        ("lower-17", &LOWER, 17),
        ("lower-20", &LOWER, 20),
        ("upper-17", &UPPER, 17),
        ("upper-20", &UPPER, 20),
    ] {
        let content = markdown(&page(below, gap));
        let expected = format!("{}\n\n{}", "Summary of results", below.join(" "));
        assert!(content.contains(&expected), "{name}: {content}");
        assert!(
            !content.contains("Summary of results for") && !content.contains("Summary of results For"),
            "{name} merged the short line into the paragraph: {content}"
        );
    }
}

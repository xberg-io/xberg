//! The generator of #6197 through the public Plain and Markdown output: a heading whose letter spacing is a
//! `TJ` offset after every letter, or a `Tc`.
#![cfg(feature = "pdf")]

mod helpers;
use helpers::extract_bytes_document_blocking;
use xberg::core::config::{ExtractionConfig, OutputFormat};

const HEADING: &str = "TABLE OF WATER LEVELS";
const BODY: &str = "The harbor office reads the levels each morning.";

/// The PDF of the issue's `heading.py`, with `show` drawing the heading.
fn heading_pdf(show: &str) -> Vec<u8> {
    let content = format!("BT /F1 12 Tf 1 0 0 1 72 700 Tm {show} 1 0 0 1 72 670 Tm ({BODY}) Tj ET");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    let mut pdf = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.push_str(&format!("{} 0 obj\n{object}\nendobj\n", index + 1));
    }
    let xref = pdf.len();
    pdf.push_str("xref\n0 6\n0000000000 65535 f \n");
    for offset in offsets {
        pdf.push_str(&format!("{offset:010} 00000 n \n"));
    }
    pdf.push_str(&format!(
        "trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
    ));
    pdf.into_bytes()
}

/// The text that `show` gives, its words one space apart: Markdown joins the two lines to one paragraph.
fn text(show: &str, output_format: OutputFormat) -> String {
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        output_format,
        ..Default::default()
    };
    let content = extract_bytes_document_blocking(&heading_pdf(show), "application/pdf", &config)
        .unwrap()
        .content;
    content.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn a_heading_spaced_by_offsets_keeps_its_words() {
    for offset in [120, 130, 150, 300] {
        let strings: String = HEADING.chars().map(|c| format!("({c}) -{offset} ")).collect();
        for format in [OutputFormat::Plain, OutputFormat::Markdown] {
            let text = text(&format!("[{strings}] TJ"), format.clone());
            assert_eq!(text, format!("{HEADING} {BODY}"), "{format:?}, offset -{offset}");
        }
    }
}

#[test]
fn a_heading_spaced_by_tc_keeps_its_words() {
    for format in [OutputFormat::Plain, OutputFormat::Markdown] {
        let text = text(&format!("1.800 Tc ({HEADING}) Tj 0 Tc"), format.clone());
        assert_eq!(text, format!("{HEADING} {BODY}"), "{format:?}");
    }
}

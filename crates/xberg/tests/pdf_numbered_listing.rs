//! A line-numbered code listing keeps one output line per printed line (xberg-io/xberg#4260).
#![cfg(all(feature = "pdf", feature = "tokio-runtime"))]

mod helpers;

use helpers::extract_bytes_document_blocking;
use xberg::{ExtractionConfig, OutputFormat};

/// One page with a listing as a LaTeX listing sets it: Helvetica numbers right-aligned in a
/// gutter, Courier code beside them, and one wrapped line that holds only digits.
fn listing_pdf() -> Vec<u8> {
    let mut content = String::new();
    let mut text = |font: &str, x: f32, y: u32, value: &str| {
        content.push_str(&format!("BT /{font} 10 Tf 1 0 0 1 {x} {y} Tm ({value}) Tj ET\n"));
    };
    text("F1", 72.0, 730, "The listing below configures the application.");
    let lines = [
        (Some(1), 0, "defmodule Demo do"),
        (Some(2), 2, "def options, do: [port:"),
        (None, 4, "8080"),
        (Some(3), 2, "]"),
        (Some(4), 0, "end"),
    ];
    for (row, (number, column, code)) in lines.into_iter().enumerate() {
        let y = 700 - 12 * row as u32;
        if let Some(number) = number {
            text("F1", 74.0, y, &number.to_string());
        }
        text("F2", 90.0 + 6.0 * column as f32, y, code);
    }
    text("F1", 72.0, 600, "The prose resumes after the listing.");
    single_page_pdf(&content)
}

fn single_page_pdf(content: &str) -> Vec<u8> {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R /F2 6 0 R >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Courier /Encoding /WinAnsiEncoding >>".to_string(),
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

/// Footnotes set as the two cited public pages set them: a small proportional number on a
/// slightly higher baseline, a gap before Courier text, and proportional prose on the same
/// row that puts the monospace run back into the paragraph.
fn footnote_pdf() -> Vec<u8> {
    let mut content = String::new();
    let mut text = |font: &str, size: f32, x: f32, y: f32, value: &str| {
        content.push_str(&format!("BT /{font} {size} Tf 1 0 0 1 {x} {y} Tm ({value}) Tj ET\n"));
    };
    text("F1", 10.0, 72.0, 740.0, "The footnotes follow the article.");
    text("F1", 6.0, 83.089, 702.8, "4");
    text(
        "F2",
        8.0,
        87.0,
        700.112,
        "git clone https://github.com/lwiest/StarRaiders",
    );
    text("F1", 8.0, 310.0, 700.112, "or");
    text("F2", 8.0, 325.0, 700.112, "unzip pocorgtfo13.pdf StarRaiders.zip");
    text("F1", 6.0, 42.24, 662.8, "14");
    text("F2", 8.0, 49.5, 660.112, "http://yurichev.com/mirrors/x86-timing.pdf");
    text("F1", 8.0, 230.0, 660.112, "]");
    text("F1", 10.0, 72.0, 600.0, "The article resumes here.");
    single_page_pdf(&content)
}

/// The double-spaced listing from #4584, with row 4 an empty source line.
fn blank_numbered_row_pdf() -> Vec<u8> {
    let mut content = String::new();
    let mut text = |font: &str, size: f32, x: f32, y: f32, value: &str| {
        content.push_str(&format!("BT /{font} {size} Tf 1 0 0 1 {x} {y} Tm ({value}) Tj ET\n"));
    };
    text("F1", 10.0, 72.0, 740.0, "The listing below configures the application.");
    let lines: [(u32, Option<&str>); 6] = [
        (1, Some("def run(a) do")),
        (2, Some("x = a + 1")),
        (3, Some("y = x * 2")),
        (4, None),
        (5, Some("z = y - 1")),
        (6, Some("end")),
    ];
    for (row, (number, code)) in lines.into_iter().enumerate() {
        let y = 700.0 - 24.0 * row as f32;
        text("F1", 6.0, 74.0, y, &number.to_string());
        if let Some(code) = code {
            text("F2", 10.0, 90.0, y, code);
        }
    }
    text("F1", 10.0, 72.0, 520.0, "The prose resumes after the listing.");
    single_page_pdf(&content)
}

#[test]
fn should_keep_the_space_after_a_footnote_number_before_monospace() {
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        output_format: OutputFormat::Markdown,
        ..Default::default()
    };

    let document = extract_bytes_document_blocking(&footnote_pdf(), "application/pdf", &config).expect("extract");

    assert!(
        document
            .content
            .contains("4 git clone https://github.com/lwiest/StarRaiders or unzip pocorgtfo13.pdf StarRaiders.zip"),
        "{}",
        document.content
    );
    assert!(
        document
            .content
            .contains("14 http://yurichev.com/mirrors/x86-timing.pdf"),
        "{}",
        document.content
    );
}

#[test]
fn should_keep_a_numbered_listing_with_a_blank_row_in_one_block() {
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        output_format: OutputFormat::Markdown,
        ..Default::default()
    };

    let document =
        extract_bytes_document_blocking(&blank_numbered_row_pdf(), "application/pdf", &config).expect("extract");

    let listing = "```\n1 def run(a) do\n2 x = a + 1\n3 y = x * 2\n4\n5 z = y - 1\n6 end\n```";
    assert!(document.content.contains(listing), "{}", document.content);
    assert!(document.tables.is_empty(), "{:?}", document.tables);
}

#[test]
fn should_extract_a_numbered_listing_as_a_code_block() {
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        output_format: OutputFormat::Markdown,
        ..Default::default()
    };

    let document = extract_bytes_document_blocking(&listing_pdf(), "application/pdf", &config).expect("extract");

    let listing = "```\n1 defmodule Demo do\n2   def options, do: [port:\n      8080\n3   ]\n4 end\n```";
    assert!(document.content.contains(listing), "{}", document.content);
    assert!(document.tables.is_empty(), "{:?}", document.tables);
}

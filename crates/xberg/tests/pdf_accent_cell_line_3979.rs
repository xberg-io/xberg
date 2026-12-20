//! A wrapped line in a ruled table cell opens with a spacing accent that a `TJ` kern draws
//! over its letter (xberg-io/xberg#3979). The table cell holds the line with the accent
//! composed (`École du nord`), while the page's body text keeps the accent apart
//! (`´Ecole du nord`), so the body copy of the line was not recognised as the cell's text and
//! was extracted a second time after the table.

#![cfg(feature = "pdf")]

mod helpers;

use helpers::extract_bytes_document_blocking;
use xberg::core::config::ExtractionConfig;
use xberg::{OutputFormat, ResultFormat};

fn build(stream: &str) -> Vec<u8> {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R /F2 6 0 R >> >> \
         /Contents 4 0 R >>"
            .to_owned(),
        format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_owned(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>".to_owned(),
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

fn text(font: &str, size: u32, x: u32, y: u32, text: &str) -> String {
    format!("BT /{font} {size} Tf 1 0 0 1 {x} {y} Tm ({text}) Tj ET\n")
}

/// A heading, a paragraph and a three-item list over a ruled two-column table whose `Notes`
/// cell wraps onto a second line drawn as `[(accent) kern (Ecole du nord)] TJ`.
fn cell_line_pdf(accent: &str, kern: u32) -> Vec<u8> {
    ruled_cell_pdf(&format!(
        "BT /F1 10 Tf 1 0 0 1 184 576 Tm [({accent}) {kern} (Ecole du nord)] TJ ET"
    ))
}

/// The same page with `second_line` drawn as the cell's wrapped line.
fn ruled_cell_pdf(second_line: &str) -> Vec<u8> {
    let mut stream = text("F2", 18, 78, 746, "Depots")
        + &text("F1", 10, 78, 726, "A short opening paragraph.")
        + &text("F2", 14, 78, 708, "Items")
        + &text("F1", 10, 78, 688, "- First item.")
        + &text("F1", 10, 78, 676, "- Second item.")
        + &text("F1", 10, 78, 664, "- Third item.")
        + "0.5 w\n";
    for y in [640, 600, 560] {
        stream += &format!("78 {y} m 478 {y} l S\n");
    }
    for x in [78, 178, 478] {
        stream += &format!("{x} 560 m {x} 640 l S\n");
    }
    stream += &(text("F2", 10, 84, 624, "Depot")
        + &text("F2", 10, 184, 624, "Notes")
        + &text("F1", 10, 84, 584, "North")
        + &text("F1", 10, 184, 588, "The bus stops in front of the"));
    stream += second_line;
    build(&stream)
}

fn content(pdf: &[u8]) -> String {
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        result_format: ResultFormat::Unified,
        output_format: OutputFormat::Markdown,
        ..Default::default()
    };
    extract_bytes_document_blocking(pdf, "application/pdf", &config)
        .unwrap()
        .content
}

#[test]
fn cell_line_opening_with_a_composed_accent_is_extracted_once() {
    for (accent, letter) in [("\\264", "\u{c9}"), ("\\140", "\u{c8}")] {
        let content = content(&cell_line_pdf(accent, 250));
        assert!(
            content.contains(&format!(
                "| North | The bus stops in front of the {letter}cole du nord |"
            )),
            "{content}"
        );
        assert_eq!(content.matches("cole du nord").count(), 1, "{content}");
    }
}

#[test]
fn cell_line_without_an_accent_is_extracted_once() {
    let content = content(&cell_line_pdf("", 0));
    assert!(
        content.contains("| North | The bus stops in front of the Ecole du nord |"),
        "{content}"
    );
    assert_eq!(content.matches("cole du nord").count(), 1, "{content}");
}

/// `Fro` and then a diaeresis drawn back over its `o`, as `(Fro)(\250hlich)`: the cell
/// composes it with the letter before it (`Fröhlich`), while the body holds two runs, `Fro`
/// and `¨hlich du nord`, neither of which is a cell word on its own.
#[test]
fn cell_line_with_an_accent_over_the_previous_letter_is_extracted_once() {
    let content = content(&ruled_cell_pdf(
        "BT /F1 10 Tf 1 0 0 1 184 576 Tm (Fro) Tj ET\n\
         BT /F1 10 Tf 1 0 0 1 194.55 576 Tm [(\\250) -112 (hlich du nord)] TJ ET",
    ));
    assert!(
        content.ends_with("| North | The bus stops in front of the Fr\u{f6}hlich du nord |\n"),
        "{content}"
    );
    assert_eq!(content.matches("hlich").count(), 1, "{content}");
}

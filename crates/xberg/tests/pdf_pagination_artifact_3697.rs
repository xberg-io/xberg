#![cfg(feature = "pdf")]

//! A line tagged `/Artifact << /Type /Pagination >>` behind a wrapped `cm` and a wrapped tag dictionary comes
//! out the same whatever the size of the content stream. A stream above 256 KiB takes the prescan path, which
//! starts each text region at the first operand of the marked-content operator before it; a stream below it is
//! parsed whole. The pages are built from scratch.

mod helpers;

use helpers::extract_bytes_document_blocking;
use xberg::{ExtractionConfig, OutputFormat};

const ABOVE: &str = "Orchard keepers record every harvest before the frost arrives";
const BELOW: &str = "Beekeepers count their hives again when the meadows bloom";
const MIDDLE: &str = "Lantern society yearbook";
const LARGE: usize = 300 * 1024;

/// A one-page PDF with `ABOVE` near the top, `BELOW` near the bottom and the pagination artifact
/// `MIDDLE` between them, behind `pad_bytes` of path padding.
fn page(pad_bytes: usize) -> Vec<u8> {
    let mut content = String::new();
    while content.len() < pad_bytes {
        content.push_str("0 0 m 1 1 l S\n");
    }
    content.push_str(&format!(
        "/P << /MCID 0 >> BDC\nBT /F1 11 Tf 1 0 0 1 72 700 Tm ({ABOVE}) Tj ET\nEMC\n"
    ));
    content.push_str(&format!(
        "1 0 0 1\n4 4.29 cm /Artifact << /Type /Pagination\n>> BDC\n\
         BT /F1 11 Tf 1 0 0 1 72 400 Tm ({MIDDLE}) Tj ET\nEMC\n"
    ));
    content.push_str(&format!(
        "/P << /MCID 2 >> BDC\nBT /F1 11 Tf 1 0 0 1 72 100 Tm ({BELOW}) Tj ET\nEMC\n"
    ));
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}endstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    let mut pdf = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.push_str(&format!("{} 0 obj\n{object}\nendobj\n", index + 1));
    }
    let xref = pdf.len();
    pdf.push_str(&format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1));
    for offset in offsets {
        pdf.push_str(&format!("{offset:010} 00000 n \n"));
    }
    pdf.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    ));
    let pdf = pdf.into_bytes();
    assert_eq!(pdf.len() > 256 * 1024, pad_bytes >= LARGE);
    pdf
}

fn extract(pdf: &[u8]) -> String {
    let config = ExtractionConfig {
        disable_ocr: true,
        use_cache: false,
        enable_quality_processing: false,
        output_format: OutputFormat::Markdown,
        ..Default::default()
    };
    extract_bytes_document_blocking(pdf, "application/pdf", &config)
        .unwrap()
        .content
}

#[test]
fn large_stream_reads_a_tagged_line_behind_a_wrapped_cm_like_a_small_one() {
    let small = extract(&page(0));
    assert!(small.contains(ABOVE) && small.contains(BELOW), "{small}");
    assert_eq!(
        extract(&page(LARGE)),
        small,
        "the large stream reads the tagged line differently"
    );
}

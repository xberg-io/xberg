//! A vertical label in the page body tagged `/Artifact << /Type /Pagination >>` with no subtype is
//! placed by a turned `cm` and a flipped `Tm`. Composing the text rendering matrix as `Tm × CTM`
//! keeps the label rising from y 60 into the body; the reverse order points its box down into the
//! bottom band, where the untyped pagination tag drops it as a page number (xberg-io/xberg#4859).

#![cfg(feature = "pdf")]

mod helpers;

use helpers::extract_bytes_document_blocking;
use xberg::{ExtractionConfig, OutputFormat};

const BODY: &str = "Body text in the middle of the page.";
const LABEL: &str = "SIDE LABEL 1";

fn pdf(content: &str) -> Vec<u8> {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>".to_string(),
    ];
    let mut out = String::from("%PDF-1.7\n");
    let mut offsets = Vec::new();
    for (number, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.push_str(&format!("{} 0 obj\n{body}\nendobj\n", number + 1));
    }
    let startxref = out.len();
    out.push_str(&format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1));
    for offset in offsets {
        out.push_str(&format!("{offset:010} 00000 n \n"));
    }
    out.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{startxref}\n%%EOF\n",
        objects.len() + 1
    ));
    out.into_bytes()
}

fn extracted_lines(label: &str) -> Vec<String> {
    let body = format!("BT /F1 12 Tf 72 700 Td ({BODY}) Tj ET\n");
    let tagged = format!("/Artifact << /Type /Pagination >> BDC\n{label}EMC\n");
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        output_format: OutputFormat::Markdown,
        ..Default::default()
    };
    let content = extract_bytes_document_blocking(&pdf(&format!("{body}{tagged}")), "application/pdf", &config)
        .unwrap()
        .content;
    content
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

#[test]
fn split_cm_and_flipped_tm_keeps_the_body_vertical_label_before_it_in_order() {
    let split = "q 0 1 1 0 300 60 cm BT /F1 10 Tf 1 0 0 -1 0 0 Tm (SIDE LABEL 1) Tj ET Q\n";
    assert_eq!(extracted_lines(split), vec![BODY.to_string(), LABEL.to_string()]);
}

#[test]
fn plain_flipped_tm_places_the_body_vertical_label_the_same_way() {
    let plain = "BT /F1 10 Tf 0 1 -1 0 300 60 Tm (SIDE LABEL 1) Tj ET\n";
    assert_eq!(extracted_lines(plain), vec![BODY.to_string(), LABEL.to_string()]);
}

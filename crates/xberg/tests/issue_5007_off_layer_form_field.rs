//! Issue #5007: a form field whose widget belongs to a default-off optional-content layer must
//! not print its value in Markdown or plain output.

#![cfg(feature = "pdf")]

mod helpers;
use helpers::extract_bytes_document_blocking;

use xberg::ExtractionConfig;
use xberg::core::config::OutputFormat;

fn stream(entries: &str, data: &str) -> String {
    format!("<< {entries} /Length {} >>\nstream\n{data}\nendstream", data.len())
}

fn off_layer_field_pdf() -> Vec<u8> {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [4 0 R] /D << /OFF [4 0 R] >> >> \
         /AcroForm << /Fields [7 0 R] >> >>"
            .to_string(),
        "<< /Type /Pages /Kids [8 0 R] /Count 1 >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        "<< /Type /OCG /Name (Draft) >>".to_string(),
        stream(
            "",
            "BT /F1 10 Tf 60 760 Td (Row: the ferry leaves the north quay and returns before dusk.) Tj ET",
        ),
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 300 20] /Resources << /Font << /F1 3 0 R >> >>",
            "BT /F1 10 Tf 8 6 Td (ZqOffLayer) Tj ET",
        ),
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (note) /V (ZqOffLayer) /DA (/F1 10 Tf 0 g) \
         /F 4 /Rect [60 700 360 720] /OC 4 0 R /AP << /N 6 0 R >> >>"
            .to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R \
         /Resources << /Font << /F1 3 0 R >> >> /Annots [7 0 R] >>"
            .to_string(),
    ];
    let mut pdf = b"%PDF-1.6\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (index, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", index + 1).as_bytes());
    }
    let xref = pdf.len();
    let size = objects.len() + 1;
    pdf.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer << /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    pdf
}

#[test]
fn field_on_default_off_layer_is_omitted_in_markdown_and_plain() {
    let pdf = off_layer_field_pdf();
    for output_format in [OutputFormat::Markdown, OutputFormat::Plain] {
        let config = ExtractionConfig {
            output_format: output_format.clone(),
            use_cache: false,
            ocr_mode: xberg::OcrMode::Disabled,
            ..Default::default()
        };
        let content = extract_bytes_document_blocking(&pdf, "application/pdf", &config)
            .expect("off-layer field PDF must extract")
            .content;
        assert!(
            content.contains("Row: the ferry leaves the north quay and returns before dusk."),
            "page text missing for {output_format:?}: {content:?}"
        );
        assert!(
            !content.contains("ZqOffLayer"),
            "off-layer field value leaked for {output_format:?}: {content:?}"
        );
        assert!(
            !content.contains("note:"),
            "off-layer field label leaked for {output_format:?}: {content:?}"
        );
    }
}
